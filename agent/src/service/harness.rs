//! TorqOS's internal API-only agent loop and tools (ADR-064).
//!
//! Runs directly inside `torq-agent@<person>.service` as `torq-agent-<person>` (unprivileged, `ProtectHome=true`,
//! `ProtectSystem=strict`, Landlock + seccomp, nftables network fence through `torq-model-proxy`).
//!
//! Tools are a closed Rust set:
//! - TorqOS OS tools (`torq_agent::tools::Tool`): read journal (if allowed), hardware facts, configuration,
//!   ledger, alarms, NixOS option docs, and `propose_change` (through `torqcli` -> `torq-broker` + `torq-check`).
//! - `run_command`: bounded `/bin/sh -c` inside the agent's own sandbox, killed on timeout or `Stop`.
//! - `read_file` & `edit_file`: direct inside the agent's own home or `/tmp`; for `/home/<person>/…` files
//!   (inaccessible to the agent under `ProtectHome=true`), emits `Event::FileRequest` over the agent socket and
//!   waits for the person's client to approve and perform that one bounded operation (`Request::FileResponse`).

use super::api::{self, Message, Provider, ToolCall, ToolSpec};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use torq_agent::clean::clean;
use torq_agent::tools::{self, Host, Proposed, Tool};
use torq_wire::agent::{runs_as_person, sensitive_home_path, Event, FileOp, MAX_FILE_BYTES, MAX_PATH};

/// Maximum tool-calling iterations for one user question.
pub const MAX_STEPS: usize = 20;

/// What the person's client answered to a `FileRequest`.
#[derive(Debug, Clone)]
pub struct FileAnswer {
    pub approved: bool,
    pub content: Option<String>,
    pub error: Option<String>,
}

/// Callback used by the harness to ask the connected person's client for a file read or edit.
pub type AskFile<'a> = &'a dyn Fn(Event) -> Result<FileAnswer>;

/// Configuration for one `run_turn` execution.
pub struct TurnConfig<'a> {
    pub person: &'a str,
    pub agent_home: &'a Path,
    pub proxy_addr: SocketAddr,
    pub provider: Provider,
    pub model: &'a str,
    pub session_id: &'a str,
    pub schema: &'a Path,
    pub allow_journal: bool,
    pub proxy_env: &'a [(String, String)],
    pub host: &'a dyn Host,
    pub cancel: &'a AtomicBool,
    pub emit: &'a dyn Fn(Event),
    pub ask_file: AskFile<'a>,
    /// `torq-agent-scope`, which every command is started through (none: a test's, without Landlock).
    pub scope: Option<&'a Path>,
    /// Ends what a command left running in the unit (the service's sweep), after each command.
    pub after_command: &'a dyn Fn(),
}

/// Build the closed list of tool specifications sent to the model.
pub fn tool_specs(allow_journal: bool) -> Vec<ToolSpec> {
    let mut specs = Vec::new();
    for t in Tool::ALL {
        if t == Tool::Journal && !allow_journal {
            continue;
        }
        let (desc, schema) = t.describe();
        specs.push(ToolSpec { name: t.name().into(), description: desc.into(), schema });
    }
    let (desc, schema) = Tool::Propose.describe();
    specs.push(ToolSpec { name: Tool::Propose.name().into(), description: desc.into(), schema });
    specs.push(ToolSpec {
        name: "run_command".into(),
        description: "Run a shell command inside the agent's sandbox (unprivileged, read-only system, network fenced through the model proxy, 30 s timeout).".into(),
        schema: json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "Shell command to run via /bin/sh -c" },
                "working_dir": { "type": "string", "description": "Optional working directory (defaults to agent home)" }
            },
            "required": ["command"],
            "additionalProperties": false
        }),
    });
    specs.push(ToolSpec {
        name: "read_file".into(),
        description: "Read a text file (up to 64 KiB). Files in the person's home (~/… or /home/<person>/…) require the person's approval; sensitive credential directories are refused.".into(),
        schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Absolute path or ~/relative path" },
                "reason": { "type": "string", "description": "Short explanation shown to the person if approval is required" }
            },
            "required": ["path", "reason"],
            "additionalProperties": false
        }),
    });
    specs.push(ToolSpec {
        name: "edit_file".into(),
        description: "Edit a text file by replacing an exact unique string (or creating a new file when old_text is empty). Files in the person's home require the person's approval; there, hidden files and folders (any part of the path starting with a dot), ~/bin, executable files and sensitive folders are always refused, and an existing file is changed in one exact place, never replaced whole. System configuration paths cannot be edited directly; use propose_change instead.".into(),
        schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Absolute path or ~/relative path" },
                "old_text": { "type": "string", "description": "Exact unique text to replace (empty to create a new file)" },
                "new_text": { "type": "string", "description": "Replacement text" },
                "reason": { "type": "string", "description": "Short explanation shown to the person if approval is required" }
            },
            "required": ["path", "old_text", "new_text", "reason"],
            "additionalProperties": false
        }),
    });
    specs
}

