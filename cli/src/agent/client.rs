//! The person's own agent, as every program of theirs reaches it (ADR-051 4): `torq ask`, the panel's
//! applet, the agent's window and TorqOS Settings speak to their service (`torq-agent@<you>.service`, on
//! `/run/torq-agent/<you>.sock`) through this one piece. It connects to the caller's own socket only —
//! named by the caller's uid, and refused unless that socket is theirs — and never waits for ever: a
//! service absent, frozen (a share being set up holds it still) or silent is an error in bounded time,
//! so no window or panel thread hangs on it. It holds no secret and runs nothing: what it sends is
//! torq-wire's `agent` requests; what it hands back is the service's events, as they come.

use super::{agent_of, is_agent};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use torq_wire::agent::{socket, Event, Request, MAX_LINE};

/// How long a connection, a request and a short answer (status, stop, forget) may take. Stop waits up to
/// 5 s for the engine to end before it answers; the first request may also start the service.
pub const QUICK: Duration = Duration::from_secs(15);
/// How long an answer may be silent between two of its events (the engine thinking, or a command it runs):
/// past it, the service is taken as not answering.
pub const QUIET: Duration = Duration::from_secs(660);
/// The most a whole answer may take: then the asker leaves it, which stops it.
pub const ANSWER_MAX: Duration = Duration::from_secs(4 * 3600);

/// Why the agent could not be asked.
#[derive(Debug, Clone, PartialEq)]
pub enum Unreachable {
    /// The caller has no agent account (they are not in `torq.agent.people`).
    NoAgent(String),
    /// The caller is an agent: it has none of its own.
    IsAgent,
    /// No socket: the machine's configuration names no model's service for the agents (`torq agent provider`).
    NoService(String),
    /// The socket is there but not the caller's.
    NotYours(String),
    /// The service did not answer in time, or ended before it answered: what it was asked.
    Silent(String),
    /// The service refused or failed: its words.
    Refused(String),
    /// Anything else (the socket's own error).
    Broken(String),
}

impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unreachable::NoAgent(agent) => write!(f, "you have no agent account on this machine ({agent}): the setting `torq agent people` names who has one (the owner, by default) — adding you is a system change, an administrator's"),
            Unreachable::IsAgent => write!(f, "this is an agent: it has no agent of its own to ask"),
            Unreachable::NoService(path) => write!(f, "your agent has no model yet: no provider is chosen. An administrator sets one (`set torq agent provider anthropic; set torq agent model <model>; commit`), then adds the API key on the Secrets page or with `request system secret set`. ({path} is not there.)"),
            Unreachable::NotYours(path) => write!(f, "{path}: not yours to connect to"),
            Unreachable::Silent(what) => write!(f, "your agent did not answer {what}"),
            Unreachable::Refused(text) => write!(f, "{text}"),
            Unreachable::Broken(text) => write!(f, "connecting to your agent: {text}"),
        }
    }
}

impl std::error::Error for Unreachable {}

impl Unreachable {
    /// The panel's one line for it.
    pub fn line(&self) -> String {
        match self {
            Unreachable::NoAgent(_) | Unreachable::IsAgent => "The agent is not set up for you".into(),
            Unreachable::NoService(_) => "The agent is not set up on this machine".into(),
            Unreachable::NotYours(_) => "Not reachable: its socket is not yours".into(),
            Unreachable::Silent(_) => "Not reachable: it does not answer".into(),
            Unreachable::Refused(t) | Unreachable::Broken(t) => format!("Not reachable: {}", crate::history::one_line(t, 80)),
        }
    }

    /// Whether the person has no agent here at all (no account, or no service), rather than one that failed.
    pub fn not_set_up(&self) -> bool {
        matches!(self, Unreachable::NoAgent(_) | Unreachable::IsAgent | Unreachable::NoService(_))
    }
}

/// What `status` says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Status {
    pub running: bool,
    /// How many questions this conversation has had.
    pub turns: usize,
    /// Which conversation it is: changes when it is forgotten (0: an older agent, which does not say).
    pub conversation: u64,
}

/// The conversations a person's agent keeps, and which one is current (ADR-067).
#[derive(Debug, Clone, PartialEq)]
pub struct Sessions {
    pub current: String,
    /// Newest first, with what each is called and how many questions it has had.
    pub sessions: Vec<torq_wire::agent::Session>,
    /// How many older ones the service's cap has made it drop.
    pub removed: usize,
}

