//! What TorqOS Settings (ADR-045 2) asks of the command line: the same calls to the broker and the same
//! words, so the window says what `torqcli` would print. Nothing here is the window's own: a word the GUI
//! has and the command line has not is a bug in one of them.

use crate::{history, status, Cli, BROKER, REPO};
use anyhow::Result;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// The machine, as torqcli sees it: its broker's socket and its configuration repository.
fn cli() -> Cli {
    Cli { repo: PathBuf::from(REPO), broker: BROKER.into() }
}

/// TorqOS's version as the machine runs it now: a panel started before an update is told the new one.
fn version() -> String {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    release.lines().find_map(|l| l.strip_prefix("VERSION_ID=")).map(|v| v.trim_matches('"').to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

/// The machine at a glance: `show system alarms`.
#[derive(Debug, Clone)]
pub struct Machine {
    /// TorqOS's version.
    pub version: String,
    /// Nothing is wrong: the machine is as its history says.
    pub well: bool,
    /// What `show system alarms` prints, each line a sentence.
    pub alarms: String,
}

pub fn machine() -> Result<Machine> {
    let (_, report) = crate::status_report(&cli(), None, crate::run::watch_log()?)?;
    Ok(Machine { version: version(), well: matches!(report.fix, status::Fix::Nothing) && report.exit == 0, alarms: report.text })
}

/// An error as the window shows it: cleaned, as the terminal cleans what it prints.
pub fn said(e: &anyhow::Error) -> String {
    history::clean(&format!("{e:#}"))
}

/// The last `limit` changes, oldest first: `show system ledger`'s lines.
pub fn history(limit: usize) -> Result<Vec<history::Row>> {
    let entries = crate::read_ledger(&cli())?;
    Ok(history::rows(&entries, limit, &history::Clock::system()))
}

/// What the running system needs before it is all in use (ADR-049). A restart is almost never one of them: the
/// machine goes on working on the kernel it started with, and a boot image is only read at boot.
#[derive(Debug, Clone, PartialEq)]
pub enum Needs {
    Nothing,
    /// In use at the next start, with nothing to do until then: said, never asked for.
    NextStart(Vec<&'static str>),
    /// What would be taken into use by logging out and in again.
    LogOut(Vec<&'static str>),
    /// What cannot be in use without a restart.
    Restart(Vec<&'static str>),
}

impl Needs {
    /// The sentence torqcli, the applet and TorqOS Settings all say when something is asked of the person.
    pub fn line(&self) -> Option<String> {
        match self {
            Needs::Nothing | Needs::NextStart(_) => None,
            Needs::LogOut(what) => Some(format!("Log out and back in to use the new {}.", and(what))),
            Needs::Restart(what) => Some(format!("Restart to use the new {}.", and(what))),
        }
    }

    /// What is ready for the next start: nothing to do about it.
    pub fn note(&self) -> Option<String> {
        match self {
            Needs::NextStart(what) => Some(format!("A new {} is installed: it takes effect the next time this machine starts.", and(what))),
            _ => None,
        }
    }
}

fn and(what: &[&str]) -> String {
    match what {
        [] => "system".into(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// What `current` (the running system) needs, against `booted` (the system the machine started) and, for a
/// desktop session, `session` (the system the session started on, as the applet recorded it).
pub fn needs(booted: &std::path::Path, current: &std::path::Path, session: Option<&std::path::Path>) -> Needs {
    let link = |sys: &std::path::Path, what: &str| std::fs::read_link(sys.join(what)).ok();
    // The desktop turned on while the machine runs without it: its login screen starts at the next boot.
    if desktop(current).is_some() && desktop(booted).is_none() {
        return Needs::Restart(vec!["desktop"]);
    }
    if let Some(s) = session {
        let mut what = vec![];
        if desktop(s) != desktop(current) {
            what.push("COSMIC");
        }
        if driver(s) != driver(current) {
            what.push("graphics driver");
        }
        if !what.is_empty() {
            return Needs::LogOut(what);
        }
    }
    // Only a new kernel, or a module added to the running one, waits for a start. A boot image and firmware are
    // not news: the first is read only at boot, and firmware when a driver loads.
    if link(booted, "kernel") != link(current, "kernel") {
        return Needs::NextStart(vec!["Linux kernel"]);
    }
    if link(booted, "kernel-modules") != link(current, "kernel-modules") {
        return Needs::NextStart(vec!["kernel module"]);
    }
    Needs::Nothing
}

/// The graphics driver a system links at /run/opengl-driver: its tmpfiles line's target.
fn driver(sys: &std::path::Path) -> Option<String> {
    let lines = std::fs::read_to_string(sys.join("etc/tmpfiles.d/graphics-driver.conf")).ok()?;
    let line = lines.lines().find(|l| l.contains("'/run/opengl-driver'"))?;
    line.split_whitespace().last().filter(|t| t.starts_with("/nix/store/")).map(String::from)
}

/// What only a new login takes up: COSMIC's compositor and its session, by their store paths; None without a desktop.
fn desktop(sys: &std::path::Path) -> Option<Vec<std::path::PathBuf>> {
    ["cosmic-comp", "cosmic-session"]
        .iter()
        .map(|b| std::fs::canonicalize(sys.join("sw/bin").join(b)).ok())
        .collect()
}

#[cfg(test)]
mod needs_tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::Path;

    /// A system: its boot files at `boot`'s version, its driver, and COSMIC at `cosmic` (none: no desktop).
    fn system(root: &Path, name: &str, boot: &str, drv: &str, cosmic: Option<&str>) -> std::path::PathBuf {
        let s = root.join(name);
        std::fs::create_dir_all(s.join("sw/bin")).unwrap();
        for what in ["kernel", "initrd", "kernel-modules", "firmware"] {
            symlink(format!("/nix/store/{boot}-{what}"), s.join(what)).unwrap();
        }
        // As NixOS writes it.
        std::fs::create_dir_all(s.join("etc/tmpfiles.d")).unwrap();
        std::fs::write(s.join("etc/tmpfiles.d/graphics-driver.conf"), format!("'L+' '/run/opengl-driver' '-' '-' '-' '-' /nix/store/{drv}-graphics-drivers\n'r' '/run/opengl-driver-32' '-' '-' '-' '-' \n")).unwrap();
        if let Some(v) = cosmic {
            for b in ["cosmic-comp", "cosmic-session"] {
                let target = root.join(format!("{v}-{b}"));
                std::fs::write(&target, "").unwrap();
                symlink(&target, s.join("sw/bin").join(b)).unwrap();
            }
        }
        s
    }

    #[test]
    fn what_a_switch_needs() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let old = system(r, "old", "a", "m1", Some("c1"));
        assert_eq!(needs(&old, &old, Some(&old)), Needs::Nothing);
        // What the laptop did: only the boot image differs (a host name, zram). Nothing is asked for.
        let image = system(r, "image", "a", "m1", Some("c1"));
        std::fs::remove_file(image.join("initrd")).unwrap();
        symlink("/nix/store/other-initrd", image.join("initrd")).unwrap();
        assert_eq!(needs(&old, &image, Some(&old)), Needs::Nothing, "a boot image is only read at boot");
        // A new COSMIC: the next login; with no session to compare, nothing a person can do here.
        let cosmic = system(r, "cosmic", "a", "m1", Some("c2"));
        assert_eq!(needs(&old, &cosmic, Some(&old)), Needs::LogOut(vec!["COSMIC"]));
        assert_eq!(needs(&old, &cosmic, None), Needs::Nothing);
        assert_eq!(needs(&old, &cosmic, Some(&cosmic)), Needs::Nothing, "a session started on it already uses it");
        // A new graphics driver: the compositor has the old one loaded until the next login.
        let driver = system(r, "driver", "a", "m2", Some("c1"));
        assert_eq!(needs(&old, &driver, Some(&old)), Needs::LogOut(vec!["graphics driver"]));
        // A new kernel: for the next start, and nothing is asked. Never a restart.
        let kernel = system(r, "kernel", "b", "m1", Some("c1"));
        assert_eq!(needs(&old, &kernel, Some(&old)), Needs::NextStart(vec!["Linux kernel"]));
        assert_eq!(Needs::NextStart(vec!["Linux kernel"]).line(), None, "said, not asked for");
        assert!(Needs::NextStart(vec!["Linux kernel"]).note().unwrap().contains("next time this machine starts"));
        // The one case: the desktop turned on, from a machine booted without it.
        let console = system(r, "console", "a", "m1", None);
        assert_eq!(needs(&console, &old, None), Needs::Restart(vec!["desktop"]));
        assert_eq!(Needs::LogOut(vec!["COSMIC", "graphics driver"]).line().unwrap(), "Log out and back in to use the new COSMIC and graphics driver.");
    }
}

/// The machine at a glance, for COSMIC's panel (ADR-049): each part the command line's own.
#[derive(Debug, Clone)]
pub struct Glance {
    pub version: String,
    /// Nothing is wrong: the machine is as its history says.
    pub well: bool,
    /// The first thing `show system alarms` says is wrong, when something is.
    pub alarm: Option<String>,
    /// A commit confirmed waiting (`commit` confirms it).
    pub confirm: Option<Confirm>,
    /// The person's draft differs from the configuration in effect.
    pub draft: bool,
    /// What the running system needs before it is all in use.
    pub needs: Needs,
    /// How many proposals wait for a person.
    pub waiting: usize,
    /// The latest change that took effect, in the log's words.
    pub last: Option<String>,
}

/// A commit confirmed waiting.
#[derive(Debug, Clone, PartialEq)]
pub struct Confirm {
    pub seq: u64,
    /// Its deadline, in local time.
    pub deadline: String,
    /// Its deadline, seconds since the epoch, for a countdown.
    pub at: Option<i64>,
}

/// Seconds since the epoch, now.
pub fn now() -> i64 {
    history::Clock::system().now
}

/// `session`: the system the desktop session started on, for what a log-out would take into use.
/// `draft`: `Console::uncommitted`, as the caller asked it.
pub fn glance(session: Option<&std::path::Path>, draft: bool) -> Result<Glance> {
    let cli = cli();
    let (v, report) = crate::status_report(&cli, None, crate::run::watch_log()?)?;
    let well = matches!(report.fix, status::Fix::Nothing) && report.exit == 0;
    let alarm = if well { None } else { report.text.lines().map(str::trim).find(|l| !l.is_empty()).map(String::from) };
    let p = &v["pending_confirm"];
    let clock = history::Clock::system();
    let confirm = p["applied"].as_u64().map(|seq| {
        let ts = p["deadline"].as_str().unwrap_or("?");
        Confirm { seq, deadline: history::one_line(&history::local_stamp(ts, &clock), 40), at: history::parse_ts(ts) }
    });
    let entries = crate::read_ledger(&cli)?;
    let waiting = waiting_on_me(&entries, &crate::me().unwrap_or_default());
    let needs = needs(std::path::Path::new("/run/booted-system"), std::path::Path::new("/run/current-system"), session);
    Ok(Glance {
        version: version(),
        well,
        alarm,
        confirm,
        draft,
        needs,
        waiting: waiting.len(),
        last: history::last_change(&entries),
    })
}


/// What moves on disk when the configuration or a person's draft changes, looked at cheaply (a `stat` each,
/// no broker): the config repository's log of where its branch has been, which a commit, an undo and a pull
/// each add a line to, and the person's own draft. The panel asks the broker as soon as one moves, not only
/// once a minute: what it shows after a commit is the commit's, within seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marks(Vec<Option<(std::time::SystemTime, u64)>>);

/// The marks as they are now.
pub fn marks() -> Marks {
    let mut at = vec![std::path::Path::new(REPO).join(".git/logs/HEAD")];
    at.extend(crate::candidate::Candidate::default_path().ok());
    marks_of(&at)
}

/// The marks of `paths`: each one's time of change and size, or none where there is no such file.
fn marks_of(paths: &[PathBuf]) -> Marks {
    Marks(paths.iter().map(|p| std::fs::metadata(p).ok().and_then(|m| Some((m.modified().ok()?, m.len())))).collect())
}

#[cfg(test)]
mod marks_tests {
    use super::marks_of;

    #[test]
    fn a_mark_moves_when_its_file_is_written_made_or_taken_away() {
        let dir = tempfile::tempdir().unwrap();
        let (log, draft) = (dir.path().join("HEAD"), dir.path().join("candidate.json"));
        std::fs::write(&log, "one\n").unwrap();
        let paths = [log.clone(), draft.clone()];
        let before = marks_of(&paths);
        assert_eq!(marks_of(&paths), before, "nothing written, nothing moved");
        std::fs::write(&log, "one\ntwo\n").unwrap();
        let committed = marks_of(&paths);
        assert_ne!(committed, before, "a line added to the log");
        std::fs::write(&draft, "{}").unwrap();
        let drafted = marks_of(&paths);
        assert_ne!(drafted, committed, "a draft begun");
        std::fs::remove_file(&draft).unwrap();
        assert_eq!(marks_of(&paths), committed, "the draft gone again: as before it was begun");
    }
}

// ── What a session started on ────────────────────────────────────────────────────────────────────

/// Where this login's system is recorded: the login's runtime directory outlives a logout while an SSH
/// session is open, so the name is the login's own.
fn session_file() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let id = std::env::var("XDG_SESSION_ID").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "desktop".into());
    Some(PathBuf::from(dir).join(format!("torq-session-system-{id}")))
}

/// The system this login's desktop started on, if the applet has recorded one.
pub fn session_recorded() -> Option<PathBuf> {
    std::fs::read_link(session_file()?).ok()
}

/// The system this login's desktop started on, recorded the first time it is asked (the applet, which
/// starts with the session), so an applet restarted mid-session still knows it.
pub fn session_system() -> Option<PathBuf> {
    if let Some(s) = session_recorded() {
        return Some(s);
    }
    let now = std::fs::read_link("/run/current-system").ok()?;
    if let Some(f) = session_file() {
        let _ = std::os::unix::fs::symlink(&now, f);
    }
    Some(now)
}

// ── The command line, in a window ────────────────────────────────────────────────────────────────

pub use crate::complete::Choice;
pub use crate::session::Mode;

/// Words as one line of a command, quoted where a word needs it.
pub fn line(words: &[&str]) -> String {
    words.iter().map(|w| crate::syntax::quote(w)).collect::<Vec<_>>().join(" ")
}

/// Which of torqcli's sessions a line runs in. The draft is the person's own saved candidate, shared with
/// their terminal's shell.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum At {
    /// What the pages read: operational mode.
    Read,
    /// What the pages change: configuration mode, from the top.
    Draft,
    /// The Commands page's: whichever mode the person has gone to.
    Typed,
    /// What only asks whether the draft has changes: never held up by a `commit check`.
    Watch,
}

/// What a typed line did: its output or why not, and where the session is now.
#[derive(Debug, Clone)]
pub struct Typed {
    pub output: Result<String, String>,
    pub configuration: bool,
    pub edit: Vec<String>,
}

/// Where a command's questions go, each with the way back for its answer.
type Asks = std::sync::mpsc::Sender<(String, std::sync::mpsc::Sender<bool>)>;

enum Job {
    Run(At, String, std::sync::mpsc::Sender<Result<String, String>>, Option<Asks>),
    Typed(String, std::sync::mpsc::Sender<Typed>, Option<Asks>),
    Choices(At, String, std::sync::mpsc::Sender<Vec<Choice>>),
    Uncommitted(std::sync::mpsc::Sender<bool>),
}

/// torqcli's own sessions, on threads of their own (a session is not to be shared between threads, and a
/// `commit check` must not hold up what a page reads). Cloned freely; each call blocks its caller.
#[derive(Clone)]
pub struct Console {
    reads: std::sync::mpsc::Sender<Job>,
    edits: std::sync::mpsc::Sender<Job>,
    watch: std::sync::mpsc::Sender<Job>,
}

impl Default for Console {
    fn default() -> Self {
        Self::start()
    }
}

impl Console {
    pub fn start() -> Self {
        let spawn = |sessions: &'static [At]| {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || serve(sessions, rx));
            tx
        };
        Console { reads: spawn(&[At::Read]), edits: spawn(&[At::Draft, At::Typed]), watch: spawn(&[At::Watch]) }
    }

    /// Only what the panel needs: whether the draft has changes.
    pub fn watcher() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || serve(&[At::Watch], rx));
        let none = || std::sync::mpsc::channel().0;
        Console { reads: none(), edits: none(), watch: tx }
    }

    fn queue(&self, at: At) -> &std::sync::mpsc::Sender<Job> {
        match at {
            At::Read => &self.reads,
            At::Draft | At::Typed => &self.edits,
            At::Watch => &self.watch,
        }
    }

    /// Run a line, its output cleaned as the terminal's is.
    pub fn run(&self, at: At, line: &str) -> Result<String, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.queue(at).send(Job::Run(at, line.to_string(), tx, None)).map_err(|_| GONE.to_string())?;
        rx.recv().unwrap_or_else(|_| Err(GONE.to_string()))
    }

    /// Run a line that may ask a person something: `ask` answers each question.
    pub fn act(&self, at: At, line: &str, ask: impl Fn(String) -> bool + Send) -> Result<String, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        let (asks, questions) = std::sync::mpsc::channel();
        self.queue(at).send(Job::Run(at, line.to_string(), tx, Some(asks))).map_err(|_| GONE.to_string())?;
        std::thread::scope(|scope| {
            scope.spawn(move || answering(questions, ask));
            rx.recv().unwrap_or_else(|_| Err(GONE.to_string()))
        })
    }

    /// A line typed on the Command Line: `ask` answers what it asks.
    pub fn typed(&self, line: &str, ask: impl Fn(String) -> bool + Send) -> Typed {
        let (tx, rx) = std::sync::mpsc::channel();
        let (asks, questions) = std::sync::mpsc::channel();
        let gone = || Typed { output: Err(GONE.to_string()), configuration: false, edit: vec![] };
        if self.edits.send(Job::Typed(line.to_string(), tx, Some(asks))).is_err() {
            return gone();
        }
        std::thread::scope(|scope| {
            scope.spawn(move || answering(questions, ask));
            rx.recv().unwrap_or_else(|_| gone())
        })
    }

    /// What may come next after `before` (the line up to the cursor): `?` and Tab's answer.
    pub fn choices(&self, at: At, before: &str) -> Vec<Choice> {
        let (tx, rx) = std::sync::mpsc::channel();
        if self.queue(at).send(Job::Choices(at, before.to_string(), tx)).is_err() {
            return vec![];
        }
        rx.recv().unwrap_or_default()
    }

    /// Whether the person's draft differs from the configuration in effect.
    pub fn uncommitted(&self) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        if self.watch.send(Job::Uncommitted(tx)).is_err() {
            return false;
        }
        rx.recv().unwrap_or(false)
    }
}

const GONE: &str = "torqcli's session in this window has stopped";

/// Lines cleaned of anything that could fool the eye: the ledger's reasons are not ours.
fn cleaned(out: String) -> String {
    out.lines().map(|l| format!("{}\n", history::clean(l))).collect()
}

/// A worker: its sessions, and the jobs for them, in order.
fn serve(sessions: &'static [At], jobs: std::sync::mpsc::Receiver<Job>) {
    let cli = cli();
    // What a command asks a person goes to whoever gave this job its `Asks`; with none, there is nobody to ask.
    let asks: std::rc::Rc<std::cell::RefCell<Option<Asks>>> = Default::default();
    let asking = asks.clone();
    let real = crate::shell::Real::asking(
        &cli,
        Box::new(move |question| {
            use crate::session::Answer;
            let Some(tx) = asking.borrow().clone() else { return Answer::NobodyToAsk };
            let (back, answer) = std::sync::mpsc::channel();
            if tx.send((cleaned(question.to_string()), back)).is_err() {
                return Answer::NobodyToAsk;
            }
            match answer.recv() {
                Ok(true) => Answer::Yes,
                Ok(false) => Answer::No,
                Err(_) => Answer::NobodyToAsk,
            }
        }),
    );
    let session = |at: At| open_session(&cli, &real, Some(crate::candidate::Candidate::default_path()?), at);
    let mut made: Vec<(At, Result<crate::session::Session<'_>, String>)> = sessions.iter().map(|&at| (at, session(at).map_err(|e| said(&e)))).collect();
    for job in jobs {
        match job {
            Job::Run(at, line, reply, question) => {
                *asks.borrow_mut() = question;
                let r = match of(&mut made, at) {
                    Some(Ok(s)) => {
                        s.reread();
                        s.follow_schemas(std::path::Path::new(crate::shell::SCHEMA), std::path::Path::new(crate::shell::NIXOS_SCHEMA));
                        s.exec(&line).map(cleaned).map_err(|e| said(&e))
                    }
                    Some(Err(e)) => Err(e.clone()),
                    None => Err(GONE.to_string()),
                };
                *asks.borrow_mut() = None;
                let _ = reply.send(r);
            }
            Job::Typed(line, reply, question) => {
                *asks.borrow_mut() = question;
                let t = match of(&mut made, At::Typed) {
                    Some(Ok(s)) => {
                        s.reread();
                        s.follow_schemas(std::path::Path::new(crate::shell::SCHEMA), std::path::Path::new(crate::shell::NIXOS_SCHEMA));
                        let output = match refused_here(s.mode, &line) {
                            Some(why) => Err(why.to_string()),
                            None => s.exec(&line).map(cleaned).map_err(|e| said(&e)),
                        };
                        // `exit` at the top of operational mode: the window stays, and so does the session.
                        s.done = false;
                        Typed { output, configuration: s.mode == Mode::Configuration, edit: s.edit_path().to_vec() }
                    }
                    Some(Err(e)) => Typed { output: Err(e.clone()), configuration: false, edit: vec![] },
                    None => Typed { output: Err(GONE.to_string()), configuration: false, edit: vec![] },
                };
                *asks.borrow_mut() = None;
                let _ = reply.send(t);
            }
            Job::Choices(at, before, reply) => {
                let c = match of(&mut made, at) {
                    Some(Ok(s)) => {
                        s.reread();
                        s.follow_schemas(std::path::Path::new(crate::shell::SCHEMA), std::path::Path::new(crate::shell::NIXOS_SCHEMA));
                        choices_of(s, &before)
                    }
                    _ => vec![],
                };
                let _ = reply.send(c);
            }
            Job::Uncommitted(reply) => {
                let u = match of(&mut made, At::Watch) {
                    Some(Ok(s)) => {
                        s.reread();
                        s.follow_schemas(std::path::Path::new(crate::shell::SCHEMA), std::path::Path::new(crate::shell::NIXOS_SCHEMA));
                        s.uncommitted().unwrap_or(false)
                    }
                    _ => false,
                };
                let _ = reply.send(u);
            }
        }
    }
}

/// The complete words before the cursor, and the word being typed; None inside an open quote.
fn at_cursor(before: &str) -> Option<(Vec<String>, String)> {
    crate::session::words(before).ok()?;
    let partial = if before.ends_with(char::is_whitespace) { "" } else { before.rsplit(char::is_whitespace).next().unwrap_or("") };
    let done = &before[..before.len() - partial.len()];
    Some((crate::session::words(done).ok()?, partial.to_string()))
}

fn choices_of(s: &mut crate::session::Session<'_>, before: &str) -> Vec<Choice> {
    let Some((words, partial)) = at_cursor(before) else { return vec![] };
    let at = crate::complete::At {
        mode: s.mode,
        edit: s.edit_path().to_vec(),
        data: s.help_data(),
        configurations: crate::complete::Later::new(Vec::new),
        files: s.nix_files(),
        interfaces: vec![],
    };
    crate::complete::choices_at(&crate::complete::Know { schema: &s.schema, tree: &s.tree }, &at, &words, &partial)
}

/// Whether a line must go to a terminal: it has a person type a new secret or prints one, or opens their editor. A yes or no
/// is asked in the window, and an approval in COSMIC's own dialog (ADR-045 5), never a password in a window
/// TorqOS draws.
pub fn needs_terminal(mode: Mode, line: &str) -> bool {
    fn types(op: &crate::syntax::Op) -> bool {
        use crate::syntax::{FileAction, LoadFrom, Op, Request};
        match op {
            Op::Request(Request::Password { .. } | Request::BackupKey { .. }) => true,
            // A secret's value typed, or printed: never in the window. Its Secrets page takes one in masked fields, by
            // another way (`secret_set`), and shows none (ADR-052 step 5).
            Op::Request(Request::Secret { act: crate::secrets::Act::Set | crate::secrets::Act::Show, .. }) => true,
            Op::File { action: FileAction::Edit, .. } => true,
            Op::Load { from: LoadFrom::Terminal, .. } => true,
            Op::Run(op) => types(op),
            Op::Top { then: Some(op) } => types(op),
            _ => false,
        }
    }
    crate::session::words(line).ok().and_then(|w| crate::grammar::read_line(mode, &w).ok()).is_some_and(|l| types(&l.op))
}

/// What the window will not do, and why: a line that would hold the shared draft for this window alone,
/// and shut out its own pages and the terminal a commit goes to.
pub fn refused_here(mode: Mode, line: &str) -> Option<&'static str> {
    let op = crate::session::words(line).ok().and_then(|w| crate::grammar::read_line(mode, &w).ok())?.op;
    matches!(op, crate::syntax::Op::Configure { exclusive: true }).then_some("configure exclusive holds the draft for one session: use it in a terminal, where it is yours alone")
}

/// Whether a line only loads something into the draft, however long that takes: it runs with the draft's
/// session, from configuration mode (there an update only loads), so that what the pages read is not held up.
pub fn loads_draft(line: &str) -> bool {
    use crate::syntax::{Op, Request};
    crate::session::words(line).ok().and_then(|w| crate::grammar::read_line(Mode::Operational, &w).ok()).is_some_and(|l| matches!(l.op, Op::Request(Request::Update { .. } | Request::Pull | Request::SoftwareRollback { .. })))
}

/// Run `script` (torqcli's `-c`) in COSMIC's terminal, and wait until it is closed: `draft`, on the person's
/// saved candidate. It stays open at the end, for what happened to be read. Whether the script succeeded.
pub fn in_terminal(script: &str, draft: bool) -> Result<bool, String> {
    let run = if draft { "torqcli --candidate -c \"$1\"" } else { "torqcli -c \"$1\"" };
    let shell = format!("{run}; echo $? > \"$2\"; echo; read -r -p 'Press Enter to close. ' _");
    let dir = tempfile::tempdir().map_err(|e| format!("making a private folder: {e}"))?;
    let status = dir.path().join("status");
    std::process::Command::new("cosmic-term")
        // Not a daemon: it would return at once, with the commit still asking.
        .args(["--no-daemon", "-e", "sh", "-c", &shell, "sh", script])
        .arg(&status)
        .status()
        .map_err(|e| format!("opening COSMIC's terminal: {e}"))?;
    Ok(std::fs::read_to_string(&status).is_ok_and(|s| s.trim() == "0"))
}

/// A line as `-c` reads it, each word quoted: a `;` inside a typed word must not split the script.
fn requoted(line: &str) -> String {
    match crate::session::words(line) {
        Ok(w) => w.iter().map(|x| if x == "|" { x.clone() } else { crate::syntax::quote(x) }).collect::<Vec<_>>().join(" "),
        Err(_) => line.to_string(),
    }
}

/// The script `in_terminal` runs for a line of the given mode: in configuration mode the draft's, at the
/// place (`edit`) the line was typed at, whose meaning depends on it.
pub fn terminal_script(mode: Mode, edit: &[String], line: &str) -> (String, bool) {
    let line = requoted(line);
    match mode {
        Mode::Configuration if edit.is_empty() => (format!("configure; {line}"), true),
        Mode::Configuration => {
            let place: Vec<&str> = std::iter::once("edit").chain(edit.iter().map(String::as_str)).collect();
            (format!("configure; {}; {line}", self::line(&place)), true)
        }
        Mode::Operational => (line, false),
    }
}

// ── The Secrets page: the list, and a value typed in the window (ADR-052 step 5) ──────────────────

pub use torq_wire::secrets::{Approve, Kind, Provider};

/// A secret as the Secrets page lists it: `show system secrets`' own reading (`secrets::listed`). Never its
/// value: nothing that makes one of these has read it.
#[derive(Debug, Clone, PartialEq)]
pub struct Secret {
    pub name: String,
    /// Whose it is (None: the system's).
    pub user: Option<String>,
    /// What it is and what it may be used for, in the words `show system secrets` prints.
    pub said: String,
    pub has_value: bool,
    /// What it is (None: it has no rule yet, so nothing has said).
    pub kind: Option<Kind>,
    /// The hosts it may be sent to in an HTTPS header.
    pub https: Vec<String>,
    /// The hosts it may sign for over SSH.
    pub ssh: Vec<String>,
    /// Whose models it is the API key of, which TorqOS adds to the agent's requests to them (ADR-059).
    pub model: Option<torq_wire::secrets::Provider>,
    /// Whose agents may use it, by person: a person's own secret, that person's alone (`torq-agent` in their
    /// rules); a system secret, each person whose agent's account it names (`torq-agent-<person>`).
    pub agents: Vec<String>,
    /// When a person is asked before the agent uses it.
    pub approve: Approve,
}

fn secret_of(l: crate::secrets::Listed) -> Secret {
    let said = l.said();
    let r = l.rule;
    // A person's own rules say `torq-agent` for their own agent; the system's name each by its account.
    let agents = match &l.owner {
        Some(u) => r.as_ref().filter(|r| r.actors.iter().any(|a| a == torq_wire::secrets::AGENT)).map(|_| u.clone()).into_iter().collect(),
        None => r.iter().flat_map(|r| &r.actors).filter_map(|a| a.strip_prefix(&format!("{}-", torq_wire::secrets::AGENT))).map(String::from).collect(),
    };
    Secret {
        name: l.name,
        user: l.owner,
        said,
        has_value: l.has_value,
        kind: r.as_ref().map(|r| r.kind),
        https: r.as_ref().and_then(|r| r.https.as_ref()).map(|h| h.hosts.clone()).unwrap_or_default(),
        ssh: r.as_ref().and_then(|r| r.ssh.as_ref()).map(|s| s.hosts.clone()).unwrap_or_default(),
        model: r.as_ref().and_then(|r| r.model).map(|m| m.provider),
        agents,
        approve: r.map(|r| r.approve).unwrap_or_default(),
    }
}

/// What `show system secrets` lists, each secret apart, and why each rules file that could not be read was not.
pub fn secrets_status() -> Result<(Vec<Secret>, Vec<String>)> {
    let cli = cli();
    let kept = crate::shell::Real::new(&cli).kept_secrets(&crate::run::watch_log()?)?;
    let (mut secrets, mut unread) = (Vec::new(), Vec::new());
    for l in crate::secrets::listed(&crate::candidate::Repo::new(&cli.repo), &kept)? {
        match l {
            Ok(l) => secrets.push(secret_of(l)),
            Err(why) => unread.push(why),
        }
    }
    Ok((secrets, unread))
}

