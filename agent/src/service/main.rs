//! `torq-agent-service <person>` (ADR-051 3, ADR-064): a person's internal TorqOS agent service.
//!
//! Runs as `torq-agent-<person>` inside its hardened systemd unit (`modules/agent.nix`), activated by its
//! Unix socket (`/run/torq-agent/<person>.sock`, handed over on stdin). Answers only `<person>` (checked via
//! `SO_PEERCRED`), runs TorqOS's own Rust API-only harness (`harness.rs`, `api.rs`) through `torq-model-proxy`
//! (Anthropic, OpenAI, OpenRouter, custom HTTPS endpoint, or local `torq-llm`), keeps bounded conversation
//! history (`kept.rs`), and handles `Request::FileResponse` on the active `Ask` connection when the agent
//! asks the person to view or edit a file in `/home/<person>`.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), forbid(dead_code))]
#![cfg_attr(test, deny(dead_code))]

mod api;
mod harness;
mod kept;
mod space;

use anyhow::{bail, Context, Result};
use api::Provider;
use harness::{FileAnswer, TurnConfig};
use serde::Deserialize;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use torq_agent::clean;
use torq_agent::machine::Machine;
use torq_wire::agent::{Event, Request, MAX_LINE};

/// Write timeout to a client socket.
const WRITE_WAIT: Duration = Duration::from_secs(10);
/// Wait for a person's answer to a `FileRequest` before timing out.
const FILE_ASK_WAIT: Duration = Duration::from_secs(300);
/// Wait for an active ask thread to finish unwinding after cancellation.
const STOP_WAIT: Duration = Duration::from_secs(5);
/// How long naming a conversation may take after its first answer (then the call is cancelled).
const TITLE_WAIT: Duration = Duration::from_secs(30);
/// Exit code when stopped by user (128 + SIGKILL).
const STOPPED: i32 = 137;
/// Default path to the service configuration written by `modules/agent.nix`.
const CONFIG_PATH: &str = "/etc/torq/agent-service.json";
/// Default NixOS options schema path.
const SCHEMA_PATH: &str = "/etc/torq/nixos-schema.json";

/// Service configuration written by `modules/agent.nix` (`/etc/torq/agent-service.json`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServiceConfig {
    provider: Option<String>,
    model: Option<String>,
    #[serde(default)]
    journal: bool,
    #[serde(default = "default_history_days")]
    history_days: u32,
    #[serde(default = "default_sessions_max")]
    sessions_max: usize,
    #[serde(default = "default_proxy_port")]
    proxy_port: u16,
}

fn default_history_days() -> u32 {
    30
}

fn default_sessions_max() -> usize {
    50
}

fn read_home_state(file: &Path) -> torq_wire::home::Home {
    match std::fs::read_to_string(file) {
        Ok(text) => torq_wire::home::parse(&text, |p| std::fs::read_to_string(p).ok()),
        Err(_) => torq_wire::home::Home::Unknown,
    }
}

fn default_proxy_port() -> u16 {
    7801
}

/// Shared socket writer: one JSON event line at a time.
#[derive(Clone)]
struct Out(Arc<Mutex<(UnixStream, bool)>>);

impl Out {
    fn new(conn: &UnixStream) -> Result<Out> {
        let w = conn.try_clone()?;
        w.set_write_timeout(Some(WRITE_WAIT))?;
        Ok(Out(Arc::new(Mutex::new((w, false)))))
    }

    fn send(&self, e: &Event) {
        let mut g = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let (s, gone) = &mut *g;
        if !*gone && writeln!(s, "{}", serde_json::to_string(e).unwrap_or_default()).and_then(|()| s.flush()).is_err() {
            *gone = true;
            let _ = s.shutdown(std::net::Shutdown::Write);
        }
    }
}

/// State of an in-flight `Ask`.
struct Asking {
    conn: u64,
    cancel: Arc<AtomicBool>,
    pending_file: Option<(String, mpsc::Sender<FileAnswer>)>,
}

struct Now {
    conversation: kept::Session,
    generation: u64,
    asking: Option<Asking>,
    /// How many older conversations the service has had to drop to stay within its cap (said in the window).
    removed: usize,
}

struct Agent {
    person: String,
    uid: u32,
    home: PathBuf,
    provider: Provider,
    model: String,
    proxy_addr: SocketAddr,
    journal: bool,
    history_days: u32,
    /// The most conversations the person keeps (`torq.agent.sessions.max`).
    sessions_max: usize,
    home_file: PathBuf,
    schema: PathBuf,
    proxy_env: Vec<(String, String)>,
    kept: kept::Kept,
    /// The home TorqOS's own tools run with (torqcli, its Nix): in the service's state, out of every command's reach.
    tools_home: PathBuf,
    now: Mutex<Now>,
    /// One naming call at a time (a new conversation, after its first answer: ADR-067).
    naming: AtomicBool,
    procs: Option<PathBuf>,
    /// torq-agent-scope, beside this program: every command the agent runs is started through it.
    scope: Option<PathBuf>,
}

