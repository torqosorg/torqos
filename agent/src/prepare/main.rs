//! `torq-project-prepare` (ADR-062 2), root's part of a project's VM, run by a unit of its own that the VM's unit
//! requires (torq-project-prepare-<person>@<project>, modules/agent-guest.nix): the only part that runs as root.
//!
//!   torq-project-prepare start <person> <project>    the project's folder, checked, bound where the VM's unit finds it
//!   torq-project-prepare stop <person> <project>     that undone
//!
//! `start`: the project as the person's own projects file names it (users/<person>/projects.json, in the
//! configuration: the broker's to write, the person's alone to change), its folder inside their home as the
//! accounts say it; the folder opened from `/` with no link anywhere on its path (openat2, RESOLVE_NO_SYMLINKS),
//! and that open folder checked: a directory, the person's own. What is bound is that open folder, by its
//! descriptor, not its path: a path changed between the check and the bind (a link put in its place by anyone who
//! may write the folder above it, an agent among them where that folder was shared with it) binds nothing but what
//! was checked. It is bound at /run/torq-project/<person>/<project>/folder (root's alone: 0700 above it), with its
//! path beside it (`path`), and nosuid, nodev; the VM's unit, as the account of the person's projects, sees that place at
//! /run/torq-project-vm (BindPaths), and nothing else of the person's.
//!
//! It never writes where the VMs keep their own, or follows a path their account could change: the VM's own folder is the
//! launcher's to make, as that account.

#![forbid(unsafe_code)]
// (A test build's harness marks `main` `allow(dead_code)`, which `forbid` would reject: as cli/src/main.rs.)
#![cfg_attr(not(test), forbid(dead_code))]

use anyhow::{bail, Context, Result};
use rustix::fs::{Mode, OFlags, ResolveFlags};
use std::os::unix::fs::DirBuilderExt;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The machine's configuration (the broker's).
const CONFIG: &str = "/var/lib/torq/config";
/// Where each project's folder is bound while its VM runs: root's alone.
const RUN: &str = "/run/torq-project";
/// Where each project's session folder is (ADR-062 10): `<person>/<project>`, the own of the account that person's projects' VMs run as, which only that person
/// may also enter (an ACL): the bridge to the guest's sshd and this start's key, the launcher's.
const SESSIONS: &str = "/run/torq-session";

