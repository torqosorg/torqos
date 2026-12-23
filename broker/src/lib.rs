//! torq-broker: the only writer of the TorqOS config repo.
//!
//! Lifecycle: propose (validated + ledgered, diff stored in the ledger) → apply (approved,
//! committed, rebuilt, ledgered) → revert (one change undone by a new commit, rebuilt, ledgered).
//! If a rebuild fails, the repo is reset to the previous commit, that commit is rebuilt (the
//! failed rebuild may already have activated), and the failure is ledgered.

// No unsafe code and no dead code, ever: `forbid` cannot be undone by any `#[allow]` below it,
// so the compiler is the guard (docs/DECISIONS.md ADR-020).
#![forbid(unsafe_code)]
#![forbid(dead_code)]

pub mod agent;
pub mod ask;
pub mod backup;
pub mod check;
pub mod at;
pub mod config;
pub mod remote;
pub mod snapshot;
pub mod inputs;
pub mod ledger;
pub mod policy;
pub mod repo;
pub mod secrets;
pub mod session;
pub mod socket;

use anyhow::{bail, Context, Result};
use ledger::{Entry, Ledger, NewEntry};
use policy::{Actor, Tier};
use repo::Repo;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The largest user-tier data file the broker accepts (`Broker::check_user_data`).
const USER_DATA_MAX: u64 = 64 * 1024;
use std::os::fd::AsFd;
use std::process::{Command, Stdio};

pub struct Broker {
    pub repo: Repo,
    pub ledger: Ledger,
    state_dir: PathBuf,
    /// Shell command run after each commit: `{flake}` (the config repo at the commit), `{repo}` (its path).
    rebuild_cmd: String,
    /// The link to the running system (`/run/current-system`), recorded after every rebuild.
    current_system: PathBuf,
    /// The system profile (`/nix/var/nix/profiles/system`): what the next boot starts.
    system_profile: PathBuf,
    /// The `commit confirmed` commands (see config.rs for each).
    build_cmd: String,
    /// What evaluates a commit before it lands (`apply --ask`, ADR-069): `{flake}`, `{apply}`. Empty: this broker
    /// evaluates nothing itself, and `--ask` is refused.
    evaluate_cmd: String,
    /// The configuration a commit builds: `nixosConfigurations.<config_name>` (torq.broker.configName).
    config_name: String,
    /// The Nix store, where a derivation root evaluated must still be before it is built (ADR-069).
    store_dir: PathBuf,
    activate_cmd: String,
    snapshot_cmd: String,
    snapshot_dir: PathBuf,
    boot_cmd: String,
    schedule_cmd: String,
    /// This broker's own executable, which the scheduled rollback runs: the store path of the
    /// broker that made the change, not whatever `torq-broker` the new system has.
    exe: PathBuf,
    /// The kernel's boot ID (`/proc/sys/kernel/random/boot_id`), new on every boot.
    boot_id_file: PathBuf,
    /// Restore an anchor system with that system's own commands and PATH
    /// (`<system>/etc/torq/broker.json`), not those the change being undone installed.
    anchor_settings: bool,
    /// The accounts (`/etc/passwd`; tests: their own): where a person's home is, which their projects lie inside (ADR-062).
    passwd: PathBuf,
    /// Where each person's password hash lives, outside the config repo (modules/accounts.nix).
    passwords_dir: PathBuf,
    /// What sets a password in the running system at once: `user:hash` lines on its input.
    password_cmd: String,
    /// The people the configuration declares: the only accounts `set_password` changes.
    people: Vec<String>,
    /// What the agent may propose (ADR-041).
    agent_limits: agent::Limits,
    /// Which repositories are the releases (/etc/torq/releases.json, modules/releases.nix; tests: their own).
    releases_file: PathBuf,
    /// Nix's own caches under the broker's HOME (`.cache/nix`), removed when Nix says one is damaged (None: never).
    nix_cache: Option<PathBuf>,
    /// The agent account this run acts for (ADR-051 3; `--agent`): None, a person or the machine.
    agent: Option<String>,
    /// Whether an operation cut short is finished here (`reconcile`) before this one: not for a change of a
    /// person's own approved without a password, which leaves it to an administrator (KNOWN-GAPS 6zf).
    reconciles: bool,
    /// The backups the configuration declares, and where their keys are (ADR-038, backup.rs).
    backup: backup::Backups,
    /// Where the values of the secrets are, and what encrypts them (ADR-052, secrets.rs).
    secrets: secrets::Store,
    /// How long a use of a secret waits for its person (ask.rs).
    ask_wait: std::time::Duration,
    /// The config repo's remote, if the owner named one (ADR-036).
    remote: Option<String>,
    /// What checks an agent's proposal before it is recorded (ADR-056, check.rs): `{tree}`. Empty: nothing does.
    check_cmd: String,
    /// How long one run of the checker may take, and how many seconds a proposal waits for its turn at it.
    check_wait: std::time::Duration,
    check_turn: u64,
}

/// The fields the broker reads back from an entry, each in the shape the broker writes: anything else
/// in a ledger from elsewhere is refused before it is trusted.
fn shapes_ok(data: &serde_json::Value) -> Result<()> {
    let commits = ["commit", "anchor_commit", "reverted_commit", "from", "base", "before"];
    let systems = ["system", "anchor_system"];
    let check = |key: &str, v: &serde_json::Value| -> Result<()> {
        let Some(s) = v.as_str() else { return Ok(()) };
        if commits.contains(&key) {
            repo::revision(s).ok().filter(|r| r.len() == 40).with_context(|| format!("its {key} is not a commit"))?;
        }
        if systems.contains(&key) && !(s.starts_with("/nix/store/") && !s.contains("..") && s.bytes().all(|b| b.is_ascii_graphic())) {
            bail!("its {key} is not a store path");
        }
        if key == "label" && !snapshot::label_ok(s) {
            bail!("its label is not a snapshot's");
        }
        Ok(())
    };
    for (k, v) in data.as_object().into_iter().flatten() {
        check(k, v)?;
        for (k2, v2) in v.as_object().into_iter().flatten() {
            check(k2, v2)?;
        }
    }
    Ok(())
}

/// `data`, with the snapshot taken for it, if there is one: a change that failed has one too, and it
/// must stay reachable, as it holds a slot.
fn with_snapshot(mut data: serde_json::Value, snapshot: &serde_json::Value) -> serde_json::Value {
    if !snapshot.is_null() {
        data["snapshot"] = snapshot.clone();
    }
    data
}

/// A file of the broker's own, gone when it is dropped.
struct DropFile(PathBuf);
impl Drop for DropFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// A folder of the broker's own, gone when it is dropped.
struct DropDir(PathBuf);
impl Drop for DropDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What the last check of the running system's store paths found (`Broker::verify_store`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreCheck {
    pub at: String,
    pub paths: usize,
    pub modified: Vec<String>,
}

/// A snapshot of the data, and the change it was taken before (ADR-038).
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub change: u64,
    pub ts: String,
    pub reason: String,
    pub label: String,
}

/// A `commit confirmed` waiting for `confirm`: an `applied` entry with a `confirm` record and no
/// `confirmed` or `rolled_back` for it. Derived from the ledger alone, never from a separate file.
#[derive(Debug, Clone, Serialize)]
pub struct PendingConfirm {
    pub applied: u64,
    /// What its timer names (`schedule_rollback`); none in a commit confirmed from before it had one.
    #[serde(skip)]
    timer: Option<u64>,
    pub deadline: String,
    /// The config and the system before the commit: what an unconfirmed commit goes back to.
    pub anchor_commit: String,
    pub anchor_system: String,
    /// The system the commit activated.
    pub system: Option<String>,
    /// Who approved it: the one who may confirm it.
    pub approved_by: Option<String>,
    /// The kernel's boot ID when it was applied: a rollback "by reboot" needs a different one.
    pub boot_id: Option<String>,
    #[serde(skip)]
    tier: String,
    #[serde(skip)]
    reason: String,
}

/// Whether proposal `p` is applied only by a person who has read it and says so, and never at a set time:
/// one the ledger marks (`tainted`), and every proposal of an agent's whatever its mark says. A broker from
/// before phase 2 of ADR-055 recorded an agent's proposal unmarked where its session had read nothing
/// untrusted; one of those still waiting is an agent's all the same.
pub fn read_first(p: &Entry) -> bool {
    p.body.tainted || p.body.actor == "agent"
}

fn pending_confirm(entries: &[Entry]) -> Option<PendingConfirm> {
    let a = entries.iter().rev().find(|e| e.body.kind == "applied" && e.body.data.get("confirm").is_some())?;
    let seq = a.body.seq;
    let settled = entries
        .iter()
        // After it: an entry older than the change cannot settle it (a ledger someone else wrote could
        // hold one for a number yet to come).
        .any(|e| e.body.seq > seq && matches!(e.body.kind.as_str(), "confirmed" | "rolled_back") && e.body.data["applied"] == json!(seq));
    if settled {
        return None;
    }
    let c = &a.body.data["confirm"];
    Some(PendingConfirm {
        applied: seq,
        timer: c["timer"].as_u64(),
        deadline: c["deadline"].as_str()?.into(),
        anchor_commit: c["anchor_commit"].as_str()?.into(),
        anchor_system: c["anchor_system"].as_str()?.into(),
        system: a.body.data["system"].as_str().map(String::from),
        boot_id: c["boot_id"].as_str().map(String::from),
        approved_by: a.body.approved_by.clone(),
        tier: a.body.tier.clone(),
        reason: a.body.reason.clone(),
    })
}

/// The longest `commit confirmed` wait, in minutes (a day).
pub const MAX_CONFIRM_MINUTES: u32 = 24 * 60;

/// The largest diff a proposal may be (it is ledgered whole): 4 MiB, far beyond any configuration.
pub const MAX_DIFF: u64 = 4 << 20;
/// The agent's, smaller: a change it proposes is a person's to read (the audit of M3, M4).
pub const AGENT_MAX_DIFF: u64 = 1 << 20;
/// The agent's limits on the ledger (the audit of ADR-041): its reasons, its proposals waiting at
/// once, its refusals ledgered in an hour.
pub const AGENT_REASON_MAX: usize = 200;
pub const AGENT_WAITING_MAX: usize = 20;
/// How many of the agent's newest proposals not yet applied are judged for the waiting count.
pub const AGENT_WAITING_LOOK: usize = 100;
pub const AGENT_REFUSALS_AN_HOUR: usize = 30;
/// How many proposals a person who is no administrator may leave waiting (KNOWN-GAPS 6zf).
pub const PERSON_WAITING_MAX: usize = 20;

/// How often the rollback of an unconfirmed commit may fail to take before it is ledgered as not
/// restored (below the timer's 60 tries, so the timer's own runs reach it).
pub const MAX_ROLLBACK_ATTEMPTS: u32 = 40;

/// One shell word, for a placeholder's value.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A command template with each `{name}` replaced by its shell-quoted value, in one pass over the template: what a
/// value put in is never read again for a placeholder (a value holding `{seq}` stays as it is). Any other `{` is kept.
fn fill(template: &str, vars: &[(&str, &str)]) -> String {
    let mut cmd = String::with_capacity(template.len());
    let mut rest = template;
    'scan: while let Some(open) = rest.find('{') {
        cmd.push_str(&rest[..open]);
        rest = &rest[open..];
        for (k, v) in vars {
            if let Some(after) = rest[1..].strip_prefix(k).and_then(|r| r.strip_prefix('}')) {
                cmd.push_str(&shell_quote(v));
                rest = after;
                continue 'scan;
            }
        }
        cmd.push('{');
        rest = &rest[1..];
    }
    cmd.push_str(rest);
    cmd
}

/// How much of one line of a build's stderr is looked at: Nix's SQLite error, with its file's path, is far shorter.
const LINE_LOOKED_AT: usize = 4096;
/// How much of a command's standard error the broker keeps to read (`watched`): an evaluation's warnings.
const KEPT_STDERR: usize = 64 << 10;
/// Where the broker keeps SSH as the last commit `apply --ask` landed has it (ADR-069): that commit's id and SSH_NIX's answer.
const SSH_KEPT: &str = "ssh-head.json";
/// How long a build's stderr is still passed on after the build has ended: anything it left running may hold the
/// pipe open for good, and the broker must not wait on that with its lock held.
const STDERR_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

/// Why a rebuild failed, as a person can read it (KNOWN-GAPS 6zzzk), from what it wrote on stderr: the services
/// that would not start in the new system (switch-to-configuration's "the following units failed"), or Nix's first
/// error with its reason and the last line the failed build printed. Store paths are given by their names only.
/// None: neither is there, and the command is said instead.
fn why_rebuild_failed(stderr: &str) -> Option<String> {
    let short = |s: &str| -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(at) = rest.find("/nix/store/") {
            out.push_str(&rest[..at]);
            let after = &rest[at + "/nix/store/".len()..];
            let hashed = after.len() > 33 && after.as_bytes()[32] == b'-' && after[..32].bytes().all(|b| b.is_ascii_alphanumeric());
            rest = if hashed { &after[33..] } else { after };
        }
        out.push_str(rest);
        out.chars().filter(|c| !c.is_control()).take(400).collect()
    };
    let lines: Vec<&str> = stderr.lines().collect();
    let failed: Vec<&str> = lines.iter().filter_map(|l| l.trim().strip_prefix("warning: the following units failed: ")).collect();
    if !failed.is_empty() {
        return Some(short(&format!("these services failed to start in the new system: {}", failed.join(", "))));
    }
    let first = lines.iter().position(|l| l.starts_with("error:"))?;
    let mut said = lines[first].to_string();
    let mut last_log = None;
    for l in &lines[first + 1..] {
        let Some(t) = l.strip_prefix("       ") else { break };
        match t.strip_prefix("> ") {
            Some(log) if !log.trim().is_empty() => last_log = Some(log.trim()),
            Some(_) => {}
            None if t.starts_with("Reason:") => {
                said.push(' ');
                said.push_str(t.trim());
            }
            None => {}
        }
    }
    if let Some(log) = last_log {
        said.push_str(" Its last line: ");
        said.push_str(log);
    }
    Some(short(&said))
}

/// Whether one line of Nix's says that a database of its own, under `within` ("(in '<cache>/"), is damaged, and that
/// this ended it: Nix names the file in its SQLite errors, so the store's own database (/nix/var/nix/db) is never
/// taken for a cache, and a fault Nix reports as "error (ignored)" and carries on past is not the build's failure.
fn cache_damage_ended_it(line: &[u8], within: &str) -> bool {
    let line = String::from_utf8_lossy(line);
    line.contains(within) && !line.contains("(ignored)") && DAMAGE.iter().any(|m| line.contains(m))
}

/// What SQLite says (Nix puts its message in "<what>: <message> (in '<file>')": libnixstore's format string) of a
/// database it cannot read: SQLITE_CORRUPT's, SQLITE_NOTADB's, and the one a damaged schema gives when the
/// database is opened (all three strings are in the libsqlite3 Nix 2.34 links). Others it says (busy, full disk,
/// I/O error) are not damage to the file, and are not here.
const DAMAGE: &[&str] = &["database disk image is malformed", "file is not a database", "malformed database schema"];

/// Whether a command that failed on a damaged cache may be run again: only if it did not change the system
/// (the links to the running system and the system profile, `before` and `after` it, are the same).
///
/// Why the two links are enough (KNOWN-GAPS 6t). Only two commands reach this path (`run_again_if_cache_damaged`'s
/// callers): `rebuild` (the rebuild setting) and `build_system` (the build setting). On a real machine both are the
/// module's fixed settings (/etc/torq/broker.json, config.rs `REBUILD` and `BUILD`), never a caller's.
/// - `BUILD` is one `nix build`: it adds store paths and makes the out-link `state/confirm-system` (a GC root). Run
///   twice it does the same, so it is safe whatever the links say, and neither link can move.
/// - `REBUILD` is `nix build` (store paths and a temporary link only), then `nix-env --set` (moves the system profile),
///   then `switch-to-configuration switch` (activates; moves /run/current-system), each only after the one before
///   succeeded (`&&`; test `the_default_rebuild_builds_then_sets_the_profile_then_switches`). So it has an effect
///   beyond the store only after the profile has moved, and the profile link shows that. Where it does not move
///   (the profile already holds that very system: `nix-env --set` makes no new generation for the same path), what
///   is left is a `switch` to the system already current or already the boot default, which does the same
///   again when run again. Nix's own cache is not touched by `nix-env` or by the switch, so a damaged-cache failure
///   in practice comes from the build step, before any effect.
/// A command set by hand (`--rebuild-cmd`, in tests, or a changed module option) is the owner's own; one that
/// acts before it builds is told apart only by what the links show, and the module option says it must be safe to run twice.
fn may_run_again(before: &(Option<PathBuf>, Option<PathBuf>), after: &(Option<PathBuf>, Option<PathBuf>)) -> bool {
    before == after
}

/// Run `c`, its stderr passed on to the broker's own as it comes (bytes, so a progress line drawn with \r shows), and
/// whether Nix said there that one of its caches under `cache` is damaged. The output's `stderr` is the first
/// `KEPT_STDERR` bytes of it, and the last as many (an evaluation's warnings, and the error that stopped it: ADR-069).
fn watched(c: &mut Command, cache: Option<&Path>) -> std::io::Result<(std::process::Output, bool)> {
    use std::io::Read as _;
    let mut child = c.stderr(Stdio::piped()).spawn()?;
    let err = child.stderr.take();
    let within = cache.map(|p| format!("(in '{}/", p.display()));
    let damaged = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (seen, (ended, end)) = (damaged.clone(), std::sync::mpsc::channel());
    std::thread::spawn(move || {
        let mut to = std::io::stderr();
        let (mut line, mut chunk, mut kept, mut tail) = (Vec::new(), [0u8; 8192], Vec::new(), std::collections::VecDeque::<u8>::new());
        let look = |line: &[u8]| {
            if within.as_deref().is_some_and(|w| cache_damage_ended_it(line, w)) {
                seen.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        };
        if let Some(mut err) = err {
            loop {
                let n = match err.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                // The broker's own stderr: if it is gone, there is nowhere left to say so.
                let _ = to.write_all(&chunk[..n]);
                let head = n.min(KEPT_STDERR.saturating_sub(kept.len()));
                kept.extend_from_slice(&chunk[..head]);
                tail.extend(&chunk[head..n]);
                let over = tail.len().saturating_sub(KEPT_STDERR);
                tail.drain(..over);
                for &b in &chunk[..n] {
                    if b == b'\n' || b == b'\r' {
                        look(&line);
                        line.clear();
                    } else if line.len() < LINE_LOOKED_AT {
                        line.push(b);
                    }
                }
            }
            look(&line);
        }
        if !tail.is_empty() {
            kept.extend_from_slice(b"\n[...]\n");
            kept.extend(tail);
        }
        // The broker may have stopped waiting already (STDERR_AFTER): then nobody is told, and nobody needs to be.
        let _ = ended.send(kept);
    });
    let mut out = child.wait_with_output()?;
    // Ended, or still held open by something the command left behind: either way the broker goes on.
    if let Ok(kept) = end.recv_timeout(STDERR_AFTER) {
        out.stderr = kept;
    }
    Ok((out, damaged.load(std::sync::atomic::Ordering::Relaxed)))
}

/// Another broker operation holds the lock: try again later. Its own type, so the CLI can say
/// "busy" (exit 75) without matching error text. Its words are the whole of what is said.
#[derive(Debug)]
pub struct Busy(pub String);

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Busy {}

/// An apply or revert that was interrupted and not yet reconciled.
#[derive(Debug, Clone, Serialize)]
pub struct Interrupted {
    pub op: String,
    pub target: u64,
}

/// A repository a new machine could adopt (ADR-036), as `adopt_inspect` found it.
#[derive(Debug, serde::Serialize)]
pub struct Adoptable {
    pub url: String,
    pub host: String,
    pub user: String,
    /// The remote its configuration names, if any.
    pub remote: Option<String>,
    pub entries: usize,
    pub head: String,
    /// The ledger commit checked.
    pub tip: String,
    /// The remote's host key, as pinned at first contact (its SHA-256 fingerprint): for the person to
    /// compare, since anyone answering first would be pinned.
    pub host_key: Option<String>,
    /// Changes it made (applied, reverted, repaired), of its `entries`.
    pub changes: usize,
    /// Whether its configuration turns SSH on, who has keys, and which Nix files it attaches: what the
    /// person is giving this machine to.
    pub ssh: bool,
    pub keyed: Vec<String>,
    pub files: Vec<String>,
    /// Whether its tree turns development mode on (`torq.dev.enable`): adopted, this machine is one too.
    pub dev: bool,
}

/// How the machine compares with its ledger. See `Broker::status`.
#[derive(Debug)]
pub struct Status {
    pub ledger: std::result::Result<usize, String>,
    /// Where the ledger and the repository disagree about a change: each must be rewritten to agree
    /// with the other, and a rewrite of one is seen here.
    pub disagreements: Vec<String>,
    /// A torn last line is waiting: the next entry or push mends it.
    pub torn: bool,
    /// Store paths of the running system whose contents are not what the store recorded for them: the
    /// last daily check's (`verify-store`), or none if there has been none.
    pub store_modified: Vec<String>,
    /// The config repo's HEAD; None if git cannot read it.
    pub head: Option<String>,
    /// Uncommitted changes in the config repo (only the broker writes it).
    pub dirty: bool,
    /// The commit the ledger says the config repo is at.
    pub ledgered_commit: Option<String>,
    pub running_system: Option<String>,
    /// What the next boot starts (the system profile), if there is one.
    pub next_boot: Option<String>,
    /// The system the ledger says is running: recorded by init and after every rebuild (None if
    /// the last record has none, e.g. written by an older broker).
    pub ledgered_system: Option<String>,
    /// The running system is not the last ledgered build but one an earlier entry recorded (that entry's number): the
    /// machine was started from an older boot entry, say. A system the broker built and ran, so not drift: a note,
    /// not a problem (the owner, 2026-12-21). A changed boot default is drift as ever.
    pub earlier: Option<u64>,
    /// The last rebuild failed and could not restore the previous system (its ledger entry).
    pub unrestored: Option<String>,
    /// An apply or revert that was interrupted and not yet reconciled.
    pub interrupted: Option<Interrupted>,
    /// A broker operation is running (who holds the lock): mid-switch, the running system has
    /// changed before the ledger records it, so nothing is compared.
    pub busy: Option<String>,
    /// A commit confirmed waiting for `confirm`. Its boot default is, rightly, still the old system.
    pub pending_confirm: Option<PendingConfirm>,
    /// Its deadline passed more than two minutes ago and it has not been rolled back.
    pub overdue: bool,
    /// The last exchange with the config repo's remote (ADR-036), if it has one: read, not asked —
    /// status goes nowhere on the network.
    pub remote: Option<remote::Pushed>,
    /// A disagreement with the remote, kept until a person clears it.
    pub remote_alarm: Option<remote::Alarm>,
    /// The remote set, but its URL refused (not SSH): nothing is pushed.
    pub remote_refused: Option<String>,
}

impl Status {
    /// Everything that is not as the ledger says, worded for a person. Empty means all is well —
    /// or that it could not be checked because an operation is running (`busy`).
    pub fn problems(&self) -> Vec<String> {
        let mut p = self.drift();
        {
            p.extend(self.disagreements.iter().map(|d| format!("the ledger and the repository disagree: {d}")));
            if self.torn {
                p.push("the ledger's last line was cut short (a power cut?): the next change or push removes it, and says so".into());
            }
        }
        p
    }

    /// The machine against its ledger, and its remote. Not what the record says of
    /// itself, which `repair` has no business rebuilding for.
    pub fn drift(&self) -> Vec<String> {
        let mut p = Vec::new();
        if let Err(e) = &self.ledger {
            p.push(format!("ledger: {e}"));
        }
        // The remote (ADR-036). What a person reads here is this machine's own record: root can
        // rewrite it as it can the ledger. The check that root cannot reach is the remote itself —
        // its ledger branch, read from anywhere.
        if let Some(a) = &self.remote_alarm {
            p.push(format!(
                "this machine's ledger and its remote's disagree (since {}): {} — nothing more is pushed until a person looks into it and clears it (torq-broker remote-clear)",
                a.at, a.why
            ));
        }
        if let Some(why) = &self.remote_refused {
            p.push(format!("the remote is not used: {why}"));
        }
        if let Some(last) = &self.remote {
            let day_ago = chrono::Utc::now() - chrono::Duration::hours(24);
            let since = last.failing_since.as_deref().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok());
            if !last.ok && since.is_some_and(|t| t < day_ago) {
                p.push(format!(
                    "nothing has reached the remote for a day or more (failing since {}; {}): {}",
                    last.failing_since.as_deref().unwrap_or("?"),
                    last.last_ok.as_deref().map_or("never pushed".to_string(), |t| format!("last pushed {t}")),
                    last.error.as_deref().unwrap_or("?")
                ));
            }
            if let Some(why) = last.main.as_deref().filter(|w| w.starts_with("the remote's main")) {
                p.push(format!("{why} — the ledger is pushed; the configuration there is behind"));
            }
        }
        if !self.store_modified.is_empty() {
            p.push(format!("the system's files in the store were changed after they were built ({}): `repair` puts them back", self.store_modified.iter().take(3).cloned().collect::<Vec<_>>().join(", ")));
        }
        // The rest compares the machine with its record, which an operation is changing: meaningless while
        // one runs. What the record says of itself, above, holds all the same.
        if self.busy.is_some() {
            return p;
        }
        if let Some(i) = &self.interrupted {
            p.push(format!("the {} of #{} was interrupted: run `torq-broker reconcile --approved-by <name>`", i.op, i.target));
        }
        if let Some(e) = &self.unrestored {
            p.push(format!(
                "the last rebuild ({e}) failed and could not restore the previous system: the running system \
                 may not match the config; fix the cause, then `torq-broker repair --approved-by <name>`"
            ));
        }
        match &self.head {
            None if self.ledgered_commit.is_some() => {
                p.push("config repo cannot be read (git rev-parse HEAD failed)".to_string())
            }
            Some(head) if Some(head) != self.ledgered_commit.as_ref() => p.push(format!(
                "config repo is at {head}, not the last ledgered commit {}: it was changed outside the broker",
                self.ledgered_commit.as_deref().unwrap_or("(none)")
            )),
            _ => {}
        }
        if self.dirty {
            p.push("config repo has uncommitted changes, made outside the broker".to_string());
        }
        if let Some(pc) = self.pending_confirm.as_ref().filter(|_| self.overdue) {
            p.push(format!(
                "change #{} (commit confirmed) was not confirmed by {} and has not been rolled back: \
                 `torq-broker expire-confirm` rolls it back",
                pc.applied, pc.deadline
            ));
        }
        if let Some(want) = &self.ledgered_system {
            if self.running_system.as_ref() != Some(want) && self.earlier.is_none() {
                p.push(format!(
                    "running system is {}, not the last ledgered build {want}: it was switched outside the \
                     broker (e.g. another configuration built and switched to by hand, or an old boot entry)",
                    self.running_system.as_deref().unwrap_or("(unknown)")
                ));
            }
            let waiting_anchor = self.pending_confirm.as_ref().map(|pc| &pc.anchor_system);
            if let Some(next) = self.next_boot.as_ref().filter(|n| *n != want && Some(*n) != waiting_anchor) {
                p.push(format!(
                    "the next boot would start {next}, not the last ledgered build {want}: the boot default \
                     was changed outside the broker"
                ));
            }
        }
        p
    }
}