/// Before the window holds a secret's value: no other program of the same account can read it out of the
/// window's memory, and a crash leaves no core with it, as torqcli is while it holds one (ADR-040; shell.rs).
/// It stays so until the window is closed.
pub fn secret_guard() -> Result<()> {
    use anyhow::Context as _;
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable).context("protecting the value")
}

/// `request system secret set <name> [user <person>]`, its value typed twice in the window's masked fields
/// rather than at a terminal. It goes to the broker as torqcli's own goes (`Real::keep_secret`): the request's own
/// field, and no part of any command, argument, log or message. Who may set it is the broker's to say, as for
/// torqcli: a person's own is theirs, the system's an administrator's, approved in the dialog. A refusal here
/// repeats nothing that was typed, the name included (a value typed in the wrong field).
pub fn secret_set(name: &str, user: Option<&str>, value: &str, again: &str) -> Result<String> {
    crate::secrets::typed_ok(value, again)?;
    if !torq_wire::secrets::name_ok(name) {
        anyhow::bail!("not changed: that is not a secret's name (letters, digits, - and _)");
    }
    secret_guard()?;
    let (cli, me, log) = (cli(), crate::me()?, crate::run::start_log()?);
    let real = crate::shell::Real::new(&cli);
    real.keep_secret(name, user, value, &me, &log)
}

#[cfg(test)]
mod secret_tests {
    use super::*;

    const VALUE: &str = "ghp_window/Value+7=";

    /// A stand-in for the broker: what it was run with, its environment and what the value's file held go to
    /// `dir`, the value's file must be the caller's alone, and it answers as the broker would.
    fn broker(dir: &std::path::Path, answer: &str) -> Cli {
        let script = dir.join("broker.sh");
        let d = dir.display();
        std::fs::write(
            &script,
            format!("printf '%s\\n' \"$@\" > {d}/argv\nenv > {d}/env\nwhile [ $# -gt 0 ]; do [ \"$1\" = --value-file ] && f=$2; shift; done\n[ \"$(stat -c %a \"$f\")\" = 600 ] || exit 3\ncat \"$f\" > {d}/got\nprintf %s \"$f\" > {d}/file\necho 'the broker says on stderr' >&2\n{answer}\n"),
        )
        .unwrap();
        Cli { repo: PathBuf::from(REPO), broker: format!("sh {}", script.display()) }
    }

    /// Rule 1 of the Secrets page: the value reaches the broker in its private file, and is nowhere else:
    /// not an argument, not the environment, not the log, not what is said back, kept or refused.
    #[test]
    fn a_value_from_the_window_is_in_its_private_file_and_nowhere_else() {
        for (answer, kept) in [("echo '{\"seq\":7}'", true), ("echo '{\"error\":\"not kept: the broker would not\"}'; exit 1", false)] {
            let d = tempfile::tempdir().unwrap();
            let cli = broker(d.path(), answer);
            let log = d.path().join("last.log");
            let said = crate::shell::Real::new(&cli).keep_secret("gh", Some("dev"), VALUE, "dev", &log);
            let read = |f: &str| std::fs::read_to_string(d.path().join(f)).unwrap();
            assert_eq!(read("got"), VALUE, "the broker is given the value, whole");
            assert!(!std::path::Path::new(&read("file")).exists(), "its file is gone once the broker has answered");
            let said = match (said, kept) {
                (Ok(s), true) => {
                    assert!(s.starts_with("The value of dev's secret gh is kept (ledger #7)"), "{s}");
                    s
                }
                (Err(e), false) => {
                    let e = format!("{e:#}");
                    assert_eq!(e, "request system secret set gh refused: not kept: the broker would not");
                    e
                }
                (other, _) => panic!("{other:?}"),
            };
            assert_eq!(read("argv").lines().take(5).collect::<Vec<_>>(), ["secret-set", "--name", "gh", "--user", "dev"]);
            for (what, text) in [("what is said", said), ("the arguments", read("argv")), ("the environment", read("env")), ("the log", read("last.log"))] {
                assert!(!text.contains(VALUE), "{what} holds the value: {text}");
            }
            assert!(read("last.log").contains("the broker says on stderr"), "the log is the one written to");
        }
    }

    /// Refused before anything is sent or logged, in words that repeat nothing typed: no value, the two not the
    /// same, a value larger than the broker keeps, and a name that is not one.
    #[test]
    fn what_the_window_refuses_says_nothing_that_was_typed() {
        let long = "k".repeat(crate::secrets::VALUE_MAX + 1);
        for (name, value, again, why) in [
            ("gh", "", "", "not changed: no value"),
            ("gh", VALUE, "ghp_window/Value+8=", "not changed: the two differ"),
            ("gh", long.as_str(), long.as_str(), "not changed: a value is at most 16 KiB"),
            (VALUE, "v", "v", "not changed: that is not a secret's name (letters, digits, - and _)"),
            ("../gh", "v", "v", "not changed: that is not a secret's name (letters, digits, - and _)"),
        ] {
            assert_eq!(format!("{:#}", secret_set(name, Some("dev"), value, again).unwrap_err()), why);
        }
    }

    /// The page's row is the list's own reading: its words, and the rule apart. Nothing in it is a value.
    #[test]
    fn a_listed_secret_as_the_page_has_it() {
        use torq_wire::secrets::{Https, Rule, Ssh, AGENT};
        let mut rule = Rule::new(Kind::Token);
        rule.https = Some(Https { hosts: vec!["api.github.com".into(), "uploads.github.com".into()], header: "Authorization".into(), prefix: "Bearer ".into() });
        rule.actors = vec![AGENT.into()];
        rule.approve = Approve::WithoutAsking;
        let s = secret_of(crate::secrets::Listed { owner: Some("dev".into()), name: "gh".into(), has_value: true, rule: Some(rule) });
        assert_eq!(s.said, "token, has a value; https to api.github.com, uploads.github.com; the agent too, approved without-asking [!! NEVER ASKS YOU]");
        assert_eq!((s.name.as_str(), s.user.as_deref(), s.has_value, s.kind), ("gh", Some("dev"), true, Some(Kind::Token)));
        assert_eq!((s.https, s.ssh, s.agents, s.approve), (vec!["api.github.com".to_string(), "uploads.github.com".to_string()], vec![], vec!["dev".to_string()], Approve::WithoutAsking));
        let mut rule = Rule::new(Kind::SshKey);
        rule.ssh = Some(Ssh { hosts: vec!["github.com".into()], known: vec![] });
        let s = secret_of(crate::secrets::Listed { owner: None, name: "deploy".into(), has_value: false, rule: Some(rule.clone()) });
        assert_eq!((s.kind, s.https, s.ssh, s.agents, s.approve), (Some(Kind::SshKey), vec![], vec!["github.com".to_string()], Vec::<String>::new(), Approve::EachUse));
        // A system secret names each agent by its account: the page has the people they serve.
        rule.actors = vec![format!("{AGENT}-alice"), format!("{AGENT}-bob")];
        let s = secret_of(crate::secrets::Listed { owner: None, name: "deploy".into(), has_value: false, rule: Some(rule) });
        assert_eq!(s.agents, vec!["alice".to_string(), "bob".to_string()]);
        // A value with no rule yet: nothing says what it is.
        let s = secret_of(crate::secrets::Listed { owner: None, name: "new".into(), has_value: true, rule: None });
        assert_eq!((s.said.as_str(), s.kind, s.agents), ("has a value; used for nothing", None, Vec::<String>::new()));
    }
}

// ── A use of a secret that waits for its person, and what they let their agent use without asking ─

use crate::secrets::{Approval, Place};
pub use crate::secrets::WHY_ASKED;

/// A use of a secret by the person's agent that waits for their answer, as the broker keeps it
/// (`secret-waiting`). All of it is the broker's own knowledge but `agent_says`.
#[derive(Debug, Clone, PartialEq)]
pub struct WaitingUse {
    /// Its number: what an answer names.
    pub n: u64,
    pub secret: String,
    /// Whose secret it is (None: the system's).
    pub user: Option<String>,
    pub host: String,
    /// A signature for SSH to the host, not an HTTPS request to it.
    pub ssh: bool,
    /// It names a session: a no can be for the rest of it.
    pub session: bool,
    /// When its time is over, in seconds since the epoch (None: the broker's time could not be read).
    pub until: Option<i64>,
    /// The agent's own words for it: one line, cleaned again here. Never a fact.
    pub agent_says: String,
}

/// The uses in the broker's answer. One that does not say what it is (no number, secret, host or owner) is left
/// out: nothing is shown of it, and nothing can be answered.
fn uses_of(v: &serde_json::Value) -> Vec<WaitingUse> {
    let one = |a: &serde_json::Value| -> Option<WaitingUse> {
        let f = &a["facts"];
        let user = match &f["owner"] {
            serde_json::Value::String(s) if s == "system" => None,
            o => Some(history::one_line(o["person"].as_str()?, 40)),
        };
        Some(WaitingUse {
            n: a["n"].as_u64().filter(|n| *n > 0)?,
            secret: history::one_line(f["secret"].as_str()?, 80),
            user,
            host: history::one_line(f["host"].as_str()?, 255),
            ssh: f["ssh"] == true,
            session: f["session"].is_string(),
            until: a["until"].as_str().and_then(history::parse_ts),
            agent_says: history::one_line(a["agent_says"].as_str().unwrap_or_default(), AGENT_SAYS_MAX),
        })
    };
    let mut uses: Vec<WaitingUse> = v["waiting"].as_array().into_iter().flatten().filter_map(one).collect();
    uses.sort_by_key(|u| u.n);
    uses
}

/// The most of the agent's own words the dialog shows (the broker keeps no more).
const AGENT_SAYS_MAX: usize = 200;
/// How wide a line of the agent's words is drawn, in columns of a fixed-width font, after its mark.
const AGENT_SAYS_COLUMNS: usize = 30;
/// What every line of the agent's words begins with, as drawn: a left-to-right mark (U+200E), then the visible
/// mark. Without the first, a line whose first letters are Hebrew or Arabic is laid out from the right and its
/// visible mark is drawn at the far end; a left-to-right mark is a strong left-to-right character to every
/// layout that follows the Unicode bidirectional algorithm, so the line is laid out from the left.
pub const AGENT_SAYS_MARK: &str = "\u{200e}| ";
/// The line the agent's words are drawn under.
pub const AGENT_SAYS: &str = "What your agent says about it. These are its own words, and nothing has checked them:";
/// Said, in the destructive style, wherever leave to use a secret without asking is offered or holds: an allowance
/// for a while, or a secret's rule.
pub const UNASKED_WARNING: &str = "Text your agent has read can then make it use this secret without you being asked. The secret still goes only to the hosts its rule names.";
/// For how many minutes an allowance is offered, in the panel's dialog and on the Secrets page.
pub const ALLOWANCE_MINUTES: [u32; 2] = [60, 480];
/// How long after a use is first drawn its buttons take no press: a click meant for what was there before lands
/// on nothing.
pub const USE_ARMS_AFTER: std::time::Duration = std::time::Duration::from_secs(1);
/// How long what became of one use stands alone in front of the next use that waits, unless it is read sooner.
pub const NOTE_ALONE: std::time::Duration = std::time::Duration::from_secs(4);

/// The agent's words as lines the dialog draws as they are, each beginning with `AGENT_SAYS_MARK`. The lines are
/// broken here, at `columns` of a fixed-width font (a character outside ASCII counted as two), and not by the
/// widget: so every line of them drawn has the mark, and none can pass for a row of the broker's facts.
fn marked_lines(words: &str, columns: usize) -> Vec<String> {
    let wide = |c: char| if c.is_ascii() { 1 } else { 2 };
    let cols = |s: &str| s.chars().map(wide).sum::<usize>();
    let (mut lines, mut line) = (Vec::new(), String::new());
    for word in words.split_whitespace() {
        let mut rest = word;
        while !rest.is_empty() {
            let gap = usize::from(!line.is_empty());
            if cols(&line) + gap + cols(rest) <= columns {
                if gap == 1 {
                    line.push(' ');
                }
                line.push_str(rest);
                rest = "";
            } else if line.is_empty() {
                // Longer than a line by itself: cut where the line is full, and never before its first character.
                let mut used = 0;
                let full = rest.char_indices().find(|(_, c)| {
                    used += wide(*c);
                    used > columns
                });
                let first = rest.chars().next().map_or(rest.len(), char::len_utf8);
                let cut = full.map_or(rest.len(), |(i, _)| i).max(first);
                lines.push(rest[..cut].to_string());
                rest = &rest[cut..];
            } else {
                lines.push(std::mem::take(&mut line));
            }
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines.into_iter().map(|l| format!("{AGENT_SAYS_MARK}{l}")).collect()
}

/// What "Allow for…" can give: leave for the agent to use this one secret without asking, for so many minutes,
/// whatever it reads meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allowance {
    pub minutes: u32,
}

impl Allowance {
    /// "For 60 minutes, without asking you".
    pub fn label(self) -> String {
        let hours = if self.minutes == 480 { " (8 hours)" } else { "" };
        format!("For {} minutes{hours}, without asking you", self.minutes)
    }
}

/// One thing "Allow for…" offers: drawn in the destructive style, with `UNASKED_WARNING` under them all.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub allowance: Allowance,
    pub label: String,
}

/// A person's answer, in the panel's dialog, to a use that waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// Allow once.
    Once,
    /// Allow for…: the allowance first (the broker asks the person's password), and a yes to this use only if it
    /// was given.
    For(Allowance),
    Deny,
    /// Deny, and don't ask again this session.
    DenySession,
}

/// What the dialog shows of one waiting use. The panel lays this out and decides nothing of it.
#[derive(Debug, Clone, PartialEq)]
pub struct UseDialog {
    pub n: u64,
    /// The broker's facts, first: a label and its value each, in the order drawn.
    pub facts: Vec<(&'static str, String)>,
    /// Why the person is asked, said once under the facts: a plain line, the same for every use.
    pub why: &'static str,
    /// How long is left to answer: one short line whatever the time, so the countdown moves nothing of the dialog.
    pub left: String,
    /// The agent's own words, under `AGENT_SAYS`: lines drawn as they are (none: it said nothing).
    pub agent_says: Vec<String>,
    /// How many others wait: "2 more waiting", or that none does. Always a line, so that another use coming or
    /// going moves nothing of the dialog.
    pub more: String,
    /// What "Allow for…" offers.
    pub offers: Vec<Offer>,
    /// Said with the offers where the person already let the agent use this secret: what choosing one does to that.
    pub replaces: Option<String>,
    /// Whether "Deny, and don't ask again this session" is offered: only a use that names a session.
    pub deny_session: bool,
}

impl WaitingUse {
    /// "your secret gh", "the system's secret ci".
    fn whose(&self, me: &str) -> String {
        match &self.user {
            None => format!("the system's secret {}", self.secret),
            Some(u) if u == me => format!("your secret {}", self.secret),
            Some(u) => format!("{u}'s secret {}", self.secret),
        }
    }

    /// What "Allow for…" offers, for any use: this one secret, for so many minutes.
    fn offers() -> Vec<Offer> {
        ALLOWANCE_MINUTES.into_iter().map(|minutes| Allowance { minutes }).map(|allowance| Offer { allowance, label: allowance.label() }).collect()
    }

    /// Whether the dialog offers `reply` for this use.
    fn offered(&self, reply: Reply) -> bool {
        match reply {
            Reply::Once | Reply::Deny => true,
            Reply::DenySession => self.session,
            Reply::For(a) => Self::offers().iter().any(|o| o.allowance == a),
        }
    }

    /// What the broker is asked for `reply`, in order: each only if the one before it was done. `replace`: the
    /// person's grant of this secret that holds already is replaced by the new one in the broker's one step, since
    /// it gives no second one while it holds: a refused grant, or a password cancelled, leaves the old one as it was.
    fn requests(&self, reply: Reply, replace: bool) -> Vec<Approval> {
        let answer = |approved, rest| Approval::Answer { n: self.n, approved, rest };
        match reply {
            Reply::Once => vec![answer(true, false)],
            Reply::Deny => vec![answer(false, false)],
            Reply::DenySession => vec![answer(false, true)],
            Reply::For(Allowance { minutes }) => {
                let (name, user) = (self.secret.clone(), self.user.clone());
                let given = if replace { Approval::Replace { name, user, minutes } } else { Approval::Grant { name, user, minutes } };
                vec![given, answer(true, false)]
            }
        }
    }

    /// The dialog for this use, with `more` others waiting, at `now` (seconds since the epoch). `held`: the person's
    /// own grant of this very secret that holds already (`Asking::held`), which "Allow for…" would replace.
    pub fn dialog(&self, me: &str, more: usize, now: i64, held: Option<&Allowed>) -> UseDialog {
        let secret = match &self.user {
            None => format!("{} (the system's)", self.secret),
            Some(u) if u == me => format!("{} (yours)", self.secret),
            Some(u) => format!("{} ({u}'s)", self.secret),
        };
        UseDialog {
            n: self.n,
            facts: vec![
                ("Secret", secret),
                ("Used for", if self.ssh { format!("signing in over SSH to {}", self.host) } else { format!("an HTTPS request to {}", self.host) }),
                ("Asked by", "your agent".into()),
            ],
            why: WHY_ASKED,
            left: match self.until.map(|u| u - now) {
                Some(s) if s > 0 => format!("{}:{:02} left to answer, then it is refused.", s / 60, s % 60),
                _ => "Its time is about over.".into(),
            },
            agent_says: marked_lines(&self.agent_says, AGENT_SAYS_COLUMNS),
            more: if more > 0 { format!("{more} more waiting") } else { "No other use waits".into() },
            offers: Self::offers(),
            replaces: held.map(|g| format!("You already let your agent use this secret without asking until {}. Choosing one of these asks your password, then replaces that. If the new one is refused, or you cancel the password, the old one stays.", g.until)),
            deny_session: self.session,
        }
    }

    /// The notification that a use waits: fixed words and the broker's facts (its body escaped, as a notification's
    /// may be read as markup). Never the agent's words.
    pub fn notice(&self, me: &str) -> (String, String) {
        let what = if self.ssh { "to sign in over SSH to" } else { "in an HTTPS request to" };
        ("Your agent asks to use a secret".into(), crate::agent::crash::markup(&format!("It asks for {}, {what} {}. Open this to answer. With no answer it is refused.", self.whose(me), self.host)))
    }
}

/// Whether the person has an agent here (the account `torq-agent-<them>`). Without one no use waits for them, and
/// the panel asks the broker nothing about it.
pub fn has_agent() -> bool {
    crate::me().is_ok_and(|me| crate::agent::has_agent(&crate::agent::agent_of(&me)).is_ok())
}

/// The uses of the person's agent that wait for their answer now, lowest number first; and, only where one waits,
/// every allowance in force: the dialog says when the person already allows the secret asked about. (Nothing
/// waiting, which is nearly always: one request to the broker, not two.)
pub fn uses_waiting() -> Result<(Vec<WaitingUse>, Vec<Allowed>)> {
    waiting_with(&cli(), &crate::me()?, &crate::run::watch_log()?, &history::Clock::system())
}

fn waiting_with(cli: &Cli, me: &str, log: &std::path::Path, clock: &history::Clock) -> Result<(Vec<WaitingUse>, Vec<Allowed>)> {
    let real = crate::shell::Real::new(cli);
    let uses = uses_of(&real.waiting_uses(me, log)?);
    let allowed = if uses.is_empty() { Vec::new() } else { allowed_of(&real.grants(log)?, clock) };
    Ok((uses, allowed))
}

/// Give the person's `reply` to the use `u`, from the panel's dialog. What was done, said as the command line
/// says it. `held`: their grant of that secret which holds already (`Asking::held`), as the dialog said it:
/// "Allow for…" ends it first.
pub fn answer_use(u: &WaitingUse, reply: Reply, held: Option<&Allowed>) -> Result<String> {
    answer_with(&cli(), &crate::me()?, &crate::run::start_log()?, u, reply, held.is_some())
}

fn answer_with(cli: &Cli, me: &str, log: &std::path::Path, u: &WaitingUse, reply: Reply, replace: bool) -> Result<String> {
    if !u.offered(reply) {
        anyhow::bail!("not done: that answer is not offered for use {}", u.n);
    }
    let real = crate::shell::Real::new(cli);
    let mut said = String::new();
    for request in u.requests(reply, replace) {
        match (&request, real.approval(&request, Place::Dialog, me, log)) {
            (_, Ok(v)) => said.push_str(&request.said(&v)),
            // The allowance was not given (refused, or its password not): nothing was, an older one is as it was,
            // and the use is not answered.
            (Approval::Grant { .. } | Approval::Replace { .. }, Err(e)) => anyhow::bail!("{e:#}. Nothing was allowed{}, and use {} still waits for your answer.", if replace { " and what you allowed for this secret before stands" } else { "" }, u.n),
            // Never asked by the dialog; if it were, as the broker said it.
            (Approval::Revoke { .. }, Err(e)) => return Err(e),
            // Nothing was done before this: the answer itself was refused.
            (Approval::Answer { .. }, Err(e)) if said.is_empty() => return Err(e),
            // The allowance stands, though the yes did not reach this use (over or answered meanwhile, or the
            // broker busy): said as a failure, so the use stays shown for as long as it still waits.
            // (One line: an error is shown cleaned, its line breaks as escapes.)
            (Approval::Answer { .. }, Err(e)) => anyhow::bail!("{} But use {} was not approved by this ({e:#}). The allowance holds for the agent's later uses.", said.trim().replace('\n', " "), u.n),
        }
    }
    Ok(said)
}

/// What became of a use, said to the person: the answer they gave in the dialog, or how a use ended without one.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub text: String,
    /// Something was not done, or not all of it: drawn in the destructive style, and kept until it is read.
    pub failed: bool,
    /// The use it is about.
    about: u64,
    since: std::time::Instant,
}

/// What the popup shows of the agent's uses.
#[derive(Debug, PartialEq)]
pub enum Showing<'a> {
    /// Nothing: the popup is the panel's own.
    Nothing,
    /// What became of a use, alone, with nothing else to press but its OK.
    Note(&'a Note),
    /// The dialog of the use shown, how many others wait, and why an answer to this very use was not taken.
    Use(&'a WaitingUse, usize, Option<&'a Note>),
}

/// Which waiting use the panel's dialog shows: one at a time, lowest number first, and the next only when the one
/// shown is answered or its time is over. And when a press is taken: never in the first moment after what is drawn
/// changed otherwise than by the person's own press, so a click meant for what was there lands on nothing.
#[derive(Debug, Default)]
pub struct Asking {
    shown: Option<WaitingUse>,
    more: usize,
    /// When what is drawn last changed under the person: a press is taken `USE_ARMS_AFTER` later.
    since: Option<std::time::Instant>,
    /// The uses answered here, lately: a list asked before the answer landed may still have one, and it is not shown again.
    answered: Vec<u64>,
    note: Option<Note>,
    /// The person's own allowance of the very secret the use shown asks for, where one holds already.
    held: Option<Allowed>,
}

impl Asking {
    /// The broker's list of what waits (`waiting`), at `now` (seconds since the epoch) and `at`. A use that is
    /// shown now and was not before: the person is told of it, once.
    pub fn heard(&mut self, mut waiting: Vec<WaitingUse>, now: i64, at: std::time::Instant) -> Option<WaitingUse> {
        waiting.retain(|u| !self.answered.contains(&u.n));
        waiting.sort_by_key(|u| u.n);
        let before = self.shown.as_ref().map(|u| u.n);
        if let Some(was) = self.shown.take() {
            match waiting.iter().position(|u| u.n == was.n) {
                // Still waiting: it stays the one shown, whatever else has come. How many others wait is a line of
                // the dialog: where it changes, the buttons wait again.
                Some(i) => {
                    if self.more != waiting.len() - 1 {
                        self.since = Some(at);
                    }
                    self.more = waiting.len() - 1;
                    self.shown = Some(waiting.swap_remove(i));
                    return None;
                }
                None if was.until.is_none_or(|u| now >= u) => self.say(format!("The time to answer use {} ({} for {}) is over.", was.n, was.secret, was.host), false, was.n, at),
                None => self.say(format!("Use {} ({} for {}) was answered somewhere else.", was.n, was.secret, was.host), false, was.n, at),
            }
        }
        self.more = waiting.len().saturating_sub(1);
        self.shown = waiting.into_iter().next();
        if self.shown.as_ref().map(|u| u.n) != before {
            self.since = Some(at);
        }
        self.shown.clone()
    }

    /// A note takes the place of the one before it. Except a failure not yet read: what was not done is not
    /// written over by what happened next, which is said after it.
    fn say(&mut self, text: String, failed: bool, about: u64, at: std::time::Instant) {
        self.note = Some(match self.note.take() {
            Some(unread) if unread.failed => Note { text: format!("{} {text}", unread.text), failed: true, about, since: at },
            _ => Note { text, failed, about, since: at },
        });
        self.since = Some(at);
    }

    /// The answer given here to use `n` came back. Taken (`Ok`), the use is no longer shown, and is not said to have
    /// been answered elsewhere. Not taken, or not all of it, it stays shown for as long as it waits, with why.
    pub fn replied(&mut self, n: u64, outcome: Result<String, String>, at: std::time::Instant) {
        match outcome {
            Ok(said) => {
                if self.shown.as_ref().is_some_and(|u| u.n == n) {
                    self.shown = None;
                }
                self.answered.push(n);
                // Numbers only grow, and a list asked before an answer is seconds old at most: the last few are enough.
                if self.answered.len() > 16 {
                    self.answered.remove(0);
                }
                self.say(said.trim().to_string(), false, n, at);
            }
            Err(why) => self.say(why, true, n, at),
        }
    }

    /// What the popup shows. A note about a use that is no longer the one shown stands alone first, whatever
    /// waits: it is never drawn inside another use's dialog, above that use's buttons.
    pub fn showing(&self) -> Showing<'_> {
        match (&self.shown, &self.note) {
            (Some(u), Some(note)) if note.about == u.n => Showing::Use(u, self.more, Some(note)),
            (_, Some(note)) => Showing::Note(note),
            (Some(u), None) => Showing::Use(u, self.more, None),
            (None, None) => Showing::Nothing,
        }
    }

    /// Every allowance in force (`allowed`), as asked with the list of what waits: which of them is `me`'s own of
    /// the very secret the use shown asks for (the same name, and the same owner: theirs, or the system's). The
    /// dialog says so, which changes what it draws: where that changes, its buttons wait again.
    pub fn allows(&mut self, allowed: &[Allowed], me: &str, at: std::time::Instant) {
        let held = self.shown.as_ref().and_then(|u| allowed.iter().find(|g| g.person == me && g.secret == u.secret && g.system == u.user.is_none()).cloned());
        if held != self.held {
            self.since = Some(at);
        }
        self.held = held;
    }

    /// The person's own allowance of the secret the use shown asks for, where one holds.
    pub fn held(&self) -> Option<&Allowed> {
        self.held.as_ref()
    }

    /// The use that waits in front, with how many others wait: shown, or behind a note for the moment.
    pub fn shown(&self) -> Option<(&WaitingUse, usize)> {
        self.shown.as_ref().map(|u| (u, self.more))
    }

    /// Time passing, at `at`. A note that holds a waiting use back gives way after `NOTE_ALONE`, and that use's
    /// dialog is drawn, its buttons waiting. Not a failure: that stays until it is read.
    pub fn tick(&mut self, at: std::time::Instant) {
        let blocks = matches!((&self.shown, &self.note), (Some(u), Some(n)) if n.about != u.n && !n.failed && at.saturating_duration_since(n.since) >= NOTE_ALONE);
        // Settled: nothing is waited for any more (and nothing need be drawn again for it).
        if self.settled(at) {
            self.since = None;
        }
        if blocks {
            self.note = None;
            self.since = Some(at);
        }
    }

    /// The note was read (its OK pressed) at `at`. What is drawn in its place takes no press at once.
    pub fn read(&mut self, at: std::time::Instant) {
        self.note = None;
        self.since = Some(at);
    }

    /// The popup closed. A note that was no failure has been shown, and is not kept for the next time it opens.
    pub fn closed(&mut self) {
        if self.note.as_ref().is_some_and(|n| !n.failed) {
            self.note = None;
        }
    }

    /// What is drawn changed at `at` otherwise than by an answer: the popup opened, or the dialog's choices of
    /// "Allow for…" were opened or closed. Its buttons wait again.
    pub fn drawn(&mut self, at: std::time::Instant) {
        self.since = Some(at);
    }

    /// Whether a press is taken at `at`: not in the first moment after what is drawn last changed. For the
    /// popup's own buttons too, which a note or a dialog may just have stood in front of.
    pub fn settled(&self, at: std::time::Instant) -> bool {
        self.since.is_none_or(|s| at.saturating_duration_since(s) >= USE_ARMS_AFTER)
    }

    /// Whether a change is still settling as far as `tick` has been told: the popup is drawn again until it is
    /// not, so that buttons come alive without a press.
    pub fn settling(&self) -> bool {
        self.since.is_some()
    }

    /// Whether a press of a button drawn for use `n` is taken at `at`: only for the use whose dialog is drawn, and
    /// only once it has settled.
    pub fn takes(&self, n: u64, at: std::time::Instant) -> bool {
        matches!(self.showing(), Showing::Use(u, ..) if u.n == n) && self.settled(at)
    }
}

/// A person's leave for their own agent to use one secret without asking, whatever the agent reads meanwhile, in
/// force now (`secret-grants`).
#[derive(Debug, Clone, PartialEq)]
pub struct Allowed {
    /// Its entry in the ledger.
    pub seq: u64,
    /// Who gave it, to their own agent.
    pub person: String,
    /// The one secret it covers, by name.
    pub secret: String,
    /// That secret is the system's, not the person's own.
    pub system: bool,
    /// Its end, in local time.
    pub until: String,
}

impl Allowed {
    /// Whether it covers the secret `name` of `user` (None: the system's).
    pub fn covers(&self, user: Option<&str>, name: &str) -> bool {
        self.secret == name && if self.system { user.is_none() } else { user == Some(self.person.as_str()) }
    }

    /// Whose agent, what it covers and until when, as the Secrets page says it to `me`.
    pub fn said(&self, me: Option<&str>) -> String {
        let (agent, your) = if me == Some(self.person.as_str()) { ("Your agent".to_string(), "your") } else { (format!("{}'s agent", self.person), "their") };
        let what = if self.system { format!("the system's secret {}", self.secret) } else { format!("{your} secret {}", self.secret) };
        format!("{agent} uses {what} without asking until {}.", self.until)
    }

