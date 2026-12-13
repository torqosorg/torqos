//! A person's agent service (ADR-051 3, ADR-064): `torq-agent@<person>.service` on its socket
//! `/run/torq-agent/<person>.sock`, one JSON line at a time each way. A client (`torq ask`, the panel's
//! applet, the agent's window) sends a `Request`; the service answers with `Event`s, as they come, then says
//! `done`. When the agent asks to read or edit a file in the person's home (which `torq-agent-<person>` cannot
//! access under `ProtectHome=true`), the service emits `Event::FileRequest` and waits for the person's client
//! to confirm and send `Request::FileResponse` on the same connection. Every request ends with a last frame, on
//! every way it can go: `done` (an ask; and any refusal or error, exit 1), `status` (status, stop), `forgotten`
//! (forget) or `sessions` (list, new, select, rename, delete; ADR-067).
//!
//! Who is asking is never in a request: the service takes it from the kernel (SO_PEERCRED) and answers
//! only the person it serves.

use serde::{Deserialize, Serialize};

/// The directory of every person's agent socket (root's; each socket is its person's, 0600).
pub const SOCKET_DIR: &str = "/run/torq-agent";

/// Where `person`'s agent listens.
pub fn socket(person: &str) -> String {
    format!("{SOCKET_DIR}/{person}.sock")
}

/// The longest line either side reads: a request, an event (an answer is at most this long).
pub const MAX_LINE: usize = 1 << 20;

/// The most bytes a person-asked file read or edit carries over the socket (ADR-064).
pub const MAX_FILE_BYTES: usize = 64 * 1024;

/// What kind of file access the agent is asking the person for (ADR-064).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileOp {
    Read,
    Edit,
}

/// One conversation of a person's agent, as `Request::List` and its like say it (ADR-067).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// Its id: `torq-<unix>-<n>`, and the model proxy's tag for what it asked (`x-torq-session`).
    pub id: String,
    /// What it is called: the model's words for it, the person's, or its first question's.
    pub title: String,
    /// Whose words the title is.
    pub title_from: TitleFrom,
    /// When it was last spoken in, in unix seconds.
    pub updated_unix: u64,
    /// How many questions it has had.
    pub questions: usize,
    /// Whether it is the conversation being answered now.
    pub running: bool,
}

/// Whose words a conversation's title is: the model's, the person's (which the model never overwrites), or its
/// first question's (the fallback when no title could be written).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TitleFrom {
    Model,
    Person,
    Question,
}

/// Whether `rel` (a path relative to a person's home directory, with `/` separators) lies inside a sensitive
/// credential or TorqOS directory that the agent may never ask to read or edit (ADR-064).
pub fn sensitive_home_path(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    let Some(&first) = parts.first() else { return true };
    if matches!(
        first,
        ".ssh"
            | ".gnupg"
            | ".aws"
            | ".kube"
            | ".claude"
            | ".docker"
            | ".netrc"
            | ".git-credentials"
            | ".npmrc"
            | ".pypirc"
            | ".password-store"
    ) {
        return true;
    }
    if first == ".config" && matches!(parts.get(1).copied(), Some("torq" | "gh" | "gcloud" | "sops" | "age")) {
        return true;
    }
    if first == ".local" && parts.get(1).copied() == Some("share") && matches!(parts.get(2).copied(), Some("keyrings" | "torq")) {
        return true;
    }
    false
}

/// The longest path a file request may name, in bytes.
pub const MAX_PATH: usize = 4096;

/// Whether `rel` (relative to a person's home) may not be edited by an agent, whatever the person answers: anything
/// hidden (a path part that begins with `.`: shell start-up files, `~/.config` and `~/.local` with their autostart
/// entries, user units, PATH and settings that run commands, a repository's `.git` hooks and config, `.envrc`,
/// `.vscode`), and `~/bin`. One yes there would be code run as the person, outside every fence (ADR-064, the
/// security reader, 2026-12-10). The person's client also refuses an edit of a file with an executable bit. Reading
/// such a file still asks the person.
pub fn runs_as_person(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    parts.is_empty() || parts[0] == "bin" || parts.iter().any(|p| p.starts_with('.'))
}

/// The most of a person's standing instructions for their agent (`~/.config/torq/agent-instructions.md`),
/// in bytes: a longer text is not used, and said.
pub const MAX_INSTRUCTIONS: usize = 16 * 1024;

/// What a person's standing instructions begin with, as the engine is given them: whose words they are.
pub const INSTRUCTIONS_HEAD: &str = "[Standing instructions from the person this agent works for]";

/// A person's standing instructions, as the engine is given them (the service, for the desktop's agent;
/// `claude` typed in a terminal, for that one): under a line that says whose words they are.
pub fn standing(instructions: &str) -> String {
    format!("{INSTRUCTIONS_HEAD}\n{}", instructions.trim())
}

