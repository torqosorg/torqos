//! A model's API key, added to an agent's request where it asks for TorqOS's (ADR-059).
//!
//! Your agent's harness (ADR-064) is given a placeholder in its
//! place (`torq_wire::secrets::MODEL_KEY_PLACEHOLDER`). A request to the model's messages whose one `x-api-key` is
//! exactly that placeholder has it replaced here with the key of the agent's person (their own, else the
//! machine's), which the broker hands to this proxy's account alone (`secret-model-key`, its socket's gate). Any other
//! request, a Claude Code signed in with its own `Authorization` or carrying a key of its own, passes as it came.
//! The proxy sends what it relays to the model's service alone (`Proxy::upstream`, fixed: `MODEL`), so the key goes
//! there and nowhere else, and only in that header.
//!
//! A key is kept in this proxy's memory for `MODEL_KEY_SECONDS` at most, for each agent, then asked for again: one
//! deleted, replaced or no longer allowed stops being added within that. None is ever written anywhere: not to the
//! record (which names the secret, never its value), not to the journal.

use hyper::header::HeaderValue;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use torq_wire::secrets::{ModelKey, Provider, MODEL_KEY_PLACEHOLDER};

/// The header a model's key goes in.
pub const HEADER: &str = Provider::Anthropic.header();

/// How the broker is asked for an agent's key of a provider's models (the real one: `broker`; tests: a stand-in).
pub type Ask = Arc<dyn Fn(String, Provider) -> Pin<Box<dyn Future<Output = ModelKey> + Send>> + Send + Sync>;

/// A value held in memory, overwritten when it is let go (as much as safe code can: the header made from it for
/// one request is hyper's, and freed when that request has been sent).
struct Held(String);

impl Drop for Held {
    fn drop(&mut self) {
        let mut b = std::mem::take(&mut self.0).into_bytes();
        b.fill(0);
        std::hint::black_box(&b);
    }
}

/// What was last answered for an agent and a provider: its key (which secret, the value), or none and why.
enum Kept {
    Key { secret: String, value: Held, at: Instant },
    None { why: String, at: Instant },
}

/// Which key: an agent's account, and the provider whose models it is for.
type Which = (String, Provider);

/// How long a "none" is kept (a key that is not set, or the broker not reached): so that an agent asking again and
/// again does not ask the broker each time, and a key just set is used within it.
pub const NONE_SECONDS: u64 = 5;
/// The most asks of the broker under way at once, every agent's together: below the broker socket's connections for
/// one account (`MaxConnectionsPerSource=4`, all the proxy's), so another of its asks always has room. More wait.
pub const ASKS_AT_ONCE: usize = 3;

/// The keys handed to this proxy, each for so long, by agent account and provider.
pub struct Keys {
    ask: Ask,
    keep: Duration,
    keep_none: Duration,
    kept: Mutex<HashMap<Which, Kept>>,
    /// One ask of the broker for each agent and provider at a time: whoever asks while one is under way waits for
    /// its answer.
    asking: Mutex<HashMap<Which, Arc<tokio::sync::Mutex<()>>>>,
    at_once: Arc<tokio::sync::Semaphore>,
}

impl Keys {
    /// `keep`: how long a key is kept; `keep_none`: how long a "none" is.
    pub fn new(ask: Ask, keep: Duration, keep_none: Duration) -> Self {
        Keys { ask, keep, keep_none, kept: Mutex::default(), asking: Mutex::default(), at_once: Arc::new(tokio::sync::Semaphore::new(ASKS_AT_ONCE)) }
    }

    /// What is kept for `which` that is still fresh; what is not, let go.
    fn kept(&self, which: &Which) -> Option<Result<(String, HeaderValue), String>> {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = match kept.get(which)? {
            Kept::Key { secret, value, at } if at.elapsed() < self.keep => Some(header(&which.1.header_value(&value.0)).map(|h| (secret.clone(), h))),
            Kept::None { why, at } if at.elapsed() < self.keep_none => Some(Err(why.clone())),
            _ => None,
        };
        if fresh.is_none() {
            drop(kept.remove(which));
        }
        fresh
    }

