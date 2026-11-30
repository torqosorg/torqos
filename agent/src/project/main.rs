//! `torq-project-vm` (ADR-062 2): one project's micro-VM, run as the person's agent account. Its own disks made (sparse,
//! formatted) at its first start; the host's store and the project's folder each served by a virtiofsd of its own;
//! then cloud-hypervisor, until the guest powers off or is stopped. Any of the three ending ends the others.
//!
//!   torq-project-vm --guest <file> (--folder <path> | --project <dir>) --state <dir> [--memory <MiB>] [--cpus <n>] [--store <dir>] [--proxy <socket>]
//!
//! What the project is, whose, and whether its folder may be given, are decided before this runs (the service that
//! starts it); this runs what it is given, as the account it is run as.

// No unsafe code and no dead code, ever (ADR-020).
#![forbid(unsafe_code)]
// (A test build's harness marks `main` `allow(dead_code)`, which `forbid` would reject: as cli/src/main.rs.)
#![cfg_attr(not(test), forbid(dead_code))]

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use torq_agent::project::{self, Guest, Start};

/// The programs it runs, by the store paths its unit gives it (modules/agent-guest.nix: root's, never the agent's to
/// change), never from PATH.
const PROGRAMS: [&str; 3] = ["TORQ_VIRTIOFSD", "TORQ_CLOUD_HYPERVISOR", "TORQ_MKFS_EXT4"];

/// How long a virtiofsd has to make its socket.
const SOCKET_WAIT: Duration = Duration::from_secs(10);

/// How long cloud-hypervisor has to end after a share ended well (the VM let go of it as it powered off).
const VM_AFTER_SHARE: Duration = Duration::from_secs(10);