fn peer_is(conn: &UnixStream, uid: u32) -> Result<bool> {
    let peer = rustix::net::sockopt::socket_peercred(conn).context("asking the kernel who connected")?;
    Ok(peer.uid.as_raw() == uid)
}

#[derive(Debug, PartialEq)]
enum Line {
    Text(String),
    Dropped,
    End,
}

fn read_line(r: &mut impl BufRead, max: usize) -> std::io::Result<Line> {
    let mut buf = Vec::new();
    let n = r.by_ref().take(max as u64 + 1).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(Line::End);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    } else if buf.len() > max {
        loop {
            buf.clear();
            let n = r.by_ref().take(64 * 1024).read_until(b'\n', &mut buf)?;
            if n == 0 || buf.last() == Some(&b'\n') {
                return Ok(Line::Dropped);
            }
        }
    }
    Ok(String::from_utf8(buf).map(Line::Text).unwrap_or(Line::Dropped))
}

impl Agent {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn status(&self) -> Event {
        let now = self.now();
        Event::Status { running: now.asking.is_some(), turns: now.conversation.questions, conversation: now.generation }
    }

    /// The conversations kept, newest first, the current one, and how many older ones the cap has dropped.
    fn sessions(&self) -> Event {
        let now = self.now();
        let sessions = self
            .kept
            .list()
            .into_iter()
            .map(|s| torq_wire::agent::Session {
                running: now.asking.is_some() && s.id == now.conversation.id,
                id: s.id,
                title: s.title,
                title_from: s.title_from,
                updated_unix: s.updated_unix,
                questions: s.questions,
            })
            .collect();
        Event::Sessions { current: now.conversation.id.clone(), sessions, removed: now.removed }
    }

    fn stop_first(&self) -> Result<()> {
        anyhow::ensure!(self.now().asking.is_none(), "your agent is answering a question: stop it first");
        Ok(())
    }

    /// A new conversation, current; the oldest go to make room (never the current one: refused instead).
    fn new_session(&self) -> Result<()> {
        self.stop_first()?;
        let (fresh, dropped) = self.kept.create(self.sessions_max)?;
        let next = self.kept.bump_generation()?;
        let mut now = self.now();
        now.generation = next;
        now.conversation = fresh;
        now.removed = now.removed.saturating_add(dropped);
        Ok(())
    }

    /// The id a person typed: the whole one, or the beginning of exactly one (`show system agent sessions` prints
    /// each id's first eight characters).
    fn resolve(&self, id: &str) -> Result<String> {
        if kept::valid_id(id) && self.kept.get(id)?.is_some() {
            return Ok(id.to_string());
        }
        let matching: Vec<String> = self.kept.list().into_iter().filter(|s| s.id.starts_with(id)).map(|s| s.id).collect();
        match matching.as_slice() {
            [] => bail!("no conversation of yours has an id that begins with {id}: `show system agent sessions` lists them"),
            [one] => Ok(one.clone()),
            many => bail!(
                "{id} is the beginning of more than one conversation's id: {}. Give more of it.",
                many.iter().take(3).map(|i| i.chars().take(8).collect::<String>()).collect::<Vec<_>>().join(", ")
            ),
        }
    }

    fn select(&self, id: &str) -> Result<()> {
        self.stop_first()?;
        let id = self.resolve(id)?;
        if self.now().conversation.id == id {
            return Ok(());
        }
        let Some(session) = self.kept.get(&id)? else {
            bail!("no conversation of yours has the id {id}: `show system agent sessions` lists them");
        };
        self.kept.set_current(&id)?;
        let next = self.kept.bump_generation()?;
        let mut now = self.now();
        now.generation = next;
        now.conversation = session;
        Ok(())
    }

    fn rename(&self, id: &str, title: &str) -> Result<()> {
        let id = self.resolve(id)?;
        let Some(clean) = kept::clean_title(title) else {
            bail!("a conversation's name cannot be empty");
        };
        let Some(mut session) = self.kept.get(&id)? else {
            bail!("no conversation of yours has the id {id}: `show system agent sessions` lists them");
        };
        // The person's words: the model never writes over them.
        session.title = clean.clone();
        session.title_from = torq_wire::agent::TitleFrom::Person;
        self.kept.store(&session)?;
        let mut now = self.now();
        if now.conversation.id == id {
            now.conversation.title = clean;
            now.conversation.title_from = torq_wire::agent::TitleFrom::Person;
        }
        Ok(())
    }

