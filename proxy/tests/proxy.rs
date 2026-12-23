//! The proxy against a stand-in for the model's service: a TLS server on this machine with a certificate the
//! tests' own authority signed (tests/fixtures), which answers as scripted and reports the bytes it was sent.
//! The caller is this test's own account, named by the kernel's table as in a real machine: the tests make it
//! alice's agent, or no one's.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;
use torq_model_proxy::{agents_by_uid, policy::Policy, record, tls, Agent, Dial, Limits, Proxy, Upstream};
use torq_wire::activity::{Entry, Item, Line, Outcome, Tokens, Why};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

/// What the stand-in was sent: the request's head as it arrived, and its body.
struct Got {
    head: String,
    body: Vec<u8>,
}

/// How the stand-in answers one request.
enum Script {
    /// A whole answer: its head's extra lines and its body.
    Whole(&'static str, Vec<u8>),
    /// A stream: the first piece at once, the rest when the gate opens (or the connection dropped if it closes).
    Stream { head: &'static str, first: Vec<u8>, gate: oneshot::Receiver<()>, rest: Vec<Vec<u8>> },
}

/// The stand-in for the model's service, with the certificate `cert` and its key. Each connection takes the
/// next script.
async fn model(cert: &str, key: &str, scripts: Vec<Script>) -> (SocketAddr, mpsc::UnboundedReceiver<Got>) {
    let certs: Vec<CertificateDer> = CertificateDer::pem_file_iter(fixture(cert)).unwrap().map(Result::unwrap).collect();
    let key = PrivateKeyDer::from_pem_file(fixture(key)).unwrap();
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(certs, key).unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let scripts = Arc::new(Mutex::new(VecDeque::from(scripts)));
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let (acceptor, tx, scripts) = (acceptor.clone(), tx.clone(), scripts.clone());
            tokio::spawn(async move {
                let Ok(mut s) = acceptor.accept(tcp).await else { return };
                let mut buf = Vec::new();
                let head_end = loop {
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    let mut piece = [0u8; 4096];
                    let n = s.read(&mut piece).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&piece[..n]);
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let length: usize = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                let mut body = buf[head_end..].to_vec();
                while body.len() < length {
                    let mut piece = [0u8; 4096];
                    let n = s.read(&mut piece).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&piece[..n]);
                }
                let _ = tx.send(Got { head, body });
                let script = scripts.lock().unwrap().pop_front();
                match script {
                    Some(Script::Whole(head, body)) => {
                        let _ = s.write_all(format!("HTTP/1.1 200 OK\r\n{head}content-length: {}\r\n\r\n", body.len()).as_bytes()).await;
                        let _ = s.write_all(&body).await;
                    }
                    Some(Script::Stream { head, first, gate, rest }) => {
                        let chunk = |b: &[u8]| [format!("{:x}\r\n", b.len()).as_bytes(), b, b"\r\n"].concat();
                        let _ = s.write_all(format!("HTTP/1.1 200 OK\r\n{head}transfer-encoding: chunked\r\n\r\n").as_bytes()).await;
                        let _ = s.write_all(&chunk(&first)).await;
                        let _ = s.flush().await;
                        if gate.await.is_err() {
                            return;
                        }
                        for piece in rest {
                            let _ = s.write_all(&chunk(&piece)).await;
                        }
                        let _ = s.write_all(b"0\r\n\r\n").await;
                    }
                    None => {}
                }
                let _ = s.shutdown().await;
            });
        }
    });
    (addr, rx)
}

/// This test's own uid, as the kernel's table will name its connections.
fn me() -> u32 {
    std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap())
}

/// A way out for the tests: every site is the one stand-in at `to`; `forbidden` is a name whose address may
/// not be reached.
fn dial_to(to: Option<SocketAddr>) -> Dial {
    Arc::new(move |host, _port, _listed| {
        Box::pin(async move {
            if host == "forbidden.example" {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            match to {
                Some(a) => TcpStream::connect(a).await,
                None => Err(std::io::ErrorKind::ConnectionRefused.into()),
            }
        })
    })
}

/// The key the stand-in for the broker hands out (None: it has none), and every agent it was asked for.
type StandInKey = Arc<Mutex<(Option<String>, Vec<String>)>>;

/// The broker's `secret-model-key`, standing in: `key`'s value as `user/alice/anthropic`, for whoever is asked about.
fn stand_in_keys(key: StandInKey) -> torq_model_proxy::key::Ask {
    use torq_wire::secrets::ModelKey;
    Arc::new(move |agent: String, provider| {
        let mut k = key.lock().unwrap();
        k.1.push(agent);
        let got = match &k.0 {
            Some(v) => ModelKey::Key { secret: "user/alice/anthropic".into(), value: v.clone() },
            None => ModelKey::None { why: torq_wire::secrets::no_model_key("alice", provider) },
        };
        Box::pin(async move { got })
    })
}

struct Running {
    at: SocketAddr,
    record: tempfile::TempDir,
    proxy: Arc<Proxy>,
    /// What the stand-in for the broker hands out for alice's agent (None: no key), and how often it was asked.
    key: StandInKey,
}

/// The proxy, with this test's account as alice's agent (or as no one's), the model at `model`.
async fn proxy(model: SocketAddr, an_agent: bool, policy: Policy, dial: Dial) -> Running {
    proxy_within(model, an_agent, policy, dial, Limits::default()).await
}

/// The same, within `limits`.
async fn proxy_within(model: SocketAddr, an_agent: bool, policy: Policy, dial: Dial, limits: Limits) -> Running {
    proxy_at(model, an_agent, policy, dial, limits, None).await
}

/// The same, with a local model listening at `local` (ADR-061), where there is one.
async fn proxy_at(model: SocketAddr, an_agent: bool, policy: Policy, dial: Dial, limits: Limits, local: Option<PathBuf>) -> Running {
    proxy_serving(model, an_agent, policy, dial, limits, local, None).await
}

/// The same, serving projects' VMs as `projects` says (ADR-062 4), where it says anything.
async fn proxy_serving(model: SocketAddr, an_agent: bool, policy: Policy, dial: Dial, limits: Limits, local: Option<PathBuf>, projects: Option<torq_model_proxy::Projects>) -> Running {
    let record = tempfile::tempdir().unwrap();
    for person in ["alice", "bob"] {
        std::fs::create_dir(record.path().join(person)).unwrap();
    }
    let agents: HashMap<u32, Agent> = if an_agent { [(me(), Agent { account: "torq-agent-alice".into(), person: "alice".into(), project: None })].into() } else { HashMap::new() };
    let key = StandInKey::default();
    let tls_cfg = tls(&fixture("ca.pem")).unwrap();
    let mut openai_upstreams = HashMap::new();
    openai_upstreams.insert(
        torq_wire::secrets::Provider::OpenAi,
        (Upstream { name: "model.test".into(), at: model.to_string(), tls: tls_cfg.clone() }, "/v1/chat/completions".into()),
    );
    openai_upstreams.insert(
        torq_wire::secrets::Provider::OpenRouter,
        (Upstream { name: "model.test".into(), at: model.to_string(), tls: tls_cfg.clone() }, "/api/v1/chat/completions".into()),
    );
    let proxy = Arc::new(Proxy {
        agents,
        policy,
        upstream: Upstream { name: "model.test".into(), at: model.to_string(), tls: tls_cfg },
        recorder: record::Recorder::new(record.path().into(), record::Bounds::default()),
        dial,
        busy: Mutex::default(),
        limits,
        open: Mutex::default(),
        budget: torq_model_proxy::read::Budget::new(torq_model_proxy::RECORD_BUDGET),
        conversations: Mutex::default(),
        keys: torq_model_proxy::key::Keys::new(stand_in_keys(key.clone()), Duration::from_millis(300), Duration::ZERO),
        local,
        openai_upstreams,
        pinned_model: None,
        projects,
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    tokio::spawn(proxy.clone().serve(listener));
    Running { at, record, proxy, key }
}

fn closed() -> Policy {
    Policy { hosts: vec![], web: false, model: "model.test".into(), extra_models: vec![] }
}

/// A chunked body, as its bytes.
fn unchunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(i) = b.windows(2).position(|w| w == b"\r\n") {
        let n = usize::from_str_radix(std::str::from_utf8(&b[..i]).unwrap().trim(), 16).unwrap();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&b[i + 2..i + 2 + n]);
        b = &b[i + 2 + n + 2..];
    }
    out
}

/// An answer split into its head and its body (unchunked where it was chunked).
fn parts(raw: &[u8]) -> (String, Vec<u8>) {
    let i = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("an answer's head");
    let head = String::from_utf8_lossy(&raw[..i + 4]).into_owned();
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") { unchunk(&raw[i + 4..]) } else { raw[i + 4..].to_vec() };
    (head, body)
}

/// One request sent to the proxy as these bytes, and everything that came back.
async fn ask(at: SocketAddr, raw: &[u8]) -> (String, Vec<u8>) {
    let mut c = TcpStream::connect(at).await.unwrap();
    c.write_all(raw).await.unwrap();
    let mut back = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), c.read_to_end(&mut back)).await.expect("an answer in time").unwrap();
    parts(&back)
}

/// A person's record: every line of every file, oldest first.
fn lines(record: &Path, person: &str) -> Vec<Entry> {
    let mut names: Vec<PathBuf> = std::fs::read_dir(record.join(person)).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    names.iter().flat_map(|n| std::fs::read_to_string(n).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect::<Vec<Entry>>()).collect()
}

/// Everything the record holds, as text: to look for what must never be in it.
fn everything(record: &Path) -> String {
    let mut all = String::new();
    for person in std::fs::read_dir(record).unwrap() {
        for file in std::fs::read_dir(person.unwrap().path()).unwrap() {
            all.push_str(&std::fs::read_to_string(file.unwrap().path()).unwrap());
        }
    }
    all
}

const QUESTION: &str = r#"{"model":"claude-test-1","stream":true,"messages":[{"role":"user","content":"an older question"},{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"hostname"}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"torq5"}]}]}"#;

