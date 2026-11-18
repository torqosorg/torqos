//! A model's API key, added to an agent's request where it asks for TorqOS's (ADR-059).
//!
//! An engine TorqOS sets up with a key of its own (opencode, `modules/agent.nix`) is given a placeholder in its
//! place (`torq_wire::secrets::MODEL_KEY_PLACEHOLDER`). A request to the model's messages whose one `x-api-key` is
//! exactly that placeholder has it replaced here with the key of the agent's person (their own, else the
//! machine's), which the secrets daemon hands to this proxy's account alone (secrets/src/model.rs). Any other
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
use torq_wire::secrets::{ModelKey, ModelKeyAsk, Provider, MODEL_KEY_PLACEHOLDER};

/// The header a model's key goes in.
pub const HEADER: &str = Provider::Anthropic.header();

/// How the secrets daemon is asked for an agent's key (the real one: `daemon`; tests: a stand-in).
pub type Ask = Arc<dyn Fn(ModelKeyAsk) -> Pin<Box<dyn Future<Output = ModelKey> + Send>> + Send + Sync>;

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

struct Kept {
    secret: String,
    value: Held,
    at: Instant,
}

/// The keys handed to this proxy, each for so long, by agent account.
pub struct Keys {
    ask: Ask,
    keep: Duration,
    kept: Mutex<HashMap<String, Kept>>,
}

impl Keys {
    pub fn new(ask: Ask, keep: Duration) -> Self {
        Keys { ask, keep, kept: Mutex::default() }
    }

    /// The key of `provider`'s models for `agent`: which secret it is, and the header's value. Or why there is none,
    /// in words for the person.
    pub async fn of(&self, agent: &str, provider: Provider) -> Result<(String, HeaderValue), String> {
        {
            let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            match kept.get(agent) {
                Some(k) if k.at.elapsed() < self.keep => return header(&k.value.0).map(|h| (k.secret.clone(), h)),
                Some(_) => drop(kept.remove(agent)),
                None => {}
            }
        }
        match (self.ask)(ModelKeyAsk { agent: agent.to_string(), provider }).await {
            ModelKey::Key { secret, value } => {
                let value = Held(value);
                let h = header(&value.0)?;
                self.kept.lock().unwrap_or_else(|e| e.into_inner()).insert(agent.to_string(), Kept { secret: secret.clone(), value, at: Instant::now() });
                Ok((secret, h))
            }
            ModelKey::None { why } => {
                drop(self.kept.lock().unwrap_or_else(|e| e.into_inner()).remove(agent));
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

/// Whether a request's headers ask for TorqOS's key: exactly one `x-api-key`, and it the placeholder.
pub fn asks_for_ours(headers: &hyper::HeaderMap) -> bool {
    let mut all = headers.get_all(HEADER).iter();
    matches!((all.next(), all.next()), (Some(v), None) if v.as_bytes() == MODEL_KEY_PLACEHOLDER.as_bytes())
}

/// Whether a request is one the key is added to: the model's messages (and counting their tokens), nothing else
/// the service answers. Another, even with the placeholder, is passed on as it came, and the service refuses it.
pub fn for_the_model(method: &hyper::Method, path: &str) -> bool {
    method == hyper::Method::POST && (path == "/v1/messages" || path == "/v1/messages/count_tokens")
}

/// The real way to a key: the secrets daemon's model socket, one question and one answer, within a bound.
pub fn daemon() -> Ask {
    Arc::new(|ask| Box::pin(async move { from_daemon(ask).await.unwrap_or_else(|why| ModelKey::None { why }) }))
}

/// How long the daemon has to answer.
const WAIT: Duration = Duration::from_secs(15);
/// The most of an answer that is read: a key (16 KiB at most) with room.
const ANSWER_MAX: u64 = 64 * 1024;

async fn from_daemon(ask: ModelKeyAsk) -> Result<ModelKey, String> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
    let unreachable = |e: std::io::Error| format!("TorqOS's secrets daemon, which keeps your agent's API key, could not be reached ({e}). An administrator can look: systemctl status torq-secrets.");
    let talk = async {
        let mut s = tokio::net::UnixStream::connect(torq_wire::secrets::MODEL_SOCKET).await.map_err(unreachable)?;
        let mut line = serde_json::to_string(&ask).map_err(|e| e.to_string())?;
        line.push('\n');
        s.write_all(line.as_bytes()).await.map_err(unreachable)?;
        let mut answer = String::new();
        tokio::io::BufReader::new(s.take(ANSWER_MAX)).read_line(&mut answer).await.map_err(unreachable)?;
        let got = serde_json::from_str::<ModelKey>(answer.trim_end()).map_err(|_| "TorqOS's secrets daemon did not answer the model proxy (it closed the connection, or said something else).".to_string());
        let mut b = answer.into_bytes();
        b.fill(0);
        std::hint::black_box(&b);
        got
    };
    tokio::time::timeout(WAIT, talk).await.map_err(|_| "TorqOS's secrets daemon did not answer in time.".to_string())?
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
        let ask: Ask = Arc::new(move |q: ModelKeyAsk| {
            assert_eq!((q.agent.as_str(), q.provider), ("torq-agent-sam", Provider::Anthropic));
            n.fetch_add(1, Ordering::SeqCst);
            let got = a.lock().unwrap().pop().unwrap();
            Box::pin(async move { got })
        });
        let keys = Keys::new(ask, Duration::from_millis(200));
        for _ in 0..3 {
            let (secret, h) = keys.of("torq-agent-sam", Provider::Anthropic).await.unwrap();
            assert_eq!((secret.as_str(), h.as_bytes(), h.is_sensitive()), ("user/sam/anthropic", b"sk-test".as_slice(), true));
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1, "kept");
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(keys.of("torq-agent-sam", Provider::Anthropic).await.unwrap_err(), "deleted");
        assert_eq!(asked.load(Ordering::SeqCst), 2, "asked again once its time was over");
        assert!(keys.kept.lock().unwrap().is_empty(), "and nothing is kept of it");
    }

    #[test]
    fn a_key_that_would_end_its_header_is_refused() {
        for bad in ["", "sk\r\nx-evil: 1", "sk\nx", "sk\0"] {
            assert!(header(bad).is_err(), "{bad:?}");
        }
        assert!(header("sk-ant-api03-abc_DEF-123").is_ok());
    }
}
