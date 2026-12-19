//! Running the broker quietly (docs/CLI-DESIGN.md, ADR-014): its output goes to a log file, the
//! terminal shows one progress line, and its result is read as JSON — never parsed from its text.

use anyhow::{Context, Result};
use serde_json::Value;
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// `$XDG_STATE_HOME/torq/last.log` (default `~/.local/state/torq/last.log`): the full output
/// of the last change, shown only when something fails.
/// Never a shared directory: without a home there is no log (it would be readable, and replaceable,
/// by others in /tmp).
pub fn log_path() -> Result<PathBuf> {
    log_named("last.log")
}

fn log_named(name: &str) -> Result<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .context("neither XDG_STATE_HOME nor HOME is set, so there is nowhere private to keep the log")?;
    Ok(state.join("torq").join(name))
}

/// Start a fresh log for this command: private to the user (0600), and never written through a
/// symlink.
pub fn start_log() -> Result<PathBuf> {
    open_log("last.log", true)
}

/// A log of its own for what looks at the machine over and over (the panel, TorqOS Settings' pages), so that
/// it never empties the one a commit is writing, or a failed command has just pointed a person to.
pub fn watch_log() -> Result<PathBuf> {
    open_log("watch.log", true)
}

/// The log as this command has it so far, added to (made as `start_log` makes it if there is none):
/// a step after another, whose output belongs with the first's.
pub fn go_on_log() -> Result<PathBuf> {
    open_log("last.log", false)
}

fn open_log(name: &str, fresh: bool) -> Result<PathBuf> {
    use std::os::unix::fs::OpenOptionsExt;
    let p = log_named(name)?;
    fs::create_dir_all(p.parent().unwrap()).with_context(|| format!("creating {}", p.display()))?;
    if fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
        fs::remove_file(&p).with_context(|| format!("removing the symlink {}", p.display()))?;
    }
    let f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(fresh)
        .mode(0o600)
        .open(&p)
        .with_context(|| format!("writing {}", p.display()))?;
    use std::os::unix::fs::PermissionsExt;
    f.set_permissions(fs::Permissions::from_mode(0o600))?; // also for a log created before this
    Ok(p)
}

