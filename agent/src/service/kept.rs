//! What the internal agent service keeps between starts (ADR-060, ADR-064, ADR-067): one file for each of a
//! person's conversations, which one is current, and the counters the service needs.
//!
//! ```text
//! /var/lib/torq-agent-memory/<person>/
//!   sessions/<id>.json   one conversation: its title, when it started and was last spoken in, its questions
//!   current              the selected conversation's id
//!   next                 the counter for new ids (monotonic, never reused)
//!   generation           the selection's change counter (windows reset when it moves)
//! ```
//!
//! Kept in `/var/lib/torq-agent-memory/<person>` (0700, owned by `torq-agent-<person>`). `history.json`, the one
//! conversation an older TorqOS kept, is copied into `sessions/` at the first start and removed.
//!
//! Because tools run under the same UID (`torq-agent-<person>`), files read from the state directory are opened
//! with `O_NOFOLLOW | O_NONBLOCK`, verified to be regular files, and bounded in size so symlinks, FIFOs or
//! endless devices cannot hang or mislead the service. A name read from the directory is never trusted: it must
//! be a valid id, and it is the id the file's own `id` field is held to.

use super::api::Message;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use torq_wire::agent::TitleFrom;

/// Largest conversation file read (512 KiB).
const MAX_SESSION_FILE: u64 = 512 * 1024;
/// Largest `generation`, `next` or `current` file read.
const MAX_SMALL_FILE: u64 = 4096;
/// Maximum number of messages kept in one conversation (oldest turns trimmed first).
pub const MAX_MESSAGES: usize = 60;
/// The most the kept messages take written out: well below `MAX_SESSION_FILE`, room for the rest of the file.
pub const MAX_KEPT_BYTES: usize = 384 * 1024;
/// The longest title written out, in bytes.
pub const MAX_TITLE_BYTES: usize = 120;
/// The longest title shown, in characters (`…` included).
pub const MAX_TITLE_CHARS: usize = 60;
/// Maximum questions count accepted from disk.
const MAX_QUESTIONS: u64 = 1_000_000;
/// The most conversation files read for one list (the setting's own largest value, `torq.agent.sessions.max`).
const MAX_LISTED: usize = 1000;
/// The format of a conversation file.
const VERSION: u32 = 1;

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Whether `id` is a conversation's id: letters, digits, `-` and `_`, at most 128 bytes.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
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

fn default_version() -> u32 {
    VERSION
}

fn question_title() -> TitleFrom {
    TitleFrom::Question
}

/// One conversation, as kept: what it is called, when it was last spoken in, and what was said.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// The file's format.
    #[serde(default = "default_version")]
    pub v: u32,
    pub id: String,
    /// Cleaned, one line, at most `MAX_TITLE_CHARS`; empty until the first question names it.
    #[serde(default)]
    pub title: String,
    /// Whose words the title is.
    #[serde(default = "question_title")]
    pub title_from: TitleFrom,
    #[serde(default)]
    pub created_unix: u64,
    pub updated_unix: u64,
    pub questions: usize,
    #[serde(default)]
    pub messages: Vec<Message>,
}

