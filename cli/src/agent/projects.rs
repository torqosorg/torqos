//! `torq ai <harness> [project]` (ADR-062 10): a harness, for the person, in one of their projects' VM.
//!
//! The project named, or the one whose folder the person is in; none, and they are asked once whether to make the
//! folder they are in a project (`set users <you> agent project <name> folder <path>`, committed as them, their own
//! decision: the broker checks it). The first time, the account their projects' VMs run as (`torq-project-<person>`,
//! never their agent's `torq-agent-<person>`: modules/agent-guest.nix) is given the folder (its ACLs, as `torq agent run
//! --share` gives them, set by the person while the project's VM is stopped: then nothing of that account's can be in
//! the folder, and its programs on the host cannot reach a home). Their agent is given nothing of it. Then the VM is started (the person's own unit, by
//! polkit's leave), and the person's terminal attached to the harness in it: `ssh` through the session's bridge with
//! that start's key, into a tmux session named for the harness, in the folder, so that closing the terminal leaves
//! it running and `torq ai` attaches to it again.
//!
//! `torq ai --pipe <socket>`: what `ssh` is given as its ProxyCommand: its input to the socket, the socket to its output.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;
use torq_wire::projects::{self, Project};

/// The harnesses TorqOS knows, by the words a person may type, and the program each runs.
const HARNESSES: &[(&str, &str, &str, &str)] = &[("claude-code", "claude", "Claude Code", "claude"), ("opencode", "opencode", "opencode", "opencode")];

const CONFIG: &str = "/var/lib/torq/config";
const SESSIONS: &str = "/run/torq-session";
/// The harnesses this machine serves in projects' VMs (modules/agent-projects.nix writes it).
const ENABLED: &str = "/etc/torq/agent-projects.json";
/// What the account a person's projects' VMs run as is named: `torq-project-<person>` (modules/agent-guest.nix).
const PROJECT_PREFIX: &str = "torq-project-";

/// The account `person`'s projects' VMs run as: the one given a project's folder. Never their agent's account, which
/// is given nothing of a project (the audit of 2026-12-18, M1).
pub fn projects_account(person: &str) -> String {
    format!("{PROJECT_PREFIX}{person}")
}
const SYSTEMCTL: &str = "/run/current-system/sw/bin/systemctl";
const SSH: &str = "/run/current-system/sw/bin/ssh";
/// How long a VM has to make its session's bridge after it is started.
const SESSION_WAIT: std::time::Duration = std::time::Duration::from_secs(90);

/// A harness, by any word a person may type for it: (its word in the configuration, what it is called, its program).
pub fn harness(word: &str) -> Option<(&'static str, &'static str, &'static str)> {
    HARNESSES.iter().find(|(id, short, _, _)| *id == word || *short == word).map(|(id, _, name, program)| (*id, *name, *program))
}

/// The project whose folder `here` is in (the folder itself or below it), if one is.
pub fn project_of<'a>(projects: &'a [Project], here: &Path) -> Option<&'a Project> {
    projects.iter().find(|p| here.starts_with(&p.folder))
}

/// A project's name made from its folder's: letters, digits, `_`, `.` and `-` kept, anything else a `-`, beginning
/// with a letter, a digit or `_`; one already taken gets `-2`, `-3`, ….
pub fn name_for(folder: &Path, taken: &[Project]) -> String {
    let base: String = folder.file_name().map(|n| n.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() || "_.-".contains(c) { c } else { '-' }).collect()).unwrap_or_default();
    let base = base.trim_start_matches(['-', '.']).chars().take(48).collect::<String>();
    let base = if base.is_empty() || !projects::name_ok(&base) { "project".to_string() } else { base };
    let free = |n: &str| !taken.iter().any(|p| p.name == n);
    if free(&base) {
        return base;
    }
    (2..).map(|i| format!("{base}-{i}")).find(|n| free(n)).unwrap_or(base)
}

/// What the person's terminal runs in the guest: the harness in a tmux session named for it, in the folder, attached
/// to again where it runs already.
pub fn remote_command(harness_id: &str, program: &str, folder: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    format!("exec tmux new-session -A -s {} -c {} {}", q(harness_id), q(folder), q(program))
}

/// `torq ai …`, from the shell's entry.
pub fn ai(args: &[String]) -> Result<i32> {
    match args {
        [p, socket] if p == "--pipe" => pipe(Path::new(socket)).map(|()| 0),
        [h] => start(h, None),
        [h, project] => start(h, Some(project)),
        _ => bail!("usage: torq ai <harness> [project]   (claude, opencode): a harness in your project's folder, in a VM of its own"),
    }
}