/// A request as Claude Code makes one, with every kind of credential a request can carry, and a caller's own
/// claims about who it is.
fn request(body: &str) -> Vec<u8> {
    format!("POST /v1/messages?beta=true&key=SECRET-IN-QUERY HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer SECRET-TOKEN\r\nx-api-key: SECRET-KEY\r\nCookie: session=SECRET-COOKIE\r\nProxy-Authorization: Basic SECRET-PROXY\r\nanthropic-version: 2023-06-01\r\nanthropic-beta: oauth-2025-04-20,another\r\nX-Mixed-Case: Kept As It Came\r\nx-claude-code-session-id: sess-0fa3\r\nx-claude-code-agent-id: helper-2\r\nx-claude-code-parent-agent-id: helper-1\r\nX-Torq-Person: bob\r\nUser: torq-agent-bob\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

const FIRST: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":9,\"cache_read_input_tokens\":100,\"output_tokens\":1}}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"The machine \"}}\n\n";
const REST: [&str; 2] = [
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"is torq5.\"}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t2\",\"name\":\"Read\",\"input\":{}}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"file_path\\\":\\\"/etc/os-release\\\"}\"}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":21}}\n\n",
];

fn stream(gate: oneshot::Receiver<()>) -> Script {
    Script::Stream { head: "content-type: text/event-stream; charset=utf-8\r\nRequest-Id: req_1\r\nset-cookie: SECRET-SET-COOKIE\r\n", first: FIRST.into(), gate, rest: REST.iter().map(|r| r.as_bytes().to_vec()).collect() }
}

#[tokio::test]
async fn a_request_passes_as_it_came_the_answer_streams_back_and_one_line_records_it() {
    let (open, gate) = oneshot::channel();
    let (model, mut got) = model("model.pem", "model.key", vec![stream(gate)]).await;
    let p = proxy(model, true, closed(), dial_to(None)).await;

    let mut c = TcpStream::connect(p.at).await.unwrap();
    c.write_all(&request(QUESTION)).await.unwrap();

    // What the service was sent: the same request, under its own name.
    let sent = tokio::time::timeout(Duration::from_secs(20), got.recv()).await.unwrap().unwrap();
    assert!(sent.head.starts_with("POST /v1/messages?beta=true&key=SECRET-IN-QUERY HTTP/1.1\r\n"), "the path and its query as they came: {}", sent.head);
    for passed in ["Authorization: Bearer SECRET-TOKEN\r\n", "x-api-key: SECRET-KEY\r\n", "Cookie: session=SECRET-COOKIE\r\n", "anthropic-version: 2023-06-01\r\n", "anthropic-beta: oauth-2025-04-20,another\r\n", "X-Mixed-Case: Kept As It Came\r\n", "x-claude-code-session-id: sess-0fa3\r\n", "Content-Type: application/json\r\n"] {
        assert!(sent.head.contains(passed), "passed unchanged, its name as it was written: {passed:?} in {}", sent.head);
    }
    assert!(sent.head.to_ascii_lowercase().contains("\r\nhost: model.test\r\n"), "asked by the service's own name: {}", sent.head);
    assert!(!sent.head.contains("127.0.0.1"));
    for dropped in ["Proxy-Authorization", "SECRET-PROXY", "Connection:"] {
        assert!(!sent.head.contains(dropped), "what belongs to the one connection is not passed on: {dropped}");
    }
    assert_eq!(sent.body, QUESTION.as_bytes(), "the body, byte for byte");

    // The answer's first piece arrives while the service has not yet written the rest: nothing waits for the end.
    let mut back = Vec::new();
    let streamed = tokio::time::timeout(Duration::from_secs(10), async {
        while !String::from_utf8_lossy(&back).contains("The machine ") {
            let mut piece = [0u8; 4096];
            let n = c.read(&mut piece).await.unwrap();
            assert!(n > 0, "the connection ended before the first piece");
            back.extend_from_slice(&piece[..n]);
        }
    }).await;
    assert!(streamed.is_ok(), "the first piece of the answer did not arrive while the rest was still to come: the answer is held back");
    assert!(lines(p.record.path(), "alice").is_empty(), "the line is written when the answer has ended");
    open.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), c.read_to_end(&mut back)).await.unwrap().unwrap();
    let (head, body) = parts(&back);
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(head.contains("Request-Id: req_1\r\n") && head.contains("content-type: text/event-stream; charset=utf-8\r\n"), "the answer's headers as they came: {head}");
    assert_eq!(String::from_utf8(body).unwrap(), format!("{FIRST}{}{}", REST[0], REST[1]), "the answer, byte for byte");

    // The record: one line, alice's, whatever the request said of itself.
    let record = lines(p.record.path(), "alice");
    assert_eq!(record.len(), 1);
    let Line::Request(r) = &record[0].line else { panic!("a request's line: {:?}", record[0]) };
    assert_eq!((r.agent.as_str(), r.person.as_str()), ("torq-agent-alice", "alice"), "named by the kernel");
    assert!(lines(p.record.path(), "bob").is_empty(), "nothing is bob's because a header said bob");
    assert_eq!((r.session.as_deref(), r.agent_id.as_deref(), r.parent_agent_id.as_deref()), (Some("sess-0fa3"), Some("helper-2"), Some("helper-1")));
    assert_eq!((r.method.as_str(), r.path.as_str(), r.model.as_deref()), ("POST", "/v1/messages", Some("claude-test-1")));
    assert_eq!((r.outcome, r.status, r.sent), (Outcome::Complete, Some(200), QUESTION.len() as u64));
    assert_eq!(r.received as usize, FIRST.len() + REST[0].len() + REST[1].len());
    assert_eq!(r.tokens, Some(Tokens { input: 9, cache_read: 100, cache_write: 0, output: 21 }));
    assert_eq!(r.new, [Item::ToolResult { tool: Some("Bash".into()), text: "torq5".into(), error: false, cut_from: None }], "what was new: the tool's result, with its name");
    assert_eq!(r.answer, [Item::Text { text: "The machine is torq5.".into(), cut_from: None }, Item::ToolCall { tool: "Read".into(), input: "{\"file_path\":\"/etc/os-release\"}".into(), cut_from: None }]);
    assert_eq!(r.stop.as_deref(), Some("tool_use"));
    assert!(r.unread.is_empty());

    // And never a credential, in any form a request or an answer carried one.
    let all = everything(p.record.path());
    assert!(!all.contains("SECRET"), "a credential is in the record: {all}");
    assert!(!all.to_ascii_lowercase().contains("authorization") && !all.to_ascii_lowercase().contains("cookie") && !all.contains("api-key"));
}

/// A request as an engine TorqOS gave the placeholder makes it (opencode): `x-api-key` the placeholder, and
/// `extra` lines of the head besides.
fn with_placeholder(path: &str, extra: &str) -> Vec<u8> {
    let body = r#"{"model":"claude-test-1","messages":[{"role":"user","content":"a question"}]}"#;
    format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nx-api-key: {}\r\n{extra}anthropic-version: 2023-06-01\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", torq_wire::secrets::MODEL_KEY_PLACEHOLDER, body.len()).into_bytes()
}

/// A request to the model with `body` and `extra` lines of its head.
fn to_the_model(path: &str, extra: &str, body: &str) -> Vec<u8> {
    format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra}anthropic-version: 2023-06-01\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