/// The caller's own agent: its socket, and whose it must be.
#[derive(Debug, Clone)]
pub struct Client {
    path: PathBuf,
    uid: u32,
    quick: Duration,
    quiet: Duration,
    /// The person's standing instructions for their agent: the file they are read from at each question
    /// (none: a client that sends none — a test's).
    instructions: Option<PathBuf>,
}

fn has_account(passwd: &str, name: &str) -> bool {
    passwd.lines().any(|l| l.split(':').next() == Some(name))
}

impl Client {
    /// The caller's own agent, by the uid the kernel gives this process: its name, its agent account,
    /// its socket. Refused, plainly, for someone with no agent account, or an agent.
    pub fn mine() -> Result<Client, Unreachable> {
        let uid = rustix::process::getuid().as_raw();
        let passwd = std::fs::read_to_string("/etc/passwd").map_err(|e| Unreachable::Broken(format!("reading /etc/passwd: {e}")))?;
        let me = crate::name_of(&passwd, uid).ok_or_else(|| Unreachable::Broken(format!("uid {uid} has no name in /etc/passwd")))?;
        if is_agent(&me) {
            return Err(Unreachable::IsAgent);
        }
        let agent = agent_of(&me);
        if !has_account(&passwd, &agent) {
            return Err(Unreachable::NoAgent(agent));
        }
        Ok(Client { instructions: super::instructions::path(), ..Client::at(Path::new(&socket(&me)), uid) })
    }

    /// The agent on `path`, which must be `uid`'s socket.
    /// The unit that serves this socket: `torq-agent@<person>.service`, the person's own name in it (rather than
    /// a literal <you>).
    pub fn unit(&self) -> String {
        format!("torq-agent@{}.service", self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
    }

    /// Where an administrator reads why it did not answer.
    fn journal(&self) -> String {
        format!("journalctl -u {}, an administrator's", self.unit())
    }

    pub fn at(path: &Path, uid: u32) -> Client {
        Client { path: path.to_path_buf(), uid, quick: QUICK, quiet: QUIET, instructions: None }
    }

    /// The same, with other bounds (a test's).
    pub fn bounded(self, quick: Duration, quiet: Duration) -> Client {
        Client { quick, quiet, ..self }
    }

    /// A connection to the socket, if it is the caller's: within `quick`, even when the service is frozen
    /// and its queue full.
    fn connect(&self) -> Result<UnixStream, Unreachable> {
        use rustix::io::Errno;
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let shown = self.path.display().to_string();
        let m = match std::fs::metadata(&self.path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Unreachable::NoService(shown)),
            Err(e) => return Err(Unreachable::Broken(format!("{shown}: {e}"))),
        };
        // Its directory is root's (/run/torq-agent, 0755): no one else can put another socket in its place.
        if !m.file_type().is_socket() || m.uid() != self.uid {
            return Err(Unreachable::NotYours(shown));
        }
        let addr = rustix::net::SocketAddrUnix::new(&self.path).map_err(|e| Unreachable::Broken(format!("{shown}: {e}")))?;
        let fd = rustix::net::socket_with(rustix::net::AddressFamily::UNIX, rustix::net::SocketType::STREAM, rustix::net::SocketFlags::CLOEXEC | rustix::net::SocketFlags::NONBLOCK, None)
            .map_err(|e| Unreachable::Broken(e.to_string()))?;
        let deadline = Instant::now() + self.quick;
        loop {
            match rustix::net::connect(&fd, &addr) {
                Ok(()) => break,
                // Its queue is full (a frozen service): again, until the deadline.
                Err(Errno::AGAIN) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                Err(Errno::AGAIN) => return Err(Unreachable::Silent(format!("in time: it takes no connection ({})", self.journal()))),
                Err(Errno::NOENT) => return Err(Unreachable::NoService(shown)),
                Err(Errno::ACCESS) => return Err(Unreachable::NotYours(shown)),
                Err(Errno::CONNREFUSED) => return Err(Unreachable::Broken(format!("{shown}: nothing listens there (systemctl status {})", self.unit().replace(".service", ".socket")))),
                Err(e) => return Err(Unreachable::Broken(format!("{shown}: {e}"))),
            }
        }
        rustix::io::ioctl_fionbio(&fd, false).map_err(|e| Unreachable::Broken(e.to_string()))?;
        let conn = UnixStream::from(fd);
        conn.set_write_timeout(Some(self.quick)).map_err(|e| Unreachable::Broken(e.to_string()))?;
        conn.set_read_timeout(Some(self.quick)).map_err(|e| Unreachable::Broken(e.to_string()))?;
        Ok(conn)
    }

