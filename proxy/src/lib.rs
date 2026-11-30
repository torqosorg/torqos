//! torq-model-proxy (ADR-057): the one way out of an agent's account.
//!
//! It listens on this machine only (127.0.0.1). Two things arrive there, both from a person's agent account
//! (`torq-agent-<person>`), which the kernel names (`who`), never the caller:
//!
//! - **A request to the model** (the engine's `ANTHROPIC_BASE_URL` is this proxy): passed to the model's
//!   service over TLS as it came, the answer passed back as it streams, and one line written to the person's
//!   record when it ends (`relay`, `read`, `record`). Nothing is changed on the way but what HTTP says belongs
//!   to one connection (`HOP`) and the name of the host asked. No credential is kept, logged or looked at.
//! - **A site to reach** (`CONNECT`, the engine's `HTTPS_PROXY` is this proxy too): allowed or refused by the
//!   owner's settings (`policy`), recorded either way, and where allowed, bytes carried both ways unseen.
//!
//! HTTP is hyper's and TLS is rustls's: nothing of either protocol is parsed here.

// No unsafe code and no dead code, ever (docs/DECISIONS.md ADR-020).
#![forbid(unsafe_code)]
#![forbid(dead_code)]

pub mod key;
pub mod local;
pub mod outside;
pub mod policy;
pub mod project;
pub mod read;
pub mod record;
pub mod time;
pub mod who;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Empty, Full};
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::header::{HeaderValue, CONTENT_ENCODING, CONTENT_TYPE, HOST};
use hyper::{Method, Request, Response, StatusCode, Version};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;
use torq_wire::activity::{self, Line, Outcome, Why};

/// The model's service: the one place a request to the model is passed to. Never chosen by a caller, and not a
/// setting.
pub const MODEL: &str = torq_wire::secrets::Provider::Anthropic.host();
/// The machine's own list of the authorities whose certificates it accepts (NixOS's).
pub const AUTHORITIES: &str = "/etc/ssl/certs/ca-certificates.crt";
/// How many requests and sites one agent has under way at once. More are refused, and said so.
pub const MAX_AT_ONCE: usize = 64;
/// How long a connection out may take to be made.
pub const CONNECT_WAIT: Duration = Duration::from_secs(30);
/// How long a caller has to send a request's head (its first line and its headers), counted from when the
/// proxy waits for one: on a new connection, and on one kept open after an answer. Past it, the connection is
/// closed: a caller that sends nothing, or a byte at a time, holds nothing for longer (`Limits::head_wait`).
pub const HEAD_WAIT: Duration = Duration::from_secs(30);
/// How many connections one agent may have open to the proxy at once (`Limits::each`). Each request or site
/// under way is one (`MAX_AT_ONCE`), with room for those being opened and closed.
pub const MAX_CONNECTIONS_EACH: usize = 2 * MAX_AT_ONCE;
/// How many connections may be open to the proxy at once, from every agent together (`Limits::all`). Each may
/// hold one more, out to the model or a site: twice this stays well under the unit's limit of open files
/// (`LimitNOFILE`, 8192, modules/model-proxy.nix).
pub const MAX_CONNECTIONS: usize = 2048;
/// How much the record may hold at once, in bytes, every agent's requests under way together (`read::Budget`):
/// what is kept of each request's body and of each answer to be read. A quarter of the unit's memory limit
/// (`MemoryMax`, 2 GiB, modules/model-proxy.nix), leaving room for reading what is held (a request's parts are read
/// at its end, one message at a time) and for everything else. Past it, what comes is passed on unread, and said.
pub const RECORD_BUDGET: usize = 512 * 1024 * 1024;

/// The bounds a caller's connections are held to: `HEAD_WAIT`, `MAX_CONNECTIONS_EACH`, `MAX_CONNECTIONS`
/// (smaller in tests).
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub head_wait: Duration,
    pub each: usize,
    pub all: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { head_wait: HEAD_WAIT, each: MAX_CONNECTIONS_EACH, all: MAX_CONNECTIONS }
    }
}

/// The connections open now: in all, and each agent's.
#[derive(Debug, Default)]
pub struct Open {
    all: usize,
    each: HashMap<u32, usize>,
}

/// The headers HTTP says belong to one connection, not to the request: never passed on, either way
/// (RFC 9110, 7.6.1). Everything else is passed as it came.
pub const HOP: [&str; 9] = ["connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "proxy-connection", "te", "trailer", "transfer-encoding", "upgrade"];
/// The headers the engine names its conversation and its helpers by: the only headers' values the record keeps.
const SESSION: &str = "x-claude-code-session-id";
const AGENT_ID: &str = "x-claude-code-agent-id";
const PARENT_AGENT_ID: &str = "x-claude-code-parent-agent-id";
/// opencode's name for its conversation (ADR-058, ADR-061): taken as the conversation where Claude Code's is not given.
const OPENCODE_SESSION: &str = "x-session-affinity";

/// An agent's account, the person it serves, and the project whose VM is connected, where one is (ADR-062 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub account: String,
    pub person: String,
    pub project: Option<String>,
}

/// What the proxy is given by the machine's configuration (`/etc/torq/model-proxy.json`, written by
/// `modules/model-proxy.nix`; no agent can propose it, and the configuration tree cannot set the file).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Where it listens, on 127.0.0.1.
    pub port: u16,
    /// Each agent account and its person.
    pub agents: BTreeMap<String, String>,
    /// The sites the owner lets the agents reach.
    pub hosts: Vec<String>,
    /// Whether the web is open to them.
    pub web: bool,
    /// Projects' VMs (ADR-062 4), where a harness is enabled: whether the web is open to them. Their socket is the
    /// second systemd hands over.
    #[serde(default)]
    pub projects: Option<ProjectSettings>,
    /// Whether a local model answers on this machine (ADR-061), at `local::SOCKET`.
    pub local: bool,
}