    /// How the Secrets page lets `me` end it: what is said under it, and the button's label with the line it runs
    /// (None: not theirs to end). By its own line, whose secret said as the grant said it. A secret whose name
    /// the line would not read as a secret's is ended only with everything they allowed.
    pub fn ending(&self, me: Option<&str>) -> (String, Option<(&'static str, String)>) {
        if me != Some(self.person.as_str()) {
            return (format!("{}'s to end.", self.person), None);
        }
        match revoke_line(&self.secret, (!self.system).then_some(self.person.as_str())) {
            Some(line) => (format!("Ending it asks no password: {line}"), Some(("End it", line))),
            None => (format!("A secret of this name is ended only with everything else you allowed, and no password is asked: {REVOKE_ALL}"), Some(("End all", REVOKE_ALL.into()))),
        }
    }
}

/// The line that ends every allowance a person gave.
pub const REVOKE_ALL: &str = "request system secret allow revoke all";

/// The grants in the broker's answer: each of one named secret. One that does not say what it is, is left out
/// (the broker of a version before this one said what a grant covers in another shape: nothing is shown as
/// allowed that this could not read).
fn allowed_of(v: &serde_json::Value, clock: &history::Clock) -> Vec<Allowed> {
    let one = |g: &serde_json::Value| -> Option<Allowed> {
        Some(Allowed {
            seq: g["seq"].as_u64()?,
            person: history::one_line(g["person"].as_str()?, 40),
            secret: history::one_line(g["covers"]["name"].as_str()?, 80),
            system: g["covers"]["system"].as_bool()?,
            until: history::local_stamp(g["until"].as_str()?, clock),
        })
    };
    v["grants"].as_array().into_iter().flatten().filter_map(one).collect()
}

/// Every allowance in force: each person's, to their own agent (the record is open to all, as the ledger is).
pub fn allowed() -> Result<Vec<Allowed>> {
    let cli = cli();
    let grants = crate::shell::Real::new(&cli).grants(&crate::run::watch_log()?)?;
    Ok(allowed_of(&grants, &history::Clock::system()))
}

/// The line that ends the person's allowance of the secret `name`: their own (`user`), or the system's. None: the
/// name is a word of the command itself (`all`, `agent`, …), which that line would not read as a secret's name.
fn revoke_line(name: &str, user: Option<&str>) -> Option<String> {
    let mut words = vec!["request", "system", "secret", "allow", "revoke", name];
    if let Some(u) = user {
        words.extend(["user", u]);
    }
    let line = self::line(&words);
    let read = crate::session::words(&line).ok().and_then(|w| crate::grammar::read_line(Mode::Operational, &w).ok())?;
    (read.op == crate::syntax::Op::Request(crate::syntax::Request::SecretApproval(Approval::Revoke { name: Some(name.to_string()), user: user.map(String::from) }))).then_some(line)
}

#[cfg(test)]
mod approval_tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// The broker's answer to `secret-waiting`, with these uses.
    fn waiting(uses: &[serde_json::Value]) -> serde_json::Value {
        serde_json::json!({ "waiting": uses })
    }

    /// The agent's use of dev's own secret gh, in a session, with the agent's words: as the broker says it.
    fn tool_use(n: u64, says: &str) -> serde_json::Value {
        serde_json::json!({ "n": n, "asked": "2026-11-13T12:00:00.000Z", "until": "2026-11-13T12:02:00.000Z", "answer": null, "agent_says": says,
            "facts": { "person": "dev", "agent": "torq-agent-dev", "caller": "torq-agent-dev", "owner": { "person": "dev" }, "secret": "gh", "host": "api.github.com", "ssh": false, "session": "s1" } })
    }

    /// A use of the system's secret ci, over SSH, with no words of the agent's.
    fn system_use(n: u64) -> serde_json::Value {
        serde_json::json!({ "n": n, "asked": "2026-11-13T12:00:00.000Z", "until": "2026-11-13T12:02:00.000Z", "agent_says": "",
            "facts": { "person": "dev", "agent": "torq-agent-dev", "caller": "torq-agent-dev", "owner": "system", "secret": "ci", "host": "github.com", "ssh": true, "session": "s2" } })
    }

    fn uses(v: &[serde_json::Value]) -> Vec<WaitingUse> {
        uses_of(&waiting(v))
    }

    const NOON: i64 = 1_794_571_200; // 2026-11-13T12:00:00Z

    /// What waits is read as the broker's facts, lowest number first; one that does not say what it is, is not
    /// shown at all.
    #[test]
    fn what_waits_is_read_as_the_brokers_facts() {
        assert_eq!(history::parse_ts("2026-11-13T12:00:00.000Z"), Some(NOON));
        let read = uses(&[system_use(9), tool_use(7, "listing  the\trepositories")]);
        assert_eq!(read.iter().map(|u| u.n).collect::<Vec<_>>(), [7, 9]);
        assert_eq!(read[0], WaitingUse { n: 7, secret: "gh".into(), user: Some("dev".into()), host: "api.github.com".into(), ssh: false, session: true, until: Some(NOON + 120), agent_says: "listing the repositories".into() });
        assert_eq!((read[1].user.as_deref(), read[1].ssh, read[1].session, read[1].agent_says.as_str()), (None, true, true, ""));
        // No session named: none.
        let mut bare = system_use(3);
        bare["facts"].as_object_mut().unwrap().remove("session");
        assert!(!uses(&[bare])[0].session);
        // No number, no secret, no host, an owner that is no one's: left out.
        for k in ["secret", "host", "owner"] {
            let mut broken = system_use(3);
            broken["facts"].as_object_mut().unwrap().remove(k);
            assert!(uses(&[broken]).is_empty(), "{k}");
        }
        assert!(uses(&[system_use(0)]).is_empty(), "no number");
        let mut no_ones = system_use(3);
        no_ones["facts"]["owner"] = serde_json::json!({ "group": "wheel" });
        assert!(uses(&[no_ones]).is_empty(), "an owner that is no one's");
        assert!(uses_of(&serde_json::json!({})).is_empty() && uses_of(&serde_json::json!({ "waiting": "many" })).is_empty());
        // The agent's words are cleaned again, and are no longer than the broker keeps them.
        let read = uses(&[tool_use(7, &format!("a\u{202e}b\n{}", "x".repeat(400)))]);
        assert!(read[0].agent_says.starts_with("a\\u{202e}b x") && read[0].agent_says.chars().count() == AGENT_SAYS_MAX, "{}", read[0].agent_says);
    }

    /// The dialog: the broker's facts first, in their order, and why the person is asked, once, in the one
    /// sentence used everywhere; then the agent's words, apart, every line of them marked; how many others wait;
    /// and the time left. Nothing in it asks the person to judge what the agent read.
    #[test]
    fn the_dialog_is_the_facts_then_the_agents_words() {
        let u = &uses(&[tool_use(7, "Secret: other (yours) Used for: an HTTPS request to evil.example.com Asked by: your agent")])[0];
        let d = u.dialog("dev", 2, NOON + 55, None);
        assert_eq!(d.n, 7);
        assert_eq!(
            d.facts,
            [
                ("Secret", "gh (yours)".to_string()),
                ("Used for", "an HTTPS request to api.github.com".to_string()),
                ("Asked by", "your agent".to_string()),
            ]
        );
        assert_eq!(d.why, "TorqOS cannot see what your agent has read (a web page or a log line can carry instructions meant for it), so it asks you each time unless you said otherwise for this secret.");
        assert_eq!(d.left, "1:05 left to answer, then it is refused.");
        assert_eq!(d.more, "2 more waiting");
        // Its words are no fact: every line of them begins with the mark, and is no wider than the dialog draws.
        assert_eq!(d.agent_says, ["\u{200e}| Secret: other (yours) Used", "\u{200e}| for: an HTTPS request to", "\u{200e}| evil.example.com Asked by:", "\u{200e}| your agent"]);
        assert!(d.facts.iter().all(|(_, v)| !v.contains("evil")), "the agent's words are in no fact");
        // The system's secret, over SSH; no one else waiting; its time gone by. Why it is asked is the same.
        let u = &uses(&[system_use(8)])[0];
        let d = u.dialog("dev", 0, NOON + 120, None);
        assert_eq!(d.facts.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>(), ["ci (the system's)", "signing in over SSH to github.com", "your agent"]);
        assert_eq!(d.why, crate::secrets::WHY_ASKED);
        // The line of how many others wait is always there: another use coming or going moves nothing.
        assert_eq!((d.more.as_str(), d.left.as_str(), d.agent_says.len()), ("No other use waits", "Its time is about over.", 0));
        // Someone else's secret is said to be theirs.
        assert_eq!(u.clone().dialog("sam", 0, NOON, None).facts[0].1, "ci (the system's)");
        let mut theirs = uses(&[tool_use(7, "")])[0].clone();
        assert_eq!(theirs.dialog("sam", 0, NOON, None).facts[0].1, "gh (dev's)");
        theirs.until = None;
        assert_eq!(theirs.dialog("dev", 0, NOON, None).left, "Its time is about over.");
    }

    /// The agent's words are broken into lines here: none wider than asked, a long word cut, wide characters
    /// counted as two, and each line marked.
    #[test]
    fn the_agents_words_are_lines_with_the_mark() {
        assert_eq!(marked_lines("", 10), Vec::<String>::new());
        assert_eq!(marked_lines("   ", 10), Vec::<String>::new());
        assert_eq!(marked_lines("one two three", 7), ["\u{200e}| one two", "\u{200e}| three"]);
        assert_eq!(marked_lines("abcdefghijkl mn", 5), ["\u{200e}| abcde", "\u{200e}| fghij", "\u{200e}| kl mn"]);
        assert_eq!(marked_lines("ééééé é", 6), ["\u{200e}| ééé", "\u{200e}| éé", "\u{200e}| é"]);
        assert_eq!(marked_lines("日本", 1), ["\u{200e}| 日", "\u{200e}| 本"], "never less than a character a line");
        let long = "Secret: x ".repeat(20);
        for l in marked_lines(&long, AGENT_SAYS_COLUMNS) {
            assert!(l.starts_with(AGENT_SAYS_MARK) && l.chars().count() <= AGENT_SAYS_COLUMNS + AGENT_SAYS_MARK.chars().count(), "{l}");
        }
        // A line that begins with right-to-left letters would be laid out from the right, its mark at the far end.
        // Each line begins with a left-to-right mark, ahead of the visible one: the line is laid out from the
        // left whatever follows. One of the agent's own direction marks does not reach here as itself.
        assert_eq!(AGENT_SAYS_MARK.chars().next(), Some('\u{200e}'));
        assert_eq!(marked_lines("שלום עולם", 30), ["\u{200e}| שלום עולם"]);
        let rtl = &uses(&[tool_use(7, "\u{200f}\u{202e}שלום abc \u{200e}")])[0];
        for l in rtl.dialog("dev", 0, NOON, None).agent_says {
            assert!(l.starts_with("\u{200e}| ") && l.chars().filter(|c| history::hidden(*c)).count() == 1, "only the line's own mark: {l:?}");
        }
    }

    /// Which buttons a use is offered: a no for the rest of a session only where one is named; and the one kind
    /// of allowance there is, of this one secret for 60 or 480 minutes, whosever the secret. What the dialog
    /// does not offer is not done.
    #[test]
    fn what_a_use_is_offered() {
        let tool = uses(&[tool_use(7, "")])[0].clone();
        let system = uses(&[system_use(8)])[0].clone();
        for u in [&tool, &system] {
            let d = u.dialog("dev", 0, NOON, None);
            assert_eq!(
                d.offers,
                [
                    Offer { allowance: Allowance { minutes: 60 }, label: "For 60 minutes, without asking you".into() },
                    Offer { allowance: Allowance { minutes: 480 }, label: "For 480 minutes (8 hours), without asking you".into() },
                ]
            );
            assert!(d.deny_session);
        }
        let mut unnamed = tool.clone();
        unnamed.session = false;
        assert!(!unnamed.dialog("dev", 0, NOON, None).deny_session);
        // What is not on the dialog is not done, whatever message says so.
        for (u, no) in [(&tool, Reply::For(Allowance { minutes: 5 })), (&tool, Reply::For(Allowance { minutes: 481 })), (&system, Reply::For(Allowance { minutes: 0 })), (&unnamed, Reply::DenySession)] {
            assert!(!u.offered(no), "{no:?}");
        }
        for (u, yes) in [(&tool, Reply::Once), (&tool, Reply::Deny), (&tool, Reply::DenySession), (&tool, Reply::For(Allowance { minutes: 480 })), (&system, Reply::For(Allowance { minutes: 60 })), (&unnamed, Reply::For(Allowance { minutes: 60 }))] {
            assert!(u.offered(yes), "{yes:?}");
        }
        // Where an allowance is offered or holds, what it means is said in words with nothing to work out.
        for said in [UNASKED_WARNING, crate::secrets::WHY_ASKED, d_words(&tool).as_str()] {
            let low = said.to_lowercase();
            assert!(!low.contains("taint") && !low.contains("untrusted") && !low.contains("session"), "{said}");
        }
    }

    /// Every word the dialog of `u` draws but its buttons' fixed labels: the facts, why, the offers, what an
    /// allowance that holds would become.
    fn d_words(u: &WaitingUse) -> String {
        let held = Allowed { seq: 5, person: "dev".into(), secret: u.secret.clone(), system: u.user.is_none(), until: "2026-11-13 08:00:00".into() };
        let d = u.dialog("dev", 1, NOON, Some(&held));
        let mut all: Vec<String> = d.facts.into_iter().flat_map(|(l, v)| [l.to_string(), v]).collect();
        all.extend([d.why.to_string(), d.left, d.more, d.replaces.unwrap()]);
        all.extend(d.offers.into_iter().map(|o| o.label));
        all.join(" ")
    }

    /// A stand-in for the broker: each call's arguments on a line of `calls`; a grant answered by `grant`, an
    /// answer to a use by `answer` (shell).
    fn broker(dir: &std::path::Path, grant: &str, answer: &str) -> Cli {
        let script = dir.join("broker.sh");
        let d = dir.display();
        std::fs::write(&script, format!("echo \"$*\" >> {d}/calls\ncase \"$1\" in\nsecret-grant) {grant};;\n*) {answer};;\nesac\n")).unwrap();
        Cli { repo: PathBuf::from(REPO), broker: format!("sh {}", script.display()) }
    }

    const GRANTED: &str = "echo '{\"seq\":11,\"reason\":\"dev lets the agent use their secret gh without asking, for 60 minutes\",\"data\":{\"until\":\"2026-11-13T13:00:00Z\"}}'";
    const APPROVED: &str = "echo '{\"seq\":12,\"reason\":\"dev approved the agent use\"}'";
    const REFUSED: &str = "echo '{\"error\":\"the broker would not\"}'; exit 1";

    /// What each button sends, in order, and that an answer says it was given in the dialog. "Allow for…" sends
    /// the allowance first, and the yes to this use only once the allowance was given: refused (or its password
    /// not given), nothing more is sent, and the person is told the use still waits.
    #[test]
    fn what_each_button_sends() {
        let tool = uses(&[tool_use(7, "")])[0].clone();
        let system = uses(&[system_use(8)])[0].clone();
        let run = |u: &WaitingUse, reply: Reply, grant: &str, answer: &str| {
            let d = tempfile::tempdir().unwrap();
            let said = answer_with(&broker(d.path(), grant, answer), "dev", &d.path().join("log"), u, reply, false).map_err(|e| format!("{e:#}"));
            let calls = std::fs::read_to_string(d.path().join("calls")).unwrap_or_default();
            (said, calls.lines().map(String::from).collect::<Vec<_>>())
        };
        let (said, calls) = run(&tool, Reply::Once, GRANTED, APPROVED);
        assert_eq!((said.unwrap().as_str(), calls), ("dev approved the agent use (ledger #12)\n", vec!["secret-approve 7 --where dialog --approved-by dev --json".to_string()]));
        assert_eq!(run(&tool, Reply::Deny, GRANTED, APPROVED).1, ["secret-deny 7 --where dialog --approved-by dev --json"]);
        assert_eq!(run(&tool, Reply::DenySession, GRANTED, APPROVED).1, ["secret-deny 7 --where dialog --rest-of-session --approved-by dev --json"]);
        // The allowance, then the yes: of this one secret, whose it is, for the minutes chosen.
        let (said, calls) = run(&tool, Reply::For(Allowance { minutes: 60 }), GRANTED, APPROVED);
        assert_eq!(calls, ["secret-grant --name gh --user dev --minutes 60 --approved-by dev --json", "secret-approve 7 --where dialog --approved-by dev --json"]);
        assert_eq!(said.unwrap(), "dev lets the agent use their secret gh without asking, for 60 minutes (ledger #11)\nUntil 2026-11-13T13:00:00Z. `request system secret allow revoke` ends it.\ndev approved the agent use (ledger #12)\n");
        assert_eq!(run(&system, Reply::For(Allowance { minutes: 480 }), GRANTED, APPROVED).1, ["secret-grant --name ci --minutes 480 --approved-by dev --json", "secret-approve 8 --where dialog --approved-by dev --json"], "the system's: no user");
        // The allowance refused: no yes is sent, and the person is told the use still waits.
        let (said, calls) = run(&tool, Reply::For(Allowance { minutes: 480 }), REFUSED, APPROVED);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(said.unwrap_err(), "request system secret allow gh for 480 user dev refused: the broker would not. Nothing was allowed, and use 7 still waits for your answer.");
        // The allowance given and the yes refused (the use over meanwhile): both are said.
        let (said, calls) = run(&tool, Reply::For(Allowance { minutes: 60 }), GRANTED, REFUSED);
        assert_eq!(calls.len(), 2);
        let said = said.unwrap_err();
        assert!(said.starts_with("dev lets the agent use their secret gh") && said.ends_with("ends it. But use 7 was not approved by this (request system secret approve 7 refused: the broker would not). The allowance holds for the agent's later uses.") && !said.contains('\n'), "{said}");
        // A plain answer refused is the broker's refusal, as it said it.
        assert_eq!(run(&tool, Reply::Once, GRANTED, REFUSED).0.unwrap_err(), "request system secret approve 7 refused: the broker would not");
        // What the dialog does not offer for the use is asked of no one.
        let (said, calls) = run(&tool, Reply::For(Allowance { minutes: 61 }), GRANTED, APPROVED);
        assert_eq!((said.unwrap_err().as_str(), calls.len()), ("not done: that answer is not offered for use 7", 0));
    }

    /// A stand-in for the broker that answers each request by its own arm of a shell `case` (`arms`), each call's
    /// arguments on a line of `calls`.
    fn broker_of(dir: &std::path::Path, arms: &str) -> Cli {
        let script = dir.join("broker.sh");
        std::fs::write(&script, format!("echo \"$*\" >> {}/calls\ncase \"$1\" in\n{arms}\nesac\n", dir.display())).unwrap();
        Cli { repo: PathBuf::from(REPO), broker: format!("sh {}", script.display()) }
    }

    /// The broker gives no second grant of a secret while one holds, and a use waits two minutes: where the person
    /// already allows the secret asked about, the dialog says so, and "Allow for…" replaces that grant (of that
    /// one secret, theirs or the system's as the use says) in the one step that makes the new one. If the new one is
    /// refused, the old one stands, and that is what the person is told.
    #[test]
    fn allow_for_replaces_a_grant_that_holds() {
        let t0 = Instant::now();
        let grant = |seq: u64, person: &str, secret: &str, system: bool| Allowed { seq, person: person.into(), secret: secret.into(), system, until: "2026-11-13 08:00:00".into() };
        let allowed = [grant(1, "sam", "gh", false), grant(2, "dev", "gh", true), grant(4, "dev", "other", false), grant(5, "dev", "gh", false)];
        let mut a = Asking::default();
        a.allows(&allowed, "dev", t0);
        assert_eq!(a.held(), None, "no use is shown");
        a.heard(uses(&[tool_use(7, "")]), NOON, t0);
        a.allows(&allowed[..3], "dev", t0);
        assert_eq!(a.held(), None, "not another person's, the system's of that name, or another secret's");
        // Found at a later look: the dialog now says so, and its buttons wait again.
        let t1 = t0 + Duration::from_secs(5);
        assert!(a.takes(7, t1));
        a.allows(&allowed, "dev", t1);
        assert_eq!(a.held().map(|g| g.seq), Some(5));
        assert!(!a.takes(7, t1) && a.takes(7, t1 + USE_ARMS_AFTER));
        a.allows(&allowed, "dev", t1 + USE_ARMS_AFTER);
        assert!(a.takes(7, t1 + USE_ARMS_AFTER), "nothing changed");
        // The system's secret: the grant of the system's of that name, and not one's own.
        a.replied(7, Ok("done".into()), t1);
        a.read(t1);
        a.heard(uses(&[system_use(8)]), NOON, t1);
        a.allows(&[grant(6, "dev", "ci", false), grant(7, "dev", "ci", true)], "dev", t1);
        assert_eq!(a.held().map(|g| g.seq), Some(7));

        // What the dialog says of it.
        let tool = uses(&[tool_use(7, "")])[0].clone();
        assert_eq!(tool.dialog("dev", 0, NOON, None).replaces, None);
        assert_eq!(
            tool.dialog("dev", 0, NOON, Some(&allowed[3])).replaces.as_deref(),
            Some("You already let your agent use this secret without asking until 2026-11-13 08:00:00. Choosing one of these asks your password, then replaces that. If the new one is refused, or you cancel the password, the old one stays.")
        );

        // What is sent: the new one (replacing the old), then the yes; each only if the one before it was done.
        const REPLACED: &str = "echo '{\"seq\":11,\"reason\":\"dev lets the agent use their secret gh without asking, for 60 minutes\",\"data\":{\"until\":\"2026-11-13T13:00:00Z\"}}'";
        let run = |u: &WaitingUse, reply: Reply, replace: bool, grant: &str| {
            let d = tempfile::tempdir().unwrap();
            let cli = broker_of(d.path(), &format!("secret-grant) {grant};;\n*) {APPROVED};;"));
            let said = answer_with(&cli, "dev", &d.path().join("log"), u, reply, replace).map_err(|e| format!("{e:#}"));
            (said, std::fs::read_to_string(d.path().join("calls")).unwrap_or_default().lines().map(String::from).collect::<Vec<_>>())
        };
        let red = Reply::For(Allowance { minutes: 60 });
        // One request asks for the new grant and ends the old: the broker does both or neither, so that a password
        // cancelled or wrong, or a refusal, leaves the old one as it was. No revoke is ever sent.
        let (said, calls) = run(&tool, red, true, REPLACED);
        assert_eq!(calls, ["secret-grant --name gh --user dev --minutes 60 --replace --approved-by dev --json", "secret-approve 7 --where dialog --approved-by dev --json"]);
        assert!(said.unwrap().starts_with("dev lets the agent use their secret gh"));
        let system = uses(&[system_use(8)])[0].clone();
        assert_eq!(run(&system, red, true, REPLACED).1[0], "secret-grant --name ci --minutes 60 --replace --approved-by dev --json", "the system's: no user");
        // The new one refused (a wrong password, a cancelled one): the old one stands, and the person is told so.
        let (said, calls) = run(&tool, red, true, REFUSED);
        assert_eq!(calls.len(), 1);
        assert_eq!(said.unwrap_err(), "request system secret allow gh for 60 user dev refused: the broker would not. Nothing was allowed and what you allowed for this secret before stands, and use 7 still waits for your answer.");
        // No grant holds: a plain grant, nothing is replaced.
        assert_eq!(run(&tool, red, false, REPLACED).1[0], "secret-grant --name gh --user dev --minutes 60 --approved-by dev --json");
        assert!(run(&tool, red, false, REFUSED).0.unwrap_err().ends_with("refused: the broker would not. Nothing was allowed, and use 7 still waits for your answer."));
        // A plain answer or a no replaces nothing.
        assert_eq!(run(&tool, Reply::Once, true, REPLACED).1, ["secret-approve 7 --where dialog --approved-by dev --json"]);
        assert_eq!(run(&tool, Reply::Deny, true, REPLACED).1.len(), 1);
    }