/// Exclusive lock so only one broker operation runs at a time. An OS file lock (flock), so the
/// kernel releases it when the last process holding it dies: a dead broker cannot wedge later ones.
struct Lock(fs::File);
impl Lock {
    /// Wait briefly for the lock: a status check holds it for milliseconds, and an operation that
    /// collides with one must not fail for it. A real operation holds it for minutes; after a few
    /// seconds, refuse and say who has it.
    fn acquire(dir: &Path) -> Result<Self> {
        Self::acquire_named(dir, "broker.lock", 3)
    }

    /// `name`, waited for up to `secs`.
    fn acquire_named(dir: &Path, name: &str, secs: u64) -> Result<Self> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        loop {
            if let Some(l) = Self::try_named(dir, name)? {
                return Ok(l);
            }
            if std::time::Instant::now() >= deadline {
                return Err(Busy(match name {
                    "broker.lock" => format!("another broker operation is running ({})", Self::busy(dir)),
                    // Said to an agent, whose proposal waited its turn at the checker (ADR-056): no path of ours.
                    "check.lock" => "another proposal is being checked: try again shortly".to_string(),
                    _ => format!("another broker operation is running ({} is held)", dir.join(name).display()),
                })
                .into());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// The lock, or None while another operation holds it.
    fn try_acquire(dir: &Path) -> Result<Option<Self>> {
        Self::try_named(dir, "broker.lock")
    }

    fn try_named(dir: &Path, name: &str) -> Result<Option<Self>> {
        fs::create_dir_all(dir)?;
        let p = dir.join(name);
        OpenOptions::new().write(true).create(true).truncate(false).open(&p)?;
        // Read-only: the fd is handed to the rebuild as stdin, and nothing should write into it.
        let f = fs::File::open(&p)?;
        match f.try_lock() {
            Ok(()) => Ok(Some(Lock(f))),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e).context("locking the broker"),
        }
    }

    /// Who holds the lock, for messages.
    fn busy(dir: &Path) -> String {
        let p = dir.join("broker.lock");
        let h = holders(&p);
        format!("{}; held by: {}", p.display(), if h.is_empty() { "unknown".to_string() } else { h.join(", ") })
    }

    /// The lock as a child's stdin, so the rebuild's whole process tree holds it too. Killing the
    /// broker does not stop the build or the switch (`torq-switch`, its own unit), which may still
    /// switch the system; the next operation
    /// must wait for it rather than race it. A dup shares the open file description, which is what
    /// flock locks belong to, so the lock lasts until the last holder exits. The rebuild
    /// therefore has no terminal: anything that prompts (nix flake config, sudo, ssh host keys)
    /// reads EOF and fails, which is what a broker wants.
    fn for_child(&self) -> Result<Stdio> {
        Ok(Stdio::from(self.0.try_clone()?))
    }
}

/// Processes with `path` open. For the "operation is running" error (a process that inherited the
/// lock from a rebuild and outlived it would otherwise wedge the broker silently), and to tell a
/// stale git `index.lock` from a live one.
fn holders(path: &Path) -> Vec<String> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let me = std::process::id().to_string();
    let mut found = Vec::new();
    for proc in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let name = proc.file_name();
        // Skip ourselves (we have the broker lock open too, having just failed to lock it) and the
        // non-pid entries `self`/`thread-self`, which are links back to us.
        if name == me.as_str() || !name.to_string_lossy().bytes().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(fds) = fs::read_dir(proc.path().join("fd")) else { continue };
        if fds.flatten().any(|fd| fs::read_link(fd.path()).is_ok_and(|t| t == path)) {
            let comm = fs::read_to_string(proc.path().join("comm")).unwrap_or_default();
            found.push(format!("{} ({})", proc.file_name().to_string_lossy(), comm.trim()));
        }
    }
    found
}

/// What `apply` checked of a proposal, and what it will commit (`vet_apply`, `land`).
struct ApplyVetted {
    p: Entry,
    files: Vec<String>,
    tier: Tier,
    rechecked_on: Option<String>,
    anchor_system: Option<String>,
    /// The commit's message.
    msg: String,
    /// HEAD when it was checked: the commit's parent.
    before: String,
    next_seq: u64,
    /// The proposal's diff, in the broker's state folder while it is applied.
    diff_file: DropFile,
}

/// A commit made and evaluated before it lands (`apply --ask`, ADR-069): the git object, off the branch, and the
/// derivation root evaluated from it (None: nothing needed evaluating, `builds_nothing`).
struct Prepared {
    commit: String,
    drv: Option<String>,
}

/// The answer to `apply --ask`'s question: land it (with the derivation evaluated and SSH as it has it, if anything was
/// evaluated); the person said no; or it could not be applied (refused, or it does not evaluate), and why.
enum Asked {
    Yes(Option<String>, Option<serde_json::Value>),
    No,
    Refused(String),
}

/// An apply or revert in flight, written to `state/pending.json` before its commit and removed
/// once its outcome is in the ledger. The commit happens before the (minutes-long) rebuild and the
/// ledger entry after it, so a broker that dies in between leaves a commit nobody ledgered; the
/// next operation finds this record and reconciles (see `Broker::reconcile_locked`).
#[derive(Debug, Serialize, Deserialize)]
struct Pending {
    /// The record's format (`PENDING_VERSION`); absent in records written before it existed (0).
    /// A broker refuses a record newer than it understands rather than misreading it.
    #[serde(default)]
    version: u32,
    /// "apply", "revert", or "expire" (the rollback of an unconfirmed commit).
    op: String,
    /// The proposal (apply) or applied entry (revert, expire) being acted on.
    target: u64,
    /// HEAD before the operation: the last ledgered config.
    before: String,
    /// Ledger length before the operation; an outcome entry would come after it.
    ledger_len: usize,
    /// The operation's commit, recorded as soon as it exists so it is never lost from the audit.
    commit: Option<String>,
    approved_by: String,
    tier: String,
    tainted: bool,
    /// A commit confirmed (apply) or its rollback (expire): the system to go back to — directly,
    /// not by rebuilding the old config.
    #[serde(default)]
    anchor_system: Option<String>,
    /// expire: how many times the restore has not taken.
    #[serde(default)]
    attempts: u32,
}

impl Pending {
    /// The ledger entry kinds that settle this operation, and the data key naming its target.
    fn outcome(&self) -> Result<(&'static [&'static str], &'static str)> {
        match self.op.as_str() {
            "apply" => Ok((&["applied", "apply_failed"], "proposal")),
            "revert" => Ok((&["reverted", "revert_failed"], "applied")),
            "expire" => Ok((&["rolled_back"], "applied")),
            other => bail!("pending.json names an unknown operation '{other}'"),
        }
    }
}

const PENDING_VERSION: u32 = 1;

/// A proposal that passed everything it is judged by (`Broker::vet`), not yet recorded.
struct Vetted {
    diff: String,
    files: Vec<String>,
    /// What it does, as git writes it.
    effect: String,
    standing: Vec<String>,
    cuts_off: Vec<String>,
    tier: Tier,
    /// An agent's: the id of the git tree it leaves (ADR-056). None: a person's, which they checked.
    tree: Option<String>,
}

/// First-boot setup in flight (`Broker::set_up`), written to `state/setup.json` before the config
/// repo gets its history and removed once change #1 is in the ledger. Setup switches before it
/// ledgers: a broker that dies after the switch leaves a machine that boots its new system with no
/// ledger. That system's `torq-broker-init` (or any broker operation) finds this record and
/// finishes setup (`Broker::finish_setup`). Its own file, not pending.json: an apply's record must
/// never start `torq-broker-init` (modules/broker.nix).
#[derive(Debug, Serialize, Deserialize)]
struct SetupRecord {
    /// Setup's commit, recorded as soon as it exists.
    commit: Option<String>,
}