    /// Delete a conversation. The one being answered is stopped first; deleting the current one makes the newest
    /// kept one current, or starts a new one. A window showing it resets (the generation moves).
    fn delete(&self, id: &str) -> Result<()> {
        let id = self.resolve(id)?;
        let Some(_) = self.kept.get(&id)? else {
            bail!("no conversation of yours has the id {id}: `show system agent sessions` lists them");
        };
        let (current, asking) = {
            let now = self.now();
            (now.conversation.id == id, now.asking.is_some())
        };
        if asking && !current {
            bail!("your agent is answering a question: stop it first");
        }
        if asking {
            self.stop(None);
        }
        self.kept.delete(&id)?;
        if !current {
            return Ok(());
        }
        // The displayed conversation is gone: what is shown must be another one, or a new one.
        let next = match self.kept.list().into_iter().next().and_then(|s| self.kept.get(&s.id).ok().flatten()) {
            Some(s) => {
                self.kept.set_current(&s.id)?;
                s
            }
            None => self.kept.create(self.sessions_max)?.0,
        };
        let generation = self.kept.bump_generation()?;
        let mut now = self.now();
        now.generation = generation;
        now.conversation = next;
        Ok(())
    }

    /// Name a conversation after its first answered turn: one bounded call, no tools, recorded like every other
    /// under the same session id (ADR-067). It runs after the answer is sent, so the answer is never delayed; one
    /// at a time. On no model, an error, or a result that cleans to nothing, the first question names it instead.
    /// A person's name, or a conversation deleted while the call runs, is left alone (checked under the lock).
    fn name(&self, id: &str, question: &str, answer: &str) {
        use std::sync::atomic::Ordering::Relaxed;
        if self.naming.swap(true, Relaxed) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                std::thread::sleep(TITLE_WAIT);
                cancel.store(true, Relaxed);
            });
        }
        let raw = api::name_conversation(self.proxy_addr, self.provider, &self.model, id, question, answer, &cancel);
        if let Err(e) = &raw {
            eprintln!("torq-agent-service: naming the conversation: {e:#}");
        }
        let named = raw.ok().and_then(|t| kept::clean_title(&t)).map(|t| (t, torq_wire::agent::TitleFrom::Model));
        let (title, from) = named.or_else(|| kept::clean_title(question).map(|t| (t, torq_wire::agent::TitleFrom::Question))).map_or((None, torq_wire::agent::TitleFrom::Question), |(t, f)| (Some(t), f));
        let mut now = self.now();
        if now.conversation.id == id && now.conversation.title_from == torq_wire::agent::TitleFrom::Question && now.conversation.title.is_empty() {
            if let Some(t) = title {
                now.conversation.title = t;
                now.conversation.title_from = from;
                let snapshot = now.conversation.clone();
                drop(now);
                if let Err(e) = self.kept.store(&snapshot) {
                    eprintln!("torq-agent-service: saving a conversation's name: {e:#}");
                }
            }
        }
        self.naming.store(false, Relaxed);
    }

    fn serve(self: &Arc<Self>, conn: UnixStream, id: u64) -> Result<()> {
        let out = Out::new(&conn)?;
        let refuse = |text: String| {
            out.send(&Event::Error { text });
            out.send(&Event::Done { exit: 1 });
        };
        if !peer_is(&conn, self.uid)? {
            refuse(format!("this is {}'s agent: it answers {} alone", self.person, self.person));
            let _ = conn.shutdown(std::net::Shutdown::Write);
            let deadline = Instant::now() + Duration::from_secs(2);
            let (mut left, mut buf) = (64 * 1024usize, [0u8; 4096]);
            while left > 0 {
                let Some(wait) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else { break };
                let _ = conn.set_read_timeout(Some(wait));
                match (&conn).read(&mut buf) {
                    Ok(n) if n > 0 => left = left.saturating_sub(n),
                    _ => break,
                }
            }
            return Ok(());
        }
        let mut r = BufReader::new(conn);
        loop {
            let line = match read_line(&mut r, MAX_LINE) {
                Ok(Line::Text(l)) => l,
                Ok(Line::End) => break,
                Ok(Line::Dropped) => {
                    refuse(format!("not a request: longer than {MAX_LINE} bytes, or not UTF-8"));
                    continue;
                }
                Err(e) => {
                    refuse(format!("reading the request: {e}"));
                    break;
                }
            };
            match serde_json::from_str::<Request>(&line) {
                Err(e) => refuse(format!("not a request: {e}")),
                Ok(Request::Ask { text, context, instructions }) => {
                    if self.now().asking.as_ref().is_some_and(|a| a.conn == id) {
                        out.send(&Event::Error { text: "this connection's question is still being answered: wait for its end, or stop it".into() });
                        out.send(&self.status());
                        continue;
                    }
                    if let Err(e) = self.ask(text, context, instructions, out.clone(), id) {
                        refuse(format!("{e:#}"));
                    }
                }
                Ok(Request::FileResponse { id: req_id, approved, content, error }) => {
                    let mut now = self.now();
                    if let Some(asking) = now.asking.as_mut().filter(|a| a.conn == id) {
                        if let Some((expected, tx)) = asking.pending_file.take() {
                            if expected == req_id {
                                let _ = tx.send(FileAnswer { approved, content, error });
                            } else {
                                asking.pending_file = Some((expected, tx));
                            }
                        }
                    }
                }
                Ok(Request::Stop) => {
                    self.stop(None);
                    out.send(&self.status());
                }
                Ok(Request::Status) => out.send(&self.status()),
                Ok(Request::Forget) => match self.forget() {
                    Ok(()) => out.send(&Event::Forgotten),
                    Err(e) => refuse(format!("{e:#}")),
                },
                Ok(Request::List) => out.send(&self.sessions()),
                Ok(Request::New) => match self.new_session() {
                    Ok(()) => out.send(&self.sessions()),
                    Err(e) => refuse(format!("{e:#}")),
                },
                Ok(Request::Select { id }) => match self.select(&id) {
                    Ok(()) => out.send(&self.sessions()),
                    Err(e) => refuse(format!("{e:#}")),
                },
                Ok(Request::Rename { id, title }) => match self.rename(&id, &title) {
                    Ok(()) => out.send(&self.sessions()),
                    Err(e) => refuse(format!("{e:#}")),
                },
                Ok(Request::Delete { id }) => match self.delete(&id) {
                    Ok(()) => out.send(&self.sessions()),
                    Err(e) => refuse(format!("{e:#}")),
                },
            }
        }
        self.stop(Some(id));
        Ok(())
    }

    fn ask(self: &Arc<Self>, text: String, context: Option<String>, instructions: Option<String>, out: Out, conn: u64) -> Result<()> {
        if text.trim().is_empty() {
            bail!("the question is empty");
        }
        if let Some(ref inst) = instructions {
            if let Err(why) = torq_wire::agent::instructions_ok(inst) {
                bail!("your standing instructions could not be used: {why}");
            }
        }
        // Fail closed when the agent's home quota setup is blocked (ADR-060).
        let home_state = read_home_state(&self.home_file);
        if let torq_wire::home::Home::Blocked { ref why } = home_state {
            bail!(
                "your agent's home could not be given its limit (`torq agent home limit`), so nothing was asked: {why}. \
                 An administrator can look: `systemctl status torq-agent-homes.service`."
            );
        }
        if let Some(full) = space::words(space::room(&self.home), "TorqOS Agent", &home_state, self.history_days, false) {
            bail!("{full}");
        }

        let (cancel, mut messages, session_id) = {
            let mut now = self.now();
            if now.asking.is_some() {
                bail!("your agent is already answering another question: wait for it, or stop it");
            }
            let cancel = Arc::new(AtomicBool::new(false));
            now.asking = Some(Asking { conn, cancel: cancel.clone(), pending_file: None });
            (cancel, now.conversation.messages.clone(), now.conversation.id.clone())
        };

        let agent = self.clone();
        std::thread::spawn(move || {
            // TorqOS's own tools run with a home of their own, which no command of the agent's can write (it is in what
            // the service keeps): nothing planted in the agent's home changes what torqcli or Nix read.
            let host = Machine { home: agent.tools_home.clone() };
            let emit_out = out.clone();
            let ask_agent = agent.clone();
            let ask_cancel = cancel.clone();
            let ask_out = out.clone();

            let ask_file = move |req: Event| -> Result<FileAnswer> {
                let req_id = match &req {
                    Event::FileRequest { id, .. } => id.clone(),
                    _ => bail!("internal error: expected FileRequest"),
                };
                let (tx, rx) = mpsc::channel();
                {
                    let mut now = ask_agent.now();
                    let Some(asking) = now.asking.as_mut() else {
                        bail!("stopped");
                    };
                    asking.pending_file = Some((req_id, tx));
                }
                ask_out.send(&req);
                let deadline = Instant::now() + FILE_ASK_WAIT;
                loop {
                    if ask_cancel.load(Ordering::Relaxed) {
                        bail!("stopped by user");
                    }
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        let mut now = ask_agent.now();
                        if let Some(a) = now.asking.as_mut() {
                            a.pending_file = None;
                        }
                        return Ok(FileAnswer {
                            approved: false,
                            content: None,
                            error: Some("timed out waiting for approval".into()),
                        });
                    }
                    match rx.recv_timeout(left.min(Duration::from_millis(50))) {
                        Ok(ans) => return Ok(ans),
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => bail!("client disconnected"),
                    }
                }
            };

            let cfg = TurnConfig {
                person: &agent.person,
                agent_home: &agent.home,
                proxy_addr: agent.proxy_addr,
                provider: agent.provider,
                model: &agent.model,
                session_id: &session_id,
                schema: &agent.schema,
                allow_journal: agent.journal,
                proxy_env: &agent.proxy_env,
                host: &host,
                cancel: &cancel,
                emit: &|e| emit_out.send(&e),
                ask_file: &ask_file,
                scope: agent.scope.as_deref(),
                after_command: &|| {
                    if let Some(procs) = &agent.procs {
                        sweep(procs);
                    }
                    agent.kept.own_folder();
                },
            };

            let result = harness::run_turn(&cfg, &mut messages, &text, context.as_deref(), instructions.as_deref());
            let stopped = cancel.load(Ordering::Relaxed);
            // The answer's last words, for the name its first turn may be given (never sent to the person again).
            let answer = messages.iter().rev().find_map(|m| match m {
                api::Message::Assistant { text, .. } if !text.is_empty() => Some(text.clone()),
                api::Message::User { .. } | api::Message::Assistant { .. } | api::Message::Tool { .. } => None,
            });
            let mut to_name = None;
            let exit = match result {
                Ok(true) if !stopped => {
                    let mut now = agent.now();
                    now.asking = None;
                    now.conversation.messages = messages;
                    // Bounded in memory as on the disk: a conversation flooded by a tool's output does not grow without end.
                    now.conversation.trim();
                    now.conversation.questions += 1;
                    // Its first answered turn, and no one has named it yet: the model may, after this answer.
                    if now.conversation.questions == 1
                        && now.conversation.title_from == torq_wire::agent::TitleFrom::Question
                        && now.conversation.title.is_empty()
                    {
                        to_name = answer.clone().map(|a| (text.clone(), a));
                    }
                    let snapshot = now.conversation.clone();
                    drop(now);
                    if let Err(e) = agent.kept.save(&snapshot) {
                        eprintln!("torq-agent-service: saving conversation: {e:#}");
                    }
                    0
                }
                Ok(_) => {
                    agent.now().asking = None;
                    STOPPED
                }
                Err(e) => {
                    agent.now().asking = None;
                    let home_after = read_home_state(&agent.home_file);
                    let msg = space::words(space::room(&agent.home), "TorqOS Agent", &home_after, agent.history_days, true)
                        .unwrap_or_else(|| clean::clean(&format!("{e:#}")));
                    out.send(&Event::Error { text: msg });
                    1
                }
            };
            out.send(&Event::Done { exit });
            // After the answer is sent: naming it never delays the answer (ADR-067).
            if let Some((question, answer)) = to_name {
                agent.name(&session_id, &question, &answer);
            }
        });
        Ok(())
    }

    fn stop(&self, only_conn: Option<u64>) {
        let cancel = {
            let mut now = self.now();
            match now.asking.as_mut() {
                Some(a) if only_conn.is_none() || only_conn == Some(a.conn) => {
                    a.cancel.store(true, Ordering::Relaxed);
                    a.pending_file = None;
                    Some(a.cancel.clone())
                }
                _ => None,
            }
        };
        if cancel.is_some() {
            let deadline = Instant::now() + STOP_WAIT;
            while self.now().asking.is_some() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if let Some(ref procs) = self.procs {
                sweep(procs);
            }
        }
    }

    fn forget(&self) -> Result<()> {
        self.stop(None);
        // The current conversation is deleted, and a new one takes its place (a file each: ADR-067).
        if let Some(id) = self.kept.current_id() {
            self.kept.delete(&id)?;
        }
        let (fresh, _) = self.kept.create(self.sessions_max)?;
        let next = self.kept.bump_generation()?;
        let mut now = self.now();
        now.generation = next;
        now.conversation = fresh;
        Ok(())
    }
}