/// One line on the terminal while something runs: a spinner, the phase and the time so far.
/// Nothing at all when stderr is not a terminal. Cleared when dropped.
pub struct Progress {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Progress {
    pub fn start(phase: &str) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        // A dumb terminal cannot redraw a line in place: show nothing rather than a stream of frames.
        if !std::io::stderr().is_terminal() || std::env::var("TERM").is_ok_and(|t| t == "dumb") {
            return Progress { stop, handle: None };
        }
        let (flag, phase) = (stop.clone(), phase.to_string());
        let handle = std::thread::spawn(move || {
            // (The machine's own console has no braille in its font: a plain spinner there.)
            let frames: &[char] = if crate::ui::on_console() { &['|', '/', '-', '\\'] } else { &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'] };
            let started = Instant::now();
            let mut i = 0;
            while !flag.load(Ordering::Relaxed) {
                if ASKING.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                let line = crate::ui::for_console(&format!("  {} {phase}…  {}", frames[i % frames.len()], crate::ui::elapsed(started.elapsed())));
                eprint!("\r\x1b[2K{line}");
                let _ = std::io::stderr().flush();
                std::thread::sleep(Duration::from_millis(100));
                i += 1;
            }
            eprint!("\r\x1b[2K");
            let _ = std::io::stderr().flush();
        });
        Progress { stop, handle: Some(handle) }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// The longest line kept before it is shown.
const LINE: usize = 8192;

/// What a command writes as it runs, kept in the log, and with `live` (`| display detail`) shown on
/// the terminal line by line as it comes, each line cleaned of anything that could fool a terminal
/// (history::clean) — Nix's and the broker's text are not ours.
pub struct Live<W: Write> {
    log: W,
    live: bool,
    line: Vec<u8>,
}

impl<W: Write> Live<W> {
    pub fn new(log: W, live: bool) -> Self {
        Live { log, live, line: Vec::new() }
    }
    fn show(&mut self) {
        let text = String::from_utf8_lossy(&self.line).into_owned();
        // A progress line nix redraws (`\r`) is shown as its last state.
        let text = text.trim_end_matches(['\n', '\r']).rsplit('\r').next().unwrap_or_default().to_string();
        println!("  {}", crate::history::clean(&text));
        let _ = std::io::stdout().flush();
        self.line.clear();
    }
}

impl<W: Write> Write for Live<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.log.write_all(buf)?;
        if self.live {
            for &b in buf {
                self.line.push(b);
                // A line that never ends (a progress bar redrawn with `\r` alone) is shown as it
                // stands once it is long, not kept growing.
                if b == b'\n' || self.line.len() >= LINE {
                    self.show();
                }
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.log.flush()
    }
}

impl<W: Write> Drop for Live<W> {
    fn drop(&mut self) {
        if self.live && !self.line.is_empty() {
            self.show();
        }
    }
}

/// Run `cmd`: its exit status, standard output, and standard error — which is also appended to
/// `log`, and with `live` shown as it comes (Live).
pub fn output(cmd: &mut Command, log: &std::path::Path, live: bool) -> Result<std::process::Output> {
    // (The log opened first: nothing is started that could not be followed.)
    let log = fs::OpenOptions::new().append(true).create(true).open(log).context("opening the log")?;
    let child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut stderr = Vec::new();
    let (status, stdout) = streamed(child, &mut Live::new(log, live), Some(&mut stderr))?;
    Ok(std::process::Output { status, stdout, stderr })
}

/// A started child's standard output, collected, and its standard error through `err` as it comes
/// (and into `keep`). However that goes, the child is waited for — stopped first if its errors
/// could not be read, so nothing is left running unwatched.
fn streamed(mut child: std::process::Child, err: &mut dyn Write, mut keep: Option<&mut Vec<u8>>) -> Result<(std::process::ExitStatus, Vec<u8>)> {
    use std::io::Read;
    let reading = child.stdout.take().map(|mut stdout| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            stdout.read_to_end(&mut out).map(|_| out)
        })
    });
    let copied = (|| -> Result<()> {
        let mut errors = child.stderr.take().context("the command's errors")?;
        let mut buf = [0u8; 8192];
        loop {
            let n = errors.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            if let Some(k) = keep.as_deref_mut() {
                k.extend_from_slice(&buf[..n]);
            }
            err.write_all(&buf[..n])?;
        }
    })();
    if copied.is_err() {
        let _ = child.kill();
    }
    let status = child.wait();
    let out = reading.map(|r| r.join());
    copied?;
    let out = match out {
        Some(Ok(o)) => o?,
        Some(Err(_)) => anyhow::bail!("reading the command's output failed"),
        None => Vec::new(),
    };
    Ok((status?, out))
}

/// A broker run here (root's, or a test's) with `apply --ask`: its standard error to `err` as it comes, its question (the
/// line `{"ask": …}` on standard output) put to `ask` and the answer written to its standard input; its exit status and
/// the rest of its standard output.
fn asked(mut child: std::process::Child, err: &mut dyn Write, ask: &mut Option<Asker>) -> Result<(std::process::ExitStatus, Vec<u8>)> {
    use std::io::{BufRead, Read};
    enum Got {
        Out(Vec<u8>),
        Err(Vec<u8>),
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let mut answer_to = child.stdin.take();
    let stdout = child.stdout.take().context("the broker's output")?;
    let mut stderr = child.stderr.take().context("the broker's errors")?;
    let to = tx.clone();
    std::thread::spawn(move || {
        let mut r = std::io::BufReader::new(stdout);
        let mut line = Vec::new();
        while r.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            if to.send(Got::Out(std::mem::take(&mut line))).is_err() {
                return;
            }
        }
    });
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n @ 1..) = stderr.read(&mut buf) {
            if tx.send(Got::Err(buf[..n].to_vec())).is_err() {
                return;
            }
        }
    });
    let mut out = Vec::new();
    for got in rx {
        match got {
            Got::Err(b) => {
                let _ = err.write_all(&b);
            }
            Got::Out(line) => match answer_to.take_if(|_| line.starts_with(b"{\"ask\":")) {
                Some(mut to) => {
                    let findings = serde_json::from_slice::<Value>(&line).ok().map(|v| v["ask"].to_string()).unwrap_or_default();
                    let yes = put_question(&findings, ask);
                    let _ = writeln!(to, "{}", if yes { "yes" } else { "no" });
                }
                None => out.extend_from_slice(&line),
            },
        }
    }
    drop(answer_to);
    Ok((child.wait().context("running the broker")?, out))
}