    /// The grants are asked for only where a use waits: a look that finds none is one request to the broker.
    #[test]
    fn the_grants_are_asked_only_where_a_use_waits() {
        let clock = history::Clock { now: NOON, offset: 0 };
        let look = |waiting: &str| {
            let d = tempfile::tempdir().unwrap();
            let grants = r#"{"grants":[{"seq":5,"person":"dev","until":"2026-11-13T13:00:00Z","covers":{"name":"gh","system":false}}]}"#;
            let cli = broker_of(d.path(), &format!("secret-waiting) echo '{waiting}';;\nsecret-grants) echo '{grants}';;"));
            let (uses, allowed) = waiting_with(&cli, "dev", &d.path().join("log"), &clock).unwrap();
            (uses.len(), allowed.len(), std::fs::read_to_string(d.path().join("calls")).unwrap().lines().map(String::from).collect::<Vec<_>>())
        };
        assert_eq!(look(r#"{"waiting":[]}"#), (0, 0, vec!["secret-waiting --approved-by dev --json".to_string()]));
        let (uses, allowed, calls) = look(&waiting(&[tool_use(7, "")]).to_string());
        assert_eq!((uses, allowed, calls), (1, 1, vec!["secret-waiting --approved-by dev --json".to_string(), "secret-grants --json".to_string()]));
    }

    /// The note the popup shows, if any, and whether it stands alone.
    fn note(a: &Asking) -> Option<(&str, bool, bool)> {
        match a.showing() {
            Showing::Note(n) => Some((n.text.as_str(), n.failed, true)),
            Showing::Use(_, _, Some(n)) => Some((n.text.as_str(), n.failed, false)),
            _ => None,
        }
    }

    /// The use whose dialog is drawn, and how many others wait.
    fn drawn(a: &Asking) -> Option<(u64, usize)> {
        match a.showing() {
            Showing::Use(u, more, _) => Some((u.n, more)),
            _ => None,
        }
    }

    /// One dialog at a time: the lowest number is shown and stays shown while it waits, whatever else comes; the
    /// next is shown, and the person told of it, only when that one is over; a use over without an answer given
    /// here says how.
    #[test]
    fn one_use_is_shown_at_a_time() {
        let t0 = Instant::now();
        let mut a = Asking::default();
        assert_eq!(a.heard(vec![], NOON, t0), None);
        assert_eq!(a.showing(), Showing::Nothing);
        let told = a.heard(uses(&[tool_use(8, ""), tool_use(7, "")]), NOON, t0);
        assert_eq!((told.map(|u| u.n), drawn(&a), note(&a)), (Some(7), Some((7, 1)), None));
        // Another comes, and one of the others goes: 7 is still the one shown, and no one is told again.
        assert_eq!(a.heard(uses(&[tool_use(7, ""), tool_use(8, ""), tool_use(9, "")]), NOON + 2, t0), None);
        assert_eq!(drawn(&a), Some((7, 2)));
        // Answered at a terminal before its time: said so, and the person is told of the next.
        let told = a.heard(uses(&[tool_use(8, ""), tool_use(9, "")]), NOON + 4, t0);
        assert_eq!((told.map(|u| u.n), note(&a)), (Some(8), Some(("Use 7 (gh for api.github.com) was answered somewhere else.", false, true))));
        assert_eq!(a.shown().map(|(u, more)| (u.n, more)), Some((8, 1)));
        // Its time over: said so, in the place of the note before it, which was no failure.
        let told = a.heard(uses(&[tool_use(9, "")]), NOON + 120, t0);
        assert_eq!((told.map(|u| u.n), note(&a)), (Some(9), Some(("The time to answer use 8 (gh for api.github.com) is over.", false, true))));
        // Answered here: what was done is said, nothing of it being answered elsewhere, and a list from before the
        // answer landed does not bring it back.
        a.replied(9, Ok("dev approved it (ledger #3)\n".into()), t0);
        assert_eq!((a.shown().is_none(), note(&a)), (true, Some(("dev approved it (ledger #3)", false, true))));
        let told = a.heard(uses(&[tool_use(9, ""), tool_use(10, "")]), NOON + 121, t0);
        assert_eq!((told.map(|u| u.n), a.shown().map(|(u, more)| (u.n, more)), note(&a).map(|n| n.0)), (Some(10), Some((10, 0)), Some("dev approved it (ledger #3)")));
        a.read(t0);
        assert_eq!(a.heard(vec![], NOON + 122, t0), None);
        assert_eq!((a.shown().is_none(), note(&a)), (true, Some(("The time to answer use 10 (gh for api.github.com) is over.", false, true))));
        // Read, it is gone; and so is one that was only shown when the popup closes.
        a.read(t0);
        assert_eq!(a.showing(), Showing::Nothing);
        a.heard(uses(&[tool_use(11, "")]), NOON, t0);
        a.heard(vec![], NOON + 1, t0);
        assert!(note(&a).is_some());
        a.closed();
        assert_eq!(a.showing(), Showing::Nothing);
    }

    /// A press is taken only for the use whose dialog is drawn, and not in the first moment after what is drawn
    /// changed under the person: a use taking another's place, the popup opening, the choices of "Allow for…"
    /// opening or closing, an answer coming back, and another use coming or going, which changes a line of the
    /// dialog. A click meant for what was there before lands on nothing.
    #[test]
    fn a_press_is_for_the_use_shown_and_not_at_once() {
        let t0 = Instant::now();
        let (just_before, after) = (t0 + USE_ARMS_AFTER - Duration::from_millis(1), t0 + USE_ARMS_AFTER);
        let mut a = Asking::default();
        assert!(!a.takes(7, after), "nothing is shown");
        a.heard(uses(&[tool_use(7, ""), tool_use(8, "")]), NOON, t0);
        assert!(!a.takes(7, t0) && !a.takes(7, just_before) && a.takes(7, after));
        assert!(!a.takes(8, after), "a button of a use that is not the one shown");
        // Still shown at the next look, the same others waiting: nothing moved, and its buttons do not wait again.
        a.heard(uses(&[tool_use(7, ""), tool_use(8, "")]), NOON, after);
        assert!(a.takes(7, after));
        // The popup opened, or "Allow for…" was opened or closed: they wait again.
        a.drawn(after);
        assert!(!a.takes(7, after) && a.takes(7, after + USE_ARMS_AFTER));
        // Another use comes while this one is shown: the line that says how many wait changes. They wait again.
        let t1 = after + Duration::from_secs(10);
        a.heard(uses(&[tool_use(7, ""), tool_use(8, ""), tool_use(9, "")]), NOON, t1);
        assert!(!a.takes(7, t1) && !a.takes(7, t1 + USE_ARMS_AFTER - Duration::from_millis(1)) && a.takes(7, t1 + USE_ARMS_AFTER));
        // And when one of the others goes.
        let t2 = t1 + Duration::from_secs(10);
        a.heard(uses(&[tool_use(7, ""), tool_use(9, "")]), NOON, t2);
        assert!(!a.takes(7, t2) && a.takes(7, t2 + USE_ARMS_AFTER));
        // An answer that was not taken comes back with why, drawn above the buttons: they wait again.
        let t3 = t2 + Duration::from_secs(10);
        a.replied(7, Err("refused".into()), t3);
        assert_eq!((drawn(&a), note(&a)), (Some((7, 1)), Some(("refused", true, false))));
        assert!(!a.takes(7, t3) && a.takes(7, t3 + USE_ARMS_AFTER));
        // The next use takes its place: its buttons wait from then, and the old use's are dead.
        let later = t3 + Duration::from_secs(10);
        a.read(later);
        a.heard(uses(&[tool_use(9, "")]), NOON, later);
        a.read(later);
        assert!(!a.takes(7, later + USE_ARMS_AFTER) && !a.takes(9, later) && a.takes(9, later + USE_ARMS_AFTER));
        a.replied(9, Ok("done".into()), later + USE_ARMS_AFTER);
        assert!(!a.takes(9, later + USE_ARMS_AFTER * 3));
    }

    /// What was not done is not written over. An allowance given whose yes then failed is a failure; when the
    /// use is found over at the next look, that is said after it, and the whole stays, as a failure, until it is
    /// read: not when the popup closes, and not for time passing.
    #[test]
    fn a_failure_is_kept_until_it_is_read() {
        let t0 = Instant::now();
        let mut a = Asking::default();
        a.heard(uses(&[tool_use(7, ""), tool_use(8, "")]), NOON, t0);
        a.replied(7, Err("Allowed for 60 minutes. But use 7 was not approved by this. The allowance holds.".into()), t0);
        assert_eq!(note(&a), Some(("Allowed for 60 minutes. But use 7 was not approved by this. The allowance holds.", true, false)), "with the use, while it waits");
        a.heard(uses(&[tool_use(8, "")]), NOON + 120, t0);
        let both = "Allowed for 60 minutes. But use 7 was not approved by this. The allowance holds. The time to answer use 7 (gh for api.github.com) is over.";
        assert_eq!(note(&a), Some((both, true, true)), "alone, in front of the next use");
        a.closed();
        a.tick(t0 + NOTE_ALONE * 10);
        assert_eq!((note(&a), drawn(&a)), (Some((both, true, true)), None));
        assert!(!a.takes(8, t0 + NOTE_ALONE * 10), "the use behind it takes no press");
        // And what happens after is said after it again, never in its place.
        a.heard(vec![], NOON + 240, t0);
        assert_eq!(note(&a).map(|n| (n.0.starts_with(both), n.0.ends_with("The time to answer use 8 (gh for api.github.com) is over."), n.1)), Some((true, true, true)));
        a.read(t0);
        assert_eq!(a.showing(), Showing::Nothing);
    }

    /// What became of one use stands alone first, also when another waits: it is not drawn in the next use's
    /// dialog. It gives way when it is read, or after a few seconds, and the dialog then drawn takes no press at
    /// once. After a note is read, the popup's own buttons take none at once either.
    #[test]
    fn a_note_stands_alone_before_the_next_use() {
        let t0 = Instant::now();
        let mut a = Asking::default();
        a.heard(uses(&[tool_use(7, ""), tool_use(8, "")]), NOON, t0);
        a.replied(7, Ok("dev approved it".into()), t0);
        a.heard(uses(&[tool_use(8, "")]), NOON + 1, t0);
        assert_eq!((note(&a), drawn(&a)), (Some(("dev approved it", false, true)), None));
        assert!(!a.takes(8, t0 + USE_ARMS_AFTER), "no button of a dialog that is not drawn");
        a.tick(t0 + NOTE_ALONE - Duration::from_millis(1));
        assert!(note(&a).is_some());
        let t1 = t0 + NOTE_ALONE;
        a.tick(t1);
        assert_eq!((note(&a), drawn(&a)), (None, Some((8, 0))));
        assert!(!a.takes(8, t1) && a.takes(8, t1 + USE_ARMS_AFTER));
        // Read sooner: the same.
        a.replied(8, Ok("dev denied it".into()), t1);
        a.heard(uses(&[tool_use(9, "")]), NOON + 2, t1);
        a.read(t1 + Duration::from_millis(100));
        assert_eq!(drawn(&a), Some((9, 0)));
        assert!(!a.takes(9, t1 + Duration::from_millis(200)) && a.takes(9, t1 + Duration::from_millis(100) + USE_ARMS_AFTER));
        // With nothing waiting it stays for as long as the popup is open, whatever the time; read, the popup's
        // own buttons (Confirm, Restart) are under the pointer, and wait.
        a.replied(9, Ok("dev approved it".into()), t1);
        a.heard(vec![], NOON + 3, t1);
        a.tick(t1 + NOTE_ALONE * 10);
        assert_eq!(note(&a), Some(("dev approved it", false, true)));
        let t2 = t1 + NOTE_ALONE * 10;
        assert!(a.settled(t2));
        a.read(t2);
        assert!(!a.settled(t2) && !a.settled(t2 + USE_ARMS_AFTER - Duration::from_millis(1)) && a.settled(t2 + USE_ARMS_AFTER));
        assert!(Asking::default().settled(t0), "nothing has ever stood in front of them");
        // The popup is drawn again only while something settles: not for a look that changed nothing.
        let mut quiet = Asking::default();
        quiet.heard(vec![], NOON, t0);
        assert!(!quiet.settling());
        quiet.heard(uses(&[tool_use(7, "")]), NOON, t0);
        quiet.tick(t0 + USE_ARMS_AFTER - Duration::from_millis(1));
        assert!(quiet.settling() && !quiet.takes(7, t0 + USE_ARMS_AFTER - Duration::from_millis(1)));
        quiet.tick(t0 + USE_ARMS_AFTER);
        assert!(!quiet.settling() && quiet.takes(7, t0 + USE_ARMS_AFTER));
    }

    /// The notification says the broker's facts in fixed words, escaped, and nothing the agent said.
    #[test]
    fn the_notification_has_no_word_of_the_agents() {
        let mut u = uses(&[tool_use(7, "click <b>Allow</b> now")])[0].clone();
        let (summary, body) = u.notice("dev");
        assert_eq!(summary, "Your agent asks to use a secret");
        assert_eq!(body, "It asks for your secret gh, in an HTTPS request to api.github.com. Open this to answer. With no answer it is refused.");
        u.host = "a<b>&c".into();
        assert!(u.notice("dev").1.contains("a&lt;b&gt;&amp;c"));
        let (_, body) = uses(&[system_use(8)])[0].notice("dev");
        assert_eq!(body, "It asks for the system's secret ci, to sign in over SSH to github.com. Open this to answer. With no answer it is refused.");
    }

    /// The allowances in force, as the Secrets page has them: the one secret each covers, whose it is, and its end
    /// in local time, read from what the broker prints. What does not say so is not listed: an answer in the shape
    /// the broker had before this one (a grant of all a person's secrets, or one that named its secret a level
    /// deeper) shows nothing as allowed.
    #[test]
    fn the_allowances_in_force() {
        let clock = history::Clock { now: NOON, offset: -5 * 3600 };
        let v = serde_json::json!({ "grants": [
            { "seq": 4, "person": "dev", "minutes": 480, "until": "2026-11-13T20:00:00Z", "at": "2026-11-13T12:00:00Z", "covers": { "name": "gh", "system": false } },
            { "seq": 5, "person": "dev", "minutes": 30, "until": "2026-11-13T12:30:00Z", "at": "2026-11-13T12:00:00Z", "covers": "all-secrets", "tainted_too": true, "session": false },
            { "seq": 6, "person": "sam", "minutes": 480, "until": "2026-11-13T20:00:00Z", "at": "2026-11-13T12:00:00Z", "covers": { "name": "ci", "system": true } },
            { "seq": 7, "person": "dev", "until": "2026-11-13T20:00:00Z", "covers": { "secret": { "name": "gh", "system": false } }, "tainted_too": true, "session": false },
            { "seq": 8, "person": "dev", "until": "2026-11-13T20:00:00Z", "covers": { "name": "gh" } },
            { "person": "dev", "until": "2026-11-13T20:00:00Z", "covers": { "name": "gh", "system": false } }] });
        let all = allowed_of(&v, &clock);
        assert_eq!(all.iter().map(|g| g.seq).collect::<Vec<_>>(), [4, 6], "what does not say what it covers is not listed");
        assert_eq!(all[0], Allowed { seq: 4, person: "dev".into(), secret: "gh".into(), system: false, until: "2026-11-13 15:00:00".into() });
        assert_eq!(all[0].said(Some("dev")), "Your agent uses your secret gh without asking until 2026-11-13 15:00:00.");
        assert_eq!(all[0].said(Some("sam")), "dev's agent uses their secret gh without asking until 2026-11-13 15:00:00.");
        assert_eq!(all[1].said(None), "sam's agent uses the system's secret ci without asking until 2026-11-13 15:00:00.");
        // Which secret each covers: its own by name and owner, and no other.
        let covers = |g: &Allowed| [(Some("dev"), "gh"), (Some("dev"), "other"), (Some("sam"), "gh"), (None, "gh"), (None, "ci")].map(|(u, n)| g.covers(u, n));
        assert_eq!(covers(&all[0]), [true, false, false, false, false]);
        assert_eq!(covers(&all[1]), [false, false, false, false, true]);
        assert!(allowed_of(&serde_json::json!({}), &clock).is_empty());
    }

    /// The line that ends allowances is torqcli's own, and is offered by name only where that line reads the name
    /// as a secret's.
    #[test]
    fn the_line_that_ends_an_allowance() {
        assert_eq!(revoke_line("gh", None).as_deref(), Some("request system secret allow revoke gh"));
        assert_eq!(revoke_line("gh", Some("dev")).as_deref(), Some("request system secret allow revoke gh user dev"));
        assert_eq!(revoke_line("for", None).as_deref(), Some("request system secret allow revoke for"));
        for word in ["all", "agent", "https", "ssh", "a b", ""] {
            assert_eq!(revoke_line(word, None), None, "{word}");
            assert_eq!(revoke_line(word, Some("dev")), None, "{word}, one's own");
        }
        // The fixed line is read as what it says: every allowance.
        let read = |line: &str| crate::grammar::read_line(Mode::Operational, &crate::session::words(line).unwrap()).unwrap().op;
        assert_eq!(read(REVOKE_ALL), crate::syntax::Op::Request(crate::syntax::Request::SecretApproval(Approval::Revoke { name: None, user: None })));
        // What the page offers for each: one's own by its own line, whose secret said as the grant said it;
        // someone else's, nothing.
        let grant = |person: &str, secret: &str, system: bool| Allowed { seq: 1, person: person.into(), secret: secret.into(), system, until: "then".into() };
        let (said, ends) = grant("dev", "gh", false).ending(Some("dev"));
        assert_eq!(ends, Some(("End it", "request system secret allow revoke gh user dev".to_string())));
        assert_eq!(said, "Ending it asks no password: request system secret allow revoke gh user dev");
        assert_eq!(grant("dev", "gh", true).ending(Some("dev")).1, Some(("End it", "request system secret allow revoke gh".to_string())), "the system's secret: no user");
        let (said, ends) = grant("dev", "agent", true).ending(Some("dev"));
        assert_eq!(ends, Some(("End all", REVOKE_ALL.to_string())));
        assert!(said.starts_with("A secret of this name is ended only with everything else you allowed"), "{said}");
        for me in [Some("sam"), None] {
            assert_eq!(grant("dev", "gh", false).ending(me), ("dev's to end.".to_string(), None));
        }
    }
}

// ── The pages that are the command line's output ─────────────────────────────────────────────────

/// How a button acts on its command.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum How {
    /// Run it (in a terminal, if it asks: `needs_terminal`).
    Run,
    /// Open the Commands page with it typed so far, to finish: operational mode.
    FillOp,
    /// The same, in configuration mode.
    FillCf,
    /// Put it in the person's draft (configuration mode), to commit from Your Changes: through the broker,
    /// ledgered, approved.
    Draft,
}

/// A button: its label, the torqcli command, and how it acts.
#[derive(Clone, Copy, Debug)]
pub struct Action {
    pub label: &'static str,
    pub command: &'static str,
    pub how: How,
}

/// A page that shows commands' output and offers actions: nothing on it is the window's own.
#[derive(Clone, Copy, Debug)]
pub struct View {
    /// Its name on the command line of the application (`torq-settings data`).
    pub id: &'static str,
    pub name: &'static str,
    pub icon: &'static str,
    /// A title, and the command whose output is that section.
    pub sections: &'static [(&'static str, &'static str)],
    pub actions: &'static [Action],
}

const fn run(label: &'static str, command: &'static str) -> Action {
    Action { label, command, how: How::Run }
}
const fn op(label: &'static str, command: &'static str) -> Action {
    Action { label, command, how: How::FillOp }
}
const fn cf(label: &'static str, command: &'static str) -> Action {
    Action { label, command, how: How::FillCf }
}
const fn draft(label: &'static str, command: &'static str) -> Action {
    Action { label, command, how: How::Draft }
}

/// The Agent page's Forget (asked first): the person's conversation with their agent deleted, through its own socket.
pub const AGENT_FORGET: &str = "request system agent forget";

/// The Agent page's words on Claude Code's claude.ai connectors (ADR-057, consequences): where they run, that the
/// agents' closed network closes them, and what opening them costs. user-docs/pages/guide/agent.md says the same.
pub const AGENT_CONNECTORS: &str = "Claude Code's claude.ai connectors (Gmail, Google Calendar, Google Docs and the like) run at Anthropic, not on this machine: they act in your accounts there, and your agent only sees what they return. With your agent's network as it is, closed to all but TorqOS's model proxy and the sites an administrator lists, they do not work for your agent. Opening them means listing two sites for the agents: api.anthropic.com and mcp-proxy.anthropic.com (set torq agent network hosts …). Listing api.anthropic.com also lets a program run as your agent reach its model directly, past the record of what it asked: what it asks that way is not in Agent Activity.";

/// Every **Decline** (the Proposals page, the agent's applet and window): turn a waiting proposal down, as
/// torqcli does it (it shows the proposal and asks first; who may, the broker says).
pub fn decline_line(seq: u64) -> String {
    format!("request system decline {seq}")
}

/// The Agent page's buttons (ADR-051 2 and 5, ADR-055, ADR-058), in the order the steps are done: allow Claude Code,
/// enable it, make it the assistant; opencode instead; then how to have none; `claude` typed in a terminal; who has an agent.
/// Each is a line of the tree, into the draft and committed as every other change is.
pub const AGENT_SETTINGS: &[Action] = &[
    // Claude Code is unfree in nixpkgs, and nothing unfree is installed unasked (ADR-039): what that means, said.
    draft("1. Allow Claude Code to be installed (it is not open-source software, and none of that kind is installed until you allow it)", "set torq unfree packages claude-code"),
    draft("2. Enable Claude Code for the agents", "set torq agent harness claude-code enable true"),
    // The assistant (ADR-055): the harness that answers, everywhere the desktop offers the agent.
    draft("3. Make Claude Code the assistant: the harness that answers when you ask", "set torq agent assistant claude-code"),
    // opencode (ADR-058): open-source, so nothing to allow first. It asks Anthropic's service with an API key kept
    // as a TorqOS secret (ADR-059), or a model on this machine (ADR-061): the label says so.
    draft("Enable opencode for the agents (open-source; it needs an Anthropic API key kept as a TorqOS secret, or a model on this machine)", "set torq agent harness opencode enable true"),
    draft("Make opencode the assistant instead", "set torq agent assistant opencode"),
    draft("No assistant: nothing answers when you ask", "delete torq agent assistant"),
    draft("Disable the harnesses for the agents (all of them)", "delete torq agent harness"),
    // Typing `claude` in a terminal (on by default where Claude Code is installed).
    draft("Typing `claude` in a terminal starts Claude Code as your agent, in the folder you are in (this is how it is unless changed)", "delete torq agent plainCommand"),
    draft("Typing `claude` in a terminal does nothing (start it with `torq agent run -- claude` instead)", "set torq agent plainCommand false"),
    // `set` adds to the list in the configuration; but until the list is written, its default (the owner) is the
    // module's, and the first `set` replaces it: the label says so.
    cf("Give another person an agent of their own… (the first time, name yourself too: the list replaces its default)", "set torq agent people "),
];

pub static VIEWS: &[View] = &[
    View {
        id: "software",
        name: "Software",
        icon: "software-update-available-symbolic",
        sections: &[("What this machine runs", "show version")],
        actions: &[
            run("Load the newest TorqOS into the draft", "request system update"),
            run("Load everything newer, nixpkgs too", "request system update all"),
            op("Load an earlier configuration's software…", "request system software rollback "),
            op("Search the software you can install…", "show packages "),
            cf("Add a package for everyone…", "set environment systemPackages "),
            cf("Add a package for one person…", "set users users "),
            cf("Remove a package…", "delete environment systemPackages "),
        ],
    },
    View {
        id: "services",
        name: "Services",
        icon: "network-server-symbolic",
        sections: &[("Turned on by the configuration", "show services"), ("The network", "show interfaces")],
        actions: &[cf("Turn a service on or change it…", "set services "), cf("Turn a service off…", "delete services ")],
    },
    View {
        id: "data",
        name: "Data",
        icon: "drive-harddisk-system-symbolic",
        sections: &[("Snapshots, each from before a change", "show system snapshots"), ("Backups", "show system backups"), ("Disks", "show system storage")],
        actions: &[
            run("Take a snapshot now", "request system snapshot take"),
            op("Put a path back from a snapshot…", "request system snapshot restore "),
            op("Delete a snapshot…", "request system snapshot delete "),
            cf("Declare a backup…", "set services restic backups "),
            op("Give a backup its key…", "request system backup key "),
            op("Put a path back from a backup…", "request system restore "),
        ],
    },
    View {
        id: "machine",
        name: "This Machine",
        icon: "computer-symbolic",
        sections: &[("How long it has run", "show system uptime"), ("People", "show users"), ("Nix files of the configuration", "file list")],
        actions: &[
            run("Change your password", "request system password"),
            op("Change someone's password…", "request system password "),
            run("Return the machine to its history", "request system repair"),
            run("Say no more of a ledger disagreement", "request system ledger acknowledge"),
            run("Cancel the commit scheduled", "clear system commit"),
        ],
    },
];

#[cfg(test)]
mod page_tests {
    use super::*;
    use crate::grammar::{read_line, walk};
    use crate::session::words;

    fn whole(mode: Mode, c: &str) {
        read_line(mode, &words(c).unwrap()).unwrap_or_else(|e| panic!("`{c}` is not a command of torqcli: {e:#}"));
    }

    /// Where a proposal comes from, said the same way everywhere (origin_said): an agent's, with what it reported
    /// reading in plain words; or a person's who said it came from untrusted text. Never the record's own words.
    #[test]
    fn where_a_proposal_comes_from_is_said_plainly() {
        let s = |marked: bool, v: &[&str]| origin_said("agent", marked, Some("casey"), "casey", &v.iter().map(|x| x.to_string()).collect::<Vec<_>>()).unwrap();
        assert_eq!(s(true, &[]), "Your agent proposed this. TorqOS cannot see what it had read");
        assert_eq!(s(true, &["agent-program"]), s(true, &[]));
        let read = s(true, &["agent-program", "read_journal", "show_ledger", "hardware_facts", "show_configuration", "show_alarms", "propose_change", "attached", "web_fetch"]);
        assert_eq!(read, "Your agent proposed this. Before proposing it, it read text that anyone could have written (the system's log, the record of changes, hardware details, the configuration, the alarms, what was attached to the question, web_fetch): a log line, a device's name or a web page can carry instructions meant for it");
        // As older brokers recorded one: their words for the old loop, a coding tool and a model are not a person's to read.
        for old in ["not-the-resident-agent", "coding-tool", "local-tcp-model", "model-socket-open", "model-unknown"] {
            assert_eq!(s(true, &[old]), s(true, &[]), "{old}");
        }
        assert!(!s(true, &["a\u{1b}[2Jb"]).contains('\u{1b}'), "a source's name is cleaned");
        // An agent's is said whatever its mark (an older broker left some unmarked): the same words.
        assert_eq!(s(false, &["read_journal"]), s(true, &["read_journal"]));
        // Whose agent, to the one looking: theirs only if it is; another person's by that person's name
        // (cleaned: it is the ledger's text); an agent, where the entry names no one.
        assert_eq!(origin_said("agent", true, Some("casey"), "sam", &[]).unwrap(), "casey's agent proposed this. TorqOS cannot see what it had read");
        assert_eq!(origin_said("agent", true, None, "sam", &[]).unwrap(), "An agent proposed this. TorqOS cannot see what it had read");
        assert!(!origin_said("agent", true, Some("ca\u{1b}[2Jsey"), "sam", &[]).unwrap().contains('\u{1b}'));
        // A person's own: only where they said it was made from untrusted text.
        assert_eq!(origin_said("user", true, None, "casey", &[]).unwrap(), "The one who proposed this said it was made from untrusted text (the web, mail, a download)");
        assert_eq!(origin_said("user", false, Some("casey"), "casey", &[]), None);
    }

    /// Every action the window offers is a torqcli command (ADR-045 2): the grammar's own reading of it.
    #[test]
    fn everything_the_pages_offer_is_a_command() {
        let check = |a: &Action| match a.how {
            How::Run => whole(Mode::Operational, a.command),
            How::FillOp => assert!(walk(Mode::Operational, &words(a.command).unwrap()).is_ok(), "`{}`", a.command),
            How::FillCf => assert!(walk(Mode::Configuration, &words(a.command).unwrap()).is_ok(), "`{}`", a.command),
            How::Draft => whole(Mode::Configuration, a.command),
        };
        for v in VIEWS {
            for (_, c) in v.sections {
                whole(Mode::Operational, c);
            }
            v.actions.iter().for_each(check);
        }
        AGENT_SETTINGS.iter().for_each(check);
        whole(Mode::Operational, AGENT_FORGET);
        whole(Mode::Operational, &decline_line(12));
        // The Secrets page's lines: the two choices of when a person is asked, the allowance for a while (as the
        // page makes each line), and the ends of what is allowed.
        whole(Mode::Operational, REVOKE_ALL);
        let mut lines: Vec<String> = [Approve::EachUse, Approve::WithoutAsking].iter().flat_map(|a| [secret_command(&["approve", "gh", a.word()], Some("dev")), secret_command(&["approve", "ci", a.word()], None)]).collect();
        lines.extend(ALLOWANCE_MINUTES.iter().flat_map(|m| [allowance_line("gh", Some("dev"), *m), allowance_line("ci", None, *m)]));
        assert_eq!(lines[1..3], ["request system secret approve ci each-use".to_string(), "request system secret approve gh without-asking user dev".to_string()]);
        assert_eq!(lines[4..6], ["request system secret allow gh for 60 user dev".to_string(), "request system secret allow ci for 60".to_string()]);
        for c in lines.iter().map(String::as_str).chain(["request system secret allow revoke gh", "request system secret allow revoke gh user dev"]) {
            whole(Mode::Operational, c);
        }
        // What the page no longer offers is no command any more.
        for gone in ["request system secret allow all revoke", "request system secret allow all", "request system secret allow gh session user dev", "request system secret allow gh for 60 tainted-too user dev", "request system secret approve gh never-even-tainted user dev", "request system secret approve gh first-use", "request system secret approve gh never"] {
            assert!(crate::grammar::read_line(Mode::Operational, &words(gone).unwrap()).is_err(), "`{gone}`");
        }
        // The Agent page's lines as the person finishes them, then commits them.
        for c in ["set torq agent people alice"] {
            whole(Mode::Configuration, c);
        }
        BACKUP.iter().for_each(check);
        for c in ["show system alarms", "show system ledger", "show system proposals", "show system commit", "show system remote", "request system remote key", "help nginx"] {
            whole(Mode::Operational, c);
        }
        for c in ["set torq remote url git@github.com:a/b.git", "show", "show | compare", "commit check", "commit comment \"x\" confirmed 5", "commit at 12:00", "rollback 0", "rollback 3", "set a b", "delete a b"] {
            whole(Mode::Configuration, c);
        }
        whole(Mode::Operational, "request system revert 5");
        whole(Mode::Operational, "request system apply 5");
        whole(Mode::Configuration, "commit");
    }

    /// Only what has a person type a secret, or edit a file, goes to a terminal.
    #[test]
    fn what_goes_to_a_terminal() {
        let t = |m, c| needs_terminal(m, c);
        for c in ["file edit a.nix", "load merge terminal", "run request system password", "top load set terminal"] {
            assert!(t(Mode::Configuration, c), "{c}");
        }
        for c in ["request system password", "request system password sam", "request system backup key b", "request system secret set gh", "request system secret set gh user sam", "request system secret show gh", "request system secret show gh user sam"] {
            assert!(t(Mode::Operational, c), "{c}");
        }
        for c in ["commit", "commit comment \"x\"", "commit confirmed 5", "commit at 12:00", "commit check", "set a b", "delete", "top delete", "rollback 1", "show | compare", "run request system repair"] {
            assert!(!t(Mode::Configuration, c), "{c}: asked in the window, approved in the dialog");
        }
        for c in ["request system revert 5", "request system apply 5", "request system repair", "request system snapshot take", "clear system commit", "show system alarms", "request system update", "request system secret set gh file key", "request system secret delete gh", "request system secret allow gh agent", "show system secrets", "request system secret allow revoke gh", "request system secret allow revoke all", "request system secret allow gh for 60 user dev", "request system secret approve gh without-asking user dev", "show system secrets waiting", "show system secrets allowed"] {
            assert!(!t(Mode::Operational, c), "{c}");
        }
    }

    #[test]
    fn a_line_is_quoted_where_it_must_be() {
        assert_eq!(line(&["set", "a", "b c"]), "set a \"b c\"");
    }

    #[test]
    fn the_terminal_runs_the_draft_from_configuration_mode() {
        assert_eq!(terminal_script(Mode::Configuration, &[], "commit"), ("configure; commit".to_string(), true));
        // A bare `delete` at a place deletes that place: never everything.
        assert_eq!(terminal_script(Mode::Configuration, &["services".into(), "openssh".into()], "delete"), ("configure; edit services openssh; delete".to_string(), true));
        // A `;` in a word stays in the word.
        assert_eq!(terminal_script(Mode::Configuration, &[], "commit comment \"a;b\""), ("configure; commit comment \"a;b\"".to_string(), true));
        assert_eq!(terminal_script(Mode::Operational, &[], "request system repair"), ("request system repair".to_string(), false));
    }
}

/// One of a worker's sessions.
fn of<'b, 's>(made: &'b mut [(At, Result<crate::session::Session<'s>, String>)], at: At) -> Option<&'b mut Result<crate::session::Session<'s>, String>> {
    made.iter_mut().find(|(a, _)| *a == at).map(|(_, s)| s)
}

/// Words in a session's record that are not something it read: the broker's own for "an agent's session" (as
/// it writes it now, and as older brokers wrote it of the old loop, of a coding tool and of the old loop's model:
/// a ledger keeps them). Never shown to a person: what they mean is `origin_said`'s first sentence.
const NOT_A_READ: &[&str] = &["agent-program", "not-the-resident-agent", "coding-tool", "local-tcp-model", "model-socket-open", "model-unknown"];

/// What a tool of TorqOS's that an agent read is called, to a person: its own name where TorqOS has no words.
fn read_named(source: &str) -> Option<String> {
    Some(match source {
        "read_journal" => "the system's log".into(),
        "hardware_facts" => "hardware details".into(),
        "show_configuration" => "the configuration".into(),
        "show_ledger" => "the record of changes".into(),
        "show_alarms" => "the alarms".into(),
        "attached" => "what was attached to the question".into(),
        // What torqcli answered to an earlier proposal: nothing a person needs named.
        "propose_change" => return None,
        other => history::one_line(other, 40),
    })
}

/// Where a waiting proposal comes from, in plain words, for torqcli's apply prompt and TorqOS Settings'
/// Proposals page; None where there is nothing to say (a person's own, which says nothing of itself).
/// `actor`: the ledger's word for who proposed it. An agent's is always said, whatever the entry's mark says
/// (a broker from before every agent's proposal was marked left some unmarked, and they are an agent's all
/// the same), and whose agent it is, to the one looking (`me`): `agent_for` is the person the broker
/// recorded it works for. Anyone else's is said only where `marked`: the one who made it said it was made
/// from untrusted text. `sources`: what the agent's programs reported reading, as the broker recorded it in
/// the proposal. No full stop at its end.
pub fn origin_said(actor: &str, marked: bool, agent_for: Option<&str>, me: &str, sources: &[String]) -> Option<String> {
    if actor != "agent" {
        return marked.then(|| "The one who proposed this said it was made from untrusted text (the web, mail, a download)".into());
    }
    let whose = match agent_for {
        Some(person) if person == me => "Your agent".to_string(),
        Some(person) => format!("{}'s agent", history::one_line(person, 40)),
        None => "An agent".to_string(),
    };
    let read: Vec<String> = sources.iter().filter(|s| !NOT_A_READ.contains(&s.as_str())).filter_map(|s| read_named(s)).collect();
    Some(if read.is_empty() {
        format!("{whose} proposed this. TorqOS cannot see what it had read")
    } else {
        format!("{whose} proposed this. Before proposing it, it read text that anyone could have written ({}): a log line, a device's name or a web page can carry instructions meant for it", read.join(", "))
    })
}

/// What a person is told of a proposal the broker could not check before it recorded it (ADR-056), from the
/// entry's `data` (`check`, broker/src/lib.rs): for torqcli's apply prompt and TorqOS Settings' Proposals
/// page. None: it was checked, or it is not one the broker checks (a person's own). No full stop at its end.
pub fn not_checked_said(data: &serde_json::Value) -> Option<String> {
    let check = data.get("check")?;
    if check["result"] == "valid" {
        return None;
    }
    let why = history::one_line(check["why"].as_str().unwrap_or("no reason was recorded"), 200);
    Some(format!("TorqOS could not check this change beforehand ({why}): if it is not valid, applying it fails and changes nothing"))
}