/// The agents by uid, as `/etc/passwd` (its text) has them. Each must be what an agent's account is: named for
/// its person, a system account, never root. Anything else and the proxy does not start.
pub fn agents_by_uid(passwd: &str, agents: &BTreeMap<String, String>) -> Result<HashMap<u32, Agent>, String> {
    let mut by_uid = HashMap::new();
    for (account, person) in agents {
        let plain = !person.is_empty() && person.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !plain || *account != format!("torq-agent-{person}") {
            return Err(format!("{account} is not the agent account of a person named {person:?}"));
        }
        let uid = passwd.lines().find_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            (f.len() > 2 && f[0] == account).then(|| f[2].parse::<u32>().ok()).flatten()
        });
        match uid {
            Some(uid) if uid != 0 && uid < 1000 => by_uid.insert(uid, Agent { account: account.clone(), person: person.clone(), project: None }),
            Some(uid) => return Err(format!("{account} has uid {uid}: not a system account, so not an agent's")),
            None => return Err(format!("{account} is not an account on this machine")),
        };
    }
    Ok(by_uid)
}

/// TLS as the proxy speaks it to the model's service: certificates checked against the authorities in
/// `authorities` (a file of them, PEM), HTTP/1.1.
pub fn tls(authorities: &Path) -> io::Result<Arc<ClientConfig>> {
    let mut roots = RootCertStore::empty();
    let certs: Vec<CertificateDer> = CertificateDer::pem_file_iter(authorities).map_err(io::Error::other)?.filter_map(Result::ok).collect();
    roots.add_parsable_certificates(certs);
    if roots.is_empty() {
        return Err(io::Error::other(format!("no certificate authority in {}", authorities.display())));
    }
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().map_err(io::Error::other)?.with_root_certificates(roots).with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// The model's service as the proxy reaches it.
pub struct Upstream {
    /// Its name: what its certificate must be for, and the host it is asked as.
    pub name: String,
    /// Where it is connected to (`api.anthropic.com:443`).
    pub at: String,
    pub tls: Arc<ClientConfig>,
}

/// How a site is connected to for an agent: its name, the port, and whether the owner listed it.
pub type Dial = Arc<dyn Fn(String, u16, bool) -> Pin<Box<dyn Future<Output = io::Result<TcpStream>> + Send>> + Send + Sync>;

/// The real way out: the name looked up, each address judged (`policy::address_ok`), the first that answers
/// taken. An address that may not be reached is "permission denied", which the caller is told in words.
pub fn outside() -> Dial {
    Arc::new(|host, port, listed| {
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port)).await?.collect();
            // The machine as the network sees it now: its addresses and networks change (a laptop moves).
            let local = policy::Local::read();
            let allowed: Vec<SocketAddr> = found.iter().copied().filter(|a| policy::address_ok(a.ip(), listed, &local)).collect();
            if allowed.is_empty() && !found.is_empty() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let mut last = io::Error::from(io::ErrorKind::NotFound);
            for a in allowed {
                match tokio::time::timeout(CONNECT_WAIT, TcpStream::connect(a)).await {
                    Ok(Ok(s)) => return Ok(s),
                    Ok(Err(e)) => last = e,
                    Err(_) => last = io::ErrorKind::TimedOut.into(),
                }
            }
            Err(last)
        })
    })
}

/// What the proxy sends back: an answer's body as it streams, or words of its own.
type Passed = BoxBody<Bytes, hyper::Error>;

/// The proxy.
pub struct Proxy {
    pub agents: HashMap<u32, Agent>,
    pub policy: policy::Policy,
    pub upstream: Upstream,
    pub recorder: record::Recorder,
    pub dial: Dial,
    /// How much each agent has under way.
    pub busy: Mutex<HashMap<u32, Arc<Semaphore>>>,
    /// The bounds of a caller's connections.
    pub limits: Limits,
    /// The connections open now.
    pub open: Mutex<Open>,
    /// What the record holds at once, every request under way together (`RECORD_BUDGET`).
    pub budget: read::Budget,
    /// What each conversation sent before (a change of what came before, of the engine's instructions).
    pub conversations: Mutex<read::Conversations>,
    /// The model's key for each agent whose requests ask for TorqOS's (ADR-059), held a short while.
    pub keys: key::Keys,
    /// Where the local model listens, where there is one (ADR-061, `local::SOCKET`).
    pub local: Option<std::path::PathBuf>,
    /// Projects' VMs, where this machine serves them (ADR-062 4): on a socket of their own (`serve_projects`).
    pub projects: Option<Projects>,
}

/// Words of the proxy's own, as an answer.
fn words(status: StatusCode, text: String) -> Response<Passed> {
    let mut r = Response::new(Full::new(Bytes::from(text)).map_err(|never| match never {}).boxed());
    *r.status_mut() = status;
    r.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    r
}

/// Words of the proxy's own in the shape of the model service's own errors (`{"type":"error","error":{…}}`), so an
/// engine reports them as it reports the service's: with no key, 401 and `authentication_error` (ADR-059); a request
/// that would have the service reach the network for the agent, 403 and `permission_error`.
fn anthropic_error(status: StatusCode, kind: &str, why: &str) -> Response<Passed> {
    let body = serde_json::json!({ "type": "error", "error": { "type": kind, "message": why } }).to_string();
    let mut r = Response::new(Full::new(Bytes::from(body)).map_err(|never| match never {}).boxed());
    *r.status_mut() = status;
    r.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r
}