impl Session {
    pub fn fresh(id: String) -> Self {
        Self {
            v: VERSION,
            id,
            title: String::new(),
            title_from: TitleFrom::Question,
            created_unix: now_unix(),
            updated_unix: now_unix(),
            questions: 0,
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

/// A conversation's title, cleaned for a sidebar: one line, no control characters, no markup's own marks, at most
/// `MAX_TITLE_CHARS` characters (a `…` when cut), and wrapped quotes or backticks dropped. `None` when nothing is
/// left. Display only: a title is never a TorqOS action row.
pub fn clean_title(text: &str) -> Option<String> {
    let cleaned = torq_agent::clean::clean(text);
    let mut seen = String::new();
    for word in cleaned.split_whitespace() {
        if !seen.is_empty() {
            seen.push(' ');
        }
        seen.push_str(word);
    }
    let mut t = seen.trim();
    loop {
        let Some(rest) = t.strip_prefix(['#', '-', '•']) else { break };
        t = rest.trim_start();
    }
    let quoted = |c: char| matches!(c, '"' | '`' | '\'' | '“' | '”' | '‘' | '’');
    while let Some(rest) = t.strip_prefix(quoted).and_then(|r| r.strip_suffix(quoted)) {
        t = rest.trim();
    }
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    let mut out: String = t.chars().take(MAX_TITLE_CHARS).collect();
    if t.chars().count() > MAX_TITLE_CHARS {
        out = t.chars().take(MAX_TITLE_CHARS - 1).collect();
        out.push('…');
    }
    Some(out)
}

/// `title` cut to at most `MAX_TITLE_BYTES` bytes, at a character's boundary.
fn cut_title(title: &str) -> String {
    if title.len() <= MAX_TITLE_BYTES {
        return title.to_string();
    }
    let mut end = MAX_TITLE_BYTES;
    while end > 0 && !title.is_char_boundary(end) {
        end -= 1;
    }
    title[..end].to_string()
}

/// The one conversation an older TorqOS kept (`history.json`), as it wrote it.
#[derive(Deserialize)]
struct OldConversation {
    session_id: String,
    #[serde(default)]
    questions: usize,
    #[serde(default)]
    updated_unix: u64,
    #[serde(default)]
    messages: Vec<Message>,
}

pub struct Kept {
    dir: PathBuf,
}

impl Kept {
    pub fn new(dir: &Path) -> Kept {
        Kept { dir: dir.to_path_buf() }
    }

    fn sessions_dir(&self) -> PathBuf {
        self.dir.join("sessions")
    }

    fn session_file(&self, id: &str) -> PathBuf {
        self.sessions_dir().join(format!("{id}.json"))
    }

    fn current_file(&self) -> PathBuf {
        self.dir.join("current")
    }

    fn next_file(&self) -> PathBuf {
        self.dir.join("next")
    }

    fn generation_file(&self) -> PathBuf {
        self.dir.join("generation")
    }

    fn history_file(&self) -> PathBuf {
        self.dir.join("history.json")
    }

    /// The folders put back to the service's alone (0700): a command can change a folder's mode though not write in it
    /// (Landlock does not judge that), and a mode opened to others would let another account write what is kept.
    /// At each load and save, and after each command the agent runs. Through a handle opened with no link followed.
    pub fn own_folder(&self) {
        for dir in [self.dir.clone(), self.dir.join("tools-home"), self.sessions_dir()] {
            own_dir(&dir);
        }
    }

    /// The conversations' folder, made if it is not there: `0700`, ours, and never a link.
    fn ensure_sessions(&self) -> Result<()> {
        use rustix::fs::{Mode, mkdir};
        match mkdir(&self.sessions_dir(), Mode::from_raw_mode(0o700)) {
            Ok(()) => {}
            Err(rustix::io::Errno::EXIST) => {}
            Err(e) => return Err(e).with_context(|| format!("making {}", self.sessions_dir().display())),
        }
        use rustix::fs::OFlags;
        // Opened with no link followed: a `sessions` swapped for a link to elsewhere is refused, not written through.
        rustix::fs::open(&self.sessions_dir(), OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, rustix::fs::Mode::empty())
            .with_context(|| format!("{}: not a folder of ours", self.sessions_dir().display()))?;
        own_dir(&self.sessions_dir());
        Ok(())
    }

    /// Copy an older TorqOS's one conversation into `sessions/`, make it current, and remove the old file. An
    /// unreadable one is removed too: the service starts afresh, as it did when there was only `history.json`.
    fn migrate(&self) -> Result<()> {
        let old = self.history_file();
        let Some(text) = read_own(&old, MAX_SESSION_FILE)? else { return Ok(()) };
        match serde_json::from_str::<OldConversation>(&text) {
            Ok(o) if valid_id(&o.session_id) => {
                self.ensure_sessions()?;
                let title = o.messages.iter().find_map(|m| match m {
                    Message::User { text } => clean_title(text),
                    Message::Assistant { .. } | Message::Tool { .. } => None,
                });
                let mut s = Session {
                    v: VERSION,
                    id: o.session_id.clone(),
                    title: title.clone().unwrap_or_default(),
                    title_from: TitleFrom::Question,
                    created_unix: o.updated_unix,
                    updated_unix: o.updated_unix,
                    questions: o.questions.min(MAX_QUESTIONS as usize),
                    messages: o.messages,
                };
                s.trim();
                write_whole(&self.session_file(&s.id), &serde_json::to_vec(&s)?)?;
                write_whole(&self.current_file(), s.id.as_bytes())?;
            }
            _ => eprintln!("torq-agent-service: {}: not read; starting a fresh conversation", old.display()),
        }
        match std::fs::remove_file(&old) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).with_context(|| format!("removing {}", old.display())),
            _ => Ok(()),
        }
    }

    /// One conversation, if `id` is valid and its file is a regular file of the right shape.
    pub fn get(&self, id: &str) -> Result<Option<Session>> {
        if !valid_id(id) {
            return Ok(None);
        }
        let Some(text) = read_own(&self.session_file(id), MAX_SESSION_FILE)? else { return Ok(None) };
        let mut s: Session = serde_json::from_str(&text)?;
        anyhow::ensure!(s.id == id && valid_id(&s.id), "not the conversation its name says");
        anyhow::ensure!((s.questions as u64) <= MAX_QUESTIONS, "question count above limit");
        // What a title may be shown as, whatever the file holds: a command runs under this account too.
        s.title = cut_title(&clean_title(&s.title).unwrap_or_default());
        if s.title.is_empty() && s.title_from != TitleFrom::Question {
            s.title_from = TitleFrom::Question;
        }
        Ok(Some(s))
    }

    /// The conversations kept, newest first, without their messages.
    pub fn list(&self) -> Vec<Session> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(self.sessions_dir()) else { return out };
        for entry in entries.flatten().take(MAX_LISTED) {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else { continue };
            let Some(id) = name.strip_suffix(".json") else { continue };
            if let Ok(Some(mut s)) = self.get(id) {
                s.messages.clear();
                out.push(s);
            }
        }
        out.sort_by(|a, b| b.updated_unix.cmp(&a.updated_unix).then_with(|| b.id.cmp(&a.id)));
        out
    }