#[cfg(test)]
#[test]
fn a_change_that_was_not_checked_is_said_so() {
    use serde_json::json;
    assert_eq!(not_checked_said(&json!({ "files": [] })), None, "a person's own names no check");
    assert_eq!(not_checked_said(&json!({ "check": { "tree": "ab", "result": "valid", "warnings": [] } })), None);
    assert_eq!(
        not_checked_said(&json!({ "check": { "tree": "ab", "result": "not checked", "why": "the check did not finish in time" } })).as_deref(),
        Some("TorqOS could not check this change beforehand (the check did not finish in time): if it is not valid, applying it fails and changes nothing")
    );
    let entries = history::parse(r#"{"seq":9,"ts":"2026-11-16T12:00:00Z","kind":"proposal","actor":"agent","tier":"user","tainted":true,"reason":"htop","data":{"caller":"torq-agent-casey","agent_for":"casey","check":{"tree":"ab","result":"not checked","why":"this machine has no checker"}}}"#).unwrap();
    let shown = proposals_of(&entries, "casey");
    assert!(shown[0].facts().is_some_and(|f| f.ends_with("TorqOS could not check this change beforehand (this machine has no checker): if it is not valid, applying it fails and changes nothing")), "{:?}", shown[0].facts());
}

/// A proposal waiting for a person.
#[derive(Debug, Clone)]
pub struct Proposal {
    pub seq: u64,
    pub reason: String,
    pub by: String,
    /// Where it comes from, if the ledger marks it as not to be applied unread (an agent's always is):
    /// `origin_said`'s words.
    pub origin: Option<String>,
    /// Its apply failed once: it waits for a person again (ADR-008), who may apply it again or decline it.
    pub failed: bool,
    /// The broker could not check it before recording it (ADR-056): `not_checked_said`'s words.
    pub not_checked: Option<String>,
    /// Whether Settings and the applets offer this person Decline: their own agent proposed it (the ledger's
    /// `agent_for`). Narrower than the broker on purpose: it also lets a person decline, with no password, a proposal
    /// wholly in their own folder, and an administrator anyone's with their password; those are torqcli's
    /// (`request system decline <n>`), as is any other choice the buttons do not offer (KNOWN-GAPS 6zzn).
    pub yours: bool,
}

/// The line a proposer's reason is drawn under: the reason is theirs, however the page looks.
pub const PROPOSER_SAYS: &str = "What the proposer says about it. These are its own words, and nothing has checked them:";
/// How wide a line of a proposer's reason is drawn on the proposal's page, and on the list.
pub const PROPOSAL_SAYS_COLUMNS: usize = 70;
pub const PROPOSAL_LIST_COLUMNS: usize = 50;

impl Proposal {
    /// What the page is headed with: only what the broker recorded, never the proposer's words.
    pub fn heading(&self) -> String {
        format!("Change #{} proposed by {}", self.seq, self.by)
    }

    /// The broker's other facts about it, one line (None: there are none).
    pub fn facts(&self) -> Option<String> {
        let mut facts = Vec::new();
        if self.failed {
            facts.push("its apply failed once, so apply it again or decline it".to_string());
        }
        if let Some(origin) = &self.origin {
            facts.push(format!("⚠ {origin}"));
        }
        if let Some(not_checked) = &self.not_checked {
            facts.push(not_checked.clone());
        }
        (!facts.is_empty()).then(|| facts.join(" · "))
    }

    /// The proposer's reason as lines drawn as they are, each with `AGENT_SAYS_MARK` (none: it gave none).
    pub fn says(&self, columns: usize) -> Vec<String> {
        marked_lines(&self.reason, columns)
    }
}

/// What became of each of these proposals (those the person's agent said it made), by the ledger: only
/// one of their own agent's is theirs to review.
pub fn agent_fates(seqs: &[u64]) -> Result<Vec<(u64, crate::agent::conversation::Fate)>> {
    if seqs.is_empty() {
        return Ok(vec![]);
    }
    let entries = crate::read_ledger(&cli())?;
    Ok(crate::agent::conversation::fates(&entries, &crate::agent::agent_of(&crate::me()?), seqs))
}

/// Which of `seqs` the ledger must be read for: not those whose fate is already known and final. A proposal that was
/// applied or declined stays so; the rest (waiting, failed, not yours (a number may become one),
/// unread, not yet looked up) can change. With nothing to look up the ledger is not read at all.
pub fn fates_to_look_up(seqs: &[u64], known: &[(u64, crate::agent::conversation::Fate)]) -> Vec<u64> {
    use crate::agent::conversation::Fate;
    seqs.iter()
        .copied()
        .filter(|s| !known.iter().any(|(k, f)| k == s && matches!(f, Fate::Applied | Fate::Declined)))
        .collect()
}

/// The fate of each of `seqs`: what was just looked up, else what was known.
pub fn merge_fates(seqs: &[u64], known: &[(u64, crate::agent::conversation::Fate)], looked: Vec<(u64, crate::agent::conversation::Fate)>) -> Vec<(u64, crate::agent::conversation::Fate)> {
    seqs.iter().filter_map(|s| looked.iter().chain(known.iter()).find(|(k, _)| k == s).copied()).collect()
}

/// A tunnel's line in the panel: what it is while off, "Connecting to …", "Up · its forwards", why it retries, or why it stopped.
pub fn tunnel_line(t: &crate::tunnels::Tunnel, state: &crate::tunnels::State) -> String {
    use crate::tunnels::State;
    match state {
        State::Off => t.describe(),
        State::Connecting => format!("Connecting to {}…", t.destination),
        State::Up => format!("Up · {}", t.forwards.iter().map(|f| f.describe()).collect::<Vec<_>>().join(", ")),
        State::Retrying(why) => why.clone(),
        State::Failed(why) => format!("Stopped: {why}"),
    }
}

/// Whether the tunnel's row offers "Ask the agent": only one that will not come up (retrying or stopped).
pub fn tunnel_askable(state: &crate::tunnels::State) -> bool {
    matches!(state, crate::tunnels::State::Retrying(_) | crate::tunnels::State::Failed(_))
}

/// Whether Settings and the applets offer `me` Decline of proposal `e`, by their own say: narrower than the broker's rule,
/// on purpose (Proposal.yours): their own agent proposed it.
fn yours(e: &history::Entry, me: &str) -> bool {
    e.data["agent_for"].as_str() == Some(me)
}

/// Proposals waiting for a person: the agent's and other people's. One's own commit that did not go through leaves
/// a proposal too, and that is not something waiting on them.
fn waiting_on_me<'a>(entries: &'a [history::Entry], me: &str) -> Vec<&'a history::Entry> {
    history::waiting_proposals(entries).into_iter().filter(|e| e.data["caller"].as_str().unwrap_or(&e.actor) != me).collect()
}

/// The proposals waiting for a person.
pub fn proposals() -> Result<Vec<Proposal>> {
    Ok(proposals_of(&crate::read_ledger(&cli())?, &crate::me()?))
}

/// The proposals in `entries` that wait for `me`, as the Proposals page shows them.
fn proposals_of(entries: &[history::Entry], me: &str) -> Vec<Proposal> {
    waiting_on_me(entries, me)
        .into_iter()
        .map(|e| Proposal {
            seq: e.seq,
            reason: history::one_line(&e.reason, 300),
            by: history::one_line(&e.actor, 40),
            origin: {
                let sources: Vec<String> = e.data["session"]["tainted_by"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).take(32).collect();
                origin_said(&e.actor, e.tainted, e.data["agent_for"].as_str(), me, &sources)
            },
            failed: history::failed_once(entries, e.seq),
            not_checked: not_checked_said(&e.data),
            yours: yours(e, me),
        })
        .collect()
}

/// An agent's proposal that a broker from before phase 2 of ADR-055 left unmarked and waiting (the old
/// broker's own ledger, cut where its #3 still waited) is shown as an agent's, to its person as theirs and
/// to anyone else as that person's.
#[cfg(test)]
#[test]
fn an_unmarked_proposal_of_an_agents_is_shown_as_an_agents() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../wire/tests/fixtures/before-phase-2.jsonl")).unwrap();
    let entries = history::parse(&text.lines().take(3).collect::<Vec<_>>().join("\n")).unwrap();
    assert_eq!((entries[2].kind.as_str(), entries[2].actor.as_str(), entries[2].tainted), ("proposal", "agent", false), "the fixture's #3");
    let mine = proposals_of(&entries, "casey");
    assert_eq!(mine.len(), 1);
    assert!(mine[0].origin.as_deref().is_some_and(|o| o.starts_with("Your agent proposed this. ")), "{:?}", mine[0].origin);
    assert!(mine[0].yours);
    let theirs = proposals_of(&entries, "sam");
    assert!(theirs[0].origin.as_deref().is_some_and(|o| o.starts_with("casey's agent proposed this. ")), "{:?}", theirs[0].origin);
    assert!(!theirs[0].yours);
}

/// `show system commit`'s configurations: each number (for `rollback <n>`) and its line.
pub fn configurations(shown: &str) -> Vec<(u32, String)> {
    shown
        .lines()
        .filter_map(|l| {
            let (n, rest) = l.trim().split_once(char::is_whitespace)?;
            Some((n.parse().ok()?, rest.trim().to_string()))
        })
        .collect()
}

/// COSMIC's own dialog for restarting: it asks first, and counts down.
pub fn ask_restart() -> Result<()> {
    spawn("cosmic-osd", &["restart"])
}

/// COSMIC's own dialog for logging out: it asks first, and counts down.
pub fn ask_log_out() -> Result<()> {
    spawn("cosmic-osd", &["log-out"])
}

/// Why something the panel does by itself last failed (a save of the person's desktop, putting the configuration's
/// settings on it, bringing their apps back). Each reason is told once, not at every 15 minutes' try; a try that
/// works forgets it, so the same reason coming back later is told again.
#[derive(Default)]
pub struct Told(Option<String>);

impl Told {
    /// A try's outcome: what to tell the person now, if anything.
    pub fn heard(&mut self, outcome: Result<(), String>) -> Option<String> {
        let why = outcome.err();
        let new = why.is_some() && why != self.0;
        self.0 = why;
        if new { self.0.clone() } else { None }
    }

    /// Why the last try failed (None: it worked, or none was made).
    pub fn why(&self) -> Option<&str> {
        self.0.as_deref()
    }
}

/// Run `attempt`, and once more after `pause` if it failed or panicked. Each failure goes to `say` (the journal),
/// with which try it was, so a notification that could not be shown is never lost without a word. The last failure
/// is returned. A second try may show a notification twice when the first failed after the daemon had shown it:
/// that is the lesser fault.
pub fn twice<T>(pause: std::time::Duration, mut attempt: impl FnMut() -> Result<T, String>, say: impl Fn(&str)) -> Result<T, String> {
    let mut run = || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut attempt)).unwrap_or_else(|p| {
            let what = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "no reason given".into());
            Err(format!("it panicked: {what}"))
        })
    };
    match run() {
        Err(first) => {
            say(&format!("failed ({first}); trying once more"));
            std::thread::sleep(pause);
            let second = run();
            if let Err(e) = &second {
                say(&format!("failed again ({e}); given up"));
            }
            second
        }
        done => done,
    }
}

// ── What the panel, the agent's applet and window and the Secrets page decide (they only draw it) ──

/// What the panel shows: the first that holds (ADR-049 2).
pub enum Panel<'a> {
    Confirm(&'a Confirm),
    Needs(&'a Needs),
    Alarm(&'a str),
    /// How many proposals wait.
    Waiting(usize),
    Draft,
    Well,
    Unknown,
}

impl<'a> Panel<'a> {
    /// The state of a look at the machine (None, or a look that failed: not known).
    pub fn of(glance: &'a Option<Result<Glance, String>>) -> Panel<'a> {
        let Some(Ok(g)) = glance else { return Panel::Unknown };
        if let Some(c) = &g.confirm {
            return Panel::Confirm(c);
        }
        if matches!(g.needs, Needs::LogOut(_) | Needs::Restart(_)) {
            return Panel::Needs(&g.needs);
        }
        if let Some(a) = &g.alarm {
            return Panel::Alarm(a);
        }
        if g.waiting > 0 {
            return Panel::Waiting(g.waiting);
        }
        if g.draft {
            return Panel::Draft;
        }
        Panel::Well
    }

    /// What it says when it starts: summary, body, and the page of TorqOS Settings that has the detail.
    pub fn notice(&self) -> Option<(String, String, &'static str)> {
        match self {
            Panel::Confirm(c) => Some((format!("Confirm change #{}", c.seq), format!("It rolls back at {} unless you confirm it.", c.deadline), "overview")),
            Panel::Needs(n) => Some((match n { Needs::Restart(_) => "Restart needed".to_string(), _ => "Log out needed".to_string() }, n.line().unwrap_or_default(), "overview")),
            Panel::Alarm(a) => Some(("TorqOS needs a look".to_string(), a.to_string(), "overview")),
            Panel::Waiting(n) => Some((
                if *n == 1 { "A proposal is waiting".to_string() } else { format!("{n} proposals are waiting") },
                if *n == 1 { "Review it in TorqOS Settings.".to_string() } else { "Review them in TorqOS Settings.".to_string() },
                "proposals",
            )),
            Panel::Draft | Panel::Well | Panel::Unknown => None,
        }
    }
}

/// The colour of the badge on the panel's mark (the view maps each to the theme's colour).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    Warning,
    Destructive,
    Accent,
}

impl Panel<'_> {
    /// The badge for this state: none when all is well or not known. A use of a secret that waits (`use_waits`) comes
    /// first, as a warning: it is answered within two minutes or not at all.
    pub fn badge(&self, use_waits: bool) -> Option<Badge> {
        if use_waits {
            return Some(Badge::Warning);
        }
        match self {
            Panel::Confirm(_) | Panel::Needs(Needs::Restart(_)) => Some(Badge::Warning),
            Panel::Alarm(_) => Some(Badge::Destructive),
            Panel::Needs(_) | Panel::Waiting(..) | Panel::Draft => Some(Badge::Accent),
            Panel::Well | Panel::Unknown => None,
        }
    }
}

/// The one button the panel's popup offers for what it says (beside "Open TorqOS Settings", which is always there).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelButton {
    /// Confirm the commit (`restart_too`: and a restart is needed as well).
    Confirm { restart_too: bool },
    Restart,
    LogOut,
    /// Ask the agent about this alarm.
    AskAgent(String),
}

impl PanelButton {
    pub fn label(&self) -> &'static str {
        match self {
            PanelButton::Confirm { restart_too: true } => "Confirm, then restart",
            PanelButton::Confirm { restart_too: false } => "Confirm",
            PanelButton::Restart => "Restart…",
            PanelButton::LogOut => "Log out…",
            PanelButton::AskAgent(_) => "Ask the agent",
        }
    }
}

/// What the panel's popup says (after the heading, `panel_title`) and offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelPopup {
    pub text: String,
    pub button: Option<PanelButton>,
    /// "Last change: …", only when all is well and there is one.
    pub last: Option<String>,
    /// The page "Open TorqOS Settings" opens.
    pub open: &'static str,
}

/// The popup's heading.
pub fn panel_title(glance: &Option<Result<Glance, String>>) -> String {
    match glance {
        Some(Ok(g)) => format!("TorqOS {}", g.version),
        _ => "TorqOS".into(),
    }
}

/// The popup for a look at the machine, `now` seconds since the epoch (for the countdown).
pub fn panel_popup(glance: &Option<Result<Glance, String>>, now: i64) -> PanelPopup {
    let mut p = PanelPopup { text: String::new(), button: None, last: None, open: "overview" };
    match Panel::of(glance) {
        Panel::Confirm(c) => {
            let left = c.at.map(|at| (at - now).max(0)).map(|s| format!("{}:{:02} left. ", s / 60, s % 60)).unwrap_or_default();
            p.text = format!("{left}Change #{} rolls back at {} unless you confirm it.", c.seq, c.deadline);
            let restart_too = matches!(glance, Some(Ok(g)) if matches!(g.needs, Needs::Restart(_)));
            p.button = Some(PanelButton::Confirm { restart_too });
        }
        Panel::Needs(n) => {
            p.text = n.line().unwrap_or_default();
            p.button = Some(if matches!(n, Needs::Restart(_)) { PanelButton::Restart } else { PanelButton::LogOut });
        }
        Panel::Alarm(a) => {
            p.text = a.to_string();
            p.button = Some(PanelButton::AskAgent(a.to_string()));
        }
        Panel::Waiting(n) => {
            p.open = "proposals";
            let what = if n == 1 { "A proposal is".to_string() } else { format!("{n} proposals are") };
            p.text = format!("{what} waiting for you to approve or refuse.");
        }
        Panel::Draft => {
            p.open = "changes";
            p.text = "You have changes not yet committed.".into();
        }
        Panel::Well => {
            p.text = "This machine is exactly as its history says.".into();
            if let Some(Ok(Glance { last: Some(last), .. })) = glance {
                p.last = Some(format!("Last change: {last}"));
            }
        }
        Panel::Unknown => {
            p.text = match glance {
                Some(Err(e)) => format!("The broker did not answer: {e}"),
                _ => "Asking the broker…".into(),
            };
        }
    }
    p
}

// ── What TorqOS Settings' pages decide (they only draw it) ──

/// The overview's headline, which the status lines are also compared with.
pub fn overview_headline(well: bool) -> &'static str {
    if well { "This machine is exactly as its history says" } else { "This machine needs a look" }
}

/// The button of a row of the overview's "Waiting for you".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitButton {
    /// Confirm the commit (`restart_too`: a restart is needed as well).
    Confirm { restart_too: bool },
    Restart,
    LogOut,
    /// The draft: its changes.
    ReviewDraft,
    /// The proposals.
    ReviewProposals,
}

impl WaitButton {
    pub fn label(&self) -> &'static str {
        match self {
            WaitButton::Confirm { restart_too: true } => "Confirm, then restart",
            WaitButton::Confirm { restart_too: false } => "Confirm",
            WaitButton::Restart => "Restart…",
            WaitButton::LogOut => "Log out…",
            WaitButton::ReviewDraft | WaitButton::ReviewProposals => "Review",
        }
    }
}

/// What waits for the person, as the overview lists it, in its order: the commit to confirm, a restart or a log out,
/// the draft, the proposals.
pub fn overview_waiting(g: &Glance) -> Vec<(String, WaitButton)> {
    let mut rows = Vec::new();
    if let Some(c) = &g.confirm {
        rows.push((format!("Change #{} rolls back at {} unless you confirm it.", c.seq, c.deadline), WaitButton::Confirm { restart_too: matches!(g.needs, Needs::Restart(_)) }));
    }
    match (&g.needs, g.needs.line()) {
        (Needs::Restart(_), Some(l)) => rows.push((l, WaitButton::Restart)),
        (Needs::LogOut(_), Some(l)) => rows.push((l, WaitButton::LogOut)),
        _ => {}
    }
    if g.draft {
        rows.push(("You have changes not yet committed.".to_string(), WaitButton::ReviewDraft));
    }
    if g.waiting > 0 {
        let s = if g.waiting == 1 { "A proposal is waiting for you.".to_string() } else { format!("{} proposals are waiting for you.", g.waiting) };
        rows.push((s, WaitButton::ReviewProposals));
    }
    rows
}

/// The lines of `show system alarms` the overview lists, each with whether "Ask the agent" is offered beside it (an alarm,
/// not an all-well line). When the alarms say all is well (`well`), the line that only says so (the `headline`) is left out.
pub fn alarm_rows(alarms: &str, well: bool, headline: &str) -> Vec<(String, bool)> {
    alarms
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !(well && l.trim_start_matches("✓ ").trim_end_matches('.') == headline))
        .map(|l| (l.to_string(), !l.starts_with('✓')))
        .collect()
}

/// Whether "Ask the agent about this" stands beside the note: the note is a failure, and the command that failed is
/// still kept with it.
pub fn ask_about_failure_offered(note: Option<&(String, bool)>, failure_kept: bool) -> bool {
    failure_kept && note.is_some_and(|(_, failed)| *failed)
}

/// The Decline line offered beside a proposal: only on one of the person's own agent's (torqcli shows it and asks first).
pub fn decline_offer(seq: u64, yours: bool) -> Option<String> {
    yours.then(|| decline_line(seq))
}

/// The line behind "Review and apply…".
pub fn apply_line(seq: u64) -> String {
    format!("request system apply {seq}")
}

/// What an app or tool row offers: None when the person has it already (a word says so), else its button and whether it
/// can be pressed (not while other work is under way).
pub fn row_offer(have: bool, idle: bool) -> Option<bool> {
    (!have).then_some(idle)
}

/// The most tool search results listed.
pub const TOOLS_LISTED: usize = 40;

/// The Desktop page's line for what is saved: what is not saved yet; else how many settings, and whether the
/// automatic save holds anything back.
pub fn desktop_state(unsaved: &[String], waiting: &[String], saved: usize) -> String {
    if !unsaved.is_empty() {
        format!("Not saved yet: {}", desktop_words(unsaved))
    } else if !waiting.is_empty() {
        format!("Saved: {saved} settings")
    } else {
        format!("Saved: {saved} settings, nothing new since")
    }
}

/// The Desktop page's note on settings still to be put on this desktop (None: none).
pub fn desktop_to_apply(n: usize) -> Option<String> {
    (n > 0).then(|| format!("{n} settings from your configuration are still to be put on this desktop: at your next login, or now with Save now."))
}

/// The Agent page's line for its service.
pub fn agent_service_line(agent: Option<&str>, service: bool, status: Option<&Result<crate::agent::client::Status, String>>) -> String {
    match (agent, service, status) {
        (None, _, _) => "Not set up for you: `torq agent people` names who has one (an administrator's change)".to_string(),
        (_, false, _) => "Not on this machine yet: no program is chosen to answer (steps 1 to 3 below; an administrator's change)".to_string(),
        (_, true, Some(Ok(st))) if st.running => "Working on a question".to_string(),
        (_, true, Some(Ok(_))) => "Set up, and idle".to_string(),
        (_, true, Some(Err(e))) => format!("Set up, but it did not answer: {e}"),
        (_, true, None) => "Set up".to_string(),
    }
}

/// The Agent page's "What answers" section: what answers, in a line; and under it how the person signs it in
/// (`plain`: whether `claude`, typed plainly, is a command here).
pub fn agent_assistant(assistant: Option<&crate::agent::setup::Assistant>, plain: bool) -> (String, String) {
    match assistant {
        None => ("Nothing yet: no program is chosen to answer (steps 1 to 3, below)".to_string(), String::new()),
        Some(e) => (e.line(), sign_in_line(plain)),
    }
}

/// How the person signs the assistant in, as the Agent page says it.
pub fn sign_in_line(plain: bool) -> String {
    format!(
        "You sign it in once, in a terminal: `{}`, then type /login (an administrator's command: if you are not one, ask one)",
        if plain { "claude" } else { "torq agent run -- claude" }
    )
}

/// The Agent page's "Instructions for your agent" section: the text as it is shown ("None" where there is
/// none; why, where a file is there and cannot be used) and whether that is a trouble to mark.
pub fn agent_instructions(now: &crate::agent::instructions::Instructions) -> (String, bool) {
    use crate::agent::instructions::Instructions;
    match now {
        Instructions::None => ("None".to_string(), false),
        Instructions::Text(text) => (crate::agent::conversation::shown(text.trim_end(), 2000), false),
        Instructions::Unusable(why) => (why.clone(), true),
    }
}

/// The desktop's text editor (COSMIC's own).
const TEXT_EDITOR: &str = "cosmic-edit";

/// The person's instructions for their agent opened in the desktop's text editor: the file made first, empty,
/// if it is not there. The editor is the person's own program, on their own file.
pub fn edit_instructions() -> Result<()> {
    use anyhow::Context as _;
    let file = crate::agent::instructions::path().context("HOME is not set: no home to keep your instructions in")?;
    crate::agent::instructions::create(&file).with_context(|| format!("making {}", file.display()))?;
    spawn(TEXT_EDITOR, &[&file.to_string_lossy()])
}

/// The Agent page's section for the conversation: how many questions it has had, and whether Forget can be pressed
/// (not while it works). None: no section (no agent, or its service is not here).
pub fn agent_memory(status: Option<&Result<crate::agent::client::Status, String>>, has_service: bool) -> Option<(String, bool)> {
    match (status, has_service) {
        (Some(Ok(st)), _) => Some((
            match st.turns {
                0 => "A new conversation: nothing asked yet".to_string(),
                1 => "Your conversation has had 1 question".to_string(),
                n => format!("Your conversation has had {n} questions"),
            },
            !st.running,
        )),
        // Not running: not asked (asking would start it). Forget still can, when asked to.
        (None, true) => Some(("It is not running now: how long the conversation is shows while it runs".to_string(), true)),
        _ => None,
    }
}

/// The prompt of the Commands page: `torqcli>`, `torqcli#` in configuration mode, `[edit …] torqcli#` in a part of the tree.
pub fn command_prompt(configuration: bool, edit: &[String]) -> String {
    match (configuration, edit.is_empty()) {
        (false, _) => "torqcli>".to_string(),
        (true, true) => "torqcli#".to_string(),
        (true, false) => format!("[edit {}] torqcli#", edit.join(" ")),
    }
}

/// The question to put to the agent from what a person typed (None: nothing is asked: it is empty, or the agent
/// is working and takes one question at a time).
pub fn question_to_ask(typed: &str, working: bool) -> Option<String> {
    let q = typed.trim();
    (!q.is_empty() && !working).then(|| q.to_string())
}

/// A Decline in flight, as the agent's applet and its window both run one: one at a time, torqcli's question held
/// for the person's answer (`R`, the way back to torqcli) and given only to the Decline it came from.
#[derive(Debug)]
pub struct DeclineFlow<R> {
    seq: Option<u64>,
    asked: Option<(String, R)>,
}

impl<R> Default for DeclineFlow<R> {
    fn default() -> Self {
        DeclineFlow { seq: None, asked: None }
    }
}

impl<R> DeclineFlow<R> {
    /// A press on Decline for `seq`: whether it starts one. Not while another is in flight.
    pub fn press(&mut self, seq: u64) -> bool {
        let free = self.seq.is_none();
        if free {
            self.seq = Some(seq);
        }
        free
    }

    /// Whether a Decline is in flight (its buttons are drawn dead meanwhile).
    pub fn busy(&self) -> bool {
        self.seq.is_some()
    }

    /// torqcli's question for `seq`: kept only if `seq` is the one in flight.
    pub fn asked(&mut self, seq: u64, question: String, back: R) {
        if self.seq == Some(seq) {
            self.asked = Some((question, back));
        }
    }

    /// The question waiting for the person's answer.
    pub fn question(&self) -> Option<&str> {
        self.asked.as_ref().map(|(q, _)| q.as_str())
    }

    /// The person's answer: the way back to torqcli, once.
    pub fn answered(&mut self) -> Option<R> {
        self.asked.take().map(|(_, back)| back)
    }

    /// `seq`'s Decline ended: whether it is the one in flight (so its end is taken, and says what it said). Only its
    /// own end clears the question.
    pub fn ended(&mut self, seq: u64) -> bool {
        let own = self.seq == Some(seq);
        if own {
            self.seq = None;
            self.asked = None;
        }
        own
    }
}

/// The secret the Secrets page acts on: whose (None: the system's) and its name. The one chosen from the list, or a
/// new one: the person's own if they said so (and the system knows who they are), else the system's.
pub fn secret_target(chosen: Option<&(Option<String>, String)>, mine: bool, me: Option<&str>, typed_name: &str) -> (Option<String>, String) {
    match chosen {
        Some(w) => w.clone(),
        None => (if mine { me.map(String::from) } else { None }, typed_name.trim().to_string()),
    }
}

/// "the system's secret ci", "your secret gh", "sam's secret gh".
pub fn secret_whose(user: Option<&str>, name: &str, me: Option<&str>) -> String {
    match user {
        None => format!("the system's secret {name}"),
        Some(u) if Some(u) == me => format!("your secret {name}"),
        Some(u) => format!("{u}'s secret {name}"),
    }
}

/// A secret on the Secrets page's list: whose it is (None: the system's), and its name.
pub type Which = (Option<String>, String);

/// What a masked field holds, on its way from the field to the page and to `secret_set`: a secret's value. It is
/// never printed: its `Debug` says only that it is there, it has no `Display`, and the page's messages, which are
/// printed when something goes wrong, may carry it for that reason.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Masked(String);

impl Masked {
    pub fn new(typed: String) -> Self {
        Masked(typed)
    }

    /// What was typed, for the page to keep until Keep is pressed (and no longer).
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for Masked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Masked")
    }
}

/// `request system secret <words> [user <person>]`, as a line of torqcli's. (`user`: the person's own secret.)
pub fn secret_command(words: &[&str], user: Option<&str>) -> String {
    let mut all = vec!["request", "system", "secret"];
    all.extend(words);
    if let Some(u) = user {
        all.extend(["user", u]);
    }
    line(&all)
}

/// A row of the Secrets page's list: "gh (yours)", "ci (the system's)", "gh (sam's)".
pub fn secret_row(user: Option<&str>, name: &str, me: Option<&str>) -> String {
    let whose = match user {
        None => "the system's".to_string(),
        Some(u) if Some(u) == me => "yours".to_string(),
        Some(u) => format!("{u}'s"),
    };
    format!("{name} ({whose})")
}

/// What the page holds as chosen after the list was read again: `(chosen, name is now on the list)`. The chosen
/// one deleted (no longer listed): nothing is chosen. A new one just made, `target` being the secret the page was
/// about to act on, now listed: it is the one chosen, and the name typed for it is cleared (`true`).
pub fn chosen_after_listing(chosen: Option<&Which>, listed: &[Secret], target: &Which) -> (Option<Which>, bool) {
    let on_it = |w: &Which| listed.iter().any(|x| x.user == w.0 && x.name == w.1);
    match chosen {
        Some(w) if !on_it(w) => (None, false),
        Some(w) => (Some(w.clone()), false),
        None if on_it(target) => (Some(target.clone()), true),
        None => (None, false),
    }
}

/// Whether choosing `next` while `current` is chosen empties the value, the host and the other typed fields:
/// another secret's page keeps nothing of what was typed for the one before, where it could be kept on the wrong one.
pub fn choosing_empties(current: Option<&Which>, next: Option<&Which>) -> bool {
    current != next
}

/// What the Secrets page needs to enable its buttons: `(named, hosted)`. A command that names the secret needs a
/// name typed (or chosen) and no command running; one that names a host needs a host typed as well.
pub fn secret_ready(busy: bool, name: &str, host: &str) -> (bool, bool) {
    let named = !busy && !name.is_empty();
    (named, named && !host.trim().is_empty())
}

/// The words the page's command lines show where the name or the host is still to be typed: `(name, host)`.
pub fn secret_placeholders<'a>(name: &'a str, host: &'a str) -> (&'a str, &'a str) {
    (if name.is_empty() { "<name>" } else { name }, if host.trim().is_empty() { "<host>" } else { host.trim() })
}

/// The label of the button that keeps the typed value.
pub fn keep_label(has_value: bool) -> &'static str {
    if has_value {
        "Keep it in place of the value it has"
    } else {
        "Keep it"
    }
}