    /// One request sent on a new connection: the connection, to read its answer from.
    fn send(&self, r: &Request) -> Result<Lines, Unreachable> {
        let mut conn = self.connect()?;
        let line = serde_json::to_string(r).map_err(|e| Unreachable::Broken(e.to_string()))?;
        writeln!(conn, "{line}").map_err(|e| Unreachable::Broken(format!("asking your agent: {e}")))?;
        Ok(Lines { r: BufReader::new(conn), deadline: Some(Instant::now() + self.quick), quiet: None, journal: self.journal() })
    }

    /// Whether a task runs, and how much the conversation keeps.
    pub fn status(&self) -> Result<Status, Unreachable> {
        let mut l = self.send(&Request::Status)?;
        loop {
            match l.next("its status")? {
                Event::Status { running, turns, conversation } => return Ok(Status { running, turns, conversation }),
                Event::Error { text } => return Err(Unreachable::Refused(crate::history::clean(&text))),
                _ => {}
            }
        }
    }

    /// End the task that runs, whoever asked for it (the person's own, from anywhere): its status after.
    pub fn stop(&self) -> Result<Status, Unreachable> {
        let mut l = self.send(&Request::Stop)?;
        loop {
            match l.next("stop")? {
                Event::Status { running, turns, conversation } => return Ok(Status { running, turns, conversation }),
                Event::Error { text } => return Err(Unreachable::Refused(crate::history::clean(&text))),
                _ => {}
            }
        }
    }

    /// End the conversation, so the next question starts a new one (refused while a question is being answered).
    pub fn forget(&self) -> Result<(), Unreachable> {
        let mut l = self.send(&Request::Forget)?;
        loop {
            match l.next("forget")? {
                Event::Forgotten => return Ok(()),
                Event::Error { text } => return Err(Unreachable::Refused(crate::history::clean(&text))),
                _ => {}
            }
        }
    }

    /// One request about the conversations, and the service's list after it.
    fn conversations(&self, r: Request, what: &str) -> Result<Sessions, Unreachable> {
        let mut l = self.send(&r)?;
        loop {
            match l.next(what)? {
                Event::Sessions { current, sessions, removed } => return Ok(Sessions { current, sessions, removed }),
                Event::Error { text } => return Err(Unreachable::Refused(crate::history::clean(&text))),
                _ => {}
            }
        }
    }

    /// The conversations kept, newest first, and which one is current.
    pub fn sessions(&self) -> Result<Sessions, Unreachable> {
        self.conversations(Request::List, "its conversations")
    }

    /// Start a new conversation and make it current: the list after it is the service's.
    pub fn new_session(&self) -> Result<Sessions, Unreachable> {
        self.conversations(Request::New, "a new conversation")
    }

    /// Make another conversation current.
    pub fn select(&self, id: &str) -> Result<Sessions, Unreachable> {
        self.conversations(Request::Select { id: id.to_string() }, "another conversation")
    }

    /// Name a conversation: a person's name, which the model never overwrites.
    pub fn rename(&self, id: &str, title: &str) -> Result<Sessions, Unreachable> {
        self.conversations(Request::Rename { id: id.to_string(), title: title.to_string() }, "renaming a conversation")
    }

    /// Delete a conversation (the one being answered is stopped first).
    pub fn delete(&self, id: &str) -> Result<Sessions, Unreachable> {
        self.conversations(Request::Delete { id: id.to_string() }, "deleting a conversation")
    }

    /// The same, reading the person's standing instructions from `file` (a test's; `mine` names the person's own).
    pub fn with_instructions(self, file: &Path) -> Client {
        Client { instructions: Some(file.to_path_buf()), ..self }
    }

