//! The model proxy's way to a model's key (ADR-059): a Unix socket that answers the proxy's account and no other.
//!
//! The proxy names the agent a request is from by the kernel's word (ADR-057) and asks here for that agent's key
//! of one provider's models: one line of JSON (`torq_wire::secrets::ModelKeyAsk`), one line back (`ModelKey`). The
//! caller is the proxy's account by the kernel's word of the connection (`SO_PEERCRED`), checked on every one, and
//! the socket's folder lets no other account but root reach it at all (`modules/secrets.nix`). The broker judges
//! which key, if any (`secret-model-key`), and hands the value here for this one answer: nothing keeps it.
//!
//! The use log (the daemon's journal, ADR-052 3) has a line for each key handed out, never the value; the proxy
//! asks again at most every `MODEL_KEY_SECONDS` for each agent, so that is at most a line a half-minute for each.

use anyhow::{Context, Result};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use torq_wire::secrets::{ModelKey, ModelKeyAsk, MODEL_PROXY, MODEL_SOCKET};

/// The most answers under way at once: more are closed unanswered (the proxy then says the key could not be had).
const AT_ONCE: usize = 8;
static RUNNING: AtomicUsize = AtomicUsize::new(0);
/// The most a question may be, in bytes, and how long its caller has to send it.
const ASK_MAX: u64 = 1024;
const ASK_SECONDS: u64 = 5;

/// The uid of the account `name` in `passwd` (its text), if it has one.
pub fn uid_of(passwd: &str, name: &str) -> Option<u32> {
    passwd.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.len() > 2 && f[0] == name).then(|| f[2].parse().ok()).flatten()
    })
}

/// Whether a caller with `uid` is the model proxy, by `passwd` (read at each connection: an account made or
/// removed since the daemon started counts as it is now). The proxy's account is a system account, never root.
pub fn is_proxy(uid: u32, passwd: &str) -> bool {
    uid_of(passwd, MODEL_PROXY).is_some_and(|p| p == uid && p != 0)
}

/// Listen on the model socket, in a thread of its own, where its folder is there (where a person has an agent:
/// `modules/secrets.nix` makes it). Without the folder there is no model proxy to answer, and nothing listens.
pub fn listen() -> Result<()> {
    let path = std::path::Path::new(MODEL_SOCKET);
    let Some(dir) = path.parent().filter(|d| d.is_dir()) else {
        crate::log(&format!("no {}: no model proxy on this machine, so no model's key is handed out", path.parent().map(|d| d.display().to_string()).unwrap_or_default()));
        return Ok(());
    };
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).with_context(|| format!("listening on {MODEL_SOCKET}"))?;
    // Whoever reaches the folder may connect (its own mode, 0710, lets only the daemon and the proxy's group in);
    // every caller is checked all the same.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666)).context("the model socket's mode")?;
    crate::log(&format!("answering the model proxy on {MODEL_SOCKET} ({} only)", dir.display()));
    std::thread::Builder::new().name("model".into()).spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            if RUNNING.fetch_add(1, Ordering::SeqCst) >= AT_ONCE {
                RUNNING.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let spawned = std::thread::Builder::new().name("model-key".into()).spawn(move || {
                one(stream, |args| crate::broker::<ModelKey>(args));
                RUNNING.fetch_sub(1, Ordering::SeqCst);
            });
            if spawned.is_err() {
                RUNNING.fetch_sub(1, Ordering::SeqCst);
            }
        }
    })?;
    Ok(())
}

/// One connection, answered (or closed, for a caller that is not the proxy). `broker`: how the broker is asked.
fn one(mut stream: UnixStream, broker: impl Fn(Vec<String>) -> Result<std::result::Result<ModelKey, String>>) {
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let uid = rustix::net::sockopt::socket_peercred(&stream).map(|c| c.uid.as_raw());
    match uid {
        Ok(uid) if is_proxy(uid, &passwd) => {}
        Ok(uid) => {
            crate::log(&format!("refused a connection to the model socket from uid {uid}: it answers the model proxy ({MODEL_PROXY}) alone"));
            return;
        }
        Err(_) => return,
    }
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(ASK_SECONDS)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(ASK_SECONDS)));
    let mut line = String::new();
    if BufReader::new((&stream).take(ASK_MAX)).read_line(&mut line).is_err() {
        return;
    }
    let mut answer = answer(&line, broker);
    answer.push('\n');
    let _ = stream.write_all(answer.as_bytes());
    forget(answer);
}