    /// The current conversation's id, if the file names one this service could have written.
    pub fn current_id(&self) -> Option<String> {
        read_own(&self.current_file(), MAX_SMALL_FILE).ok().flatten().map(|t| t.trim().to_string()).filter(|id| valid_id(id))
    }

    /// The current conversation, as kept: the one `current` names, else the newest, else a fresh one.
    pub fn current(&self) -> Result<Option<Session>> {
        let Some(id) = self.current_id() else { return Ok(None) };
        self.get(&id)
    }

    /// Make `id` the current conversation (its file must be there).
    pub fn set_current(&self, id: &str) -> Result<()> {
        anyhow::ensure!(valid_id(id), "not a conversation's id");
        write_whole(&self.current_file(), id.as_bytes())
    }

    /// A new conversation's id: `torq-<unix>-<n>`, with `n` from `next` (never reused), and no file of that name.
    fn next_id(&self) -> Result<String> {
        let mut n = read_own(&self.next_file(), MAX_SMALL_FILE)
            .ok()
            .flatten()
            .and_then(|t| t.trim().parse::<u64>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(1);
        let id = loop {
            let id = format!("torq-{}-{n}", now_unix());
            if !self.session_file(&id).exists() && !self.session_file(&id).is_symlink() {
                break id;
            }
            n = n.checked_add(1).context("no more conversation ids")?;
        };
        let next = n.checked_add(1).context("no more conversation ids")?;
        if let Err(e) = write_whole(&self.next_file(), next.to_string().as_bytes()) {
            eprintln!("torq-agent-service: saving the next conversation's number: {e:#}");
        }
        Ok(id)
    }

    /// Load: the current conversation, and how many older ones had to be dropped (age first, then the cap).
    pub fn load(&self, max_age_days: u32, max_sessions: usize) -> (Session, usize) {
        self.own_folder();
        if let Err(e) = self.ensure_sessions() {
            eprintln!("torq-agent-service: {e:#}");
        }
        if let Err(e) = self.migrate() {
            eprintln!("torq-agent-service: {e:#}");
        }
        let current = self.current_id();
        let cutoff = now_unix().saturating_sub(u64::from(max_age_days) * 86_400);
        let mut removed = 0usize;
        let mut kept: Vec<Session> = Vec::new();
        for s in self.list() {
            let is_current = current.as_deref() == Some(s.id.as_str());
            if !is_current && s.questions > 0 && s.updated_unix > 0 && s.updated_unix < cutoff {
                match self.delete(&s.id) {
                    Ok(()) => removed += 1,
                    Err(e) => eprintln!("torq-agent-service: deleting {}: {e:#}", s.id),
                }
                continue;
            }
            kept.push(s);
        }
        // The cap: the oldest go, never the current one.
        let keep = max_sessions.clamp(1, MAX_LISTED);
        let mut oldest: Vec<Session> = kept.iter().filter(|s| current.as_deref() != Some(s.id.as_str())).cloned().collect();
        oldest.sort_by_key(|s| s.updated_unix);
        let mut over = kept.len().saturating_sub(keep);
        for s in &oldest {
            if over == 0 {
                break;
            }
            match self.delete(&s.id) {
                Ok(()) => {
                    removed += 1;
                    over -= 1;
                }
                Err(e) => eprintln!("torq-agent-service: deleting {}: {e:#}", s.id),
            }
        }
        match self.current().ok().flatten() {
            Some(s) => (s, removed),
            None => {
                // Nothing of the names it knew: the newest kept one, or a new conversation.
                let mut remaining = self.list();
                remaining.sort_by(|a, b| b.updated_unix.cmp(&a.updated_unix));
                let chosen = match remaining.into_iter().next() {
                    Some(s) => {
                        if let Err(e) = self.set_current(&s.id) {
                            eprintln!("torq-agent-service: {e:#}");
                        }
                        s
                    }
                    None => match self.fresh() {
                        Ok(s) => {
                            // It is kept at once: a window lists it before its first question.
                            let _ = self.store(&s);
                            s
                        }
                        Err(e) => {
                            eprintln!("torq-agent-service: {e:#}");
                            return (Session::fresh(format!("torq-{}-0", now_unix())), removed);
                        }
                    },
                };
                let _ = self.set_current(&chosen.id);
                (chosen, removed)
            }
        }
    }

    /// A new conversation, stored and made current: and how many older ones were dropped to stay within `keep`
    /// (never the current one; where it is the only one left, refused).
    pub fn create(&self, keep: usize) -> Result<(Session, usize)> {
        let keep = keep.clamp(1, MAX_LISTED);
        let current = self.current_id();
        let all = self.list();
        let mut dropped = 0usize;
        if all.len().saturating_add(1) > keep {
            let mut draggable: Vec<Session> = all.iter().filter(|s| current.as_deref() != Some(s.id.as_str())).cloned().collect();
            draggable.sort_by_key(|s| s.updated_unix);
            let over = all.len().saturating_add(1).saturating_sub(keep);
            // Refused before anything is deleted: where the current one is all that may not go.
            anyhow::ensure!(
                draggable.len() >= over,
                "only one conversation is kept (`torq.agent.sessions.max`): delete this one before starting another"
            );
            for s in draggable.iter().take(over) {
                self.delete(&s.id)?;
                dropped += 1;
            }
        }
        let s = self.fresh()?;
        self.store(&s)?;
        self.set_current(&s.id)?;
        Ok((s, dropped))
    }

    /// A conversation not yet stored, with an id from `next`.
    fn fresh(&self) -> Result<Session> {
        Ok(Session::fresh(self.next_id()?))
    }

    /// Persist `s` as it is (`O_NOFOLLOW`, `0600`): a selection, a rename or a title does not make it the newest.
    pub fn store(&self, s: &Session) -> Result<()> {
        anyhow::ensure!(valid_id(&s.id), "not a conversation's id");
        let mut copy = s.clone();
        copy.trim();
        copy.title = cut_title(&clean_title(&copy.title).unwrap_or_default());
        if copy.title.is_empty() && copy.title_from != TitleFrom::Question {
            copy.title_from = TitleFrom::Question;
        }
        let bytes = serde_json::to_vec(&copy)?;
        anyhow::ensure!((bytes.len() as u64) <= MAX_SESSION_FILE, "a conversation larger than {MAX_SESSION_FILE} bytes");
        self.ensure_sessions()?;
        write_whole(&self.session_file(&copy.id), &bytes)
    }

    /// Persist `s` and count it as spoken in now.
    pub fn save(&self, s: &Session) -> Result<()> {
        let mut copy = s.clone();
        copy.updated_unix = now_unix();
        self.store(&copy)
    }

    /// Delete a conversation's file (not there: nothing to do).
    pub fn delete(&self, id: &str) -> Result<()> {
        anyhow::ensure!(valid_id(id), "not a conversation's id");
        match std::fs::remove_file(self.session_file(id)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).with_context(|| format!("deleting {id}")),
            _ => Ok(()),
        }
    }