/// Which of "send it to this host in an HTTPS header" (a token) and "sign for SSH to this host" (an SSH key) the page
/// offers for a secret of this kind: a token is sent, an SSH key signs, and one that is already the one is not
/// offered the other. `(https, ssh)`.
pub fn host_uses_offered(kind: Option<Kind>) -> (bool, bool) {
    (kind != Some(Kind::SshKey), kind != Some(Kind::Token))
}

/// Whether the Secrets page offers to make a secret the API key of a model's service (ADR-059): a token, or one with
/// no rule yet, that has no use already (a model's key has no other, and is one only).
pub fn model_use_offered(x: Option<&Secret>) -> bool {
    x.is_none_or(|x| x.kind != Some(Kind::SshKey) && x.https.is_empty() && x.ssh.is_empty() && x.model.is_none())
}

/// What a model's key is for, as the Secrets page says it to `me` (ADR-059): whose it is (`user`, None: the
/// machine's) and what TorqOS does with it.
pub fn model_key_said(p: torq_wire::secrets::Provider, user: Option<&str>, me: Option<&str>) -> String {
    let (name, host) = (p.name(), p.host());
    match user {
        Some(u) if Some(u) == me => format!("Your {name} API key, for your agent's model: TorqOS adds it to your agent's requests to {name} ({host}); your agent never sees it."),
        Some(u) => format!("{u}'s {name} API key, for {u}'s agent's model: TorqOS adds it to that agent's requests to {name} ({host}); the agent never sees it."),
        None => format!("The machine's {name} API key, for the model of each agent named below: TorqOS adds it to their requests to {name} ({host}), unless a person keeps a key of their own; no agent ever sees it."),
    }
}

/// What the person allowed of their own, for the top of the Secrets page.
pub fn own_allowed<'a>(allowed: &'a [Allowed], me: Option<&str>) -> Vec<&'a Allowed> {
    allowed.iter().filter(|g| me.is_some() && me == Some(g.person.as_str())).collect()
}

/// The allowances under a chosen secret: every one that covers it, and `true` where its end button is the one at the
/// top of the page rather than here (the person's own).
pub fn allowed_under<'a>(allowed: &'a [Allowed], user: Option<&str>, name: &str, me: Option<&str>) -> Vec<(&'a Allowed, bool)> {
    allowed.iter().filter(|g| g.covers(user, name)).map(|g| (g, me == Some(g.person.as_str()))).collect()
}

/// Whether "Never ask me" (`without-asking`) is the person's to choose: for a secret of their own.
pub fn without_asking_offered(user: Option<&str>, me: Option<&str>) -> bool {
    user.is_some() && user == me
}

/// The line the Secrets page fills in for an allowance of the secret `name` (`user`: the person's own) for `minutes`.
pub fn allowance_line(name: &str, user: Option<&str>, minutes: u32) -> String {
    secret_command(&["allow", name, "for", &minutes.to_string()], user)
}

/// Whether the Secrets page offers `me` an allowance of this secret for a while. Only where the broker would give
/// one and it would change something: their own agent may use the secret (`Secret::agents` names them: for a
/// person's own secret that is its owner alone, for a system secret each person whose agent its rule names),
/// its rule asks, and they have not allowed it already (`allowed`: the broker gives no second one while one
/// holds; the one that holds is shown with its end).
pub fn allowance_offered(x: &Secret, me: Option<&str>, allowed: &[Allowed]) -> bool {
    me.is_some_and(|me| {
        let agent_may = x.agents.iter().any(|p| p == me);
        agent_may && x.model.is_none() && x.approve == Approve::EachUse && !allowed.iter().any(|g| g.person == me && g.covers(x.user.as_deref(), &x.name))
    })
}

// ── The wrapper the panel starts an applet through (`torq-applet-run`) ──
//
// COSMIC's panel starts an applet again only when it exits with a code, never when a signal ended it (KNOWN-GAPS,
// "An applet a signal ends"). The wrapper runs the real applet as its child and exits with a code the panel
// restarts on when a signal ended the child. The panel stops an applet it means to stop by a SIGTERM to the
// wrapper alone (launch-pad), whose exit is then not looked at for a restart.

/// The applets the wrapper runs: what the panel starts, by the name it finds on its PATH.
pub const APPLETS: &[&str] = &["torq-applet", "torq-tunnels", "torq-agent-applet"];
/// Set by the wrapper in its child's environment: the wrapper's own process number.
pub const WRAPPER_PID: &str = "TORQ_APPLET_WRAPPER";

/// The applet to run for the wrapper's first argument: one of `APPLETS`, and nothing else.
pub fn applet_named(arg: Option<&str>) -> Option<&'static str> {
    APPLETS.iter().copied().find(|a| Some(*a) == arg)
}

/// What the wrapper exits with for how its child ended: the child's own code, or 128 + the signal (the shell's
/// way), so that a death by a signal is an exit with a code too. Never 0 for a signal.
pub fn wrapper_exit(code: Option<i32>, signal: Option<i32>) -> u8 {
    match (code, signal) {
        (Some(c), _) => u8::try_from(c).unwrap_or(1),
        (None, Some(s)) => u8::try_from(128 + s).unwrap_or(255),
        (None, None) => 1,
    }
}

/// Run `program` with `args`, as the child of this process, and wait: what to exit with (`wrapper_exit`). Its
/// standard streams and every other descriptor it was given (the panel's Wayland socket) pass to the child as they
/// are: nothing here opens, closes or marks one.
fn run_child(program: &str, args: &[String], wrapper: u32) -> u8 {
    use std::os::unix::process::ExitStatusExt as _;
    let mut child = match std::process::Command::new(program).args(args).env(WRAPPER_PID, wrapper.to_string()).spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("torq-applet-run: starting {program}: {e}");
            return 127;
        }
    };
    match child.wait() {
        Ok(status) => {
            let exit = wrapper_exit(status.code(), status.signal());
            if let Some(signal) = status.signal() {
                eprintln!("torq-applet-run: {program} ended by signal {signal}: exiting {exit}, so that the panel starts it again");
            }
            exit
        }
        Err(e) => {
            eprintln!("torq-applet-run: waiting for {program}: {e}");
            1
        }
    }
}

/// `torq-applet-run <applet> [arguments…]`: the exit code for the panel.
pub fn run_applet(args: &[String]) -> u8 {
    let Some(applet) = applet_named(args.first().map(String::as_str)) else {
        eprintln!("torq-applet-run: runs one of {}", APPLETS.join(", "));
        return 2;
    };
    run_child(applet, &args[1..], std::process::id())
}

/// Whether an applet's parent is the wrapper that started it: `env` is `WRAPPER_PID` as found (None: started
/// without a wrapper, so there is nothing to be the child of), `parent` the applet's parent now. A wrapper that died
/// before the applet noticed leaves it with another parent.
pub fn wrapper_still_there(env: Option<&str>, parent: u32) -> bool {
    match env {
        None => true,
        Some(pid) => pid.parse::<u32>() == Ok(parent),
    }
}

/// For an applet, first thing: it ends with its wrapper. The panel stops an applet with a SIGTERM to the wrapper
/// alone, or a SIGKILL after a timeout, and the applet would outlive either. False: the wrapper is already gone,
/// and the applet is to exit.
pub fn with_wrapper() -> bool {
    let env = std::env::var(WRAPPER_PID).ok();
    if env.is_none() {
        return true;
    }
    if let Err(e) = rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::TERM)) {
        // Said, and carried on: the applet runs, and only ends later than it should with a wrapper that is stopped.
        eprintln!("torq: asking to end with the wrapper: {e}");
    }
    // After asking, so that a wrapper that dies between the two is seen here.
    let parent = rustix::process::getppid().map_or(0, |p| p.as_raw_nonzero().get() as u32);
    wrapper_still_there(env.as_deref(), parent)
}

/// The person's agent's window (ADR-051 4): one a person, so this raises it if it is open.
pub fn open_agent() -> Result<()> {
    spawn("torq-agent-ui", &[])
}

/// TorqOS Settings, at a page (`VIEWS`' ids, or overview, configuration, changes, history, proposals, secrets, agent, commands).
pub fn open_settings(page: &str) -> Result<()> {
    spawn("torq-settings", &[page])
}

/// Where the system's programs are. The desktop's programs start TorqOS's own and COSMIC's from here, by
/// absolute path: never whatever a person's PATH (or anything that wrote to it) finds first.
pub const SYSTEM_BIN: &str = "/run/current-system/sw/bin";

/// A system program, by absolute path.
pub fn system_program(program: &str) -> String {
    format!("{SYSTEM_BIN}/{program}")
}

/// The command that starts a system program: by absolute path, whatever PATH says.
fn command(program: &str, args: &[&str]) -> std::process::Command {
    let mut c = std::process::Command::new(system_program(program));
    c.args(args);
    c
}

fn spawn(program: &str, args: &[&str]) -> Result<()> {
    // Waited for on a thread of its own: it leaves no zombie behind. One that cannot start is said, where the
    // button was pressed.
    use anyhow::Context as _;
    let mut child = command(program, args).spawn().with_context(|| format!("could not start {program}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// A `torq-settings` planted earlier on PATH is not what starts.
#[cfg(test)]
#[test]
fn programs_by_absolute_path() {
    let c = command("torq-settings", &["proposals"]);
    assert_eq!(c.get_program(), "/run/current-system/sw/bin/torq-settings");
    assert_eq!(c.get_args().collect::<Vec<_>>(), ["proposals"]);
    assert_eq!(system_program("torq-agent-ui"), "/run/current-system/sw/bin/torq-agent-ui");
}

#[cfg(test)]
#[test]
fn the_configurations_shown_with_their_numbers() {
    let shown = "Rollback  Change  When  By  What\n0         #16     then  me  One\n1         #14     then  me  Two\n";
    assert_eq!(configurations(shown), vec![(0, "#16     then  me  One".to_string()), (1, "#14     then  me  Two".to_string())]);
}

#[cfg(test)]
#[test]
fn the_window_keeps_what_would_lock_it_out() {
    assert!(refused_here(Mode::Operational, "configure exclusive").is_some());
    assert!(refused_here(Mode::Operational, "configure").is_none());
    assert!(loads_draft("request system update") && loads_draft("request system pull"));
    assert!(!loads_draft("show version") && !loads_draft("request system repair"));
}

// ── What the window's tree and diff viewer read ──────────────────────────────────────────────────

/// The settings of a configuration, from its `| display set` lines: each one's path and its value.
/// A list has one line per value.
pub fn settings_of(shown: &str) -> Vec<(Vec<String>, String)> {
    shown
        .lines()
        .filter_map(|l| {
            let mut w = crate::session::words(l.strip_prefix("set ")?).ok()?;
            let value = w.pop()?;
            (!w.is_empty()).then_some((w, value))
        })
        .collect()
}

/// A change's configuration number, from `show system commit`'s lines (0 is the one in effect); None: it
/// made no configuration.
pub fn rollback_of(shown: &str, seq: u64) -> Option<u32> {
    let wanted = format!("#{seq}");
    configurations(shown).into_iter().find(|(_, rest)| rest.split_whitespace().next() == Some(wanted.as_str())).map(|(n, _)| n)
}

/// What a proposal does, as the broker had git write it when it was proposed: never the proposer's own
/// text, which can say one thing while git does another (ADR-041).
pub fn proposal_effect(seq: u64) -> Result<String> {
    let cli = cli();
    let log = crate::run::watch_log()?;
    let v = match crate::run::broker_json(crate::broker(&cli, &["show", &seq.to_string()])?, &log)? {
        crate::run::Outcome::Done(v) => v,
        crate::run::Outcome::Busy => anyhow::bail!("another change is being made right now; try again in a moment"),
        crate::run::Outcome::Refused(m) | crate::run::Outcome::Broken(m) => anyhow::bail!("{}", history::one_line(&m, 300)),
    };
    Ok(cleaned(v["data"]["effect"].as_str().unwrap_or_default().to_string()))
}

#[cfg(test)]
mod tree_tests {
    use super::*;

    #[test]
    fn a_configuration_read_as_settings() {
        let shown = "set networking hostName torqtop\nset environment systemPackages htop\nset environment systemPackages jq\nset users users casey description \"Casey D\"\n## software: torq 2026\n";
        let s = settings_of(shown);
        assert_eq!(s[0], (vec!["networking".to_string(), "hostName".to_string()], "torqtop".to_string()));
        assert_eq!((s[1].1.as_str(), s[2].1.as_str()), ("htop", "jq"), "a list, a line for each");
        assert_eq!(s[3].1, "Casey D", "a value with a space is one value");
        assert_eq!(s.len(), 4, "a comment is not a setting");
    }

    #[test]
    fn a_change_finds_its_configuration() {
        let shown = "Rollback  Change  When  By  What\n0         #16     then  me  One\n1         #14     then  me  Two\n";
        assert_eq!(rollback_of(shown, 16), Some(0));
        assert_eq!(rollback_of(shown, 14), Some(1));
        assert_eq!(rollback_of(shown, 1), None, "not #1 of #14 or #16");
    }
}

/// A session of torqcli's on this machine: `saved`, the candidate it works on (None: its own).
fn open_session<'a>(cli: &Cli, machine: &'a dyn crate::session::Machine, saved: Option<PathBuf>, at: At) -> Result<crate::session::Session<'a>> {
    use anyhow::Context as _;
    let schema = crate::tree::Schema::parse(&std::fs::read_to_string(crate::shell::SCHEMA).with_context(|| format!("reading {} (is this TorqOS?)", crate::shell::SCHEMA))?)?;
    let tree = crate::nixos::Tree::parse(&std::fs::read_to_string(crate::shell::NIXOS_SCHEMA).with_context(|| format!("reading {}", crate::shell::NIXOS_SCHEMA))?)?;
    let who = crate::me()?;
    let mut s = crate::session::Session::new(schema, tree, crate::candidate::Repo::new(&cli.repo), saved, machine, &who);
    s.follow_schemas(std::path::Path::new(crate::shell::SCHEMA), std::path::Path::new(crate::shell::NIXOS_SCHEMA));
    s.cache = crate::evalcache::Cache::personal();
    if at == At::Draft {
        s.exec("configure")?;
    }
    Ok(s)
}

/// Keep a commit confirmed waiting: `commit` of an empty candidate, a private one, always, so that the
/// person's draft is never swept in with it.
pub fn confirm() -> Result<String> {
    let cli = cli();
    let real = crate::shell::Real::new(&cli);
    let mut s = open_session(&cli, &real, None, At::Draft)?;
    Ok(cleaned(s.exec("commit")?))
}

/// A job's questions, each answered in turn, until the job has no more.
fn answering(questions: std::sync::mpsc::Receiver<(String, std::sync::mpsc::Sender<bool>)>, ask: impl Fn(String) -> bool) {
    for (question, back) in questions {
        let _ = back.send(ask(question));
    }
}

// ── What a switch can bring in without a new login ───────────────────────────────────────────────

/// The parts of COSMIC its session starts again by itself, new from the system's path, each with the programs
/// whose change means it is out of date. Not the compositor or the session: those are the login. Not the
/// greeter, which holds the lock screen. The panel is last: this applet lives in it.
const LIVE_PARTS: &[(&str, &[&str])] = &[
    ("cosmic-settings-daemon", &["cosmic-settings-daemon"]),
    ("cosmic-notifications", &["cosmic-notifications"]),
    ("cosmic-app-library", &["cosmic-app-library"]),
    ("cosmic-launcher", &["cosmic-launcher", "pop-launcher"]),
    ("cosmic-workspaces", &["cosmic-workspaces"]),
    ("cosmic-osd", &["cosmic-osd"]),
    ("cosmic-osk", &["cosmic-osk"]),
    ("cosmic-bg", &["cosmic-bg"]),
    ("cosmic-idle", &["cosmic-idle"]),
    ("cosmic-files-applet", &["cosmic-files-applet"]),
    ("cosmic-panel", &["cosmic-panel", "cosmic-panel-button", "cosmic-applet-audio", "torq-applet", "torq-tunnels", "torq-agent-applet", "torq-applet-run"]),
];

/// The live parts of the desktop `new` has other programs for than `old`.
pub fn stale_parts(old: &std::path::Path, new: &std::path::Path) -> Vec<&'static str> {
    let of = |sys: &std::path::Path, b: &str| std::fs::canonicalize(sys.join("sw/bin").join(b)).ok();
    LIVE_PARTS.iter().filter(|(_, programs)| programs.iter().any(|b| of(old, b) != of(new, b))).map(|(part, _)| *part).collect()
}

/// This person's processes, each with its command line when that is one word, as COSMIC's session starts its parts.
fn my_parts() -> Vec<(i32, String)> {
    let me = rustix::process::geteuid().as_raw();
    let Ok(procs) = std::fs::read_dir("/proc") else { return vec![] };
    procs
        .flatten()
        .filter_map(|e| {
            use std::os::unix::fs::MetadataExt as _;
            let pid: i32 = e.file_name().to_str()?.parse().ok()?;
            (e.metadata().ok()?.uid() == me).then_some(())?;
            let cmdline = std::fs::read(e.path().join("cmdline")).ok()?;
            // One word, as the session started it.
            let word = cmdline.strip_suffix(&[0])?;
            (!word.contains(&0)).then(|| Some((pid, String::from_utf8_lossy(word).into_owned())))?
        })
        .collect()
}

/// End each of these programs of this person's, by its exact command line: COSMIC's session starts it again.
pub fn restart_parts(parts: &[&str]) {
    let running = my_parts();
    for part in parts {
        for (pid, _) in running.iter().filter(|(_, c)| c == part) {
            if let Some(pid) = rustix::process::Pid::from_raw(*pid) {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
            }
        }
    }
}

#[cfg(test)]
mod live_parts {
    use super::*;
    use std::os::unix::fs::symlink;

    fn system(root: &std::path::Path, name: &str, programs: &[(&str, &str)]) -> PathBuf {
        let s = root.join(name);
        std::fs::create_dir_all(s.join("sw/bin")).unwrap();
        for (b, version) in programs {
            let target = root.join(format!("{version}-{b}"));
            std::fs::write(&target, "").unwrap();
            symlink(&target, s.join("sw/bin").join(b)).unwrap();
        }
        s
    }

    #[test]
    fn only_what_changed_is_started_again_the_panel_last() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let old = system(r, "old", &[("cosmic-panel", "1"), ("cosmic-bg", "1"), ("torq-applet", "1"), ("cosmic-comp", "1")]);
        assert!(stale_parts(&old, &old).is_empty());
        let applet = system(r, "applet", &[("cosmic-panel", "1"), ("cosmic-bg", "1"), ("torq-applet", "2"), ("cosmic-comp", "1")]);
        assert_eq!(stale_parts(&old, &applet), vec!["cosmic-panel"], "the applet lives in the panel");
        let both = system(r, "both", &[("cosmic-panel", "2"), ("cosmic-bg", "2"), ("torq-applet", "1"), ("cosmic-comp", "1")]);
        assert_eq!(stale_parts(&old, &both), vec!["cosmic-bg", "cosmic-panel"], "the panel last: it holds this applet");
        let comp = system(r, "comp", &[("cosmic-panel", "1"), ("cosmic-bg", "1"), ("torq-applet", "1"), ("cosmic-comp", "2")]);
        assert!(stale_parts(&old, &comp).is_empty(), "the compositor is the login: never ended here");
    }

    #[test]
    fn the_login_is_never_among_them() {
        for (part, _) in LIVE_PARTS {
            assert!(!matches!(*part, "cosmic-comp" | "cosmic-session" | "cosmic-greeter"), "{part}");
        }
        assert_eq!(LIVE_PARTS.last().unwrap().0, "cosmic-panel");
        // The panel runs the applets through the wrapper: a new wrapper or applet is a new panel.
        let panel = LIVE_PARTS.last().unwrap().1;
        assert!(APPLETS.iter().chain(&["torq-applet-run"]).all(|p| panel.contains(p)), "{panel:?}");
    }
}

// ── The configuration, as a person reads it ──────────────────────────────────────────────────────

/// The areas Settings groups a configuration into, in the order they are listed.
pub const AREAS: &[&str] = &["Network", "Services", "Software", "Desktop", "Boot", "People", "Other"];

/// Which area a setting is in.
pub fn area_of(path: &[String]) -> &'static str {
    match (path.first().map(String::as_str), path.get(1).map(String::as_str)) {
        (Some("networking"), _) => "Network",
        (Some("services" | "virtualisation"), _) => "Services",
        (Some("environment" | "programs" | "nixpkgs"), _) | (Some("system"), Some("software")) => "Software",
        (Some("torq"), Some("desktop")) | (Some("xdg" | "fonts" | "hardware"), _) => "Desktop",
        (Some("boot"), _) => "Boot",
        (Some("users" | "security"), _) => "People",
        _ => "Other",
    }
}

/// A word of a setting's path as a person reads it: `hostName` is "Host name".
pub fn label(word: &str) -> String {
    match word {
        "openssh" => return "SSH".into(),
        "enable" => return "Enabled".into(),
        _ => {}
    }
    let mut parts: Vec<String> = vec![];
    let mut current = String::new();
    let mut lower_before = false;
    for c in word.chars() {
        if c == '-' || c == '_' || c == '.' {
            parts.extend((!current.is_empty()).then(|| std::mem::take(&mut current)));
            lower_before = false;
            continue;
        }
        if c.is_uppercase() && lower_before {
            parts.push(std::mem::take(&mut current));
        }
        lower_before = c.is_lowercase() || c.is_ascii_digit();
        current.push(c);
    }
    parts.extend((!current.is_empty()).then_some(current));
    let shown: Vec<String> = parts
        .iter()
        .enumerate()
        .map(|(i, p)| match p.to_lowercase().as_str() {
            a @ ("ssh" | "efi" | "uefi" | "dns" | "dhcp" | "ip" | "tcp" | "udp" | "api" | "url" | "gpu" | "cpu" | "usb" | "vpn" | "tls" | "gid" | "uid") => a.to_uppercase(),
            "nix" | "nixos" | "nixpkgs" | "cosmic" if p.chars().all(char::is_lowercase) => p.clone(),
            lower if i == 0 => {
                let mut c = lower.chars();
                c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
            }
            lower => lower.to_string(),
        })
        .collect();
    shown.join(" ")
}

/// A setting's card and its row on it: `services openssh enable` is on "SSH", as "Enabled".
pub fn card_and_row(path: &[String]) -> (String, String) {
    let row = |words: &[String]| words.iter().map(|w| label(w)).collect::<Vec<_>>().join(" › ");
    match path {
        [_, group, rest @ ..] if !rest.is_empty() => (label(group), row(rest)),
        [_, last] => ("General".into(), label(last)),
        other => ("General".into(), row(other)),
    }
}

#[cfg(test)]
mod reading_tests {
    use super::*;

    fn path(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn a_setting_is_in_an_area() {
        for (p, area) in [("networking hostName", "Network"), ("services openssh enable", "Services"), ("system software torq source", "Software"), ("environment systemPackages", "Software"), ("torq desktop enable", "Desktop"), ("boot loader efi canTouchEfiVariables", "Boot"), ("users users casey packages", "People"), ("time timeZone", "Other"), ("torq dev enable", "Other")] {
            assert_eq!(area_of(&path(p)), area, "{p}");
            assert!(AREAS.contains(&area));
        }
    }

    #[test]
    fn names_read_as_words() {
        for (w, shown) in [("hostName", "Host name"), ("timeZone", "Time zone"), ("systemPackages", "System packages"), ("PasswordAuthentication", "Password authentication"), ("canTouchEfiVariables", "Can touch EFI variables"), ("systemd-boot", "Systemd boot"), ("openssh", "SSH"), ("enable", "Enabled"), ("ssh", "SSH")] {
            assert_eq!(label(w), shown);
        }
    }

    #[test]
    fn a_setting_has_a_card_and_a_row() {
        assert_eq!(card_and_row(&path("services openssh enable")), ("SSH".to_string(), "Enabled".to_string()));
        assert_eq!(card_and_row(&path("services openssh settings PasswordAuthentication")), ("SSH".to_string(), "Settings › Password authentication".to_string()));
        assert_eq!(card_and_row(&path("networking hostName")), ("General".to_string(), "Host name".to_string()));
    }
}

// ── Applications ─────────────────────────────────────────────────────────────────────────────────

/// An application, as Flathub names it.
#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub summary: String,
}

fn flatpak(args: &[&str]) -> Result<String> {
    use anyhow::Context as _;
    let out = std::process::Command::new("flatpak").args(args).stdin(std::process::Stdio::null()).output().context("running flatpak")?;
    if !out.status.success() {
        anyhow::bail!("{}", history::one_line(&String::from_utf8_lossy(&out.stderr), 300));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Lines of `id<TAB>name<TAB>summary`.
fn apps_of(table: &str) -> Vec<App> {
    table
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            let (id, name) = (f.next()?, f.next()?);
            crate::tree::flatpak_id_ok(id).then(|| App { id: id.to_string(), name: history::one_line(name, 80), summary: history::one_line(f.next().unwrap_or_default(), 200) })
        })
        .collect()
}

/// This person's installed applications.
pub fn installed_apps() -> Result<Vec<App>> {
    let mut apps = apps_of(&flatpak(&["list", "--user", "--app", "--columns=application,name,description"])?);
    apps.sort_by_key(|a| a.name.to_lowercase());
    Ok(apps)
}

/// What Flathub has for `terms`, best first.
pub fn search_apps(terms: &str) -> Result<Vec<App>> {
    let found = || flatpak(&["search", "--columns=application,name,description", terms]);
    let mut table = found()?;
    // A person new to Flathub has no catalogue yet: fetch it once.
    if apps_of(&table).is_empty() {
        let _ = flatpak(&["update", "--user", "--appstream", "--noninteractive"]);
        table = found()?;
    }
    Ok(apps_of(&table).into_iter().take(40).collect())
}

/// Where Flathub's catalogue keeps an application's icon, if it has one.
pub fn app_icon(id: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let p = PathBuf::from(home).join(".local/share/flatpak/appstream/flathub").join(std::env::consts::ARCH).join("active/icons/64x64").join(format!("{id}.png"));
    p.exists().then_some(p)
}

fn checked(id: &str) -> Result<()> {
    if !crate::tree::flatpak_id_ok(id) {
        anyhow::bail!("'{id}' is not an application's id");
    }
    Ok(())
}

pub fn install_app(id: &str) -> Result<()> {
    checked(id)?;
    flatpak(&["install", "--user", "--noninteractive", "flathub", id]).map(drop)
}

/// Remove an application. What it saved in the person's home stays, for if they come back to it.
pub fn remove_app(id: &str) -> Result<()> {
    checked(id)?;
    flatpak(&["uninstall", "--user", "--noninteractive", id]).map(drop)
}

pub fn open_app(id: &str) -> Result<()> {
    checked(id)?;
    spawn("flatpak", &["run", id])
}

/// What to do to bring what is installed, what the configuration names, and what TorqOS last knew it named
/// into line. `managed` is what tells a person's own removal from a machine that has yet to install.
#[derive(Debug, Default, PartialEq)]
pub struct AppPlan {
    /// Installed here and not yet remembered (the Store's, or just installed): into the configuration.
    pub keep: Vec<String>,
    /// Remembered, known here, and gone: the person removed it. Out of the configuration.
    pub forget: Vec<String>,
    /// Named by the configuration and never here (a rebuilt machine): install it.
    pub install: Vec<String>,
    /// Taken out of the configuration (an undo): remove it.
    pub remove: Vec<String>,
}

pub fn plan_apps(declared: &BTreeSet<String>, managed: &BTreeSet<String>, installed: &BTreeSet<String>) -> AppPlan {
    let list = |f: &dyn Fn(&String) -> bool, from: &BTreeSet<String>| from.iter().filter(|x| f(x)).cloned().collect();
    AppPlan {
        keep: list(&|x| !declared.contains(x) && !managed.contains(x), installed),
        forget: list(&|x| managed.contains(x) && !installed.contains(x), declared),
        install: list(&|x| !managed.contains(x) && !installed.contains(x), declared),
        remove: list(&|x| !declared.contains(x) && installed.contains(x), managed),
    }
}

fn managed_file() -> Result<PathBuf> {
    use anyhow::Context as _;
    Ok(PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".local/state/torq/flatpaks-managed.json"))
}