/// How a broker command ended, read from its exit code and JSON (CLI-DESIGN.md, "The broker's
/// JSON interface"). Messages are the broker's text and must be cleaned before printing.
#[derive(Debug)]
pub enum Outcome {
    Done(Value),
    /// Another operation is running (exit 75).
    Busy,
    /// Refused or failed (exit 1), with the broker's message.
    Refused(String),
    /// The broker itself did not answer as it should (crash, bad arguments, not JSON).
    Broken(String),
}

/// Where the broker is (ADR-040): its socket, which needs no sudo — who is asking is the kernel's
/// answer — or a program run with the arguments (root runs the broker itself; a test broker).
pub enum Call {
    Socket(Vec<String>),
    Exec(Command),
}

/// The broker's socket and its words, the broker's own (ADR-044).
pub use torq_wire::socket::SOCKET;
use torq_wire::socket::{Answer, Frame, Request, BUSY, NEED_PASSWORD, NO_APPROVAL_AGENT, OK, REFUSED, USAGE};

/// The arguments torqcli builds for any broker, as a socket request: `--actor` and `--approved-by`
/// left out (the broker decides them), `--diff`, `--hash-file` and `--key-file` sent as what they hold.
fn request(args: &[String]) -> Result<Request> {
    let mut r = Request::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        let mut value = || inline.clone().or_else(|| it.next().cloned()).with_context(|| format!("{flag} needs a value"));
        match flag {
            "--actor" | "--approved-by" => {
                value()?;
            }
            "--diff" => r.diff = Some(fs::read_to_string(value()?).context("reading the change")?),
            "--hash-file" => r.hash = Some(fs::read_to_string(value()?).context("reading the hash")?),
            "--key-file" => r.key = Some(fs::read_to_string(value()?).context("reading the key")?),
            // A secret's value goes as a key does (ADR-052).
            "--value-file" => r.key = Some(fs::read_to_string(value()?).context("reading the value")?),
            _ => r.args.push(a.clone()),
        }
    }
    Ok(r)
}

/// What answers the broker's question (`apply --ask`, ADR-069): shown what its one evaluation found, yes or no.
pub type Asker<'a> = &'a mut dyn FnMut(&Value) -> bool;

/// The broker's question put to `ask` (none: no), with the progress line quiet meanwhile; findings that are not JSON: no.
fn put_question(findings: &str, ask: &mut Option<Asker>) -> bool {
    let Some(a) = ask.as_deref_mut() else { return false };
    let Ok(v) = serde_json::from_str::<Value>(findings) else { return false };
    ASKING.store(true, Ordering::Relaxed);
    if std::io::stderr().is_terminal() {
        eprint!("\r\x1b[2K");
    }
    let yes = a(&v);
    ASKING.store(false, Ordering::Relaxed);
    yes
}