/// The answer to one question: the broker's, as one line of JSON (`ModelKey`). Whatever goes wrong is `none`, with
/// why, for the proxy to say.
pub fn answer(line: &str, broker: impl Fn(Vec<String>) -> Result<std::result::Result<ModelKey, String>>) -> String {
    let ask: ModelKeyAsk = match serde_json::from_str(line.trim_end()) {
        Ok(a) => a,
        Err(_) => return none("the model proxy's question was not one".into()),
    };
    if !ask.agent.starts_with(&format!("{}-", torq_wire::secrets::AGENT)) || ask.agent.len() > 64 || !ask.agent.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_') {
        return none(format!("{:?} is not an agent's account", ask.agent.chars().take(64).collect::<String>()));
    }
    let args = vec!["--json".to_string(), "secret-model-key".into(), "--agent-account".into(), ask.agent.clone(), "--provider".into(), ask.provider.word().into()];
    let got = match broker(args) {
        Ok(Ok(k)) => k,
        Ok(Err(why)) => ModelKey::None { why },
        Err(e) => ModelKey::None { why: format!("TorqOS could not ask its broker for the key: {e:#}") },
    };
    match &got {
        ModelKey::Key { secret, .. } => crate::log(&format!("{secret} handed to the model proxy, for {}'s requests to {}", ask.agent, ask.provider.host())),
        ModelKey::None { .. } => crate::log(&format!("no key of {}'s models for {}", ask.provider.name(), ask.agent)),
    }
    let out = serde_json::to_string(&got).unwrap_or_else(|_| none("the answer could not be written".into()));
    if let ModelKey::Key { value, .. } = got {
        forget(value);
    }
    out
}

fn none(why: String) -> String {
    serde_json::to_string(&ModelKey::None { why }).unwrap_or_default()
}

/// A text that held a value, overwritten before its memory is given back: as much as safe code can do (copies
/// serde and the broker's answer made on the way are not reached).
pub fn forget(s: String) {
    let mut b = s.into_bytes();
    b.fill(0);
    std::hint::black_box(&b);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const PASSWD: &str = "root:x:0:0::/root:/bin/sh\ntorq-secrets:x:989:989::/var/empty:/bin/false\ntorq-model-proxy:x:988:988::/var/empty:/bin/false\ntorq-agent-sam:x:990:990::/var/lib/torq-agent-sam:/bin/false\nsam:x:1000:100::/home/sam:/bin/sh\n";

    /// The proxy's account, and no other: not an agent's, not a person's, not root, not the daemon's own.
    #[test]
    fn only_the_proxys_account_is_answered() {
        assert!(is_proxy(988, PASSWD));
        for uid in [0, 989, 990, 1000, 65534] {
            assert!(!is_proxy(uid, PASSWD), "{uid}");
        }
        assert!(!is_proxy(988, "root:x:0:0::/root:/bin/sh\n"), "no proxy's account: no one");
        assert!(!is_proxy(0, "torq-model-proxy:x:0:0::/:/bin/sh\n"), "never root, whatever it is called");
    }

    /// Against the kernel: a connection from this test's own account is not the proxy's, and is closed unanswered
    /// before the broker is asked anything.
    #[test]
    fn a_caller_that_is_not_the_proxy_is_closed_unanswered() {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        ours.write_all(b"{\"agent\":\"torq-agent-sam\",\"provider\":\"anthropic\"}\n").unwrap();
        let asked = RefCell::new(0);
        one(theirs, |_| {
            *asked.borrow_mut() += 1;
            Ok(Ok(ModelKey::Key { secret: "system/k".into(), value: "sk-test".into() }))
        });
        let mut got = String::new();
        // Closed with the question unread: an end, or a reset; either way nothing.
        let _ = ours.read_to_string(&mut got);
        assert_eq!((got.as_str(), *asked.borrow()), ("", 0), "nothing said, nothing asked");
    }

    /// What the broker is asked, word for word, and what is answered: its key, or none with why; a question that
    /// is not one, or names an account that is no agent's, is not asked of the broker at all.
    #[test]
    fn a_question_is_asked_of_the_broker_as_it_is() {
        let asked = RefCell::new(Vec::new());
        let broker = |args: Vec<String>| {
            asked.borrow_mut().push(args);
            Ok(Ok(ModelKey::Key { secret: "user/sam/anthropic".into(), value: "sk-test".into() }))
        };
        let out = answer(r#"{"agent":"torq-agent-sam","provider":"anthropic"}"#, broker);
        assert_eq!(out, r#"{"key":{"secret":"user/sam/anthropic","value":"sk-test"}}"#);
        assert_eq!(asked.borrow()[0], ["--json", "secret-model-key", "--agent-account", "torq-agent-sam", "--provider", "anthropic"]);
        for bad in [r#"{"agent":"sam","provider":"anthropic"}"#, r#"{"agent":"torq-agent-sam --user=root","provider":"anthropic"}"#, r#"{"agent":"torq-agent-sam","provider":"openai"}"#, "not json", r#"{"agent":"torq-agent-sam","provider":"anthropic","value":"x"}"#] {
            assert!(answer(bad, broker).starts_with(r#"{"none":"#), "{bad}");
        }
        assert_eq!(asked.borrow().len(), 1, "none of those reached the broker");
        let refused = answer(r#"{"agent":"torq-agent-sam","provider":"anthropic"}"#, |_| Ok(Err("refused: torq-agent-sam is no one's agent".into())));
        assert_eq!(refused, r#"{"none":{"why":"refused: torq-agent-sam is no one's agent"}}"#);
    }
}