    /// Ask: the answer's events, as they come, `done` last. Dropping it before then ends the task (the
    /// service stops what no one hears). The person's standing instructions for their agent go with the
    /// question, read now from their own file; if there are some and they cannot be used, the question is asked
    /// without them and the answer says so (`Answer::note`).
    pub fn ask(&self, text: &str, context: Option<String>) -> Result<Answer, Unreachable> {
        let standing = self.instructions.as_deref().map_or(super::instructions::Instructions::None, super::instructions::read);
        let mut lines = self.send(&Request::Ask { text: text.to_string(), context, instructions: standing.text().map(String::from) })?;
        // Each of an answer's events comes within `quiet` of the one before, and the whole of it within ANSWER_MAX: a
        // service that keeps it coming never holds the asker for ever.
        lines.deadline = Some(Instant::now() + ANSWER_MAX);
        lines.quiet = Some(self.quiet);
        Ok(Answer { lines, over: false, note: standing.unusable().map(String::from) })
    }
}

/// A connection's lines, one event each, each at most `MAX_LINE` bytes; with a deadline, the whole of a
/// short answer is read by it, however slowly its bytes come.
struct Lines {
    r: BufReader<UnixStream>,
    deadline: Option<Instant>,
    /// The most between two events, besides the deadline (an answer's).
    quiet: Option<Duration>,
    /// Where an administrator reads why it is silent.
    journal: String,
}

impl Lines {
    /// The next event, or why there is none: `what` was asked.
    fn next(&mut self, what: &str) -> Result<Event, Unreachable> {
        let silent = || Unreachable::Silent(format!("{what} in time ({})", self.journal));
        let mut line = Vec::new();
        loop {
            if let Some(d) = self.deadline {
                let left = d.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(silent());
                }
                self.r.get_ref().set_read_timeout(Some(self.quiet.map_or(left, |q| q.min(left)))).map_err(|e| Unreachable::Broken(e.to_string()))?;
            }
            let got = match self.r.fill_buf() {
                Ok(b) => b,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Err(silent()),
                Err(e) => return Err(Unreachable::Broken(format!("reading your agent's answer: {e}"))),
            };
            if got.is_empty() {
                return Err(Unreachable::Silent(format!("{what}: it ended before it answered ({})", self.journal)));
            }
            let (used, whole) = match got.iter().position(|&b| b == b'\n') {
                Some(i) => (i + 1, true),
                None => (got.len(), false),
            };
            line.extend_from_slice(&got[..used]);
            self.r.consume(used);
            if line.len() > MAX_LINE + 1 {
                return Err(Unreachable::Broken(format!("your agent said something longer than {MAX_LINE} bytes")));
            }
            if whole {
                break;
            }
        }
        serde_json::from_slice(&line).map_err(|_| Unreachable::Broken("your agent said something this torq does not know".into()))
    }
}

/// An answer, streamed: each event as the service says it, ending with `done`; an error ends it too.
pub struct Answer {
    lines: Lines,
    over: bool,
    /// Something the person is told with the answer, not part of it: their instructions for their agent could
    /// not be used, and why. Said once, by whoever shows the answer.
    note: Option<String>,
}

impl Answer {
    /// What the person is told beside the answer (their instructions could not be used: why), once.
    pub fn note(&mut self) -> Option<String> {
        self.note.take()
    }

    /// Send a `Request::FileResponse` back on this active `Ask` socket connection (ADR-064).
    pub fn reply_file(&mut self, resp: &Request) -> Result<(), Unreachable> {
        let line = serde_json::to_string(resp).map_err(|e| Unreachable::Broken(e.to_string()))?;
        let conn = self.lines.r.get_mut();
        writeln!(conn, "{line}").and_then(|()| conn.flush()).map_err(|e| Unreachable::Broken(format!("answering your agent's file request: {e}")))
    }
}