/// One request on the socket: its exit code (None: the broker hung up before saying) and its
/// standard output; its standard error to `err` as it comes. A question of the broker's (`Ask`) is
/// put to `ask`, and its answer sent back on the same connection.
fn over_socket(r: &Request, err: &mut dyn Write, ask: &mut Option<Asker>) -> Result<(Option<i32>, Vec<u8>)> {
    use std::io::BufRead;
    let mut s = std::os::unix::net::UnixStream::connect(SOCKET)
        .with_context(|| format!("reaching the broker at {SOCKET} (is torq-broker.socket running?)"))?;
    writeln!(s, "{}", serde_json::to_string(r)?)?;
    let mut answers = s.try_clone().context("reaching the broker")?;
    let (mut out, mut code) = (Vec::new(), None);
    for line in std::io::BufReader::new(s).lines() {
        match serde_json::from_str::<Frame>(&line.context("reading the broker's answer")?) {
            Ok(Frame::Out(t)) => out.extend_from_slice(t.as_bytes()),
            Ok(Frame::Err(t)) => {
                let _ = err.write_all(t.as_bytes());
            }
            Ok(Frame::Exit(c)) => code = Some(c),
            Ok(Frame::Ask(findings)) => {
                let answer = Answer { answer: put_question(&findings, ask) };
                // A broker that has stopped waiting has its answer already: no, and nothing landed.
                let _ = writeln!(answers, "{}", serde_json::to_string(&answer)?);
            }
            // A line cut short is the broker gone mid-write (its caller too slow, or serve ended):
            // what came is all there is, and no exit code — as if it hung up.
            Err(_) => break,
        }
    }
    Ok((code, out))
}

/// While a password is asked, the progress line keeps quiet.
static ASKING: AtomicBool = AtomicBool::new(false);

/// The caller's password, read from the terminal with echo off. torqcli is made non-dumpable
/// first: no other program of the same account can read it out of this one's memory (ADR-040).
fn ask_password(user: &str, again: bool) -> Result<String> {
    use rustix::termios::{tcgetattr, tcsetattr, LocalModes, OptionalActions};
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable).context("protecting the password")?;
    let mut tty = fs::OpenOptions::new().read(true).write(true).open("/dev/tty").context("there is no terminal to ask for the password at")?;
    ASKING.store(true, Ordering::Relaxed);
    let asked = (|| -> Result<String> {
        let old = tcgetattr(&tty).context("reading the terminal")?;
        let mut quiet = old.clone();
        quiet.local_modes.remove(LocalModes::ECHO);
        write!(tty, "\r\x1b[2K{}Password for {user}: ", if again { "That is not the password. " } else { "" })?;
        tty.flush()?;
        tcsetattr(&tty, OptionalActions::Now, &quiet).context("turning echo off")?;
        let mut line = String::new();
        let read = std::io::BufRead::read_line(&mut std::io::BufReader::new(&tty), &mut line);
        let restored = tcsetattr(&tty, OptionalActions::Now, &old);
        writeln!(tty)?;
        read.context("reading the password")?;
        restored.context("turning echo back on")?;
        Ok(line.trim_end_matches(['\n', '\r']).to_string())
    })();
    ASKING.store(false, Ordering::Relaxed);
    asked
}

/// Run the broker with `--json` (added once, if the arguments have not got it): its exit code and
/// standard output. Its standard error — the rebuild's output — goes to `err`. Over the socket, a
/// change that needs the caller's password asks for it at the terminal (three tries), and only then.
/// With `ask` (`apply --ask`, ADR-069), the broker's question is put to it, and its answer sent back.
fn exec(call: Call, err: &mut dyn Write, err_stdio: impl Fn() -> Result<Stdio>, live: bool, mut ask: Option<Asker>) -> Result<(Option<i32>, Vec<u8>)> {
    match call {
        Call::Exec(mut c) => {
            if !c.get_args().any(|a| a == "--json") {
                c.arg("--json");
            }
            if ask.is_some() {
                // sudo asks for a password at the terminal itself (/dev/tty); the broker's standard input is for the answer.
                let child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("running the broker")?;
                let (status, out) = asked(child, err, &mut ask)?;
                return Ok((status.code(), out));
            }
            c.stdin(Stdio::inherit()); // sudo may need to ask for a password
            if live {
                // Its standard error through `err` as it comes (shown, and logged).
                let child = c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("running the broker")?;
                let (status, out) = streamed(child, err, None)?;
                return Ok((status.code(), out));
            }
            let out = c.stdout(Stdio::piped()).stderr(err_stdio()?).output().context("running the broker")?;
            Ok((out.status.code(), out.stdout))
        }
        Call::Socket(args) => {
            let mut r = request(&args)?;
            if !r.args.iter().any(|a| a == "--json") {
                r.args.push("--json".into());
            }
            let mut answer = over_socket(&r, err, &mut ask)?;
            // The desktop's dialog could not appear (its agent gone, or registered with a polkit since replaced):
            // it is started again, and asked once more. Nothing was done: the broker stopped before the change.
            let said: Option<serde_json::Value> = serde_json::from_slice(&answer.1).ok();
            if answer.0 == Some(REFUSED) && said.as_ref().and_then(|v| v["error"].as_str()).is_some_and(|e| e.contains(NO_APPROVAL_AGENT)) {
                crate::app::restart_approval_agent();
                std::thread::sleep(std::time::Duration::from_secs(3));
                answer = over_socket(&r, err, &mut ask)?;
            }
            for again in [false, true, true] {
                if answer.0 != Some(NEED_PASSWORD) {
                    break;
                }
                if !std::io::stdin().is_terminal() {
                    break; // the broker's own words say why: it needs a password, and none can be asked
                }
                r.password = Some(ask_password(&crate::me()?, again)?);
                answer = over_socket(&r, err, &mut ask)?;
            }
            Ok(answer)
        }
    }
}