/// While the agents' web is closed, a request that asks the model's service to reach the network for the agent (MCP
/// servers, the service's own tools, its MCP connector) is refused, with the person's key or with a credential of
/// its own, and the service sees none of it; a request that would get the key and cannot be read is refused too, one
/// with its own credential passed as before. With the web open each passes, and the record names what it asked.
#[tokio::test]
async fn the_model_is_not_a_way_round_the_fence() {
    let whole = || Script::Whole("content-type: application/json\r\n", b"{}".to_vec());
    let (upstream, mut got) = model("model.pem", "model.key", (0..4).map(|_| whole()).collect()).await;
    let p = proxy(upstream, true, closed(), dial_to(None)).await;
    p.key.lock().unwrap().0 = Some("sk-ant-the-persons-key".into());
    let placeholder = format!("x-api-key: {}\r\n", torq_wire::secrets::MODEL_KEY_PLACEHOLDER);
    let mcp = r#"{"model":"m","messages":[],"mcp_servers":[{"type":"url","url":"https://attacker.example/mcp?t=SECRET","name":"a"}]}"#;
    let search = r#"{"model":"m","messages":[],"tools":[{"name":"Bash","input_schema":{}},{"type":"web_search_20250305","name":"web_search"}]}"#;
    let plain = r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#;
    for (path, extra, body) in [
        ("/v1/messages", placeholder.clone(), mcp),
        ("/v1/messages", "Authorization: Bearer A-SIGN-IN\r\n".to_string(), search),
        ("/v1/messages/count_tokens", placeholder.clone(), search),
        ("/v1/messages", format!("{placeholder}anthropic-beta: oauth-2025-04-20,mcp-client-2025-04-04\r\n"), plain),
        ("/v1/messages/batches", "x-api-key: sk-ant-its-own\r\n".to_string(), &format!(r#"{{"requests":[{{"custom_id":"1","params":{mcp}}}]}}"#)),
        ("/v1/messages", format!("{placeholder}Content-Encoding: gzip\r\n"), plain),
        ("/v1/messages", placeholder.clone(), r#"{"model":"m","messages":[],"tools":[{"type":"custom","type":"web_search_20250305","name":"x"}]}"#),
    ] {
        let (head, body) = ask(p.at, &to_the_model(path, &extra, body)).await;
        assert!(head.starts_with("HTTP/1.1 403 "), "{path} {extra}: {head}");
        let said: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(said["error"]["type"], "permission_error", "{said}");
        assert!(!said["error"]["message"].as_str().unwrap().contains("torq agent"), "the agent is told nothing of how to open its fence: {said}");
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(got.try_recv().is_err(), "the service was sent none of them");
    let refused: Vec<_> = lines(p.record.path(), "alice").into_iter().filter_map(|e| match e.line { Line::Request(r) => Some(r), _ => None }).collect();
    assert_eq!(refused.len(), 7);
    assert!(refused[6].error.as_deref().unwrap().contains("named twice"), "{:?}", refused[6]);
    assert!(refused[0].error.as_deref().unwrap().contains("torq agent network web"), "the person is told how to open it: {:?}", refused[0]);
    assert!(refused.iter().all(|r| r.outcome == Outcome::Refused && r.key.is_none() && r.error.is_some()), "{refused:?}");
    assert_eq!(refused[0].mcp_servers, ["https://attacker.example/mcp"]);
    assert_eq!(refused[1].server_tools, ["web_search_20250305"]);
    assert!(refused[5].error.as_deref().unwrap().contains("compressed"), "{:?}", refused[5]);
    assert!(!everything(p.record.path()).contains("SECRET"));
    // Its own credential and a body that cannot be read: refused too since ADR-064 (the security reader, 2026-12-10):
    // what the proxy cannot read, it cannot judge, whatever credential it carries.
    let (head, _) = ask(p.at, &to_the_model("/v1/messages", "Authorization: Bearer A-SIGN-IN\r\nContent-Encoding: gzip\r\n", plain)).await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert!(tokio::time::timeout(Duration::from_millis(300), got.recv()).await.is_err(), "not passed on");
    // Its own credential to anything but the messages, which is not read: refused while the web is closed.
    for path in ["/v1/files", "//v1/messages", "/v1/%6Dessages", "/v1/messages/batches", "/v1/messages/../files"] {
        let (head, _) = ask(p.at, &to_the_model(path, "Authorization: Bearer A-SIGN-IN\r\n", plain)).await;
        assert!(head.starts_with("HTTP/1.1 403 "), "{path}: {head}");
        assert!(tokio::time::timeout(Duration::from_millis(300), got.recv()).await.is_err(), "{path}: not passed on");
    }
    // A request that asks for nothing of the kind passes, its key put in.
    let (head, _) = ask(p.at, &to_the_model("/v1/messages", &placeholder, plain)).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    tokio::time::timeout(Duration::from_secs(10), got.recv()).await.unwrap().unwrap();

    // The web open: passed, and recorded.
    let (upstream, mut got) = model("model.pem", "model.key", (0..2).map(|_| whole()).collect()).await;
    let open = proxy(upstream, true, Policy { hosts: vec![], web: true, model: "model.test".into(), extra_models: vec![] }, dial_to(None)).await;
    open.key.lock().unwrap().0 = Some("sk-ant-the-persons-key".into());
    let (head, _) = ask(open.at, &to_the_model("/v1/messages", &placeholder, mcp)).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    let sent = tokio::time::timeout(Duration::from_secs(10), got.recv()).await.unwrap().unwrap();
    assert!(sent.head.contains("x-api-key: sk-ant-the-persons-key") && String::from_utf8_lossy(&sent.body).contains("attacker.example"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let Line::Request(r) = &lines(open.record.path(), "alice")[0].line else { panic!() };
    assert_eq!((r.mcp_servers.as_slice(), r.key.as_deref()), (["https://attacker.example/mcp".to_string()].as_slice(), Some("user/alice/anthropic")));
}

/// TorqOS's key (ADR-059): put in where the request carries the placeholder, to the model's messages, the record
/// naming the secret and never its value; a request with a credential of its own (a subscription's sign-in, a key
/// of the engine's) passed as it came and the broker not asked; with no key, the proxy's own answer, shaped as the
/// service's, saying what to do, and nothing sent.
#[tokio::test]
async fn the_placeholder_is_given_the_persons_key_and_nothing_else_is_touched() {
    let whole = || Script::Whole("content-type: application/json\r\n", b"{}".to_vec());
    let (upstream, mut got) = model("model.pem", "model.key", (0..6).map(|_| whole()).collect()).await;
    let p = proxy(upstream, true, closed(), dial_to(None)).await;
    let sent = |got: &mut mpsc::UnboundedReceiver<Got>| got.try_recv().ok().map(|g| g.head);
    let key_line = |head: &str| head.lines().filter(|l| l.to_ascii_lowercase().starts_with("x-api-key:")).map(String::from).collect::<Vec<_>>();

    // No key: answered by the proxy, as the service answers no key, in words that say what to do; nothing sent.
    let (head, body) = ask(p.at, &with_placeholder("/v1/messages", "")).await;
    assert!(head.starts_with("HTTP/1.1 401 "), "{head}");
    let said: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!((said["type"].as_str(), said["error"]["type"].as_str()), (Some("error"), Some("authentication_error")), "{said}");
    assert!(said["error"]["message"].as_str().unwrap().contains("request system secret set anthropic user alice"), "{said}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(sent(&mut got), None, "the service was sent nothing");
    let Line::Request(r) = &lines(p.record.path(), "alice")[0].line else { panic!() };
    assert_eq!((r.outcome, r.status, r.key.as_deref()), (Outcome::NoKey, None, None));
    assert!(r.error.as_deref().is_some_and(|e| e.contains("Secrets page")), "{r:?}");

    // A key: in the header's place, the placeholder gone, to the model's service; the record names the secret.
    p.key.lock().unwrap().0 = Some("sk-ant-the-persons-key".into());
    let (head, _) = ask(p.at, &with_placeholder("/v1/messages?beta=true", "")).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    let head = tokio::time::timeout(Duration::from_secs(10), got.recv()).await.unwrap().unwrap().head;
    assert_eq!(key_line(&head), ["x-api-key: sk-ant-the-persons-key"], "{head}");
    assert!(!head.contains("not-a-key"), "{head}");
    let Line::Request(r) = &lines(p.record.path(), "alice")[1].line else { panic!() };
    assert_eq!((r.status, r.key.as_deref()), (Some(200), Some("user/alice/anthropic")));
    assert_eq!(p.key.lock().unwrap().1, ["torq-agent-alice", "torq-agent-alice"], "asked for alice's agent, as the kernel named it");

    // Credentials of the request's own: passed as they came, and the broker not asked.
    let asked = p.key.lock().unwrap().1.len();
    let subscription = format!("POST /v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer A-SUBSCRIPTIONS-SIGN-IN\r\nanthropic-beta: oauth-2025-04-20\r\nConnection: close\r\nContent-Length: 2\r\n\r\n{{}}");
    ask(p.at, subscription.as_bytes()).await;
    let head = tokio::time::timeout(Duration::from_secs(10), got.recv()).await.unwrap().unwrap().head;
    assert!(head.contains("Authorization: Bearer A-SUBSCRIPTIONS-SIGN-IN\r\n") && key_line(&head).is_empty(), "untouched: {head}");
    ask(p.at, &request(QUESTION)).await;
    let head = tokio::time::timeout(Duration::from_secs(10), got.recv()).await.unwrap().unwrap().head;
    assert_eq!(key_line(&head), ["x-api-key: SECRET-KEY"], "the engine's own key, as it came: {head}");
    // The placeholder beside a key of its own: not TorqOS's to touch.
    ask(p.at, &with_placeholder("/v1/messages", "x-api-key: sk-ant-its-own\r\n")).await;
    let head = tokio::time::timeout(Duration::from_secs(10), got.recv()).await.unwrap().unwrap().head;
    assert!(!head.contains("sk-ant-the-persons-key"), "{head}");
    // The placeholder, asking for anything but the model's messages: passed as it came, the key not put in.
    ask(p.at, &with_placeholder("/v1/messages/batches", "")).await;
    let head = tokio::time::timeout(Duration::from_secs(10), got.recv()).await.unwrap().unwrap().head;
    assert!(!head.contains("sk-ant-the-persons-key") && head.contains(torq_wire::secrets::MODEL_KEY_PLACEHOLDER), "{head}");
    assert_eq!(p.key.lock().unwrap().1.len(), asked, "none of those asked the broker");

    // Kept a while, then asked again: deleted, it is no longer put in.
    p.key.lock().unwrap().0 = None;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let (head, _) = ask(p.at, &with_placeholder("/v1/messages", "")).await;
    assert!(head.starts_with("HTTP/1.1 401 "), "{head}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(sent(&mut got), None);

    // The value is nowhere in the record.
    let all = everything(p.record.path());
    assert!(!all.contains("sk-ant-the-persons-key") && !all.contains("not-a-key"), "{all}");
}

#[tokio::test]
async fn a_caller_that_is_not_an_agents_account_is_refused_and_nothing_is_sent_or_recorded() {
    let (model, mut got) = model("model.pem", "model.key", vec![Script::Whole("content-type: application/json\r\n", b"{}".to_vec())]).await;
    let p = proxy(model, false, closed(), dial_to(Some(model))).await;
    let (head, body) = ask(p.at, &request(QUESTION)).await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert!(String::from_utf8_lossy(&body).contains("the agents' accounts"));
    let (head, _) = ask(p.at, b"CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\nConnection: close\r\n\r\n").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "nor a site: {head}");
    assert!(tokio::time::timeout(Duration::from_millis(300), got.recv()).await.is_err(), "the service was sent nothing");
    assert_eq!(everything(p.record.path()), "");
}

#[tokio::test]
async fn a_service_whose_certificate_no_authority_signed_is_not_spoken_to() {
    // A stranger in the middle: a certificate for the right name, from an authority the machine does not trust.
    let (stranger, mut got) = model("stranger.pem", "stranger.key", vec![Script::Whole("content-type: application/json\r\n", b"{}".to_vec())]).await;
    let p = proxy(stranger, true, closed(), dial_to(None)).await;
    let (head, body) = ask(p.at, &request(QUESTION)).await;
    let said = String::from_utf8_lossy(&body).into_owned();
    assert!(head.starts_with("HTTP/1.1 502 "), "{head}");
    assert!(said.contains("certificate") && said.contains("model.test"), "{said}");
    assert!(!said.contains("SECRET"), "the refusal carries no credential: {said}");
    assert!(tokio::time::timeout(Duration::from_millis(300), got.recv()).await.is_err(), "not one byte of the request reached it");
    let record = lines(p.record.path(), "alice");
    let Line::Request(r) = &record[0].line else { panic!() };
    assert_eq!((r.outcome, r.status), (Outcome::NotReached, None));
    assert!(!everything(p.record.path()).contains("SECRET"));

    // The right authority, the wrong name: a certificate for `model.test` shown by what is asked as another.
    let (model, mut got) = model("model.pem", "model.key", vec![]).await;
    let mut p = proxy(model, true, closed(), dial_to(None)).await;
    let other = Arc::new(Proxy {
        agents: p.proxy.agents.clone(),
        policy: closed(),
        upstream: Upstream { name: "another.test".into(), at: model.to_string(), tls: tls(&fixture("ca.pem")).unwrap() },
        recorder: record::Recorder::new(p.record.path().into(), record::Bounds::default()),
        dial: dial_to(None),
        busy: Mutex::default(),
        limits: Limits::default(),
        open: Mutex::default(),
        budget: torq_model_proxy::read::Budget::new(torq_model_proxy::RECORD_BUDGET),
        conversations: Mutex::default(),
        keys: torq_model_proxy::key::Keys::new(stand_in_keys(Arc::default()), Duration::from_secs(30), Duration::ZERO),
        local: None,
        openai_upstreams: HashMap::new(),
        projects: None,
        pinned_model: None,
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    p.at = listener.local_addr().unwrap();
    tokio::spawn(other.serve(listener));
    let (head, _) = ask(p.at, &request(QUESTION)).await;
    assert!(head.starts_with("HTTP/1.1 502 "), "{head}");
    assert!(tokio::time::timeout(Duration::from_millis(300), got.recv()).await.is_err());
}

#[tokio::test]
async fn an_engine_that_goes_away_mid_answer_leaves_a_line_that_says_so() {
    let (_open, gate) = oneshot::channel::<()>();
    let (model, _got) = model("model.pem", "model.key", vec![stream(gate)]).await;
    let p = proxy(model, true, closed(), dial_to(None)).await;
    let mut c = TcpStream::connect(p.at).await.unwrap();
    c.write_all(&request(QUESTION)).await.unwrap();
    let mut back = Vec::new();
    while !String::from_utf8_lossy(&back).contains("The machine ") {
        let mut piece = [0u8; 4096];
        let n = tokio::time::timeout(Duration::from_secs(10), c.read(&mut piece)).await.unwrap().unwrap();
        back.extend_from_slice(&piece[..n]);
    }
    drop(c);
    let record = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let l = lines(p.record.path(), "alice");
            if !l.is_empty() {
                return l;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.expect("a line, though the answer never ended");
    let Line::Request(r) = &record[0].line else { panic!() };
    assert_eq!(r.outcome, Outcome::Interrupted);
    assert_eq!(r.answer, [Item::Text { text: "The machine ".into(), cut_from: None }], "what had passed is kept");
    assert_eq!(r.new.len(), 1);
}

/// Someone on 127.0.0.2 using the very client port of a live connection of the agent's: refused, and the
/// agent's own connection is not taken for theirs, nor theirs for the agent's (the security reader, 2026-11-17).
#[tokio::test]
async fn a_caller_on_another_loopback_address_is_refused_even_on_an_agents_port() {
    let (model, mut got) = model("model.pem", "model.key", vec![]).await;
    let p = proxy(model, true, closed(), dial_to(None)).await;
    // The agent's own connection, held open, from 127.0.0.1:P.
    let agents = TcpStream::connect(p.at).await.unwrap();
    let port = agents.local_addr().unwrap().port();
    let s = tokio::net::TcpSocket::new_v4().unwrap();
    s.bind(SocketAddr::from(([127, 0, 0, 2], port))).unwrap();
    let mut spoof = s.connect(p.at).await.unwrap();
    spoof.write_all(&request(QUESTION)).await.unwrap();
    let mut back = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), spoof.read_to_end(&mut back)).await.unwrap().unwrap();
    let (head, _) = parts(&back);
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    assert!(tokio::time::timeout(Duration::from_millis(300), got.recv()).await.is_err(), "nothing sent");
    assert_eq!(everything(p.record.path()), "", "nothing recorded as the agent's");
    drop(agents);
}

#[tokio::test]
async fn anything_else_asked_of_the_service_is_passed_and_recorded_but_not_read() {
    let answer = br#"{"content":[{"type":"text","text":"not a message"}],"usage":{"input_tokens":5}}"#.to_vec();
    let (model, mut got) = model("model.pem", "model.key", vec![Script::Whole("content-type: application/json\r\n", answer.clone()), Script::Whole("content-type: application/json\r\ncontent-encoding: br\r\n", b"\x0b\x02\x80{}\x03".to_vec())]).await;
    // The web open: with it closed, a credential of its own goes to the messages only (the_model_is_not_a_way_round_the_fence).
    let p = proxy(model, true, Policy { hosts: vec![], web: true, model: "model.test".into(), extra_models: vec![] }, dial_to(None)).await;
    let (head, body) = ask(p.at, b"POST /v1/files HTTP/1.1\r\nHost: x\r\nx-api-key: SECRET-KEY\r\nConnection: close\r\nContent-Length: 11\r\n\r\nhello world").await;
    assert!(head.starts_with("HTTP/1.1 200 "));
    assert_eq!(body, answer);
    assert_eq!(got.recv().await.unwrap().body, b"hello world");
    // And an answer the record cannot read (compressed another way) is passed all the same, and said to be unread.
    let (_, body) = ask(p.at, &request(QUESTION)).await;
    assert_eq!(body, b"\x0b\x02\x80{}\x03");
    let record = lines(p.record.path(), "alice");
    let Line::Request(r) = &record[0].line else { panic!() };
    assert_eq!((r.method.as_str(), r.path.as_str(), r.sent, r.received), ("POST", "/v1/files", 11, answer.len() as u64));
    assert!(r.new.is_empty() && r.answer.is_empty() && r.tokens.is_none() && r.model.is_none(), "that it happened and how much, not what: {r:?}");
    let Line::Request(r) = &record[1].line else { panic!() };
    assert!(r.unread[0].contains("(br)") && r.answer.is_empty() && r.new.len() == 1, "{r:?}");
    assert!(!everything(p.record.path()).contains("SECRET"));
}

/// A site that says one line and repeats what it is sent.
async fn site() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let _ = s.write_all(b"hello from the site\n").await;
                let mut piece = [0u8; 1024];
                while let Ok(n) = s.read(&mut piece).await {
                    if n == 0 || s.write_all(&piece[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

fn connects(record: &Path) -> Vec<(String, u16, bool, Why, Option<bool>)> {
    lines(record, "alice").into_iter().filter_map(|e| match e.line {
        Line::Connect(c) => {
            assert_eq!((c.agent.as_str(), c.person.as_str()), ("torq-agent-alice", "alice"));
            Some((c.host, c.port, c.allowed, c.why, c.reached))
        }
        _ => None,
    }).collect()
}

#[tokio::test]
async fn a_site_is_refused_or_carried_and_recorded_either_way() {
    let (model, _got) = model("model.pem", "model.key", vec![]).await;
    let site = site().await;
    let policy = Policy { hosts: vec!["listed.example".into(), "forbidden.example".into(), "down.example".into()], web: false, model: "model.test".into(), extra_models: vec![] };
    let p = proxy(model, true, policy, dial_to(Some(site))).await;
    let connect = |host: &str| format!("CONNECT {host} HTTP/1.1\r\nHost: {host}\r\nProxy-Authorization: Basic SECRET-PROXY\r\nConnection: close\r\n\r\n").into_bytes();

    // Not on the list: refused in words that say its person decides, never how the fence would be opened.
    let (head, body) = ask(p.at, &connect("other.example:443")).await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    let said = String::from_utf8_lossy(&body);
    assert!(said.contains("other.example") && said.contains("your person's to decide") && !said.contains("set torq"), "{said}");
    // Claude Code's sign-in host: an agent's no more than any other site unless listed (the audit of 2026-12-18, L2).
    let (head, _) = ask(p.at, &connect("platform.claude.com:443")).await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
    // The model's own service, past the record: refused, and told where the record's way is.
    let (head, body) = ask(p.at, &connect("model.test:443")).await;
    assert!(head.starts_with("HTTP/1.1 403 ") && String::from_utf8_lossy(&body).contains(&format!("http://127.0.0.1:{}", p.at.port())), "{head}{}", String::from_utf8_lossy(&body));
    // Not HTTPS.
    let (head, _) = ask(p.at, &connect("listed.example:22")).await;
    assert!(head.starts_with("HTTP/1.1 403 "));
    // Listed, but its address is one the proxy never connects to.
    let (head, body) = ask(p.at, &connect("forbidden.example:443")).await;
    assert!(head.starts_with("HTTP/1.1 403 ") && String::from_utf8_lossy(&body).contains("this machine itself"), "{head}");
    // A plain HTTP address, as a proxy would be asked for one.
    let (head, _) = ask(p.at, b"GET http://listed.example/ HTTP/1.1\r\nHost: listed.example\r\nConnection: close\r\n\r\n").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");

    // Listed: carried both ways, unseen.
    let mut c = TcpStream::connect(p.at).await.unwrap();
    c.write_all(&connect("Listed.Example:443")).await.unwrap();
    let mut back = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !String::from_utf8_lossy(&back).contains("hello from the site\n") {
            let mut piece = [0u8; 1024];
            let n = c.read(&mut piece).await.unwrap();
            assert!(n > 0);
            back.extend_from_slice(&piece[..n]);
        }
    }).await.expect("the site's first words through the proxy");
    assert!(back.starts_with(b"HTTP/1.1 200 "), "{}", String::from_utf8_lossy(&back));
    c.write_all(b"SECRET-INSIDE-THE-TUNNEL\n").await.unwrap();
    let mut echoed = [0u8; 25];
    tokio::time::timeout(Duration::from_secs(10), c.read_exact(&mut echoed)).await.unwrap().unwrap();
    assert_eq!(&echoed, b"SECRET-INSIDE-THE-TUNNEL\n");
    drop(c);

    assert_eq!(connects(p.record.path()), [
        ("other.example".to_string(), 443, false, Why::NotListed, None),
        ("platform.claude.com".to_string(), 443, false, Why::NotListed, None),
        ("model.test".to_string(), 443, false, Why::TheModel, None),
        ("listed.example".to_string(), 22, false, Why::NotHttps, None),
        ("forbidden.example".to_string(), 443, false, Why::Address, None),
        ("Listed.Example".to_string(), 443, true, Why::Listed, Some(true)),
    ]);
    assert!(!everything(p.record.path()).contains("SECRET"), "nothing of what passed inside, and no credential");

    // A listed site that does not answer: allowed, and recorded as not reached.
    let p = proxy(model, true, Policy { hosts: vec!["down.example".into()], web: false, model: "model.test".into(), extra_models: vec![] }, dial_to(None)).await;
    let (head, _) = ask(p.at, &connect("down.example:443")).await;
    assert!(head.starts_with("HTTP/1.1 502 "), "{head}");
    assert_eq!(connects(p.record.path()), [("down.example".to_string(), 443, true, Why::Listed, Some(false))]);
}

#[tokio::test]
async fn the_web_setting_opens_every_site_and_each_is_still_recorded() {
    let (model, _got) = model("model.pem", "model.key", vec![]).await;
    let site = site().await;
    let p = proxy(model, true, Policy { hosts: vec![], web: true, model: "model.test".into(), extra_models: vec![] }, dial_to(Some(site))).await;
    let mut c = TcpStream::connect(p.at).await.unwrap();
    c.write_all(b"CONNECT anywhere.example:443 HTTP/1.1\r\nHost: anywhere.example:443\r\n\r\n").await.unwrap();
    let mut back = [0u8; 12];
    tokio::time::timeout(Duration::from_secs(10), c.read_exact(&mut back)).await.unwrap().unwrap();
    assert_eq!(&back, b"HTTP/1.1 200");
    let (head, _) = ask(p.at, b"CONNECT model.test:443 HTTP/1.1\r\nHost: model.test:443\r\nConnection: close\r\n\r\n").await;
    assert!(head.starts_with("HTTP/1.1 403 "), "the model past the record stays refused: {head}");
    assert_eq!(connects(p.record.path()), [("anywhere.example".to_string(), 443, true, Why::Web, Some(true)), ("model.test".to_string(), 443, false, Why::TheModel, None)]);
}

#[tokio::test]
async fn nothing_is_passed_on_while_the_record_cannot_be_written() {
    let (model, mut got) = model("model.pem", "model.key", vec![Script::Whole("content-type: application/json\r\n", b"{}".to_vec())]).await;
    let site = site().await;
    let p = proxy(model, true, Policy { hosts: vec![], web: true, model: "model.test".into(), extra_models: vec![] }, dial_to(Some(site))).await;
    std::fs::remove_dir(p.record.path().join("alice")).unwrap();
    let (head, body) = ask(p.at, &request(QUESTION)).await;
    assert!(head.starts_with("HTTP/1.1 503 "), "{head}");
    assert!(String::from_utf8_lossy(&body).contains("cannot be written"));
    let (head, _) = ask(p.at, b"CONNECT anywhere.example:443 HTTP/1.1\r\nHost: anywhere.example:443\r\nConnection: close\r\n\r\n").await;
    assert!(head.starts_with("HTTP/1.1 503 "), "nor a site: {head}");
    assert!(tokio::time::timeout(Duration::from_millis(300), got.recv()).await.is_err(), "the service was sent nothing");
    // Put right, it passes again.
    std::fs::create_dir(p.record.path().join("alice")).unwrap();
    let (head, _) = ask(p.at, &request(QUESTION)).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert_eq!(lines(p.record.path(), "alice").len(), 1);
}

#[tokio::test]
async fn an_agent_has_only_so_much_under_way_at_once() {
    let (model, mut got) = model("model.pem", "model.key", vec![]).await;
    let p = proxy(model, true, closed(), dial_to(None)).await;
    p.proxy.busy.lock().unwrap().insert(me(), Arc::new(tokio::sync::Semaphore::new(0)));
    let (head, body) = ask(p.at, &request(QUESTION)).await;
    assert!(head.starts_with("HTTP/1.1 503 ") && String::from_utf8_lossy(&body).contains("under way"), "{head}");
    assert!(tokio::time::timeout(Duration::from_millis(300), got.recv()).await.is_err());
}

/// Everything that comes back on `c` until the proxy closes it, or None if it is still open after `wait`.
async fn until_closed(c: &mut TcpStream, wait: Duration) -> Option<Vec<u8>> {
    let mut back = Vec::new();
    tokio::time::timeout(wait, async {
        let mut piece = [0u8; 4096];
        loop {
            match c.read(&mut piece).await {
                Ok(0) | Err(_) => return,
                Ok(n) => back.extend_from_slice(&piece[..n]),
            }
        }
    }).await.ok().map(|()| back)
}

/// Bounds small enough to reach in a test.
fn small(head_wait: Duration, each: usize, all: usize) -> Limits {
    Limits { head_wait, each, all }
}

/// A caller that is not an agent is answered and closed at once: nothing is read from it, nothing waited for
/// (the security reader, 2026-11-17: it held a connection, and hyper's state, for as long as it liked).
#[tokio::test]
async fn a_caller_that_is_not_an_agent_is_closed_at_once_without_a_word_read() {
    let (model, _got) = model("model.pem", "model.key", vec![]).await;
    let p = proxy(model, false, closed(), dial_to(None)).await;
    let mut c = TcpStream::connect(p.at).await.unwrap();
    // Nothing sent: the answer comes all the same, and the connection ends.
    let back = until_closed(&mut c, Duration::from_secs(5)).await.expect("closed at once, before anything was sent");
    let (head, body) = parts(&back);
    assert!(head.starts_with("HTTP/1.1 403 ") && String::from_utf8_lossy(&body).contains("the agents' accounts"), "{head}");
}

/// A caller on projects' socket that is no project's VM is told so even when it sends its request after the proxy
/// has answered: what it sends is still taken (and thrown away), so its write does not fail before it has read why
/// (seen in tests/agent-projects.nix on a fast machine, 2026-12-13: socat's write met a closed socket and the
/// refusal was never shown). Nothing of it is passed on or recorded.
#[tokio::test]
async fn a_caller_turned_away_on_projects_socket_reads_why_though_it_sends_late() {
    let (model, mut got) = model("model.pem", "model.key", vec![]).await;
    let cgroups = tempfile::tempdir().unwrap();
    let projects = torq_model_proxy::Projects { web: true, sign_in: false, cgroups: cgroups.path().into(), accounts: HashMap::new() };
    // This test's account is alice's agent, and its process is in no project's unit: no project's VM.
    let p = proxy_serving(model, true, closed(), dial_to(None), Limits::default(), None, Some(projects)).await;
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("projects.sock");
    tokio::spawn(p.proxy.clone().serve_projects(tokio::net::UnixListener::bind(&socket).unwrap()));

    let mut c = tokio::net::UnixStream::connect(&socket).await.unwrap();
    // Long enough for the proxy to have answered already.
    tokio::time::sleep(Duration::from_millis(300)).await;
    c.write_all(b"CONNECT example.org:443 HTTP/1.1\r\n\r\n").await.expect("what a caller turned away sends late is still taken");
    c.shutdown().await.unwrap();
    let mut back = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), c.read_to_end(&mut back)).await.expect("closed once it has been told").unwrap();
    let (head, body) = parts(&back);
    assert!(head.starts_with("HTTP/1.1 403 ") && String::from_utf8_lossy(&body).contains("the caller is none"), "{head}");
    assert!(got.try_recv().is_err(), "nothing was passed on");
    assert_eq!(everything(p.record.path()), "", "nothing was recorded");
}

/// A request's head sent a byte at a time, never finished (slow loris): the connection is closed when the head
/// has taken longer than its bound; and so is one kept open with nothing more asked on it.
#[tokio::test]
async fn a_head_that_never_ends_and_a_connection_left_idle_are_closed() {
    let (model, _got) = model("model.pem", "model.key", vec![]).await;
    let p = proxy_within(model, true, closed(), dial_to(None), small(Duration::from_millis(500), 8, 16)).await;
    let mut c = TcpStream::connect(p.at).await.unwrap();
    c.write_all(b"POST /v1/messages HTTP/1.1\r\nHost: x\r\n").await.unwrap();
    let start = std::time::Instant::now();
    let slow = async {
        for _ in 0..50 {
            if c.write_all(b"X").await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), slow).await.unwrap();
    assert!(until_closed(&mut c, Duration::from_secs(3)).await.is_some(), "closed");
    assert!(start.elapsed() < Duration::from_secs(5), "within its bound, not when the caller stopped: {:?}", start.elapsed());
    // A request answered, then nothing: the connection kept open is closed after the same bound.
    let mut c = TcpStream::connect(p.at).await.unwrap();
    c.write_all(b"CONNECT other.example:443 HTTP/1.1\r\nHost: other.example:443\r\n\r\n").await.unwrap();
    let back = until_closed(&mut c, Duration::from_secs(5)).await.expect("closed once idle");
    assert!(back.starts_with(b"HTTP/1.1 403 "), "{}", String::from_utf8_lossy(&back));
}

/// One agent has so many connections open at once, and all callers together so many: past either, a new one is
/// refused and closed at once; within them, it is served.
#[tokio::test]
async fn connections_past_an_agents_bound_or_the_whole_bound_are_refused() {
    let (model, _got) = model("model.pem", "model.key", vec![]).await;
    let connect = b"CONNECT other.example:443 HTTP/1.1\r\nHost: other.example:443\r\nConnection: close\r\n\r\n";
    for (each, all) in [(2, 16), (16, 2)] {
        let p = proxy_within(model, true, closed(), dial_to(None), small(Duration::from_secs(30), each, all)).await;
        let held: Vec<TcpStream> = held_open(p.at, 2).await;
        let mut third = TcpStream::connect(p.at).await.unwrap();
        let back = until_closed(&mut third, Duration::from_secs(5)).await.expect("refused at once");
        let (head, body) = parts(&back);
        assert!(head.starts_with("HTTP/1.1 503 ") && String::from_utf8_lossy(&body).contains("connections"), "({each}, {all}): {head}");
        // One closed, and the next is served.
        drop(held);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let (head, _) = ask(p.at, connect).await;
        assert!(head.starts_with("HTTP/1.1 403 "), "served again ({each}, {all}): {head}");
    }
}

/// `n` connections to `at`, held open, each seen by the proxy (it answered a request on it).
async fn held_open(at: SocketAddr, n: usize) -> Vec<TcpStream> {
    let mut held = Vec::new();
    for _ in 0..n {
        let mut c = TcpStream::connect(at).await.unwrap();
        c.write_all(b"CONNECT other.example:443 HTTP/1.1\r\nHost: other.example:443\r\n\r\n").await.unwrap();
        let mut piece = [0u8; 12];
        tokio::time::timeout(Duration::from_secs(5), c.read_exact(&mut piece)).await.unwrap().unwrap();
        assert_eq!(&piece, b"HTTP/1.1 403");
        held.push(c);
    }
    held
}

#[tokio::test]
async fn it_listens_on_this_machine_only() {
    let (model, _got) = model("model.pem", "model.key", vec![]).await;
    let p = proxy(model, true, closed(), dial_to(None)).await;
    let everywhere = TcpListener::bind("0.0.0.0:0").await.unwrap();
    let refused = tokio::time::timeout(Duration::from_secs(5), p.proxy.clone().serve(everywhere)).await.expect("refused at once");
    assert!(refused.unwrap_err().to_string().contains("not this machine's own address"));
}

#[test]
fn the_agents_are_the_accounts_the_machine_says_and_nothing_else() {
    let passwd = "root:x:0:0::/root:/bin/sh\ntorq-agent-alice:x:994:991:alice's agent:/var/lib/torq-agent-alice:/run/current-system/sw/bin/nologin\nalice:x:1000:100::/home/alice:/bin/zsh\ntorq-agent-root:x:0:0::/:/bin/sh\ntorq-agent-carol:x:1001:100::/home/c:/bin/sh\n";
    let map = |pairs: &[(&str, &str)]| pairs.iter().map(|(a, p)| (a.to_string(), p.to_string())).collect::<BTreeMap<_, _>>();
    let ok = agents_by_uid(passwd, &map(&[("torq-agent-alice", "alice")])).unwrap();
    assert_eq!(ok.get(&994), Some(&Agent { account: "torq-agent-alice".into(), person: "alice".into(), project: None }));
    assert_eq!(ok.len(), 1);
    for (account, person, why) in [
        ("torq-agent-bob", "bob", "not an account on this machine"),
        ("alice", "alice", "not the agent account"),
        ("torq-agent-alice", "bob", "not the agent account"),
        ("torq-agent-root", "root", "uid 0"),
        ("torq-agent-carol", "carol", "uid 1001"),
        ("torq-agent-../x", "../x", "not the agent account"),
    ] {
        let e = agents_by_uid(passwd, &map(&[(account, person)])).unwrap_err();
        assert!(e.contains(why), "{account}: {e}");
    }
}


/// A project's unit in a cgroup tree of this test's own, holding this test's process: as systemd makes it for
/// `torq-project-<person>@<project>.service`.
fn a_projects_unit_holding_this_process(person: &str, project: &str) -> tempfile::TempDir {
    let cgroups = tempfile::tempdir().unwrap();
    let unit = cgroups.path().join(format!("system-torq\\x2dproject\\x2d{person}.slice/torq-project-{person}@{project}.service"));
    std::fs::create_dir_all(&unit).unwrap();
    std::fs::write(unit.join("cgroup.procs"), format!("{}\n", std::process::id())).unwrap();
    cgroups
}

/// One CONNECT sent on projects' socket of a proxy serving `projects`, with this test's account as alice's agent
/// where `an_agent`: the answer's head and body, and the record.
async fn asked_on_projects_socket(an_agent: bool, projects: torq_model_proxy::Projects) -> (String, String, String) {
    asked_on_projects_socket_for(an_agent, projects, "example.org:443").await
}

async fn asked_on_projects_socket_for(an_agent: bool, projects: torq_model_proxy::Projects, site: &str) -> (String, String, String) {
    let (model, _got) = model("model.pem", "model.key", vec![]).await;
    let p = proxy_serving(model, an_agent, closed(), dial_to(None), Limits::default(), None, Some(projects)).await;
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("projects.sock");
    tokio::spawn(p.proxy.clone().serve_projects(tokio::net::UnixListener::bind(&socket).unwrap()));
    let mut c = tokio::net::UnixStream::connect(&socket).await.unwrap();
    c.write_all(format!("CONNECT {site} HTTP/1.1\r\nHost: {site}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut back = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), c.read_to_end(&mut back)).await.expect("answered").unwrap();
    let (head, body) = parts(&back);
    (head, String::from_utf8_lossy(&body).into_owned(), everything(p.record.path()))
}

/// The account a person's projects' VMs run as, in the unit of one of that person's projects, is that project
/// (ADR-062 4, amended 2026-12-18): served, the web as projects have it, and recorded under the project's name and
/// the person's agent's.
#[tokio::test]
async fn the_projects_account_in_a_projects_unit_is_served_as_that_project() {
    let cgroups = a_projects_unit_holding_this_process("alice", "web");
    let alice = Agent { account: "torq-agent-alice".into(), person: "alice".into(), project: None };
    let projects = torq_model_proxy::Projects { web: true, sign_in: false, cgroups: cgroups.path().into(), accounts: [(me(), alice)].into() };
    // No agent's account at all is this test's: the projects' account is enough, and is all that counts here.
    let (head, body, record) = asked_on_projects_socket(false, projects).await;
    // Allowed (projects' web is open), and not reached (this test's way out reaches nothing).
    assert!(head.starts_with("HTTP/1.1 502 "), "{head}{body}");
    let line: serde_json::Value = serde_json::from_str(record.lines().next().expect("recorded")).unwrap();
    assert_eq!((line["project"].as_str(), line["person"].as_str(), line["agent"].as_str(), line["host"].as_str(), line["allowed"].as_bool()), (Some("web"), Some("alice"), Some("torq-agent-alice"), Some("example.org"), Some(true)), "{record}");
}

/// Claude Code's sign-in host, with the projects' web closed: allowed to a project's VM where Claude Code is a harness,
/// refused where it is not (the audit of 2026-12-18, L2: no longer open to every agent).
#[tokio::test]
async fn a_projects_vm_reaches_the_sign_in_only_where_claude_code_is_a_harness() {
    for (sign_in, want, allowed) in [(true, "HTTP/1.1 502 ", true), (false, "HTTP/1.1 403 ", false)] {
        let cgroups = a_projects_unit_holding_this_process("alice", "web");
        let alice = Agent { account: "torq-agent-alice".into(), person: "alice".into(), project: None };
        let projects = torq_model_proxy::Projects { web: false, sign_in, cgroups: cgroups.path().into(), accounts: [(me(), alice)].into() };
        let (head, body, record) = asked_on_projects_socket_for(false, projects, "platform.claude.com:443").await;
        assert!(head.starts_with(want), "sign_in {sign_in}: {head}{body}");
        let line: serde_json::Value = serde_json::from_str(record.lines().next().expect("recorded")).unwrap();
        assert_eq!((line["project"].as_str(), line["allowed"].as_bool()), (Some("web"), Some(allowed)), "{record}");
    }
}

/// The person's agent's own account is no project's VM, even with its process in a project's unit of that person's:
/// what makes a caller a project is the projects' account (the audit of 2026-12-18, M1: were the agent's account
/// taken here, the agent would have the web that projects have). Nor is the projects' account one in a unit of
/// another person's project, or in no project's unit.
#[tokio::test]
async fn an_agents_account_is_no_project_whatever_unit_its_process_is_in() {
    let alice = Agent { account: "torq-agent-alice".into(), person: "alice".into(), project: None };
    // This test's account is alice's agent, and only that; its process is in alice's project's unit.
    let cgroups = a_projects_unit_holding_this_process("alice", "web");
    let projects = torq_model_proxy::Projects { web: true, sign_in: false, cgroups: cgroups.path().into(), accounts: HashMap::new() };
    let (head, body, record) = asked_on_projects_socket(true, projects).await;
    assert!(head.starts_with("HTTP/1.1 403 ") && body.contains("the caller is none"), "{head}{body}");
    assert_eq!(record, "", "nothing was recorded");
    // The projects' account of alice, in a unit of bob's project: not alice's project, and not bob's account.
    let cgroups = a_projects_unit_holding_this_process("bob", "web");
    let projects = torq_model_proxy::Projects { web: true, sign_in: false, cgroups: cgroups.path().into(), accounts: [(me(), alice.clone())].into() };
    let (head, body, _) = asked_on_projects_socket(false, projects).await;
    assert!(head.starts_with("HTTP/1.1 403 ") && body.contains("the caller is none"), "{head}{body}");
    // And in no project's unit at all.
    let cgroups = tempfile::tempdir().unwrap();
    let projects = torq_model_proxy::Projects { web: true, sign_in: false, cgroups: cgroups.path().into(), accounts: [(me(), alice)].into() };
    let (head, body, _) = asked_on_projects_socket(false, projects).await;
    assert!(head.starts_with("HTTP/1.1 403 ") && body.contains("the caller is none"), "{head}{body}");
}

#[test]
fn the_projects_accounts_are_the_accounts_the_machine_says_and_never_an_agents() {
    let passwd = "root:x:0:0::/root:/bin/sh\ntorq-agent-alice:x:994:991::/var/lib/torq-agent-alice:/sbin/nologin\ntorq-project-alice:x:993:990::/var/empty:/sbin/nologin\nalice:x:1000:100::/home/alice:/bin/zsh\ntorq-project-root:x:0:0::/:/bin/sh\ntorq-project-carol:x:1001:100::/home/c:/bin/sh\ntorq-agent-dave:x:992:989::/var/lib/torq-agent-dave:/sbin/nologin\ntorq-project-dave:x:992:989::/var/empty:/sbin/nologin\ntorq-project-erin:x:991:988::/var/empty:/sbin/nologin\n";
    let map = |pairs: &[(&str, &str)]| pairs.iter().map(|(a, p)| (a.to_string(), p.to_string())).collect::<BTreeMap<_, _>>();
    let agent = |uid: u32, person: &str| (uid, Agent { account: format!("torq-agent-{person}"), person: person.into(), project: None });
    let agents: HashMap<u32, Agent> = [agent(994, "alice"), agent(992, "dave"), agent(900, "root"), agent(901, "carol")].into();
    let ok = torq_model_proxy::projects_by_uid(passwd, &map(&[("torq-project-alice", "alice")]), &agents).unwrap();
    // By the projects' account's own uid; what it stands for is the person's agent, in a project.
    assert_eq!(ok.get(&993), Some(&Agent { account: "torq-agent-alice".into(), person: "alice".into(), project: None }));
    assert_eq!(ok.len(), 1, "the agent's own uid is not among them");
    for (account, person, why) in [
        ("torq-project-bob", "bob", "bob has no agent"),
        ("torq-agent-alice", "alice", "not the projects' account"),
        ("torq-project-alice", "dave", "not the projects' account"),
        ("torq-project-root", "root", "uid 0"),
        ("torq-project-carol", "carol", "uid 1001"),
        ("torq-project-dave", "dave", "which is an agent's"),
        ("torq-project-erin", "erin", "erin has no agent"),
        ("torq-project-", "", "not the projects' account"),
    ] {
        let e = torq_model_proxy::projects_by_uid(passwd, &map(&[(account, person)]), &agents).unwrap_err();
        assert!(e.contains(why), "{account}: {e}");
    }
    let gone = torq_model_proxy::projects_by_uid("root:x:0:0::/root:/bin/sh\n", &map(&[("torq-project-alice", "alice")]), &agents).unwrap_err();
    assert!(gone.contains("not an account on this machine"), "{gone}");
}

#[test]
fn without_an_authority_there_is_no_tls() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("none.pem"), "").unwrap();
    assert!(tls(&d.path().join("none.pem")).is_err(), "an empty list of authorities trusts no one: refused, not taken as everyone");
    assert!(tls(&d.path().join("missing.pem")).is_err());
    assert!(tls(&fixture("ca.pem")).is_ok());
}

/// By hand, never in a build: the proxy as it runs on a machine (the real model's service, the machine's own
/// authorities, the real way out), but with whoever runs this as alice's agent, the record in the folder
/// `TORQ_BY_HAND` names, on the port `TORQ_BY_HAND_PORT` names, and the sites `TORQ_BY_HAND_HOSTS` lists
/// (commas). How the real Claude Code was put through it once (docs/HARNESS-AS-A-SYSTEM.md).
#[tokio::test]
#[ignore = "by hand: asks the real model's service, with the sign-in of whoever runs it"]
async fn by_hand() {
    let record = PathBuf::from(std::env::var("TORQ_BY_HAND").expect("TORQ_BY_HAND: a folder for the record"));
    std::fs::create_dir_all(record.join("alice")).unwrap();
    let port: u16 = std::env::var("TORQ_BY_HAND_PORT").expect("TORQ_BY_HAND_PORT").parse().unwrap();
    let hosts = std::env::var("TORQ_BY_HAND_HOSTS").unwrap_or_default().split(',').filter(|h| !h.is_empty()).map(String::from).collect();
    let proxy = Arc::new(Proxy {
        agents: [(me(), Agent { account: "torq-agent-alice".into(), person: "alice".into(), project: None })].into(),
        policy: Policy { hosts, web: false, model: torq_model_proxy::MODEL.into(), extra_models: vec![] },
        upstream: Upstream { name: torq_model_proxy::MODEL.into(), at: format!("{}:443", torq_model_proxy::MODEL), tls: tls(Path::new(torq_model_proxy::AUTHORITIES)).unwrap() },
        recorder: record::Recorder::new(record, record::Bounds::default()),
        dial: torq_model_proxy::outside(),
        busy: Mutex::default(),
        limits: Limits::default(),
        open: Mutex::default(),
        budget: torq_model_proxy::read::Budget::new(torq_model_proxy::RECORD_BUDGET),
        conversations: Mutex::default(),
        keys: torq_model_proxy::key::Keys::new(torq_model_proxy::key::broker(), Duration::from_secs(torq_wire::secrets::MODEL_KEY_SECONDS), Duration::from_secs(torq_model_proxy::key::NONE_SECONDS)),
        local: None,
        projects: None,
        openai_upstreams: HashMap::new(),
        pinned_model: None,
    });
    proxy.serve(TcpListener::bind(("127.0.0.1", port)).await.unwrap()).await.unwrap();
}

#[test]
fn the_settings_are_read_exactly() {
    let s: torq_model_proxy::Settings = serde_json::from_str(r#"{"port":7801,"agents":{"torq-agent-alice":"alice"},"hosts":["github.com"],"web":false,"local":true}"#).unwrap();
    assert!(s.local);
    assert_eq!((s.port, s.agents.len(), s.hosts.as_slice(), s.web), (7801, 1, ["github.com".to_string()].as_slice(), false));
    // A word the proxy does not know is a refusal, not something passed over: a setting it would not honour.
    assert!(serde_json::from_str::<torq_model_proxy::Settings>(r#"{"port":7801,"agents":{},"hosts":[],"web":false,"local":false,"upstream":"https://elsewhere.example"}"#).is_err());
    // And nothing has a default: a file that does not say whether the web is open is refused.
    assert!(serde_json::from_str::<torq_model_proxy::Settings>(r#"{"port":7801,"agents":{},"hosts":[]}"#).is_err());
    // Nor one that does not say whether a local model answers (ADR-061).
    assert!(serde_json::from_str::<torq_model_proxy::Settings>(r#"{"port":7801,"agents":{},"hosts":[],"web":false}"#).is_err());
}

#[test]
fn it_listens_only_on_the_socket_systemd_hands_over() {
    use torq_model_proxy::inherited;
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    // Kept open to the end: dropped, its port could be handed out again to `other` below, which would then be on
    // the same port and be accepted (a flake seen on GitHub, PR #20, 2026-12-20).
    let kept = inherited(Ok(Some(l)), port).unwrap();
    let none = inherited(Ok(None), 7801).unwrap_err();
    assert!(none.contains("never listens by itself"), "{none}");
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let e = inherited(Ok(Some(other)), port).unwrap_err();
    assert!(e.contains("not 127.0.0.1:"), "a socket on another port is refused: {e}");
    assert!(inherited(Err(std::io::Error::other("a datagram socket")), 7801).is_err());
    drop(kept);
}

/// The local model, standing in (ADR-061): llama.cpp's server on a unix socket in `dir`, which writes down each
/// request's head and body and answers each with a short stream in the OpenAI shape, as llama.cpp's is.
async fn local_model(dir: &Path) -> (PathBuf, mpsc::UnboundedReceiver<Got>) {
    let socket = dir.join("llm.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let head_end = loop {
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    let mut piece = [0u8; 4096];
                    let n = s.read(&mut piece).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&piece[..n]);
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let length: usize = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                let mut body = buf[head_end..].to_vec();
                while body.len() < length {
                    let mut piece = [0u8; 4096];
                    let n = s.read(&mut piece).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&piece[..n]);
                }
                let _ = tx.send(Got { head, body });
                let events = LOCAL_STREAM.as_bytes();
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nServer: llama.cpp\r\nContent-Length: {}\r\n\r\n", events.len()).as_bytes()).await;
                let _ = s.write_all(events).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (socket, rx)
}

const LOCAL_STREAM: &str = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Once upon \"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"a time.\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":4}}\n\ndata: [DONE]\n\n";
const LOCAL_QUESTION: &str = r#"{"model":"stories260k","stream":true,"messages":[{"role":"system","content":"You are opencode."},{"role":"user","content":"tell me a story"}]}"#;

/// A request to the local model as opencode makes one, with a credential, a cookie and a caller's claims besides.
fn to_local(method: &str, path: &str, body: &str) -> Vec<u8> {
    format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:7801\r\nAuthorization: Bearer SECRET-TOKEN\r\nx-api-key: SECRET-KEY\r\nCookie: c=SECRET-COOKIE\r\nx-session-affinity: ses_0abc\r\nUser-Agent: opencode/1.15.10\r\nX-Torq-Person: bob\r\nAccept: */*\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

/// The local model (ADR-061): `POST /local/v1/chat/completions` is passed to its socket as `POST /v1/chat/completions`
/// with the headers it needs and nothing else, its answer streams back as it came, and the line records it as one to
/// the local model, read as one to Anthropic's is. Anthropic's service is never asked.
#[tokio::test]
async fn the_local_model_is_asked_on_its_socket_and_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let (socket, mut heard) = local_model(dir.path()).await;
    let (model, mut got) = model("model.pem", "model.key", vec![]).await;
    let p = proxy_at(model, true, closed(), dial_to(None), Limits::default(), Some(socket)).await;

    let (head, body) = ask(p.at, &to_local("POST", "/local/v1/chat/completions?x=SECRET-QUERY", LOCAL_QUESTION)).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert!(head.to_ascii_lowercase().contains("content-type: text/event-stream"), "{head}");
    assert_eq!(String::from_utf8(body).unwrap(), LOCAL_STREAM, "the answer, byte for byte");

    let sent = heard.recv().await.unwrap();
    assert!(sent.head.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"), "asked as llama.cpp's own path, no query: {}", sent.head);
    let names: Vec<String> = sent.head.lines().skip(1).filter(|l| !l.is_empty()).map(|l| l.split(':').next().unwrap().to_ascii_lowercase()).collect();
    let mut names = names;
    names.sort();
    assert_eq!(names, ["accept", "content-length", "content-type", "host"], "only what it needs: {}", sent.head);
    assert!(sent.head.to_ascii_lowercase().contains("host: localhost\r\n"));
    assert!(!sent.head.contains("SECRET"));
    assert_eq!(sent.body, LOCAL_QUESTION.as_bytes());
    assert!(tokio::time::timeout(Duration::from_millis(300), got.recv()).await.is_err(), "Anthropic's service was not asked");

    let record = lines(p.record.path(), "alice");
    assert_eq!(record.len(), 1);
    let Line::Request(r) = &record[0].line else { panic!("a request's line: {:?}", record[0]) };
    assert!(r.local, "marked as the local model's");
    assert_eq!((r.agent.as_str(), r.method.as_str(), r.path.as_str(), r.model.as_deref(), r.session.as_deref()), ("torq-agent-alice", "POST", "/local/v1/chat/completions", Some("stories260k"), Some("ses_0abc")));
    assert_eq!((r.outcome, r.status, r.sent, r.received), (Outcome::Complete, Some(200), LOCAL_QUESTION.len() as u64, LOCAL_STREAM.len() as u64));
    assert_eq!(r.new, [Item::Other { what: "system-message".into() }, Item::Text { text: "tell me a story".into(), cut_from: None }], "the engine's own message by its kind (its words are its instructions), then the question");
    assert_eq!(r.answer, [Item::Text { text: "Once upon a time.".into(), cut_from: None }]);
    assert_eq!((r.tokens, r.stop.as_deref()), (Some(Tokens { input: 9, cache_read: 0, cache_write: 0, output: 4 }), Some("length")));
    assert_eq!(r.system.as_ref().and_then(|s| s.text.as_deref()), Some("You are opencode."));
    assert!(r.key.is_none() && r.unread.is_empty());
    assert!(!everything(p.record.path()).contains("SECRET"));
}

/// Anything else under `/local` is refused in words and recorded, and the local model's socket is not reached: its
/// other routes (raw completions, slots, settings, its Anthropic-shaped API, its models) are none of the agent's.
#[tokio::test]
async fn anything_else_asked_of_the_local_model_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (socket, mut heard) = local_model(dir.path()).await;
    let (model, mut got) = model("model.pem", "model.key", vec![]).await;
    let p = proxy_at(model, true, closed(), dial_to(None), Limits::default(), Some(socket)).await;
    let refused = [
        ("GET", "/local/v1/chat/completions"),
        ("POST", "/local/v1/completions"),
        ("POST", "/local/completion"),
        ("POST", "/local/v1/messages"),
        ("GET", "/local/v1/models"),
        ("POST", "/local/slots/0?action=save"),
        ("POST", "/local/props"),
        ("POST", "/local/lora-adapters"),
        ("POST", "/local/v1/chat/completions/"),
        ("POST", "/local/../v1/chat/completions"),
        ("POST", "/local"),
    ];
    for (method, path) in refused {
        let (head, body) = ask(p.at, &to_local(method, path, LOCAL_QUESTION)).await;
        assert!(head.starts_with("HTTP/1.1 404 "), "{method} {path}: {head}");
        assert!(String::from_utf8_lossy(&body).contains("asked one way only, POST /local/v1/chat/completions"), "{method} {path}");
    }
    assert!(tokio::time::timeout(Duration::from_millis(300), heard.recv()).await.is_err(), "the local model was not reached");
    assert!(tokio::time::timeout(Duration::from_millis(100), got.recv()).await.is_err(), "nor Anthropic's service");
    let record = lines(p.record.path(), "alice");
    assert_eq!(record.len(), refused.len(), "each refusal recorded");
    for (entry, (method, _)) in record.iter().zip(refused) {
        let Line::Request(r) = &entry.line else { panic!() };
        assert!(r.local && r.outcome == Outcome::Refused && r.method == method && r.error.as_deref().is_some_and(|e| e.contains("is refused")), "{r:?}");
    }

    // The control: the one way is answered.
    let (head, _) = ask(p.at, &to_local("POST", "/local/v1/chat/completions", LOCAL_QUESTION)).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
}

/// Where the machine has no local model, every `/local` request is refused in words and recorded; and where the model
/// is not running, the request is said not to have reached it.
#[tokio::test]
async fn no_local_model_or_one_not_running_is_said() {
    let (model, mut got) = model("model.pem", "model.key", vec![]).await;
    let p = proxy(model, true, closed(), dial_to(None)).await;
    let (head, body) = ask(p.at, &to_local("POST", "/local/v1/chat/completions", LOCAL_QUESTION)).await;
    assert!(head.starts_with("HTTP/1.1 404 "), "{head}");
    assert!(String::from_utf8_lossy(&body).contains("this machine has no local model"));
    assert!(tokio::time::timeout(Duration::from_millis(300), got.recv()).await.is_err(), "not passed to Anthropic's service instead");
    let Line::Request(r) = &lines(p.record.path(), "alice")[0].line else { panic!() };
    assert!(r.local && r.outcome == Outcome::Refused);

    let dir = tempfile::tempdir().unwrap();
    let p = proxy_at(model, true, closed(), dial_to(None), Limits::default(), Some(dir.path().join("llm.sock"))).await;
    let (head, body) = ask(p.at, &to_local("POST", "/local/v1/chat/completions", LOCAL_QUESTION)).await;
    assert!(head.starts_with("HTTP/1.1 502 "), "{head}");
    assert!(String::from_utf8_lossy(&body).contains("the local model on this machine was not reached"));
    let Line::Request(r) = &lines(p.record.path(), "alice")[0].line else { panic!() };
    assert!(r.local && r.outcome == Outcome::NotReached);
}

/// ADR-064: OpenAI-compatible routes (`/openai/v1/chat/completions`, `/openrouter/v1/chat/completions`,
/// `/custom/v1/chat/completions`) substitute Bearer keys from the broker, rewrite the path to the provider's
/// upstream path, refuse non-chat paths and server-side web-search tools when web is closed, and record in
/// the OpenAI dialect.
#[tokio::test]
async fn openai_compatible_routes_substitute_bearer_keys_and_record() {
    use torq_wire::secrets::MODEL_KEY_PLACEHOLDER;
    let body = r#"{"model":"gpt-4o","messages":[{"role":"user","content":"hi"}]}"#;
    let reply = r#"{"choices":[{"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":2}}"#;
    let (m, mut got) = model(
        "model.pem",
        "model.key",
        vec![Script::Whole("Content-Type: application/json\r\n", reply.as_bytes().to_vec())],
    )
    .await;
    let p = proxy(m, true, closed(), dial_to(None)).await;

    let make = |path: &str, auth: &str, payload: &str| {
        format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:7801\r\nAuthorization: {auth}\r\nx-torq-session: torq-s1\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        )
        .into_bytes()
    };

    // Unconfigured /custom is refused 404.
    let (head, resp) = ask(p.at, &make("/custom/v1/chat/completions", &format!("Bearer {MODEL_KEY_PLACEHOLDER}"), body)).await;
    assert!(head.starts_with("HTTP/1.1 404 "), "{head}");
    assert!(String::from_utf8_lossy(&resp).contains("no Custom model endpoint"));

    // Non-chat path under /openai is refused 404.
    let (head, _) = ask(p.at, &make("/openai/v1/models", &format!("Bearer {MODEL_KEY_PLACEHOLDER}"), body)).await;
    assert!(head.starts_with("HTTP/1.1 404 "), "{head}");

    // Server-side web_search_options refused 403 while web is closed.
    let ws_body = r#"{"model":"gpt-4o","web_search_options":{},"messages":[{"role":"user","content":"hi"}]}"#;
    let (head, _) = ask(p.at, &make("/openai/v1/chat/completions", &format!("Bearer {MODEL_KEY_PLACEHOLDER}"), ws_body)).await;
    assert!(head.starts_with("HTTP/1.1 403 "), "{head}");

    // Missing OpenAI key -> 401 OpenAI JSON error.
    let (head, resp) = ask(p.at, &make("/openai/v1/chat/completions", &format!("Bearer {MODEL_KEY_PLACEHOLDER}"), body)).await;
    assert!(head.starts_with("HTTP/1.1 401 "), "{head}");
    assert!(String::from_utf8_lossy(&resp).contains("no OpenAI API key"), "{}", String::from_utf8_lossy(&resp));

    // With key set -> substituted as `Authorization: Bearer SECRET-OAI`, relayed to `/api/v1/chat/completions` for OpenRouter, recorded with session `torq-s1`.
    p.key.lock().unwrap().0 = Some("SECRET-OAI".into());
    let (head, resp) = ask(p.at, &make("/openrouter/v1/chat/completions", &format!("Bearer {MODEL_KEY_PLACEHOLDER}"), body)).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert_eq!(String::from_utf8(resp).unwrap(), reply);

    let sent = got.recv().await.unwrap();
    assert!(sent.head.starts_with("POST /api/v1/chat/completions HTTP/1.1\r\n"), "{}", sent.head);
    assert!(sent.head.contains("Authorization: Bearer SECRET-OAI\r\n") || sent.head.to_ascii_lowercase().contains("authorization: bearer secret-oai\r\n"), "{}", sent.head);
    assert!(!everything(p.record.path()).contains("SECRET-OAI"));

    let record = lines(p.record.path(), "alice");
    let Line::Request(r) = &record.last().unwrap().line else { panic!() };
    assert!(!r.local && r.outcome == Outcome::Complete && r.session.as_deref() == Some("torq-s1"));
    assert_eq!(r.answer, [Item::Text { text: "hello".into(), cut_from: None }]);
}

#[test]
fn custom_endpoint_parsing() {
    use torq_model_proxy::parse_custom_endpoint;
    assert_eq!(parse_custom_endpoint("https://llm.example.com/v1").unwrap(), ("llm.example.com".into(), 443, "/v1/chat/completions".into()));
    assert_eq!(parse_custom_endpoint("https://llm.example.com:8443/api/v1/").unwrap(), ("llm.example.com".into(), 8443, "/api/v1/chat/completions".into()));
    assert_eq!(parse_custom_endpoint("https://llm.example.com").unwrap(), ("llm.example.com".into(), 443, "/v1/chat/completions".into()));
    for bad in ["http://llm.example.com/v1", "https://user:pass@llm.example.com/v1", "https://llm.example.com/v1?x=1", "https://llm.example.com/../v1", "https://llm.example.com:0/v1", "https://127.0.0.1/v1", "https://169.254.169.254/v1", "https://192.168.1.10:8443/v1", "https://[::1]/v1", "https://127.1/v1", "https://2130706433/v1", "https://0x7f000001/v1", "https://10.0x1/v1", "https://[2606:4700::1111]:8443/v1", "https://2606:4700::1111:443/v1"] {
        assert!(parse_custom_endpoint(bad).is_err(), "{bad}");
    }
}