fn main() {
    if let Err(e) = run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        eprintln!("torq-project-prepare: {e:#}");
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<()> {
    let [act, person, project] = args else { bail!("usage: torq-project-prepare start|stop <person> <project>") };
    if !torq_wire::projects::name_ok(project) || !person_ok(person) {
        bail!("{person} {project}: not a person and a project");
    }
    let mount = program("TORQ_MOUNT")?;
    let umount = program("TORQ_UMOUNT")?;
    let session = Path::new(SESSIONS).join(person).join(project);
    let place = Path::new(RUN).join(person).join(project);
    match act.as_str() {
        // A start that fails part-way leaves nothing bound behind it.
        "start" => start(person, project, &place, &mount, &umount).and_then(|()| session_folder(person, &session)).inspect_err(|_| {
            let _ = stop(&place, &umount).and(remove(&session));
        }),
        "stop" => stop(&place, &umount).and(remove(&session)),
        _ => bail!("usage: torq-project-prepare start|stop <person> <project>"),
    }
}

fn start(person: &str, project: &str, place: &Path, mount: &Path, umount: &Path) -> Result<()> {
    let passwd = std::fs::read_to_string("/etc/passwd").context("reading /etc/passwd")?;
    let (uid, home) = account(&passwd, person).with_context(|| format!("{person} is not a person of this machine"))?;
    let file = Path::new(CONFIG).join("users").join(person).join(torq_wire::projects::FILE);
    let text = std::fs::read(&file).with_context(|| format!("{person} has no projects ({} is not there)", file.display()))?;
    let projects = torq_wire::projects::parse(&text, Some(&home)).map_err(|why| anyhow::anyhow!("{}: {why}", file.display()))?;
    let p = projects.iter().find(|p| p.name == project).with_context(|| format!("{person} has no project {project}"))?;
    // Opened from the root, no link on the way (a link anywhere is refused, not followed), and checked as opened.
    let root = rustix::fs::open("/", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).context("opening /")?;
    let rel = p.folder.trim_start_matches('/');
    // Not CLOEXEC: `mount` is given it, by its number, as /proc/self/fd/<n>.
    let fd = rustix::fs::openat2(&root, rel, OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW, Mode::empty(), ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_XDEV)
        .with_context(|| format!("{}: not a folder reached without a link on its way, on one file system", p.folder))?;
    let st = rustix::fs::fstat(&fd).with_context(|| format!("looking at {}", p.folder))?;
    if st.st_uid != uid {
        bail!("{}: not {person}'s own folder", p.folder);
    }
    // Whatever an earlier run left there (cut short before its stop) is undone first.
    stop(place, umount)?;
    let folder = place.join("folder");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(place.parent().context("no parent")?).context("making the place it is bound at")?;
    std::fs::DirBuilder::new().mode(0o755).create(place)?;
    std::fs::DirBuilder::new().mode(0o755).create(&folder)?;
    std::fs::write(place.join("path"), &p.folder)?;
    let source = format!("/proc/self/fd/{}", fd.as_raw_fd());
    sh(Command::new(mount).arg("--bind").arg(&source).arg(&folder))?;
    sh(Command::new(mount).args(["-o", "remount,bind,nosuid,nodev"]).arg(&folder))?;
    // The way back fenced (ADR-062 3): what of the folder the person's own programs run from, read-only to the VM,
    // each that is there opened from the folder as checked (no link on its way, none at its end: one there is
    // refused, and said), and bound read-only over itself. virtiofsd serves it as the host has it: writing it, removing
    // it or moving it fails in the guest, its root's own unmount there included (tried by hand on the check host,
    // 2026-12-01).
    for rel in torq_wire::projects::FENCED {
        let at = match rustix::fs::openat2(&fd, *rel, OFlags::PATH | OFlags::NOFOLLOW, Mode::empty(), ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV) {
            Ok(at) => at,
            Err(rustix::io::Errno::NOENT) => continue,
            Err(e) => bail!("{}/{rel}: not fenced ({e}): a link there, or another file system; the project is not started", p.folder),
        };
        let st = rustix::fs::fstat(&at)?;
        let kind = rustix::fs::FileType::from_raw_mode(st.st_mode);
        if kind == rustix::fs::FileType::Symlink {
            bail!("{}/{rel}: a link, so it cannot be fenced; the project is not started (make it a file or a folder of the project's own)", p.folder);
        }
        if !matches!(kind, rustix::fs::FileType::Directory | rustix::fs::FileType::RegularFile) {
            bail!("{}/{rel}: neither a folder nor a file; the project is not started", p.folder);
        }
        sh(Command::new(mount).args(["-o", "bind,ro"]).arg(format!("/proc/self/fd/{}", at.as_raw_fd())).arg(folder.join(rel)))?;
    }
    Ok(())
}

/// The bind undone and its place removed; nothing there, nothing to do.
fn stop(place: &Path, umount: &Path) -> Result<()> {
    let folder = place.join("folder");
    if mounted(&folder)? {
        // With what is fenced in it.
        sh(Command::new(umount).arg("-R").arg(&folder))?;
    }
    match std::fs::remove_dir_all(place) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).with_context(|| format!("removing {}", place.display())),
        _ => Ok(()),
    }
}

/// The project's session folder, made new (what an earlier run left removed first): the own of the account the
/// person's projects' VMs run as (the launcher makes the bridge and the key there), mode 0700, and the person's to
/// enter and read by an ACL. No one else's: not the person's agent's, which with the key would be root in the VM
/// (the audit of 2026-12-18, M1). Its parent is root's.
fn session_folder(person: &str, dir: &Path) -> Result<()> {
    let passwd = std::fs::read_to_string("/etc/passwd").context("reading /etc/passwd")?;
    let (uid, gid) = projects_account(&passwd, person).with_context(|| format!("{person} has no account for their projects' VMs (torq-project-{person})"))?;
    remove(dir)?;
    let parent = dir.parent().context("no parent")?;
    std::fs::DirBuilder::new().recursive(true).mode(0o755).create(parent).context("making the sessions' folder")?;
    std::fs::DirBuilder::new().mode(0o700).create(dir)?;
    std::os::unix::fs::chown(dir, Some(uid), Some(gid))?;
    sh(Command::new(program("TORQ_SETFACL")?).args(["-m", &format!("u:{person}:rx")]).arg(dir))
}

/// The account `person`'s projects' VMs run as, as /etc/passwd says it: `torq-project-<person>`, a system account
/// (never root, never a person's uid), its uid and its group. Never the person's agent's (`torq-agent-<person>`).
fn projects_account(passwd: &str, person: &str) -> Option<(u32, u32)> {
    let account = format!("torq-project-{person}");
    passwd.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        let (uid, gid) = (f.get(2)?.parse::<u32>().ok()?, f.get(3)?.parse::<u32>().ok()?);
        (f.len() >= 7 && f[0] == account && uid != 0 && uid < 1000).then_some((uid, gid))
    })
}