/// Run the broker with `--json`: its exit code and parsed stdout. stderr (and the rebuild's
/// output) goes to `log`; so does stdout when it is not a success, since with --json the broker's
/// own explanation is there and the log is where a person looks.
fn call(broker: Call, log: &std::path::Path, live: bool, ask: Option<Asker>) -> Result<(Option<i32>, Option<Value>)> {
    let mut log_file = fs::OpenOptions::new().append(true).create(true).open(log).context("opening the log")?;
    let for_child = || log_file.try_clone().map(Stdio::from).context("opening the log");
    let mut shown = Live::new(log_file.try_clone().context("opening the log")?, live);
    let (code, stdout) = exec(broker, &mut shown, for_child, live, ask)?;
    drop(shown);
    if code != Some(0) {
        writeln!(log_file, "\ntorq-broker {code:?}: {}", String::from_utf8_lossy(&stdout).trim())?;
    }
    Ok((code, serde_json::from_slice(&stdout).ok()))
}

/// Run the broker for something it only reads (the ledger), its errors on the terminal: exit code
/// and standard output.
pub fn read(broker: Call) -> Result<(Option<i32>, Vec<u8>)> {
    exec(broker, &mut std::io::stderr(), || Ok(Stdio::inherit()), false, None)
}

fn broken(code: Option<i32>) -> String {
    match code {
        // 2: it did not understand the request — an installed broker older than this command.
        Some(USAGE) => "the installed broker is older than this torq command (update the machine first)".into(),
        Some(code) => format!("the broker stopped unexpectedly (exit code {code})"),
        None => "the broker was stopped before it finished".into(),
    }
}

/// A broker command that changes something, or reads one thing: done, busy, refused, or broken.
pub fn broker_json(broker: Call, log: &std::path::Path) -> Result<Outcome> {
    broker_json_live(broker, log, false)
}

/// `broker_json`, the broker's own output (the build, the switch) shown as it comes with `live`.
pub fn broker_json_live(broker: Call, log: &std::path::Path, live: bool) -> Result<Outcome> {
    broker_json_asking(broker, log, live, None)
}

/// `broker_json_live`, with the broker's question (`apply --ask`, ADR-069) put to `ask`.
pub fn broker_json_asking(broker: Call, log: &std::path::Path, live: bool, ask: Option<Asker>) -> Result<Outcome> {
    let (code, v) = call(broker, log, live, ask)?;
    Ok(match (code, v) {
        (Some(OK), Some(v)) => Outcome::Done(v),
        (Some(BUSY), _) => Outcome::Busy,
        // 77: it needs the caller's password, and none was given or it was wrong (ADR-040).
        (Some(REFUSED), Some(v)) => Outcome::Refused(v["error"].as_str().unwrap_or_default().to_string()),
        (Some(NEED_PASSWORD), Some(v)) => Outcome::Refused(need_password(v["error"].as_str().unwrap_or_default())),
        (code, _) => Outcome::Broken(broken(code)),
    })
}

