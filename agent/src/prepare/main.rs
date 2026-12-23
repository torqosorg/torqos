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
//! descriptor, not its path (the kernel's own calls, `bind`; not mount(8), which looks a path up again): a path
//! changed between the check and the bind (a link put in its place by anyone who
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
use rustix::mount::{mount_change, mount_remount, move_mount, open_tree, MountFlags, MountPropagationFlags, MoveMountFlags, OpenTreeFlags};
use std::os::unix::fs::DirBuilderExt;
use std::os::fd::{AsFd, AsRawFd};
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
    let umount = program("TORQ_UMOUNT")?;
    let session = Path::new(SESSIONS).join(person).join(project);
    let place = Path::new(RUN).join(person).join(project);
    match act.as_str() {
        // A start that fails part-way leaves nothing bound behind it.
        "start" => start(person, project, &place, &umount).and_then(|()| session_folder(person, &session)).inspect_err(|_| {
            let _ = stop(person, &place, &umount).and(remove(&session));
        }),
        "stop" => stop(person, &place, &umount).and(remove(&session)),
        _ => bail!("usage: torq-project-prepare start|stop <person> <project>"),
    }
}

fn start(person: &str, project: &str, place: &Path, umount: &Path) -> Result<()> {
    let passwd = std::fs::read_to_string("/etc/passwd").context("reading /etc/passwd")?;
    let (uid, gid, home) = account(&passwd, person).with_context(|| format!("{person} is not a person of this machine"))?;
    let file = Path::new(CONFIG).join("users").join(person).join(torq_wire::projects::FILE);
    let text = std::fs::read(&file).with_context(|| format!("{person} has no projects ({} is not there)", file.display()))?;
    let projects = torq_wire::projects::parse(&text, Some(&home)).map_err(|why| anyhow::anyhow!("{}: {why}", file.display()))?;
    let p = projects.iter().find(|p| p.name == project).with_context(|| format!("{person} has no project {project}"))?;
    // Opened from the root, no link on the way (a link anywhere is refused, not followed), and checked as opened.
    let root = rustix::fs::open("/", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).context("opening /")?;
    let rel = p.folder.trim_start_matches('/');
    let fd = rustix::fs::openat2(&root, rel, OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_XDEV)
        .with_context(|| format!("{}: not a folder reached without a link on its way, on one file system", p.folder))?;
    let st = rustix::fs::fstat(&fd).with_context(|| format!("looking at {}", p.folder))?;
    if st.st_uid != uid {
        bail!("{}: not {person}'s own folder", p.folder);
    }
    // Whatever an earlier run left there (cut short before its stop) is undone first.
    stop(person, place, umount)?;
    let folder = place.join("folder");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(place.parent().context("no parent")?).context("making the place it is bound at")?;
    std::fs::DirBuilder::new().mode(0o755).create(place)?;
    std::fs::DirBuilder::new().mode(0o755).create(&folder)?;
    std::fs::write(place.join("path"), &p.folder)?;
    // Root's own place (0700 above it): no one else's to change.
    let place_at = rustix::fs::open(&folder, OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()).context("opening the place it is bound at")?;
    let bound = bind(&fd, &place_at, MountFlags::NOSUID | MountFlags::NODEV).with_context(|| format!("binding {}", p.folder))?;
    // The way back fenced (ADR-062 3): what of the folder the person's own programs run from, read-only to the VM,
    // each opened from the folder as checked (no link on its way, none at its end: one there is refused, and said),
    // and bound read-only over its own place in the bound folder (opened there the same way). virtiofsd serves it as
    // the host has it: writing it, removing it or moving it fails in the guest, its root's own unmount there included
    // (tried by hand on the check host, 2026-12-01).
    // In three steps (the audit of 2026-12-18, L1, and what was found fixing it):
    // 1. Each that is not there is made, the person's own (`make_missing`), so that the VM cannot make it: a
    //    file or a folder that says nothing (`standin`); where the folder has no `.git`, an empty `.git`, fenced whole.
    //    What was made is written down (`made`) as it is made, and taken away again at the stop, where it is still
    //    as made.
    // 2. Each folder a fenced entry is in (`.git`, `.claude`) bound over itself, writable: a mount point, so the VM
    //    can neither move it away with what is fenced in it nor put a folder of its own, or of the person's, in its
    //    place. Before the entries: a bind over a folder hides the binds already in it.
    // 3. The entries, read-only.
    let fenced = torq_wire::projects::FENCED;
    let whole = make_all_missing(&fd, uid, gid, &mut |new| {
        let mut list = std::fs::OpenOptions::new().create(true).append(true).open(place.join("made"))?;
        std::io::Write::write_all(&mut list, new.iter().map(|m| format!("{m}\n")).collect::<String>().as_bytes())?;
        Ok(())
    })
    .with_context(|| format!("{}: what is fenced in it not made where it was missing; the project is not started", p.folder))?;
    let mut parents: Vec<&str> = fenced.iter().filter_map(|r| r.rsplit_once('/').map(|(d, _)| d)).collect();
    parents.dedup();
    for dir in parents {
        let ro = whole.iter().any(|w| w == dir);
        let flags = if ro { MountFlags::RDONLY | MountFlags::NOSUID | MountFlags::NODEV } else { MountFlags::NOSUID | MountFlags::NODEV };
        bind(&fence_opened(&fd, dir, &p.folder, true)?, &fence_opened(&bound, dir, &p.folder, false)?, flags).with_context(|| format!("binding {}/{dir}", p.folder))?;
    }
    for rel in fenced.iter().filter(|r| !whole.iter().any(|w| r.starts_with(&format!("{w}/")))) {
        let flags = MountFlags::RDONLY | MountFlags::NOSUID | MountFlags::NODEV;
        bind(&fence_opened(&fd, rel, &p.folder, true)?, &fence_opened(&bound, rel, &p.folder, false)?, flags).with_context(|| format!("binding {}/{rel}", p.folder))?;
    }
    Ok(())
}

