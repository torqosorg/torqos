//! What the internal agent service keeps between starts (ADR-060, ADR-064): the conversation's
//! history (`history.json`: session id, turn count, last-updated timestamp, and messages) and its
//! generation counter (`generation`, incremented on every `forget` so UI windows know to reset).
//! Kept in `/var/lib/torq-agent-memory/<person>` (0700, owned by `torq-agent-<person>`).
//!
//! Because tools run under the same UID (`torq-agent-<person>`), files read from the state directory
//! are opened with `O_NOFOLLOW | O_NONBLOCK`, verified to be regular files, and bounded in size so
//! symlinks, FIFOs or endless devices cannot hang or mislead the service.

use super::api::Message;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Largest `history.json` read (512 KiB).
const MAX_HISTORY_FILE: u64 = 512 * 1024;
/// Largest `generation` file read.
const MAX_GEN_FILE: u64 = 4096;
/// Maximum number of messages kept in `history.json` (oldest turns trimmed first).
pub const MAX_MESSAGES: usize = 60;
/// The most the kept messages take written out: well below `MAX_HISTORY_FILE`, room for the rest of the file.
pub const MAX_KEPT_BYTES: usize = 384 * 1024;
/// Maximum questions count accepted from disk.
const MAX_QUESTIONS: u64 = 1_000_000;

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Generate a plain session identifier (`torq-<unix>-<generation>`), matching `torq_wire::activity::name`.
pub fn new_session_id(generation: u64) -> String {
    format!("torq-{}-{generation}", now_unix())
}

/// Read `file` safely: regular file only, `O_NOFOLLOW | O_NONBLOCK`, at most `max` bytes.
fn read_own(file: &Path, max: u64) -> Result<Option<String>> {
    use rustix::fs::OFlags;
    use std::os::unix::fs::OpenOptionsExt;
    let f = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(file)
    {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        f => f?,
    };
    anyhow::ensure!(f.metadata()?.is_file(), "not a regular file");
    let mut text = String::new();
    f.take(max + 1).read_to_string(&mut text)?;
    anyhow::ensure!(text.len() as u64 <= max, "larger than {max} bytes");
    Ok(Some(text))
}

/// The persisted conversation state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    pub session_id: String,
    pub questions: usize,
    pub updated_unix: u64,
    #[serde(default)]
    pub messages: Vec<Message>,
}

impl Conversation {
    pub fn fresh(generation: u64) -> Self {
        Self {
            session_id: new_session_id(generation),
            questions: 0,
            updated_unix: now_unix(),
            messages: Vec::new(),
        }
    }

    /// Trim the oldest turns while there are more than `MAX_MESSAGES` messages or they take more than `MAX_KEPT_BYTES`
    /// written out, always landing on a `User` message, so what is kept always reads back (it is below the file's
    /// bound) and a conversation a model was flooded in does not stay too long to ask (the security reader, 2026-12-10).
    /// The last turn is never cut in two.
    pub fn trim(&mut self) {
        let size = |m: &[Message]| serde_json::to_vec(m).map_or(usize::MAX, |v| v.len());
        while self.messages.len() > MAX_MESSAGES || size(&self.messages) > MAX_KEPT_BYTES {
            let next_user = self.messages.iter().skip(1).position(|m| matches!(m, Message::User { .. })).map(|p| p + 1);
            match next_user {
                Some(cut) => drop(self.messages.drain(..cut)),
                None => {
                    // One turn alone too large: nothing of it is kept.
                    self.messages.clear();
                    break;
                }
            }
        }
    }
}

pub struct Kept {
    dir: PathBuf,
}

impl Kept {
    pub fn new(dir: &Path) -> Kept {
        Kept { dir: dir.to_path_buf() }
    }

    fn history_file(&self) -> PathBuf {
        self.dir.join("history.json")
    }

    fn generation_file(&self) -> PathBuf {
        self.dir.join("generation")
    }

    /// Load the persisted conversation, or return a fresh one if absent, invalid, or older than `max_age_days`.
    pub fn load(&self, generation: u64, max_age_days: u32) -> Conversation {
        self.own_folder();
        let read = || -> Result<Option<Conversation>> {
            let Some(text) = read_own(&self.history_file(), MAX_HISTORY_FILE)? else { return Ok(None) };
            let c: Conversation = serde_json::from_str(&text)?;
            anyhow::ensure!((c.questions as u64) <= MAX_QUESTIONS, "question count above limit");
            anyhow::ensure!(
                !c.session_id.is_empty() && c.session_id.len() <= 128 && c.session_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
                "invalid session_id"
            );
            Ok(Some(c))
        };
        match read() {
            Ok(Some(c)) => {
                let cutoff = now_unix().saturating_sub(u64::from(max_age_days) * 86_400);
                if c.questions > 0 && c.updated_unix > 0 && c.updated_unix < cutoff {
                    let _ = std::fs::remove_file(self.history_file());
                    Conversation::fresh(generation)
                } else {
                    c
                }
            }
            Ok(None) => Conversation::fresh(generation),
            Err(e) => {
                eprintln!("torq-agent-service: {}: not read ({e:#}); starting a fresh conversation", self.history_file().display());
                Conversation::fresh(generation)
            }
        }
    }