/// System prompt for TorqOS's internal OS agent, plus the person's standing instructions if any.
pub fn system_prompt(person: &str, instructions: Option<&str>) -> String {
    let mut prompt = format!(
        "You are TorqOS's internal system agent for {person}. \
         You run unprivileged as torq-agent-{person} inside a sandbox.\n\
         - Use TorqOS's tools to inspect configuration, alarms, hardware, ledger, journal (if enabled), and NixOS options.\n\
         - Never attempt to edit system configuration files directly; always use `propose_change`, which creates a reviewed proposal for {person} to approve.\n\
         - You may run bounded commands in your sandbox with `run_command`, and ask {person} to view or edit files in their home directory with `read_file` and `edit_file`.\n\
         - Keep answers clear, accurate, and concise."
    );
    if let Some(inst) = instructions {
        let trimmed = inst.trim();
        if !trimmed.is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(&torq_wire::agent::standing(trimmed));
        }
    }
    prompt
}

/// Execute one user question through the agentic loop, mutating `messages` in place.
/// Returns `Ok(true)` if completed normally, `Ok(false)` if stopped/cancelled.
pub fn run_turn(
    cfg: &TurnConfig<'_>,
    messages: &mut Vec<Message>,
    question: &str,
    context: Option<&str>,
    instructions: Option<&str>,
) -> Result<bool> {
    let user_text = match context {
        Some(ctx) if !ctx.trim().is_empty() => format!("[Attached context]\n{}\n\n{}", ctx.trim(), question.trim()),
        _ => question.trim().to_string(),
    };
    messages.push(Message::User { text: user_text });

    let specs = tool_specs(cfg.allow_journal);
    let system = system_prompt(cfg.person, instructions);
    let mut broker_session: Option<String> = None;

    for _step in 0..MAX_STEPS {
        if cfg.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let turn = match api::call_model(
            cfg.proxy_addr,
            cfg.provider,
            cfg.model,
            cfg.session_id,
            &system,
            messages,
            &specs,
            cfg.cancel,
            &|chunk: &str| {
                let c = clean(chunk);
                if !c.is_empty() {
                    (cfg.emit)(Event::Say { text: c });
                }
            },
        ) {
            Ok(t) => t,
            Err(e) if cfg.cancel.load(Ordering::Relaxed) || e.to_string().contains("stopped by user") => return Ok(false),
            Err(e) => return Err(e),
        };

        messages.push(Message::Assistant { text: turn.text.clone(), tool_calls: turn.tool_calls.clone() });
        if turn.tool_calls.is_empty() {
            return Ok(true);
        }

        for tc in &turn.tool_calls {
            if cfg.cancel.load(Ordering::Relaxed) {
                return Ok(false);
            }
            let output = execute_tool(cfg, tc, &mut broker_session);
            if cfg.cancel.load(Ordering::Relaxed) {
                return Ok(false);
            }
            messages.push(Message::Tool { call_id: tc.id.clone(), name: tc.name.clone(), output });
        }
    }

    (cfg.emit)(Event::Say { text: "\n[stopped: reached the maximum number of tool steps for one question]".into() });
    Ok(true)
}

fn friendly_tool_label(name: &str) -> String {
    match name {
        "read_journal" => "read the system journal",
        "hardware_facts" => "inspected hardware",
        "show_configuration" => "looked at the configuration",
        "show_ledger" => "read the change ledger",
        "show_alarms" => "checked system alarms",
        "nixos_option_docs" => "looked up NixOS options",
        "propose_change" => "proposed a configuration change",
        "run_command" => "ran a command",
        "read_file" => "read a file",
        "edit_file" => "edited a file",
        other => other,
    }
    .to_string()
}