/// Every process of the unit but the service killed, again and again until none is left: a process that keeps
/// forking outlives one pass (the security reader, 2026-12-10). Bounded: at most 200 passes, about 2 seconds.
fn sweep(procs: &Path) {
    let me = std::process::id();
    for _ in 0..200 {
        let left = left_in(procs, me);
        if left.is_empty() {
            return;
        }
        for pid in left {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // Not all ended: the service ends, and systemd's stop takes the unit's whole control group with it. The next
    // connection starts it afresh (the security reader, 2026-12-10: no turn goes on beside what a command left).
    eprintln!("torq-agent-service: what a command left running could not all be ended; ending the service, and its unit with it");
    std::process::exit(1);
}

fn left_in(procs: &Path, me: u32) -> Vec<rustix::process::Pid> {
    let text = std::fs::read_to_string(procs).unwrap_or_default();
    text.split_whitespace()
        .filter_map(|p| p.parse::<i32>().ok())
        .filter(|&p| p as u32 != me)
        .filter_map(rustix::process::Pid::from_raw)
        .filter(|&p| {
            rustix::process::test_kill_process(p).is_ok()
                && !std::fs::read_to_string(format!("/proc/{}/stat", p.as_raw_nonzero()))
                    .is_ok_and(|s| s.rsplit_once(") ").is_some_and(|(_, rest)| rest.starts_with('Z')))
        })
        .collect()
}

fn unit_procs(unit: &str) -> Option<PathBuf> {
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = cgroup.lines().find_map(|l| l.strip_prefix("0::"))?;
    path.ends_with(unit).then(|| PathBuf::from(format!("/sys/fs/cgroup{path}/cgroup.procs")))
}

fn account_of(passwd: &str, name: &str) -> Option<(u32, PathBuf)> {
    passwd.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.first() == Some(&name)).then(|| Some((f.get(2)?.parse().ok()?, PathBuf::from(f.get(5)?)))).flatten()
    })
}