fn main() {
    if let Err(e) = run() {
        eprintln!("torq-project-vm: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let (guest, start) = args(std::env::args().skip(1).collect())?;
    let [virtiofsd, cloud_hypervisor, mkfs] = programs()?;
    start.check()?;
    let guest = Guest::parse(&std::fs::read_to_string(&guest).with_context(|| format!("reading {}", guest.display()))?)?;
    // Where its disks and sockets are kept: made here, as the account this runs as (the agent, in its home).
    std::fs::create_dir_all(&start.state).with_context(|| format!("making {}", start.state.display()))?;
    if !std::fs::metadata(&start.share).is_ok_and(|m| m.is_dir()) {
        bail!("{}: no such folder", start.share);
    }
    for v in &guest.volumes {
        volume(&mkfs, &start.state.join(&v.image), &v.label, v.size_mib)?;
    }
    // What an earlier run left: its sockets, which each program would refuse to make again.
    for name in [project::STORE_SOCKET, project::PROJECT_SOCKET, project::VSOCK, project::API] {
        let p = start.state.join(name);
        if project::is_socket(&p) {
            std::fs::remove_file(&p).with_context(|| format!("removing {}", p.display()))?;
        }
    }
    // The guest's one way out (ADR-062 4): its port for the model proxy, linked to the proxy's socket for projects,
    // which names the project by this unit, not by anything the guest says. None given, none made.
    let way_out = start.state.join(format!("{}_{}", project::VSOCK, project::PROXY_PORT));
    if std::fs::symlink_metadata(&way_out).is_ok() {
        std::fs::remove_file(&way_out).with_context(|| format!("removing {}", way_out.display()))?;
    }
    if let Some(proxy) = &start.proxy {
        std::os::unix::fs::symlink(proxy, &way_out).with_context(|| format!("linking {} to {proxy}", way_out.display()))?;
    }
    let mut children: Vec<Child> = Vec::new();
    let result = (|| -> Result<(usize, std::process::ExitStatus)> {
        for (args, socket) in start.virtiofsd().into_iter().zip([project::STORE_SOCKET, project::PROJECT_SOCKET]) {
            children.push(Command::new(&virtiofsd).args(&args).spawn().context("starting virtiofsd")?);
            wait_for(&start.state.join(socket), &mut children)?;
        }
        children.push(Command::new(&cloud_hypervisor).args(start.cloud_hypervisor(&guest)).spawn().context("starting cloud-hypervisor")?);
        // Until one of them ends: the VM powered off (cloud-hypervisor ends with it), or a share failed.
        let first = loop {
            if let Some(ended) = children.iter_mut().enumerate().find_map(|(i, c)| c.try_wait().ok().flatten().map(|s| (i, s))) {
                break ended;
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        // A share that ended well ended because its VM let go of it, powering off: cloud-hypervisor ends a moment
        // later, and says how the VM ended.
        if first.0 != 2 && first.1.success() {
            let until = Instant::now() + VM_AFTER_SHARE;
            while Instant::now() < until {
                if let Some(s) = children[2].try_wait()? {
                    return Ok((2, s));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        Ok(first)
    })();
    for c in &mut children {
        let _ = c.kill();
        let _ = c.wait();
    }
    match result? {
        (2, status) if status.success() => Ok(()),
        (2, status) => bail!("the VM ended: cloud-hypervisor {status}"),
        (_, status) => bail!("a share ended before the VM (virtiofsd {status}): the VM is stopped"),
    }
}

/// `--guest <file> (--folder <path> | --project <dir>) --state <dir> [--memory <MiB>|auto] [--cpus <n>|auto]
/// [--store <dir>]`, each once. `--project`: where root bound the folder (torq-project-prepare): its `path` is
/// the folder's own path, its `folder` the folder. Memory and processors not given, or `auto`: a quarter of
/// the machine's memory, and all its processors (ADR-062 8: nothing to set).
fn args(a: Vec<String>) -> Result<(PathBuf, Start)> {
    let mut it = a.into_iter();
    let (mut guest, mut folder, mut project, mut state, mut memory, mut cpus, mut store, mut proxy) = (None, None, None, None, None, None, None, None);
    while let Some(k) = it.next() {
        let v = it.next().with_context(|| format!("{k}: needs a value"))?;
        let slot = match k.as_str() {
            "--guest" => &mut guest,
            "--folder" => &mut folder,
            "--project" => &mut project,
            "--state" => &mut state,
            "--memory" => &mut memory,
            "--cpus" => &mut cpus,
            "--store" => &mut store,
            "--proxy" => &mut proxy,
            _ => bail!("usage: torq-project-vm --guest <file> (--folder <path> | --project <dir>) --state <dir> [--memory <MiB>] [--cpus <n>] [--store <dir>] [--proxy <socket>] ({k}?)"),
        };
        if slot.replace(v).is_some() {
            bail!("{k}: given twice");
        }
    }
    let need = |v: Option<String>, k: &str| v.with_context(|| format!("{k} is needed"));
    let (folder, share) = match (folder, project) {
        (Some(f), None) => (f.clone(), f),
        (None, Some(p)) => {
            let p = PathBuf::from(p);
            let path = std::fs::read_to_string(p.join("path")).with_context(|| format!("reading {}", p.join("path").display()))?;
            (path, p.join("folder").display().to_string())
        }
        _ => bail!("one of --folder and --project is needed, not both"),
    };
    let memory_mib = match memory.as_deref() {
        None | Some("auto") => total_memory_mib()? / 4,
        Some(m) => m.parse().context("--memory: a number of MiB, or auto")?,
    };
    let cpus = match cpus.as_deref() {
        None | Some("auto") => std::thread::available_parallelism().map_or(1, |n| n.get() as u32),
        Some(c) => c.parse().context("--cpus: a number, or auto")?,
    };
    Ok((
        need(guest, "--guest")?.into(),
        Start { folder, share, store: store.unwrap_or_else(|| "/nix/store".into()), state: need(state, "--state")?.into(), memory_mib, cpus, proxy },
    ))
}

/// The machine's memory, in MiB (/proc/meminfo's MemTotal).
fn total_memory_mib() -> Result<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").context("reading /proc/meminfo")?;
    let kib: u64 = info.lines().find_map(|l| l.strip_prefix("MemTotal:")).and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok()).context("no MemTotal in /proc/meminfo")?;
    Ok(kib / 1024)
}

/// The VM's disk `file`: made at the first start, sparse, of `size_mib`, with an ext4 file system labelled `label`.
/// Never made again: what the agent installed there is kept (`reset` is a later command's).
fn volume(mkfs: &Path, file: &Path, label: &str, size_mib: u64) -> Result<()> {
    if file.exists() {
        return Ok(());
    }
    let part = file.with_extension("new");
    std::fs::File::create(&part).and_then(|f| f.set_len(size_mib << 20)).with_context(|| format!("making {}", part.display()))?;
    // Its inode tables and journal written by the guest as it uses them, not all at once here: an empty disk
    // takes almost nothing of the agent's home (ADR-060's limit counts it).
    let made = Command::new(mkfs).args(["-q", "-F", "-L", label, "-E", "lazy_itable_init=1,lazy_journal_init=1"]).arg(&part).status().context("running mkfs.ext4")?;
    if !made.success() {
        let _ = std::fs::remove_file(&part);
        bail!("mkfs.ext4 {}: {made}", part.display());
    }
    std::fs::rename(&part, file).with_context(|| format!("keeping {}", file.display()))
}

/// Until `socket` is there, or a program already started has ended, or SOCKET_WAIT has passed.
fn wait_for(socket: &Path, children: &mut [Child]) -> Result<()> {
    let until = Instant::now() + SOCKET_WAIT;
    while !project::is_socket(socket) {
        if let Some(c) = children.iter_mut().find_map(|c| c.try_wait().ok().flatten()) {
            bail!("virtiofsd ended ({c}) before it made {}", socket.display());
        }
        if Instant::now() > until {
            bail!("virtiofsd made no {} within {} s", socket.display(), SOCKET_WAIT.as_secs());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// The programs `PROGRAMS` names, each a program in the store.
fn programs() -> Result<[PathBuf; 3]> {
    let one = |k: &str| -> Result<PathBuf> {
        let p = PathBuf::from(std::env::var_os(k).with_context(|| format!("{k} is not set (the unit names the programs)"))?);
        if !p.starts_with("/nix/store/") || !p.is_file() {
            bail!("{k}: {} is not a program in the store", p.display());
        }
        Ok(p)
    };
    Ok([one(PROGRAMS[0])?, one(PROGRAMS[1])?, one(PROGRAMS[2])?])
}