fn execute_tool(
    cfg: &TurnConfig<'_>,
    tc: &ToolCall,
    broker_session: &mut Option<String>,
) -> String {
    (cfg.emit)(Event::Called { tool: friendly_tool_label(&tc.name) });

    // 1. TorqOS OS tools (closed enum in torq_agent::tools).
    let mut offered: Vec<Tool> = Tool::ALL.into_iter().filter(|t| *t != Tool::Journal || cfg.allow_journal).collect();
    offered.push(Tool::Propose);
    if let Some(os_tool) = Tool::named(&tc.name, &offered) {
        return run_os_tool(cfg, os_tool, &tc.input, broker_session);
    }

    // 2. Built-in ADR-064 harness tools.
    let res = match tc.name.as_str() {
        "run_command" => run_command_tool(cfg, &tc.input),
        "read_file" => read_file_tool(cfg, &tc.input),
        "edit_file" => edit_file_tool(cfg, &tc.input),
        other => Err(anyhow::anyhow!("unknown tool {other:?}")),
    };
    match res {
        Ok(out) => tools::truncate(&clean(&out), tools::MAX_OUTPUT),
        Err(e) => format!("error: {}", clean(&format!("{e:#}"))),
    }
}

fn run_os_tool(cfg: &TurnConfig<'_>, tool: Tool, args: &Value, broker_session: &mut Option<String>) -> String {
    let action = match tool.plan(args) {
        Ok(a) => a,
        Err(e) => return format!("error: {}", clean(&format!("{e:#}"))),
    };
    if tool == Tool::Propose && broker_session.is_none() {
        match cfg.host.session(&["start"]) {
            Ok(out) => {
                let id = out.trim().to_string();
                if !id.is_empty() {
                    *broker_session = Some(id);
                }
            }
            Err(e) => return format!("error: {}", clean(&format!("could not start broker session: {e:#}"))),
        }
    }
    let session = broker_session.as_deref().unwrap_or("");
    match tools::perform(&action, cfg.host, cfg.schema, session) {
        Ok(out) => {
            if tool == Tool::Propose {
                if let Proposed::Made(seq) = tools::proposed(&out) {
                    (cfg.emit)(Event::Proposed { seq });
                }
            }
            out
        }
        Err(e) => format!("error: {}", clean(&format!("{e:#}"))),
    }
}

/// The folders a command may write in (`torq-agent-scope --write-only`): the agent's home, its own temporary folders,
/// and the null device. Never what the service keeps (its conversation, in its state directory), nothing of the system.
const WRITABLE: [&str; 4] = ["/tmp", "/var/tmp", "/dev/shm", "/dev/null"];

fn run_command_tool(cfg: &TurnConfig<'_>, args: &Value) -> Result<String> {
    let obj = args.as_object().context("arguments must be an object")?;
    let command = obj.get("command").and_then(Value::as_str).context("missing `command`")?;
    if command.trim().is_empty() {
        bail!("command is empty");
    }
    // Where it runs: the agent's home, or a folder in it or in /tmp, nowhere else.
    let cwd = match obj.get("working_dir").and_then(Value::as_str) {
        Some(dir) if !dir.trim().is_empty() => {
            let d = Path::new(dir).canonicalize().with_context(|| format!("working_dir {dir:?}"))?;
            let inside = |root: &Path| root.canonicalize().is_ok_and(|r| d.starts_with(r));
            if !inside(cfg.agent_home) && !inside(Path::new("/tmp")) {
                bail!("working_dir {dir:?}: a command runs in the agent's home or /tmp only");
            }
            d
        }
        _ => cfg.agent_home.to_path_buf(),
    };
    // Through torq-agent-scope: a Landlock domain of its own nested in the service's, so the command signals nothing of
    // the service's (no SIGSTOP of it) and writes nowhere but the agent's home and its temporary folders (the saved
    // conversation is not its to change). Without the scope (a test's), the command runs as it is.
    let mut cmd = match cfg.scope {
        Some(scope) => {
            let mut c = Command::new(scope);
            c.arg("--write-only").arg(cfg.agent_home);
            for w in WRITABLE {
                c.args(["--write-only", w]);
            }
            c.args(["--", "/bin/sh", "-c", command]);
            c
        }
        None if !cfg!(test) => bail!("the command could not be kept to the agent's own folders (torq-agent-scope is not beside the service): not run"),
        None => {
            let mut c = Command::new("/bin/sh");
            c.args(["-c", command]);
            c
        }
    };
    cmd.current_dir(&cwd)
        .env_clear()
        .env("PATH", "/run/current-system/sw/bin:/usr/bin:/bin")
        .env("HOME", cfg.agent_home)
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .env("LANG", "C.UTF-8");
    for (k, v) in cfg.proxy_env {
        cmd.env(k, v);
    }
    let out = bounded_cancel(cmd, tools::MAX_PROGRAM_BYTES, tools::PROGRAM_TIMEOUT, cfg.cancel);
    // Whatever it left running (a process in a session of its own, out of the group's kill) is ended now, not at Stop.
    (cfg.after_command)();
    out
}