/// The broker's "this needs <name>'s password", where no password was asked (a script, a pipe: nowhere to ask it),
/// with what to do about it; any other word of the broker's (a wrong password) as it is.
fn need_password(why: &str) -> String {
    if why.ends_with("'s password") && !std::io::stdin().is_terminal() {
        format!("{why}, which is asked at a terminal: run this in one")
    } else {
        why.to_string()
    }
}

/// `status --json` is an answer whatever its exit code — 0 all well, 1 problems found, 75 busy —
/// so its JSON is returned for all three (or why there is none).
pub fn broker_status(broker: Call, log: &std::path::Path) -> Result<std::result::Result<Value, String>> {
    let (code, v) = call(broker, log, false, None)?;
    Ok(match (code, v) {
        (Some(OK | REFUSED | BUSY), Some(v)) if v.get("error").is_none() => Ok(v),
        (Some(REFUSED), Some(v)) => Err(crate::history::one_line(v["error"].as_str().unwrap_or("the broker refused"), 200)),
        (code, _) => Err(broken(code)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    /// ADR-040: over the socket, who is asking is never sent (the broker takes it from the kernel),
    /// and a file goes as what it holds, not a path for root to open.
    #[test]
    fn a_request_names_no_one_and_no_file() {
        let d = tempfile::tempdir().unwrap();
        let diff = d.path().join("change.diff");
        fs::write(&diff, "--- a/x\n+++ b/x\n").unwrap();
        let r = request(&args(&["propose", &format!("--diff={}", diff.display()), "--base=abc", "--reason=-  host-name two", "--actor=user"])).unwrap();
        assert_eq!(r.args, args(&["propose", "--base=abc", "--reason=-  host-name two"]));
        assert_eq!(r.diff.as_deref(), Some("--- a/x\n+++ b/x\n"));
        let r = request(&args(&["apply", "7", "--approved-by", "viper", "--confirm", "5"])).unwrap();
        assert_eq!(r.args, args(&["apply", "7", "--confirm", "5"]));
        let hash = d.path().join("hash");
        fs::write(&hash, "$6$salt$abc\n").unwrap();
        let r = request(&args(&["password", "--user", "sam", "--hash-file", &hash.to_string_lossy(), "--approved-by=viper"])).unwrap();
        assert_eq!(r.args, args(&["password", "--user", "sam"]));
        assert_eq!(r.hash.as_deref(), Some("$6$salt$abc\n"));
        let key = d.path().join("key");
        fs::write(&key, "correct horse").unwrap();
        let r = request(&args(&["backup-key", "--name", "home", "--key-file", &key.to_string_lossy(), "--approved-by=viper"])).unwrap();
        assert_eq!((r.args, r.key.as_deref()), (args(&["backup-key", "--name", "home"]), Some("correct horse")));
        assert!(request(&args(&["revert", "3", "--approved-by"])).is_err(), "a flag without its value");
        let line = serde_json::to_string(&request(&args(&["status"])).unwrap()).unwrap();
        assert_eq!(line, r#"{"args":["status"]}"#, "no password, diff or hash unless there is one");
    }

    /// A command's errors are kept in the log as they come, its output returned apart — shown or not.
    #[test]
    fn output_keeps_errors_in_the_log() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("last.log");
        for live in [false, true] {
            fs::write(&log, "").unwrap();
            let out = output(Command::new("sh").args(["-c", "echo out; printf 'one\\ntwo' >&2; exit 3"]), &log, live).unwrap();
            assert_eq!((out.status.code(), out.stdout.as_slice(), out.stderr.as_slice()), (Some(3), &b"out\n"[..], &b"one\ntwo"[..]));
            assert_eq!(fs::read_to_string(&log).unwrap(), "one\ntwo");
        }
        let mut kept = Vec::new();
        Live::new(&mut kept, false).write_all(b"a\nb").unwrap();
        assert_eq!(kept, b"a\nb");
    }
}