    /// The folder put back to the service's alone (0700): a command can change a folder's mode though not write in it
    /// (Landlock does not judge that), and a mode opened to others would let another account write what is kept.
    /// At each load and save, and after each command the agent runs. Through a handle opened with no link followed.
    pub fn own_folder(&self) {
        use rustix::fs::{Mode, OFlags};
        for dir in [self.dir.clone(), self.dir.join("tools-home")] {
            if let Ok(fd) = rustix::fs::open(&dir, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()) {
                let _ = rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o700));
            }
        }
    }

    /// Persist `c` atomically (`O_NOFOLLOW`, `0600`).
    pub fn save(&self, c: &Conversation) -> Result<()> {
        self.own_folder();
        let mut copy = c.clone();
        copy.updated_unix = now_unix();
        copy.trim();
        let bytes = serde_json::to_vec(&copy)?;
        write_whole(&self.history_file(), &bytes)
    }

    /// Which conversation this is (never 0): incremented at every `forget`.
    pub fn generation(&self) -> u64 {
        read_own(&self.generation_file(), MAX_GEN_FILE)
            .ok()
            .flatten()
            .and_then(|t| t.trim().parse::<u64>().ok())
            .filter(|&g| g > 0)
            .unwrap_or(1)
    }

    /// Forget the conversation: increment generation and delete `history.json`.
    pub fn forget(&self) -> Result<u64> {
        let next = self.generation().saturating_add(1);
        write_whole(&self.generation_file(), next.to_string().as_bytes())?;
        match std::fs::remove_file(self.history_file()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).with_context(|| format!("removing {}", self.history_file().display())),
            _ => Ok(next),
        }
    }
}

/// Write `bytes` atomically to `file` via a sibling `.new` file (`O_NOFOLLOW`, `0600`).
fn write_whole(file: &Path, bytes: &[u8]) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let new = file.with_extension("new");
    let _ = std::fs::remove_file(&new);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(&new)
        .with_context(|| format!("writing {}", new.display()))?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&new, file).with_context(|| format!("writing {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_load_prune_and_forget() {
        let d = tempfile::tempdir().unwrap();
        let k = Kept::new(d.path());
        assert_eq!(k.generation(), 1);
        let mut c = k.load(1, 30);
        assert_eq!(c.questions, 0);
        c.questions = 2;
        c.messages.push(Message::User { text: "hello".into() });
        c.messages.push(Message::Assistant { text: "hi".into(), tool_calls: vec![] });
        k.save(&c).unwrap();

        let loaded = k.load(1, 30);
        assert_eq!(loaded.questions, 2);
        assert_eq!(loaded.messages.len(), 2);

        // An old conversation past history_days is pruned automatically.
        let mut old = loaded.clone();
        old.updated_unix = 1;
        std::fs::write(k.history_file(), serde_json::to_vec(&old).unwrap()).unwrap();
        let pruned = k.load(1, 30);
        assert_eq!(pruned.questions, 0);
        assert!(pruned.messages.is_empty());

        let next = k.forget().unwrap();
        assert_eq!(next, 2);
        assert_eq!(k.generation(), 2);
    }

    /// Flooded with long tool output, what is kept stays below its bound, starts at a question, and reads back.
    #[test]
    fn a_flooded_conversation_is_trimmed_by_bytes_and_reads_back() {
        let d = tempfile::tempdir().unwrap();
        let k = Kept::new(d.path());
        let mut c = k.load(1, 30);
        for i in 0..10 {
            c.messages.push(Message::User { text: format!("question {i}") });
            for _ in 0..4 {
                c.messages.push(Message::Tool { call_id: "t".into(), name: "run_command".into(), output: "x".repeat(16_000) });
            }
            c.messages.push(Message::Assistant { text: "ok".into(), tool_calls: vec![] });
        }
        c.trim();
        assert!(serde_json::to_vec(&c.messages).unwrap().len() <= MAX_KEPT_BYTES);
        assert!(matches!(c.messages.first(), Some(Message::User { .. })), "starts at a question");
        assert!(matches!(c.messages.last(), Some(Message::Assistant { .. })), "the last turn kept whole");
        c.questions = 10;
        k.save(&c).unwrap();
        assert_eq!(k.load(1, 30).messages, c.messages, "what was saved reads back");
    }

    #[test]
    fn symlink_and_fifo_are_refused() {
        let d = tempfile::tempdir().unwrap();
        let k = Kept::new(d.path());
        let elsewhere = d.path().join("other.json");
        std::fs::write(&elsewhere, r#"{"session_id":"s","questions":5,"updated_unix":9999999999,"messages":[]}"#).unwrap();
        std::os::unix::fs::symlink(&elsewhere, k.history_file()).unwrap();
        assert_eq!(k.load(1, 30).questions, 0, "symlinks must not be followed");

        std::fs::remove_file(k.history_file()).unwrap();
        rustix::fs::mknodat(rustix::fs::CWD, k.history_file(), rustix::fs::FileType::Fifo, rustix::fs::Mode::from_raw_mode(0o600), 0).unwrap();
        assert_eq!(k.load(1, 30).questions, 0, "FIFOs must not block or be read");
    }
}