/// Run `cmd` in its own process group with byte cap, timeout, and live cancellation via `cancel`.
pub fn bounded_cancel(mut cmd: Command, cap: usize, timeout: Duration, cancel: &AtomicBool) -> Result<String> {
    use std::os::unix::process::CommandExt;
    let mut child = cmd.process_group(0).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let group = rustix::process::Pid::from_child(&child);
    let buf = Arc::new(Mutex::new(Vec::new()));
    let full = Arc::new(AtomicBool::new(false));
    let (done, finished) = mpsc::channel();
    let pipes: Vec<Box<dyn Read + Send>> = vec![
        Box::new(child.stdout.take().context("its output")?),
        Box::new(child.stderr.take().context("its errors")?),
    ];
    for mut pipe in pipes {
        let (buf, full, done) = (buf.clone(), full.clone(), done.clone());
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let mut b = buf.lock().unwrap_or_else(|e| e.into_inner());
                let room = cap.saturating_sub(b.len());
                b.extend_from_slice(&chunk[..n.min(room)]);
                if n > room {
                    full.store(true, Ordering::Relaxed);
                    break;
                }
            }
            let _ = done.send(());
        });
    }
    drop(done);
    let deadline = Instant::now() + timeout;
    let mut why = None;
    let mut closed = 0;
    while closed < 2 {
        if cancel.load(Ordering::Relaxed) {
            why = Some("stopped by user".to_string());
            break;
        }
        if full.load(Ordering::Relaxed) {
            why = Some(format!("more than {cap} bytes"));
            break;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            why = Some(format!("still running after {} s", timeout.as_secs()));
            break;
        }
        match finished.recv_timeout(left.min(Duration::from_millis(50))) {
            Ok(()) => closed += 1,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if why.is_some() {
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        let _ = child.kill();
    }
    let status = child.wait()?;
    let mut text = String::from_utf8_lossy(&buf.lock().unwrap_or_else(|e| e.into_inner())).into_owned();
    match why {
        Some(w) => text.push_str(&format!("\n[stopped: {w}]\n")),
        None if !status.success() => text.push_str(&format!("\n[exited with {status}]\n")),
        None => {}
    }
    Ok(text)
}

/// A file request's id: unique for as long as the service runs, so an answer to an earlier question's request is
/// never taken for a later one's.
fn next_file_id() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    static START: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
    let start = START.get_or_init(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    format!("f{start:x}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Classify whether `raw_path` refers to `<person>`'s home directory, returning its normalized
/// relative path if so (e.g. `"~/notes.txt"` or `"/home/alice/notes.txt"` -> `Some("notes.txt")`).
pub fn person_home_rel(person: &str, raw_path: &str) -> Result<Option<String>> {
    let p = raw_path.trim();
    if p.is_empty() || p.contains('\0') || p.len() > MAX_PATH {
        bail!("invalid path");
    }
    let prefix = format!("/home/{person}");
    let rel_raw = if let Some(r) = p.strip_prefix("~/") {
        Some(r)
    } else if p == "~" {
        Some("")
    } else if p == prefix {
        Some("")
    } else if let Some(r) = p.strip_prefix(&format!("{prefix}/")) {
        Some(r)
    } else {
        None
    };
    let Some(rel_raw) = rel_raw else {
        return Ok(None);
    };
    // Refuse any parent traversal or root component in the relative path.
    let mut parts = Vec::new();
    for c in Path::new(rel_raw).components() {
        match c {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("path {raw_path:?} may not contain `..` or root traversal")
            }
        }
    }
    Ok(Some(parts.join("/")))
}

/// System/configuration prefixes that `edit_file` always refuses (must use `propose_change`).
fn is_system_config_path(path: &str) -> bool {
    let p = Path::new(path);
    ["/etc", "/var/lib/torq", "/usr", "/nix", "/boot", "/run", "/sys", "/proc", "/dev"]
        .iter()
        .any(|prefix| p.starts_with(prefix))
}

fn read_file_tool(cfg: &TurnConfig<'_>, args: &Value) -> Result<String> {
    let obj = args.as_object().context("arguments must be an object")?;
    let path = obj.get("path").and_then(Value::as_str).context("missing `path`")?;
    let reason = obj.get("reason").and_then(Value::as_str).unwrap_or("read file");

    if let Some(rel) = person_home_rel(cfg.person, path)? {
        if sensitive_home_path(&rel) {
            bail!("refused: {path} is inside a sensitive directory in {}'s home and cannot be read by the agent", cfg.person);
        }
        let id = next_file_id();
        let req = Event::FileRequest {
            id,
            op: FileOp::Read,
            path: format!("~/{rel}"),
            reason: clean(reason).chars().take(200).collect(),
            old_text: None,
            new_text: None,
        };
        let ans = (cfg.ask_file)(req)?;
        if !ans.approved {
            bail!("{} denied reading ~/{rel}{}", cfg.person, ans.error.map(|e| format!(": {e}")).unwrap_or_default());
        }
        if let Some(err) = ans.error {
            bail!("could not read ~/{rel}: {err}");
        }
        return Ok(ans.content.unwrap_or_default());
    }

    // Refuse other users' homes or /root directly.
    let p = Path::new(path);
    if !p.is_absolute() {
        // Resolve relative path inside agent's own home.
        return read_local_file(&cfg.agent_home.join(p));
    }
    if p.starts_with("/home") || p.starts_with("/root") {
        bail!("refused: {path} is outside this agent's sandbox");
    }
    read_local_file(p)
}

fn read_local_file(path: &Path) -> Result<String> {
    use rustix::fs::OFlags;
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(OFlags::NONBLOCK.bits() as i32)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    anyhow::ensure!(f.metadata()?.is_file(), "{} is not a regular file", path.display());
    let mut buf = Vec::new();
    f.take(MAX_FILE_BYTES as u64 + 1).read_to_end(&mut buf)?;
    let cut = buf.len() > MAX_FILE_BYTES;
    if cut {
        buf.truncate(MAX_FILE_BYTES);
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if cut {
        text.push_str(&format!("\n[truncated at {} KiB]", MAX_FILE_BYTES / 1024));
    }
    Ok(text)
}

fn edit_file_tool(cfg: &TurnConfig<'_>, args: &Value) -> Result<String> {
    let obj = args.as_object().context("arguments must be an object")?;
    let path = obj.get("path").and_then(Value::as_str).context("missing `path`")?;
    let old_text = obj.get("old_text").and_then(Value::as_str).context("missing `old_text`")?;
    let new_text = obj.get("new_text").and_then(Value::as_str).context("missing `new_text`")?;
    let reason = obj.get("reason").and_then(Value::as_str).unwrap_or("edit file");

    if old_text.len() > MAX_FILE_BYTES || new_text.len() > MAX_FILE_BYTES {
        bail!("edit text exceeds {} KiB limit", MAX_FILE_BYTES / 1024);
    }
    if is_system_config_path(path) {
        bail!("System configuration cannot be edited directly ({path}); use `propose_change` to propose a configuration change through torq-broker.");
    }

    if let Some(rel) = person_home_rel(cfg.person, path)? {
        if sensitive_home_path(&rel) {
            bail!("refused: {path} is inside a sensitive directory in {}'s home and cannot be edited by the agent", cfg.person);
        }
        if runs_as_person(&rel) {
            bail!("refused: {path} is hidden, or in ~/bin: what is there can run as {}, so the agent may not edit it (they can, themselves)", cfg.person);
        }
        let id = next_file_id();
        let req = Event::FileRequest {
            id,
            op: FileOp::Edit,
            path: format!("~/{rel}"),
            reason: clean(reason).chars().take(200).collect(),
            old_text: Some(old_text.to_string()),
            new_text: Some(new_text.to_string()),
        };
        let ans = (cfg.ask_file)(req)?;
        if !ans.approved {
            bail!("{} denied editing ~/{rel}{}", cfg.person, ans.error.map(|e| format!(": {e}")).unwrap_or_default());
        }
        if let Some(err) = ans.error {
            bail!("could not edit ~/{rel}: {err}");
        }
        return Ok(ans.content.unwrap_or_else(|| format!("Edited ~/{rel}.")));
    }

    // Outside the person's home: only inside the agent's own home or /tmp, and done there through a handle on that
    // folder that no link can lead out of (`openat2`, beneath it, no link followed): a process a command left
    // running cannot swap a folder for a link to what the service keeps between a check and the write (the security
    // reader, 2026-12-10).
    let target = if Path::new(path).is_absolute() { PathBuf::from(path) } else { cfg.agent_home.join(path) };
    for root in [cfg.agent_home.to_path_buf(), PathBuf::from("/tmp")] {
        let Ok(root) = root.canonicalize() else { continue };
        if let Ok(rel) = target.strip_prefix(&root) {
            return apply_local_edit(&root, rel, old_text, new_text);
        }
    }
    bail!("refused: the agent may only edit files directly in its own home or /tmp, or ask {} to edit a file in ~/", cfg.person)
}

/// Replace `old_text` by `new_text` in the file `rel` beneath `root` (or make it, `old_text` empty and no file there),
/// every step through handles opened beneath `root` with no link followed, the new text written beside it and put in
/// place by a rename that never leaves the folder.
fn apply_local_edit(root: &Path, rel: &Path, old_text: &str, new_text: &str) -> Result<String> {
    use rustix::fs::{openat2, renameat, Mode, OFlags, ResolveFlags};
    use std::io::Write;
    let beneath = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    let shown = root.join(rel);
    let name = rel.file_name().context("path has no file name")?;
    let parent = rel.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if rel.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
        bail!("{}: not a plain path beneath {}", shown.display(), root.display());
    }
    let rootfd = rustix::fs::open(root, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
    let dir = openat2(&rootfd, parent, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), beneath)
        .with_context(|| format!("{}: its folder is not one beneath {} (a link?)", shown.display(), root.display()))?;
    let current = match openat2(&dir, name, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty(), beneath) {
        Ok(fd) => {
            let f = std::fs::File::from(fd);
            anyhow::ensure!(f.metadata()?.is_file(), "{} is not a regular file", shown.display());
            let mut text = String::new();
            std::io::Read::read_to_string(&mut std::io::Read::take(f, MAX_FILE_BYTES as u64 + 1), &mut text)?;
            anyhow::ensure!(text.len() <= MAX_FILE_BYTES, "file exceeds {} KiB", MAX_FILE_BYTES / 1024);
            Some(text)
        }
        Err(rustix::io::Errno::NOENT) => None,
        Err(e) => return Err(e).with_context(|| format!("opening {}", shown.display())),
    };
    let updated = match (current, old_text.is_empty()) {
        (None, true) => new_text.to_string(),
        (None, false) => bail!("{} is not there, so there is nothing to replace in it", shown.display()),
        (Some(_), true) => bail!("{} is already there: name the exact text to replace in it", shown.display()),
        (Some(cur), false) => match cur.matches(old_text).count() {
            0 => bail!("old_text was not found in {}", shown.display()),
            1 => cur.replacen(old_text, new_text, 1),
            n => bail!("old_text matched {n} places in {}; provide more surrounding context", shown.display()),
        },
    };
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let tmp = format!(".torq-edit-{}-{stamp}", std::process::id());
    let fd = openat2(&dir, tmp.as_str(), OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::from_raw_mode(0o600), beneath)?;
    let mut out = std::fs::File::from(fd);
    let written = out.write_all(updated.as_bytes()).and_then(|()| out.sync_all()).map_err(anyhow::Error::from).and_then(|()| renameat(&dir, tmp.as_str(), &dir, name).map_err(anyhow::Error::from));
    if written.is_err() {
        let _ = rustix::fs::unlinkat(&dir, tmp.as_str(), rustix::fs::AtFlags::empty());
    }
    written.with_context(|| format!("writing {}", shown.display()))?;
    Ok(format!("Updated {}.", shown.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    struct FakeHost;
    impl Host for FakeHost {
        fn run(&self, _program: &Path, _args: &[String]) -> Result<String> {
            Ok("all clear".into())
        }
        fn propose(&self, _script: &str, _session: &str) -> Result<String> {
            Ok("proposed as #42".into())
        }
        fn session(&self, _args: &[&str]) -> Result<String> {
            Ok("ses-test-1".into())
        }
    }

    fn mock_sequence(responses: Vec<String>) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for body in responses {
                let (mut s, _) = listener.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    let n = r.read_line(&mut line).unwrap();
                    if n == 0 || line == "\r\n" || line == "\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut req_body = vec![0u8; content_len];
                let _ = r.read_exact(&mut req_body);
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                s.write_all(resp.as_bytes()).unwrap();
            }
        });
        addr
    }

    #[test]
    fn person_home_classification_and_traversal_refusal() {
        assert_eq!(person_home_rel("alice", "~/notes.txt").unwrap().as_deref(), Some("notes.txt"));
        assert_eq!(person_home_rel("alice", "/home/alice/a/b.txt").unwrap().as_deref(), Some("a/b.txt"));
        assert_eq!(person_home_rel("alice", "/home/bob/notes.txt").unwrap(), None);
        assert_eq!(person_home_rel("alice", "/tmp/x").unwrap(), None);
        assert!(person_home_rel("alice", "~/../bob/secret").is_err());
        assert!(person_home_rel("alice", "/home/alice/a/../../etc/passwd").is_err());
    }

    #[test]
    fn harness_runs_shell_propose_and_asks_person_for_home_files() {
        let dir = tempfile::tempdir().unwrap();
        let schema = dir.path().join("schema.json");
        std::fs::write(&schema, r#"{"settings":[]}"#).unwrap();

        let step1 = json!({
            "content": [
                {"type": "tool_use", "id": "t1", "name": "run_command", "input": {"command": "echo hi-sandbox"}},
                {"type": "tool_use", "id": "t2", "name": "read_file", "input": {"path": "~/notes.txt", "reason": "check notes"}},
                {"type": "tool_use", "id": "t3", "name": "edit_file", "input": {"path": "/etc/hosts", "old_text": "a", "new_text": "b", "reason": "bad"}},
                {"type": "tool_use", "id": "t4", "name": "propose_change", "input": {"reason": "add htop", "set": [{"path": "users alice packages", "value": "htop"}]}}
            ]
        })
        .to_string();
        let step2 = json!({
            "content": [{"type": "text", "text": "All done."}]
        })
        .to_string();

        let addr = mock_sequence(vec![step1, step2]);
        let cancel = AtomicBool::new(false);
        let events = Mutex::new(Vec::new());
        let file_asked = Mutex::new(Vec::new());

        let cfg = TurnConfig {
            person: "alice",
            agent_home: dir.path(),
            proxy_addr: addr,
            provider: Provider::Anthropic,
            model: "claude-test",
            session_id: "torq-test-1",
            schema: &schema,
            allow_journal: false,
            proxy_env: &[],
            host: &FakeHost,
            cancel: &cancel,
            emit: &|e| events.lock().unwrap().push(e),
            scope: None,
            after_command: &|| {},
            ask_file: &|req| {
                file_asked.lock().unwrap().push(req);
                Ok(FileAnswer { approved: true, content: Some("secret-note-from-alice".into()), error: None })
            },
        };

        let mut msgs = Vec::new();
        let ok = run_turn(&cfg, &mut msgs, "help me", None, Some("Be brief.")).unwrap();
        assert!(ok);
        assert_eq!(file_asked.lock().unwrap().len(), 1);
        let evs = events.lock().unwrap();
        assert!(evs.iter().any(|e| matches!(e, Event::Proposed { seq: 42 })));
        assert!(evs.iter().any(|e| matches!(e, Event::Say { text } if text.contains("All done."))));
        // Verify /etc/hosts edit was refused and redirected to propose_change.
        let etc_result = msgs.iter().find_map(|m| match m {
            Message::Tool { call_id, output, .. } if call_id == "t3" => Some(output.as_str()),
            _ => None,
        });
        assert!(etc_result.is_some_and(|c| c.starts_with("error:") && c.contains("propose_change")));
    }


    /// A command runs through torq-agent-scope (the security reader, 2026-12-10): it writes in the agent's home and /tmp
    /// and nowhere else (not what the service keeps), and it signals nothing outside what it started (not the service).
    #[test]
    fn a_command_is_kept_to_the_agents_folders_and_signals_nothing_of_the_service() {
        let scope = std::env::current_exe().unwrap().parent().and_then(|d| d.parent()).unwrap().join("torq-agent-scope");
        assert!(scope.is_file(), "built with the tests: {}", scope.display());
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        // What the service keeps is outside /tmp, as /var/lib/torq-agent-memory is.
        let outside = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let kept = outside.path().join("kept");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&kept).unwrap();
        let schema = dir.path().join("schema.json");
        let cancel = AtomicBool::new(false);
        let swept = AtomicBool::new(false);
        let cfg = TurnConfig {
            person: "alice",
            agent_home: &home,
            proxy_addr: "127.0.0.1:1".parse().unwrap(),
            provider: Provider::Anthropic,
            model: "m",
            session_id: "s",
            schema: &schema,
            allow_journal: false,
            proxy_env: &[],
            host: &FakeHost,
            cancel: &cancel,
            emit: &|_| {},
            ask_file: &|_| bail!("not asked"),
            scope: Some(&scope),
            after_command: &|| swept.store(true, Ordering::SeqCst),
        };
        let run = |c: String| run_command_tool(&cfg, &json!({ "command": c })).unwrap();
        let out = run(format!("echo in-home > {h}/a && echo ok-home; echo kept > {k}/history.json && echo WROTE-KEPT; kill -0 $PPID && echo SIGNALLED-PARENT; echo done", h = home.display(), k = kept.display()));
        assert!(out.contains("ok-home") && out.contains("done"), "{out}");
        assert!(!out.contains("WROTE-KEPT") && !kept.join("history.json").exists(), "the service's own folder is not the command's: {out}");
        assert!(!out.contains("SIGNALLED-PARENT"), "the command signals nothing it did not start: {out}");
        assert!(swept.load(Ordering::SeqCst), "what it left is swept after it");
        // Its working folder: the agent's home or /tmp, nothing else.
        assert!(run_command_tool(&cfg, &json!({ "command": "true", "working_dir": kept.display().to_string() })).is_err());
    }

    /// The agent's own edits, in its home: made beneath it with no link followed, so a folder swapped for a link to what
    /// the service keeps leads nowhere (the security reader, 2026-12-10); a file there is changed, never replaced whole.
    #[test]
    fn the_agents_own_edits_follow_no_link_out_of_its_home() {
        let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let outside = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        std::fs::write(outside.path().join("history.json"), "kept").unwrap();
        std::os::unix::fs::symlink(outside.path(), home.path().join("x")).unwrap();
        assert!(apply_local_edit(home.path(), Path::new("x/history.json"), "kept", "forged").is_err());
        assert!(apply_local_edit(home.path(), Path::new("x/new.json"), "", "planted").is_err());
        assert_eq!(std::fs::read_to_string(outside.path().join("history.json")).unwrap(), "kept");
        assert!(!outside.path().join("new.json").exists());
        std::os::unix::fs::symlink(outside.path().join("history.json"), home.path().join("y")).unwrap();
        assert!(apply_local_edit(home.path(), Path::new("y"), "kept", "forged").is_err(), "the file itself a link");
        apply_local_edit(home.path(), Path::new("notes.txt"), "", "one\n").unwrap();
        assert!(apply_local_edit(home.path(), Path::new("notes.txt"), "", "replaced").is_err(), "never replaced whole");
        apply_local_edit(home.path(), Path::new("notes.txt"), "one", "two").unwrap();
        assert_eq!(std::fs::read_to_string(home.path().join("notes.txt")).unwrap(), "two\n");
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 3, "x, y, notes.txt: nothing left beside it");
    }
    #[test]
    fn sensitive_home_paths_are_refused_without_asking_the_person() {
        let dir = tempfile::tempdir().unwrap();
        let schema = dir.path().join("schema.json");
        let cancel = AtomicBool::new(false);
        let asked = AtomicBool::new(false);
        let cfg = TurnConfig {
            person: "alice",
            agent_home: dir.path(),
            proxy_addr: "127.0.0.1:1".parse().unwrap(),
            provider: Provider::Anthropic,
            model: "m",
            session_id: "s",
            schema: &schema,
            allow_journal: false,
            proxy_env: &[],
            host: &FakeHost,
            cancel: &cancel,
            emit: &|_| {},
            scope: None,
            after_command: &|| {},
            ask_file: &|_| {
                asked.store(true, Ordering::SeqCst);
                Ok(FileAnswer { approved: true, content: None, error: None })
            },
        };
        let err = read_file_tool(&cfg, &json!({"path": "~/.ssh/id_ed25519", "reason": "peek"})).unwrap_err();
        assert!(err.to_string().contains("sensitive directory"), "{err}");
        assert!(!asked.load(Ordering::SeqCst), "person must not even be prompted for ~/.ssh");
    }
}