fn build_agent(args: &[String]) -> Result<Agent> {
    let person = match args {
        [person] => person.as_str(),
        _ => bail!("usage: torq-agent-service <person> (started by torq-agent@<person>.socket)"),
    };
    if !person.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        || !person.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        bail!("{person}: not a person's name");
    }
    let cfg_text = std::fs::read_to_string(CONFIG_PATH).with_context(|| format!("reading {CONFIG_PATH}"))?;
    let cfg: ServiceConfig = serde_json::from_str(&cfg_text).with_context(|| format!("parsing {CONFIG_PATH}"))?;
    let provider_word = cfg.provider.as_deref().context("no provider configured (set torq agent provider)")?;
    let provider = Provider::named(provider_word).with_context(|| format!("unknown provider {provider_word:?}"))?;
    let model = cfg.model.filter(|m| !m.trim().is_empty()).context("no model configured (set torq agent model)")?;

    let passwd = std::fs::read_to_string("/etc/passwd").context("reading /etc/passwd")?;
    let uid = account_of(&passwd, person)
        .map(|(uid, _)| uid)
        .filter(|u| *u >= 1000)
        .with_context(|| format!("{person} is not a person of this machine"))?;
    let account = format!("torq-agent-{person}");
    let home = match account_of(&passwd, &account) {
        Some((id, home)) if id == rustix::process::getuid().as_raw() && home.is_absolute() => home,
        _ => bail!("this runs as {account}, {person}'s agent, and as no one else"),
    };
    let state = std::env::var_os("STATE_DIRECTORY").context("no STATE_DIRECTORY (the unit's StateDirectory)")?;
    let kept = kept::Kept::new(Path::new(&state));
    let tools_home = Path::new(&state).join("tools-home");
    std::fs::create_dir_all(&tools_home).context("making the home of TorqOS's own tools")?;
    std::fs::set_permissions(&tools_home, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let generation = kept.generation();
    let (conversation, removed) = kept.load(cfg.history_days, cfg.sessions_max);
    let proxy_env = ["HTTPS_PROXY", "https_proxy", "NO_PROXY", "no_proxy"]
        .into_iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
        .collect();
    let proxy_addr = SocketAddr::from(([127, 0, 0, 1], cfg.proxy_port));

    Ok(Agent {
        person: person.to_string(),
        uid,
        home,
        provider,
        model,
        proxy_addr,
        journal: cfg.journal,
        history_days: cfg.history_days,
        sessions_max: cfg.sessions_max.clamp(1, 1000),
        home_file: PathBuf::from(torq_wire::home::path(person)),
        schema: PathBuf::from(SCHEMA_PATH),
        proxy_env,
        kept,
        tools_home,
        now: Mutex::new(Now { conversation, generation, asking: None, removed }),
        naming: AtomicBool::new(false),
        procs: unit_procs(&format!("/torq-agent@{person}.service")),
        scope: std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("torq-agent-scope"))).filter(|p| p.is_file()),
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("torq-agent-service: {e:#}");
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<()> {
    let agent = Arc::new(build_agent(args)?);
    let listener = UnixListener::from(std::io::stdin().as_fd().try_clone_to_owned().context("the socket (standard input)")?);
    serve_loop(agent, listener)
}

fn serve_loop(agent: Arc<Agent>, listener: UnixListener) -> Result<()> {
    let mut id = 0u64;
    let mut failing = 0u32;
    loop {
        let conn = match listener.accept() {
            Ok((conn, _)) => {
                failing = 0;
                conn
            }
            Err(e)
                if matches!(e.kind(), std::io::ErrorKind::Interrupted | std::io::ErrorKind::ConnectionAborted)
                    || matches!(rustix::io::Errno::from_io_error(&e), Some(rustix::io::Errno::MFILE | rustix::io::Errno::NFILE)) =>
            {
                if failing.is_multiple_of(100) {
                    eprintln!("torq-agent-service: taking a connection: {e} (again, a moment later)");
                }
                failing = failing.wrapping_add(1);
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(e) => return Err(e).context("waiting for the person (is standard input the socket?)"),
        };
        id += 1;
        let (agent, n) = (agent.clone(), id);
        std::thread::spawn(move || {
            if let Err(e) = agent.serve(conn, n) {
                eprintln!("torq-agent-service: {e:#}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn start_test_agent(proxy_addr: SocketAddr, provider: Provider) -> (Arc<Agent>, PathBuf, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let state = dir.path().join("state");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let schema = dir.path().join("schema.json");
        std::fs::write(&schema, r#"{"settings":[]}"#).unwrap();
        let sock = dir.path().join("agent.sock");
        let uid = rustix::process::getuid().as_raw();
        let kept = kept::Kept::new(&state);
        let generation = kept.generation();
        let (conversation, removed) = kept.load(30, 50);
        let agent = Arc::new(Agent {
            person: "alice".into(),
            uid,
            home,
            provider,
            model: "test-model".into(),
            proxy_addr,
            journal: false,
            history_days: 30,
            sessions_max: 50,
            home_file: dir.path().join("home-state.json"),
            schema,
            proxy_env: vec![],
            kept,
            tools_home: state.join("tools-home"),
            now: Mutex::new(Now { conversation, generation, asking: None, removed }),
            naming: AtomicBool::new(false),
            procs: None,
            scope: None,
        });
        let listener = UnixListener::bind(&sock).unwrap();
        let a = agent.clone();
        std::thread::spawn(move || {
            let _ = serve_loop(a, listener);
        });
        (agent, sock, dir)
    }

    fn mock_http(responses: Vec<String>) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for body in responses {
                let (mut s, _) = listener.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    let n = r.read_line(&mut line).unwrap();
                    if n == 0 || line == "\r\n" || line == "\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut req = vec![0u8; len];
                let _ = r.read_exact(&mut req);
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                s.write_all(resp.as_bytes()).unwrap();
            }
        });
        addr
    }

    #[test]
    fn socket_ask_file_approval_and_forget_end_to_end() {
        let step1 = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "read_file",
                            "arguments": "{\"path\":\"~/hello.txt\",\"reason\":\"check greeting\"}"
                        }
                    }]
                }
            }]
        })
        .to_string();
        let step2 = serde_json::json!({
            "choices": [{
                "message": {"role": "assistant", "content": "It says hi!"}
            }]
        })
        .to_string();
        let addr = mock_http(vec![step1, step2]);
        let (_agent, sock, _dir) = start_test_agent(addr, Provider::OpenAi);

        let mut s = UnixStream::connect(&sock).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        writeln!(s, "{}", serde_json::to_string(&Request::Ask { text: "read ~/hello.txt".into(), context: None, instructions: None }).unwrap()).unwrap();
        s.flush().unwrap();

        let mut got_file_req = false;
        let mut said = String::new();
        let exit;
        loop {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let ev: Event = serde_json::from_str(&line).unwrap();
            match ev {
                Event::FileRequest { id, op, path, .. } => {
                    got_file_req = true;
                    assert_eq!(op, torq_wire::agent::FileOp::Read);
                    assert_eq!(path, "~/hello.txt");
                    writeln!(
                        s,
                        "{}",
                        serde_json::to_string(&Request::FileResponse {
                            id,
                            approved: true,
                            content: Some("hi from alice".into()),
                            error: None,
                        })
                        .unwrap()
                    )
                    .unwrap();
                    s.flush().unwrap();
                }
                Event::Say { text } => said.push_str(&text),
                Event::Done { exit: code } => {
                    exit = code;
                    break;
                }
                _ => {}
            }
        }
        assert!(got_file_req);
        assert_eq!(said, "It says hi!");
        assert_eq!(exit, 0);

        // Status shows 1 turn, conversation 1.
        writeln!(s, "{}", serde_json::to_string(&Request::Status).unwrap()).unwrap();
        s.flush().unwrap();
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), Event::Status { running: false, turns: 1, conversation: 1 });

        // Forget resets turns to 0 and bumps conversation to 2.
        writeln!(s, "{}", serde_json::to_string(&Request::Forget).unwrap()).unwrap();
        s.flush().unwrap();
        line.clear();
        r.read_line(&mut line).unwrap();
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), Event::Forgotten);
        writeln!(s, "{}", serde_json::to_string(&Request::Status).unwrap()).unwrap();
        s.flush().unwrap();
        line.clear();
        r.read_line(&mut line).unwrap();
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), Event::Status { running: false, turns: 0, conversation: 2 });
    }

    fn listed(agent: &Agent) -> (String, Vec<torq_wire::agent::Session>, usize) {
        match agent.sessions() {
            Event::Sessions { current, sessions, removed } => (current, sessions, removed),
            other => panic!("not a list: {other:?}"),
        }
    }

    /// A port nothing listens on: the model is unreachable at once.
    fn no_model() -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    }

    /// New, select, rename and delete: each is the service's, one current conversation for the person, and the
    /// selection counter moves so every window knows to look again. New/select and deleting another are refused
    /// while a question is answered; deleting the one being answered stops it first.
    #[test]
    fn conversations_are_new_selected_renamed_and_deleted() {
        let (agent, _sock, dir) = start_test_agent(no_model(), Provider::OpenAi);
        let first = agent.now().conversation.id.clone();
        assert_eq!(agent.now().generation, 1);
        let (current, list, removed) = listed(&agent);
        assert_eq!((current.as_str(), list.len(), removed), (first.as_str(), 1, 0));

        agent.new_session().unwrap();
        let (current, list, _) = listed(&agent);
        assert_ne!(current, first);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, current, "newest first");
        assert_eq!(agent.now().generation, 2);

        agent.select(&first).unwrap();
        assert_eq!(agent.now().conversation.id, first);
        assert_eq!(agent.now().generation, 3);
        agent.select(&first).unwrap();
        assert_eq!(agent.now().generation, 3, "selecting the current one changes nothing");

        // A person's name: cleaned, and a model never writes over it.
        agent.rename(&first, "  # `Reading logs`  ").unwrap();
        let s = agent.now().conversation.clone();
        assert_eq!((s.title.as_str(), s.title_from), ("Reading logs", torq_wire::agent::TitleFrom::Person));
        let on_disk = kept::Kept::new(&dir.path().join("state")).get(&first).unwrap().unwrap();
        assert_eq!((on_disk.title.as_str(), on_disk.title_from), ("Reading logs", torq_wire::agent::TitleFrom::Person));
        assert!(agent.rename(&first, " \u{7} ").is_err(), "a name cannot be empty");
        assert!(agent.rename("torq-0-0", "x").is_err(), "no such conversation");
        assert!(agent.select("torq-0-0").is_err());

        // While a question is answered, the selection may not move, and another may not be deleted.
        let cancel = Arc::new(AtomicBool::new(false));
        agent.now().asking = Some(Asking { conn: 99, cancel: cancel.clone(), pending_file: None });
        for e in [agent.new_session().unwrap_err(), agent.select(&list[0].id).unwrap_err()] {
            assert!(format!("{e:#}").contains("stop it first"), "{e:#}");
        }
        assert!(format!("{:#}", agent.delete(&list[0].id).unwrap_err()).contains("stop it first"));
        agent.now().asking = None;

        // Deleting the current one makes the newest kept one current, and moves the counter.
        agent.rename(&list[0].id, "the other one").unwrap();
        agent.select(&first).unwrap();
        let before = agent.now().generation;
        agent.delete(&first).unwrap();
        assert_eq!(agent.now().conversation.id, list[0].id);
        assert_eq!(agent.now().generation, before + 1);
        assert_eq!(listed(&agent).1.len(), 1);

        // Deleting the one being answered stops it first (the answer thread clears `asking` at the stop).
        let current = agent.now().conversation.id.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        agent.now().asking = Some(Asking { conn: 7, cancel: cancel.clone(), pending_file: None });
        let watcher = {
            let agent = agent.clone();
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                while !cancel.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                agent.now().asking = None;
            })
        };
        agent.delete(&current).unwrap();
        watcher.join().unwrap();
        assert!(cancel.load(Ordering::Relaxed), "it was stopped");
        assert_ne!(agent.now().conversation.id, current);
        assert!(kept::Kept::new(&dir.path().join("state")).get(&current).unwrap().is_none());
    }

    /// A conversation is named once, after its first answer: the model's words, recorded as such; or, when the
    /// model cannot be asked, the first question. A person's name is never overwritten, nor a deleted one named.
    #[test]
    fn a_conversation_is_named_after_its_first_answer_or_by_its_question() {
        // No model at all: the first question names it.
        let (agent, _sock, dir) = start_test_agent(no_model(), Provider::OpenAi);
        let id = agent.now().conversation.id.clone();
        agent.name(&id, "why is my wifi flaky?", "The driver resets…");
        let s = agent.now().conversation.clone();
        assert_eq!((s.title.as_str(), s.title_from), ("why is my wifi flaky?", torq_wire::agent::TitleFrom::Question));
        assert_eq!(kept::Kept::new(&dir.path().join("state")).get(&id).unwrap().unwrap().title, "why is my wifi flaky?");

        // A model that answers: its name is the title, from it.
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"\"The flaky Wi-Fi\""}}]}"#;
        let addr = mock_http(vec![body.to_string()]);
        let (agent, _sock, dir) = start_test_agent(addr, Provider::OpenAi);
        let id = agent.now().conversation.id.clone();
        agent.name(&id, "why is my wifi flaky?", "The driver resets…");
        let s = agent.now().conversation.clone();
        assert_eq!((s.title.as_str(), s.title_from), ("The flaky Wi-Fi", torq_wire::agent::TitleFrom::Model));
        let on_disk = kept::Kept::new(&dir.path().join("state")).get(&id).unwrap().unwrap();
        assert_eq!((on_disk.title.as_str(), on_disk.title_from), ("The flaky Wi-Fi", torq_wire::agent::TitleFrom::Model));

        // A person's name is kept: the model is not asked at all (and could not take it back).
        agent.rename(&id, "Mine").unwrap();
        agent.name(&id, "why is my wifi flaky?", "again");
        assert_eq!(agent.now().conversation.title, "Mine");
        assert_eq!(agent.now().conversation.title_from, torq_wire::agent::TitleFrom::Person);

        // A conversation deleted meanwhile (not current): nothing is named.
        let other_kept = kept::Kept::new(&dir.path().join("state"));
        let other = other_kept.create(50).unwrap().0;
        other_kept.delete(&other.id).unwrap();
        agent.name(&other.id, "a deleted question", "…");
        assert_eq!(agent.now().conversation.title, "Mine");
        assert!(kept::Kept::new(&dir.path().join("state")).get(&other.id).unwrap().is_none());
    }
}