    /// Which selection this is (never 0): incremented at every new one.
    pub fn generation(&self) -> u64 {
        read_own(&self.generation_file(), MAX_SMALL_FILE)
            .ok()
            .flatten()
            .and_then(|t| t.trim().parse::<u64>().ok())
            .filter(|&g| g > 0)
            .unwrap_or(1)
    }

    /// The next selection's number, stored: windows reset when it moves.
    pub fn bump_generation(&self) -> Result<u64> {
        let next = self.generation().saturating_add(1);
        write_whole(&self.generation_file(), next.to_string().as_bytes())?;
        Ok(next)
    }
}

/// Put a folder back to `0700`, ours, through a handle opened with no link followed.
fn own_dir(dir: &Path) {
    use rustix::fs::{Mode, OFlags};
    if let Ok(fd) = rustix::fs::open(dir, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()) {
        let _ = rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o700));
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

    fn ask(k: &Kept, s: &mut Session, question: &str) {
        s.messages.push(Message::User { text: question.into() });
        s.messages.push(Message::Assistant { text: "ok".into(), tool_calls: vec![] });
        s.questions += 1;
        k.save(s).unwrap();
    }

    #[test]
    fn save_load_and_each_conversation_is_its_own_file() {
        let d = tempfile::tempdir().unwrap();
        let k = Kept::new(d.path());
        let (mut c, removed) = k.load(30, 50);
        assert_eq!(removed, 0);
        assert_eq!(c.questions, 0);
        ask(&k, &mut c, "hello");
        let loaded = k.current().unwrap().unwrap();
        assert_eq!(loaded.id, c.id);
        assert_eq!(loaded.questions, 1);
        assert_eq!(loaded.messages.len(), 2);
        assert!(k.session_file(&c.id).is_file());

        // A second conversation is a second file; the first is kept and listed.
        let (b, dropped) = k.create(50).unwrap();
        assert_eq!(dropped, 0);
        assert_ne!(b.id, c.id);
        assert!(k.session_file(&b.id).is_file() && k.session_file(&c.id).is_file());
        let listed = k.list();
        assert_eq!(listed.len(), 2);
        assert_eq!(k.current_id().as_deref(), Some(b.id.as_str()));
        assert!(listed.iter().all(|s| s.messages.is_empty()));

        // Selecting the first makes it current; it is not touched (still older).
        k.set_current(&c.id).unwrap();
        assert_eq!(k.current_id().as_deref(), Some(c.id.as_str()));
    }

    #[test]
    fn an_old_conversation_past_history_days_is_deleted_at_load_but_not_the_current_one() {
        let d = tempfile::tempdir().unwrap();
        let k = Kept::new(d.path());
        let (old, _) = k.load(30, 50);
        let mut old = old;
        ask(&k, &mut old, "an old question");
        let (current, _) = k.create(50).unwrap();
        ask(&k, &mut current.clone(), "a new question");
        // The old one is dated 40 days ago; it is not current.
        let mut aged = k.current().unwrap().unwrap();
        aged.id = old.id.clone();
        aged.updated_unix = now_unix() - 40 * 86_400;
        k.store(&aged).unwrap();
        k.set_current(&current.id).unwrap();
        let (loaded, removed) = k.load(30, 50);
        assert_eq!(loaded.id, current.id, "the current one is never pruned");
        assert_eq!(removed, 1);
        assert!(!k.session_file(&old.id).exists());
        assert!(k.session_file(&current.id).exists());

        // The current one is kept even when old (stored, not spoken in: nothing touches it).
        let mut oldest = loaded;
        oldest.updated_unix = 1;
        k.store(&oldest).unwrap();
        let (kept, removed) = k.load(30, 50);
        assert_eq!(kept.id, oldest.id);
        assert_eq!(removed, 0);
    }

    #[test]
    fn the_cap_drops_the_oldest_and_refuses_to_drop_the_current_alone() {
        let d = tempfile::tempdir().unwrap();
        let k = Kept::new(d.path());
        let (first, _) = k.load(30, 2);
        ask(&k, &mut first.clone(), "one");
        // Make it an hour old so it is the oldest.
        let mut aged = k.current().unwrap().unwrap();
        aged.updated_unix = now_unix() - 3600;
        k.store(&aged).unwrap();
        let (second, _) = k.create(2).unwrap();
        ask(&k, &mut second.clone(), "two");
        // A third, at a cap of 2: the first (oldest, not current) goes.
        let (third, dropped) = k.create(2).unwrap();
        assert_eq!(dropped, 1);
        assert!(!k.session_file(&first.id).exists());
        assert!(k.session_file(&second.id).exists() && k.session_file(&third.id).is_file());
        assert_eq!(k.current_id().as_deref(), Some(third.id.as_str()));
        // A cap of 1: only the current is left, and there is no room for another.
        k.create(1).unwrap_err();
        assert!(k.session_file(&third.id).exists());
        assert_eq!(k.list().len(), 2, "the current one and the second");
    }

    #[test]
    fn a_rename_survives_a_restart_and_the_model_cannot_take_it_back() {
        let d = tempfile::tempdir().unwrap();
        let k = Kept::new(d.path());
        let (mut s, _) = k.load(30, 50);
        ask(&k, &mut s, "why is my wifi flaky?");
        let mut renamed = k.current().unwrap().unwrap();
        renamed.title = clean_title("Wi-Fi drops").unwrap();
        renamed.title_from = TitleFrom::Person;
        let was = renamed.updated_unix;
        k.store(&renamed).unwrap();
        let again = Kept::new(d.path()).load(30, 50).0;
        assert_eq!(again.title, "Wi-Fi drops");
        assert_eq!(again.title_from, TitleFrom::Person);
        assert_eq!(again.updated_unix, was, "a rename does not make it the newest");
        // What the model would write over it is refused by the service (it checks title_from); the store keeps a
        // person's name when it is given one.
        let mut person = again;
        person.title = clean_title("# `Reading the ledger`").unwrap();
        person.title_from = TitleFrom::Person;
        k.store(&person).unwrap();
        assert_eq!(k.current().unwrap().unwrap().title, "Reading the ledger");
    }

    #[test]
    fn titles_are_one_clean_line_of_at_most_sixty_characters() {
        assert_eq!(clean_title("  why is my **wifi**   flaky?\nplease  ").as_deref(), Some("why is my **wifi** flaky? please"));
        assert_eq!(clean_title("# Heading\n- a bullet").as_deref(), Some("Heading - a bullet"));
        assert_eq!(clean_title("\"Ready to go\"").as_deref(), Some("Ready to go"));
        assert_eq!(clean_title("`code`").as_deref(), Some("code"));
        assert_eq!(clean_title(" \u{1b}[2J \u{7} "), None, "nothing but control characters");
        assert_eq!(clean_title(""), None);
        let long = "a".repeat(100);
        let cut = clean_title(&long).unwrap();
        assert_eq!(cut.chars().count(), MAX_TITLE_CHARS);
        assert!(cut.ends_with('…'));
        assert_eq!(clean_title(&"é".repeat(100)).unwrap().chars().count(), MAX_TITLE_CHARS);
    }

    #[test]
    fn the_older_history_json_is_copied_once_and_removed() {
        let d = tempfile::tempdir().unwrap();
        let k = Kept::new(d.path());
        let old = serde_json::json!({
            "session_id": "torq-1765500000-1",
            "questions": 2,
            "updated_unix": now_unix() - 60,
            "messages": [
                {"role": "user", "text": "what is this machine?"},
                {"role": "assistant", "text": "It is your TorqOS.", "tool_calls": []}
            ]
        });
        std::fs::write(k.history_file(), serde_json::to_vec(&old).unwrap()).unwrap();
        let (s, removed) = k.load(30, 50);
        assert_eq!(removed, 0);
        assert_eq!(s.id, "torq-1765500000-1");
        assert_eq!(s.questions, 2);
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.title, "what is this machine?");
        assert_eq!(s.title_from, TitleFrom::Question);
        assert!(!k.history_file().exists());
        assert_eq!(k.current_id().as_deref(), Some("torq-1765500000-1"));
        let again = k.load(30, 50);
        assert_eq!(again.0.id, s.id);
    }

    #[test]
    fn an_unreadable_history_json_starts_a_fresh_conversation() {
        let d = tempfile::tempdir().unwrap();
        let k = Kept::new(d.path());
        std::fs::write(k.history_file(), b"not json").unwrap();
        let (s, _) = k.load(30, 50);
        assert_eq!(s.questions, 0);
        assert!(s.messages.is_empty());
        assert!(!k.history_file().exists(), "the unreadable file is not tried again");
    }

    /// Flooded with long tool output, what is kept stays below its bound, starts at a question, and reads back.
    #[test]
    fn a_flooded_conversation_is_trimmed_by_bytes_and_reads_back() {
        let d = tempfile::tempdir().unwrap();
        let k = Kept::new(d.path());
        let mut c = k.load(30, 50).0;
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
        assert_eq!(k.current().unwrap().unwrap().messages, c.messages, "what was saved reads back");
    }

    /// A command runs under this account too: it can swap a conversation's file for a link, a FIFO or a device.
    /// None is followed, read, or blocked on; a file whose name is not an id is not read at all.
    #[test]
    fn symlinks_fifos_and_odd_names_are_refused() {
        let d = tempfile::tempdir().unwrap();
        let k = Kept::new(d.path());
        k.load(30, 50);
        let elsewhere = d.path().join("other.json");
        std::fs::write(&elsewhere, r#"{"id":"torq-1-1","title":"x","updated_unix":9,"questions":1,"messages":[]}"#).unwrap();
        let id = "torq-1-1";
        std::os::unix::fs::symlink(&elsewhere, k.session_file(id)).unwrap();
        assert!(k.get(id).is_err(), "symlinks must not be followed");
        assert!(k.list().iter().all(|s| s.id != id));
        std::fs::remove_file(k.session_file(id)).unwrap();
        rustix::fs::mknodat(rustix::fs::CWD, k.session_file(id), rustix::fs::FileType::Fifo, rustix::fs::Mode::from_raw_mode(0o600), 0).unwrap();
        assert!(k.get(id).is_err(), "FIFOs must not block or be read");
        // A file whose name would leave the folder is never opened, and one whose `id` is another's is refused.
        std::fs::write(k.sessions_dir().join("../escape.json"), b"{}").unwrap();
        assert!(k.list().iter().all(|s| s.id != "../escape"));
        std::fs::write(k.session_file("torq-1-2"), br#"{"id":"torq-1-1","title":"x","updated_unix":9,"questions":1,"messages":[]}"#).unwrap();
        assert!(k.get("torq-1-2").is_err(), "a file must be the conversation its name says");
        assert!(k.list().iter().all(|s| s.id != "torq-1-2"));
    }
}