/// `what` (opened and checked) bound at `at` (opened and checked), by the kernel's own calls on the two descriptors
/// (open_tree, move_mount), never by a name; then made private and remounted with `flags`, again by the new mount's
/// own descriptor. Not by mount(8): given `/proc/self/fd/<n>`, it turns that back into a path and looks the path up
/// again, links followed, the place's too, so what it bound, and where, was whatever the names were by then: a
/// person, or anyone who may write their folder, could swap an entry for a link while a project started and have
/// root bind it over a file of the system's (found by the review of 2026-12-20; shown with util-linux 2.42).
/// Private: a bind takes its propagation from its source, the person's home, a peer of `/` (systemd makes it
/// shared), so what is mounted in it would be mounted in the person's own folder too (found by
/// tests/agent-projects.nix, 2026-12-20: their `.git/config` read-only to them while the VM ran).
fn bind(what: &impl AsFd, at: &impl AsFd, flags: MountFlags) -> Result<std::os::fd::OwnedFd> {
    let tree = open_tree(what, "", OpenTreeFlags::OPEN_TREE_CLONE | OpenTreeFlags::OPEN_TREE_CLOEXEC | OpenTreeFlags::AT_EMPTY_PATH).context("open_tree")?;
    move_mount(&tree, "", at, "", MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH | MoveMountFlags::MOVE_MOUNT_T_EMPTY_PATH).context("move_mount")?;
    // The new mount, by its descriptor: a /proc/self/fd/<n> the kernel itself resolves, to that very mount.
    let itself = format!("/proc/self/fd/{}", tree.as_raw_fd());
    mount_change(itself.as_str(), MountPropagationFlags::PRIVATE).context("making it private")?;
    mount_remount(itself.as_str(), MountFlags::BIND | flags, "").context("remounting it")?;
    Ok(tree)
}