/// What a caller that is not an agent's account is told.
const NOT_AN_AGENT: &str = "TorqOS: this is the way out for the agents' accounts (torq-agent-<person>), and you are not one. Your own programs reach the network directly.\n";

/// Words of the proxy's own, written to a connection once, without waiting, and the connection closed: nothing
/// of what the caller sent is read. Its sending side is shut first, so that the words and their end reach the
/// caller before the kernel answers anything it sent unread with a reset.
fn turn_away(stream: TcpStream, status: StatusCode, text: &str) {
    let answer = format!("HTTP/1.1 {} {}\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", status.as_u16(), status.canonical_reason().unwrap_or(""), text.len());
    let _ = stream.try_write(answer.as_bytes());
    if let Ok(s) = stream.into_std() {
        let _ = s.shutdown(std::net::Shutdown::Write);
    }
}

/// The same, on projects' socket: written once the socket may be written (bounded, as the head is), then closed.
async fn turn_away_unix(mut stream: tokio::net::UnixStream, status: StatusCode, text: &str) {
    use tokio::io::AsyncWriteExt;
    let answer = format!("HTTP/1.1 {} {}\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", status.as_u16(), status.canonical_reason().unwrap_or(""), text.len());
    let _ = tokio::time::timeout(HEAD_WAIT, async {
        let _ = stream.write_all(answer.as_bytes()).await;
        let _ = stream.shutdown().await;
    })
    .await;
}

/// Projects' VMs as this machine serves them (ADR-062 4).
#[derive(Debug, Clone)]
pub struct Projects {
    /// Whether the web is open to them (`torq agent projects web`, open unless the owner closes it).
    pub web: bool,
    /// Where the cgroup tree is, in which each project's VM's unit is found (`project::CGROUPS`; a test's own).
    pub cgroups: PathBuf,
}

/// What the proxy is given for projects (`/etc/torq/model-proxy.json`'s `projects`), where a harness is enabled.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSettings {
    pub web: bool,
}

/// The proxy's address as a project's guest has it (its forwarder, modules/agent-guest.nix): what a refusal names.
pub const PROJECT_PORT: u16 = 7801;

/// What a caller on the projects socket that is no project's VM is told.
const NOT_A_PROJECT: &str = "TorqOS: this is the model proxy's door for projects' VMs, and the caller is none (its process is in no project's unit of its agent's).\n";

/// A connection counted as open (`Open`) for as long as this is held.
struct Held {
    proxy: Arc<Proxy>,
    uid: u32,
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut open = self.proxy.open.lock().unwrap_or_else(|e| e.into_inner());
        open.all = open.all.saturating_sub(1);
        if let Some(n) = open.each.get_mut(&self.uid) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                open.each.remove(&self.uid);
            }
        }
    }
}