/// Whether `text` can be a person's standing instructions: not empty, at most `MAX_INSTRUCTIONS` bytes, and
/// nothing in it that an argument of a command cannot carry (a NUL). Why not, in words, if not.
pub fn instructions_ok(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("they are empty".into());
    }
    if text.len() > MAX_INSTRUCTIONS {
        return Err(format!("they are longer than {} KiB ({} bytes)", MAX_INSTRUCTIONS / 1024, text.len()));
    }
    if text.contains('\0') {
        return Err("they hold a character that is not text (a NUL)".into());
    }
    Ok(())
}

/// What a client asks. An unknown kind or field is refused, not ignored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Request {
    /// A question or a task, with what the person attached to it (an alarm, a failed commit): the
    /// attached text goes to the engine with the question, marked as attached: something to read. And the
    /// person's standing instructions for their agent, if they wrote any (their own file, read by their own
    /// program: the agent cannot write it): the engine is started with them, and started again, continuing the
    /// conversation, when a question brings other ones than it was started with.
    Ask {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instructions: Option<String>,
    },
    /// Stop the question being answered (the engine's whole process group, and everything of it). The
    /// conversation is kept: the next question continues it.
    Stop,
    /// Whether a question is being answered.
    Status,
    /// End the conversation: the next question starts a new one.
    Forget,
    /// The conversations this person's agent keeps, and which one is current (ADR-067).
    List,
    /// Start a new conversation and make it current. Refused while a question is being answered, and where no
    /// conversation may be dropped to make room.
    New,
    /// Make another of the kept conversations current. Refused while a question is being answered, and for an id
    /// this person's agent does not keep.
    Select { id: String },
    /// Name a conversation; a person's name is never overwritten by the model. Refused for an empty title after
    /// it is cleaned, and for an id this person's agent does not keep.
    Rename { id: String, title: String },
    /// Delete a conversation. The one being answered is stopped first. Refused for an id this person's agent does
    /// not keep; deleting the current one makes the newest kept one current, or starts a new one.
    Delete { id: String },
    /// The person's answer to an `Event::FileRequest` on the same connection (ADR-064).
    FileResponse {
        id: String,
        approved: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

/// What the service says. Strict, as `Request` is: a kind or a field one
/// side does not know is refused, never guessed at. Both sides are one
/// system's build: a switch that changes either restarts the service (its unit names the new programs), so a
/// client and the service it reaches differ only for a moment, and then say so rather than misread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Event {
    /// A part of the answer, cleaned of escapes and invisible characters.
    Say { text: String },
    /// Something the agent did on the way, in words a person reads ("ran a command", "read a file"); a tool
    /// TorqOS has no words for, by its own name.
    Called { tool: String },
    /// A proposal the agent made through TorqOS's tools: the broker's number for it.
    Proposed { seq: u64 },
    /// The agent asks the person to view or edit a file in their home (ADR-064). The client shows the path,
    /// reason and exact edit, asks the person, performs it if approved, and replies with `Request::FileResponse`.
    FileRequest {
        id: String,
        op: FileOp,
        path: String,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        old_text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_text: Option<String>,
    },
    /// Something failed; what, in words.
    Error { text: String },
    /// The ask is over: 0 when it was answered, 137 when it was stopped (128 + the signal that ended the engine),
    /// 1 when it failed or was refused (the error before it says why). Every ask ends with it.
    Done { exit: i32 },
    /// The answer to `status` (and to `stop`, after it): whether a question is being answered.
    Status {
        running: bool,
        /// How many questions this conversation has had (shown on the Agent page).
        #[serde(default)]
        turns: usize,
        /// Which conversation this is: a number that changes whenever the conversation is forgotten, so a window
        /// that last saw another one knows its view is old. It says nothing of what was said; absent (0) from an
        /// older agent, which cannot tell.
        #[serde(default)]
        conversation: u64,
    },
    /// The conversation is forgotten.
    Forgotten,
    /// The answer to `list`, `new`, `select`, `rename` and `delete`: the conversations kept, newest first, and
    /// which one is current. `removed` is how many older ones the service has had to drop to stay within its cap
    /// (`torq.agent.sessions.max`), so the person is told (`Older conversations removed (N kept)`).
    Sessions { current: String, sessions: Vec<Session>, removed: usize },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes on the socket, pinned: a change to this format is a deliberate one, made on both sides at once.
    #[test]
    fn the_lines_on_the_socket() {
        let ask = Request::Ask { text: "why?".into(), context: None, instructions: None };
        assert_eq!(serde_json::to_string(&ask).unwrap(), r#"{"type":"ask","text":"why?"}"#);
        let with = Request::Ask { text: "this".into(), context: Some("alarm".into()), instructions: None };
        assert_eq!(serde_json::to_string(&with).unwrap(), r#"{"type":"ask","text":"this","context":"alarm"}"#);
        assert_eq!(serde_json::to_string(&Request::Stop).unwrap(), r#"{"type":"stop"}"#);
        assert_eq!(serde_json::to_string(&Request::Status).unwrap(), r#"{"type":"status"}"#);
        assert_eq!(serde_json::to_string(&Request::Forget).unwrap(), r#"{"type":"forget"}"#);
        for (e, line) in [
            (Event::Say { text: "a\n".into() }, r#"{"type":"say","text":"a\n"}"#),
            (Event::Called { tool: "read_journal".into() }, r#"{"type":"called","tool":"read_journal"}"#),
            (Event::Proposed { seq: 7 }, r#"{"type":"proposed","seq":7}"#),
            (Event::Error { text: "no".into() }, r#"{"type":"error","text":"no"}"#),
            (Event::Done { exit: 137 }, r#"{"type":"done","exit":137}"#),
            (Event::Status { running: false, turns: 3, conversation: 5 }, r#"{"type":"status","running":false,"turns":3,"conversation":5}"#),
            (Event::Forgotten, r#"{"type":"forgotten"}"#),
        ] {
            assert_eq!(serde_json::to_string(&e).unwrap(), line);
            assert_eq!(serde_json::from_str::<Event>(line).unwrap(), e);
        }
    }


    /// The conversations a person's agent keeps (ADR-067): new frames only, so an older client and an older
    /// service keep working as they did (the old service refuses `list` as "not a request"; the new client says
    /// so in plain words).
    #[test]
    fn the_conversations_on_the_socket() {
        for (r, line) in [
            (Request::List, r#"{"type":"list"}"#),
            (Request::New, r#"{"type":"new"}"#),
            (Request::Select { id: "torq-1765500000-3".into() }, r#"{"type":"select","id":"torq-1765500000-3"}"#),
            (Request::Rename { id: "torq-1765500000-3".into(), title: "Wi-Fi drops".into() }, r#"{"type":"rename","id":"torq-1765500000-3","title":"Wi-Fi drops"}"#),
            (Request::Delete { id: "torq-1765500000-3".into() }, r#"{"type":"delete","id":"torq-1765500000-3"}"#),
        ] {
            assert_eq!(serde_json::to_string(&r).unwrap(), line);
            assert_eq!(serde_json::from_str::<Request>(line).unwrap(), r);
        }
        let one = Session {
            id: "torq-1765500000-3".into(),
            title: "Wi-Fi drops".into(),
            title_from: TitleFrom::Model,
            updated_unix: 1765500123,
            questions: 2,
            running: false,
        };
        let e = Event::Sessions { current: one.id.clone(), sessions: vec![one.clone()], removed: 1 };
        let line = r#"{"type":"sessions","current":"torq-1765500000-3","sessions":[{"id":"torq-1765500000-3","title":"Wi-Fi drops","title_from":"model","updated_unix":1765500123,"questions":2,"running":false}],"removed":1}"#;
        assert_eq!(serde_json::to_string(&e).unwrap(), line);
        assert_eq!(serde_json::from_str::<Event>(line).unwrap(), e);
        // A title's source is one of three words, and nothing else.
        for (from, word) in [(TitleFrom::Model, "model"), (TitleFrom::Person, "person"), (TitleFrom::Question, "question")] {
            assert_eq!(serde_json::to_string(&from).unwrap(), format!("\"{word}\""));
        }
        assert!(serde_json::from_str::<TitleFrom>(r#""machine""#).is_err());
        // Status is byte-identical to what it was before the conversations' frames: a window's reset reads it.
        assert_eq!(
            serde_json::to_string(&Event::Status { running: false, turns: 3, conversation: 5 }).unwrap(),
            r#"{"type":"status","running":false,"turns":3,"conversation":5}"#
        );
    }

    /// A person's standing instructions go with the question, as a field of its own: absent when there are
    /// none (the line is then what it always was), and read back as they were sent.
    #[test]
    fn standing_instructions_go_with_the_question() {
        let with = Request::Ask { text: "why?".into(), context: None, instructions: Some("Always answer in German.\n".into()) };
        let line = r#"{"type":"ask","text":"why?","instructions":"Always answer in German.\n"}"#;
        assert_eq!(serde_json::to_string(&with).unwrap(), line);
        assert_eq!(serde_json::from_str::<Request>(line).unwrap(), with);
        let all = Request::Ask { text: "t".into(), context: Some("c".into()), instructions: Some("i".into()) };
        assert_eq!(serde_json::to_string(&all).unwrap(), r#"{"type":"ask","text":"t","context":"c","instructions":"i"}"#);
        assert_eq!(serde_json::from_str::<Request>(r#"{"type":"ask","text":"why?"}"#).unwrap(), Request::Ask { text: "why?".into(), context: None, instructions: None });
        assert!(serde_json::from_str::<Request>(r#"{"type":"ask","text":"x","instruction":"typo"}"#).is_err(), "a field it does not know is refused");
        // As the engine is given them: under a line that says whose words they are.
        assert_eq!(standing("  Always answer in German.\n\n"), "[Standing instructions from the person this agent works for]\nAlways answer in German.");
        assert!(!standing("-x").starts_with('-'), "never taken for an option");
        // What can be instructions: some text, at most 16 KiB, nothing a command's argument cannot carry.
        assert_eq!(instructions_ok("Explain commands: I am new to Linux."), Ok(()));
        assert_eq!(instructions_ok(&"x".repeat(MAX_INSTRUCTIONS)), Ok(()));
        assert_eq!(instructions_ok(&"x".repeat(MAX_INSTRUCTIONS + 1)), Err("they are longer than 16 KiB (16385 bytes)".into()));
        assert_eq!(instructions_ok(" \n\t"), Err("they are empty".into()));
        assert!(instructions_ok("a\0b").is_err());
    }
    #[test]
    fn an_unknown_kind_or_field_is_refused() {
        for bad in [r#"{"type":"apply","seq":3}"#, r#"{"type":"ask","text":"x","as":"bob"}"#, r#"{"text":"x"}"#, r#""stop""#, r#"{"type":"ask"}"#] {
            assert!(serde_json::from_str::<Request>(bad).is_err(), "{bad}");
        }
        // The old loop's word for a proposal's mark (removed with it): no event now.
        assert!(serde_json::from_str::<Event>(r#"{"type":"tainted","why":"coding-tool"}"#).is_err());
    }

    #[test]
    fn where_each_agent_listens() {
        assert_eq!(socket("alice"), "/run/torq-agent/alice.sock");
    }

    #[test]
    fn file_requests_and_sensitive_home_paths() {
        let req = Event::FileRequest {
            id: "f1".into(),
            op: FileOp::Edit,
            path: "~/notes.txt".into(),
            reason: "fix typo".into(),
            old_text: Some("teh".into()),
            new_text: Some("the".into()),
        };
        let line = serde_json::to_string(&req).unwrap();
        assert_eq!(
            line,
            r#"{"type":"filerequest","id":"f1","op":"edit","path":"~/notes.txt","reason":"fix typo","old_text":"teh","new_text":"the"}"#
        );
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), req);
        let resp = Request::FileResponse { id: "f1".into(), approved: true, content: Some("ok".into()), error: None };
        let rline = serde_json::to_string(&resp).unwrap();
        assert_eq!(rline, r#"{"type":"fileresponse","id":"f1","approved":true,"content":"ok"}"#);
        assert_eq!(serde_json::from_str::<Request>(&rline).unwrap(), resp);

        for blocked in ["", ".ssh/id_ed25519", ".gnupg/secring", ".config/torq/agent-instructions.md", ".config/gh/hosts.yml", ".aws/credentials", ".local/share/keyrings/login", ".claude/.credentials.json", ".netrc"] {
            assert!(sensitive_home_path(blocked), "{blocked} must be refused");
        }
        for ok in ["notes.txt", "projects/app/main.rs", ".config/starship.toml", ".bashrc", ".local/bin/myscript"] {
            assert!(!sensitive_home_path(ok), "{ok} should be askable");
        }
        // Edits that would be code run as the person: never, whatever the person answers.
        for runs in [
            "", ".bashrc", ".zshrc", ".profile", ".config/autostart/x.desktop", ".config/systemd/user/x.service",
            ".config/environment.d/10.conf", ".gitconfig", ".config/git/config", ".local/bin/ls",
            ".local/share/applications/x.desktop", "src/app/.git/hooks/pre-commit", "src/app/.git/config",
            "src/app/.envrc", "src/app/.env", ".config/cosmic/com.system76.CosmicSettings.Shortcuts/v1/custom",
            ".config/nix/nix.conf", ".ssh/rc", ".config/starship.toml", "src/app/.vscode/tasks.json", "bin/tool",
        ] {
            assert!(runs_as_person(runs), "{runs} runs as the person");
        }
        for plain in ["notes.txt", "src/app/main.rs", "Documents/report.md", "src/app/README.md", "binder/notes.txt"] {
            assert!(!runs_as_person(plain), "{plain} is plain data");
        }
    }
}