    /// The key of `provider`'s models for `agent`: which secret it is, and the header's value. Or why there is none,
    /// in words for the person.
    pub async fn of(&self, agent: &str, provider: Provider) -> Result<(String, HeaderValue), String> {
        let which = (agent.to_string(), provider);
        if let Some(got) = self.kept(&which) {
            return got;
        }
        let turn = self.asking.lock().unwrap_or_else(|e| e.into_inner()).entry(which.clone()).or_default().clone();
        let _turn = turn.lock().await;
        // Answered meanwhile, by the ask under way when this one came.
        if let Some(got) = self.kept(&which) {
            return got;
        }
        let answer = {
            let _room = self.at_once.acquire().await.map_err(|_| "TorqOS's model proxy is stopping.".to_string())?;
            (self.ask)(agent.to_string(), provider).await
        };
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        match answer {
            ModelKey::Key { secret, value } => {
                let value = Held(value);
                let h = header(&provider.header_value(&value.0))?;
                kept.insert(which, Kept::Key { secret: secret.clone(), value, at: Instant::now() });
                Ok((secret, h))
            }
            ModelKey::None { why } => {
                kept.insert(which, Kept::None { why: why.clone(), at: Instant::now() });
                Err(why)
            }
        }
    }
}

/// A key as a header's value, marked sensitive (hyper writes it in no debug output). One that holds a line break
/// or another character a header cannot is refused: it would add headers of its own.
fn header(value: &str) -> Result<HeaderValue, String> {
    if value.is_empty() || value.bytes().any(|b| b.is_ascii_control()) {
        return Err("TorqOS's key for your agent's model holds a line break or another character a header cannot: set it again (request system secret set).".into());
    }
    let mut h = HeaderValue::from_bytes(value.as_bytes()).map_err(|_| "TorqOS's key for your agent's model is not one a header can carry: set it again.".to_string())?;
    h.set_sensitive(true);
    Ok(h)
}

/// Whether a request's headers ask for TorqOS's key for `provider`: exactly one header of `provider.header()`,
/// equal to `provider.header_value(MODEL_KEY_PLACEHOLDER)`.
pub fn asks_for_provider(headers: &hyper::HeaderMap, provider: Provider) -> bool {
    let want = provider.header_value(MODEL_KEY_PLACEHOLDER);
    let mut all = headers.get_all(provider.header()).iter();
    matches!((all.next(), all.next()), (Some(v), None) if v.as_bytes() == want.as_bytes())
}

/// Whether a request's headers ask for TorqOS's Anthropic key: exactly one `x-api-key`, and it the placeholder.
pub fn asks_for_ours(headers: &hyper::HeaderMap) -> bool {
    asks_for_provider(headers, Provider::Anthropic)
}

/// Whether a request is one the key is added to: the model's messages (and counting their tokens), nothing else
/// the service answers. Another, even with the placeholder, is passed on as it came, and the service refuses it.
pub fn for_the_model(method: &hyper::Method, path: &str) -> bool {
    method == hyper::Method::POST && (path == "/v1/messages" || path == "/v1/messages/count_tokens")
}

/// What the broker is asked for `agent`'s key of `provider`'s models (`secret-model-key`): its socket answers that to
/// this proxy's account alone, by the kernel's word of who connected (broker/src/socket.rs).
pub fn broker_args(agent: &str, provider: Provider) -> Vec<String> {
    ["--json", "secret-model-key", "--agent-account", agent, "--provider", provider.word()].map(String::from).to_vec()
}

/// The real way to a key: the broker's socket, one request and its answer, within a bound.
pub fn broker() -> Ask {
    Arc::new(|agent, provider| Box::pin(async move { from_broker(&agent, provider).await.unwrap_or_else(|why| ModelKey::None { why }) }))
}

/// How long the broker has to answer.
const WAIT: Duration = Duration::from_secs(15);
/// The most of an answer that is read: a key (16 KiB at most) with room.
const ANSWER_MAX: u64 = 64 * 1024;