/// Each fenced entry the folder does not have, made (`make_missing`), each made `record`ed as it is made (so that a
/// start cut short leaves nothing it does not know of). The folders fenced whole: a `.git` made empty.
fn make_all_missing(folder: &impl AsFd, uid: u32, gid: u32, record: &mut dyn FnMut(&[String]) -> Result<()>) -> Result<Vec<String>> {
    let mut whole: Vec<String> = vec![];
    for rel in torq_wire::projects::FENCED {
        if whole.iter().any(|w| rel.starts_with(&format!("{w}/"))) {
            continue;
        }
        match beneath(folder, rel, OFlags::PATH) {
            Ok(_) => continue,
            Err(rustix::io::Errno::NOENT) => {}
            Err(e) => bail!("{rel}: {e} (a link on its way, or another file system)"),
        }
        // Written down whether or not all of it was made: what was is taken away at the stop.
        let mut new = vec![];
        let made = make_missing(folder, rel, uid, gid, &mut new);
        record(&new)?;
        made.with_context(|| format!("{rel}: not there, and not made in its place"))?;
        if new == [".git"] {
            whole.push(".git".to_string());
        }
    }
    Ok(whole)
}

/// A fenced entry, or a folder one is in, opened from the folder to be bound (`one_mount`: on its one file system),
/// or its place in the bound folder (the mounts of `.git` and `.claude` crossed): no link on its way, none at its end
/// (one there is refused, and said), a file or a folder.
fn fence_opened(folder: &impl AsFd, rel: &str, shown: &str, one_mount: bool) -> Result<std::os::fd::OwnedFd> {
    let resolve = ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS | ResolveFlags::BENEATH;
    let resolve = if one_mount { resolve | ResolveFlags::NO_XDEV } else { resolve };
    let at = rustix::fs::openat2(folder, rel, OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty(), resolve)
        .map_err(|e| anyhow::anyhow!("{shown}/{rel}: not fenced ({e}): a link there, or another file system; the project is not started"))?;
    let kind = rustix::fs::FileType::from_raw_mode(rustix::fs::fstat(&at)?.st_mode);
    if kind == rustix::fs::FileType::Symlink {
        bail!("{shown}/{rel}: a link, so it cannot be fenced; the project is not started (make it a file or a folder of the project's own)");
    }
    if !matches!(kind, rustix::fs::FileType::Directory | rustix::fs::FileType::RegularFile) {
        bail!("{shown}/{rel}: neither a folder nor a file; the project is not started");
    }
    Ok(at)
}

/// What stands in, while a project's VM runs, for a fenced entry (`torq_wire::projects::FENCED`) the folder does not
/// have: a folder (None), or a file with this in it, which each program that reads it takes as saying nothing.
fn standin(rel: &str) -> Option<&'static [u8]> {
    match rel {
        ".git/hooks" | ".vscode" | ".idea" => None,
        ".mcp.json" => Some(b"{\"mcpServers\": {}}\n"),
        r if r.ends_with(".json") => Some(b"{}\n"),
        // .envrc, .git/config: both take a `#` line as a remark.
        _ => Some(b"# Made by TorqOS while a project's VM runs, read-only to it; taken away when it stops, unless changed.\n"),
    }
}

/// A fenced entry `rel` the folder does not have, made in its place (`standin`), the person's own (`uid`, `gid`), with
/// the folder it is in where that is not there either (`.claude`); each opened from the folder, no link on the way,
/// made only where nothing is (a race with the person meets something there, and fails). What was made, its parent
/// first, each written down in `made` as it is made. Where `rel` is in a `.git` that is not there, the empty `.git` alone, to be fenced whole: the folder is no
/// repository, and the VM makes none there (nor moves a folder of the person's into the name, which their git would
/// take as their own).
fn make_missing(folder: &impl AsFd, rel: &str, uid: u32, gid: u32, made: &mut Vec<String>) -> Result<()> {
    let (dir, name) = match rel.rsplit_once('/') {
        Some((dir, name)) => (Some(dir), name),
        None => (None, rel),
    };
    let parent = match dir {
        None => None,
        Some(dir) => Some(match beneath(folder, dir, OFlags::PATH | OFlags::DIRECTORY) {
            Ok(d) => d,
            Err(rustix::io::Errno::NOENT) if dir == ".git" => {
                make_folder(folder, dir, uid, gid, made, dir)?;
                return Ok(());
            }
            Err(rustix::io::Errno::NOENT) => make_folder(folder, dir, uid, gid, made, dir)?,
            Err(e) => bail!("{dir}: {e}"),
        }),
    };
    let at = parent.as_ref().map(|p| p.as_fd()).unwrap_or(folder.as_fd());
    match standin(rel) {
        None => drop(make_folder(&at, name, uid, gid, made, rel)?),
        Some(text) => {
            let file = rustix::fs::openat(at, name, OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::from_raw_mode(0o666))
                .with_context(|| format!("making {rel}"))?;
            made.push(rel.to_string());
            let mut file = std::fs::File::from(file);
            std::os::unix::fs::fchown(&file, Some(uid), Some(gid))?;
            std::io::Write::write_all(&mut file, text)?;
        }
    }
    Ok(())
}