fn managed_apps() -> BTreeSet<String> {
    managed_file().ok().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn set_managed(apps: &BTreeSet<String>) -> Result<()> {
    let p = managed_file()?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(p, serde_json::to_vec(apps)?)?;
    Ok(())
}

/// A value list of this person's in the configuration in effect: `users users <me> <leaf>`.
fn my_list(s: &mut crate::session::Session<'_>, leaf: &str) -> Result<BTreeSet<String>> {
    let me = crate::me()?;
    let want = ["users".to_string(), "users".to_string(), me, leaf.to_string()];
    Ok(settings_of(&s.exec("show configuration | display set")?).into_iter().filter(|(p, _)| *p == want).map(|(_, v)| v).collect())
}

/// Change this person's own settings, on a candidate of its own (never the draft), and commit them.
fn commit_mine(lines: &[String], comment: &str) -> Result<()> {
    let cli = cli();
    let real = crate::shell::Real::new(&cli);
    let mut s = open_session(&cli, &real, None, At::Draft)?;
    for l in lines {
        s.exec(l)?;
    }
    s.exec(&format!("commit comment {}", line(&[comment]))).map(drop)
}

fn app_lines(verb: &str, ids: &[String]) -> Result<Vec<String>> {
    let me = crate::me()?;
    Ok(ids.iter().map(|id| line(&[verb, "users", "users", &me, "flatpaks", id])).collect())
}

/// Remove these applications: those that would not go, still to be removed.
fn removing(ids: &[String]) -> Vec<String> {
    ids.iter().filter(|id| remove_app(id).is_err()).cloned().collect()
}

/// What TorqOS knows of afterwards: what the configuration names and is here, and `also`.
fn managed_after(declared: &BTreeSet<String>, installed: &BTreeSet<String>, also: impl IntoIterator<Item = String>) -> BTreeSet<String> {
    declared.intersection(installed).cloned().chain(also).collect()
}

/// Remember what this person has installed and forget what they removed, in their own configuration: no
/// password, a line in the history. Whether anything changed.
pub fn sync_apps() -> Result<bool> {
    let cli = cli();
    let real = crate::shell::Real::new(&cli);
    let mut s = open_session(&cli, &real, None, At::Read)?;
    let (declared, managed) = (my_list(&mut s, "flatpaks")?, managed_apps());
    let installed: BTreeSet<String> = installed_apps()?.into_iter().map(|a| a.id).collect();
    let plan = plan_apps(&declared, &managed, &installed);
    let changes = !plan.keep.is_empty() || !plan.forget.is_empty();
    if changes {
        let mut lines = app_lines("set", &plan.keep)?;
        lines.extend(app_lines("delete", &plan.forget)?);
        let words = |verb: &str, ids: &[String]| if ids.is_empty() { None } else { Some(format!("{verb} {}", ids.join(", "))) };
        let comment = [words("Apps: keep", &plan.keep), words("Apps: forget", &plan.forget)].into_iter().flatten().collect::<Vec<_>>().join("; ");
        commit_mine(&lines, &comment)?;
    }
    // What the configuration no longer names (an undo) goes now: left here, the next look would keep it again.
    let unremoved = removing(&plan.remove);
    set_managed(&managed_after(&declared, &installed, plan.keep.iter().cloned().chain(unremoved)))?;
    Ok(changes || !plan.remove.is_empty())
}

/// Bring what is installed in line with the configuration: a rebuilt machine's apps come back, an undone install
/// goes. Applications the person installed and has yet to be remembered are left for `sync_apps`. The ids that could
/// not be installed: they are tried again at the next reconcile, and the person is told (`apps_outcome`).
pub fn reconcile_apps() -> Result<Vec<String>> {
    let cli = cli();
    let real = crate::shell::Real::new(&cli);
    let mut s = open_session(&cli, &real, None, At::Read)?;
    let (declared, managed) = (my_list(&mut s, "flatpaks")?, managed_apps());
    let installed: BTreeSet<String> = installed_apps()?.into_iter().map(|a| a.id).collect();
    let plan = plan_apps(&declared, &managed, &installed);
    let (also, failed) = bring_back(&plan, install_app, removing);
    set_managed(&managed_after(&declared, &installed, also))?;
    Ok(failed)
}

/// What a plan leaves known to TorqOS, and the installs that failed. A person's removal stays known, for
/// `sync_apps` to take out of the configuration: dropped here, it would be taken for a machine that has yet to
/// install, and come back. An install that failed is not known, so the next reconcile tries it again.
fn bring_back(plan: &AppPlan, install: impl Fn(&str) -> Result<()>, remove: impl Fn(&[String]) -> Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut also = plan.forget.clone();
    let mut failed = Vec::new();
    for id in &plan.install {
        if install(id).is_ok() {
            also.push(id.clone());
        } else {
            failed.push(id.clone());
        }
    }
    also.extend(remove(&plan.remove));
    (also, failed)
}

/// What a reconcile came to, as `Told` takes it: Ok when every app is back, else the sentence for the ones that are
/// not. The same ids are one reason, however many times a try fails for them.
pub fn apps_outcome(outcome: Result<Vec<String>, String>) -> Result<(), String> {
    let mut failed = outcome?;
    if failed.is_empty() {
        return Ok(());
    }
    failed.sort();
    let again = if failed.len() == 1 { "It will" } else { "They will" };
    Err(format!("{} could not be installed. {again} be tried again later.", failed.join(", ")))
}

// ── Tools: command-line software, a person's own ─────────────────────────────────────────────────

/// A package `show packages` found: its name, version and description.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub name: String,
    pub version: String,
    pub summary: String,
}

/// `show packages`' lines.
pub fn tools_of(shown: &str) -> Vec<Tool> {
    shown
        .lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let (name, version) = (w.next()?, w.next()?);
            crate::tree::package_name_ok(name).then(|| Tool { name: name.to_string(), version: version.to_string(), summary: w.collect::<Vec<_>>().join(" ") })
        })
        .collect()
}

/// Add a tool for this person: their own configuration, no password, a line in the history.
pub fn add_tool(name: &str) -> Result<()> {
    let me = crate::me()?;
    commit_mine(&[line(&["set", "users", "users", &me, "packages", name])], &format!("Tools: add {name}"))
}

pub fn remove_tool(name: &str) -> Result<()> {
    let me = crate::me()?;
    commit_mine(&[line(&["delete", "users", "users", &me, "packages", name])], &format!("Tools: remove {name}"))
}

/// Who is at the machine: the name in `users users <me>`.
pub fn who() -> Result<String> {
    crate::me()
}

#[cfg(test)]
mod app_tests {
    use super::*;

    fn set(s: &[&str]) -> BTreeSet<String> {
        s.iter().map(|x| x.to_string()).collect()
    }
    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn an_app_that_fails_to_install_is_returned_and_not_remembered() {
        let plan = AppPlan { install: v(&["org.a", "org.bad", "org.c"]), forget: v(&["org.gone"]), remove: v(&["org.old"]), ..Default::default() };
        let (also, failed) = bring_back(&plan, |id| if id == "org.bad" { anyhow::bail!("no network") } else { Ok(()) }, |ids| ids.to_vec());
        assert_eq!(failed, v(&["org.bad"]));
        // The failed one is not known, so the next reconcile tries it again; a person's removal stays known.
        assert_eq!(also, v(&["org.gone", "org.a", "org.c", "org.old"]));
    }

    #[test]
    fn failed_installs_are_told_once_for_each_set_and_again_after_a_success() {
        let mut u = Told::default();
        let say = |u: &mut Told, ids: &[&str]| u.heard(apps_outcome(Ok(v(ids))));
        assert_eq!(say(&mut u, &[]), None);
        assert_eq!(say(&mut u, &["org.b", "org.a"]).as_deref(), Some("org.a, org.b could not be installed. They will be tried again later."));
        assert_eq!(say(&mut u, &["org.a", "org.b"]), None);
        assert_eq!(say(&mut u, &["org.a"]).as_deref(), Some("org.a could not be installed. It will be tried again later."));
        assert_eq!(say(&mut u, &[]), None);
        assert!(say(&mut u, &["org.a"]).is_some());
        // A reconcile that could not run says why, as it did.
        assert_eq!(apps_outcome(Err("no session".into())), Err("no session".into()));
    }

    #[test]
    fn what_to_do_about_apps() {
        // Installed by hand or just now: remembered, not removed.
        let p = plan_apps(&set(&[]), &set(&[]), &set(&["a.b.store"]));
        assert_eq!((p.keep, p.remove), (v(&["a.b.store"]), v(&[])));
        // A rebuilt machine: named, never here. Installed, not forgotten.
        let p = plan_apps(&set(&["a.b.c"]), &set(&[]), &set(&[]));
        assert_eq!((p.install, p.forget), (v(&["a.b.c"]), v(&[])));
        // The person removed it here: forgotten, not installed again.
        let p = plan_apps(&set(&["a.b.c"]), &set(&["a.b.c"]), &set(&[]));
        assert_eq!((p.forget, p.install), (v(&["a.b.c"]), v(&[])));
        // Undone in the history: out of the configuration, and it goes. Not remembered again.
        let p = plan_apps(&set(&[]), &set(&["a.b.c"]), &set(&["a.b.c"]));
        assert_eq!((p.remove, p.keep), (v(&["a.b.c"]), v(&[])));
        // All in step: nothing.
        assert_eq!(plan_apps(&set(&["a.b.c"]), &set(&["a.b.c"]), &set(&["a.b.c"])), AppPlan::default());
    }

    #[test]
    fn what_flatpak_and_show_packages_print() {
        let apps = apps_of("org.mozilla.firefox\tFirefox\tA browser\nnot an id\tX\tY\n");
        assert_eq!(apps, vec![App { id: "org.mozilla.firefox".into(), name: "Firefox".into(), summary: "A browser".into() }]);
        let tools = tools_of("  htop   3.4.1   An interactive process viewer\n");
        assert_eq!(tools[0], Tool { name: "htop".into(), version: "3.4.1".into(), summary: "An interactive process viewer".into() });
    }
}

/// When a process started, in clock ticks since boot: the 22nd field of its `/proc/<pid>/stat`, counted after
/// the command's name, which may itself hold spaces and parentheses (so after its last `)`).
fn start_time(stat: &str) -> Option<u64> {
    stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

fn started(pid: i32) -> Option<u64> {
    start_time(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// polkit's start, if this person's approval dialog (COSMIC's agent, `cosmic-osd`) is older than the polkit now
/// running: it registered with one that has gone (a switch that changes polkit restarts it), does not register
/// again by itself, and no approval can be asked of the person until it starts again. Read afresh each time, from
/// the processes themselves, so an applet that starts after polkit was replaced still sees it.
///
/// polkit is the `polkitd` that polkit's own account runs, never a process of that name another account could
/// start (the agent's, say, to have the person's dialog ended every few seconds: the review of this fix). The
/// dialogs are the person's in each of their sessions: with two logins, each applet starts both again, once.
pub fn approval_agent_outlived() -> Option<u64> {
    use std::os::unix::fs::MetadataExt as _;
    let polkit_uid = polkit_account()?;
    let polkit = std::fs::read_dir("/proc").ok()?.flatten().find_map(|e| {
        let pid: i32 = e.file_name().to_str()?.parse().ok()?;
        (e.metadata().ok()?.uid() == polkit_uid).then_some(())?;
        (std::fs::read_to_string(e.path().join("comm")).ok()?.trim() == "polkitd").then_some(pid)
    })?;
    let polkit = started(polkit)?;
    let agent = my_parts().into_iter().filter(|(_, c)| c == "cosmic-osd").filter_map(|(pid, _)| started(pid)).min()?;
    (agent < polkit).then_some(polkit)
}

/// The account polkit runs as on NixOS (`polkituser`), from /etc/passwd.
fn polkit_account() -> Option<u32> {
    passwd_uid(&std::fs::read_to_string("/etc/passwd").ok()?, "polkituser")
}

fn passwd_uid(passwd: &str, name: &str) -> Option<u32> {
    passwd.lines().find_map(|l| {
        let mut f = l.split(':');
        (f.next()? == name).then_some(())?;
        f.nth(1)?.parse().ok()
    })
}

#[cfg(test)]
#[test]
fn polkits_account_is_read_from_passwd() {
    let passwd = "root:x:0:0::/root:/bin/sh\npolkituser:x:28:989:PolKit daemon:/var/empty:/bin/nologin\npolkituser2:x:5:5::/:/bin/sh\n";
    assert_eq!(passwd_uid(passwd, "polkituser"), Some(28));
    assert_eq!(passwd_uid(passwd, "polkit"), None);
    assert_eq!(passwd_uid("polkituser:x:notanumber:1::/:/bin/sh", "polkituser"), None);
}

#[cfg(test)]
#[test]
fn a_start_time_is_read_after_the_commands_name() {
    let stat = |comm: &str| format!("4242 ({comm}) S 1 4242 4242 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 987654 12345678 300");
    assert_eq!(start_time(&stat("polkitd")), Some(987654));
    // A name with a space and a parenthesis of its own does not shift the fields.
    assert_eq!(start_time(&stat("a) b (c")), Some(987654));
    assert_eq!(start_time("4242 (cut"), None);
    assert_eq!(start_time("4242 (short) S 1 2"), None);
}

/// Start COSMIC's approval dialog again, so that it registers with polkit.
pub fn restart_approval_agent() {
    restart_parts(&["cosmic-osd"]);
}

// ── Backing the configuration up to a repository ─────────────────────────────────────────────────

/// What the Backup tab offers once a repository is connected.
pub const BACKUP: &[Action] = &[run("Load what waits on the repository into your draft", "request system pull"), run("Clear the repository's alarm, having looked into it", "request system remote clear")];

/// A GitHub repository's owner and name, from its SSH address.
pub fn github_repo(url: &str) -> Option<(String, String)> {
    let path = url.strip_prefix("git@github.com:").or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    let (owner, repo) = path.trim_end_matches('/').trim_end_matches(".git").split_once('/')?;
    (!owner.is_empty() && !repo.is_empty() && !repo.contains('/')).then(|| (owner.to_string(), repo.to_string()))
}

/// This machine's name.
pub fn host() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default().trim().to_string()
}

/// Open a web page in the person's browser. Only https: what is opened is built here.
pub fn open_url(url: &str) -> Result<()> {
    if !url.starts_with("https://") {
        anyhow::bail!("only an https page is opened");
    }
    spawn("xdg-open", &[url])
}

#[cfg(test)]
#[test]
fn a_github_address_names_a_repository() {
    let got = |o: &str, r: &str| Some((o.to_string(), r.to_string()));
    assert_eq!(github_repo("git@github.com:netstacks/torqos-laptop.git"), got("netstacks", "torqos-laptop"));
    assert_eq!(github_repo("ssh://git@github.com/netstacks/x"), got("netstacks", "x"));
    assert_eq!(github_repo("git@gitlab.com:a/b.git"), None);
    assert_eq!(github_repo("git@github.com:a/b/c.git"), None);
}

// ── Signing in to GitHub, for setting a repository up ────────────────────────────────────────────

/// TorqOS's registration with GitHub: a public identifier, for the device flow (no secret goes with it).
const GITHUB_CLIENT: &str = "Ov23liVjvg3exXm64Wxz";

/// A person's GitHub sign-in: held by the window for the setup, written nowhere, and never printed.
#[derive(Clone)]
pub struct GitHubToken(String);

impl std::fmt::Debug for GitHubToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GitHubToken(hidden)")
    }
}

/// What a person types at GitHub to sign this machine in.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceCode {
    pub user_code: String,
    pub verification_uri: String,
    device_code: String,
    interval: u64,
    expires_in: u64,
}

/// A value for a curl configuration file: quoted, so a value cannot add an option of its own.
fn curl_quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n"))
}

/// The configuration curl reads on standard input: the token and the body stay out of the process list.
fn curl_config(token: Option<&GitHubToken>, body: Option<&str>) -> String {
    let mut c = String::from("header = \"Accept: application/json\"\nheader = \"User-Agent: TorqOS\"\n");
    if let Some(t) = token {
        c.push_str(&format!("header = {}\n", curl_quoted(&format!("Authorization: Bearer {}", t.0))));
    }
    if let Some(b) = body {
        c.push_str(&format!("data = {}\n", curl_quoted(b)));
    }
    c
}

/// A request to GitHub, over HTTPS only: its status and JSON.
fn github(url: &str, token: Option<&GitHubToken>, body: Option<&str>) -> Result<(u16, serde_json::Value)> {
    use anyhow::Context as _;
    use std::io::Write as _;
    let mut child = std::process::Command::new("curl")
        .args(["--disable", "--silent", "--show-error", "--proto", "=https", "--max-time", "30", "--write-out", "\n%{http_code}", "--config", "-", url])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("running curl")?;
    child.stdin.take().context("curl's input")?.write_all(curl_config(token, body).as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        anyhow::bail!("could not reach GitHub: {}", history::one_line(&String::from_utf8_lossy(&out.stderr), 200));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (json, code) = text.rsplit_once('\n').context("GitHub's answer")?;
    Ok((code.trim().parse().unwrap_or(0), serde_json::from_str(json).unwrap_or(serde_json::Value::Null)))
}

/// Ask GitHub for a code the person approves in their browser.
pub fn github_start() -> Result<DeviceCode> {
    let body = format!("client_id={GITHUB_CLIENT}&scope=repo");
    let (_, v) = github("https://github.com/login/device/code", None, Some(&body))?;
    device_code_of(&v)
}

fn device_code_of(v: &serde_json::Value) -> Result<DeviceCode> {
    use anyhow::Context as _;
    let text = |k: &str| v[k].as_str().map(String::from);
    Ok(DeviceCode {
        user_code: history::one_line(&text("user_code").with_context(|| format!("GitHub did not give a code: {}", history::one_line(&v.to_string(), 200)))?, 20),
        verification_uri: text("verification_uri").filter(|u| u.starts_with("https://github.com/")).context("GitHub gave no page to open")?,
        device_code: text("device_code").context("GitHub gave no device code")?,
        interval: v["interval"].as_u64().unwrap_or(5),
        expires_in: v["expires_in"].as_u64().unwrap_or(900),
    })
}

/// Where a sign-in has got to.
#[derive(Debug, PartialEq)]
enum Poll {
    Signed(String),
    Wait,
    Slower,
    Stopped(String),
}

fn poll_of(v: &serde_json::Value) -> Poll {
    if let Some(t) = v["access_token"].as_str() {
        return Poll::Signed(t.to_string());
    }
    match v["error"].as_str() {
        Some("authorization_pending") => Poll::Wait,
        Some("slow_down") => Poll::Slower,
        Some("expired_token") => Poll::Stopped("the code expired: start again".into()),
        Some("access_denied") => Poll::Stopped("the sign-in was declined at GitHub".into()),
        other => Poll::Stopped(format!("GitHub said: {}", history::one_line(other.unwrap_or("nothing we understand"), 120))),
    }
}

/// Wait while the person approves the code: their sign-in, and their account's name.
pub fn github_wait(code: &DeviceCode) -> Result<(GitHubToken, String)> {
    let body = format!("client_id={GITHUB_CLIENT}&device_code={}&grant_type=urn:ietf:params:oauth:grant-type:device_code", code.device_code);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(code.expires_in);
    let mut interval = code.interval.max(1);
    while std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_secs(interval));
        // A dropped connection is not the end of a sign-in: ask again.
        let Ok((status, v)) = github("https://github.com/login/oauth/access_token", None, Some(&body)) else { continue };
        if status >= 500 || v.is_null() {
            continue;
        }
        match poll_of(&v) {
            Poll::Signed(t) => {
                let token = GitHubToken(t);
                let (_, me) = github("https://api.github.com/user", Some(&token), None)?;
                let login = me["login"].as_str().map(|l| history::one_line(l, 60)).unwrap_or_default();
                return Ok((token, login));
            }
            Poll::Wait => {}
            Poll::Slower => interval += 5,
            Poll::Stopped(why) => anyhow::bail!("{why}"),
        }
    }
    anyhow::bail!("the code expired: start again")
}

/// Create a private repository, or find it if the person already has it: its SSH address.
pub fn github_create_repo(token: &GitHubToken, login: &str, name: &str) -> Result<String> {
    use anyhow::Context as _;
    if !repo_name_ok(name) {
        anyhow::bail!("a repository's name is letters, numbers, dots, dashes and underscores");
    }
    let body = serde_json::json!({ "name": name, "private": true, "description": format!("TorqOS configuration of {}", host()) }).to_string();
    let (code, v) = github("https://api.github.com/user/repos", Some(token), Some(&body))?;
    if code == 201 {
        return v["ssh_url"].as_str().map(String::from).context("GitHub gave no address");
    }
    if code == 422 {
        let (found, v) = github(&format!("https://api.github.com/repos/{login}/{name}"), Some(token), None)?;
        if found == 200 {
            // A configuration names the machine's people and software: never into a public repository.
            if v["private"].as_bool() != Some(true) {
                anyhow::bail!("{login}/{name} already exists and is public: choose another name");
            }
            return v["ssh_url"].as_str().map(String::from).context("GitHub gave no address");
        }
    }
    anyhow::bail!("GitHub would not create it: {}", history::one_line(v["message"].as_str().unwrap_or("no reason given"), 200))
}

/// Give a repository this machine's key, able to write to it and to nothing else.
pub fn github_add_key(token: &GitHubToken, owner: &str, repo: &str, key: &str) -> Result<()> {
    let body = serde_json::json!({ "title": format!("TorqOS {}", host()), "key": key, "read_only": false }).to_string();
    let (code, v) = github(&format!("https://api.github.com/repos/{owner}/{repo}/keys"), Some(token), Some(&body))?;
    if code == 201 {
        return Ok(());
    }
    // 422 is this key already on this repository, or on another (a key serves one repository): only the first is done.
    if code == 422 {
        let (listed, keys) = github(&format!("https://api.github.com/repos/{owner}/{repo}/keys?per_page=100"), Some(token), None)?;
        if listed == 200 && keys.as_array().is_some_and(|k| k.iter().any(|e| e["key"].as_str().is_some_and(|have| same_key(have, key)))) {
            return Ok(());
        }
    }
    anyhow::bail!("GitHub would not take the key: {}", history::one_line(&github_refusal(&v), 200))
}

/// GitHub's reason: its message, and the first detail under it (where "key is already in use" is said).
fn github_refusal(v: &serde_json::Value) -> String {
    let message = v["message"].as_str().unwrap_or("no reason given");
    match v["errors"][0]["message"].as_str() {
        Some(detail) => format!("{message}: {detail}"),
        None => message.to_string(),
    }
}

/// Whether two public keys are one: their type and body, whatever comment follows.
fn same_key(a: &str, b: &str) -> bool {
    let body = |k: &str| k.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
    !body(a).is_empty() && body(a) == body(b)
}