fn start(word: &str, named: Option<&str>) -> Result<i32> {
    let (id, name, program) = harness(word).with_context(|| format!("{word}: not a harness TorqOS knows (claude, opencode)"))?;
    let me = crate::me()?;
    if super::is_agent(&me) || me.starts_with(PROJECT_PREFIX) {
        bail!("this is an agent's account already ({me}): only a person starts a harness in a project of theirs");
    }
    // What modules/agent-projects.nix writes: the harnesses this machine serves in projects' VMs.
    let enabled = std::fs::read_to_string(ENABLED).unwrap_or_default();
    if !serde_json::from_str::<serde_json::Value>(&enabled).ok().and_then(|v| v["harnesses"].as_array().cloned()).unwrap_or_default().iter().any(|h| h == id) {
        bail!("{name} is not enabled on this machine: an administrator enables it (`set torq agent projects harness {id} enable true`, then commit)");
    }
    let passwd = std::fs::read_to_string("/etc/passwd").context("reading /etc/passwd")?;
    let (uid, home) = passwd
        .lines()
        .find_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            (f.len() >= 7 && f[0] == me).then(|| Some((f[2].parse::<u32>().ok()?, f[5].to_string()))).flatten()
        })
        .context("you are not in /etc/passwd")?;
    let file = Path::new(CONFIG).join("users").join(&me).join(projects::FILE);
    let mine = match std::fs::read(&file) {
        Ok(b) => projects::parse(&b, Some(&home)).map_err(|why| anyhow::anyhow!("{}: {why}", file.display()))?,
        Err(_) => Vec::new(),
    };
    let project = match named {
        Some(n) => mine.iter().find(|p| p.name == n).cloned().with_context(|| format!("you have no project {n} (show configuration users {me} agent)"))?,
        None => {
            let here = std::env::current_dir().context("the folder you are in")?;
            match project_of(&mine, &here) {
                Some(p) => p.clone(),
                None => make(&me, &home, uid, &here, id, name, &mine)?,
            }
        }
    };
    // The account the project's VM runs as: the folder is given to it, and never to the person's agent.
    let account = projects_account(&me);
    // The folder given to that account, the first time, while its VM is stopped.
    if !super::shared_before(Path::new(&project.folder), &account) {
        let unit = format!("torq-project-{me}@{}.service", project.name);
        let active = Command::new(SYSTEMCTL).args(["is-active", "--quiet", &unit]).status().is_ok_and(|s| s.success());
        if active {
            bail!("{} is not given to your projects' VMs yet and its VM runs: stop it first (systemctl stop {unit})", project.folder);
        }
        super::share_acls(Path::new(&project.folder), uid, &account, &me)?;
        eprintln!("{} is given to this project's VM (what runs there can read and change what is in it, and nothing else of yours).", project.folder);
    }
    let unit = format!("torq-project-{me}@{}.service", project.name);
    let started = Command::new(SYSTEMCTL).args(["start", &unit]).status().context("starting the project's VM")?;
    if !started.success() {
        bail!("{}'s VM did not start: journalctl -u {unit} -u torq-project-prepare-{me}@{} says why", project.name, project.name);
    }
    let session = Path::new(SESSIONS).join(&me).join(&project.name);
    let socket = session.join("session.sock");
    let key = session.join("key");
    let until = std::time::Instant::now() + SESSION_WAIT;
    while !(socket.exists() && key.exists()) {
        if std::time::Instant::now() > until {
            bail!("{}'s VM made no session within {} s: journalctl -u {unit}", project.name, SESSION_WAIT.as_secs());
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let me_exe = std::env::current_exe().context("this program's own path")?;
    let proxy = format!("ProxyCommand={} ai --pipe {}", me_exe.display(), socket.display());
    use std::os::unix::process::CommandExt;
    // Its sshd is new at every start, and reached only through the bridge, in a folder of the person's alone: no
    // host key to remember. Tried again while it boots.
    let err = Command::new(SSH)
        .args(["-F", "/dev/null", "-t", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null", "-o", "LogLevel=ERROR", "-o", "ConnectionAttempts=30", "-o", &proxy, "-i"])
        .arg(&key)
        .arg("root@project")
        .arg(remote_command(id, program, &project.folder))
        .exec();
    Err(err).context("running ssh")
}

/// The folder the person is in, made a project, if they say so: inside their home, not the home itself or a hidden
/// folder of it, theirs (torq agent run's rules), not inside another project; committed as them.
fn make(me: &str, home: &str, uid: u32, here: &Path, id: &str, name: &str, mine: &[Project]) -> Result<Project> {
    let dir = super::checked_share(here, Path::new(home), uid)?;
    let folder = dir.to_str().filter(|f| projects::folder_ok(f)).with_context(|| format!("{}: not a folder's path a project can have", dir.display()))?.to_string();
    if let Some(p) = mine.iter().find(|p| Path::new(&p.folder).starts_with(&folder)) {
        bail!("{folder} holds your project {} ({}): a folder is one project's", p.name, p.folder);
    }
    let project = name_for(&dir, mine);
    eprint!("Start {name} in {folder}, in a VM of its own? It works in this folder and nowhere else of yours, reaching the web (recorded), as project {project}. [y/N] ");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).context("reading your answer")?;
    let answer = answer.trim();
    if !(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")) {
        bail!("nothing started");
    }
    let q = crate::tree::quote;
    let line = format!(
        "configure; set users {me} agent project {project} folder {}; set users {me} agent project {project} harness {id}; commit comment {}",
        q(&folder),
        q(&format!("Project {project}: {folder}, for {name}"))
    );
    let me_exe = std::env::current_exe().context("this program's own path")?;
    let done = Command::new(me_exe).args(["-c", &line]).status().context("committing the project")?;
    if !done.success() {
        bail!("the project was not made (above, why)");
    }
    Ok(Project { name: project, folder, harness: Some(id.to_string()) })
}

/// Its input to `socket`, `socket` to its output, until both have ended.
fn pipe(socket: &Path) -> Result<()> {
    let s = std::os::unix::net::UnixStream::connect(socket).with_context(|| format!("connecting to {}", socket.display()))?;
    let mut to = s.try_clone()?;
    let up = std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut to);
        let _ = to.shutdown(std::net::Shutdown::Write);
    });
    let mut from = s;
    std::io::copy(&mut from, &mut std::io::stdout().lock())?;
    let _ = up.join();
    Ok(())
}