/// A folder `name` made in `at`, where nothing is (`rel` written down in `made` once it is), given to `uid` and
/// `gid`, and opened. Opened again by its name, so checked to be still its maker's (root's), as made: another writer of the folder
/// may have put one of its own in its place meanwhile (a folder of git's, with its settings), which root would
/// otherwise give to the person (the review of 2026-12-20).
fn make_folder(at: &impl AsFd, name: &str, uid: u32, gid: u32, made: &mut Vec<String>, rel: &str) -> Result<std::os::fd::OwnedFd> {
    rustix::fs::mkdirat(at, name, Mode::from_raw_mode(0o755)).with_context(|| format!("making {name}"))?;
    made.push(rel.to_string());
    let opened = beneath(at, name, OFlags::RDONLY | OFlags::DIRECTORY).with_context(|| format!("opening {name}, made"))?;
    if rustix::fs::fstat(&opened)?.st_uid != rustix::process::geteuid().as_raw() {
        bail!("{rel}: another folder was put in the place of the one made; the project is not started");
    }
    std::os::unix::fs::fchown(&opened, Some(uid), Some(gid))?;
    Ok(opened)
}

/// `rel` opened beneath `at`: no link on its way or at its end, not above `at`, on one file system.
fn beneath(at: &impl AsFd, rel: &str, flags: OFlags) -> rustix::io::Result<std::os::fd::OwnedFd> {
    rustix::fs::openat2(at, rel, flags | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV)
}