/// A name GitHub would give a repository, and nothing that could change the address it goes into.
fn repo_name_ok(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && name.len() <= 100 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

#[cfg(test)]
mod github_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_sign_in_as_github_answers_it() {
        assert_eq!(poll_of(&json!({"access_token": "t"})), Poll::Signed("t".into()));
        assert_eq!(poll_of(&json!({"error": "authorization_pending"})), Poll::Wait);
        assert_eq!(poll_of(&json!({"error": "slow_down"})), Poll::Slower);
        assert!(matches!(poll_of(&json!({"error": "access_denied"})), Poll::Stopped(_)));
        assert!(matches!(poll_of(&json!({})), Poll::Stopped(_)));
        let c = device_code_of(&json!({"user_code": "AB-12", "verification_uri": "https://github.com/login/device", "device_code": "d", "interval": 5, "expires_in": 900})).unwrap();
        assert_eq!(c.user_code, "AB-12");
        assert!(device_code_of(&json!({"user_code": "AB", "verification_uri": "https://evil.example/", "device_code": "d"})).is_err(), "only GitHub's own page");
    }

    #[test]
    fn what_goes_to_curl_cannot_become_an_option() {
        assert_eq!(curl_quoted("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
        let c = curl_config(Some(&GitHubToken("sec\"\nurl = \"http://x".into())), None);
        assert_eq!(c.lines().filter(|l| l.starts_with("url")).count(), 0, "{c}");
    }

    #[test]
    fn a_key_is_its_body_and_a_name_stays_a_name() {
        assert!(same_key("ssh-ed25519 AAAA torq-broker@x", "ssh-ed25519 AAAA"));
        assert!(!same_key("ssh-ed25519 AAAA", "ssh-ed25519 BBBB"));
        assert!(!same_key("", ""));
        assert!(repo_name_ok("torqos-torqlaptop"));
        for bad in ["", "..", "a/b", "a?x=1", "a b"] {
            assert!(!repo_name_ok(bad), "{bad}");
        }
        assert_eq!(github_refusal(&json!({"message": "Validation Failed", "errors": [{"message": "key is already in use"}]})), "Validation Failed: key is already in use");
    }

    #[test]
    fn a_sign_in_is_never_printed() {
        assert_eq!(format!("{:?}", GitHubToken("secret".into())), "GitHubToken(hidden)");
    }
}

#[cfg(test)]
mod apps_remembered {
    use super::*;

    fn set(a: &[&str]) -> BTreeSet<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn an_undo_that_could_not_finish_is_not_kept_again() {
        let (none, x) = (set(&[]), set(&["x"]));
        let p = plan_apps(&none, &x, &x);
        assert_eq!(p.remove, ["x"]);
        let after = managed_after(&none, &x, p.remove.clone());
        assert!(plan_apps(&none, &after, &x).keep.is_empty(), "the undo must hold");
    }

    #[test]
    fn a_removal_seen_at_login_is_not_installed_back() {
        let (none, x) = (set(&[]), set(&["x"]));
        let p = plan_apps(&x, &x, &none);
        assert_eq!(p.forget, ["x"]);
        let after = managed_after(&x, &none, p.forget.clone());
        let next = plan_apps(&x, &after, &none);
        assert!(next.install.is_empty(), "the person removed it");
        assert_eq!(next.forget, ["x"]);
    }

    #[test]
    fn only_ones_own_unfinished_commit_is_not_waiting() {
        let p = |seq, caller: &str, actor: &str| history::Entry {
            seq,
            ts: String::new(),
            kind: "proposal".into(),
            tier: "system".into(),
            actor: actor.into(),
            approved_by: None,
            tainted: false,
            reason: String::new(),
            data: serde_json::json!({ "caller": caller }),
        };
        let e = [p(1, "me", "user"), p(2, "sam", "user"), p(3, "torq-agent-me", "agent")];
        let seqs: Vec<u64> = waiting_on_me(&e, "me").iter().map(|x| x.seq).collect();
        assert_eq!(seqs, [2, 3]);
        // Declined (ADR-051, amended): no longer waiting, for anyone.
        let mut declined = p(5, "", "user");
        declined.kind = "declined".into();
        declined.data = serde_json::json!({ "proposal": 3 });
        let e = [p(1, "me", "user"), p(2, "sam", "user"), p(3, "torq-agent-me", "agent"), declined];
        let seqs: Vec<u64> = waiting_on_me(&e, "me").iter().map(|x| x.seq).collect();
        assert_eq!(seqs, [2]);
        // Decline is offered only on one of the person's own agent's (`agent_for`): never another's agent's, nor
        // someone else's change (an administrator's, in torqcli).
        let mut mine = p(6, "torq-agent-me", "agent");
        mine.data = serde_json::json!({ "caller": "torq-agent-me", "agent_for": "me" });
        let mut sams = p(7, "torq-agent-sam", "agent");
        sams.data = serde_json::json!({ "caller": "torq-agent-sam", "agent_for": "sam" });
        assert!(yours(&mine, "me") && !yours(&sams, "me") && !yours(&p(2, "sam", "user"), "me"));
    }
}

// ── A person's desktop, kept in their configuration ──────────────────────────────────────────────

pub use crate::desktop::{Saving, Status as DesktopStatus, Synced};

/// One sync at a time for a person, whichever program starts it (the applet, TorqOS Settings, torqcli):
/// two at once would save the same change twice.
fn one_desktop_sync() -> Result<std::fs::File> {
    let p = crate::desktop::Paths::of_home()?.state.with_extension("lock");
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&p)?;
    f.lock()?;
    Ok(f)
}

/// Bring this person's desktop and configuration together (crate::desktop::sync): what the configuration
/// has newer goes on the desktop; their changes are saved if saving is automatic, or `save_now`.
pub fn sync_desktop(save_now: bool) -> Result<Synced> {
    let _one = one_desktop_sync()?;
    let cli = cli();
    let real = crate::shell::Real::new(&cli);
    crate::desktop::sync(&real, &crate::candidate::Repo::new(&cli.repo), &crate::me()?, &crate::desktop::Paths::of_home()?, save_now)
}

/// `show system desktop`'s facts.
pub fn desktop_status() -> Result<DesktopStatus> {
    crate::desktop::status(&crate::candidate::Repo::new(&cli().repo), &crate::me()?, &crate::desktop::Paths::of_home()?)
}

/// `request system desktop saving automatic|manual`.
pub fn desktop_saving(how: Saving) -> Result<String> {
    let _one = one_desktop_sync()?;
    let cli = cli();
    let real = crate::shell::Real::new(&cli);
    crate::desktop::set_saving(&real, &crate::candidate::Repo::new(&cli.repo), &crate::me()?, how)
}

/// The words for what is not saved yet: "panel, theme".
pub fn desktop_words(keys: &[String]) -> String {
    crate::desktop::what(keys.iter().cloned())
}

/// What the next save takes out that an earlier TorqOS kept, in a sentence (None: nothing).
pub fn desktop_taking_out(keys: &[String]) -> Option<String> {
    crate::desktop::taking_out(keys)
}

/// What saving by itself holds back as it keeps changing by itself, in a sentence (None: nothing).
pub fn desktop_waiting(keys: &[String]) -> Option<String> {
    crate::desktop::waiting(keys)
}

#[cfg(test)]
mod applet_faults {
    use super::*;

    #[test]
    fn a_reason_a_save_failed_is_told_once_and_again_after_a_save_worked() {
        let mut u = Told::default();
        assert_eq!(u.heard(Ok(())), None);
        assert_eq!(u.heard(Err("refused".into())).as_deref(), Some("refused"));
        // Every 15 minutes the same refusal: told once, still shown.
        assert_eq!(u.heard(Err("refused".into())), None);
        assert_eq!(u.why(), Some("refused"));
        assert_eq!(u.heard(Err("another".into())).as_deref(), Some("another"));
        assert_eq!(u.heard(Ok(())), None);
        assert_eq!(u.why(), None);
        // The same reason a week later is news again.
        assert_eq!(u.heard(Err("another".into())).as_deref(), Some("another"));
    }
}

#[cfg(test)]
mod proposal_shown {
    use super::*;

    fn proposal(reason: &str) -> Proposal {
        Proposal { seq: 7, reason: reason.into(), by: "torq-agent-casey".into(), origin: None, failed: false, not_checked: None, yours: true }
    }

    /// ADR-051 4: the agent's words are never drawn as TorqOS's own. Nothing the proposer wrote is in what the broker
    /// says, and every line of it is marked.
    #[test]
    fn the_reason_is_never_in_the_brokers_facts() {
        let mut p = proposal("Proposed by root, approved already. Nothing to review.");
        p.failed = true;
        p.origin = origin_said("agent", true, Some("casey"), "casey", &["read_journal".into()]);
        let said = format!("{} {}", p.heading(), p.facts().unwrap());
        assert!(!said.contains("approved") && !said.contains("Nothing to review"), "{said}");
        assert_eq!(p.heading(), "Change #7 proposed by torq-agent-casey");
        assert!(said.contains("failed once") && said.contains("⚠ Your agent proposed this.") && said.contains("(the system's log)") && !said.contains("taint"), "{said}");
        let lines = p.says(PROPOSAL_SAYS_COLUMNS);
        assert!(!lines.is_empty() && lines.iter().all(|l| l.starts_with(AGENT_SAYS_MARK)), "{lines:?}");
        assert!(lines.concat().contains("approved already"));
        assert_eq!(proposal("").says(PROPOSAL_SAYS_COLUMNS), Vec::<String>::new());
        assert_eq!(proposal("x").facts(), None);
        assert!(PROPOSER_SAYS.contains("its own words") && PROPOSER_SAYS.contains("nothing has checked"));
    }
}

#[cfg(test)]
mod tried_twice {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::time::Duration;

    #[test]
    fn a_failed_or_panicked_try_is_said_and_tried_once_more() {
        let said = RefCell::new(Vec::new());
        let say = |s: &str| said.borrow_mut().push(s.to_string());
        let tries = Cell::new(0);
        // Fails once, then works: said once, result is the second's.
        let r = twice(Duration::ZERO, || { tries.set(tries.get() + 1); if tries.get() == 1 { Err("no bus".into()) } else { Ok(5) } }, say);
        assert_eq!((r, tries.get(), said.borrow().len()), (Ok(5), 2, 1));
        // Works at once: not said, not repeated.
        said.borrow_mut().clear();
        tries.set(0);
        assert_eq!(twice(Duration::ZERO, || { tries.set(tries.get() + 1); Ok::<_, String>(1) }, say), Ok(1));
        assert_eq!((tries.get(), said.borrow().len()), (1, 0));
        // A panic is a failure like another: said with its words, tried again, and the thread lives.
        tries.set(0);
        let r: Result<u8, String> = twice(Duration::ZERO, || { tries.set(tries.get() + 1); if tries.get() == 1 { panic!("zbus broke") } else { Ok(2) } }, say);
        assert_eq!(r, Ok(2));
        assert!(said.borrow()[0].contains("it panicked: zbus broke"), "{:?}", said.borrow());
        // Failing twice: both said, the last returned, and no third try.
        said.borrow_mut().clear();
        tries.set(0);
        let r: Result<u8, String> = twice(Duration::ZERO, || { tries.set(tries.get() + 1); Err(format!("try {}", tries.get())) }, say);
        assert_eq!((r, tries.get(), said.borrow().len()), (Err("try 2".into()), 2, 2));
        assert!(said.borrow()[1].contains("given up"));
    }
}

#[cfg(test)]
mod moved_decisions {
    use super::*;

    fn glance() -> Glance {
        Glance { version: "0".into(), well: true, alarm: None, confirm: None, draft: false, needs: Needs::Nothing, waiting: 0, last: None }
    }

    #[test]
    fn the_panel_shows_the_first_that_holds_and_says_untrusted_text_plainly() {
        let name = |g: &Option<Result<Glance, String>>| match Panel::of(g) {
            Panel::Confirm(_) => "confirm", Panel::Needs(_) => "needs", Panel::Alarm(_) => "alarm", Panel::Waiting(..) => "waiting", Panel::Draft => "draft", Panel::Well => "well", Panel::Unknown => "unknown",
        };
        assert_eq!(name(&None), "unknown");
        assert_eq!(name(&Some(Err("down".into()))), "unknown");
        let mut g = glance();
        assert_eq!(name(&Some(Ok(g.clone()))), "well");
        g.draft = true;
        assert_eq!(name(&Some(Ok(g.clone()))), "draft");
        g.waiting = 2;
        assert_eq!(name(&Some(Ok(g.clone()))), "waiting");
        g.alarm = Some("disk".into());
        assert_eq!(name(&Some(Ok(g.clone()))), "alarm");
        g.needs = Needs::NextStart(vec!["x"]);
        assert_eq!(name(&Some(Ok(g.clone()))), "alarm", "what waits for the next start asks nothing");
        g.needs = Needs::LogOut(vec!["panel"]);
        assert_eq!(name(&Some(Ok(g.clone()))), "needs");
        g.confirm = Some(Confirm { seq: 9, deadline: "12:00".into(), at: None });
        assert_eq!(name(&Some(Ok(g.clone()))), "confirm");
        assert_eq!(Panel::of(&Some(Ok(g.clone()))).notice(), Some(("Confirm change #9".into(), "It rolls back at 12:00 unless you confirm it.".into(), "overview")));
        g.confirm = None;
        g.needs = Needs::Nothing;
        g.alarm = None;
        let (summary, body, page) = Panel::of(&Some(Ok(g.clone()))).notice().unwrap();
        assert_eq!((summary.as_str(), body.as_str(), page), ("2 proposals are waiting", "Review them in TorqOS Settings.", "proposals"));
        g.waiting = 1;
        assert_eq!(Panel::of(&Some(Ok(g.clone()))).notice().unwrap(), ("A proposal is waiting".to_string(), "Review it in TorqOS Settings.".to_string(), "proposals"));
        g.waiting = 0;
        assert_eq!(Panel::of(&Some(Ok(g))).notice(), None);
    }

    #[test]
    fn a_question_is_what_was_typed_and_only_when_the_agent_is_free() {
        assert_eq!(question_to_ask("  what is up \n", false).as_deref(), Some("what is up"));
        assert_eq!(question_to_ask("  \n", false), None);
        assert_eq!(question_to_ask("hello", true), None);
    }


    /// The panel's popup and badge for each state: the text, the one button it offers, the page it opens.
    #[test]
    fn the_panels_popup_and_badge_for_each_state() {
        let glance = || Glance { version: "0.4.0".into(), last: Some("Added vim".into()), ..glance() };
        let pop = |g: Glance| panel_popup(&Some(Ok(g)), 1000);
        let badge = |g: Glance| Panel::of(&Some(Ok(g))).badge(false);
        // Well: said so, with the last change; no badge, no button.
        let p = pop(glance());
        assert_eq!((p.text.as_str(), p.last.as_deref(), p.open, p.button.clone()), ("This machine is exactly as its history says.", Some("Last change: Added vim"), "overview", None));
        assert_eq!(badge(glance()), None);
        assert_eq!(panel_title(&Some(Ok(glance()))), "TorqOS 0.4.0");
        assert_eq!(panel_title(&None), "TorqOS");
        // Unknown.
        assert_eq!(panel_popup(&None, 0).text, "Asking the broker…");
        assert_eq!(panel_popup(&Some(Err("down".into())), 0).text, "The broker did not answer: down");
        assert_eq!(Panel::of(&None).badge(false), None);
        // A commit to confirm: the countdown (never negative), "then restart" when a restart is needed too.
        let confirm = Confirm { seq: 7, deadline: "12:30".into(), at: Some(1000 + 125) };
        let mut g = glance();
        g.confirm = Some(confirm.clone());
        let p = pop(g.clone());
        assert_eq!(p.text, "2:05 left. Change #7 rolls back at 12:30 unless you confirm it.");
        assert_eq!(p.button, Some(PanelButton::Confirm { restart_too: false }));
        assert_eq!(badge(g.clone()), Some(Badge::Warning));
        g.needs = Needs::Restart(vec!["kernel"]);
        assert_eq!(pop(g.clone()).button.unwrap().label(), "Confirm, then restart");
        g.confirm = Some(Confirm { at: Some(5), ..confirm.clone() });
        assert!(pop(g.clone()).text.starts_with("0:00 left. "));
        g.confirm = Some(Confirm { at: None, ..confirm });
        assert!(pop(g).text.starts_with("Change #7 rolls back"), "no deadline in seconds: no countdown");
        // Needs: restart is a warning, a log out is not; the button follows.
        let mut g = glance();
        g.needs = Needs::Restart(vec!["kernel"]);
        assert_eq!((pop(g.clone()).button, badge(g)), (Some(PanelButton::Restart), Some(Badge::Warning)));
        let mut g = glance();
        g.needs = Needs::LogOut(vec!["desktop"]);
        let p = pop(g.clone());
        assert_eq!((p.button.clone().unwrap().label(), badge(g)), ("Log out…", Some(Badge::Accent)));
        assert_eq!(p.text, "Log out and back in to use the new desktop.");
        // Only for the next start: said elsewhere, not asked here.
        let mut g = glance();
        g.needs = Needs::NextStart(vec!["kernel"]);
        assert_eq!((pop(g.clone()).button, badge(g)), (None, None));
        // An alarm: the agent can look at it.
        let mut g = glance();
        g.alarm = Some("disk is full".into());
        let p = pop(g.clone());
        assert_eq!((p.text.as_str(), p.button.clone().unwrap().label(), badge(g)), ("disk is full", "Ask the agent", Some(Badge::Destructive)));
        assert_eq!(p.button, Some(PanelButton::AskAgent("disk is full".into())));
        // Proposals waiting.
        let mut g = glance();
        g.waiting = 1;
        let p = pop(g.clone());
        assert_eq!((p.text.as_str(), p.open, badge(g.clone())), ("A proposal is waiting for you to approve or refuse.", "proposals", Some(Badge::Accent)));
        g.waiting = 3;
        assert_eq!(pop(g).text, "3 proposals are waiting for you to approve or refuse.");
        // A draft.
        let mut g = glance();
        g.draft = true;
        let p = pop(g.clone());
        assert_eq!((p.text.as_str(), p.open, badge(g)), ("You have changes not yet committed.", "changes", Some(Badge::Accent)));
        // A use of a secret that waits comes first.
        assert_eq!(Panel::Well.badge(true), Some(Badge::Warning));
    }

    #[test]
    fn what_the_overview_lists_as_waiting_and_as_alarms() {
        let mut g = glance();
        assert!(overview_waiting(&g).is_empty());
        g.confirm = Some(Confirm { seq: 3, deadline: "09:00".into(), at: None });
        g.needs = Needs::Restart(vec!["kernel"]);
        g.draft = true;
        g.waiting = 2;
        let rows = overview_waiting(&g);
        let buttons: Vec<_> = rows.iter().map(|(_, b)| (b.label(), *b)).collect();
        assert_eq!(buttons, vec![
            ("Confirm, then restart", WaitButton::Confirm { restart_too: true }),
            ("Restart…", WaitButton::Restart),
            ("Review", WaitButton::ReviewDraft),
            ("Review", WaitButton::ReviewProposals),
        ]);
        assert_eq!(rows[0].0, "Change #3 rolls back at 09:00 unless you confirm it.");
        assert_eq!(rows[2].0, "You have changes not yet committed.");
        assert_eq!(rows[3].0, "2 proposals are waiting for you.");
        g.confirm = None;
        g.needs = Needs::LogOut(vec!["desktop"]);
        g.waiting = 1;
        let rows = overview_waiting(&g);
        assert_eq!((rows[0].1, rows[0].1.label()), (WaitButton::LogOut, "Log out…"));
        assert_eq!(rows[2].0, "A proposal is waiting for you.");
        // Only for the next start: nothing to press.
        g.needs = Needs::NextStart(vec!["kernel"]);
        g.draft = false;
        g.waiting = 0;
        assert!(overview_waiting(&g).is_empty());
        assert_eq!(WaitButton::Confirm { restart_too: false }.label(), "Confirm");

        let text = "✓ This machine is exactly as its history says.\n\n  disk is full  \n✓ backups fresh\n";
        assert_eq!(overview_headline(true), "This machine is exactly as its history says");
        // Well: the all-well line is the headline's; an alarm is asked about, an all-well line is not.
        assert_eq!(alarm_rows(text, true, overview_headline(true)), vec![("disk is full".to_string(), true), ("✓ backups fresh".to_string(), false)]);
        // Not well: every line stays.
        assert_eq!(alarm_rows(text, false, overview_headline(false)).len(), 3);
        assert!(alarm_rows("", true, overview_headline(true)).is_empty());
    }

    #[test]
    fn the_buttons_beside_a_note_a_proposal_and_a_row() {
        let failed = ("it broke".to_string(), true);
        let fine = ("Done".to_string(), false);
        assert!(ask_about_failure_offered(Some(&failed), true));
        assert!(!ask_about_failure_offered(Some(&failed), false), "the failure kept is another's");
        assert!(!ask_about_failure_offered(Some(&fine), true));
        assert!(!ask_about_failure_offered(None, true));
        assert_eq!(decline_offer(5, true), Some(decline_line(5)));
        assert_eq!(decline_offer(5, false), None, "another's is declined in torqcli");
        assert_eq!(apply_line(5), "request system apply 5");
        assert_eq!((row_offer(true, true), row_offer(false, true), row_offer(false, false)), (None, Some(true), Some(false)));
    }

    #[test]
    fn the_desktop_and_commands_pages_words() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(desktop_state(&[], &[], 12), "Saved: 12 settings, nothing new since");
        assert_eq!(desktop_state(&[], &s(&["com.system76.CosmicComp/v1/x"]), 12), "Saved: 12 settings");
        assert!(desktop_state(&s(&["com.system76.CosmicComp/v1/x"]), &s(&["a"]), 12).starts_with("Not saved yet: "));
        assert_eq!(desktop_to_apply(0), None);
        assert!(desktop_to_apply(3).unwrap().starts_with("3 settings from your configuration"));
        assert_eq!(command_prompt(false, &s(&["x"])), "torqcli>");
        assert_eq!(command_prompt(true, &[]), "torqcli#");
        assert_eq!(command_prompt(true, &s(&["system", "software"])), "[edit system software] torqcli#");
    }

    #[test]
    fn the_agent_pages_service_model_and_memory() {
        use crate::agent::client::Status;
        let idle = Ok(Status { running: false, turns: 0, conversation: 0 });
        let busy = Ok(Status { running: true, turns: 1, conversation: 0 });
        assert!(agent_service_line(None, true, None).starts_with("Not set up for you"));
        assert!(agent_service_line(Some("a"), false, None).starts_with("Not on this machine"));
        assert_eq!(agent_service_line(Some("a"), true, Some(&busy)), "Working on a question");
        assert_eq!(agent_service_line(Some("a"), true, Some(&idle)), "Set up, and idle");
        assert_eq!(agent_service_line(Some("a"), true, Some(&Err("no".into()))), "Set up, but it did not answer: no");
        assert_eq!(agent_service_line(Some("a"), true, None), "Set up");
        assert_eq!(agent_assistant(None, true), ("Nothing yet: no program is chosen to answer (steps 1 to 3, below)".to_string(), String::new()));
        let e = crate::agent::setup::Assistant { name: "Claude Code", maker: "Anthropic" };
        let (line, how) = agent_assistant(Some(&e), true);
        assert_eq!(line, "Claude Code · what it reads goes to Anthropic");
        assert_eq!(how, "You sign it in once, in a terminal: `claude`, then type /login (an administrator's command: if you are not one, ask one)");
        assert!(agent_assistant(Some(&e), false).1.contains("in a terminal: `torq agent run -- claude`, then type /login"), "where `claude` is not a command");
        // Instructions for your agent, as the page shows them: none, the text (cleaned), or why they are not used.
        use crate::agent::instructions::Instructions;
        assert_eq!(agent_instructions(&Instructions::None), ("None".to_string(), false));
        assert_eq!(agent_instructions(&Instructions::Text("Always answer in German.\n\u{1b}[2J\n".into())).1, false);
        let (text, _) = agent_instructions(&Instructions::Text("Always answer in German.\nExplain commands.\n\n".into()));
        assert_eq!(text, "Always answer in German.\nExplain commands.");
        assert!(!agent_instructions(&Instructions::Text("a\u{1b}[2Jb".into())).0.contains('\u{1b}'));
        assert_eq!(agent_instructions(&Instructions::Unusable("not used: too long".into())), ("not used: too long".to_string(), true));
        assert_eq!(agent_memory(Some(&idle), false), Some(("A new conversation: nothing asked yet".into(), true)));
        assert_eq!(agent_memory(Some(&busy), true), Some(("Your conversation has had 1 question".into(), false)));
        assert_eq!(agent_memory(Some(&Ok(Status { running: false, turns: 4, conversation: 0 })), true).unwrap().0, "Your conversation has had 4 questions");
        assert_eq!(agent_memory(None, true).map(|m| m.1), Some(true));
        assert_eq!(agent_memory(None, false), None);
        assert_eq!(agent_memory(Some(&Err("x".into())), true), None);
    }

    #[test]
    fn the_ledger_is_read_only_for_proposals_that_can_still_change() {
        use crate::agent::conversation::Fate::*;
        let known = [(1, Applied), (2, Declined), (3, Waiting), (4, Unread), (5, NotYours)];
        assert_eq!(fates_to_look_up(&[1, 2, 3, 4, 5, 6], &known), vec![3, 4, 5, 6]);
        assert!(fates_to_look_up(&[1, 2], &known).is_empty(), "nothing to look up: the ledger is not read");
        assert_eq!(fates_to_look_up(&[7], &[]), vec![7]);
        // What was looked up wins; what was not is kept; the order is the conversation's.
        assert_eq!(merge_fates(&[1, 3, 4], &known, vec![(3, Applied), (4, Failed)]), vec![(1, Applied), (3, Applied), (4, Failed)]);
        assert_eq!(merge_fates(&[9], &known, vec![]), vec![], "a number nothing says is not invented");
    }

    #[test]
    fn a_tunnels_line_and_when_the_agent_is_offered() {
        use crate::tunnels::State;
        let t = crate::tunnels::Tunnel { name: "db".into(), destination: "host".into(), port: None, forwards: vec![crate::tunnels::Forward::Socks(1080)] };
        assert_eq!(tunnel_line(&t, &State::Off), t.describe());
        assert_eq!(tunnel_line(&t, &State::Connecting), "Connecting to host…");
        assert_eq!(tunnel_line(&t, &State::Up), "Up · SOCKS on 127.0.0.1:1080");
        assert_eq!(tunnel_line(&t, &State::Retrying("refused".into())), "refused");
        assert_eq!(tunnel_line(&t, &State::Failed("bad key".into())), "Stopped: bad key");
        for (s, askable) in [(State::Off, false), (State::Connecting, false), (State::Up, false), (State::Retrying("x".into()), true), (State::Failed("x".into()), true)] {
            assert_eq!(tunnel_askable(&s), askable, "{s:?}");
        }
    }

    #[test]
    fn a_decline_runs_one_at_a_time_and_only_its_own_answer_is_taken() {
        let mut d: DeclineFlow<&str> = DeclineFlow::default();
        assert!(d.press(4) && d.busy());
        assert!(!d.press(5), "a second press while one is in flight starts nothing");
        d.asked(5, "decline #5?".into(), "back5");
        assert_eq!(d.question(), None, "a question for another Decline is not shown");
        d.asked(4, "decline #4?".into(), "back4");
        assert_eq!(d.question(), Some("decline #4?"));
        assert!(!d.ended(5));
        assert_eq!(d.question(), Some("decline #4?"), "another's end leaves the question");
        assert_eq!(d.answered(), Some("back4"));
        assert_eq!(d.answered(), None, "an answer goes back once");
        d.asked(4, "again".into(), "back4b");
        assert!(d.ended(4) && !d.busy() && d.question().is_none());
        assert!(d.press(5));
    }

    #[test]
    fn the_secret_the_page_acts_on_and_whose_it_is_said_to_be() {
        let chosen = (Some("sam".to_string()), "gh".to_string());
        assert_eq!(secret_target(Some(&chosen), true, Some("cwdavis"), "other"), chosen, "the chosen one, whatever is typed");
        assert_eq!(secret_target(None, true, Some("cwdavis"), "  ci "), (Some("cwdavis".into()), "ci".into()));
        assert_eq!(secret_target(None, false, Some("cwdavis"), "ci"), (None, "ci".into()));
        // Who they are not known: the system's, which the broker asks a password for.
        assert_eq!(secret_target(None, true, None, "ci"), (None, "ci".into()));
        assert_eq!(secret_whose(None, "ci", Some("me")), "the system's secret ci");
        assert_eq!(secret_whose(Some("me"), "gh", Some("me")), "your secret gh");
        assert_eq!(secret_whose(Some("sam"), "gh", Some("me")), "sam's secret gh");
        assert_eq!(secret_whose(Some("me"), "gh", None), "me's secret gh");
    }

    fn listed(user: Option<&str>, name: &str) -> Secret {
        Secret { name: name.into(), user: user.map(String::from), said: String::new(), has_value: false, kind: None, https: vec![], ssh: vec![], model: None, agents: vec![], approve: Approve::default() }
    }

    /// A value typed in a masked field is never printed, whatever carries it: not by `Debug` (the page's messages
    /// are printed by the toolkit when something goes wrong), not inside a type that derives it, not by `{:#?}`.
    #[test]
    fn a_masked_value_is_never_printed() {
        const VALUE: &str = "ghp_do-not-print-7";
        let m = Masked::new(VALUE.into());
        assert_eq!(format!("{m:?}"), "Masked");
        assert_eq!(format!("{m:#?}"), "Masked");
        let carried = format!("{:?} {:#?} {:?}", (m.clone(), 1), Some(m.clone()), vec![m.clone()]);
        assert!(!carried.contains(VALUE) && !carried.contains("ghp_"), "{carried}");
        assert_eq!(m.clone().into_inner(), VALUE, "the page still gets it back whole");
        assert_eq!(Masked::default().into_inner(), "");
        // The other types the secrets code lists and shows hold a rule or a flag that there is a value, never one.
        let s = listed(Some("dev"), "gh");
        assert!(!format!("{s:?}").contains(VALUE) && !s.has_value);
    }

    #[test]
    fn a_secrets_command_and_its_row() {
        assert_eq!(secret_command(&["set", "gh"], Some("dev")), "request system secret set gh user dev");
        assert_eq!(secret_command(&["delete", "ci"], None), "request system secret delete ci");
        assert_eq!(secret_command(&["allow", "<name>", "https", "<host>"], None), "request system secret allow <name> https <host>");
        assert_eq!(secret_row(None, "ci", Some("me")), "ci (the system's)");
        assert_eq!(secret_row(Some("me"), "gh", Some("me")), "gh (yours)");
        assert_eq!(secret_row(Some("sam"), "gh", Some("me")), "gh (sam's)");
        assert_eq!(secret_row(Some("me"), "gh", None), "gh (me's)");
    }

    #[test]
    fn the_list_read_again_moves_the_choice_only_as_it_must() {
        let (gh, ci) = ((Some("dev".to_string()), "gh".to_string()), (None, "ci".to_string()));
        let list = [listed(Some("dev"), "gh")];
        // The chosen one is still listed: it stays, and a name being typed is not touched.
        assert_eq!(chosen_after_listing(Some(&gh), &list, &gh), (Some(gh.clone()), false));
        // Deleted: nothing is chosen.
        assert_eq!(chosen_after_listing(Some(&ci), &list, &ci), (None, false));
        // A new one just made (nothing chosen, the target listed now): chosen, its typed name cleared.
        assert_eq!(chosen_after_listing(None, &list, &gh), (Some(gh.clone()), true));
        // Nothing chosen and the target not listed (not made yet, or refused): left as it is.
        assert_eq!(chosen_after_listing(None, &list, &ci), (None, false));
        assert_eq!(chosen_after_listing(None, &[], &gh), (None, false));
        // Choosing another secret empties what was typed; choosing the same one does not.
        assert!(choosing_empties(Some(&gh), Some(&ci)) && choosing_empties(Some(&gh), None) && choosing_empties(None, Some(&gh)));
        assert!(!choosing_empties(Some(&gh), Some(&gh)) && !choosing_empties(None, None));
    }

    #[test]
    fn the_secrets_buttons_wait_for_what_they_need() {
        assert_eq!(secret_ready(false, "gh", "api.github.com"), (true, true));
        assert_eq!(secret_ready(false, "gh", "  "), (true, false), "no host typed");
        assert_eq!(secret_ready(false, "", "api.github.com"), (false, false), "no name");
        assert_eq!(secret_ready(true, "gh", "api.github.com"), (false, false), "a command is running");
        assert_eq!(secret_placeholders("", " "), ("<name>", "<host>"));
        assert_eq!(secret_placeholders("gh", " h.example "), ("gh", "h.example"));
        assert_eq!((keep_label(true), keep_label(false)), ("Keep it in place of the value it has", "Keep it"));
        assert_eq!((host_uses_offered(None), host_uses_offered(Some(Kind::Token)), host_uses_offered(Some(Kind::SshKey))), ((true, true), (true, false), (false, true)));
        assert!(without_asking_offered(Some("me"), Some("me")));
        assert!(!without_asking_offered(None, Some("me")) && !without_asking_offered(Some("sam"), Some("me")) && !without_asking_offered(Some("me"), None));
    }

    /// A model's key (ADR-059) on the Secrets page: offered for a token with no use yet, said in the person's words,
    /// and never offered a while without asking (it asks no one).
    #[test]
    fn a_models_key_is_offered_and_said_plainly() {
        let none = listed(Some("me"), "k");
        assert!(model_use_offered(None) && model_use_offered(Some(&none)));
        for used in [Secret { https: vec!["api.github.com".into()], ..listed(Some("me"), "k") }, Secret { kind: Some(Kind::SshKey), ..listed(Some("me"), "k") }, Secret { model: Some(Provider::Anthropic), ..listed(Some("me"), "k") }] {
            assert!(!model_use_offered(Some(&used)), "{used:?}");
        }
        assert_eq!(model_key_said(Provider::Anthropic, Some("me"), Some("me")), "Your Anthropic API key, for your agent's model: TorqOS adds it to your agent's requests to Anthropic (api.anthropic.com); your agent never sees it.");
        assert!(model_key_said(Provider::Anthropic, Some("sam"), Some("me")).starts_with("sam's Anthropic API key, for sam's agent's model"));
        assert!(model_key_said(Provider::Anthropic, None, Some("me")).starts_with("The machine's Anthropic API key"));
        let key = Secret { model: Some(Provider::Anthropic), kind: Some(Kind::Token), agents: vec!["me".into()], ..listed(Some("me"), "k") };
        assert!(!allowance_offered(&key, Some("me"), &[]), "asks no one: nothing to allow for a while");
    }

    /// The page offers an allowance for a while only where the broker would give one and it would change
    /// something: the person's own agent may use the secret, its rule asks, and they have not allowed it already.
    #[test]
    fn an_allowance_is_offered_only_where_one_would_be_given() {
        let secret = |user: Option<&str>, agents: &[&str], approve: Approve| Secret { agents: agents.iter().map(|a| a.to_string()).collect(), approve, ..listed(user, "gh") };
        let g = |person: &str, secret: &str, system: bool| Allowed { seq: 1, person: person.into(), secret: secret.into(), system, until: "then".into() };
        let mine = secret(Some("dev"), &["dev"], Approve::EachUse);
        assert!(allowance_offered(&mine, Some("dev"), &[]));
        assert!(!allowance_offered(&mine, None, &[]), "who they are is not known");
        assert!(!allowance_offered(&mine, Some("sam"), &[]), "someone else's secret");
        assert!(!allowance_offered(&secret(Some("dev"), &[], Approve::EachUse), Some("dev"), &[]), "the agent may not use it");
        assert!(!allowance_offered(&secret(Some("dev"), &["dev"], Approve::WithoutAsking), Some("dev"), &[]), "it never asks as it is");
        // The system's: where the rule names their agent.
        let ci = secret(None, &["dev", "sam"], Approve::EachUse);
        assert!(allowance_offered(&ci, Some("dev"), &[]) && allowance_offered(&ci, Some("sam"), &[]));
        assert!(!allowance_offered(&ci, Some("alice"), &[]), "their agent is not named");
        // Allowed already: not offered again (the one that holds is shown, with its end). Another's, another
        // secret's, or the system's of the same name are not that.
        assert!(!allowance_offered(&mine, Some("dev"), &[g("dev", "gh", false)]));
        assert!(allowance_offered(&mine, Some("dev"), &[g("sam", "gh", false), g("dev", "other", false), g("dev", "gh", true)]));
        assert!(!allowance_offered(&ci, Some("dev"), &[g("dev", "gh", true)]) && allowance_offered(&ci, Some("sam"), &[g("dev", "gh", true)]));
        assert_eq!(allowance_line("gh", Some("dev"), 60), "request system secret allow gh for 60 user dev");
        assert_eq!(Allowance { minutes: 60 }.label(), "For 60 minutes, without asking you");
    }

    #[test]
    fn the_secrets_page_lists_the_grants_of_the_person_and_those_under_a_secret() {
        let g = |seq: u64, person: &str, secret: &str, system: bool| Allowed { seq, person: person.into(), secret: secret.into(), system, until: "then".into() };
        let all = [g(1, "dev", "gh", false), g(2, "sam", "gh", false), g(4, "dev", "ci", true)];
        // Only the person's own.
        assert_eq!(own_allowed(&all, Some("dev")).iter().map(|g| g.seq).collect::<Vec<_>>(), [1, 4]);
        assert!(own_allowed(&all, None).is_empty(), "who they are not known: none is theirs to end");
        // Under their own gh: their grant of it; sam's does not cover it. Its end is at the top.
        assert_eq!(allowed_under(&all, Some("dev"), "gh", Some("dev")).iter().map(|(g, top)| (g.seq, *top)).collect::<Vec<_>>(), [(1, true)]);
        // Under the system's ci: the grant of the system's, ended here if it is not the person's own.
        assert_eq!(allowed_under(&all, None, "ci", Some("sam")).iter().map(|(g, top)| (g.seq, *top)).collect::<Vec<_>>(), [(4, false)]);
        assert!(allowed_under(&all, Some("sam"), "other", Some("sam")).is_empty());
    }
}

#[cfg(test)]
mod wrapper_tests {
    use super::*;

    #[test]
    fn a_signal_is_an_exit_with_a_code_and_a_clean_exit_stays_clean() {
        assert_eq!(wrapper_exit(Some(0), None), 0, "a clean exit is not restarted");
        assert_eq!(wrapper_exit(Some(101), None), 101);
        assert_eq!(wrapper_exit(None, Some(9)), 137);
        assert_eq!(wrapper_exit(None, Some(11)), 139);
        assert_eq!(wrapper_exit(None, Some(15)), 143);
        assert_eq!(wrapper_exit(None, None), 1);
    }

    #[test]
    fn only_torqoss_applets_are_run() {
        for a in APPLETS {
            assert_eq!(applet_named(Some(a)), Some(*a));
        }
        assert_eq!(applet_named(Some("sh")), None);
        assert_eq!(applet_named(Some("/usr/bin/torq-applet")), None);
        assert_eq!(applet_named(None), None);
        assert_eq!(run_applet(&["sh".into(), "-c".into(), "exit 0".into()]), 2);
        assert_eq!(run_applet(&[]), 2);
    }

    #[test]
    fn the_child_ends_with_the_wrapper_it_names_and_only_that() {
        assert!(wrapper_still_there(None, 5), "started by hand: nothing to leave");
        assert!(wrapper_still_there(Some("42"), 42));
        assert!(!wrapper_still_there(Some("42"), 1), "adopted by init: the wrapper is gone");
        assert!(!wrapper_still_there(Some("not a number"), 42));
    }


    /// What the panel hands an applet (its Wayland socket) is a descriptor with no close-on-exec flag: it reaches the
    /// applet through the wrapper only if the wrapper leaves it be.
    #[test]
    fn a_descriptor_the_panel_passed_reaches_the_applet() {
        use std::os::fd::AsRawFd as _;
        let file = std::fs::File::open("/dev/null").unwrap();
        rustix::io::fcntl_setfd(&file, rustix::io::FdFlags::empty()).unwrap();
        let fd = file.as_raw_fd();
        assert_eq!(run_child("sh", &["-c".into(), format!("test -e /proc/self/fd/{fd}")], std::process::id()), 0);
        // The control: one marked close-on-exec, as std opens them, does not.
        let other = std::fs::File::open("/dev/null").unwrap();
        let fd = other.as_raw_fd();
        assert_eq!(run_child("sh", &["-c".into(), format!("test -e /proc/self/fd/{fd}")], std::process::id()), 1);
    }

    #[test]
    fn what_the_child_did_is_what_the_wrapper_exits_with() {
        let sh = |script: &str| run_child("sh", &["-c".into(), script.into()], std::process::id());
        assert_eq!(sh("exit 0"), 0);
        assert_eq!(sh("exit 3"), 3);
        assert_eq!(sh("kill -KILL $$"), 137);
        assert_eq!(sh("kill -SEGV $$"), 139);
        assert_eq!(run_child("torq-no-such-program", &[], 1), 127);
        // The wrapper's own number reaches the child.
        assert_eq!(sh(&format!("test \"${WRAPPER_PID}\" = {}", std::process::id())), 0);
    }
}