/// The session folder of `me`'s `project` (for a test's eyes).
pub fn session_folder(me: &str, project: &str) -> PathBuf {
    Path::new(SESSIONS).join(me).join(project)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, folder: &str) -> Project {
        Project { name: name.into(), folder: folder.into(), harness: None }
    }

    #[test]
    fn harnesses_by_the_words_a_person_types() {
        assert_eq!(harness("claude"), Some(("claude-code", "Claude Code", "claude")));
        assert_eq!(harness("claude-code"), Some(("claude-code", "Claude Code", "claude")));
        assert_eq!(harness("opencode"), Some(("opencode", "opencode", "opencode")));
        assert_eq!(harness("aider"), None);
    }

    #[test]
    fn the_project_a_folder_is_in() {
        let mine = [p("web", "/home/alice/code/web"), p("api", "/home/alice/code/api")];
        assert_eq!(project_of(&mine, Path::new("/home/alice/code/web")).map(|p| p.name.as_str()), Some("web"));
        assert_eq!(project_of(&mine, Path::new("/home/alice/code/web/src/ui")).map(|p| p.name.as_str()), Some("web"));
        assert_eq!(project_of(&mine, Path::new("/home/alice/code/web2")), None, "a name that begins the same is another folder");
        assert_eq!(project_of(&mine, Path::new("/home/alice/code")), None);
    }

    #[test]
    fn a_name_from_its_folder() {
        let mine = [p("web", "/home/alice/a/web"), p("web-2", "/home/alice/b/web")];
        assert_eq!(name_for(Path::new("/home/alice/My Notes"), &[]), "My-Notes");
        assert_eq!(name_for(Path::new("/home/alice/c/web"), &mine), "web-3");
        assert_eq!(name_for(Path::new("/home/alice/.hidden"), &[]), "hidden");
        assert_eq!(name_for(Path::new("/home/alice/config"), &[]), "project", "torqcli's own word is no name");
        assert_eq!(name_for(Path::new("/home/alice/äöü"), &[]), "project");
        assert!(projects::name_ok(&name_for(Path::new("/home/alice/x y;z"), &[])));
    }

    #[test]
    fn what_the_terminal_runs_in_the_guest() {
        assert_eq!(remote_command("claude-code", "claude", "/home/alice/My Code/web"), "exec tmux new-session -A -s 'claude-code' -c '/home/alice/My Code/web' 'claude'");
        assert_eq!(remote_command("opencode", "opencode", "/home/alice/it's"), "exec tmux new-session -A -s 'opencode' -c '/home/alice/it'\\''s' 'opencode'");
        assert_eq!(session_folder("alice", "web"), Path::new("/run/torq-session/alice/web"));
        // The folder is given to the account the VMs run as, never to the person's agent.
        assert_eq!(projects_account("alice"), "torq-project-alice");
        assert_ne!(projects_account("alice"), crate::agent::agent_of("alice"));
    }
}