async fn from_broker(agent: &str, provider: Provider) -> Result<ModelKey, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use torq_wire::socket::{Frame, Request, OK, SOCKET};
    let unreachable = |e: std::io::Error| format!("TorqOS's broker, which keeps your agent's API key, could not be reached ({e}). An administrator can look: systemctl status torq-broker.socket.");
    let talk = async {
        let mut s = tokio::net::UnixStream::connect(SOCKET).await.map_err(unreachable)?;
        let mut line = serde_json::to_string(&Request { args: broker_args(agent, provider), ..Default::default() }).map_err(|e| e.to_string())?;
        line.push('\n');
        s.write_all(line.as_bytes()).await.map_err(unreachable)?;
        let mut answer = Vec::new();
        s.take(ANSWER_MAX).read_to_end(&mut answer).await.map_err(unreachable)?;
        let (mut out, mut code) = (String::new(), None);
        for l in answer.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            match serde_json::from_slice::<Frame>(l) {
                Ok(Frame::Out(t)) => out.push_str(&t),
                Ok(Frame::Exit(c)) => code = Some(c),
                // Nothing it sends asks a question (`apply --ask` is torqcli's alone).
                Ok(Frame::Err(_) | Frame::Ask(_)) | Err(_) => {}
            }
        }
        let got = match code {
            Some(OK) => serde_json::from_str::<ModelKey>(out.trim_end()).map_err(|_| "TorqOS's broker did not answer the model proxy with a key or none.".to_string()),
            Some(_) => {
                let why = serde_json::from_str::<serde_json::Value>(&out).ok().and_then(|v| v["error"].as_str().map(String::from)).unwrap_or_else(|| "refused".into());
                Err(format!("TorqOS's broker did not give the model proxy your agent's key: {why}"))
            }
            None => Err("TorqOS's broker closed the connection before it answered the model proxy.".to_string()),
        };
        // What held the value, overwritten before it is given back.
        let (mut a, mut o) = (answer, out.into_bytes());
        a.fill(0);
        o.fill(0);
        std::hint::black_box((&a, &o));
        got
    };
    tokio::time::timeout(WAIT, talk).await.map_err(|_| "TorqOS's broker did not answer the model proxy in time.".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn headers(lines: &[(&str, &str)]) -> hyper::HeaderMap {
        let mut h = hyper::HeaderMap::new();
        for (k, v) in lines {
            h.append(hyper::header::HeaderName::from_bytes(k.as_bytes()).unwrap(), HeaderValue::from_str(v).unwrap());
        }
        h
    }

    /// Only the placeholder, alone, asks for TorqOS's key: a key of the engine's own, a sign-in, a second key
    /// beside it, or the placeholder anywhere else is not.
    #[test]
    fn only_the_placeholder_alone_asks_for_ours() {
        assert!(asks_for_ours(&headers(&[("x-api-key", MODEL_KEY_PLACEHOLDER)])));
        assert!(asks_for_ours(&headers(&[("X-Api-Key", MODEL_KEY_PLACEHOLDER), ("authorization", "Bearer x")])), "a header's name is any case");
        let longer = format!("{MODEL_KEY_PLACEHOLDER}x");
        for not in [
            vec![],
            vec![("x-api-key", "sk-ant-the-engines-own")],
            vec![("authorization", "Bearer a-subscription")],
            vec![("authorization", MODEL_KEY_PLACEHOLDER)],
            vec![("x-api-key", longer.as_str())],
            vec![("x-api-key", &MODEL_KEY_PLACEHOLDER[1..])],
            vec![("x-api-key", MODEL_KEY_PLACEHOLDER), ("x-api-key", "sk-ant-another")],
            vec![("x-api-key", "sk-ant-another"), ("x-api-key", MODEL_KEY_PLACEHOLDER)],
        ] {
            assert!(!asks_for_ours(&headers(&not)), "{not:?}");
        }
        assert!(for_the_model(&hyper::Method::POST, "/v1/messages") && for_the_model(&hyper::Method::POST, "/v1/messages/count_tokens"));
        for (m, p) in [(hyper::Method::GET, "/v1/messages"), (hyper::Method::POST, "/v1/messages/batches"), (hyper::Method::POST, "/v1/files"), (hyper::Method::GET, "/v1/organizations/api_keys"), (hyper::Method::POST, "/v1/messages/")] {
            assert!(!for_the_model(&m, p), "{m} {p}");
        }
    }

    /// A key is asked for once and kept for so long; then asked for again, and a key gone is not added any more.
    #[tokio::test]
    async fn a_key_is_kept_a_while_then_asked_for_again() {
        let asked = Arc::new(AtomicUsize::new(0));
        let answers = Arc::new(Mutex::new(vec![ModelKey::None { why: "deleted".into() }, ModelKey::Key { secret: "user/sam/anthropic".into(), value: "sk-test".into() }]));
        let (a, n) = (answers.clone(), asked.clone());
        let ask: Ask = Arc::new(move |agent: String, provider: Provider| {
            assert_eq!((agent.as_str(), provider), ("torq-agent-sam", Provider::Anthropic));
            n.fetch_add(1, Ordering::SeqCst);
            let got = a.lock().unwrap().pop().unwrap();
            Box::pin(async move { got })
        });
        let keys = Keys::new(ask, Duration::from_millis(200), Duration::from_millis(200));
        for _ in 0..3 {
            let (secret, h) = keys.of("torq-agent-sam", Provider::Anthropic).await.unwrap();
            assert_eq!((secret.as_str(), h.as_bytes(), h.is_sensitive()), ("user/sam/anthropic", b"sk-test".as_slice(), true));
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1, "kept");
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(keys.of("torq-agent-sam", Provider::Anthropic).await.unwrap_err(), "deleted");
        assert_eq!(asked.load(Ordering::SeqCst), 2, "asked again once its time was over");
        assert!(matches!(keys.kept.lock().unwrap().get(&("torq-agent-sam".to_string(), Provider::Anthropic)), Some(Kept::None { .. })), "the none kept a while");
        assert_eq!(keys.of("torq-agent-sam", Provider::Anthropic).await.unwrap_err(), "deleted");
        assert_eq!(asked.load(Ordering::SeqCst), 2, "a none is kept a while too: not asked again at once");
    }

    /// One agent's many asks at once are one ask of the broker, the others waiting for its answer; asks of the broker
    /// are at most `ASKS_AT_ONCE` at once, every agent's together, the rest waiting rather than failing; and a key is
    /// kept by agent and provider.
    #[tokio::test]
    async fn asks_wait_their_turn_and_one_agent_asks_once() {
        let (asked, under_way, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (n, u, m) = (asked.clone(), under_way.clone(), most.clone());
        let ask: Ask = Arc::new(move |agent: String, _| {
            let (n, u, m) = (n.clone(), u.clone(), m.clone());
            Box::pin(async move {
                n.fetch_add(1, Ordering::SeqCst);
                let now = u.fetch_add(1, Ordering::SeqCst) + 1;
                m.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                u.fetch_sub(1, Ordering::SeqCst);
                ModelKey::Key { secret: format!("user/{agent}/k"), value: "sk".into() }
            })
        });
        let keys = Arc::new(Keys::new(ask, Duration::from_secs(30), Duration::from_secs(5)));
        let mut all = Vec::new();
        for i in 0..40 {
            let keys = keys.clone();
            // Twenty asks of one agent, and one each of twenty others.
            let agent = if i % 2 == 0 { "torq-agent-sam".to_string() } else { format!("torq-agent-p{i}") };
            all.push(tokio::spawn(async move { keys.of(&agent, Provider::Anthropic).await }));
        }
        for a in all {
            assert!(a.await.unwrap().is_ok(), "none failed: they waited");
        }
        assert_eq!(asked.load(Ordering::SeqCst), 21, "sam's twenty asks were one");
        assert!(most.load(Ordering::SeqCst) <= ASKS_AT_ONCE, "at most {ASKS_AT_ONCE} at once: {}", most.load(Ordering::SeqCst));
        assert_eq!(keys.kept.lock().unwrap().len(), 21);
        assert!(keys.kept.lock().unwrap().keys().all(|(_, p)| *p == Provider::Anthropic));
    }

    /// What the broker is asked, word for word (broker/src/socket.rs passes these exact words through its guard).
    #[test]
    fn the_broker_is_asked_for_the_agents_key() {
        assert_eq!(broker_args("torq-agent-sam", Provider::Anthropic), ["--json", "secret-model-key", "--agent-account", "torq-agent-sam", "--provider", "anthropic"]);
    }

    #[test]
    fn a_key_that_would_end_its_header_is_refused() {
        for bad in ["", "sk\r\nx-evil: 1", "sk\nx", "sk\0"] {
            assert!(header(bad).is_err(), "{bad:?}");
        }
        assert!(header("sk-ant-api03-abc_DEF-123").is_ok());
    }

    #[test]
    fn bearer_providers_match_only_the_bearer_placeholder() {
        let want = format!("Bearer {MODEL_KEY_PLACEHOLDER}");
        for p in [Provider::OpenAi, Provider::OpenRouter, Provider::Custom] {
            assert!(asks_for_provider(&headers(&[("authorization", &want)]), p));
            assert!(asks_for_provider(&headers(&[("Authorization", &want)]), p));
            assert!(!asks_for_provider(&headers(&[("authorization", MODEL_KEY_PLACEHOLDER)]), p));
            assert!(!asks_for_provider(&headers(&[("x-api-key", MODEL_KEY_PLACEHOLDER)]), p));
            assert!(!asks_for_provider(&headers(&[("authorization", &want), ("authorization", "Bearer other")]), p));
        }
    }
}