impl Iterator for Answer {
    type Item = Result<Event, Unreachable>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.over {
            return None;
        }
        let e = self.lines.next("your question");
        self.over = matches!(e, Ok(Event::Done { .. }) | Err(_));
        Some(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn me() -> u32 {
        rustix::process::getuid().as_raw()
    }

    /// A fake service on a socket in a temporary directory: to each connection, after its first line,
    /// the lines `say` gives for it (none: it stays silent, holding the connection). Each request read is
    /// kept, for the test to look at.
    fn service(say: impl Fn(&str) -> Vec<String> + Send + 'static) -> (tempfile::TempDir, PathBuf, std::sync::mpsc::Receiver<String>) {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("me.sock");
        let l = UnixListener::bind(&path).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(conn) = conn else { return };
                let mut r = BufReader::new(conn.try_clone().unwrap());
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let _ = tx.send(first.trim_end().to_string());
                let lines = say(first.trim_end());
                let mut w = conn;
                if lines.is_empty() {
                    std::thread::sleep(Duration::from_secs(30));
                }
                for l in lines {
                    let _ = writeln!(w, "{l}");
                }
            }
        });
        (d, path, rx)
    }

    fn quick(path: &Path) -> Client {
        Client::at(path, me()).bounded(Duration::from_millis(500), Duration::from_millis(500))
    }

    /// An answer streamed: each of its events, `done` last, then nothing; the request as the wire says.
    #[test]
    fn an_answer_streamed() {
        let (_d, path, asked) = service(|_| {
            [
                r#"{"type":"called","tool":"read_journal"}"#,
                r#"{"type":"say","text":"fine"}"#,
                r#"{"type":"proposed","seq":7}"#,
                r#"{"type":"done","exit":0}"#,
                r#"{"type":"say","text":"after done"}"#,
            ]
            .map(String::from)
            .to_vec()
        });
        let got: Vec<_> = quick(&path).ask("why?", None).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(
            got,
            vec![
                Event::Called { tool: "read_journal".into() },
                Event::Say { text: "fine".into() },
                Event::Proposed { seq: 7 },
                Event::Done { exit: 0 },
            ],
            "nothing after done"
        );
        assert_eq!(asked.recv().unwrap(), r#"{"type":"ask","text":"why?"}"#);
    }


    /// The person's standing instructions go with each question, read from their file when it is asked; none
    /// written, none sent; a file that cannot be used is not sent, and the answer carries a note saying why, once.
    #[test]
    fn standing_instructions_are_sent_with_the_question() {
        let (d, path, asked) = service(|_| vec![r#"{"type":"done","exit":0}"#.into()]);
        let file = d.path().join("agent-instructions.md");
        let c = quick(&path).with_instructions(&file);
        let ask = |c: &Client| {
            let mut a = c.ask("why?", None).unwrap();
            let note = a.note();
            assert_eq!(a.note(), None, "said once");
            assert_eq!(a.collect::<Result<Vec<_>, _>>().unwrap(), [Event::Done { exit: 0 }]);
            (asked.recv().unwrap(), note)
        };
        assert_eq!(ask(&c), (r#"{"type":"ask","text":"why?"}"#.to_string(), None), "no file: none sent");
        std::fs::write(&file, "Always answer in German.\n").unwrap();
        assert_eq!(ask(&c), (r#"{"type":"ask","text":"why?","instructions":"Always answer in German.\n"}"#.to_string(), None));
        std::fs::write(&file, "Explain commands.").unwrap();
        assert_eq!(ask(&c).0, r#"{"type":"ask","text":"why?","instructions":"Explain commands."}"#, "read again at each question");
        std::fs::write(&file, "x".repeat(torq_wire::agent::MAX_INSTRUCTIONS + 1)).unwrap();
        let (sent, note) = ask(&c);
        assert_eq!(sent, r#"{"type":"ask","text":"why?"}"#, "too long: asked without them");
        assert!(note.is_some_and(|n| n.starts_with("Your instructions for your agent are not used: they are longer than 16 KiB")));
        // A client with no file named (a test's own) sends none, whatever the person has.
        assert_eq!(ask(&quick(&path)), (r#"{"type":"ask","text":"why?"}"#.to_string(), None));
    }
    #[test]
    fn status_stop_and_forget() {
        let (_d, path, asked) = service(|req| match req {
            r#"{"type":"status"}"# => vec![r#"{"type":"status","running":true,"turns":4,"conversation":7}"#.into()],
            r#"{"type":"stop"}"# => vec![r#"{"type":"status","running":false,"turns":4,"conversation":7}"#.into()],
            _ => vec![r#"{"type":"error","text":"your agent is answering a question: stop it first\u001b[2J"}"#.into(), r#"{"type":"done","exit":1}"#.into()],
        });
        let c = quick(&path);
        assert_eq!(c.status().unwrap(), Status { running: true, turns: 4, conversation: 7 });
        assert_eq!(c.stop().unwrap(), Status { running: false, turns: 4, conversation: 7 });
        let refused = c.forget().unwrap_err();
        assert!(matches!(&refused, Unreachable::Refused(t) if t.starts_with("your agent is answering") && !t.contains('\u{1b}')), "{refused:?}");
        let sent: Vec<String> = asked.try_iter().collect();
        assert_eq!(sent, [r#"{"type":"status"}"#, r#"{"type":"stop"}"#, r#"{"type":"forget"}"#]);
    }

    /// The conversations: each request goes as the wire says, and the service's list is handed back as it came.
    #[test]
    fn the_conversations_are_listed_new_selected_renamed_and_deleted() {
        let line = r#"{"type":"sessions","current":"torq-1-2","sessions":[{"id":"torq-1-2","title":"Wi-Fi drops","title_from":"model","updated_unix":1765500123,"questions":2,"running":false},{"id":"torq-1-1","title":"","title_from":"question","updated_unix":1765500000,"questions":0,"running":false}],"removed":3}"#;
        let (_d, path, asked) = service(move |_| vec![line.to_string()]);
        let c = quick(&path);
        let want = Sessions {
            current: "torq-1-2".into(),
            sessions: vec![
                torq_wire::agent::Session {
                    id: "torq-1-2".into(),
                    title: "Wi-Fi drops".into(),
                    title_from: torq_wire::agent::TitleFrom::Model,
                    updated_unix: 1765500123,
                    questions: 2,
                    running: false,
                },
                torq_wire::agent::Session {
                    id: "torq-1-1".into(),
                    title: String::new(),
                    title_from: torq_wire::agent::TitleFrom::Question,
                    updated_unix: 1765500000,
                    questions: 0,
                    running: false,
                },
            ],
            removed: 3,
        };
        for got in [c.sessions().unwrap(), c.new_session().unwrap(), c.select("torq-1-2").unwrap(), c.rename("torq-1-2", "x").unwrap(), c.delete("torq-1-1").unwrap()] {
            assert_eq!(got, want);
        }
        assert_eq!(
            asked.try_iter().collect::<Vec<_>>(),
            [
                r#"{"type":"list"}"#,
                r#"{"type":"new"}"#,
                r#"{"type":"select","id":"torq-1-2"}"#,
                r#"{"type":"rename","id":"torq-1-2","title":"x"}"#,
                r#"{"type":"delete","id":"torq-1-1"}"#
            ]
        );
    }

    /// An older service does not know `list`: it refuses the frame as "not a request", and the client says so in
    /// plain words, within its bound (never a guess at what the answer might have been).
    #[test]
    fn an_older_service_refuses_the_conversations_in_plain_words() {
        let (_d, path, asked) = service(|_| {
            vec![
                r#"{"type":"error","text":"not a request: unknown variant `list`\u001b[2J"}"#.into(),
                r#"{"type":"done","exit":1}"#.into(),
            ]
        });
        let t = Instant::now();
        let e = quick(&path).sessions().unwrap_err();
        assert!(matches!(&e, Unreachable::Refused(t) if t.starts_with("not a request") && !t.contains('\u{1b}')), "{e:?}");
        assert!(t.elapsed() < Duration::from_secs(2));
        assert_eq!(asked.recv().unwrap(), r#"{"type":"list"}"#);
    }

    /// A service that never answers: every call ends, in its bound.
    #[test]
    fn a_silent_service_times_out() {
        let (_d, path, _asked) = service(|_| vec![]);
        let c = quick(&path);
        let t = Instant::now();
        assert!(matches!(c.status(), Err(Unreachable::Silent(_))));
        let mut a = c.ask("hello", None).unwrap();
        let first = a.next();
        assert!(matches!(first, Some(Err(Unreachable::Silent(_)))), "{first:?}");
        assert!(a.next().is_none(), "over at its error");
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    }

    /// A service that ends without its last word: an error, not an answer.
    #[test]
    fn a_service_that_ends_early() {
        let (_d, path, _asked) = service(|_| vec![r#"{"type":"say","text":"half"}"#.into()]);
        let got: Vec<_> = quick(&path).ask("q", None).unwrap().collect();
        assert_eq!(got[0], Ok(Event::Say { text: "half".into() }));
        assert!(matches!(got[1], Err(Unreachable::Silent(_))) && got.len() == 2, "{got:?}");
    }

    /// Only the caller's own socket: one of another uid is refused before anything is sent; no socket is
    /// no service; a file that is not a socket is not theirs either.
    #[test]
    fn only_ones_own_socket() {
        let (d, path, asked) = service(|_| vec![r#"{"type":"status","running":false,"turns":0}"#.into()]);
        let other = Client::at(&path, me() + 1).bounded(Duration::from_millis(500), Duration::from_millis(500));
        assert_eq!(other.status().unwrap_err(), Unreachable::NotYours(path.display().to_string()));
        assert!(other.ask("hi", None).is_err());
        assert!(asked.recv_timeout(Duration::from_millis(200)).is_err(), "nothing was sent");
        assert!(matches!(quick(&d.path().join("none.sock")).status(), Err(Unreachable::NoService(_))));
        std::fs::write(d.path().join("file"), "").unwrap();
        assert!(matches!(quick(&d.path().join("file")).status(), Err(Unreachable::NotYours(_))));
        assert!(quick(&path).status().unwrap() == Status { running: false, turns: 0, conversation: 0 }, "one's own is asked; an agent that names no conversation is 0");
    }

    /// A socket no one listens on any more: an error at once, not a wait.
    #[test]
    fn nothing_listening() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("gone.sock");
        drop(UnixListener::bind(&path).unwrap());
        assert!(matches!(quick(&path).status(), Err(Unreachable::Broken(t)) if t.contains("nothing listens")));
    }

    /// A service whose queue is full (frozen, never accepting): connecting gives up at its bound.
    #[test]
    fn a_frozen_service_is_given_up_on() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("frozen.sock");
        let fd = rustix::net::socket(rustix::net::AddressFamily::UNIX, rustix::net::SocketType::STREAM, None).unwrap();
        rustix::net::bind(&fd, &rustix::net::SocketAddrUnix::new(&path).unwrap()).unwrap();
        rustix::net::listen(&fd, 0).unwrap();
        // Fill its queue: connections no one accepts.
        let mut held = vec![];
        for _ in 0..8 {
            let s = rustix::net::socket_with(rustix::net::AddressFamily::UNIX, rustix::net::SocketType::STREAM, rustix::net::SocketFlags::NONBLOCK, None).unwrap();
            if rustix::net::connect(&s, &rustix::net::SocketAddrUnix::new(&path).unwrap()).is_err() {
                break;
            }
            held.push(s);
        }
        let t = Instant::now();
        assert!(matches!(quick(&path).status(), Err(Unreachable::Silent(_))));
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    }

    #[test]
    fn whose_name_is_this_uid() {
        let passwd = "root:x:0:0::/root:/bin/sh\nalice:x:1000:100::/home/alice:/bin/sh\ntorq-agent-alice:x:990:990::/var/lib/torq-agent-alice:/sbin/nologin\n";
        assert_eq!(crate::name_of(passwd, 1000).as_deref(), Some("alice"));
        assert_eq!(crate::name_of(passwd, 1001), None);
        assert!(has_account(passwd, "torq-agent-alice") && !has_account(passwd, "torq-agent-bob"));
    }

    #[test]
    fn what_the_panel_says_of_each() {
        assert_eq!(Unreachable::NoAgent("torq-agent-me".into()).line(), "The agent is not set up for you");
        assert!(Unreachable::NoService("/x".into()).not_set_up() && !Unreachable::Silent("x".into()).not_set_up());
        assert!(!Unreachable::Refused("a\nb\u{1b}".into()).line().contains(['\n', '\u{1b}']));
    }

    /// A service that trickles its answer a byte at a time, never ending the line: one deadline for the
    /// whole short answer, not one for each byte.
    #[test]
    fn a_trickling_service_is_given_up_on() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("slow.sock");
        let l = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            if let Ok((mut c, _)) = l.accept() {
                for _ in 0..200 {
                    if c.write_all(b" ").is_err() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
        let t = Instant::now();
        assert!(matches!(quick(&path).status(), Err(Unreachable::Silent(_))));
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    }
}