/// What `start` made in the person's folder (its list `made`, beside its `path`), taken away again: each still as it
/// was made and still the person's (`uid`), the last made first; a folder only where it is empty. One the person
/// changed, or put something in, is theirs now and kept; one that is gone is nothing to do.
fn unmake(folder: &impl AsFd, made: &[&str], uid: u32) -> Result<()> {
    for rel in made.iter().rev() {
        let (dir, name) = match rel.rsplit_once('/') {
            Some((dir, name)) => (Some(dir), name),
            None => (None, *rel),
        };
        let parent = match dir.map(|d| beneath(folder, d, OFlags::PATH | OFlags::DIRECTORY)).transpose() {
            Ok(p) => p,
            Err(rustix::io::Errno::NOENT) => continue,
            Err(e) => bail!("{rel}: {e}"),
        };
        let at = parent.as_ref().map(|p| p.as_fd()).unwrap_or(folder.as_fd());
        // Not blocking: a FIFO put at the name would hold the stop (and every start after it) until it times out.
        let opened = match beneath(&at, name, OFlags::RDONLY | OFlags::NONBLOCK) {
            Ok(f) => f,
            Err(rustix::io::Errno::NOENT) => continue,
            Err(e) => bail!("{rel}: {e}"),
        };
        let st = rustix::fs::fstat(&opened)?;
        // (Root's: made, and not yet given to the person when a start was cut short.)
        if st.st_uid != uid && st.st_uid != 0 {
            continue;
        }
        match rustix::fs::FileType::from_raw_mode(st.st_mode) {
            rustix::fs::FileType::Directory => match rustix::fs::unlinkat(at, name, rustix::fs::AtFlags::REMOVEDIR) {
                Ok(()) | Err(rustix::io::Errno::NOTEMPTY | rustix::io::Errno::EXIST | rustix::io::Errno::NOENT) => {}
                Err(e) => bail!("{rel}: {e}"),
            },
            rustix::fs::FileType::RegularFile => {
                let Some(text) = standin(rel) else { continue };
                if st.st_size != text.len() as i64 {
                    continue;
                }
                let mut was = vec![];
                std::io::Read::read_to_end(&mut std::io::Read::take(std::fs::File::from(opened), text.len() as u64 + 1), &mut was)?;
                if was == text {
                    rustix::fs::unlinkat(at, name, rustix::fs::AtFlags::empty()).with_context(|| format!("removing {rel}"))?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// What `start` made for the VM, as its place says it (`made`, `path`), taken away from the person's folder
/// (`unmake`); the folder opened as `start` opens it, and the person's own, or nothing is done.
fn unmake_at(person: &str, place: &Path) -> Result<()> {
    let made = match std::fs::read_to_string(place.join("made")) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).context("reading what was made"),
    };
    let path = std::fs::read_to_string(place.join("path")).context("reading the folder's path")?;
    let passwd = std::fs::read_to_string("/etc/passwd").context("reading /etc/passwd")?;
    let (uid, _, _) = account(&passwd, person).with_context(|| format!("{person} is not a person of this machine"))?;
    let root = rustix::fs::open("/", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).context("opening /")?;
    let fd = rustix::fs::openat2(&root, path.trim_start_matches('/'), OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_XDEV)
        .with_context(|| format!("{path}: not a folder reached without a link on its way"))?;
    if rustix::fs::fstat(&fd)?.st_uid != uid {
        bail!("{path}: not {person}'s own folder");
    }
    unmake(&fd, &made.lines().collect::<Vec<_>>(), uid)
}

/// The bind undone, what was made for the VM taken away (`unmake_at`), and its place removed; nothing there, nothing
/// to do. What was made and cannot be taken away is said, and left: the stop goes on.
fn stop(person: &str, place: &Path, umount: &Path) -> Result<()> {
    let folder = place.join("folder");
    if mounted(&folder)? {
        // With what is fenced in it.
        sh(Command::new(umount).arg("-R").arg(&folder))?;
    }
    if let Err(e) = unmake_at(person, place) {
        eprintln!("torq-project-prepare: what was made in the folder for its VM is left there: {e:#}");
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

/// A person's uid, group and home, as /etc/passwd says them: a person, uid 1000 and up.
fn account(passwd: &str, person: &str) -> Option<(u32, u32, String)> {
    passwd.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        let (uid, gid): (u32, u32) = (f.get(2)?.parse().ok()?, f.get(3)?.parse().ok()?);
        (f.len() >= 7 && f[0] == person && uid >= 1000).then(|| (uid, gid, f[5].to_string()))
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
        assert_eq!(account(passwd, "alice"), Some((1000, 100, "/home/alice".into())));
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

    /// Each fenced entry a folder does not have, made in its place as start makes it (here as this test's own
    /// account, which is the person), every one: the made list as start writes it down.
    fn make_all(dir: &Path) -> Vec<String> {
        let fd = rustix::fs::open(dir, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).unwrap();
        let (uid, gid) = (rustix::process::getuid().as_raw(), rustix::process::getgid().as_raw());
        let mut made = vec![];
        make_all_missing(&fd, uid, gid, &mut |new| {
            made.extend_from_slice(new);
            Ok(())
        })
        .unwrap();
        made
    }

    fn unmake_all(dir: &Path, made: &[String]) {
        let fd = rustix::fs::open(dir, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).unwrap();
        unmake(&fd, &made.iter().map(String::as_str).collect::<Vec<_>>(), rustix::process::getuid().as_raw()).unwrap();
    }

    #[test]
    fn what_is_fenced_and_missing_is_made_then_taken_away() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("main.rs"), "code").unwrap();
        let made = make_all(t.path());
        // No .git: an empty one, fenced whole, and nothing in it; the rest, `.claude` before what is in it.
        assert_eq!(made, [".git", ".envrc", ".vscode", ".idea", ".claude", ".claude/settings.json", ".claude/settings.local.json", ".mcp.json"]);
        assert!(t.path().join(".git").is_dir() && std::fs::read_dir(t.path().join(".git")).unwrap().count() == 0);
        for rel in torq_wire::projects::FENCED.iter().filter(|r| !r.starts_with(".git/")) {
            let p = t.path().join(rel);
            match standin(rel) {
                None => assert!(p.is_dir(), "{rel}"),
                Some(text) => assert_eq!(std::fs::read(&p).unwrap(), text, "{rel}"),
            }
        }
        // What each program reads in them says nothing: JSON that is an empty object, a remark.
        for rel in [".claude/settings.json", ".claude/settings.local.json", ".mcp.json"] {
            let v: serde_json::Value = serde_json::from_slice(&std::fs::read(t.path().join(rel)).unwrap()).unwrap();
            assert!(v.as_object().is_some_and(|o| o.values().all(|x| x.as_object().is_some_and(|i| i.is_empty()))), "{rel}: {v}");
        }
        assert!(std::fs::read_to_string(t.path().join(".envrc")).unwrap().lines().all(|l| l.starts_with('#')));
        unmake_all(t.path(), &made);
        let left: Vec<_> = std::fs::read_dir(t.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["main.rs"], "the folder as it was");
    }

    #[test]
    fn in_a_repository_its_hooks_and_settings_are_made_too() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join(".git")).unwrap();
        std::fs::write(t.path().join(".envrc"), "use flake\n").unwrap();
        let made = make_all(t.path());
        assert_eq!(made, [".git/config", ".git/hooks", ".vscode", ".idea", ".claude", ".claude/settings.json", ".claude/settings.local.json", ".mcp.json"]);
        assert!(t.path().join(".git/hooks").is_dir() && t.path().join(".git/config").is_file());
        unmake_all(t.path(), &made);
        assert!(t.path().join(".git").is_dir() && !t.path().join(".git/hooks").exists() && !t.path().join(".git/config").exists());
        assert_eq!(std::fs::read_to_string(t.path().join(".envrc")).unwrap(), "use flake\n", "the person's own, never touched");
    }

    #[test]
    fn what_the_person_changed_or_filled_is_kept() {
        let t = tempfile::tempdir().unwrap();
        let made = make_all(t.path());
        std::fs::write(t.path().join(".envrc"), "use flake\n").unwrap();
        std::fs::write(t.path().join(".vscode/settings.json"), "{}").unwrap();
        std::fs::write(t.path().join(".claude/CLAUDE.md"), "notes").unwrap();
        unmake_all(t.path(), &made);
        let mut left: Vec<_> = std::fs::read_dir(t.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, [".claude", ".envrc", ".vscode"]);
        assert!(!t.path().join(".claude/settings.json").exists(), "a stand-in in a folder kept is still taken away");
        // Gone already, or taken away twice: nothing to do.
        unmake_all(t.path(), &made);
    }

    #[test]
    fn a_link_on_the_way_makes_nothing_through_it() {
        let t = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), t.path().join(".claude")).unwrap();
        let fd = rustix::fs::open(t.path(), OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).unwrap();
        let (uid, gid) = (rustix::process::getuid().as_raw(), rustix::process::getgid().as_raw());
        assert!(make_missing(&fd, ".claude/settings.json", uid, gid, &mut vec![]).is_err());
        assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0, "nothing made where the link leads");
        // Nor where something is already: made only where nothing is.
        std::fs::write(t.path().join(".envrc"), "x").unwrap();
        assert!(make_missing(&fd, ".envrc", uid, gid, &mut vec![]).is_err());
        assert_eq!(std::fs::read_to_string(t.path().join(".envrc")).unwrap(), "x");
    }
}