/// `dir` and what is in it, gone (links in it are removed, never followed); nothing there, nothing to do.
fn remove(dir: &Path) -> Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).with_context(|| format!("removing {}", dir.display())),
        _ => Ok(()),
    }
}

/// Whether something is mounted at `path` (/proc/self/mountinfo's mount points, as the kernel writes them).
fn mounted(path: &Path) -> Result<bool> {
    let info = std::fs::read_to_string("/proc/self/mountinfo").context("reading /proc/self/mountinfo")?;
    let want = escaped(&path.display().to_string());
    Ok(info.lines().any(|l| l.split(' ').nth(4) == Some(want.as_str())))
}

/// A path as mountinfo writes it: space, tab, newline and backslash in octal.
fn escaped(p: &str) -> String {
    p.chars().map(|c| match c {
        ' ' => "\\040".to_string(),
        '\t' => "\\011".to_string(),
        '\n' => "\\012".to_string(),
        '\\' => "\\134".to_string(),
        c => c.to_string(),
    }).collect()
}

fn sh(c: &mut Command) -> Result<()> {
    let status = c.status().with_context(|| format!("running {c:?}"))?;
    if !status.success() {
        bail!("{c:?}: {status}");
    }
    Ok(())
}

/// A person's uid and home, as /etc/passwd says them: a person, uid 1000 and up.
fn account(passwd: &str, person: &str) -> Option<(u32, String)> {
    passwd.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        let uid: u32 = f.get(2)?.parse().ok()?;
        (f.len() >= 7 && f[0] == person && uid >= 1000).then(|| (uid, f[5].to_string()))
    })
}

/// A login name's shape, as the broker's (policy.rs, user_name_ok).
fn person_ok(name: &str) -> bool {
    let mut c = name.chars();
    c.next().is_some_and(|f| f.is_ascii_lowercase() || f == '_') && c.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '_' || x == '-')
}

/// A program its unit names, in the store.
fn program(k: &str) -> Result<PathBuf> {
    let p = PathBuf::from(std::env::var_os(k).with_context(|| format!("{k} is not set (the unit names the programs)"))?);
    if !p.starts_with("/nix/store/") || !p.is_file() {
        bail!("{k}: {} is not a program in the store", p.display());
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whose_account() {
        let passwd = "root:x:0:0::/root:/bin/sh\nalice:x:1000:100::/home/alice:/bin/sh\ntorq-agent-alice:x:990:990::/var/lib/torq-agent-alice:/sbin/nologin\n";
        assert_eq!(account(passwd, "alice"), Some((1000, "/home/alice".into())));
        assert_eq!(account(passwd, "torq-agent-alice"), None, "not a person");
        assert_eq!(account(passwd, "root"), None);
        assert_eq!(account(passwd, "bob"), None);
    }

    #[test]
    fn the_session_folder_is_the_projects_accounts_never_the_agents() {
        let passwd = "root:x:0:0::/root:/bin/sh\nalice:x:1000:100::/home/alice:/bin/sh\ntorq-agent-alice:x:990:990::/var/lib/torq-agent-alice:/sbin/nologin\ntorq-project-alice:x:989:988::/var/empty:/sbin/nologin\ntorq-agent-bob:x:987:987::/var/lib/torq-agent-bob:/sbin/nologin\ntorq-project-carol:x:1001:100::/home/carol:/bin/sh\ntorq-project-root:x:0:0::/root:/bin/sh\n";
        assert_eq!(projects_account(passwd, "alice"), Some((989, 988)), "the projects' account, not the agent's (990)");
        assert_eq!(projects_account(passwd, "bob"), None, "an agent's account alone is no projects' account");
        assert_eq!(projects_account(passwd, "carol"), None, "a person's uid");
        assert_eq!(projects_account(passwd, "root"), None, "root's uid");
    }

    #[test]
    fn a_path_as_mountinfo_writes_it() {
        assert_eq!(escaped("/run/torq-project/alice/web/folder"), "/run/torq-project/alice/web/folder");
        assert_eq!(escaped("/a b\\c"), "/a\\040b\\134c");
    }

    #[test]
    fn names_and_words() {
        assert!(person_ok("alice") && person_ok("_x") && !person_ok("Alice") && !person_ok("../x") && !person_ok(""));
        assert!(run(&["start".into(), "../x".into(), "web".into()]).is_err());
        assert!(run(&["start".into(), "alice".into(), "../web".into()]).is_err());
        assert!(run(&["start".into(), "alice".into()]).is_err());
    }
}