impl Proxy {
    /// Serves `listener`, for ever. Only on this machine's own address: anything else is refused before a
    /// connection is taken, since the kernel names a caller (`who`) only there.
    pub async fn serve(self: Arc<Self>, listener: TcpListener) -> io::Result<()> {
        let port = listener.local_addr()?;
        if !port.ip().is_loopback() {
            return Err(io::Error::other(format!("{port} is not this machine's own address (127.0.0.1): the model proxy listens nowhere else")));
        }
        loop {
            let (stream, peer) = match listener.accept().await {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("torq-model-proxy: a connection could not be taken: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let proxy = self.clone();
            tokio::spawn(async move {
                // Who is connected, read once, at once, while the connection is held: every request on it is
                // theirs. Anyone else is answered and closed before a byte of theirs is read.
                let who = stream.local_addr().ok().and_then(|local| who::caller(peer, local)).and_then(|uid| proxy.agents.get(&uid).map(|a| (uid, a.clone())));
                let Some((uid, agent)) = who else {
                    return turn_away(stream, StatusCode::FORBIDDEN, NOT_AN_AGENT);
                };
                let Some(held) = proxy.hold(uid) else {
                    return turn_away(stream, StatusCode::SERVICE_UNAVAILABLE, &proxy.too_many());
                };
                proxy.carry(stream, uid, agent, port.port()).await;
                drop(held);
            });
        }
    }

    /// Serves projects' VMs on `listener` (ADR-062 4), for ever: each connection a project's, as its unit says
    /// (`project::of_pid`), its agent's by the kernel's word (SO_PEERCRED), or turned away before a byte is read.
    pub async fn serve_projects(self: Arc<Self>, listener: tokio::net::UnixListener) -> io::Result<()> {
        let Some(projects) = self.projects.as_ref().map(|p| p.cgroups.clone()) else {
            return Err(io::Error::other("no projects are served here"));
        };
        loop {
            let stream = match listener.accept().await {
                Ok((s, _)) => s,
                Err(e) => {
                    eprintln!("torq-model-proxy: a project's connection could not be taken: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let (proxy, cgroups) = (self.clone(), projects.clone());
            tokio::spawn(async move {
                let cred = stream.peer_cred().ok();
                let who = cred.and_then(|c| {
                    let agent = proxy.agents.get(&c.uid())?.clone();
                    let pid = u32::try_from(c.pid()?).ok()?;
                    let (person, project) = project::of_pid(&cgroups, pid, [agent.person.as_str()])?;
                    (person == agent.person).then_some((c.uid(), Agent { project: Some(project), ..agent }))
                });
                let Some((uid, agent)) = who else {
                    // Said in the journal, for whoever looks: who it was, by the kernel's word.
                    eprintln!("torq-model-proxy: a caller on projects' socket is no project's VM, turned away (uid {}, pid {})", cred.map_or(-1, |c| i64::from(c.uid())), cred.and_then(|c| c.pid()).unwrap_or(-1));
                    return turn_away_unix(stream, StatusCode::FORBIDDEN, NOT_A_PROJECT).await;
                };
                let Some(held) = proxy.hold(uid) else {
                    return turn_away_unix(stream, StatusCode::SERVICE_UNAVAILABLE, &proxy.too_many()).await;
                };
                // The guest's address of the proxy, which a refusal names.
                proxy.carry(stream, uid, agent, PROJECT_PORT).await;
                drop(held);
            });
        }
    }

    /// The connection, served as HTTP: each request on it `agent`'s (with `uid`), until it ends.
    async fn carry<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static>(self: Arc<Self>, stream: S, uid: u32, agent: Agent, port: u16) {
        let head_wait = self.limits.head_wait;
        let service = hyper::service::service_fn(move |req| {
            let (proxy, agent) = (self.clone(), agent.clone());
            async move { Ok::<_, std::convert::Infallible>(proxy.answer(uid, agent, port, req).await) }
        });
        // A connection that ends badly is the caller's to notice; nothing of it is logged. A head that takes
        // longer than `head_wait`, on a new connection or one kept open, ends it (hyper's timer does that).
        let _ = hyper::server::conn::http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(head_wait)
            .preserve_header_case(true)
            .serve_connection(TokioIo::new(stream), service)
            .with_upgrades()
            .await;
    }

    /// What an agent with all the connections it may have is told.
    fn too_many(&self) -> String {
        format!("TorqOS: your agent has as many connections open to the model proxy as it may ({}), or all the agents together have. Try again when some have closed.\n", self.limits.each)
    }

    /// One more connection open for the agent with `uid`, counted until it is dropped; or none: the agent has as
    /// many as it may, or all the agents together have.
    fn hold(self: &Arc<Self>, uid: u32) -> Option<Held> {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let mine = open.each.get(&uid).copied().unwrap_or(0);
        if open.all >= self.limits.all || mine >= self.limits.each {
            return None;
        }
        open.all += 1;
        *open.each.entry(uid).or_default() += 1;
        Some(Held { proxy: self.clone(), uid })
    }

    /// One more thing under way for the agent with `uid`, or none: too many already.
    fn slot(&self, uid: u32) -> Option<OwnedSemaphorePermit> {
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        busy.entry(uid).or_insert_with(|| Arc::new(Semaphore::new(MAX_AT_ONCE))).clone().try_acquire_owned().ok()
    }

    async fn answer(self: Arc<Self>, uid: u32, agent: Agent, port: u16, req: Request<Incoming>) -> Response<Passed> {
        if !self.recorder.ready(&agent.person) {
            return words(StatusCode::SERVICE_UNAVAILABLE, format!("TorqOS: the record of what {}'s agent does cannot be written (is the disk full?), and nothing is passed on for it until it can be. An administrator can look: journalctl -u torq-model-proxy.\n", agent.person));
        }
        let Some(permit) = self.slot(uid) else {
            return words(StatusCode::SERVICE_UNAVAILABLE, format!("TorqOS: your agent has {MAX_AT_ONCE} requests under way through the model proxy already. Try again when some have ended.\n"));
        };
        if req.method() == Method::CONNECT {
            self.connect(agent, port, permit, req).await
        } else if req.uri().scheme().is_some() {
            words(StatusCode::FORBIDDEN, "TorqOS: your agent reaches sites as HTTPS only. A plain HTTP address is refused.\n".to_string())
        } else if local::is_local(req.uri().path()) {
            self.local(agent, permit, req).await
        } else {
            self.relay(agent, permit, req).await
        }
    }

    /// A site asked for (`CONNECT host:port`): judged, recorded, and where allowed, carried.
    async fn connect(self: Arc<Self>, agent: Agent, proxy_port: u16, permit: OwnedSemaphorePermit, req: Request<Incoming>) -> Response<Passed> {
        let (host, port) = match req.uri().authority() {
            Some(a) => (a.host().to_string(), a.port_u16().unwrap_or(0)),
            None => (String::new(), 0),
        };
        // A project's VM: the web as the owner says for projects; any other agent: as for the agents.
        let web = match (&agent.project, &self.projects) {
            (Some(_), Some(p)) => p.web,
            _ => self.policy.web,
        };
        let (allowed, why) = self.policy.decide_with(&host, port, web);
        let shown: String = host.chars().filter(|c| c.is_ascii_graphic()).take(activity::MAX_NAME).collect();
        let mut line = activity::Connect { time: time::rfc3339(time::now()), agent: agent.account.clone(), person: agent.person.clone(), project: agent.project.clone(), host: shown.clone(), port, allowed, why, reached: None };
        if !allowed {
            self.recorder.write(&agent.person, Line::Connect(line));
            return words(StatusCode::FORBIDDEN, policy::refusal(why, &shown, port, proxy_port));
        }
        let site = policy::site(&host).unwrap_or_default();
        match (self.dial)(site, port, why == Why::Listed).await {
            Ok(mut out) => {
                line.reached = Some(true);
                self.recorder.write(&agent.person, Line::Connect(line));
                tokio::spawn(async move {
                    // What passes from here is between the agent and the site, encrypted: carried, not seen.
                    if let Ok(upgraded) = hyper::upgrade::on(req).await {
                        let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(upgraded), &mut out).await;
                    }
                    drop(permit);
                });
                Response::new(Empty::new().map_err(|never| match never {}).boxed())
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                line.allowed = false;
                line.why = Why::Address;
                self.recorder.write(&agent.person, Line::Connect(line));
                words(StatusCode::FORBIDDEN, policy::refusal(Why::Address, &shown, port, proxy_port))
            }
            Err(e) => {
                line.reached = Some(false);
                self.recorder.write(&agent.person, Line::Connect(line));
                words(StatusCode::BAD_GATEWAY, format!("TorqOS: {shown} was not reached ({e}).\n"))
            }
        }
    }

    /// The request sent to the model's service, and its answer's beginning.
    async fn send(&self, req: Request<Asking>) -> Result<Response<Incoming>, String> {
        let tcp = tokio::time::timeout(CONNECT_WAIT, TcpStream::connect(self.upstream.at.as_str())).await.map_err(|_| "it did not answer in time".to_string())?.map_err(|e| e.to_string())?;
        let name = ServerName::try_from(self.upstream.name.clone()).map_err(|e| e.to_string())?;
        let tls = TlsConnector::from(self.upstream.tls.clone()).connect(name, tcp).await.map_err(|e| format!("its certificate or its encryption was not accepted: {e}"))?;
        let (mut sender, connection) = hyper::client::conn::http1::Builder::new().preserve_header_case(true).handshake(TokioIo::new(tls)).await.map_err(|e| e.to_string())?;
        // The connection is driven until the answer has passed, then ends: one request, one connection.
        tokio::spawn(connection);
        sender.send_request(req).await.map_err(|e| e.to_string())
    }

    /// A request to the model: passed on as it came, its answer passed back as it streams, one line recorded
    /// when it has ended, however it ends.
    async fn relay(self: Arc<Self>, agent: Agent, permit: OwnedSemaphorePermit, req: Request<Incoming>) -> Response<Passed> {
        let (mut parts, body) = req.into_parts();
        let path = parts.uri.path().to_string();
        // What is read for the record: a request for the model's messages. Anything else asked of the service is
        // passed on and recorded as a line (what, when, how much), not read.
        let messages = parts.method == Method::POST && (path == "/v1/messages" || path.starts_with("/v1/messages/"));
        let packed = parts.headers.contains_key(CONTENT_ENCODING);
        let mut line = begun(agent, &parts);
        if messages && packed {
            line.unread.push("the request was not read: its body was compressed".to_string());
        }
        // Whether it asks for TorqOS's key (ADR-059): only a request for the model's messages, carrying the placeholder.
        let keyed = key::asks_for_ours(&parts.headers) && key::for_the_model(&parts.method, &path);
        // What it asks the model's service to reach (ADR-059, amended 2026-11-18): while the agents' web is closed, a
        // request to the model's messages that asks the service to reach the network for the agent (its own tools, MCP
        // servers) is refused, whatever credential it carries; one that would get the key and cannot be read is too.
        let mut body = Sent::streamed(body);
        if messages && !self.policy.web {
            let beta: Vec<String> = parts.headers.get_all("anthropic-beta").iter().filter_map(|v| v.to_str().ok()).map(String::from).collect();
            let beta: Vec<&str> = beta.iter().map(String::as_str).collect();
            let mut reaches = outside::reaches(b"{}", &beta).unwrap_or_default();
            let mut unread = packed.then(|| "it was compressed".to_string());
            if !packed {
                let Some(incoming) = body.rest.take() else { return words(StatusCode::BAD_REQUEST, "TorqOS: no request body.\n".into()) };
                body = match gather(incoming, activity::MAX_READ_REQUEST, &self.budget).await {
                    Ok(b) => b,
                    Err(_) => return words(StatusCode::BAD_REQUEST, "TorqOS: the request's body did not arrive whole.\n".into()),
                };
                if body.rest.is_some() {
                    unread = Some(format!("it is longer than the {} MiB TorqOS reads of a request, or TorqOS was holding as much as it may at once", activity::MAX_READ_REQUEST / (1024 * 1024)));
                } else if let Some(r) = body.first.as_deref().and_then(|b| outside::reaches(b, &beta)) {
                    reaches = r;
                }
            }
            // (To the agent, what was refused and why; to the person, in the record, also how they would allow it: ADR-057
            // tells the agent nothing of how to open its fence.)
            let refused = match (&unread, reaches.any()) {
                (_, true) => Some((outside::refusal_for_the_agent(&reaches), outside::refusal_for_the_person(&reaches))),
                (Some(why), false) if keyed => {
                    let w = format!("TorqOS: this request asks for your agent's API key, and TorqOS adds the key only to a request it can read, to see that it asks the model's service to reach nothing for your agent: {why}. Not passed on.");
                    Some((w.clone(), w))
                }
                _ => None,
            };
            if let Some((said, why)) = refused {
                line.server_tools = reaches.server_tools;
                line.mcp_servers = reaches.mcp_servers;
                line.outcome = Outcome::Refused;
                line.error = Some(why.chars().take(activity::MAX_TEXT).collect());
                let person = line.person.clone();
                self.recorder.write(&person, Line::Request(line));
                drop(permit);
                return anthropic_error(StatusCode::FORBIDDEN, "permission_error", &said);
            }
        }
        // TorqOS's key, where the request asks for it by the placeholder (ADR-059): the agent's person's key in its
        // place, to the model's service alone (this proxy sends nowhere else); or, with none, the proxy's own answer.
        if keyed {
            match self.keys.of(&line.agent, torq_wire::secrets::Provider::Anthropic).await {
                Ok((secret, value)) => {
                    parts.headers.insert(key::HEADER, value);
                    line.key = Some(secret);
                }
                Err(why) => {
                    line.outcome = Outcome::NoKey;
                    line.error = Some(why.chars().take(activity::MAX_TEXT).collect());
                    let person = line.person.clone();
                    self.recorder.write(&person, Line::Request(line));
                    drop(permit);
                    return anthropic_error(StatusCode::UNAUTHORIZED, "authentication_error", &why);
                }
            }
        }
        let asked = Arc::new(Mutex::new(read::Asked::new(messages && !packed, &self.budget)));
        for h in HOP {
            parts.headers.remove(h);
        }
        // The one header rewritten: the service is asked by its own name, not by this proxy's address.
        if let Ok(host) = HeaderValue::from_str(&self.upstream.name) {
            parts.headers.insert(HOST, host);
        }
        parts.version = Version::HTTP_11;
        let mut job = Job { proxy: self.clone(), line, asked: asked.clone(), started: Instant::now(), _permit: permit };
        match self.send(Request::from_parts(parts, Asking { inner: body, asked })).await {
            Ok(answer) => {
                let (mut parts, body) = answer.into_parts();
                job.line.status = Some(parts.status.as_u16());
                let said = |h| parts.headers.get(h).and_then(|v: &HeaderValue| v.to_str().ok());
                let reading = read::Answer::new(messages, said(CONTENT_TYPE), said(CONTENT_ENCODING), &self.budget);
                for h in HOP {
                    parts.headers.remove(h);
                }
                // Which organisation the person's key is of: the service's, not the agent's to learn (ADR-059). Its
                // rate limits still pass, as the engine needs them.
                if job.line.key.is_some() {
                    parts.headers.remove("anthropic-organization-id");
                }
                Response::from_parts(parts, Answering { inner: body, reading: Some((job, reading)) }.boxed())
            }
            Err(e) => {
                let name = self.upstream.name.clone();
                job.finish(Outcome::NotReached, None);
                words(StatusCode::BAD_GATEWAY, format!("TorqOS: the model's service ({name}) was not reached through the model proxy: {e}\n"))
            }
        }
    }
}

impl Proxy {
    /// A request to the local model (ADR-061, `local`): `POST /local/v1/chat/completions` passed to its socket as `POST
    /// /v1/chat/completions` with only the headers it needs, its answer passed back as it streams, one line recorded
    /// when it has ended (the model marked as the local one). Anything else under `/local`, or a local model where
    /// there is none, refused in words and recorded.
    async fn local(self: Arc<Self>, agent: Agent, permit: OwnedSemaphorePermit, req: Request<Incoming>) -> Response<Passed> {
        let (parts, body) = req.into_parts();
        let mut line = begun(agent, &parts);
        line.local = true;
        let refused = match &self.local {
            None => Some(local::NONE.to_string()),
            Some(_) if !local::allowed(&parts.method, parts.uri.path()) => Some(local::refusal(&line.method, &line.path)),
            Some(_) => None,
        };
        let (Some(socket), None) = (self.local.clone(), refused.as_ref()) else {
            let why = refused.unwrap_or_default();
            line.outcome = Outcome::Refused;
            line.error = Some(why.trim_end().chars().take(activity::MAX_TEXT).collect());
            let person = line.person.clone();
            self.recorder.write(&person, Line::Request(line));
            drop(permit);
            return words(StatusCode::NOT_FOUND, why);
        };
        let mut out = Request::builder().method(Method::POST).uri(local::ASKED_AS).header(HOST, "localhost");
        for h in local::PASSED {
            for v in parts.headers.get_all(h) {
                out = out.header(h, v);
            }
        }
        let asked = Arc::new(Mutex::new(read::Asked::local(&self.budget)));
        let Ok(out) = out.body(Asking { inner: Sent::streamed(body), asked: asked.clone() }) else {
            return words(StatusCode::BAD_REQUEST, "TorqOS: the request could not be passed on as it is.\n".into());
        };
        let mut job = Job { proxy: self.clone(), line, asked, started: Instant::now(), _permit: permit };
        match send_local(&socket, out).await {
            Ok(answer) => {
                let (mut parts, body) = answer.into_parts();
                job.line.status = Some(parts.status.as_u16());
                let said = |h| parts.headers.get(h).and_then(|v: &HeaderValue| v.to_str().ok());
                let reading = read::Answer::local(said(CONTENT_TYPE), said(CONTENT_ENCODING), &self.budget);
                for h in HOP {
                    parts.headers.remove(h);
                }
                Response::from_parts(parts, Answering { inner: body, reading: Some((job, reading)) }.boxed())
            }
            Err(e) => {
                job.finish(Outcome::NotReached, None);
                words(StatusCode::BAD_GATEWAY, format!("TorqOS: the local model on this machine was not reached through the model proxy ({e}). It may still be starting; an administrator can look: systemctl status torq-llm.\n"))
            }
        }
    }
}

/// The request sent to the local model's socket, and its answer's beginning: one connection for each request.
async fn send_local(socket: &Path, req: Request<Asking>) -> Result<Response<Incoming>, String> {
    let unix = tokio::time::timeout(CONNECT_WAIT, tokio::net::UnixStream::connect(socket)).await.map_err(|_| "it did not answer in time".to_string())?.map_err(|e| e.to_string())?;
    let (mut sender, connection) = hyper::client::conn::http1::Builder::new().handshake(TokioIo::new(unix)).await.map_err(|e| e.to_string())?;
    tokio::spawn(connection);
    sender.send_request(req).await.map_err(|e| e.to_string())
}

/// A request's line as it begins: when, whose (by the kernel's word), the engine's names for its conversation and its
/// helpers, what was asked (never the part after a `?`).
fn begun(agent: Agent, parts: &hyper::http::request::Parts) -> activity::Request {
    let named = |h: &str| parts.headers.get(h).and_then(|v| v.to_str().ok()).and_then(activity::name);
    activity::Request {
        time: time::rfc3339(time::now()),
        agent: agent.account,
        person: agent.person,
        project: agent.project,
        session: named(SESSION).or_else(|| named(OPENCODE_SESSION)),
        agent_id: named(AGENT_ID),
        parent_agent_id: named(PARENT_AGENT_ID),
        method: parts.method.as_str().chars().take(16).collect(),
        path: parts.uri.path().chars().filter(|c| c.is_ascii_graphic()).take(activity::MAX_NAME).collect(),
        ..Default::default()
    }
}

/// One request under way: what its line will say, and what is needed to write it.
struct Job {
    proxy: Arc<Proxy>,
    line: activity::Request,
    asked: Arc<Mutex<read::Asked>>,
    started: Instant,
    _permit: OwnedSemaphorePermit,
}

impl Job {
    /// The line written: what was asked, what was answered as far as it was read, and how it ended.
    fn finish(mut self, outcome: Outcome, answer: Option<read::Answer>) {
        self.line.outcome = outcome;
        self.line.ms = self.started.elapsed().as_millis() as u64;
        let shape = {
            let asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
            self.line.sent = asked.sent;
            asked.read_into(&mut self.line)
        };
        if let Some(a) = answer {
            a.read_into(&mut self.line);
        }
        // Set against what its conversation sent before: the instructions the same as last time (their text then
        // left out), and for a turn of the conversation itself (not a count of its tokens, say), what came before
        // changed.
        let turn = self.line.method == "POST" && (self.line.path == "/v1/messages" || self.line.path == local::CHAT);
        self.proxy.conversations.lock().unwrap_or_else(|e| e.into_inner()).compare(&mut self.line, shape, turn);
        let person = self.line.person.clone();
        self.proxy.recorder.write(&person, Line::Request(self.line));
    }
}

/// A request's body as it is sent on: what was read before (to judge it, `outside`), then the rest as it comes.
struct Sent {
    first: Option<Bytes>,
    rest: Option<Incoming>,
    /// What the part read before holds of the record's budget, given back when the body is done with.
    _held: Option<OwnedSemaphorePermit>,
}

impl Sent {
    fn streamed(body: Incoming) -> Self {
        Sent { first: None, rest: Some(body), _held: None }
    }
}

impl Body for Sent {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        if let Some(b) = self.first.take() {
            return Poll::Ready(Some(Ok(Frame::data(b))));
        }
        match self.rest.as_mut() {
            Some(r) => Pin::new(r).poll_frame(cx),
            None => Poll::Ready(None),
        }
    }

    fn is_end_stream(&self) -> bool {
        self.first.is_none() && self.rest.as_ref().is_none_or(Body::is_end_stream)
    }

    fn size_hint(&self) -> SizeHint {
        let first = self.first.as_ref().map_or(0, |b| b.len() as u64);
        let rest = self.rest.as_ref().map_or_else(|| SizeHint::with_exact(0), Body::size_hint);
        let mut h = SizeHint::new();
        // The upper bound first: a lower one may never pass it.
        if let Some(u) = rest.upper() {
            h.set_upper(u.saturating_add(first));
        }
        h.set_lower(rest.lower().saturating_add(first));
        h
    }
}

/// A request's body read up to `max` bytes, held against the record's budget: what was read, and the rest where it
/// was longer (or the budget was spent).
async fn gather(mut body: Incoming, max: usize, budget: &read::Budget) -> Result<Sent, hyper::Error> {
    let mut got = Vec::new();
    let mut held: Option<OwnedSemaphorePermit> = None;
    while !body.is_end_stream() {
        let Some(frame) = body.frame().await else { break };
        let frame = frame?;
        let Ok(data) = frame.into_data() else { continue };
        let fits = got.len() + data.len() <= max;
        let room = fits.then(|| budget.hold(data.len())).flatten();
        match (room, held.as_mut()) {
            (Some(p), Some(h)) => h.merge(p),
            (Some(p), None) => held = Some(p),
            (None, _) => {
                // Too long, or the budget spent: what was read, then this piece, then the rest unread.
                got.extend_from_slice(&data);
                return Ok(Sent { first: Some(Bytes::from(got)), rest: Some(body), _held: held });
            }
        }
        got.extend_from_slice(&data);
    }
    Ok(Sent { first: Some(Bytes::from(got)), rest: None, _held: held })
}

/// A request's body on its way to the service: each piece passed as it came, and a copy read for the record.
struct Asking {
    inner: Sent,
    asked: Arc<Mutex<read::Asked>>,
}

impl Body for Asking {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        let next = Pin::new(&mut self.inner).poll_frame(cx);
        if let Poll::Ready(Some(Ok(frame))) = &next {
            if let Some(data) = frame.data_ref() {
                self.asked.lock().unwrap_or_else(|e| e.into_inner()).feed(data);
            }
        }
        next
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// An answer's body on its way back: each piece passed the moment it comes, a copy read for the record, and
/// the line written when it ends, or when the engine goes away before the end.
struct Answering {
    inner: Incoming,
    reading: Option<(Job, read::Answer)>,
}

impl Answering {
    fn end(&mut self, outcome: Outcome) {
        if let Some((job, answer)) = self.reading.take() {
            job.finish(outcome, Some(answer));
        }
    }
}

impl Body for Answering {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        let next = Pin::new(&mut self.inner).poll_frame(cx);
        match &next {
            Poll::Ready(Some(Ok(frame))) => {
                if let (Some(data), Some((_, answer))) = (frame.data_ref(), self.reading.as_mut()) {
                    answer.feed(data);
                }
                // An answer of a known length has ended with its last byte: hyper does not ask for more after it.
                if self.inner.is_end_stream() {
                    self.end(Outcome::Complete);
                }
            }
            Poll::Ready(Some(Err(_))) => self.end(Outcome::Interrupted),
            Poll::Ready(None) => self.end(Outcome::Complete),
            Poll::Pending => {}
        }
        next
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        self.end(Outcome::Interrupted);
    }
}

/// The program: `torq-model-proxy serve <settings.json>`.
pub fn run() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [verb, settings] = args.as_slice() else {
        eprintln!("torq-model-proxy serve <settings.json>: TorqOS's model proxy, started by its service (torq-model-proxy.service).");
        return 2.into();
    };
    if verb != "serve" {
        eprintln!("torq-model-proxy: {verb} is not something it does. It is started by its service: torq-model-proxy serve <settings.json>.");
        return 2.into();
    }
    match start(Path::new(settings)) {
        Ok(()) => 0.into(),
        Err(e) => {
            eprintln!("torq-model-proxy: {e}");
            1.into()
        }
    }
}

/// The listening socket systemd made and handed over (torq-model-proxy.socket), checked to be 127.0.0.1:`port`.
/// The proxy never binds the port itself: an unprivileged port is anyone's to take while no one holds it, and
/// whoever held it would be sent the agents' requests, sign-in and all (ADR-057 4). systemd holds it from early
/// boot, across the proxy's restarts, so no account but root ever can. Without it the proxy does not start.
pub fn inherited(given: std::io::Result<Option<std::net::TcpListener>>, port: u16) -> Result<std::net::TcpListener, String> {
    let listener = given
        .map_err(|e| format!("the socket systemd handed over is not a listening TCP socket: {e}"))?
        .ok_or_else(|| "no listening socket from systemd: the proxy is started by its socket (torq-model-proxy.socket), and never listens by itself".to_string())?;
    let at = listener.local_addr().map_err(|e| e.to_string())?;
    if at != SocketAddr::from(([127, 0, 0, 1], port)) {
        return Err(format!("the socket systemd handed over listens on {at}, not 127.0.0.1:{port}"));
    }
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    Ok(listener)
}

fn start(settings: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(settings).map_err(|e| format!("reading {}: {e}", settings.display()))?;
    let settings: Settings = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", settings.display()))?;
    let port = settings.port;
    let passwd = std::fs::read_to_string("/etc/passwd").map_err(|e| format!("reading /etc/passwd: {e}"))?;
    let proxy = Arc::new(Proxy {
        agents: agents_by_uid(&passwd, &settings.agents)?,
        policy: policy::Policy { hosts: settings.hosts, web: settings.web, model: MODEL.to_string() },
        upstream: Upstream { name: MODEL.to_string(), at: format!("{MODEL}:{}", policy::HTTPS), tls: tls(Path::new(AUTHORITIES)).map_err(|e| e.to_string())? },
        recorder: record::Recorder::new(activity::DIR.into(), record::Bounds::default()),
        dial: outside(),
        busy: Mutex::default(),
        limits: Limits::default(),
        open: Mutex::default(),
        budget: read::Budget::new(RECORD_BUDGET),
        conversations: Mutex::default(),
        keys: key::Keys::new(key::broker(), Duration::from_secs(torq_wire::secrets::MODEL_KEY_SECONDS), Duration::from_secs(key::NONE_SECONDS)),
        local: settings.local.then(|| local::SOCKET.into()),
        projects: settings.projects.as_ref().map(|p| Projects { web: p.web, cgroups: project::CGROUPS.into() }),
    });
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    let mut fds = listenfd::ListenFd::from_env();
    let listener = inherited(fds.take_tcp_listener(0), port)?;
    // Projects' socket, the second systemd hands over, where projects are served (a unix socket in the proxy's own
    // runtime folder: torq-model-proxy.socket); none where they are not.
    let projects = match &proxy.projects {
        Some(_) => Some(
            fds.take_unix_listener(1)
                .map_err(|e| format!("projects' socket from systemd: {e}"))?
                .ok_or("no projects' socket from systemd, though projects are served here (torq-model-proxy.socket)")?,
        ),
        None => None,
    };
    runtime.block_on(async {
        let listener = TcpListener::from_std(listener).map_err(|e| format!("the listening socket from systemd: {e}"))?;
        if let Some(p) = projects {
            p.set_nonblocking(true).map_err(|e| e.to_string())?;
            let p = tokio::net::UnixListener::from_std(p).map_err(|e| format!("projects' socket from systemd: {e}"))?;
            let served = proxy.clone();
            tokio::spawn(async move {
                if let Err(e) = served.serve_projects(p).await {
                    eprintln!("torq-model-proxy: projects are not served: {e}");
                }
            });
            eprintln!("torq-model-proxy: projects' VMs are served too; the web is {} to them", if proxy.projects.as_ref().is_some_and(|p| p.web) { "open" } else { "closed" });
        }
        eprintln!("torq-model-proxy: listening on 127.0.0.1:{port} for {} agent account(s); the web is {} to them, {} site(s) listed; {}", proxy.agents.len(), if proxy.policy.web { "open" } else { "closed" }, proxy.policy.hosts.len(), if proxy.local.is_some() { "a local model is asked at /local/v1/chat/completions" } else { "no local model" });
        proxy.serve(listener).await.map_err(|e| e.to_string())
    })
}