/// fsync a directory, making a create, rename or unlink in it durable.
fn sync_dir(dir: &Path) -> Result<()> {
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

/// The commit the ledger says the config repo is at: that of the last entry that moved it.
/// (apply_failed / revert_failed carry none: the config is back at the previous commit.)
fn ledgered_commit(entries: &[Entry]) -> Option<String> {
    entries
        .iter()
        .rev()
        .filter(|e| matches!(e.body.kind.as_str(), "init" | "adopted" | "applied" | "reverted" | "interrupted" | "repaired" | "rolled_back"))
        .find_map(|e| e.body.data.get("commit").and_then(|v| v.as_str()).map(String::from))
}

/// The broker runs each switch in a transient unit of its own (`systemd-run --pipe`, config.rs
/// REBUILD), which inherits the broker's lock through stdin. A switch running in it, or in the one
/// `nixos-rebuild` used (a system from before ADR-032, or one started by hand), is a switch the
/// broker must not race. The first is the one messages name.
const SWITCH_UNITS: [&str; 2] = ["torq-switch.service", "nixos-rebuild-switch-to-configuration.service"];
const SWITCH_UNIT: &str = SWITCH_UNITS[0];

fn switch_running() -> bool {
    SWITCH_UNITS.iter().any(|u| config::command("systemctl").args(["is-active", "--quiet", u]).status().is_ok_and(|s| s.success()))
}

impl Broker {
    pub fn new(repo: impl Into<PathBuf>, state_dir: impl Into<PathBuf>, rebuild_cmd: impl Into<String>) -> Self {
        let state_dir = state_dir.into();
        Self {
            repo: Repo::new(repo),
            ledger: Ledger::open(state_dir.join("ledger.jsonl")),
            state_dir,
            rebuild_cmd: rebuild_cmd.into(),
            current_system: PathBuf::from("/run/current-system"),
            system_profile: PathBuf::from("/nix/var/nix/profiles/system"),
            build_cmd: config::BUILD.into(),
            evaluate_cmd: String::new(),
            config_name: "torq".into(),
            store_dir: PathBuf::from("/nix/store"),
            activate_cmd: config::ACTIVATE.into(),
            snapshot_cmd: String::new(),
            snapshot_dir: "/.snapshots".into(),
            boot_cmd: config::BOOT.into(),
            schedule_cmd: config::SCHEDULE.into(),
            exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("torq-broker")),
            boot_id_file: PathBuf::from("/proc/sys/kernel/random/boot_id"),
            anchor_settings: false,
            passwd: PathBuf::from("/etc/passwd"),
            passwords_dir: PathBuf::from("/var/lib/torq/secrets/passwords"),
            password_cmd: "chpasswd -e".into(),
            people: Vec::new(),
            agent_limits: agent::Limits::default(),
            releases_file: PathBuf::from(torq_wire::releases::FILE),
            nix_cache: None,
            agent: None,
            reconciles: true,
            backup: backup::Backups::default(),
            secrets: secrets::Store::default(),
            ask_wait: std::time::Duration::from_secs(ask::WAIT_SECONDS),
            remote: None,
            check_cmd: String::new(),
            check_wait: check::WAIT,
            check_turn: check::TURN,
        }
    }

    /// The people the configuration declares (its normal users, from the broker's fixed settings).
    /// The config repo's remote (ADR-036): `torq.remote.url`, from broker.json.
    pub fn with_remote(mut self, url: Option<&str>) -> Self {
        self.remote = url.map(String::from);
        self
    }

    /// The remote, if there is one (its URL checked: SSH only).
    pub fn remote(&self) -> Result<Option<remote::Remote>> {
        self.remote.as_deref().map(|u| remote::Remote::new(u, &self.state_dir)).transpose()
    }

    /// After a change: the configuration and the ledger to the remote, if there is one (ADR-036).
    ///
    /// First the remote's ledger: its history must be one line (no merge), hold the commit checked
    /// last time, and every push since must start with the one before; then this ledger must start
    /// with the remote's newest. Anything else raises the alarm — sticky: nothing more is pushed
    /// until a person clears it (`remote-clear`, ledgered) — and so does a remote whose ledger has
    /// gone after one was pushed, or whose host key changed. Then the ledger, as a commit on top of
    /// the remote's newest, and `main` with it (not while a commit confirmed waits: it may yet be
    /// rolled back, and `main` is never rewound) — atomic, never forced. Busy: nothing (the operation
    /// pushes when it is done). Out of reach: recorded; the change stands.
    pub fn sync_remote(&self) -> Result<Option<remote::Pushed>> {
        let Some(r) = self.remote()? else { return Ok(None) };
        // One push at a time, under a lock of its own: what waits on the network is no operation's, and
        // holding the broker's across it let any account's requests keep every check busy (the audit of
        // M3, M1). Three exchanges of 60 s each at most: another push still running then is a stuck one.
        let _push = match Lock::acquire_named(&self.state_dir, "push.lock", 200) {
            Ok(l) => l,
            Err(e) if e.downcast_ref::<Busy>().is_some() => return Ok(None),
            Err(e) => return Err(e),
        };
        let now = || chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let before = r.last();
        let last_ok = before.as_ref().and_then(|p| if p.ok { Some(p.at.clone()) } else { p.last_ok.clone() });
        let failing_since = before.as_ref().and_then(|p| if p.ok { None } else { p.failing_since.clone().or(Some(p.at.clone())) }).unwrap_or_else(now);
        let fail = |error: String, anchor: Option<remote::Anchor>| remote::Pushed {
            at: now(),
            ok: false,
            error: Some(error),
            main: None,
            entries: 0,
            anchor,
            last_ok: last_ok.clone(),
            failing_since: Some(failing_since.clone()),
        };
        // Before anything reads it: a remote that had seen a torn line would never match again.
        if let Err(e) = self.ledger.mend() {
            let p = fail(format!("the ledger's last line is torn and could not be mended: {e:#}"), None);
            r.record(&p)?;
            return Ok(Some(p));
        }
        if !r.key().exists() {
            let p = fail("no key yet: request system remote key".into(), None);
            r.record(&p)?;
            return Ok(Some(p));
        }
        let ssh = r.ssh_command();
        let anchor = self.check_remote(&r, &ssh);
        if let remote::Anchor::Differs { why } = &anchor {
            r.raise(why)?;
        }
        if let Some(a) = r.alarm() {
            let p = fail(format!("not pushed: {}", a.why), Some(anchor));
            r.record(&p)?;
            return Ok(Some(p));
        }
        if let remote::Anchor::Unreachable { error } = &anchor {
            let p = fail(error.clone(), Some(anchor.clone()));
            r.record(&p)?;
            return Ok(Some(p));
        }
        // The ledger first, alone: whatever becomes of `main`, the ledger reaches the remote.
        let entries = self.ledger.read_all()?;
        let recorded = {
            let _held = self.ledger.shared();
            let texts = self.proposal_texts(&entries);
            self.ledger.text().and_then(|text| self.repo.record_ledger(&text, &texts, entries.len(), r.verified().as_deref()))
        };
        let ledger = recorded.and_then(|c| self.repo.push_ledger(&r.url, &ssh).map(|()| c));
        let commit = match ledger {
            Ok(c) => c,
            Err(e) => {
                let p = fail(format!("{e:#}"), Some(anchor));
                r.record(&p)?;
                return Ok(Some(p));
            }
        };
        r.set_verified(&commit)?;
        // Then `main` — never while it may yet be rewound: a commit confirmed waiting (its rollback),
        // an operation unfinished (its reconcile), a setup not yet done; never forced.
        // The commit is chosen under the broker's lock, where no operation is half done, and pushed after
        // it is let go: a commit settled then is one no rollback rewinds.
        let settled = match Lock::acquire(&self.state_dir) {
            Err(e) if e.downcast_ref::<Busy>().is_some() => Err("not pushed while an operation runs (the next push takes it)".to_string()),
            Err(e) => return Err(e),
            Ok(_l) => {
                if pending_confirm(&self.ledger.read_all()?).is_some() {
                    Err("not pushed while a commit confirmed waits (it may yet be rolled back)".to_string())
                } else if self.read_pending()?.is_some() || self.setup_path().exists() {
                    Err("not pushed while an operation is unfinished".to_string())
                } else {
                    Ok(self.repo.head()?)
                }
            }
        };
        let main = match settled {
            Err(why) => Some(why),
            Ok(rev) => self.repo.push_main(&r.url, &ssh, &rev).err().map(|e| format!("the remote's main did not take this configuration: {e:#}")),
        };
        let p = remote::Pushed { at: now(), ok: true, error: None, main, entries: entries.len(), anchor: Some(anchor), last_ok: Some(now()), failing_since: None };
        r.record(&p)?;
        Ok(Some(p))
    }

    /// What the remote's ledger says of this one (the checks of `sync_remote`), fetched now. On
    /// agreement, its newest commit is the one verified.
    fn check_remote(&self, r: &remote::Remote, ssh: &str) -> remote::Anchor {
        let differs = |why: String| remote::Anchor::Differs { why };
        let tip = match self.repo.fetch_remote_ledger(&r.url, ssh) {
            Err(e) => {
                let error = format!("{e:#}");
                // A host key that changed is not "out of reach": it is someone else answering, or a
                // key the owner rotated — a person decides which (the review of ADR-036).
                if error.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") || error.contains("Host key verification failed") {
                    return differs("the remote's host key is not the one pinned (someone else answering, or a new key: a person decides)".into());
                }
                return remote::Anchor::Unreachable { error };
            }
            Ok(None) if r.verified().is_some() => return differs("the remote's ledger is gone, though it was given one".into()),
            Ok(None) => return remote::Anchor::Empty,
            Ok(Some(tip)) => tip,
        };
        let walk = || -> Result<remote::Anchor> {
            if !self.repo.ledger_history_linear(&tip)? {
                return Ok(differs("the remote's ledger history has a merge in it: a rewrite set beside what it rewrites".into()));
            }
            let since = r.verified();
            if let Some(v) = &since {
                if !self.repo.has_ancestor(v, &tip)? {
                    return Ok(differs("the remote's ledger no longer holds the history checked before: it was rewritten".into()));
                }
            }
            // One ledger at a time: each push since the last check must start with the one before.
            let mut prev = since.as_deref().map(|v| self.repo.ledger_at_most(v, remote::MAX_LEDGER)).transpose()?;
            for (i, c) in self.repo.ledger_commits(since.as_deref(), &tip)?.iter().enumerate() {
                let text = self.repo.ledger_at_most(c, remote::MAX_LEDGER)?;
                if let Some(p) = &prev {
                    if let remote::Anchor::Differs { why } = remote::anchor(Some(p), &text) {
                        return Ok(differs(format!("the remote's ledger was rewritten by a later push ({} after the last check): {why}", i + 1)));
                    }
                }
                prev = Some(text);
            }
            let local = {
                let _held = self.ledger.shared();
                self.ledger.text().unwrap_or_default()
            };
            let a = remote::anchor(prev.as_deref(), &local);
            if matches!(a, remote::Anchor::Agrees { .. }) {
                r.set_verified(&tip)?;
            }
            Ok(a)
        };
        // Fetched, the remote's ledger is here to read: what cannot be read of it (no ledger.jsonl in a
        // commit, a broken object) is a disagreement, not "out of reach" (the second review of ADR-036).
        walk().unwrap_or_else(|e| differs(format!("the remote's ledger cannot be read: {e:#}")))
    }

    /// The remote's `incoming` configuration, fetched into the config repo (`request system pull`
    /// then loads it into a candidate): its commit, or None. Nothing is applied.
    pub fn fetch_incoming(&self) -> Result<Option<String>> {
        let r = self.remote()?.context("no remote is set: nothing to pull from")?;
        if !r.key().exists() {
            bail!("no key for the remote yet: request system remote key");
        }
        // Not from a remote whose ledger disagrees with this one's: what it offers is in question.
        if let Some(a) = r.alarm() {
            bail!("not pulled: this machine's ledger and the remote's disagree ({}) — a person looks into it first", a.why);
        }
        // A lock of its own, not the broker's: a fetch (up to two minutes) must not hold everyone's
        // changes back (the review of pull). Git takes objects and a ref while the broker commits.
        let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.state_dir.join("fetch.lock"))?;
        lock.try_lock().map_err(|_| anyhow::anyhow!("another fetch from the remote is running: try again when it is done"))?;
        self.repo.fetch_incoming(&r.url, &r.ssh_command())
    }

    /// The machine's key for a remote it is about to adopt from (first-boot setup, ADR-036): its
    /// public half, for the person to add to the repository. A host key pinned by an adoption given
    /// up is forgotten: this one starts from nothing.
    pub fn adopt_key(&self, url: &str, host: &str) -> Result<String> {
        if !self.ledger.read_all()?.is_empty() || self.repo.is_initialised() {
            bail!("this machine already has a configuration: only a new one adopts");
        }
        let r = remote::Remote::new(url, &self.state_dir)?;
        r.forget_host()?;
        r.public_key(host)
    }

    /// Fetch the repository at `url` into a staging repository and check it, changing nothing of the
    /// machine: what it is, for a person to read before adopting it.
    pub fn adopt_inspect(&self, url: &str) -> Result<Adoptable> {
        if !self.ledger.read_all()?.is_empty() || self.repo.is_initialised() {
            bail!("this machine already has a configuration: only a new one adopts");
        }
        let r = remote::Remote::new(url, &self.state_dir)?;
        if !r.key().exists() {
            bail!("no key for the remote yet");
        }
        let stage = Repo::new(self.state_dir.join("adopt.git"));
        stage.stage_from(url, &r.ssh_command())?;
        let mut a = self.check_stage(&stage, url)?;
        a.host_key = r.host_fingerprint();
        Ok(a)
    }

    /// The checks of a staged repository, none of them to the network. Its ledger: one line, each
    /// push extending the one before, the chain whole, nothing still waiting (a repository's ledger
    /// is someone else's text: an unsettled commit confirmed would drive the boot's rollback, as
    /// root), and `main` the commit it ends at. Its tree: no path no one may change, and this
    /// machine's own files plain files or absent (a link there would be followed, as root).
    pub fn check_stage(&self, stage: &Repo, url: &str) -> Result<Adoptable> {
        const MAX_LEDGER: u64 = remote::MAX_LEDGER;
        const MAX_PUSHES: usize = 100_000;
        const MAX_SETTING: u64 = 1 << 20;
        let tip = stage.commit_of("refs/torq/remote-ledger")?;
        if !stage.ledger_history_linear(&tip)? {
            bail!("the repository's ledger history has a merge in it: refused");
        }
        let commits = stage.ledger_commits(None, &tip)?;
        if commits.len() > MAX_PUSHES {
            bail!("the repository's ledger has {} pushes: more than a machine makes", commits.len());
        }
        let mut prev: Option<String> = None;
        for c in &commits {
            let text = stage.ledger_at_most(c, MAX_LEDGER)?;
            if let remote::Anchor::Differs { why } = remote::anchor(prev.as_deref(), &text) {
                bail!("the repository's ledger was rewritten along the way: {why}");
            }
            prev = Some(text);
        }
        // Its proposals' texts, beside its ledger (N19): each its hash's, none larger than a diff may be.
        for (name, size) in stage.ledger_text_sizes(&tip)? {
            if size > MAX_DIFF * 4 || name.len() != 64 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
                bail!("the repository's ledger keeps proposals/{name:?}, which is not a proposal's text: refused");
            }
        }
        let text = prev.context("the repository has no ledger")?;
        if !text.ends_with('\n') {
            bail!("the repository's ledger ends in the middle of a line: refused");
        }
        let file = self.state_dir.join("adopt-ledger.jsonl");
        fs::write(&file, &text)?;
        let staged = Ledger::open(&file);
        let entries = staged.verify().context("the repository's ledger does not verify")?;
        let list = staged.read_all()?;
        // Every field a broker reads back, in the shape a broker writes it: a commit a commit, a system
        // a store path, a label digits. Text here is someone else's, and reaches git and the switch as
        // root (the review of 0.2.1, H1).
        for e in &list {
            shapes_ok(&e.body.data).with_context(|| format!("the repository's ledger, entry #{}", e.body.seq))?;
        }
        // Nothing standing that a new machine would carry out for someone else: a grant not settled
        // (leave for an agent to use a secret; a grant of trust in proposals from before phase 2 of
        // ADR-055 is none, and carries nothing out), or a commit at still waiting (the audit of 0.3.0).
        // The old machine's are its own.
        if !session::unsettled(&list).is_empty() {
            bail!("the repository's ledger has a grant to an agent still standing: refused");
        }
        if !at::pending(&list).is_empty() {
            bail!("the repository's ledger has a commit at still waiting: refused");
        }
        if pending_confirm(&list).is_some() {
            bail!("the repository's ledger has a commit confirmed still waiting: refused");
        }
        let head = stage.commit_of("refs/heads/main")?;
        for (mode, path) in stage.tree_paths(&head)? {
            if policy::tier_for_path(&path) == Tier::Forbidden {
                bail!("the repository holds {path:?}, which an adopted configuration may not: refused");
            }
            // Regular files only: Nix reads through a link, so a link could hold a setting this check
            // never sees — and a configuration has no need of one.
            if mode != "100644" && mode != "100755" {
                bail!("the repository's {path} is not a plain file: refused");
            }
        }
        // Settings the console reports on, read strictly: what cannot be read is a refusal, never "off".
        let setting = |p: &str| -> Result<serde_json::Value> {
            match stage.size_at(&head, p) {
                None => Ok(serde_json::Value::Null),
                Some(n) if n > MAX_SETTING => bail!("the repository's {p} is larger than a setting: refused"),
                Some(_) => {
                    let t = stage.text_at_most(&head, p, MAX_SETTING).with_context(|| format!("reading the repository's {p}"))?;
                    serde_json::from_str(&t).with_context(|| format!("the repository's {p} is not JSON this machine can read: refused"))
                }
            }
        };
        let torq = setting("nixos/torq.json")?;
        let user = torq["user"].as_str().filter(|u| policy::user_name_ok(u)).context("the repository names no owner")?.to_string();
        // This machine's hardware file must be read: attached at the top, as a new machine's is.
        let attached = setting("config-files.json")?;
        let names = |v: &serde_json::Value| -> Vec<String> {
            match v {
                serde_json::Value::String(s) => vec![s.clone()],
                serde_json::Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
                _ => vec![],
            }
        };
        if !names(&attached[""]).iter().any(|f| f == "hardware-configuration.nix") {
            bail!("the repository's configuration does not read a hardware file: refused");
        }
        let files: Vec<String> = attached.as_object().into_iter().flat_map(|o| o.values()).flat_map(names).filter(|f| f != "hardware-configuration.nix").collect();
        let users = setting("nixos/users.json")?;
        let keyed: Vec<String> = users["users"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, u)| ["keys", "keyFiles"].iter().any(|k| u["openssh"]["authorizedKeys"][k].as_array().is_some_and(|l| !l.is_empty())))
            .map(|(n, _)| n.clone())
            .collect();
        // Every way the tree turns SSH on: NixOS's option, its alias, and the old list.
        let services = setting("nixos/services.json")?;
        let old_list = setting("services.json")?;
        let ssh = services["openssh"]["enable"] == json!(true)
            || services["sshd"]["enable"] == json!(true)
            || old_list.as_array().is_some_and(|l| l.iter().any(|s| matches!(s.as_str(), Some("ssh" | "openssh" | "sshd"))));
        let host = setting("system/host.json")?["host-name"].as_str().unwrap_or("?").to_string();
        if ledgered_commit(&list).as_deref() != Some(head.as_str()) {
            bail!("the repository's main is not the commit its ledger ends at");
        }
        Ok(Adoptable {
            url: url.to_string(),
            user,
            host,
            remote: torq["remote"]["url"].as_str().map(String::from),
            entries,
            changes: list.iter().filter(|e| matches!(e.body.kind.as_str(), "applied" | "reverted" | "repaired" | "adopted")).count(),
            head,
            tip,
            host_key: None,
            ssh,
            keyed,
            files,
            dev: torq["dev"]["enable"] == json!(true),
        })
    }

    /// Become the machine staged by `adopt_inspect` — exactly that one, `head` and `tip` as the person
    /// was shown them, for `user`; nothing is fetched again (ADR-036): its history and its ledger,
    /// then this machine's own hardware file and software (`own`: hardware-configuration.nix,
    /// flake.nix, flake.lock) as a new commit, built and switched to, then ledgered as `adopted`.
    /// The ledger goes in last: a failure leaves the machine new, for setup to start again.
    pub fn adopt(&self, url: &str, own: &Path, head: &str, tip: &str, user: &str) -> Result<Entry> {
        if !self.ledger.read_all()?.is_empty() || self.repo.is_initialised() {
            bail!("this machine already has a configuration: only a new one adopts");
        }
        let lock = Lock::acquire(&self.state_dir)?;
        // What a setup cut short left is not this adoption's: the repo is absent (checked above).
        let _ = self.clear_setup();
        if switch_running() {
            bail!("a system switch ({SWITCH_UNIT}) is still running; wait for it to finish, then adopt");
        }
        let r = remote::Remote::new(url, &self.state_dir)?;
        let stage_path = self.state_dir.join("adopt.git");
        let a = self.check_stage(&Repo::new(&stage_path), url)?;
        if a.head != head || a.tip != tip || a.user != user {
            bail!("what is staged is not what was shown: nothing was adopted");
        }
        let undo = || {
            let _ = fs::remove_dir_all(self.repo.root());
            let _ = fs::remove_dir_all(&stage_path);
            let _ = fs::remove_file(self.state_dir.join("adopt-ledger.jsonl"));
        };
        let commit = (|| -> Result<String> {
            self.repo.clone_stage(&stage_path)?;
            let files = ["hardware-configuration.nix", "flake.nix", "flake.lock"];
            for f in files {
                // A new file, whatever was at that name: nothing there is followed.
                let to = self.repo.root().join(f);
                match fs::remove_file(&to) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
                let bytes = fs::read(own.join(f)).with_context(|| format!("reading this machine's {f}"))?;
                fs::OpenOptions::new().write(true).create_new(true).open(&to).and_then(|mut w| std::io::Write::write_all(&mut w, &bytes)).with_context(|| format!("putting this machine's {f} in"))?;
            }
            self.repo.commit_files(&files, "This machine adopts this configuration: its hardware file and software\n\nActor: user\nTier: system")
        })()
        .inspect_err(|_| undo())?;
        let built = self.build_system(&lock, &commit).inspect_err(|_| undo()).context("the adopted configuration did not build: nothing was adopted")?;
        let switched = self.rebuild(&lock, &commit);
        if let Err(e) = &switched {
            let took = self.running_system().as_deref() == Some(built.as_str()) || self.next_boot().as_deref() == Some(built.as_str());
            if !took {
                undo();
                bail!("the switch failed, and the machine still runs and starts the image: nothing was adopted ({e:#})");
            }
        }
        // Its proposals' texts, each checked against its name, the hash its entries hold.
        let stage = Repo::new(&stage_path);
        for (name, _) in stage.ledger_text_sizes(&a.tip)? {
            let text = stage.ledger_text(&a.tip, &name)?;
            if self.keep_proposal_text(&text)? != name {
                bail!("the repository's proposals/{name} is not what its name says: nothing was adopted");
            }
        }
        // The old machine's history is this one's: in, whole, and this adoption on top of it.
        let staged = fs::read(self.state_dir.join("adopt-ledger.jsonl")).context("reading the staged ledger")?;
        let e = self.ledger.install(&staged, NewEntry {
            actor: "user".into(),
            approved_by: None,
            kind: "adopted".into(),
            tier: Tier::System.to_string(),
            tainted: false,
            reason: format!(
                "This machine adopted {} (its hardware file and software its own){}",
                a.host.chars().filter(|c| !c.is_control()).take(63).collect::<String>(),
                if switched.is_ok() { "" } else { "; the switch reported a problem: show system alarms, and restart if it still runs the image" }
            ),
            data: self.with_system(json!({ "commit": commit, "url": url, "from": a.head })),
        }).context("installing the ledger")?;
        // Done: from here nothing may undo it. What is left is housekeeping.
        let _ = r.set_verified(&a.tip);
        let _ = fs::remove_dir_all(&stage_path);
        let _ = fs::remove_file(self.state_dir.join("adopt-ledger.jsonl"));
        Ok(e)
    }

    /// `torq break-glass` (ADR-035): a root shell is about to open. On the record first — who and why
    /// — then off the machine, if it has a remote: the entry, and why the remote has not got it, if it
    /// has not. It takes no operation's lock: a stuck switch is when a person needs this most.
    pub fn break_glass(&self, by: &str, reason: &str) -> Result<(Entry, Option<String>)> {
        if !policy::user_name_ok(by) {
            bail!("who is breaking the glass: {by:?} is not a person's name");
        }
        if reason.trim().is_empty() || reason.chars().any(char::is_control) || reason.chars().count() > 200 {
            bail!("the reason is one line of text, at most 200 characters, not empty");
        }
        // Entry #1 would be taken for a machine set up, and setup and adopt would refuse it for good.
        if self.ledger.read_all()?.is_empty() {
            bail!("this machine is not set up yet: it has no ledger to put this in");
        }
        let e = self.ledger.append(NewEntry {
            actor: "user".into(),
            approved_by: Some(by.into()),
            kind: "break_glass".into(),
            tier: Tier::System.to_string(),
            tainted: false,
            reason: reason.into(),
            data: json!({}),
        })?;
        // The entry stands from here: a failure to send it is said, never taken for no record.
        let unsent = match self.sync_remote() {
            Ok(Some(p)) if p.ok => None,
            Ok(Some(p)) => Some(p.error.unwrap_or_else(|| "the push failed".into())),
            Ok(None) if matches!(self.remote(), Ok(None)) => None,
            Ok(None) => Some("an operation is running: it goes with the next push".into()),
            Err(e) => Some(format!("{e:#}")),
        };
        Ok((e, unsent))
    }

    /// The snapshots this machine still has, newest first, each with the change it came before.
    pub fn snapshots(&self) -> Result<Vec<Snapshot>> {
        let mut out = vec![];
        for e in self.ledger.read_all()?.iter().rev() {
            let Some(label) = e.body.data["snapshot"]["label"].as_str().filter(|l| snapshot::label_ok(l)) else { continue };
            if self.snapshot_dir.join(label).is_dir() {
                out.push(Snapshot { change: e.body.seq, ts: e.body.ts.clone(), reason: e.body.reason.clone(), label: label.to_string() });
            }
        }
        Ok(out)
    }

    /// A snapshot now, before work a person thinks better of (ADR-038): ledgered, so it is listed and
    /// can be restored from as any other. It counts towards what is kept.
    pub fn snapshot_now(&self, approved_by: &str) -> Result<Entry> {
        let lock = Lock::acquire(&self.state_dir)?;
        if self.snapshot_cmd.is_empty() {
            bail!("this machine does not take snapshots: its disk is not laid out for them, or the setting `torq snapshots enable` is off");
        }
        let snapshot = self.take_snapshot(&lock, &Tier::System.to_string());
        if let Some(why) = snapshot["error"].as_str() {
            bail!("no snapshot was taken: {why}");
        }
        self.ledger.append(NewEntry {
            actor: "user".into(),
            approved_by: Some(approved_by.into()),
            kind: "snapshot_taken".into(),
            tier: Tier::System.to_string(),
            tainted: false,
            reason: "A snapshot of the data, by hand".into(),
            data: json!({ "snapshot": snapshot }),
        })
    }

    /// The snapshots of these changes gone, for the room or for what is in it. Each on the record first, as a
    /// password is: this is the one thing here that removes a way back, and that is never silent. All are
    /// checked before any goes (each change has a snapshot still here, none named twice), so a typo deletes
    /// nothing; one that then fails to go stops the rest, recorded.
    pub fn delete_snapshots(&self, changes: &[u64], approved_by: &str) -> Result<Vec<Entry>> {
        let lock = Lock::acquire(&self.state_dir)?;
        if self.snapshot_cmd.is_empty() {
            bail!("this machine does not take snapshots: nothing to delete");
        }
        if changes.is_empty() {
            bail!("no change named: which snapshots?");
        }
        let mut labels = Vec::with_capacity(changes.len());
        for (i, &seq) in changes.iter().enumerate() {
            if changes[..i].contains(&seq) {
                bail!("#{seq} is named twice");
            }
            let label = self.ledger.get(seq)?.body.data["snapshot"]["label"].as_str().filter(|l| snapshot::label_ok(l)).map(String::from).with_context(|| format!("change #{seq} has no snapshot"))?;
            if !self.snapshot_dir.join(&label).is_dir() {
                bail!("the snapshot of #{seq} has already gone");
            }
            labels.push((seq, label));
        }
        let mut entries = Vec::with_capacity(labels.len());
        for (seq, label) in labels {
            entries.push(self.delete_one_snapshot(&lock, seq, &label, approved_by)?);
        }
        Ok(entries)
    }

    fn delete_one_snapshot(&self, lock: &Lock, seq: u64, label: &str, approved_by: &str) -> Result<Entry> {
        let entry = self.ledger.append(NewEntry {
            actor: "user".into(),
            approved_by: Some(approved_by.into()),
            kind: "snapshot_deleted".into(),
            tier: Tier::System.to_string(),
            tainted: false,
            reason: format!("The snapshot from before #{seq} deleted"),
            data: json!({ "change": seq, "label": label }),
        })?;
        if let Err(e) = self.run_command(lock, "snapshot", &self.snapshot_cmd, &[("action", "delete"), ("label", label)]) {
            let gone = !self.snapshot_dir.join(&label).exists();
            self.ledger.append(NewEntry {
                actor: "broker".into(),
                approved_by: Some(approved_by.into()),
                kind: "snapshot_delete_failed".into(),
                tier: Tier::System.to_string(),
                tainted: false,
                reason: format!("The snapshot from before #{seq} was not deleted{}", if gone { "" } else { ": some or all of it is still there" }),
                data: json!({ "change": seq, "label": label, "entry": entry.body.seq, "error": format!("{e:#}").chars().filter(|c| !c.is_control()).take(300).collect::<String>() }),
            })?;
            return Err(e);
        }
        Ok(entry)
    }

    /// Put `path` back as it was before change `seq` (ADR-038). Written by the owner of the folder it
    /// lies in, never by root: a person's folder is theirs to fill with links, and a root write into
    /// it would go where they point. Read by root, into a pipe: the owner holds nothing of the
    /// snapshot, which a descriptor would let them walk up. It goes to a name beside the target, and what
    /// is live changes by a rename only once it is all there: a failure leaves it as it was, and what
    /// was there is set aside, not overwritten. The broker's lock is for the checks alone: an owner can
    /// stop their half of the copy, and that must stop no one else. Ledgered, whether it worked or not.
    pub fn restore_data(&self, seq: u64, path: &str, by: &str) -> Result<Entry> {
        let lock = Lock::acquire(&self.state_dir)?;
        // Not on top of a change still in doubt: a machine going back while its data does would leave a
        // person guessing. A check at the start, no more: nothing holds one off during the copy.
        if pending_confirm(&self.ledger.read_all()?).is_some() {
            bail!("a commit confirmed is waiting: confirm it or let it roll back first");
        }
        let entry = self.ledger.get(seq)?;
        let label = entry.body.data["snapshot"]["label"].as_str().filter(|l| snapshot::label_ok(l)).map(String::from).with_context(|| format!("change #{seq} has no snapshot"))?;
        let (tree, parts) = snapshot::data_path(path)?;
        let copy = snapshot::plan(&self.snapshot_dir.join(&label).join(tree), tree, &parts, &label, &format!("as it was before #{seq}"))?;
        let (path, set_aside) = (&copy.to, &copy.set_aside);
        drop(lock);
        let done = copy.run();
        let error = done.as_ref().err().map(|e| format!("{e:#}").chars().filter(|c| !c.is_control()).take(300).collect::<String>());
        // What happened, not what was expected: the swap decides, on what is there by then.
        let kept = done.is_ok() && fs::symlink_metadata(set_aside).is_ok();
        let e = self.ledger.append(NewEntry {
            actor: "user".into(),
            approved_by: Some(by.into()),
            kind: "data_restored".into(),
            tier: Tier::System.to_string(),
            tainted: false,
            reason: format!("{path} put back as it was before #{seq}{}", if error.is_some() { ": it failed" } else { "" }),
            data: json!({ "change": seq, "path": path, "label": label, "set_aside": kept.then_some(set_aside), "error": error }),
        })?;
        done.with_context(|| format!("{path} was not restored"))?;
        Ok(e)
    }

    /// A person clears the remote's alarm, having looked into it: ledgered, and the next push checks
    /// the remote's whole history again (an alarm that is still true is raised again).
    pub fn clear_remote_alarm(&self, approved_by: &str) -> Result<Entry> {
        let r = self.remote()?.context("no remote is set")?;
        let _l = Lock::acquire(&self.state_dir)?;
        let why = r.alarm().map(|a| a.why).context("the remote has no alarm to clear")?;
        r.clear()?;
        self.ledger.append(NewEntry {
            actor: "user".into(),
            approved_by: Some(approved_by.into()),
            kind: "remote_cleared".into(),
            tier: Tier::System.to_string(),
            tainted: false,
            reason: format!("The remote's alarm cleared: {}", why.chars().filter(|c| !c.is_control()).take(300).collect::<String>()),
            data: json!({ "url": r.url }),
        })
    }

    /// Where the releases' setting is read from (a test's own; a machine's is /etc/torq/releases.json).
    pub fn with_releases_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.releases_file = path.into();
        self
    }

    /// Where Nix keeps its own caches for the broker's builds (`<HOME>/.cache/nix`; the broker clears XDG_*).
    pub fn with_nix_cache(mut self, path: impl Into<PathBuf>) -> Self {
        self.nix_cache = Some(path.into());
        self
    }

    /// What evaluates a commit before it lands (ADR-069), of configuration `name` (refused: not a plain name), and
    /// the store its derivations are in.
    pub fn with_evaluate(mut self, cmd: impl Into<String>, name: &str, store: impl Into<PathBuf>) -> Self {
        if torq_wire::evaluate::config_name_ok(name) {
            self.evaluate_cmd = cmd.into();
            self.config_name = name.into();
        }
        self.store_dir = store.into();
        self
    }

    /// What checks an agent's proposal (ADR-056; config.rs `CHECK`), how long the broker waits for one run of
    /// it, and how many seconds a proposal waits for its turn (check.rs `WAIT`, `TURN`).
    pub fn with_check(mut self, cmd: impl Into<String>, wait: std::time::Duration, turn: u64) -> Self {
        self.check_cmd = cmd.into();
        self.check_wait = wait;
        self.check_turn = turn;
        self
    }

    /// What the agents may propose (ADR-041, ADR-051 3): which accounts are agents and whose
    /// (`torq.agent.people`), and `torq.agent.mayPropose`, from broker.json.
    pub fn with_agent_limits(mut self, limits: &agent::Limits) -> Self {
        self.agent_limits = limits.clone();
        self
    }

    /// The agent account this run acts for (`--agent`, which only the socket adds, from the kernel's
    /// answer): an agent's proposal and session are that account's, judged by the person it serves.
    pub fn as_agent(mut self, account: Option<&str>) -> Self {
        self.agent = account.map(String::from);
        self
    }

    /// `false`: an operation cut short is refused, not finished, by this run (the socket's `--own-settings`).
    pub fn reconciling(mut self, reconciles: bool) -> Self {
        self.reconciles = reconciles;
        self
    }

    /// The agent account this run acts for, and the person it serves; refused if it names none, or one
    /// the broker's map does not.
    pub fn acting_agent(&self) -> Result<(&str, &str)> {
        let a = self.agent.as_deref().context("refused: an agent's request names its agent account (--agent)")?;
        let p = self.agent_limits.serves(a).with_context(|| format!("refused: {a} is not an agent this machine names (torq.agent.people)"))?;
        Ok((a, p))
    }

    pub fn with_people(mut self, people: &[String]) -> Self {
        self.people = people.to_vec();
        self
    }

    /// The accounts file a person's home is read from (tests: their own).
    pub fn with_passwd(mut self, file: impl Into<PathBuf>) -> Self {
        self.passwd = file.into();
        self
    }

    /// Where password hashes go, and the command that sets one at once (tests: a scratch folder and
    /// a command that changes nothing).
    pub fn with_passwords(mut self, dir: impl Into<PathBuf>, cmd: impl Into<String>) -> Self {
        self.passwords_dir = dir.into();
        self.password_cmd = cmd.into();
        self
    }

    pub fn with_anchor_settings(mut self, on: bool) -> Self {
        self.anchor_settings = on;
        self
    }

    /// Where to read the boot ID (tests: a file they change to simulate a restart).
    pub fn with_boot_id_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.boot_id_file = path.into();
        self
    }

    fn boot_id(&self) -> Option<String> {
        fs::read_to_string(&self.boot_id_file).ok().map(|s| s.trim().to_string())
    }

    /// The `commit confirmed` commands: build, activation, boot default, schedule.
    pub fn with_confirm_commands(mut self, build: &str, activate: &str, boot: &str, schedule: &str) -> Self {
        (self.build_cmd, self.activate_cmd, self.boot_cmd) = (build.into(), activate.into(), boot.into());
        self.schedule_cmd = schedule.into();
        self
    }

    /// The broker the scheduled rollback runs (tests: the binary under test).
    pub fn with_exe(mut self, exe: impl Into<PathBuf>) -> Self {
        self.exe = exe.into();
        self
    }

    pub fn with_current_system(mut self, link: impl Into<PathBuf>) -> Self {
        self.current_system = link.into();
        self
    }

    /// Where the snapshots are, and where the data they hold is (a test's; a machine's are fixed).
    pub fn with_snapshot_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.snapshot_dir = dir.into();
        self
    }

    /// The command that snapshots the data before a change, with `{label}` (ADR-038). Empty: none.
    pub fn with_snapshots(mut self, cmd: impl Into<String>) -> Self {
        self.snapshot_cmd = cmd.into();
        self
    }

    pub fn with_system_profile(mut self, link: impl Into<PathBuf>) -> Self {
        self.system_profile = link.into();
        self
    }

    fn running_system(&self) -> Option<String> {
        fs::read_link(&self.current_system).ok().map(|p| p.to_string_lossy().into_owned())
    }

    /// The system the next boot starts: the profile's chain of links (`system` → `system-N-link`
    /// → store path), followed without requiring the store path itself to exist.
    fn next_boot(&self) -> Option<String> {
        let mut p = self.system_profile.clone();
        for _ in 0..8 {
            match fs::read_link(&p) {
                Ok(t) if t.is_absolute() => p = t,
                Ok(t) => p = p.parent()?.join(t),
                Err(_) => break,
            }
        }
        (p != self.system_profile).then(|| p.to_string_lossy().into_owned())
    }

    /// Add the system the last rebuild switched to, so `status` can tell when the machine is later
    /// switched to something else outside the broker.
    /// Snapshot the data before a change, for its entry: its label, or why there is none. A failure
    /// stops nothing: a disk too full to snapshot is one a change may be needed to clear, and the
    /// snapshot is a way back, not a guarantee. It is said, in the entry. Null: this machine has none,
    /// or the change is not one to take a snapshot for: only a system change, an administrator's with
    /// their password. Taking one for a person's own settings would let anyone push the others out.
    /// Taken once the commit stands: a change that never got that far uses no slot.
    fn take_snapshot(&self, lock: &Lock, tier: &str) -> serde_json::Value {
        if self.snapshot_cmd.is_empty() || tier == Tier::User.to_string() || tier == Tier::Observe.to_string() {
            return serde_json::Value::Null;
        }
        let label = chrono::Utc::now().timestamp_millis().to_string();
        match self.run_command(lock, "snapshot", &self.snapshot_cmd, &[("action", "take"), ("label", &label)]) {
            Ok(()) => json!({ "label": label }),
            Err(e) => json!({ "error": format!("{e:#}") }),
        }
    }

    /// Whether the change from `before` to `after` leaves the system as it is: only files no module reads,
    /// each there before and after. A new one may make a person's folder, which the build checks names a
    /// person on this machine: that one is built.
    fn builds_nothing(&self, files: &[String], before: &str, after: &str) -> bool {
        !files.is_empty()
            && files.iter().all(|f| policy::builds_nothing(f) && self.repo.size_at(before, f).is_some() && self.repo.size_at(after, f).is_some())
    }

    fn with_system(&self, mut data: serde_json::Value) -> serde_json::Value {
        data["system"] = self.running_system().into();
        data
    }

    /// Compare the machine with its ledger. Read-only. During an operation the comparison would be
    /// meaningless, so it reports `busy` instead.
    pub fn status(&self) -> Result<Status> {
        // The checks first, outside the lock: they read the whole ledger and history, and someone
        // looping `status` must not hold the lock most of the time, making others' changes wait and
        // fail as busy (KNOWN-GAPS 6zf). Then the lock, briefly: what the checks read has not moved,
        // or they ran beside an operation and are made again, under it.
        let before = self.moment();
        let unlocked = self.facts(None)?;
        // Waiting as an operation does: a stream of quick ones (refused proposals, say) must not make
        // every check "busy" and so silent (the audit of M3, M1). Busy means a real operation.
        let lock = match Lock::acquire(&self.state_dir) {
            Ok(l) => l,
            Err(e) if e.downcast_ref::<Busy>().is_some() => return self.facts(Some(Lock::busy(&self.state_dir))),
            Err(e) => return Err(e),
        };
        if self.moment() == before {
            return Ok(unlocked);
        }
        let s = self.facts(None);
        drop(lock);
        s
    }

    /// What an operation changes that `status` reads: the ledger's length, an operation's
    /// `pending.json`, the configuration's HEAD, the running system and the next boot's.
    fn moment(&self) -> (Option<u64>, bool, Option<String>, Option<String>, Option<String>) {
        (
            fs::metadata(self.ledger.path()).ok().map(|m| m.len()),
            self.pending_path().exists(),
            self.repo.head().ok(),
            self.running_system(),
            self.next_boot(),
        )
    }

    /// Each change the ledger says was made, against the repository's commit for it: there, approved
    /// by the same person, of the same proposal. By the entry's own `commit`, not the `Ledger-Entry`
    /// trailer, which an entry landing during an apply can leave one short. In HEAD's history, not just
    /// somewhere in the repository: a rewrite of `main` leaves the old commits behind. A commit rolled
    /// back is out of history on purpose.
    fn commits_disagree(&self, entries: &[Entry]) -> Vec<String> {
        const SAID: usize = 5;
        let all = match self.disagreeing(entries) {
            Ok(all) => all,
            Err(e) if self.repo.head().is_ok() => return vec![format!("the machine's history cannot be read: {e:#}")],
            Err(_) => return Vec::new(),
        };
        let more = all.len().saturating_sub(SAID);
        let mut said: Vec<String> = all.into_iter().skip(more).map(|(_, d)| d).collect();
        if more > 0 {
            said.insert(0, format!("{more} more before these"));
        }
        said
    }

    /// Each entry that disagrees, and how, that no one has looked at (`acknowledge_disagreements`).
    fn disagreeing(&self, entries: &[Entry]) -> Result<Vec<(u64, String)>> {
        let commits = self.repo.commit_trailers()?;
        // Only of what came before them: a ledger from elsewhere cannot settle what is yet to happen.
        let gone: std::collections::HashSet<u64> = entries.iter().filter(|e| e.body.kind == "rolled_back").filter_map(|e| e.body.data["applied"].as_u64().filter(|a| *a < e.body.seq)).collect();
        // What was looked into, word for word: a different disagreement about the same entry is new.
        let seen: std::collections::HashSet<&str> = entries.iter().filter(|e| e.body.kind == "disagreement_acknowledged").flat_map(|e| e.body.data["said"].as_array().into_iter().flatten()).filter_map(|s| s.as_str()).collect();
        Ok(entries
            .iter()
            .filter(|e| matches!(e.body.kind.as_str(), "applied" | "reverted") && !gone.contains(&e.body.seq))
            .filter_map(|e| {
                let seq = e.body.seq;
                let commit = e.body.data["commit"].as_str()?;
                let Some((by, proposal)) = commits.get(commit) else {
                    return Some((seq, format!("#{seq} names commit {commit}, which is not in the machine's history")));
                };
                if e.body.approved_by.as_deref() != Some(by.as_str()) {
                    return Some((seq, format!("#{seq} says {} approved it, its commit says {by:?}", e.body.approved_by.as_deref().unwrap_or("no one"))));
                }
                let wanted = e.body.data["proposal"].as_u64().map(|p| p.to_string());
                (wanted.is_some() && wanted.as_deref() != Some(proposal.as_str())).then(|| (seq, format!("#{seq} applied proposal #{}, its commit says {proposal:?}", wanted.unwrap_or_default())))
            })
            .filter(|(_, said)| !seen.contains(said.as_str()))
            .collect())
    }

    /// A person has looked into what the ledger and the repository disagree on: said no more, and on
    /// the record. A new disagreement is said as ever. Like clearing the remote's alarm, it decides
    /// nothing about who was right.
    pub fn acknowledge_disagreements(&self, approved_by: &str) -> Result<Entry> {
        let _lock = Lock::acquire(&self.state_dir)?;
        let entries = self.ledger.read_all()?;
        let list = self.disagreeing(&entries)?;
        if list.is_empty() {
            bail!("the ledger and the repository agree: nothing to acknowledge");
        }
        let reason = format!("{} looked into {} disagreement(s) between the ledger and the repository", approved_by, list.len());
        let (seqs, said): (Vec<u64>, Vec<String>) = list.into_iter().unzip();
        self.ledger.append(NewEntry {
            actor: "user".into(),
            approved_by: Some(approved_by.into()),
            kind: "disagreement_acknowledged".into(),
            tier: Tier::System.to_string(),
            tainted: false,
            reason,
            data: json!({ "entries": seqs, "said": said }),
        })
    }

    /// The running system's store paths, each hashed against what the store recorded when it was
    /// built: a path changed in place after it was built (the store remounted writable, by root) is
    /// not one any rebuild looks at again, as it is already there (the audit of M3, M5). Run daily, and
    /// by `repair`; what it found is kept for `status`. What root also rewrites, the store's own record
    /// of the hashes, this does not see.
    pub fn verify_store(&self) -> Result<StoreCheck> {
        let system = self.running_system().context("the running system cannot be read")?;
        let out = config::command("nix-store").args(["--query", "--requisites", &system]).stderr(Stdio::inherit()).output().context("listing the running system's store paths")?;
        if !out.status.success() {
            bail!("listing the running system's store paths failed");
        }
        let paths: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect();
        let mut modified = Vec::new();
        for p in &paths {
            let o = config::command("nix-store").args(["--verify-path", p]).stdout(Stdio::null()).stderr(Stdio::null()).status().context("verifying a store path")?;
            if !o.success() {
                modified.push(p.clone());
            }
        }
        let c = StoreCheck { at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true), paths: paths.len(), modified };
        fs::write(self.state_dir.join("store-check.json"), serde_json::to_vec(&c)?)?;
        Ok(c)
    }

    fn store_check(&self) -> Option<StoreCheck> {
        serde_json::from_slice(&fs::read(self.state_dir.join("store-check.json")).ok()?).ok()
    }

    /// Put changed store paths back as they were built: from the cache, or built again.
    fn repair_store(&self, modified: &[String]) -> Result<()> {
        if modified.is_empty() {
            return Ok(());
        }
        let ok = config::command("nix-store").arg("--repair-path").args(modified).stdin(Stdio::null()).stdout(Stdio::null()).status().context("repairing store paths")?.success();
        if !ok {
            bail!("the store paths could not all be repaired: {}", modified.join(", "));
        }
        Ok(())
    }

    /// The comparison itself, for a caller that already holds the lock (or knows it is busy).
    fn facts(&self, busy: Option<String>) -> Result<Status> {
        let ledger = self.ledger.verify().map_err(|e| format!("{e:#}"));
        let entries = self.ledger.read_all().unwrap_or_default();
        let interrupted = match self.read_pending()? {
            Some(p) if !self.outcome_recorded(&p)? => Some(Interrupted { op: p.op, target: p.target }),
            _ => None,
        };
        // The latest entry that recorded a system (init, or any rebuild). A null there (the link
        // could not be read) means unknown — not "fall back to an older one".
        let last_record = entries.iter().rev().find(|e| e.body.data.get("system").is_some());
        let ledgered_system = last_record.and_then(|e| e.body.data["system"].as_str().map(String::from));
        let running_system = self.running_system();
        // Not the latest, but a system an earlier entry recorded running: the latest such entry.
        let earlier = running_system
            .as_deref()
            .filter(|r| ledgered_system.as_deref().is_some_and(|l| l != *r))
            .and_then(|r| entries.iter().rev().find(|e| e.body.data["system"].as_str() == Some(r)))
            .map(|e| e.body.seq);
        let unrestored = last_record
            .filter(|e| e.body.data.get("restored") == Some(&json!(false)))
            .map(|e| format!("#{} {}", e.body.seq, e.body.kind));
        let pending_confirm = pending_confirm(&entries);
        let overdue = pending_confirm.as_ref().is_some_and(|pc| {
            chrono::DateTime::parse_from_rfc3339(&pc.deadline)
                .is_ok_and(|d| chrono::Utc::now() > d + chrono::Duration::minutes(2))
        });
        Ok(Status {
            pending_confirm,
            overdue,
            remote: self.remote().ok().flatten().and_then(|r| r.last()),
            remote_alarm: self.remote().ok().flatten().and_then(|r| r.alarm()),
            remote_refused: self.remote().err().map(|e| format!("{e:#}")),
            disagreements: self.commits_disagree(&entries),
            torn: self.ledger.torn(),
            store_modified: self.store_check().map(|c| c.modified).unwrap_or_default(),
            ledger,
            head: self.repo.head().ok(),
            dirty: self.repo.ensure_clean().is_err() && self.repo.head().is_ok(),
            ledgered_commit: ledgered_commit(&entries),
            running_system,
            next_boot: self.next_boot(),
            ledgered_system,
            earlier,
            unrestored,
            interrupted,
            busy,
        })
    }

    /// Return the machine to its last ledgered configuration (ADR-012): the person's explicit way
    /// back after drift — a system switched outside the broker, a changed boot default, a failed
    /// restore. Never run automatically. An interrupted operation is finished by reconciling it,
    /// which is the repair. A config repo changed outside the broker is refused: a rebuild would
    /// build that change, so a person must look at it first.
    pub fn repair(&self, by: &str) -> Result<Entry> {
        let lock = Lock::acquire(&self.state_dir)?;
        self.ledger.verify().context("cannot repair on a broken ledger")?;
        if let Some(e) = self.reconcile_locked(&lock, by)? {
            return Ok(e);
        }
        // A waiting commit confirmed is not drift; its own rollback is what undoes it.
        self.refuse_if_confirm_pending()?;
        let head = self.repo.head()?;
        let entries = self.ledger.read_all()?;
        let Some(ledgered) = ledgered_commit(&entries) else {
            bail!("this machine's ledger has no configuration yet: initialise it first (torq-broker init)");
        };
        if ledgered != head || self.repo.ensure_clean().is_err() {
            bail!(
                "the config repo was changed outside the broker (it is at {head}, the ledger says {ledgered}); \
                 a rebuild would build that change, so look at {} first",
                self.repo.root().display()
            );
        }
        let before = self.facts(None)?;
        if before.drift().is_empty() {
            bail!("nothing to repair: the machine is as its ledger says");
        }
        // A manual nixos-rebuild does not take the broker lock: switching now would race it, and the
        // result could be its system recorded as ours.
        if switch_running() {
            bail!("a system switch ({SWITCH_UNIT}) is still running; wait for it to finish, then repair");
        }
        // What a rebuild does not look at again: store paths it already has, changed in place.
        let store = self.repair_store(&before.store_modified);
        let rebuilt = self.rebuild(&lock, &head).is_ok() && store.is_ok();
        if store.is_ok() && !before.store_modified.is_empty() {
            let _ = self.verify_store();
        }
        // A switch sets the running system and the next boot alike; if they differ afterwards,
        // something else changed one of them, and this was not a repair.
        // A switch started meanwhile would set both alike, so look for one too; and a profile that
        // vanished during the repair is not one we can vouch for.
        let (running, next) = (self.running_system(), self.next_boot());
        let profile_ok = if before.next_boot.is_some() { next.is_some() && next == running } else { next.is_none() || next == running };
        let restored = rebuilt && profile_ok && !switch_running();
        let e = self.ledger.append(NewEntry {
            actor: "user".into(),
            approved_by: Some(by.into()),
            kind: "repaired".into(),
            tier: Tier::System.to_string(),
            tainted: false,
            reason: if restored {
                "Returned the machine to its ledgered configuration".into()
            } else {
                "Tried to return the machine to its ledgered configuration, but it did not take".into()
            },
            // What was wrong is ledgered too: repairing must not erase the evidence of drift.
            data: self.with_system(json!({
                "commit": head,
                "restored": restored,
                "drift": {
                    "running_system": before.running_system,
                    "next_boot": before.next_boot,
                    "ledgered_system": before.ledgered_system,
                    "problems": before.drift(),
                },
            })),
        })?;
        if !restored {
            bail!("the repair did not take: the machine may still not match its ledger (recorded as #{})", e.body.seq);
        }
        Ok(e)
    }

    /// First-boot setup (docs/INSTALL.md): take over the config repo setup has just written, build it,
    /// switch to it, and ledger it as change #1 with the system it really switched to (`init` records
    /// the running system as the configuration's, true only where the machine already runs it). Once
    /// there is a ledger, refused: setup is once.
    /// - Built first: a configuration that does not build changes nothing — not taken over (its
    ///   history removed, its files left), so setup can correct its answers and try again.
    /// - Then switched to. If the new system took — it runs, or it is the boot default (a switch sets
    ///   that before activating) — the machine starts it from now on, and its history must name it:
    ///   ledgered, a problem the switch reported said in the entry (`status` shows any difference,
    ///   `repair` returns the machine to it). If it took neither way (the profile not set, the boot
    ///   loader not installed), the machine is still the image, with no account: nothing is set up,
    ///   as for a build that failed, and setup asks again (audit A4).
    pub fn set_up(&self) -> Result<Entry> {
        let lock = Lock::acquire(&self.state_dir)?;
        // A setup cut short on the image starts again from nothing (the console removes what it
        // left, the repo included): its record goes too.
        if self.setup_record()?.is_some() && !self.repo.is_initialised() {
            self.clear_setup()?;
        }
        self.refuse_if_interrupted()?;
        if !self.ledger.read_all()?.is_empty() {
            bail!("this machine is already set up: it has a ledger");
        }
        // Only a repo setup has just written, never one with a history of its own: a failed build
        // removes the history this call made, and must never remove anything else.
        if self.repo.is_initialised() {
            bail!("the config repo already has a history: setup takes over only a repo first-boot setup has just written");
        }
        if switch_running() {
            bail!("a system switch ({SWITCH_UNIT}) is still running; wait for it to finish, then set up");
        }
        // Recorded before the repo has a history, and its commit as soon as it exists: from the
        // switch on, the machine may start the new system, which finishes setup if this broker dies.
        self.write_setup(&SetupRecord { commit: None })?;
        self.repo.init()?;
        let head = self.repo.head()?;
        self.write_setup(&SetupRecord { commit: Some(head.clone()) })?;
        let built = match self.build_system(&lock, &head) {
            Ok(system) => system,
            Err(e) => {
                let _ = std::fs::remove_dir_all(self.repo.root().join(".git"));
                let _ = self.clear_setup();
                return Err(e.context("the new configuration did not build: nothing was set up"));
            }
        };
        let switched = self.rebuild(&lock, &head);
        if let Err(e) = &switched {
            let took = self.running_system().as_deref() == Some(built.as_str()) || self.next_boot().as_deref() == Some(built.as_str());
            if !took {
                let _ = std::fs::remove_dir_all(self.repo.root().join(".git"));
                let _ = self.clear_setup();
                bail!("the switch to the new system failed, and the machine still runs and starts the image: nothing was set up ({e:#})");
            }
        }
        let reason = if switched.is_ok() { "TorqOS set up" } else { "TorqOS set up (the switch reported a problem: show system alarms)" };
        let e = self.ledger.append(NewEntry {
            actor: "user".into(),
            approved_by: None,
            kind: "init".into(),
            tier: Tier::System.to_string(),
            tainted: false,
            reason: reason.into(),
            data: self.with_system(json!({ "commit": head })),
        })?;
        self.clear_setup()?;
        Ok(e)
    }

    /// `request system password` (SECURITY-MODEL.md, "Accounts and passwords"): a person's new
    /// password, as a hash, set in the running system at once, then kept in the file their account
    /// points at — outside the config repo, readable by the system only — so every later build keeps
    /// it. Ledgered: whose password, changed by whom; never the hash.
    pub fn set_password(&self, user: &str, hash: &str, by: &str) -> Result<Entry> {
        let _lock = Lock::acquire(&self.state_dir)?;
        self.ledger.verify().context("cannot change a password on a broken ledger")?;
        // A person the configuration declares only: never root or a system account, whose password
        // nothing keeps (accounts.nix points people's accounts at their files only).
        if !policy::user_name_ok(user) || !self.people.iter().any(|p| p == user) {
            bail!("'{user}' is not a person's account on this machine");
        }
        if !policy::password_hash_ok(hash) {
            bail!("not a password hash this machine reads (SHA-512 or yescrypt crypt)");
        }
        // On the record first: stopped between here and the change, the ledger says a little too much,
        // and never too little. A password that changed with nothing to say so is the worse way round.
        let entry = self.ledger.append(NewEntry {
            actor: "user".into(),
            approved_by: Some(by.into()),
            kind: "password".into(),
            tier: Tier::System.to_string(),
            tainted: false,
            reason: format!("Password changed for {user}"),
            data: json!({ "user": user }),
        })?;
        let Err((running, e)) = self.store_password(user, hash) else { return Ok(entry) };
        let reason = if running {
            format!("The password for {user} is set in the running system but may not be kept: the next start or build may bring the old one back")
        } else {
            format!("The password was not changed for {user}, after all")
        };
        let said = self.ledger.append(NewEntry {
            actor: "broker".into(),
            approved_by: Some(by.into()),
            kind: "password_failed".into(),
            tier: Tier::System.to_string(),
            tainted: false,
            reason,
            data: json!({ "user": user, "entry": entry.body.seq, "running": running, "error": format!("{e:#}").chars().filter(|c| !c.is_control()).take(300).collect::<String>() }),
        });
        Err(match said {
            Ok(_) => e,
            Err(l) => e.context(format!("and the ledger could not say so: {l:#}")),
        })
    }

    /// A new hash, written whole beside where it is kept, then set in the running system, then put in
    /// place, so what can fail mostly fails first. The error says whether the running system has it.
    fn store_password(&self, user: &str, hash: &str) -> std::result::Result<(), (bool, anyhow::Error)> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let part = self.passwords_dir.join(format!(".{user}.new"));
        let staged = (|| -> Result<()> {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.passwords_dir)?;
            let _ = std::fs::remove_file(&part);
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
            f.write_all(format!("{hash}\n").as_bytes())?;
            f.sync_all()?;
            Ok(())
        })();
        staged.map_err(|e| (false, e))?;
        // At once: the running system's own tool. It fails for an account this machine does not have.
        let set = (|| -> Result<()> {
            let mut words = self.password_cmd.split_whitespace();
            let mut cmd = config::command(words.next().unwrap_or("chpasswd"));
            cmd.args(words).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
            let mut child = cmd.spawn().context("setting the password")?;
            child.stdin.take().context("setting the password")?.write_all(format!("{user}:{hash}\n").as_bytes())?;
            let out = child.wait_with_output()?;
            if !out.status.success() {
                bail!("the password was not set: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            Ok(())
        })();
        if let Err(e) = set {
            let _ = std::fs::remove_file(&part);
            return Err((false, e));
        }
        // A rename is only as lasting as its directory.
        let kept = std::fs::rename(&part, self.passwords_dir.join(user)).map_err(anyhow::Error::from).and_then(|()| Ok(fs::File::open(&self.passwords_dir)?.sync_all()?));
        kept.context("keeping the password").map_err(|e| (true, e))
    }

    pub fn init(&self) -> Result<()> {
        // Before setup goes on, or starts again: a power cut may be why it is here.
        self.ledger.mend().context("mending the ledger")?;
        // A first-boot setup cut short after its switch: finished here, at the new system's start
        // (torq-broker-init). While setup itself holds the lock — its own switch starts this unit —
        // there is nothing to do: setup finishes, or its record stays for the next start.
        if self.setup_record()?.is_some() {
            let Some(lock) = Lock::try_acquire(&self.state_dir)? else { return Ok(()) };
            return self.finish_setup(&lock).map(drop);
        }
        let _l = Lock::acquire(&self.state_dir)?;
        self.refuse_if_interrupted()?;
        // Once there is a ledger, init changes nothing: its baseline commit (`git add -A`) would take
        // whatever is in the working tree into the history, unledgered (audit of 2026-10-31).
        if !self.ledger.read_all()?.is_empty() {
            return Ok(());
        }
        self.repo.init()?;
        {
            self.ledger.append(NewEntry {
                actor: "user".into(),
                approved_by: None,
                kind: "init".into(),
                tier: Tier::System.to_string(),
                tainted: false,
                reason: "Config repository initialised".into(),
                data: self.with_system(json!({ "commit": self.repo.head()? })), // the baseline for `status`
            })?;
        }
        Ok(())
    }

    /// User-tier files are data by construction, whoever proposes them: a regular file (git mode
    /// 100644 — never a symlink) holding exactly the JSON shape its leaf takes
    /// (`policy::user_leaf_ok`), at most `USER_DATA_MAX` bytes. Deleting one is always fine. The
    /// NixOS module reading the file is still the authority on what the data means; this makes sure
    /// it is the right kind of data, refused now rather than failing the rebuild.
    /// What it gives back: each secret of a person's own rules the change newly makes `without-asking`
    /// (`users/<p>/secrets.json: <name>`), which a person's own apply asks their password for (socket.rs).
    fn check_user_data(&self, diff_path: &Path, files: &[String]) -> Result<Vec<String>> {
        let (paths, most) = Self::data_files(files);
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let mut standing = Vec::new();
        for (path, file) in self.repo.proposed_files(diff_path, &paths, most)? {
            if let Some(f) = file {
                Self::data_ok(&path, &f)?;
                if path == torq_wire::secrets::SYSTEM_RULES {
                    self.system_rules_name_real_agents(&path, &f.content)?;
                }
                if let Some(person) = path.strip_prefix("users/").and_then(|r| r.strip_suffix(&format!("/{}", torq_wire::projects::FILE))) {
                    self.projects_in_home(&path, person, &f.content)?;
                }
                if path.rsplit('/').next() == Some(torq_wire::secrets::PERSON_RULES) {
                    let head = self.repo.file_at("HEAD", &path, torq_wire::secrets::MAX_FILE)?;
                    standing.extend(torq_wire::secrets::standing_added(head.as_ref().map(|h| h.content.as_slice()), Some(&f.content)).into_iter().map(|n| format!("{path}: {n}")));
                }
            }
        }
        Ok(standing)
    }

    /// A person's projects (ADR-062 1), as a change leaves them, each a folder inside that person's own home (as the
    /// accounts say it): not the home itself, not a hidden folder of it, and not another person's. A person no
    /// account names has no home to give a folder of.
    fn projects_in_home(&self, path: &str, person: &str, content: &[u8]) -> Result<()> {
        let passwd = fs::read_to_string(&self.passwd).with_context(|| format!("reading {}", self.passwd.display()))?;
        let home = passwd.lines().find_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            (f.len() >= 7 && f[0] == person).then(|| f[5].to_string())
        });
        let home = home.filter(|h| torq_wire::projects::folder_ok(h)).with_context(|| format!("refused: {path}: {person} has no home on this machine to give a folder of"))?;
        torq_wire::projects::parse(content, Some(&home)).map(drop).map_err(|why| anyhow::anyhow!("refused: {path}: {why}"))
    }

    /// The system's secrets' rules, as a change leaves them, give a secret only to agent accounts the broker's map
    /// has: a name with none (a typo, a person with no agent) is refused, so that a person given that name later
    /// does not inherit the secret. Only what the change adds is judged — a secret's agent not already its own at
    /// HEAD — so names whose agents have since left never wedge the file: each comes out as a change of its own, and
    /// other edits go through beside them. Not at an undo, which brings back what was there.
    fn system_rules_name_real_agents(&self, path: &str, content: &[u8]) -> Result<()> {
        let rules = torq_wire::secrets::parse(content).map_err(|why| anyhow::anyhow!("refused: {path}: {why}"))?;
        // What HEAD has, as it is read; a file there no one could read gives nothing already granted.
        let head = self.repo.file_at("HEAD", path, torq_wire::secrets::MAX_FILE)?.and_then(|f| torq_wire::secrets::parse(&f.content).ok()).unwrap_or_default();
        let prefix = format!("{}-", torq_wire::secrets::AGENT);
        for (name, r) in &rules {
            let had = |a: &String| head.get(name).is_some_and(|h| h.actors.contains(a));
            if let Some(a) = r.actors.iter().find(|a| a.starts_with(&prefix) && !had(a) && self.agent_limits.serves(a).is_none()) {
                bail!("refused: {path}: secret {name}: {a} is no agent this machine has (the setting `torq agent people` names who has one)");
            }
        }
        Ok(())
    }

    /// The same, of `files` as HEAD has them: what an undo leaves, which git writes, not a diff (an undo
    /// of a person's own change needs no one's approval, so it is no way around these rules either).
    fn check_user_data_at_head(&self, files: &[String]) -> Result<()> {
        let (paths, most) = Self::data_files(files);
        for path in &paths {
            if let Some(f) = self.repo.file_at("HEAD", path, most)? {
                Self::data_ok(path, &f)?;
            }
        }
        Ok(())
    }

    /// Which of `files` are data checked by `data_ok`, and the most bytes one of them may be.
    fn data_files(files: &[String]) -> (Vec<String>, u64) {
        let rules = torq_wire::secrets::SYSTEM_RULES;
        let paths: Vec<String> = files.iter().filter(|f| f.as_str() == rules || policy::is_user_data(f)).cloned().collect();
        let most = paths
            .iter()
            .map(|p| if p == rules { torq_wire::secrets::MAX_FILE } else { policy::user_leaf_max(p.rsplit('/').next().unwrap_or_default()) })
            .max()
            .unwrap_or(USER_DATA_MAX);
        (paths, most)
    }

    /// One data file as a change would leave it: the system's secrets' rules, or a person's file.
    fn data_ok(path: &str, f: &repo::ProposedFile) -> Result<()> {
        // The system's secrets' rules (ADR-052): their daemon reads them, so they are checked as a person's are.
        if path == torq_wire::secrets::SYSTEM_RULES {
            if f.mode != "100644" {
                bail!("refused: {path} must be a regular file");
            }
            return torq_wire::secrets::parse(&f.content).map(drop).map_err(|why| anyhow::anyhow!("refused: {path}: {why}"));
        }
        let leaf = path.rsplit('/').next().unwrap_or_default();
        // A person's projects (ADR-062 1): what is wrong with them, said.
        if leaf == torq_wire::projects::FILE {
            if f.mode != "100644" || f.size > policy::user_leaf_max(leaf) {
                bail!("refused: {path} must be a regular file of at most {} KiB", policy::user_leaf_max(leaf) / 1024);
            }
            return torq_wire::projects::parse(&f.content, None).map(drop).map_err(|why| anyhow::anyhow!("refused: {path}: {why}"));
        }
        let data = f.mode == "100644"
            && f.size <= policy::user_leaf_max(leaf)
            && serde_json::from_slice::<serde_json::Value>(&f.content).is_ok_and(|v| policy::user_leaf_ok(leaf, &v))
            // A person's secrets' rules as every reader takes them, from the bytes: a name twice is refused (ADR-052).
            && (leaf != torq_wire::secrets::PERSON_RULES || torq_wire::secrets::parse_person(&f.content).is_ok());
        if !data {
            bail!(
                "refused: {path} must be a regular file holding {} of at most {} KiB",
                match leaf {
                    "packages.json" => format!("a JSON list of package names (at most {})", policy::MAX_USER_PACKAGES),
                    "desktop.json" => "COSMIC's own settings (com.system76.*) as JSON, no other program's".to_string(),
                    _ => "JSON data".to_string(),
                },
                policy::user_leaf_max(leaf) / 1024
            );
        }
        Ok(())
    }

    /// Agent account `agent`'s change in `diff_path` (touching `files`) judged (ADR-041, ADR-051 3) — each file as HEAD has
    /// it and as the change leaves it, read as JSON; a file that is not JSON is no setting, and never
    /// the agent's: why it may not be proposed (Err), or the settings it changes that could lose the
    /// network or the screen (Ok; empty: none), which a person applies as a commit confirmed (ADR-042, 6).
    fn agent_check(&self, agent: &str, diff_path: &Path, files: &[String]) -> Result<std::result::Result<Vec<String>, String>> {
        const MAX: u64 = 1 << 20;
        let json = |bytes: &[u8]| serde_json::from_slice::<serde_json::Value>(bytes).ok();
        let mut touched = Vec::new();
        for (path, after) in self.repo.proposed_files(diff_path, files, MAX)? {
            let not_a_setting = || Ok(Err(format!("{path}: not a setting (a regular JSON file of the tree) — never the agent's")));
            let before = match self.repo.file_at_head(&path, MAX) {
                Ok(None) => None,
                Ok(Some(b)) => match json(&b) {
                    Some(v) => Some(v),
                    None => return not_a_setting(),
                },
                Err(_) => return not_a_setting(),
            };
            let after = match after {
                None => None,
                Some(f) if f.mode == "100644" && f.size <= MAX => match json(&f.content) {
                    Some(v) => Some(v),
                    None => return not_a_setting(),
                },
                Some(_) => return not_a_setting(),
            };
            touched.push(agent::Touched { path, before, after });
        }
        Ok(match agent::refusal(&self.agent_limits, agent, &touched) {
            Some(why) => Err(why),
            None => Ok(agent::cuts_off(&touched)),
        })
    }

    /// A person who is no administrator may leave at most `PERSON_WAITING_MAX` of their proposals waiting (KNOWN-GAPS
    /// 6zf): each stays in the ledger for good, as large as a request may be (8 MiB), and only an administrator applies
    /// another's change to the machine. Done is applied or declined, as for an agent's; a person declines their own.
    /// Whose they are is the kernel's word, as the socket gave it (`Ledger::caller`): without one, nothing is counted.
    pub fn person_may_propose(&self) -> Result<()> {
        let Some(me) = self.ledger.caller() else { return Ok(()) };
        let entries = self.ledger.read_all()?;
        let done: std::collections::HashSet<u64> = entries
            .iter()
            .filter(|e| matches!(e.body.kind.as_str(), "applied" | "declined"))
            .filter_map(|e| e.body.data["proposal"].as_u64())
            .collect();
        let mine = entries
            .iter()
            .filter(|p| p.body.kind == "proposal" && p.body.actor == "user" && p.body.data["caller"].as_str() == Some(me) && !done.contains(&p.body.seq))
            .count();
        if mine >= PERSON_WAITING_MAX {
            bail!("refused: {mine} of your proposals are neither applied nor declined (at most {PERSON_WAITING_MAX}): decline those of your own that will not be applied (request system decline <n>), or ask an administrator to apply or decline them");
        }
        Ok(())
    }

    pub fn propose(&self, diff_path: &Path, reason: &str, actor: Actor, tainted: bool) -> Result<Entry> {
        self.propose_on(None, diff_path, reason, actor, tainted)
    }

    /// Propose a change prepared against the configuration at commit `base`. It is refused now if
    /// the configuration has moved on since: applied on top of a newer configuration, a change
    /// prepared against an older one can silently undo or mix with the commit in between. If it moves
    /// before `apply`, apply re-checks it there and goes ahead only if it does exactly what was shown
    /// (ADR-053). Without a base, the diff is applied wherever it applies.
    pub fn propose_on(&self, base: Option<&str>, diff_path: &Path, reason: &str, actor: Actor, tainted: bool) -> Result<Entry> {
        self.propose_in(base, diff_path, reason, actor, tainted, None)
    }

    /// `propose_on`, naming the agent's `session` (session.rs): an agent's proposal is always tainted —
    /// it waits for a person, who reads it — and carries what its session reported reading; a person's
    /// is tainted only if `tainted` says so (the caller's word).
    pub fn propose_in(&self, base: Option<&str>, diff_path: &Path, reason: &str, actor: Actor, tainted: bool, session: Option<&str>) -> Result<Entry> {
        let mut lock = Some(Lock::acquire(&self.state_dir)?);
        let judged = session::judge(self, actor, tainted, session);
        let tainted = judged.as_ref().map_or(true, |j| j.0);
        let proposed = judged.and_then(|(t, cited)| match actor {
            // An agent's is checked before it is recorded (ADR-056), the lock let go meanwhile.
            Actor::Agent => self.propose_checked(&mut lock, base, diff_path, reason, session),
            _ => self.vet(base, diff_path, reason, actor).and_then(|v| self.record_proposal(v, base, reason, actor, t, cited, None)),
        });
        // Its session's record notes it, for what the agent is told it did (session.rs).
        if let (Ok(e), Some(id)) = (&proposed, session) {
            // (Only for telling: the proposal and what its session read are in the ledger already.)
            let _ = session::cite(self, id, e.body.seq);
        }
        // Every refusal of the agent's is on the record, whatever refused it — the forbidden paths,
        // bad data, a diff that does not apply, the list, the check (the audit of ADR-041): an agent that
        // tries is seen trying. (Busy is not a refusal: nothing was looked at, or — the lock not had
        // again after a check — nothing can be written.)
        if actor == Actor::Agent && lock.is_some() {
            if let Some(e) = proposed.as_ref().err().filter(|e| e.downcast_ref::<Busy>().is_none()) {
                let _ = self.record_refusal(diff_path, reason, tainted, &format!("{e:#}"));
            }
        }
        proposed
    }

    /// An agent's proposal (ADR-056): vetted, checked, vetted again, recorded. `lock` is the broker's, held
    /// on entry; it is let go while the checker runs (an evaluation takes a quarter of a minute, and may
    /// take minutes: nothing else of the machine waits on it) and taken again before anything is written.
    /// On return it is None only if it could not be had again (busy).
    ///
    /// The order is the guard. A change the policy refuses never reaches the checker: the first vetting
    /// is everything a proposal is judged by, and only what passed it is given a tree. An agent that has
    /// had its refusals for the hour starts no check, so checks are bounded as refusals are. And what is
    /// recorded is what was checked: after the check everything is judged again from scratch, on the
    /// configuration as it then is, and the tree must be the same one.
    fn propose_checked(&self, lock: &mut Option<Lock>, base: Option<&str>, diff_path: &Path, reason: &str, session: Option<&str>) -> Result<Entry> {
        let tree = self.vet(base, diff_path, reason, Actor::Agent)?.tree.context("an agent's change has no tree")?;
        let (account, _) = self.acting_agent()?;
        if self.recent_refusals(&self.ledger.read_all()?, Some(account)) >= AGENT_REFUSALS_AN_HOUR {
            bail!("refused: {AGENT_REFUSALS_AN_HOUR} of this agent's changes were refused in the last hour: no more are checked until some of that hour has passed");
        }
        let head = self.repo.head()?;
        *lock = None;
        let checked = self.check(&tree, &head);
        *lock = Some(Lock::acquire(&self.state_dir)?);
        let checked = match checked? {
            check::Said::NotValid(why) => bail!("refused: with this change the configuration is not valid: {why}"),
            check::Said::Valid(warnings) => json!({ "tree": tree, "result": "valid", "warnings": warnings }),
            check::Said::Nothing(why) => json!({ "tree": tree, "result": "not checked", "why": why }),
        };
        let (tainted, cited) = session::judge(self, Actor::Agent, true, session)?;
        let vetted = self.vet(base, diff_path, reason, Actor::Agent)?;
        if vetted.tree.as_deref() != Some(tree.as_str()) {
            bail!("refused: the change is not the one that was checked: propose it again");
        }
        self.record_proposal(vetted, base, reason, Actor::Agent, tainted, cited, Some(checked))
    }

    /// The check of `tree` (an agent's change on the configuration at commit `head`), one at a time. Not
    /// valid only if the same checker, asked in this same check, finds the configuration as it is valid:
    /// where checking cannot work (no checker, the account kept from the Nix daemon, a source it cannot
    /// read, a daemon that is down, a full disk) a change is recorded as not checked, never refused for
    /// it. Nothing of an earlier check is kept: that the configuration was valid a while ago says nothing
    /// of what the checker can do now, so every change found not valid costs a second run (they are
    /// bounded as refusals are). Each run has its own time, so a change slow to fail leaves the
    /// configuration as it is the whole of its own.
    fn check(&self, tree: &str, head: &str) -> Result<check::Said> {
        if self.check_cmd.trim().is_empty() {
            return Ok(check::Said::Nothing("this machine has no checker"));
        }
        if !check::tree_id(tree) {
            bail!("the change's tree has no id the checker takes: {tree:?}");
        }
        let _one = Lock::acquire_named(&self.state_dir, "check.lock", self.check_turn)?;
        let run = |tree: &str| check::run(&fill(&self.check_cmd, &[("tree", tree)]), std::time::Instant::now() + self.check_wait);
        let said = run(tree);
        if !matches!(said, check::Said::NotValid(_)) {
            return Ok(said);
        }
        let base_valid = self.repo.tree_of(head).is_ok_and(|t| check::tree_id(&t) && matches!(run(&t), check::Said::Valid(_)));
        Ok(if base_valid { said } else { check::Said::Nothing(check::NOT_NOW) })
    }

    /// How many of agent account `account`'s refusals the ledger holds from the last hour (None: those of
    /// a proposal as an agent that named no account).
    fn recent_refusals(&self, entries: &[Entry], account: Option<&str>) -> usize {
        let hour_ago = chrono::Utc::now() - chrono::Duration::hours(1);
        entries
            .iter()
            .filter(|e| e.body.kind == "refused" && e.body.actor == "agent" && e.body.data["agent"] == json!(account))
            .filter(|e| chrono::DateTime::parse_from_rfc3339(&e.body.ts).is_ok_and(|t| t > hour_ago))
            .count()
    }

    /// The agent's refusals, ledgered (kind `refused`): why, the diff's hash, its reason shortened —
    /// never the diff, and which agent account (ADR-051 3). At most `AGENT_REFUSALS_AN_HOUR` an hour for
    /// each agent: past that its refusals are turned away
    /// without an entry each, so that refusals cannot fill the ledger.
    fn record_refusal(&self, diff_path: &Path, reason: &str, tainted: bool, why: &str) -> Result<()> {
        let entries = self.ledger.read_all()?;
        // Only once the machine's ledger has begun (its `init`): before, a refusal would be entry #1,
        // and setup and init would take the ledger for one already set up (the second review).
        if entries.first().is_none_or(|e| e.body.kind != "init") {
            return Ok(());
        }
        if self.recent_refusals(&entries, self.agent.as_deref()) >= AGENT_REFUSALS_AN_HOUR {
            return Ok(());
        }
        let mut diff = Vec::new();
        if let Ok(f) = fs::File::open(diff_path) {
            let _ = std::io::Read::read_to_end(&mut std::io::Read::take(f, MAX_DIFF), &mut diff);
        }
        let one_line = |s: &str, n: usize| s.chars().map(|c| if c.is_control() { '?' } else { c }).take(n).collect::<String>();
        let reason = one_line(reason, AGENT_REASON_MAX);
        self.ledger.append(NewEntry {
            actor: Actor::Agent.to_string(),
            approved_by: None,
            kind: "refused".into(),
            tier: Tier::System.to_string(),
            tainted,
            reason: if reason.trim().is_empty() { "(no reason)".into() } else { reason },
            data: json!({ "diff_sha256": hex::encode(Sha256::digest(&diff)), "why": one_line(why, 1000), "agent": self.agent }),
        })?;
        Ok(())
    }

    /// What a commit's flake.lock builds, checked against what names it, before anything builds it
    /// (`inputs`; the audit of 2026-11-04, A2). Each input it changes is fetched again by its `rev` and
    /// its hash compared; TorqOS's own releases are checked to be signed by the release key.
    fn check_inputs(&self, before: &str, commit: &str) -> Result<()> {
        // A lock that cannot be read whole is not one with nothing to check: refused (the audit of 0.3.0;
        // padded past the limit, it was taken for no lock at all).
        let lock_at = |rev: &str| -> Result<String> {
            match self.repo.size_at(rev, "flake.lock") {
                None => Ok(String::new()),
                Some(n) if n > 1 << 20 => bail!("refused: flake.lock is {n} bytes, larger than a lock is"),
                Some(_) => self.repo.text_at_most(rev, "flake.lock", 1 << 20).context("reading flake.lock"),
            }
        };
        let old = lock_at(before)?;
        let new = lock_at(commit)?;
        // The lock as it was, byte for byte: nothing of it to check. Any other change to it, of whatever part (a
        // node's `locked`, its `original`, its `inputs`, the root's inputs, a node added), is looked at below.
        if old == new {
            return Ok(());
        }
        // Which inputs are the releases (ADR-028, amended 2026-11-12). Every TorqOS machine has the setting
        // (modules/releases.nix writes it, always): one that cannot be read, or is gone, is no setting with no
        // releases in it, so nothing that changes the lock goes ahead without it.
        let releases = fs::read_to_string(&self.releases_file)
            .map_err(|e| e.to_string())
            .and_then(|s| torq_wire::releases::Releases::parse(&s))
            .map_err(|why| anyhow::anyhow!("refused: which inputs are TorqOS's releases cannot be read ({}: {why}), so no change to the software is applied", self.releases_file.display()))?;
        // A lock whose `original` names the releases but whose `locked` takes TorqOS from elsewhere: Nix compares
        // flake.nix with `original` only and builds `locked`, so the machine's source would read as the releases
        // while it builds something no key signed. Looked at: each node that differs in any way from the old lock's
        // (or is new), and the node the root's `torq` input resolves to however it is named, whether it changed or
        // not. If it names the releases, its `locked` must be the releases. (A source honestly moved away moves
        // `original` and flake.nix too: not this.)
        let parse = |t: &str| -> Result<serde_json::Value> { if t.trim().is_empty() { Ok(serde_json::Value::Null) } else { Ok(serde_json::from_str(t)?) } };
        let (old_lock, new_lock) = (parse(&old).context("reading the old flake.lock")?, parse(&new).context("reading the new flake.lock")?);
        let mut look: std::collections::BTreeSet<String> = new_lock["nodes"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(name, node)| old_lock["nodes"][name.as_str()] != **node)
            .map(|(name, _)| name.clone())
            .collect();
        let root = new_lock["root"].as_str().unwrap_or("root");
        if new_lock["nodes"][root]["inputs"].get("torq").is_some() {
            // A `torq` input that leads nowhere (a missing node, a path that does not resolve or goes round): not a
            // lock that can be judged, so refused, not passed by.
            let torq_node = inputs::resolve(&new_lock, "torq").context("refused: the lock's torq input does not lead to a node of the lock")?;
            look.insert(torq_node);
        }
        for name in &look {
            let node = &new_lock["nodes"][name.as_str()];
            // (A changed `locked` that is the releases in another form, a tarball, is refused just below, in its own
            // words. An unchanged one is left as it is: it was taken as it was, and refusing it would leave the machine
            // unable to change anything.)
            if releases.names(&node["original"]) && releases.verdict(&node["locked"]) == torq_wire::releases::Verdict::Other {
                bail!("refused: {name}: the lock names TorqOS's releases but takes TorqOS from elsewhere (its `locked` is not the releases as git): what would be built is not what the release key signed");
            }
        }
        // The inputs whose `locked` changed: what is fetched again, and checked against the release key.
        let changes = inputs::changed(&old, &new)?;
        // The releases in a form not bound to a commit the key signed (a tarball): refused before anything is
        // fetched, in their own words (before the check of this machine's files below, which a test's releases,
        // a folder, would trip first); the releases as git: checked below, at their address now.
        let mut signed = vec![];
        for (name, locked) in &changes {
            match releases.verdict(locked) {
                torq_wire::releases::Verdict::Other => {}
                torq_wire::releases::Verdict::Release(rev) => signed.push((name.clone(), rev)),
                torq_wire::releases::Verdict::Refused(why) => bail!("refused: {name}: {why}"),
            }
        }
        // A folder of this machine's or an address of its files, outside dev mode as this commit's tree has it
        // (nixos/torq.json, `torq dev enable true`): refused before root fetches it into the store, which everyone
        // reads (the audit of 2026-12-18, L4). A tree that cannot be read is not dev mode. The releases as git at an
        // address the machine's own setting names (/etc/torq/releases.json, `url` or `former`, which no tree writes;
        // a test's is a folder) are not refused here: they are checked against the release key below.
        let dev = self
            .repo
            .text_at_most(commit, "nixos/torq.json", 1 << 20)
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .is_some_and(|t| t["dev"]["enable"] == serde_json::json!(true));
        for (name, locked) in &changes {
            if matches!(releases.verdict(locked), torq_wire::releases::Verdict::Release(_)) {
                continue;
            }
            if let Some(why) = inputs::refused(locked, dev, &|p| fs::canonicalize(p).ok()) {
                bail!("refused: {name}: flake.lock names {why}");
            }
        }
        let fetch = inputs::to_fetch(&changes);
        if !fetch.is_empty() {
            let file = self.state_dir.join("inputs.json");
            fs::write(&file, serde_json::to_vec(&fetch)?)?;
            let out = config::command("timeout")
                .args(["600", "nix", "eval", "--impure", "--json", "--expr", &inputs::expr(&file)])
                .stdin(Stdio::null())
                .stderr(Stdio::piped())
                .output()
                .context("fetching the changed inputs again")?;
            let _ = fs::remove_file(&file);
            if !out.status.success() {
                bail!("the changed inputs could not be fetched again, to check them: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("?"));
            }
            let fetched: serde_json::Value = serde_json::from_slice(&out.stdout).context("reading what was fetched")?;
            let bad = inputs::mismatched(&changes, &fetched);
            if !bad.is_empty() {
                bail!("refused: flake.lock names {} by a hash that is not what its rev fetches: it would build other source than it says", bad.join(", "));
            }
        }
        // The releases at their address now or an earlier one (a machine installed before they moved names that):
        // the same repository, so the same check, done at their address now.
        for (name, rev) in &signed {
            if !inputs::rev_ok(rev) {
                bail!("refused: {name} names no release");
            }
            self.release_signed(&releases.fetch_url(), rev).with_context(|| format!("refused: {name}'s release {}", &rev[..12]))?;
        }
        Ok(())
    }

    /// Release `rev` of `repo` is signed by the release key: that commit alone fetched into a folder of
    /// its own and checked by git, with nothing of anyone's configuration.
    fn release_signed(&self, repo: &str, rev: &str) -> Result<()> {
        let dir = DropDir(self.state_dir.join(format!("release-check-{}", std::process::id())));
        let _ = fs::remove_dir_all(&dir.0);
        fs::create_dir(&dir.0).context("a folder to check the release in")?;
        let git = |args: &[&str]| -> Result<String> {
            let out = config::command("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("HOME", &dir.0)
                .env("GNUPGHOME", &dir.0)
                .arg("-C")
                .arg(&dir.0)
                .args(inputs::git_config(Path::new(inputs::SIGNERS)))
                .args(args)
                .stdin(Stdio::null())
                .output()
                .context("running git")?;
            if !out.status.success() {
                bail!("{}", String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("git failed"));
            }
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        };
        git(&["init", "-q"])?;
        git(&["fetch", "-q", "--depth=1", "--no-tags", repo, rev]).context("fetching it")?;
        if !inputs::ssh_signed(&git(&["cat-file", "commit", rev])?) {
            bail!("it is not signed by the TorqOS release key ({}): no SSH signature", inputs::SIGNERS);
        }
        git(&["verify-commit", rev]).with_context(|| format!("it is not signed by the TorqOS release key ({})", inputs::SIGNERS))?;
        Ok(())
    }

    /// Where a proposal's diff and what it does are kept: beside the ledger, by their hash, so the
    /// ledger stays small however big they are (the audit of M3, M4; N19). The remote gets them with
    /// the ledger (`sync_remote`).
    fn proposals_dir(&self) -> PathBuf {
        self.state_dir.join("proposals")
    }

    /// `text`, kept by its hash; the hash.
    fn keep_proposal_text(&self, text: &str) -> Result<String> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let sha = hex::encode(Sha256::digest(text.as_bytes()));
        let dir = self.proposals_dir();
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        let to = dir.join(&sha);
        if to.exists() {
            return Ok(sha);
        }
        let part = dir.join(format!(".{sha}.new"));
        let _ = fs::remove_file(&part);
        let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        fs::rename(&part, &to)?;
        fs::File::open(&dir)?.sync_all()?;
        Ok(sha)
    }

    /// A proposal's `diff` or `effect`: in its entry, as the ledger once kept them, or beside it by
    /// hash, checked against the hash the entry holds.
    pub fn proposal_text(&self, e: &Entry, what: &str) -> Result<String> {
        if let Some(t) = e.body.data[what].as_str() {
            return Ok(t.to_string());
        }
        let sha = e.body.data[format!("{what}_sha256")].as_str().filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())).with_context(|| format!("proposal #{} names no {what}", e.body.seq))?;
        let text = fs::read_to_string(self.proposals_dir().join(sha)).with_context(|| format!("proposal #{}'s {what} is not kept here", e.body.seq))?;
        if hex::encode(Sha256::digest(text.as_bytes())) != sha {
            bail!("proposal #{}'s {what} is not what its entry names: it was changed", e.body.seq);
        }
        Ok(text)
    }

    /// Every proposal's texts the ledger names and this machine keeps: what goes to the remote with it.
    pub fn proposal_texts(&self, entries: &[Entry]) -> Vec<(String, String)> {
        let mut out = std::collections::BTreeMap::new();
        for e in entries.iter().filter(|e| e.body.kind == "proposal") {
            for what in ["diff", "effect"] {
                if e.body.data[what].is_string() {
                    continue;
                }
                if let (Some(sha), Ok(t)) = (e.body.data[format!("{what}_sha256")].as_str(), self.proposal_text(e, what)) {
                    out.insert(sha.to_string(), t);
                }
            }
        }
        out.into_iter().collect()
    }

    /// Everything a proposal is judged by before it is recorded: the limits on an agent's, the base, the
    /// diff read once and applied to a scratch index, the data files, the agent's list, the tiers. Nothing
    /// is written but the scratch copy and index (and, for an agent's, the tree's objects in the repo).
    fn vet(&self, base: Option<&str>, diff_path: &Path, reason: &str, actor: Actor) -> Result<Vetted> {
        self.refuse_if_interrupted()?;
        // An agent always says what it prepared its change against: without a base, a diff applies on
        // top of whatever the configuration has become (second audit, M2; KNOWN-GAPS 6g).
        if actor == Actor::Agent && base.is_none() {
            bail!("refused: an agent's proposal needs --base (the commit it was prepared against)");
        }
        // A reason is one line of text: it becomes the commit's subject, above the trailers the
        // ledger is checked against (Approved-By, Ledger-Entry): a line break or control character
        // could forge one (audit of 2026-11-01, N4).
        if reason.trim().is_empty() || reason.chars().any(char::is_control) {
            bail!("refused: the reason is one line of text (no line breaks or control characters), not empty");
        }
        if actor == Actor::Agent {
            // Which agent, and whose (ADR-051 3): none the broker's map names proposes anything.
            let (account, _) = self.acting_agent()?;
            // Short, and not many waiting at once: the agent cannot fill the ledger, or bury one
            // proposal under others (the audit of ADR-041) — each agent its own count, so that one
            // person's agent cannot crowd out another's.
            if reason.chars().count() > AGENT_REASON_MAX {
                bail!("refused: the agent's reason is at most {AGENT_REASON_MAX} characters");
            }
            let entries = self.ledger.read_all()?;
            // Only those still able to land (the second review): on their base, or, since ADR-053, on
            // a head that has moved on, if they would still do there exactly what was shown — judged as
            // apply judges it. Not by base alone: the desktop's own saves move the head every quarter of
            // an hour, and each would empty the count (the review of the desktop line, 2026-11-10).
            // Each agent account its own count (ADR-051 3). Newest first, no further than the limit, and
            // among the newest AGENT_WAITING_LOOK of its own not yet
            // applied: each one judged costs git runs under the lock, and the dead ones of a machine's
            // whole life are not judged again on every proposal. Older ones pass out of the count only
            // as newer ones stop being able to land, which takes a person's commits (the review).
            // Done is applied or declined. A failed apply is not: a person may apply it again (ADR-008), so
            // it waits like any other (the review of Decline).
            let done: std::collections::HashSet<u64> = entries
                .iter()
                .filter(|e| matches!(e.body.kind.as_str(), "applied" | "declined"))
                .filter_map(|e| e.body.data["proposal"].as_u64())
                .collect();
            let mine: Vec<&Entry> = entries
                .iter()
                .rev()
                .filter(|p| p.body.kind == "proposal" && p.body.actor == "agent" && p.body.data["agent"].as_str() == Some(account) && !done.contains(&p.body.seq))
                .collect();
            // However many of them could land: at most AGENT_WAITING_LOOK not done, so that the window below
            // always holds every one of them — dying proposals (a file the desktop saves, say) can never push
            // the live ones out of it (the review of Decline). A person declines the dead ones to go on.
            if mine.len() >= AGENT_WAITING_LOOK {
                bail!("refused: {} of the agent's proposals are neither applied nor declined (at most {AGENT_WAITING_LOOK}): decline those that will not be applied", mine.len());
            }
            let mut waiting = 0;
            for p in mine.into_iter().take(AGENT_WAITING_LOOK) {
                if self.could_still_land(p)? {
                    waiting += 1;
                    if waiting >= AGENT_WAITING_MAX {
                        break;
                    }
                }
            }
            if waiting >= AGENT_WAITING_MAX {
                bail!("refused: {waiting} of the agent's proposals are waiting for a person already (at most {AGENT_WAITING_MAX})");
            }
        }
        self.refuse_unledgered_head()?;
        if let Some(base) = base {
            // A full commit id, never a ref (`HEAD`, a branch) that would always "match".
            if base.len() != 40 || !base.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) {
                bail!("--base must be a full commit id (40 lowercase hex digits), not {base:?}");
            }
            self.refuse_stale_base(base)?;
        }
        // A change is small: a diff far bigger is not one, and would be held in memory and ledgered
        // whole by a root process (second audit, M4).
        let size = fs::metadata(diff_path).with_context(|| format!("reading diff {}", diff_path.display()))?.len();
        if size > MAX_DIFF {
            bail!("refused: the diff is {size} bytes; a proposal is at most {MAX_DIFF}");
        }
        let mut diff = String::new();
        std::io::Read::read_to_string(&mut std::io::Read::take(fs::File::open(diff_path)?, MAX_DIFF + 1), &mut diff)
            .with_context(|| format!("reading diff {}", diff_path.display()))?;
        if actor == Actor::Agent && diff.len() as u64 > AGENT_MAX_DIFF {
            bail!("refused: the diff is {} bytes; the agent's are at most {AGENT_MAX_DIFF}", diff.len());
        }
        // A diff begins with one: text before its first header is no part of the change, git passes it
        // by, and what it is for is to be kept (the audit of M3, M4).
        if !(diff.starts_with("diff --git ") || diff.starts_with("--- ")) {
            bail!("refused: a diff begins with its first file's header (diff --git or ---), nothing before it");
        }
        if diff.len() as u64 > MAX_DIFF {
            bail!("refused: the diff grew past {MAX_DIFF} bytes while it was read");
        }
        // Classify exactly the bytes that go into the ledger: the caller's file is read once and
        // could change between two reads.
        let copy = DropFile(self.state_dir.join("proposing.diff"));
        fs::write(&copy.0, &diff)?;
        let (files, judged, effect, standing) = self.repo.diff_files(&copy.0).and_then(|files| {
            let standing = self.check_user_data(&copy.0, &files)?;
            // The agent's proposals: only what its list allows (ADR-041), judged by what changes.
            let judged = if actor == Actor::Agent { self.agent_check(self.acting_agent()?.0, &copy.0, &files)? } else { Ok(vec![]) };
            // What it does, as git writes it: what a person is shown before applying it.
            let effect = self.repo.proposal_effect(&copy.0)?;
            Ok((files, judged, effect, standing))
        })?;
        if files.is_empty() {
            bail!("diff changes no files");
        }
        // What no one's proposal may touch (the policy, the ledger) is refused as that first: the
        // agent's list comes after.
        let tier = policy::tier_for_paths(&files);
        policy::check_allowed(tier)?;
        let cuts_off = match judged {
            Err(why) => bail!("refused: {why}"),
            Ok(c) => c,
        };
        // Last, when nothing above refused it: the tree an agent's change leaves, which is what the
        // checker is given (ADR-056) — never the diff, and never anything the policy turned away.
        let tree = if actor == Actor::Agent { Some(self.repo.proposal_tree(&copy.0)?) } else { None };
        Ok(Vetted { diff, files, effect, standing, cuts_off, tier, tree })
    }

    /// A vetted proposal recorded: its texts kept, its entry appended. `check`: what the check of an
    /// agent's found (ADR-056).
    fn record_proposal(&self, v: Vetted, base: Option<&str>, reason: &str, actor: Actor, tainted: bool, session: Option<serde_json::Value>, check: Option<serde_json::Value>) -> Result<Entry> {
        let Vetted { diff, files, effect, standing, cuts_off, tier, tree: _ } = v;
        let mut data = json!({
            "files": files,
            "diff_sha256": self.keep_proposal_text(&diff)?,
            "effect_sha256": self.keep_proposal_text(&effect)?,
            "base": base,
        });
        // The agent's session, the broker's record of what it read (session.rs), and what of the
        // change could cut the machine off.
        if let Some(s) = session {
            data["session"] = s;
        }
        // Which agent proposed it, and for whom.
        if actor == Actor::Agent {
            let (account, person) = self.acting_agent()?;
            data["agent"] = account.into();
            data["agent_for"] = person.into();
        }
        if !cuts_off.is_empty() {
            data["cuts_off"] = cuts_off.into();
        }
        // What of it newly lets the agent use a secret without asking: its apply asks a password.
        if !standing.is_empty() {
            data["standing"] = standing.into();
        }
        // Whether it was checked first, on which tree, and what the check found.
        if let Some(c) = check {
            data["check"] = c;
        }
        self.ledger.append(NewEntry { actor: actor.to_string(), approved_by: None, kind: "proposal".into(), tier: tier.to_string(), tainted, reason: reason.into(), data })
    }

    /// The config repo must be at the last ledgered commit before anything builds on it: a commit made
    /// outside the broker would otherwise become the base of an approved change, and so part of the
    /// history, though nobody reviewed or ledgered it (audit of 2026-10-31).
    fn refuse_unledgered_head(&self) -> Result<()> {
        let entries = self.ledger.read_all()?;
        let (Some(ledgered), Ok(head)) = (ledgered_commit(&entries), self.repo.head()) else { return Ok(()) };
        if head != ledgered {
            bail!(
                "refused: the config repo is at {head}, not the last ledgered commit {ledgered}: it was changed \
                 outside the broker. Nothing builds on an unledgered commit: return it to {ledgered} (as root: \
                 git -C {} reset --hard {ledgered}), then propose that change through the broker",
                self.repo.root().display()
            );
        }
        Ok(())
    }

    fn refuse_stale_base(&self, base: &str) -> Result<()> {
        let head = self.repo.head()?;
        if head != base {
            bail!(
                "refused: the configuration has changed since this change was prepared (prepared on \
                 {base}, now at {head}); prepare it again from the current configuration"
            );
        }
        Ok(())
    }

    /// A waiting proposal approved on a configuration that has moved on from its base (ADR-053): its
    /// diff (at `diff_path`) applied to the current head as `propose` applies it, by the same function,
    /// must do byte for byte what was recorded and shown — its `effect`, by the hash its entry holds.
    /// Otherwise refused, never judged again. None: the head is its base (or it names none: H1's
    /// files-and-tier check is what holds a base-less one); Some(head): re-checked on that head.
    fn recheck_on_head(&self, p: &Entry, diff_path: &Path) -> Result<Option<String>> {
        let Some(base) = p.body.data["base"].as_str() else { return Ok(None) };
        let head = self.repo.head()?;
        if head == base {
            return Ok(None);
        }
        // A diff that no longer applies does something different too: nothing.
        let now = self.repo.proposal_effect(diff_path).ok();
        let same = match (now, p.body.data["effect_sha256"].as_str()) {
            (Some(now), Some(sha)) => hex::encode(Sha256::digest(now.as_bytes())) == sha,
            // As the ledger once kept it, in the entry.
            (Some(now), None) => p.body.data["effect"].as_str() == Some(now.as_str()),
            (None, _) => false,
        };
        if !same {
            bail!(
                "refused: proposal {} would now do something different from what was shown: the configuration \
                 has changed since this change was prepared (prepared on {base}, now at {head}); prepare it again \
                 from the current configuration",
                p.body.seq
            );
        }
        Ok(Some(head))
    }

    /// Whether an agent's waiting proposal could still be applied, judged as apply judges it: its diff
    /// kept here, its effect re-checked on the current head if that has moved (`recheck_on_head`), and
    /// the agent's list as it is now (`agent_check`), so narrowing the list frees the agent's slots
    /// (the review of the fix). Writing its diff to judge it is the one error: the caller refuses.
    fn could_still_land(&self, p: &Entry) -> Result<bool> {
        let Ok(diff) = self.proposal_text(p, "diff") else { return Ok(false) };
        let tmp = DropFile(self.state_dir.join(format!("waiting-{}.diff", p.body.seq)));
        fs::write(&tmp.0, &diff)?;
        if self.recheck_on_head(p, &tmp.0).is_err() {
            return Ok(false);
        }
        let Ok(files) = self.repo.diff_files(&tmp.0) else { return Ok(false) };
        // Judged as the agent that proposed it (ADR-051 3), as apply judges it.
        let by = p.body.data["agent"].as_str().unwrap_or_default();
        Ok(matches!(self.agent_check(by, &tmp.0, &files), Ok(Ok(_))))
    }

    fn find_child(&self, kind: &str, key: &str, seq: u64) -> Result<Option<Entry>> {
        Ok(self
            .ledger
            .read_all()?
            .into_iter()
            .find(|e| e.body.kind == kind && e.body.data.get(key).and_then(|v| v.as_u64()) == Some(seq)))
    }

    fn pending_path(&self) -> PathBuf {
        self.state_dir.join("pending.json")
    }

    fn read_pending(&self) -> Result<Option<Pending>> {
        match fs::read(self.pending_path()) {
            Ok(b) => {
                let p: Pending = serde_json::from_slice(&b).context("reading pending.json")?;
                if p.version > PENDING_VERSION {
                    bail!(
                        "pending.json was written by a newer broker (format {}, this one reads up to {PENDING_VERSION}); \
                         finish it with that broker",
                        p.version
                    );
                }
                Ok(Some(p))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Atomically replace pending.json.
    fn write_pending(&self, p: &Pending) -> Result<()> {
        self.write_record(&self.pending_path(), &serde_json::to_vec_pretty(p)?)
    }

    /// Atomically replace a record in the state folder: write, fsync, rename, fsync the directory.
    fn write_record(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        fs::create_dir_all(&self.state_dir)?;
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)?;
        sync_dir(&self.state_dir)
    }

    fn setup_path(&self) -> PathBuf {
        self.state_dir.join("setup.json")
    }

    fn setup_record(&self) -> Result<Option<SetupRecord>> {
        match fs::read(self.setup_path()) {
            Ok(b) => Ok(Some(serde_json::from_slice(&b).context("reading setup.json")?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn write_setup(&self, r: &SetupRecord) -> Result<()> {
        self.write_record(&self.setup_path(), &serde_json::to_vec_pretty(r)?)
    }

    /// Setup settled (set up, failed, or finished at the next start): its build no longer needs a
    /// root of its own either.
    fn clear_setup(&self) -> Result<()> {
        self.drop_build_link();
        fs::remove_file(self.setup_path())?;
        sync_dir(&self.state_dir)
    }

    /// Finish a first-boot setup cut short after its switch: the machine runs (and boots) the new
    /// system, and its history must name it — change #1, the running system recorded as setup
    /// would have (`status` shows any difference; `repair` returns the machine to it). Only setup's
    /// own history is taken over: its one commit, the one it recorded. Nothing recorded: None.
    fn finish_setup(&self, _lock: &Lock) -> Result<Option<Entry>> {
        let Some(record) = self.setup_record()? else { return Ok(None) };
        self.ledger.verify().context("refused: the ledger is broken (`torq-broker verify`); nothing was changed")?;
        // Ledgered already: the broker died between its entry and removing the record.
        if self.ledger.read_all()?.iter().any(|e| e.body.kind == "init") {
            self.clear_setup()?;
            return Ok(None);
        }
        let head = self
            .repo
            .head()
            .context("first-boot setup was cut short before its configuration was committed: set the machine up again from the TorqOS image")?;
        if self.repo.commit_count()? != 1 || record.commit.as_ref().is_some_and(|c| *c != head) {
            bail!("first-boot setup was cut short, and the config repo now holds more than setup's commit (HEAD {head}): not taken over");
        }
        let e = self.ledger.append(NewEntry {
            actor: "user".into(),
            approved_by: None,
            kind: "init".into(),
            tier: Tier::System.to_string(),
            tainted: false,
            reason: "TorqOS set up (finished at the next start: setup was cut short after its switch)".into(),
            data: self.with_system(json!({ "commit": head, "interrupted": true })),
        })?;
        self.clear_setup()?;
        Ok(Some(e))
    }

    fn clear_pending(&self) -> Result<()> {
        fs::remove_file(self.pending_path())?;
        sync_dir(&self.state_dir)
    }

    /// Whether the ledger already holds this operation's outcome (the broker died after
    /// ledgering it but before removing pending.json).
    fn outcome_recorded(&self, p: &Pending) -> Result<bool> {
        let (kinds, key) = p.outcome()?;
        Ok(self.ledger.read_all()?.iter().skip(p.ledger_len).any(|e| {
            kinds.contains(&e.body.kind.as_str()) && e.body.data.get(key).and_then(|v| v.as_u64()) == Some(p.target)
        }))
    }

    /// For operations that must not rebuild (init, propose — the agent's entry point): settle a
    /// record whose outcome was ledgered, and refuse while one still needs reconciling.
    fn refuse_if_interrupted(&self) -> Result<()> {
        if self.setup_record()?.is_some() {
            bail!("first-boot setup was cut short: `torq-broker init` finishes it (as the machine's next start does)");
        }
        if let Some(p) = self.read_pending()? {
            // Only trust an outcome entry on an intact chain.
            self.ledger.verify().context("cannot settle an interrupted operation on a broken ledger")?;
            if !self.outcome_recorded(&p)? {
                bail!(
                    "the {} of #{} was interrupted and must be reconciled first: run `torq-broker \
                     reconcile --approved-by <name>` (it resets the config to the last ledgered commit \
                     and rebuilds)",
                    p.op, p.target
                );
            }
            self.clear_pending()?;
        }
        Ok(())
    }

    /// Finish an apply or revert whose broker died: discard its unledgered commit (kept under
    /// `refs/torq/discarded/`), reset to the last ledgered commit, rebuild, and ledger it.
    /// `by` is who ran it (the approver of the operation that triggered it, or of `reconcile`).
    pub fn reconcile(&self, by: &str) -> Result<Option<Entry>> {
        let lock = Lock::acquire(&self.state_dir)?;
        self.reconcile_locked(&lock, by)
    }

    fn reconcile_locked(&self, lock: &Lock, by: &str) -> Result<Option<Entry>> {
        // First, whether or not anything is pending: every operation that changes the machine (apply,
        // revert, confirm, repair, expire-confirm) starts here, and on a broken chain it must change
        // nothing — its final append would fail only after it had committed, rebuilt or activated
        // (audit of 2026-10-31). An outcome entry found on a broken chain is not trustworthy either.
        self.ledger.verify().context("refused: the ledger is broken (`torq-broker verify`); nothing was changed")?;
        // A setup cut short after its switch is finished before anything else (it rebuilds nothing).
        if let Some(e) = self.finish_setup(lock)? {
            return Ok(Some(e));
        }
        let Some(mut p) = self.read_pending()? else { return Ok(None) };
        if self.outcome_recorded(&p)? {
            self.clear_pending()?;
            return Ok(None);
        }
        // Finishing it rebuilds, or rolls a commit back, and is ledgered as the one who ran it: an
        // administrator's (`reconcile`, `repair`), not done in the name of a person changing only their own
        // settings without a password (KNOWN-GAPS 6zf).
        if !self.reconciles {
            bail!(
                "refused: an earlier change to the machine ({}) was cut short, and finishing it is an administrator's \
                 (`request system repair`); nothing was changed",
                p.op
            );
        }
        // Fails open if systemctl is unavailable: broker rebuilds are covered by the lock anyway.
        if switch_running() {
            bail!("a system switch ({SWITCH_UNIT}) is still running; wait for it to finish, then retry");
        }
        let index_lock = self.repo.index_lock();
        if index_lock.exists() {
            let h = holders(&index_lock);
            if !h.is_empty() {
                bail!("git is still running on the config repo ({}); retry when it exits", h.join(", "));
            }
            self.repo.remove_stale_index_lock()?;
        }
        // An interrupted rollback of an unconfirmed commit is finished, not undone: it goes to the
        // anchor recorded in the ledger, which a generic reset-and-rebuild would not ledger as such.
        if p.op == "expire" {
            return self.expire_locked(lock, Some(p.target), false, Some(p));
        }
        let head = self.repo.head()?;
        // Record the commit before resetting, so a crash in here cannot lose it from the audit.
        if p.commit.is_none() && head != p.before {
            p.commit = Some(head.clone());
            self.write_pending(&p)?;
        }
        if let Some(c) = &p.commit {
            self.repo.keep(c)?;
        }
        if !self.repo.is_ancestor(&p.before, &head)? {
            bail!(
                "config HEAD {head} does not descend from {}, the commit before the interrupted {}; \
                 refusing to reset",
                p.before, p.op
            );
        }
        // The reset destroys uncommitted changes — a half-applied diff, or someone's edit made
        // outside the broker. Keep them too.
        let uncommitted = self.repo.snapshot_dirty()?;
        if let Some(s) = &uncommitted {
            self.repo.keep(s)?;
        }
        // Always restore, even when nothing was committed: the broker may have died inside a
        // restore, after a failed rebuild had already activated the new system. An interrupted
        // commit confirmed goes straight back to its anchor system (already built, and the boot
        // default); anything else rebuilds the old config.
        let restored = match &p.anchor_system {
            Some(system) => self.restore_anchor(lock, &p.before, system)?,
            None => self.restore(&p.before, lock)?,
        };
        let e = self.ledger.append(NewEntry {
            actor: "broker".into(),
            approved_by: Some(p.approved_by.clone()),
            kind: "interrupted".into(),
            tier: p.tier.clone(),
            tainted: p.tainted,
            reason: if restored {
                format!("Interrupted {} of #{}: config reset to {} and rebuilt", p.op, p.target, p.before)
            } else {
                format!(
                    "Interrupted {} of #{}: config reset to {} but the restore rebuild ALSO failed — \
                     running system may not match the config",
                    p.op, p.target, p.before
                )
            },
            data: self.with_system(json!({
                "op": p.op,
                "target": p.target,
                "discarded_commit": p.commit,
                "discarded_uncommitted": uncommitted,
                "commit": p.before,
                "restored": restored,
                "reconciled_by": by,
            })),
        })?;
        self.clear_pending()?;
        // An interrupted commit confirmed is settled now: its build needs no root of its own (audit).
        if p.anchor_system.is_some() {
            self.drop_build_link();
        }
        if !restored {
            bail!(
                "reconciled the interrupted {} of #{}, but the restore rebuild failed; the running \
                 system may not match the config",
                p.op, p.target
            );
        }
        Ok(Some(e))
    }

    /// The commit step failed. Nothing was rebuilt or ledgered, but `git apply --index` may have
    /// left the tree dirty (or the commit landed and only its sync failed): put the repo back and
    /// drop the record. If even that fails, the record stays and the next operation reconciles.
    fn undo_failed_commit(&self, p: &Pending, r: Result<String>) -> Result<String> {
        // A commit git made before the failure (in its sync, say) is kept for the audit, as
        // reconcile keeps one, before the reset discards it (audit of 2026-10-31).
        let keep = || -> Result<()> {
            match self.repo.head() {
                Ok(h) if h != p.before => self.repo.keep(&h),
                _ => Ok(()),
            }
        };
        r.or_else(|e| match keep().and_then(|()| self.repo.hard_reset(&p.before)).and_then(|()| self.clear_pending()) {
            Ok(()) => Err(e),
            Err(u) => Err(e.context(format!("undoing it also failed ({u:#}); the next operation will reconcile"))),
        })
    }

    /// Rebuild and switch to `rev`: the commit the caller made or restored, given rather than read
    /// again from HEAD, so not even an outside commit in between could be built in its place.
    fn rebuild(&self, lock: &Lock, rev: &str) -> Result<()> {
        self.rebuild_as(lock, rev, None)
    }

    /// The system of the commit as a command builds it: `{flake}#nixosConfigurations.<name>.config.system.build.toplevel`.
    fn installable(&self) -> String {
        format!("{{flake}}#nixosConfigurations.{}.config.system.build.toplevel", self.config_name)
    }

    /// `template` with the commit's system replaced by the derivation `drv` (ADR-069: root evaluated it from that
    /// commit), its path's shape checked first; as it is when `drv` is None or the command builds the system otherwise
    /// (then it is evaluated again, as before).
    fn with_derivation(&self, template: &str, drv: Option<&str>) -> Result<String> {
        let Some(drv) = drv else { return Ok(template.to_string()) };
        if !self.is_derivation(drv) {
            bail!("not a derivation's path in the store: {drv:?}");
        }
        Ok(template.replace(&self.installable(), &shell_quote(&format!("{drv}^out"))))
    }

    /// A derivation's path in this store: `<store>/<32 of nix's base-32>-<name>.drv`, nothing a shell reads.
    fn is_derivation(&self, path: &str) -> bool {
        let Some(rest) = path.strip_prefix(&format!("{}/", self.store_dir.display())) else { return false };
        let (hash, name) = rest.split_at(rest.len().min(32));
        hash.len() == 32
            && hash.bytes().all(|b| b.is_ascii_digit() || (b.is_ascii_lowercase() && !b"eotu".contains(&b)))
            && name.strip_prefix('-').and_then(|n| n.strip_suffix(".drv")).is_some_and(|n| {
                !n.is_empty() && n.len() <= 200 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-._?=".contains(&b))
            })
    }

    /// `rebuild`, or with `drv` (ADR-069) that derivation built where the command builds the commit's system.
    fn rebuild_as(&self, lock: &Lock, rev: &str, drv: Option<&str>) -> Result<()> {
        let mut cmd = self.with_derivation(&self.rebuild_cmd, drv)?.replace("{repo}", &self.repo.root().to_string_lossy());
        if cmd.contains("{flake}") {
            cmd = cmd.replace("{flake}", &shell_quote(&self.flake_at(rev)?));
        }
        // Run again only if Nix failed on its cache: the default command builds, then sets the profile and switches,
        // each only after the one before succeeded, so a build that failed so never switched.
        let out = self.run_again_if_cache_damaged("rebuild", || {
            let mut c = self.shell(lock, &cmd)?;
            c.stdout(Stdio::from(std::io::stderr().as_fd().try_clone_to_owned()?));
            Ok(c)
        })?;
        if !out.status.success() {
            match why_rebuild_failed(&String::from_utf8_lossy(&out.stderr)) {
                Some(why) => bail!("rebuild failed ({}): {why}", out.status),
                None => bail!("rebuild command failed ({}): {cmd}", out.status),
            }
        }
        Ok(())
    }

    /// The configuration to build: the config repo at commit `rev` (`{flake}`), not its working tree —
    /// so what is built is exactly a commit the ledger names, by construction rather than by "only
    /// the broker writes there" (KNOWN-GAPS 5; second audit, H4).
    fn flake_at(&self, rev: &str) -> Result<String> {
        let root = self.repo.root().to_string_lossy();
        // A URL is built from it: an absolute path of plain characters only, a full commit id.
        let plain = root.starts_with('/') && root.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c));
        if !plain {
            bail!("the config repo's path {root} is not an absolute path of plain characters (needed to build it by commit)");
        }
        if rev.len() != 40 || !rev.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            bail!("not a commit id to build: {rev:?}");
        }
        Ok(format!("git+file://{root}?rev={rev}"))
    }

    /// Run one of the configured commands with its placeholders replaced by shell-quoted values.
    fn run_command(&self, lock: &Lock, what: &str, template: &str, vars: &[(&str, &str)]) -> Result<()> {
        self.run_command_in(lock, what, template, vars, None)
    }

    /// The same with another PATH (the anchor system's, for its restore).
    fn run_command_in(&self, lock: &Lock, what: &str, template: &str, vars: &[(&str, &str)], path: Option<&str>) -> Result<()> {
        let cmd = fill(template, vars);
        let mut c = self.shell(lock, &cmd)?;
        if let Some(p) = path {
            c.env("PATH", p);
        }
        // stdout carries the broker's result (one JSON line with --json): the command's own output
        // (activation scripts print to stdout via systemd-run --pipe) goes to stderr.
        let status = c
            .stdout(Stdio::from(std::io::stderr().as_fd().try_clone_to_owned()?))
            .status()
            .with_context(|| format!("running {what}"))?;
        if !status.success() {
            bail!("{what} command failed ({status}): {cmd}");
        }
        Ok(())
    }

    /// The build command (`build_system`), returning what it prints on stdout: the system's path.
    fn run_command_output(&self, lock: &Lock, what: &str, template: &str, vars: &[(&str, &str)]) -> Result<String> {
        let cmd = fill(template, vars);
        let out = self.run_again_if_cache_damaged(what, || {
            let mut c = self.shell(lock, &cmd)?;
            c.stdout(Stdio::piped());
            Ok(c)
        })?;
        if !out.status.success() {
            bail!("{what} command failed ({}): {cmd}", out.status);
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Run a command; if it failed because Nix found one of its own caches damaged, remove them and run it once
    /// more (KNOWN-GAPS 6t). Nix writes those caches (the broker's HOME's `.cache/nix`) without waiting for the
    /// disk, so a power cut mid-build can leave one damaged, and every build after would fail on it. They are
    /// only caches: Nix makes them again. The store's own database is never touched.
    ///
    /// Not run again if it already changed the system (the running system or the system profile is another
    /// than before it ran): a command set by hand that switches before it builds would otherwise switch twice.
    /// The damaged cache is removed all the same, so that the next attempt starts clean, and the failure stands.
    fn run_again_if_cache_damaged(&self, what: &str, command: impl Fn() -> Result<Command>) -> Result<std::process::Output> {
        let cache = self.nix_cache.as_deref();
        let before = self.system_links();
        let (out, damaged) = watched(&mut command()?, cache).with_context(|| format!("running {what}"))?;
        let Some(cache) = cache.filter(|_| damaged && !out.status.success()) else { return Ok(out) };
        let again = may_run_again(&before, &self.system_links());
        let said = if again { "removing it and running" } else { "removing it, but not running" };
        eprintln!("torq-broker: Nix's cache {} is damaged (a power cut during a build can do that): {said} {what} again{}", cache.display(), if again { "" } else { " (it had already changed the system)" });
        fs::remove_dir_all(cache).with_context(|| format!("removing Nix's damaged cache {}", cache.display()))?;
        if !again {
            return Ok(out);
        }
        Ok(watched(&mut command()?, None).with_context(|| format!("running {what} again"))?.0)
    }

    /// Where the running system and the system profile point now: a command that switched has changed one.
    fn system_links(&self) -> (Option<PathBuf>, Option<PathBuf>) {
        (fs::read_link(&self.current_system).ok(), fs::read_link(&self.system_profile).ok())
    }

    /// `sh -c cmd` holding the broker lock through its stdin (see `Lock::for_child`).
    fn shell(&self, lock: &Lock, cmd: &str) -> Result<Command> {
        let mut c = config::command("sh");
        c.arg("-c").arg(cmd).stdin(lock.for_child()?);
        Ok(c)
    }

    /// Reset the config to `before` and rebuild it. A failed rebuild may already have activated
    /// the new system (switch-to-configuration exits non-zero when a unit fails), so resetting
    /// the repo alone would leave the running system out of step with it. Returns whether the
    /// restore rebuild succeeded.
    fn restore(&self, before: &str, lock: &Lock) -> Result<bool> {
        self.repo.hard_reset(before)?;
        Ok(self.rebuild(lock, before).is_ok())
    }

    fn failure_reason(what: &str, before: &str, restored: bool) -> String {
        if restored {
            format!("{what} failed; config reset to {before} and rebuilt")
        } else {
            format!("{what} failed; config reset to {before} but the restore rebuild ALSO failed — running system may not match the config")
        }
    }

    pub fn apply(&self, proposal_seq: u64, approved_by: &str, confirm_tainted: bool) -> Result<Entry> {
        self.apply_inner(proposal_seq, approved_by, confirm_tainted, None)
    }

    /// `commit confirmed`: apply, but activate the new system without making it the boot default,
    /// and roll it back unless `confirm` runs within `minutes`. The rollback is a transient timer
    /// running this broker's `expire-confirm`; a reboot rolls back by itself (the boot default is
    /// still the old system) and the boot-time check ledgers it.
    pub fn apply_confirmed(&self, proposal_seq: u64, approved_by: &str, confirm_tainted: bool, minutes: u32) -> Result<Entry> {
        if !(1..=MAX_CONFIRM_MINUTES).contains(&minutes) {
            bail!("commit confirmed takes 1 to {MAX_CONFIRM_MINUTES} minutes, not {minutes}");
        }
        self.apply_inner(proposal_seq, approved_by, confirm_tainted, Some(minutes))
    }

    /// `apply --ask` (ADR-069): apply proposal `proposal_seq` as `apply` does (with `confirm`: as a commit confirmed),
    /// but evaluate it once, as root, before it lands, and land it only if `ask`, shown what was found, says yes.
    /// Under the lock throughout: every check `apply` makes; the commit made as a git object off the branch
    /// (`refs/torq/prepared`); the new lock's inputs checked; one evaluation of that commit (`evaluate_cmd`), with
    /// the build's own URL; then the question. Yes: that commit lands and the derivation evaluated from it is what
    /// is built. No, no answer, or a configuration that does not evaluate: nothing lands, and the proposal is
    /// declined on the record, so no change is left waiting. What it ledgered: the change applied, or declined by
    /// the person's no; Err for anything else (refused, does not evaluate, no answer), declined all the same.
    pub fn apply_ask(&self, proposal_seq: u64, approved_by: &str, confirm_tainted: bool, confirm: Option<u32>, ask: &mut dyn FnMut(&serde_json::Value) -> Result<bool>) -> Result<Entry> {
        if !policy::user_name_ok(approved_by) {
            bail!("{approved_by:?} is not a person's name");
        }
        if let Some(minutes) = confirm.filter(|m| !(1..=MAX_CONFIRM_MINUTES).contains(m)) {
            bail!("commit confirmed takes 1 to {MAX_CONFIRM_MINUTES} minutes, not {minutes}");
        }
        if self.evaluate_cmd.is_empty() {
            bail!("this broker evaluates no change itself (its settings name no `evaluate`, or a configuration name it cannot use): apply it without --ask");
        }
        let lock = Lock::acquire(&self.state_dir)?;
        let v = self.vet_apply(&lock, proposal_seq, approved_by, confirm_tainted, confirm)?;
        // A no here declines the proposal; one a schedule is to apply is the schedule's (`commit at`), not asked.
        if at::pending(&self.ledger.read_all()?).iter().any(|s| s.proposal == proposal_seq) {
            bail!("refused: proposal #{proposal_seq} is scheduled to be applied: cancel that first, or apply it without --ask");
        }
        // One prepared commit for the machine: one a broker that died left is dropped first. Anything that fails from
        // here on declines the proposal, so that none is left waiting that nobody will be asked about again.
        let prepared = self.repo.drop_prepared().and_then(|()| self.repo.proposal_tree(&v.diff_file.0)).and_then(|tree| self.repo.prepare_commit(&tree, &v.before, &v.msg));
        let asked = prepared.and_then(|commit| Ok((self.evaluate_and_ask(&lock, &v, &commit, ask)?, commit)));
        let result = match asked {
            Ok((Asked::Yes(drv, ssh), commit)) => {
                // Checked again after the wait: a switch started outside the broker meanwhile, or a head moved by
                // hand, and nothing lands.
                let moved = if switch_running() {
                    Some(format!("a system switch ({SWITCH_UNIT}) started outside the broker while you read"))
                } else {
                    match self.repo.head() {
                        Ok(head) if head == v.before => None,
                        Ok(_) => Some("the configuration changed outside the broker while you read".to_string()),
                        Err(e) => Some(format!("the configuration could not be read ({e:#})")),
                    }
                };
                match moved {
                    None => {
                        let landed = self.land(&lock, v, approved_by, confirm, None, Some(&Prepared { commit: commit.clone(), drv }));
                        // SSH as that commit has it: the next commit's "before", not evaluated again (a cache: lost, it is).
                        if let (Ok(_), Some(ssh)) = (&landed, ssh) {
                            let _ = self.keep_ssh(&commit, &ssh);
                        }
                        landed
                    }
                    Some(why) => {
                        self.not_applied(&v.p, approved_by, &format!("not applied: {why}"))?;
                        Err(anyhow::anyhow!("refused: {why}; nothing was changed"))
                    }
                }
            }
            // The person's no, or torqcli's refusal of what was found (nobody could log in, say): one answer on the wire.
            Ok((Asked::No, _)) => self.not_applied(&v.p, approved_by, "not applied: declined once its evaluation was shown"),
            Ok((Asked::Refused(why), _)) => {
                self.not_applied(&v.p, approved_by, &format!("not applied: {why}"))?;
                Err(anyhow::anyhow!("{why}; nothing was changed"))
            }
            Err(e) => {
                let _ = self.not_applied(&v.p, approved_by, &format!("not applied: {e:#}"));
                Err(e)
            }
        };
        let _ = self.repo.drop_prepared();
        result
    }

    /// `apply --ask`'s evaluation of the prepared `commit`, and the question (ADR-069). Err: what kept it from being
    /// asked at all.
    fn evaluate_and_ask(&self, lock: &Lock, v: &ApplyVetted, commit: &str, ask: &mut dyn FnMut(&serde_json::Value) -> Result<bool>) -> Result<Asked> {
        // A change no module reads builds nothing, so nothing is evaluated: still asked, with nothing to show.
        if self.builds_nothing(&v.files, &v.before, commit) {
            return Ok(if ask(&json!({ "evaluated": false }))? { Asked::Yes(None, None) } else { Asked::No });
        }
        // What the new lock fetches is checked before root evaluates it (the review of ADR-069, 4).
        if v.files.iter().any(|f| f == "flake.lock") {
            if let Err(e) = self.check_inputs(&v.before, commit) {
                let why = format!("{e:#}");
                ask(&json!({ "evaluated": false, "refused": why }))?;
                return Ok(Asked::Refused(why));
            }
        }
        let out = self.evaluation(lock, commit, torq_wire::evaluate::EVALUATE_NIX)?;
        // What Nix said on its way (NixOS's warnings, or why it stopped), as torqcli reads it: the configuration's
        // own text, so only as much as the broker keeps, and as text.
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        if !out.status.success() {
            ask(&json!({ "evaluated": true, "ok": false, "code": out.status.code(), "stderr": said }))?;
            return Ok(Asked::Refused("the configuration does not evaluate".into()));
        }
        let found: serde_json::Value = serde_json::from_slice(&out.stdout).context("reading the evaluation's answer")?;
        if found.get("missing").is_some() {
            let why = format!("the config repo has no configuration named `{}`", self.config_name);
            ask(&json!({ "evaluated": true, "ok": false, "refused": why }))?;
            return Ok(Asked::Refused(why));
        }
        let drv = found["drv"].as_str().filter(|d| self.is_derivation(d)).context("the evaluation named no derivation")?.to_string();
        // SSH before the change, where it is on after it: who could log in until now, beside who will (torqcli says
        // when that changes). Kept from the last commit `apply --ask` landed, or evaluated here, before the question,
        // so the person's two minutes are theirs to read in.
        let before = match found["ssh"]["on"] == true {
            true => match self.ssh_before(lock, &v.before) {
                Ok(s) => Some(s),
                Err(e) => {
                    let why = format!("SSH as the configuration has it now could not be read: {e:#}");
                    ask(&json!({ "evaluated": true, "ok": false, "refused": why }))?;
                    return Ok(Asked::Refused(why));
                }
            },
            false => None,
        };
        let findings = json!({ "evaluated": true, "ok": true, "readsTree": found["readsTree"], "ssh": found["ssh"], "sshBefore": before, "stderr": said });
        Ok(if ask(&findings)? { Asked::Yes(Some(drv), Some(found["ssh"].clone())) } else { Asked::No })
    }

    /// One evaluation of the config repo at commit `rev` (`evaluate_cmd`, as the build names that commit): `what` of
    /// its configuration (torq-wire's `over_configurations`), its JSON on stdout.
    fn evaluation(&self, lock: &Lock, rev: &str, what: &str) -> Result<std::process::Output> {
        let flake = self.flake_at(rev)?;
        let apply = torq_wire::evaluate::over_configurations(&self.config_name, what);
        let cmd = fill(&self.evaluate_cmd, &[("flake", &flake), ("apply", &apply)]);
        self.run_again_if_cache_damaged("evaluation", || {
            let mut c = self.shell(lock, &cmd)?;
            c.stdout(Stdio::piped());
            Ok(c)
        })
    }

    /// SSH as commit `rev` has it: kept, if `apply --ask` landed that commit (`keep_ssh`), else evaluated.
    fn ssh_before(&self, lock: &Lock, rev: &str) -> Result<serde_json::Value> {
        let kept: Option<serde_json::Value> = fs::read(self.state_dir.join(SSH_KEPT)).ok().and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(k) = kept.filter(|k| k["commit"] == rev) {
            return Ok(k["ssh"].clone());
        }
        let out = self.evaluation(lock, rev, "ssh c")?;
        if !out.status.success() {
            bail!("{}", String::from_utf8_lossy(&out.stderr).lines().rev().find(|l| l.contains("error")).unwrap_or("it does not evaluate").chars().filter(|c| !c.is_control()).take(300).collect::<String>());
        }
        let ssh: serde_json::Value = serde_json::from_slice(&out.stdout).context("reading the evaluation's answer")?;
        if ssh.get("missing").is_some() {
            bail!("the config repo has no configuration named `{}`", self.config_name);
        }
        let _ = self.keep_ssh(rev, &ssh);
        Ok(ssh)
    }

    /// SSH as commit `rev` has it, kept beside the ledger for the next commit's "before" (only HEAD's is ever wanted).
    fn keep_ssh(&self, rev: &str, ssh: &serde_json::Value) -> Result<()> {
        remote::write_atomic(&self.state_dir, SSH_KEPT, json!({ "commit": rev, "ssh": ssh }).to_string().as_bytes())
    }

    /// A proposal `apply --ask` did not land, declined on the record by the broker, with why: no change is left
    /// waiting that the person did not want (ADR-069).
    fn not_applied(&self, p: &Entry, by: &str, why: &str) -> Result<Entry> {
        self.ledger.append(NewEntry {
            actor: "broker".into(),
            approved_by: Some(by.into()),
            kind: "declined".into(),
            tier: p.body.tier.clone(),
            tainted: false,
            reason: why.chars().filter(|c| !c.is_control()).take(300).collect(),
            data: json!({ "proposal": p.body.seq, "files": p.body.data["files"], "asked": true }),
        })
    }

    /// While a `commit confirmed` waits, nothing else may change the machine: the rollback goes
    /// back to the configuration before it, and would silently take later changes with it.
    fn refuse_if_confirm_pending(&self) -> Result<()> {
        if let Some(pc) = pending_confirm(&self.ledger.read_all()?) {
            bail!(
                "refused: change #{} (commit confirmed) is waiting for confirmation until {}: \
                 `torq-broker confirm` keeps it, `torq-broker expire-confirm` rolls it back now",
                pc.applied, pc.deadline
            );
        }
        Ok(())
    }

    fn apply_inner(&self, proposal_seq: u64, approved_by: &str, confirm_tainted: bool, confirm: Option<u32>) -> Result<Entry> {
        if !policy::user_name_ok(approved_by) {
            bail!("{approved_by:?} is not a person's name");
        }
        let lock = Lock::acquire(&self.state_dir)?;
        self.apply_locked(&lock, proposal_seq, approved_by, confirm_tainted, confirm, None)
    }

    /// Apply under a lock already held; `scheduled`: what applies it with no person there — the `commit
    /// at` schedule this is the run of (at.rs).
    fn apply_locked(&self, lock: &Lock, proposal_seq: u64, approved_by: &str, confirm_tainted: bool, confirm: Option<u32>, scheduled: Option<u64>) -> Result<Entry> {
        let v = self.vet_apply(lock, proposal_seq, approved_by, confirm_tainted, confirm)?;
        self.land(lock, v, approved_by, confirm, scheduled, None)
    }

    /// Everything `apply` checks before it changes anything: none of it evaluates the configuration. What
    /// it found is what `land` commits; `apply --ask` (ADR-069) evaluates in between.
    fn vet_apply(&self, lock: &Lock, proposal_seq: u64, approved_by: &str, confirm_tainted: bool, confirm: Option<u32>) -> Result<ApplyVetted> {
        self.reconcile_locked(lock, approved_by)?;
        // A commit an `apply --ask` prepared and a broker that died left behind: nothing lands from it (ADR-069).
        self.repo.drop_prepared()?;
        self.refuse_unledgered_head()?;
        // An outside `nixos-rebuild` switching now would interleave with this one, and the system
        // recorded after it might be that one's (as repair and reconcile check; audit of 2026-10-31).
        if switch_running() {
            bail!("refused: a system switch ({SWITCH_UNIT}) is running outside the broker; wait for it to finish, then retry");
        }
        self.refuse_if_confirm_pending()?;
        // The rollback of an unconfirmed commit — and a reboot — go back to the running system, which
        // must therefore be the boot default too (that also keeps it from garbage collection).
        let anchor_system = match confirm {
            None => None,
            Some(_) => {
                let running = self.running_system().context("commit confirmed: cannot tell which system is running")?;
                // Known, not assumed: an unreadable profile could not prove a reboot rolls back (audit).
                match self.next_boot() {
                    Some(next) if next == running => {}
                    Some(next) => bail!(
                        "commit confirmed: the next boot would start {next}, not the running system {running}, \
                         so a reboot would not roll back to it; `torq-broker repair` first"
                    ),
                    None => bail!(
                        "commit confirmed: cannot tell what the next boot starts ({}), so not that a reboot \
                         would roll back; a plain commit still works",
                        self.system_profile.display()
                    ),
                }
                // Without it, the boot-time check could not tell a restart from the switch that adds it.
                if self.boot_id().is_none() {
                    bail!("commit confirmed: cannot read the boot ID ({})", self.boot_id_file.display());
                }
                Some(running)
            }
        };
        let p = self.ledger.get(proposal_seq)?;
        if p.body.kind != "proposal" {
            bail!("entry {proposal_seq} is a '{}', not a proposal", p.body.kind);
        }
        if self.find_child("applied", "proposal", proposal_seq)?.is_some() {
            bail!("proposal {proposal_seq} was already applied");
        }
        // Declined by a person (ADR-051, amended): never applied, by any path — a person's apply, a
        // commit confirmed, or a scheduled commit's run.
        if let Some(d) = self.find_child("declined", "proposal", proposal_seq)? {
            bail!("refused: proposal {proposal_seq} was declined by {} (#{}): it is never applied; propose it again", d.body.approved_by.as_deref().unwrap_or("a person"), d.body.seq);
        }
        if read_first(&p) && !confirm_tainted {
            bail!(
                "proposal {proposal_seq} is an agent's, or was made from untrusted text: it is applied only by \
                 someone who has read it and says so (--confirm-tainted; torqcli's `request system apply \
                 {proposal_seq}` shows it and asks)"
            );
        }
        let diff = self.proposal_text(&p, "diff")?;

        // Re-validate against the current repo state (it may have changed since proposing).
        // Gone however this ends (the review of 0.2.1, L1).
        let diff_file = DropFile(self.state_dir.join(format!("proposal-{proposal_seq}.diff")));
        let tmp = &diff_file.0;
        fs::write(tmp, &diff)?;
        // Moved on from its base (a desktop saved meanwhile, say): applied only if it does exactly what
        // was shown (ADR-053); then its files, tier and the agent's list are judged again below, as always.
        let rechecked_on = self.recheck_on_head(&p, tmp)?;
        let files = self.repo.diff_files(&tmp)?;
        let standing = self.check_user_data(&tmp, &files)?;
        let tier = policy::tier_for_paths(&files);
        let actor = if p.body.actor == "agent" { Actor::Agent } else { Actor::User };
        policy::check_allowed(tier)?;
        policy::check_personal(files.iter().map(String::as_str), approved_by)?;
        // What was judged is what is applied. The gate decided on the proposal's tier and files, as they
        // were on the commit it was made on, and a diff means what it does at HEAD: nothing there can be
        // something here (the audit of M3, H1). Refused, never judged again: a proposal is to be made anew.
        let said: std::collections::BTreeSet<&str> = p.body.data["files"].as_array().into_iter().flatten().filter_map(|f| f.as_str()).collect();
        let does: std::collections::BTreeSet<&str> = files.iter().map(String::as_str).collect();
        let stood: Vec<String> = p.body.data["standing"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect();
        // And what the gate asked a password for: a rule made `without-asking` here that the proposal was not
        // judged to make is one no password was asked for.
        if said != does || p.body.tier != tier.to_string() || stood != standing {
            let _ = fs::remove_file(&tmp);
            let why = format!("proposal {proposal_seq} no longer does what it was judged on: it said {} ({}), and would now change {} ({tier}); propose it again", said.into_iter().collect::<Vec<_>>().join(" "), p.body.tier, does.into_iter().collect::<Vec<_>>().join(" "));
            // Once each: a person repeating this adds nothing to the record. (A scheduled run's own refusal
            // of the same proposal, at.rs, is not this one.)
            if !self.ledger.read_all()?.iter().any(|e| e.body.kind == "apply_refused" && e.body.data["proposal"] == json!(proposal_seq) && e.body.data.get("scheduled").is_none()) {
                self.ledger.append(NewEntry {
                    actor: "broker".into(),
                    approved_by: Some(approved_by.into()),
                    kind: "apply_refused".into(),
                    tier: Tier::System.to_string(),
                    tainted: false,
                    reason: why.chars().filter(|c| !c.is_control()).take(300).collect(),
                    data: json!({ "proposal": proposal_seq }),
                })?;
            }
            bail!("refused: {why}");
        }
        // The agent's list as it is now, not as it was when it proposed: the limits may have been
        // narrowed since (the audit of ADR-041).
        if actor == Actor::Agent {
            // Judged as the agent that proposed it (ADR-051 3): one the map no longer names, refused.
            let by = p.body.data["agent"].as_str().unwrap_or_default();
            match self.agent_check(by, &tmp, &files)? {
                Err(why) => bail!("refused: the agent's limits no longer allow this — {why}"),
                // What could lose the network or the screen rolls itself back unless a person, still
                // reaching the machine, confirms it (ADR-042, 6).
                Ok(cuts) if !cuts.is_empty() && confirm.is_none() => bail!(
                    "refused: proposal {proposal_seq} could lose the network or the screen ({}): it is applied as a commit confirmed (apply --confirm <minutes>), which rolls itself back unless you confirm it",
                    cuts.join(", ")
                ),
                Ok(_) => {}
            }
        }

        let next_seq = self.ledger.read_all()?.len() as u64 + 1;
        let msg = format!(
            "{}\n\nActor: {}\nApproved-By: {approved_by}\nTier: {tier}\nProposal: {proposal_seq}\nLedger-Entry: {next_seq}",
            p.body.reason, p.body.actor
        );
        let before = self.repo.head()?;
        self.repo.ensure_clean()?; // before recording anything: a failed commit is undone by a reset
        Ok(ApplyVetted { p, files, tier, rechecked_on, anchor_system, msg, before, next_seq, diff_file })
    }

    /// Commit what `vet_apply` found, build it and switch to it, and ledger it. `prepared` (`apply --ask`,
    /// ADR-069): the commit was made already, as a git object off the branch, and root evaluated it; the
    /// branch moves to it and its derivation is built, so it is not evaluated again.
    fn land(&self, lock: &Lock, v: ApplyVetted, approved_by: &str, confirm: Option<u32>, scheduled: Option<u64>, prepared: Option<&Prepared>) -> Result<Entry> {
        let ApplyVetted { p, files, tier, rechecked_on, anchor_system, msg, before, next_seq, diff_file } = v;
        let proposal_seq = p.body.seq;
        let tmp = &diff_file.0;
        let mut pending = Pending {
            version: PENDING_VERSION,
            op: "apply".into(),
            target: proposal_seq,
            before: before.clone(),
            ledger_len: (next_seq - 1) as usize,
            commit: None,
            approved_by: approved_by.into(),
            tier: tier.to_string(),
            tainted: p.body.tainted,
            anchor_system: anchor_system.clone(),
            attempts: 0,
        };
        self.write_pending(&pending)?;
        let landed = match prepared {
            None => self.repo.apply_and_commit(tmp, &msg),
            // The commit root evaluated, and nothing else: the branch moves to it.
            Some(pr) => self.repo.fast_forward(&pr.commit).and_then(|head| {
                if head != pr.commit {
                    bail!("the branch is at {head}, not at the prepared commit {}", pr.commit);
                }
                Ok(head)
            }),
        };
        let commit = self.undo_failed_commit(&pending, landed)?;
        let _ = fs::remove_file(tmp);
        // The system to build: the derivation root evaluated from exactly this commit, while it is still in the
        // store; else the commit's flake, as `apply` builds it.
        // The derivation evaluated from this very commit, still in the store, where the command builds the commit's
        // system by its installable (a command of its own, a test's, builds what it builds: then nothing is said of one).
        let builds = if confirm.is_some() { &self.build_cmd } else { &self.rebuild_cmd };
        let drv = prepared.filter(|pr| pr.commit == commit).and_then(|pr| pr.drv.as_deref()).filter(|d| Path::new(d).exists() && builds.contains(&self.installable()));
        pending.commit = Some(commit.clone());
        let snapshot = self.take_snapshot(&lock, &tier.to_string());
        self.write_pending(&pending)?;

        // Plain: rebuild and switch. Confirmed: build, schedule the rollback, and only then activate
        // (without touching the boot default) — so no moment has the new system running without a
        // timer to undo it. A failure in any step goes straight back to the anchor, not a rebuild;
        // a broker killed in any step is reconciled the same way (`pending.anchor_system`), by the
        // next operation or by the timer.
        // This attempt's own, in milliseconds: never a ledger number, which `torq break-glass` could take
        // while the build runs, and never an earlier attempt's, whose timer may still be waiting.
        let timer = chrono::Utc::now().timestamp_millis().unsigned_abs();
        // What the lock builds, checked before anything builds it (A2): refused, as a failed build is.
        let checked = if files.iter().any(|f| f == "flake.lock") { self.check_inputs(&before, &commit) } else { Ok(()) };
        let activated = match (confirm, &anchor_system) {
            _ if checked.is_err() => Err((checked.unwrap_err(), None)),
            (Some(minutes), Some(anchor)) => self
                .build_system_as(&lock, &commit, drv)
                .and_then(|system| {
                    let deadline = self.schedule_rollback(&lock, timer, minutes)?;
                    self.run_command(&lock, "activation", &self.activate_cmd, &[("system", &system)])?;
                    if self.running_system().as_deref() != Some(system.as_str()) {
                        bail!("activation finished, but the running system is not {system}");
                    }
                    Ok(deadline)
                })
                .map(|deadline| Some(json!({
                    "timer": timer,
                    "minutes": minutes,
                    "deadline": deadline,
                    "anchor_commit": before,
                    "anchor_system": anchor,
                    "boot_id": self.boot_id(),
                })))
                .map_err(|e| (e, Some(anchor))),
            // Nothing to build: the system running is the one this commit describes (its other files unchanged).
            (None, _) if self.builds_nothing(&files, &before, &commit) => Ok(None),
            _ => self.rebuild_as(&lock, &commit, drv).map(|()| None).map_err(|e| (e, None)),
        };
        let confirm_record = match activated {
            Ok(c) => c,
            Err((e, anchor)) => {
                let restored = match anchor {
                    Some(system) => self.restore_anchor(&lock, &before, system)?,
                    None => self.restore(&before, &lock)?,
                };
                self.ledger.append(NewEntry {
                    actor: "broker".into(),
                    approved_by: Some(approved_by.into()),
                    kind: "apply_failed".into(),
                    tier: tier.to_string(),
                    tainted: p.body.tainted,
                    reason: Self::failure_reason(if anchor.is_some() { "Commit confirmed" } else { "Rebuild" }, &before, restored),
                    data: self.with_system(at::note(with_snapshot(json!({ "proposal": proposal_seq, "error": e.to_string(), "restored": restored }), &snapshot), scheduled)),
                })?;
                self.clear_pending()?;
                self.drop_build_link();
                let what = if anchor.is_some() { "commit confirmed failed" } else { "the rebuild failed" };
                return Err(e.context(format!("apply undone because {what}")));
            }
        };

        let mut data = at::note(with_snapshot(json!({ "proposal": proposal_seq, "commit": commit, "files": files }), &snapshot), scheduled);
        // What was built, where `apply --ask` evaluated it (ADR-069): the derivation, not the flake evaluated again.
        if let Some(d) = drv {
            data["derivation"] = d.into();
        }
        if let Some(c) = confirm_record {
            data["confirm"] = c;
        }
        // The history says it landed on a configuration other than the one it was prepared on (ADR-053).
        if let Some(head) = rechecked_on {
            data["rechecked_on"] = head.into();
        }
        let e = self.ledger.append(NewEntry {
            actor: p.body.actor.clone(),
            approved_by: Some(approved_by.into()),
            kind: "applied".into(),
            tier: tier.to_string(),
            tainted: p.body.tainted,
            reason: p.body.reason.clone(),
            data: self.with_system(data),
        })?;
        self.clear_pending()?;
        Ok(e)
    }

    /// Build the committed config without activating it; returns the system's store path (the last
    /// line the build command prints). It stays a GC root (`state/confirm-system`) until the change
    /// settles: a garbage collection between build and activation must not delete it.
    fn build_system(&self, lock: &Lock, rev: &str) -> Result<String> {
        self.build_system_as(lock, rev, None)
    }

    /// `build_system`, or with `drv` (ADR-069) that derivation built where the command builds the commit's system.
    fn build_system_as(&self, lock: &Lock, rev: &str, drv: Option<&str>) -> Result<String> {
        let link = self.build_link();
        let template = self.with_derivation(&self.build_cmd, drv)?;
        let flake = if template.contains("{flake}") { self.flake_at(rev)? } else { String::new() };
        let vars = [("repo", &*self.repo.root().to_string_lossy()), ("flake", flake.as_str()), ("link", &*link.to_string_lossy())];
        let out = self.run_command_output(lock, "build", &template, &vars)?;
        let system = out.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_string();
        if !system.starts_with('/') {
            bail!("the build printed no system path (got {:?})", out.trim());
        }
        Ok(system)
    }

    fn build_link(&self) -> PathBuf {
        self.state_dir.join("confirm-system")
    }

    /// The change settled (confirmed, rolled back, or failed): its build no longer needs a root of
    /// its own (a confirmed one is the boot default now).
    fn drop_build_link(&self) {
        let _ = fs::remove_file(self.build_link());
    }

    /// Start the timer that rolls back this attempt's change after `minutes`; returns the deadline.
    /// `timer` is what it will name: the `timer` of the `confirm` record.
    /// It runs this broker by its own path (`exe`), so the rollback does not depend on the system
    /// being rolled back. If this broker dies before the change is ledgered, the timer's run reconciles
    /// the interrupted apply (`pending.anchor_system`): the anchor is restored all the same.
    fn schedule_rollback(&self, lock: &Lock, timer: u64, minutes: u32) -> Result<String> {
        let deadline = chrono::Utc::now() + chrono::Duration::minutes(minutes.into());
        self.run_command(
            lock,
            "rollback timer",
            &self.schedule_cmd,
            &[
                ("seq", &timer.to_string()),
                ("seconds", &(u64::from(minutes) * 60).to_string()),
                ("deadline", &deadline.format("%Y-%m-%d %H:%M:%S UTC").to_string()),
                ("broker", &self.exe.to_string_lossy()),
            ],
        )?;
        Ok(deadline.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
    }

    /// Go back to `commit` and the already-built `system` without rebuilding: reset the config,
    /// activate the system unless it is already running, and make it the boot default if something
    /// moved that. Success is what the machine ended up as — running `system`, with it as the boot
    /// default — not the commands' exit codes (switch-to-configuration exits non-zero when any unit
    /// fails to start, after switching). On a real machine the commands and PATH are the anchor
    /// system's own (`anchor_settings`): the change being undone may have broken this system's.
    fn restore_anchor(&self, lock: &Lock, commit: &str, system: &str) -> Result<bool> {
        self.repo.hard_reset(commit)?;
        let (activate, boot, path) = self.restore_commands(system);
        let path = path.as_deref();
        if self.running_system().as_deref() != Some(system) {
            let _ = self.run_command_in(lock, "activation", &activate, &[("system", system)], path);
        }
        if self.next_boot().as_deref() != Some(system) {
            let profile = self.system_profile.to_string_lossy();
            let _ = self.run_command_in(lock, "boot default", &boot, &[("system", system), ("profile", &profile)], path);
        }
        // Restored only if both are known to be it: an unreadable profile is not "restored" (audit).
        Ok(self.running_system().as_deref() == Some(system) && self.next_boot().as_deref() == Some(system))
    }

    /// The activate and boot commands, and the PATH, to restore `system` with.
    fn restore_commands(&self, system: &str) -> (String, String, Option<String>) {
        if self.anchor_settings {
            let file = Path::new(system).join("etc/torq/broker.json");
            match config::Settings::read(&file, true) {
                Ok(Some(s)) => return (s.activate, s.boot, Some(s.path)),
                Ok(None) => eprintln!("note: {} is missing; restoring with this system's commands", file.display()),
                Err(e) => eprintln!("note: {e:#}; restoring with this system's commands"),
            }
        }
        (self.activate_cmd.clone(), self.boot_cmd.clone(), None)
    }

    /// Keep the commit confirmed that is waiting: make the system it activated the boot default and
    /// ledger `confirmed`. Accepted until its rollback has started (the rollback takes the lock),
    /// not by the clock. It must be the running system: after a reboot or a switch elsewhere there
    /// is nothing to keep.
    pub fn confirm(&self, by: &str) -> Result<Entry> {
        let lock = Lock::acquire(&self.state_dir)?;
        self.reconcile_locked(&lock, by)?;
        let Some(pc) = pending_confirm(&self.ledger.read_all()?) else {
            bail!("nothing is waiting for confirmation");
        };
        // Only the one who made it keeps it: someone else must not decide a change is fine before
        // its author has checked it. (Who is calling is still the caller's word: KNOWN-GAPS #4.)
        if pc.approved_by.as_deref().is_some_and(|who| who != by) {
            bail!(
                "change #{} is waiting for {} to confirm it; it rolls back at {} unless they do",
                pc.applied,
                pc.approved_by.as_deref().unwrap_or("?"),
                pc.deadline
            );
        }
        if pc.boot_id.is_some() && pc.boot_id != self.boot_id() {
            bail!("change #{} cannot be confirmed: the machine has restarted since it was applied; it will be rolled back", pc.applied);
        }
        let running = self.running_system();
        let Some(system) = pc.system.clone().filter(|s| running.as_ref() == Some(s)) else {
            bail!(
                "change #{} cannot be confirmed: the running system is {}, not the one it activated ({}); \
                 it will be rolled back",
                pc.applied,
                running.as_deref().unwrap_or("(unknown)"),
                pc.system.as_deref().unwrap_or("(unknown)")
            );
        };
        self.run_command(&lock, "boot default", &self.boot_cmd, &[("system", &system), ("profile", &self.system_profile.to_string_lossy())])
            .with_context(|| format!("change #{} is still unconfirmed and will be rolled back at {}", pc.applied, pc.deadline))?;
        self.ledger.append(NewEntry {
            actor: "user".into(),
            approved_by: Some(by.into()),
            kind: "confirmed".into(),
            tier: pc.tier.clone(),
            tainted: false,
            reason: format!("Confirmed: {}", pc.reason),
            data: self.with_system(json!({ "applied": pc.applied })),
        })
        .inspect(|_| self.drop_build_link())
    }

    /// Roll back the commit confirmed that is waiting (`seq`, if given, must be it): what its timer
    /// runs at the deadline, the boot-time check after a reboot (`by_reboot`), or a person who
    /// wants it gone now. Nothing waiting is not an error: a confirmed commit's timer still fires.
    pub fn expire_confirm(&self, seq: Option<u64>, by_reboot: bool) -> Result<Option<Entry>> {
        let lock = Lock::acquire(&self.state_dir)?;
        if let Some(e) = self.reconcile_locked(&lock, "broker")? {
            if e.body.kind == "rolled_back" {
                return Ok(Some(e)); // it was this, interrupted: now finished
            }
        }
        self.expire_locked(&lock, seq, by_reboot, None)
    }

    /// Idempotent, so an interrupted rollback is finished by running it again (`resumed`).
    fn expire_locked(&self, lock: &Lock, seq: Option<u64>, by_reboot: bool, resumed: Option<Pending>) -> Result<Option<Entry>> {
        let entries = self.ledger.read_all()?;
        let pc = pending_confirm(&entries).filter(|pc| seq.is_none_or(|s| s == pc.applied || Some(s) == pc.timer));
        // "By reboot" only after one: the boot-time unit also starts on the switch that first adds it.
        let pc = pc.filter(|pc| !by_reboot || pc.boot_id.is_none() || pc.boot_id != self.boot_id());
        let Some(pc) = pc else {
            if resumed.is_some() {
                self.clear_pending()?;
            }
            return Ok(None);
        };
        self.ledger.verify().context("cannot roll back on a broken ledger")?;
        // A manual nixos-rebuild does not take the broker lock. Failing makes the timer retry.
        if switch_running() {
            bail!("a system switch ({SWITCH_UNIT}) is still running; the rollback waits for it");
        }
        let head = self.repo.head()?;
        let (running_before, next_before) = (self.running_system(), self.next_boot());
        let mut p = match resumed {
            Some(p) => p,
            None => Pending {
                version: PENDING_VERSION,
                op: "expire".into(),
                target: pc.applied,
                before: head.clone(),
                ledger_len: entries.len(),
                commit: None,
                approved_by: "broker".into(),
                tier: pc.tier.clone(),
                tainted: false,
                anchor_system: Some(pc.anchor_system.clone()),
                attempts: 0,
            },
        };
        // What the reset discards is kept (refs/torq/discarded/): the unconfirmed commit, and anything
        // changed behind the broker's back since.
        if head != pc.anchor_commit {
            p.commit = Some(head.clone());
            self.repo.keep(&head)?;
        }
        self.write_pending(&p)?;
        let uncommitted = self.repo.snapshot_dirty()?;
        if let Some(s) = &uncommitted {
            self.repo.keep(s)?;
        }
        // Not done until the machine is back: the operation stays pending (and the change unsettled),
        // so the timer's retries, the next operation, or the next boot finish it. But not for ever:
        // while it is pending every other operation stops on it. After MAX_ROLLBACK_ATTEMPTS it is
        // ledgered as not restored and settled; `status` reports it, `repair` (or a reboot) fixes it.
        let restored = self.restore_anchor(lock, &pc.anchor_commit, &pc.anchor_system)?;
        if !restored {
            p.attempts += 1;
            let found = format!(
                "running {}, next boot {}; want {}",
                self.running_system().as_deref().unwrap_or("?"),
                self.next_boot().as_deref().unwrap_or("?"),
                pc.anchor_system
            );
            if p.attempts < MAX_ROLLBACK_ATTEMPTS {
                self.write_pending(&p)?;
                bail!(
                    "the rollback of change #{} did not take ({found}); attempt {} of {MAX_ROLLBACK_ATTEMPTS}, it \
                     is retried — a reboot also rolls it back",
                    pc.applied, p.attempts
                );
            }
        }
        // Whatever ran it (a timer retry or reconcile can run after a restart too), a new boot ID
        // means the machine restarted while the change waited.
        let by_reboot = by_reboot || (pc.boot_id.is_some() && pc.boot_id != self.boot_id());
        let why = if by_reboot { "the machine restarted before it was confirmed" } else { "it was not confirmed in time" };
        let e = self.ledger.append(NewEntry {
            actor: "broker".into(),
            approved_by: None,
            kind: "rolled_back".into(),
            tier: pc.tier.clone(),
            tainted: false,
            reason: if restored {
                format!("Change #{} rolled back: {why}", pc.applied)
            } else {
                format!(
                    "Change #{} rolled back ({why}), but after {} attempts the old system is still not running \
                     and the boot default: reboot, or `torq-broker repair`",
                    pc.applied, p.attempts
                )
            },
            data: self.with_system(json!({
                "applied": pc.applied,
                "unconfirmed": true,
                "by_reboot": by_reboot,
                "commit": pc.anchor_commit,
                "discarded_commit": p.commit,
                "discarded_uncommitted": uncommitted,
                "restored": restored,
                "attempts": p.attempts,
                "found": { "running_system": running_before, "next_boot": next_before },
            })),
        })?;
        self.clear_pending()?;
        self.drop_build_link();
        if !restored {
            bail!("{} (recorded as #{})", e.body.reason, e.body.seq);
        }
        Ok(Some(e))
    }

    /// Undo one applied change by a new commit that reverts it. (Not `rollback`: that word is kept
    /// for loading a whole earlier configuration, and for an unconfirmed `commit confirmed`.)
    pub fn revert(&self, applied_seq: u64, approved_by: &str) -> Result<Entry> {
        if !policy::user_name_ok(approved_by) {
            bail!("{approved_by:?} is not a person's name");
        }
        let lock = Lock::acquire(&self.state_dir)?;
        self.reconcile_locked(&lock, approved_by)?;
        self.refuse_unledgered_head()?;
        // An outside `nixos-rebuild` switching now would interleave with this one, and the system
        // recorded after it might be that one's (as repair and reconcile check; audit of 2026-10-31).
        if switch_running() {
            bail!("refused: a system switch ({SWITCH_UNIT}) is running outside the broker; wait for it to finish, then retry");
        }
        self.refuse_if_confirm_pending()?;
        let a = self.ledger.get(applied_seq)?;
        if a.body.kind != "applied" {
            bail!("entry {applied_seq} is a '{}', not an applied change", a.body.kind);
        }
        if self.find_child("reverted", "applied", applied_seq)?.is_some() {
            bail!("change {applied_seq} was already reverted");
        }
        policy::check_personal(a.body.data["files"].as_array().into_iter().flatten().filter_map(|f| f.as_str()), approved_by)?;
        let commit = a.body.data["commit"].as_str().context("applied entry has no commit")?.to_string();
        let next_seq = self.ledger.read_all()?.len() as u64 + 1;
        let msg = format!(
            "Undo: {}\n\nReverts: {commit}\nApproved-By: {approved_by}\nLedger-Entry: {next_seq}",
            a.body.reason
        );
        let before = self.repo.head()?;
        self.repo.ensure_clean()?; // before recording anything: a failed commit is undone by a reset
        let mut pending = Pending {
            version: PENDING_VERSION,
            op: "revert".into(),
            target: applied_seq,
            before: before.clone(),
            ledger_len: (next_seq - 1) as usize,
            commit: None,
            approved_by: approved_by.into(),
            tier: a.body.tier.clone(),
            tainted: false,
            anchor_system: None,
            attempts: 0,
        };
        self.write_pending(&pending)?;
        let files: Vec<String> = a.body.data["files"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(String::from)).collect();
        // What the undo leaves must be what a change could: a person's file of the shape it takes now (a desktop
        // saved by an older TorqOS, with another program's settings, is not put back). Refused before anything is
        // recorded, the commit kept for the audit and reset, as a commit that failed.
        // Two cases, each said with what to do: the file is already one TorqOS no longer takes (a desktop an earlier
        // TorqOS saved, with another program's settings, not yet saved again), or the undo would make it one.
        let already = self.check_user_data_at_head(&files).is_err();
        // And never a `without-asking` that is not there now. An undo of a person's own change asks no password,
        // and that word is set only with one. Judged by what the undo leaves against what is there now, not by the
        // change undone: a change that only moved the word has it on both its sides.
        let standing = || -> Result<()> {
            for f in files.iter().filter(|f| f.rsplit('/').next() == Some(torq_wire::secrets::PERSON_RULES)) {
                let at = |rev: &str| -> Result<Option<Vec<u8>>> { Ok(self.repo.file_at(rev, f, torq_wire::secrets::MAX_FILE)?.map(|x| x.content)) };
                if let Some(n) = torq_wire::secrets::standing_added(at(&before)?.as_deref(), at("HEAD")?.as_deref()).first() {
                    // Whose rules they are: the person the file's folder names (users/<person>/secrets.json).
                    let whose = f.strip_prefix("users/").and_then(|r| r.split_once('/')).map_or("<you>", |(person, _)| person);
                    bail!(
                        "refused: undoing change {applied_seq} would once more let {whose}'s agent use the secret {n} without asking, and an \
                         undo asks for no password. If that is wanted, {whose} sets it anew, which asks their password: \
                         request system secret approve {n} without-asking user {whose}"
                    );
                }
            }
            Ok(())
        };
        let checked = |c: String| match self.check_user_data_at_head(&files).and_then(|()| standing()) {
            Ok(()) => Ok(c),
            Err(e) if already => Err(e.context(
                "refused: this undo leaves a file of yours that TorqOS no longer takes as it is (a desktop saved by an earlier \
                 TorqOS still holds other programs' settings): `request system desktop save` first, which takes them out, then undo",
            )),
            Err(e) => Err(e.context(
                "refused: this undo would put back what TorqOS no longer takes (another program's settings, in a desktop): \
                 the change it undoes took them out, and they may not come back",
            )),
        };
        let new_commit = self.undo_failed_commit(&pending, self.repo.revert_and_commit(&commit, &msg).and_then(checked))?;
        pending.commit = Some(new_commit.clone());
        let snapshot = self.take_snapshot(&lock, &a.body.tier);
        self.write_pending(&pending)?;
        let rebuilt = if self.builds_nothing(&files, &before, &new_commit) { Ok(()) } else { self.rebuild(&lock, &new_commit) };
        if let Err(e) = rebuilt {
            let restored = self.restore(&before, &lock)?;
            self.ledger.append(NewEntry {
                actor: "broker".into(),
                approved_by: Some(approved_by.into()),
                kind: "revert_failed".into(),
                tier: a.body.tier.clone(),
                tainted: false,
                reason: Self::failure_reason("Revert rebuild", &before, restored),
                data: self.with_system(with_snapshot(json!({ "applied": applied_seq, "error": e.to_string(), "restored": restored }), &snapshot)),
            })?;
            self.clear_pending()?;
            return Err(e.context("revert aborted because the rebuild failed"));
        }
        let data = with_snapshot(json!({ "applied": applied_seq, "reverted_commit": commit, "commit": new_commit }), &snapshot);
        let e = self.ledger.append(NewEntry {
            actor: "user".into(),
            approved_by: Some(approved_by.into()),
            kind: "reverted".into(),
            tier: a.body.tier.clone(),
            tainted: false,
            reason: format!("Undo: {}", a.body.reason),
            data: self.with_system(data),
        })?;
        self.clear_pending()?;
        Ok(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A rebuild that failed says why, in words a person can read (KNOWN-GAPS 6zzzk): what rogertorq printed on
    /// 2026-12-22 and 2026-12-23, when it said only the command, cut short.
    #[test]
    fn a_failed_rebuild_says_why() {
        let switch = "activating the configuration...\nsetting up /etc...\nreloading user units for cwdavis...\nwarning: the following units failed: github-runner-netstacks-enterprise.service\n\n× github-runner-netstacks-enterprise.service - GitHub Actions runner\n";
        assert_eq!(why_rebuild_failed(switch).as_deref(), Some("these services failed to start in the new system: github-runner-netstacks-enterprise.service"));
        let build = "building '/nix/store/zkl0cvrcah3vkvyymg67s8zf5pscxvg7-claude-code-2.1.316.drv'...\nerror: Cannot build '/nix/store/zkl0cvrcah3vkvyymg67s8zf5pscxvg7-claude-code-2.1.316.drv'.\n       Reason: builder failed with exit code 1.\n       Output paths:\n         /nix/store/p7dqdxyid6r7q0vhh42bz2sgvabcfc6d-claude-code-2.1.316\n       Last 3 log lines:\n       > Running phase: installPhase\n       > zstd: /nix/store/6qkhv94ycfvw4lqm98znkng5anhxw26g-claude: unsupported format\n       >\n       For full logs, run:\n         nix log /nix/store/zkl0cvrcah3vkvyymg67s8zf5pscxvg7-claude-code-2.1.316.drv\nerror: Cannot build '/nix/store/0ngam2mcfz3439ddkiagc0lgq6x5h9nm-nixos-system-rogertorq.drv'.\n       Reason: 1 dependency failed.\n";
        assert_eq!(
            why_rebuild_failed(build).as_deref(),
            Some("error: Cannot build 'claude-code-2.1.316.drv'. Reason: builder failed with exit code 1. Its last line: zstd: claude: unsupported format")
        );
        // Older Nix's words, and an evaluation's error: the first error, as it is.
        let older = "error: builder for '/nix/store/zkl0cvrcah3vkvyymg67s8zf5pscxvg7-x.drv' failed with exit code 2;\n       last 1 log lines:\n       > make: *** No rule\n       For full logs, run 'nix log /nix/store/zkl0cvrcah3vkvyymg67s8zf5pscxvg7-x.drv'.\n";
        assert_eq!(why_rebuild_failed(older).as_deref(), Some("error: builder for 'x.drv' failed with exit code 2; Its last line: make: *** No rule"));
        assert_eq!(why_rebuild_failed("error: attribute 'foo' missing\n").as_deref(), Some("error: attribute 'foo' missing"));
        // Nothing to go on: the caller says the command.
        assert_eq!(why_rebuild_failed("Killed\n"), None);
        assert_eq!(why_rebuild_failed(""), None);
    }

    /// A template is filled in one pass: a value is quoted and never read again for a placeholder, whatever it holds;
    /// each placeholder is filled wherever it is, and a brace that is no placeholder (the shell's `${…}`) is kept.
    #[test]
    fn a_template_is_filled_once() {
        let vars = [("system", "/nix/store/x-{seq}"), ("seq", "7"), ("deadline", "it's {system}")];
        assert_eq!(
            fill("{system} {seq}{seq} ${HOME} {deadline} {nope} {", &vars),
            r"'/nix/store/x-{seq}' '7''7' ${HOME} 'it'\''s {system}' {nope} {"
        );
    }

    /// Which of Nix's lines say a cache is damaged: SQLite's three messages for a database it cannot read, in a file
    /// under the cache; not other SQLite faults (busy, disk full), not another folder's file, not an ignored fault.
    #[test]
    fn the_messages_of_a_damaged_cache() {
        let line = |msg: &str, file: &str| format!("error: executing SQLite statement 'pragma journal_mode': {msg}, {msg} (in '{file}')").into_bytes();
        let within = "(in '/root/.cache/nix/";
        let cache = "/root/.cache/nix/fetcher-cache-v4.sqlite";
        for msg in ["database disk image is malformed", "file is not a database", "malformed database schema (t)"] {
            assert!(cache_damage_ended_it(&line(msg, cache), within), "{msg}");
            assert!(!cache_damage_ended_it(&line(msg, "/nix/var/nix/db/db.sqlite"), within), "the store's: {msg}");
            assert!(!cache_damage_ended_it(&[b"error (ignored): ".to_vec(), line(msg, cache)].concat(), within), "ignored: {msg}");
        }
        for msg in ["database is locked", "database or disk is full", "disk I/O error", "unable to open database file"] {
            assert!(!cache_damage_ended_it(&line(msg, cache), within), "{msg}");
        }
    }

    /// A command that changed the running system or the system profile is not run again; one that changed neither is.
    #[test]
    fn a_command_that_switched_is_not_run_again() {
        let p = |s: &str| Some(PathBuf::from(s));
        let before = (p("/nix/store/a"), p("/nix/var/nix/profiles/system-3-link"));
        assert!(may_run_again(&before, &before));
        assert!(!may_run_again(&before, &(p("/nix/store/b"), before.1.clone())), "switched");
        assert!(!may_run_again(&before, &(before.0.clone(), p("/nix/var/nix/profiles/system-4-link"))), "profile set");
        assert!(!may_run_again(&(None, None), &(p("/x"), None)), "a link made");
    }

    /// A release whose commit carries an OpenPGP signature is fetched and refused for it, before git is asked to
    /// verify anything: the release key is an SSH key, and only an SSH signature is taken (the audit of 2026-11-04,
    /// A1; of 2026-12-18, its note 4). The commit is one of a local repository, signed by no one.
    #[test]
    fn a_release_signed_with_openpgp_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, state) = (tmp.path().join("releases"), tmp.path().join("state"));
        fs::create_dir_all(&state).unwrap();
        let git = |args: &[&str], input: &str| -> String {
            let mut child = std::process::Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(args)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "git {args:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        git(&["init", "-q", src.to_str().unwrap()], "");
        let at = |args: &[&str], input: &str| git(&[&["-C", src.to_str().unwrap()], args].concat(), input);
        let tree = at(&["mktree"], "");
        let commit = |sig: &str| {
            let text = format!(
                "tree {tree}\nauthor r <r@r> 0 +0000\ncommitter r <r@r> 0 +0000\ngpgsig -----BEGIN {sig} SIGNATURE-----\n \n AAAA\n -----END {sig} SIGNATURE-----\n\nA release\n"
            );
            let rev = at(&["hash-object", "-t", "commit", "-w", "--stdin"], &text);
            at(&["update-ref", &format!("refs/heads/{}", sig.to_lowercase()), &rev], "");
            rev
        };
        let (pgp, ssh) = (commit("PGP"), commit("SSH"));
        let b = Broker::new(tmp.path().join("repo"), &state, "true");
        let err = format!("{:#}", b.release_signed(src.to_str().unwrap(), &pgp).unwrap_err());
        assert!(err.contains("no SSH signature"), "{err}");
        // One that looks like an SSH signature is fetched the same way and goes on to git's check, which refuses it.
        let err = format!("{:#}", b.release_signed(src.to_str().unwrap(), &ssh).unwrap_err());
        assert!(err.contains("not signed by the TorqOS release key") && !err.contains("no SSH signature"), "{err}");
    }

    /// `status` checks outside the lock and keeps what it found only if this has not moved: each
    /// thing an operation leaves behind moves it (KNOWN-GAPS 6zf).
    #[test]
    fn an_operation_moves_the_moment_status_compares() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let b = Broker::new(tmp.path().join("repo"), &state, "true");
        let start = b.moment();
        assert_eq!(b.moment(), start, "nothing happened");
        fs::write(b.pending_path(), "{}").unwrap();
        let pending = b.moment();
        assert_ne!(pending, start, "an operation's pending.json");
        fs::remove_file(b.pending_path()).unwrap();
        assert_eq!(b.moment(), start);
        fs::write(b.ledger.path(), "{}\n").unwrap();
        assert_ne!(b.moment(), start, "an entry in the ledger");
    }

    fn status(pending: Option<PendingConfirm>, overdue: bool, next_boot: &str) -> Status {
        Status {
            ledger: Ok(3),
            disagreements: vec![],
            torn: false,
            store_modified: vec![],
            head: Some("c".into()),
            dirty: false,
            ledgered_commit: Some("c".into()),
            running_system: Some("/nix/store/new".into()),
            next_boot: Some(next_boot.into()),
            ledgered_system: Some("/nix/store/new".into()),
            earlier: None,
            unrestored: None,
            interrupted: None,
            busy: None,
            pending_confirm: pending,
            overdue,
            remote: None,
            remote_alarm: None,
            remote_refused: None,
        }
    }

    fn waiting() -> PendingConfirm {
        PendingConfirm {
            timer: None,
            applied: 3,
            deadline: "2026-10-30T12:00:00Z".into(),
            anchor_commit: "a".into(),
            anchor_system: "/nix/store/old".into(),
            system: Some("/nix/store/new".into()),
            boot_id: Some("b".into()),
            approved_by: Some("casey".into()),
            tier: "system".into(),
            reason: "r".into(),
        }
    }

    #[test]
    fn a_waiting_commit_confirmed_is_not_drift_until_overdue() {
        assert!(status(Some(waiting()), false, "/nix/store/old").problems().is_empty());
        let p = status(Some(waiting()), true, "/nix/store/old").problems();
        assert!(p.len() == 1 && p[0].contains("was not confirmed by 2026-10-30T12:00:00Z"), "{p:?}");
        // Only the anchor is exempt as the boot default.
        let p = status(Some(waiting()), false, "/nix/store/other").problems();
        assert!(p.len() == 1 && p[0].contains("next boot"), "{p:?}");
        let p = status(None, false, "/nix/store/old").problems();
        assert!(p.len() == 1 && p[0].contains("next boot"), "{p:?}");
    }

    /// Started from an older boot entry: running a system an earlier entry recorded is no drift, one none recorded is.
    #[test]
    fn an_earlier_ledgered_system_running_is_a_note_not_drift() {
        let mut s = status(None, false, "/nix/store/new");
        s.running_system = Some("/nix/store/older".into());
        let p = s.problems();
        assert!(p.len() == 1 && p[0].contains("switched outside the broker"), "{p:?}");
        s.earlier = Some(2);
        assert!(s.problems().is_empty(), "{:?}", s.problems());
        // The boot default is still drift.
        s.next_boot = Some("/nix/store/other".into());
        assert!(s.problems().iter().any(|p| p.contains("next boot")), "{:?}", s.problems());
    }
}
