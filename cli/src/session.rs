//! A torqcli session (ADR-016, docs/CLI-DESIGN.md): operational and configuration mode, and the
//! commands of each in J syntax. Everything that reaches the broker or evaluates Nix goes
//! through `Machine`, so the whole command layer is testable without either.

use crate::candidate::{self, Candidate, Repo};
use crate::syntax::{self, CommitOptions, Display, FileAction, LoadFrom, LoadHow, Op};
use crate::whole::Data;
use crate::tree::Schema;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

/// What the session needs from the machine: evaluation and the broker.
pub trait Machine {
    /// `commit check`: the configuration at commit `base`, with these tree files changed (None:
    /// deleted), evaluated once — as the broker will build it (its toplevel, so its errors and
    /// warnings appear), and with it SSH as it will be and whether it reads the tree's files.
    fn evaluate(&self, base: &str, files: &[(String, Option<String>)]) -> Result<Evaluated>;
    /// SSH as the committed configuration at `base` has it (evaluated: the state before a change).
    fn ssh_at(&self, base: &str) -> Result<SshFacts>;
    /// With `on`, the commands that follow show what they do as they do it (`| display detail`): each
    /// step and how long it took, and Nix's and the broker's own output, live; off, a progress line.
    fn set_detail(&self, on: bool);
    fn detail(&self) -> bool;
    /// One line shown now, as it happens (with detail), not with the command's output at its end.
    fn show(&self, line: &str);
    /// Propose `diff` against `base` and apply it (with `confirm` minutes: commit confirmed). The
    /// broker's tier must be `tier`. Returns the applied ledger entry's number.
    fn commit(&self, diff: &str, base: &str, tier: &str, reason: &str, confirm: Option<u32>) -> Result<u64>;
    /// `commit` evaluated once, by the broker, after the password (ADR-069): `review` is shown what that evaluation
    /// found (None: the change builds nothing, so nothing was evaluated) and says whether it lands; its error is the
    /// commit's, and nothing lands. None: it said no, and the proposal is declined. `files` are the change's files as
    /// the diff makes them: the broker reads the diff; a stand-in for it may read these.
    fn commit_asking(&self, diff: &str, base: &str, tier: &str, reason: &str, confirm: Option<u32>, files: &[(String, Option<String>)], review: &mut dyn FnMut(Option<&Evaluated>) -> Result<bool>) -> Result<Option<u64>>;
    /// What the running system needs before it is all in use (ADR-049), as a sentence; None: nothing, or not
    /// a machine that can say.
    fn needs(&self) -> Option<String> {
        None
    }
    /// A commit confirmed waiting, if there is one.
    fn pending_confirm(&self) -> Result<Option<Waiting>>;
    /// Keep the waiting commit confirmed.
    fn confirm(&self) -> Result<u64>;
    /// `commit at <time>`: the time as the broker takes it (RFC 3339, UTC), and as a person reads it
    /// (local), by this machine's clock and zone; refused if it has passed or is more than 30 days away.
    fn commit_time(&self, text: &str) -> Result<(String, String)>;
    /// Propose `diff` against `base` and schedule it to be applied at `at` (RFC 3339): approved now,
    /// by the one asking. The broker's tier must be `tier`. Returns the schedule's ledger entry.
    fn commit_at(&self, diff: &str, base: &str, tier: &str, reason: &str, at: &str) -> Result<u64>;
    /// The commits scheduled and waiting for their time.
    fn scheduled(&self) -> Result<Vec<Scheduled>>;
    /// `clear system commit`: cancel schedule `seq` (as `me`, with their password).
    fn cancel_scheduled(&self, seq: u64, me: &str) -> Result<u64>;
    /// Ask a person (a system-tier commit, a delete of everything, a repair, a revert).
    fn ask(&self, question: &str) -> Answer;
    /// A person edits `text` (the config file `path`) in their editor; None: they left it unchanged.
    fn edit(&self, path: &str, text: &str) -> Result<Option<String>>;
    /// Why `text` is not Nix as written (Nix's own words, with the place in `path`), if it is not:
    /// parsed only, never evaluated.
    fn nix_syntax(&self, path: &str, text: &str) -> Result<Option<String>>;
    /// What a person pastes or types at the terminal, up to Ctrl-D (`load … terminal`), at most
    /// `max` bytes.
    fn read_terminal(&self, max: usize) -> Result<String>;
    /// `show system alarms`: what is not as the ledger says (and a commit confirmed waiting); with
    /// `detail`, the broker's facts behind it (commits, store paths).
    fn alarms(&self, detail: bool, fit: Option<usize>) -> Result<String>;
    /// `show packages <term>…`.
    /// `show packages <words>`: nixpkgs searched, closest first; `installed` (the configuration's)
    /// marked.
    fn search(&self, terms: &[String], installed: &std::collections::BTreeSet<String>, fit: Option<usize>) -> Result<String>;
    /// `request system repair`: return the machine to its last ledgered configuration.
    fn repair(&self) -> Result<String>;
    /// `request system password [<user>]`: a person types the new password; it is set and kept
    /// outside the config repo, ledgered without the hash.
    fn set_password(&self, user: &str) -> Result<String>;
    /// Who SSH admits under an evaluated configuration (`facts`, SSH on), and the keys that will be
    /// able to log in as them: the configuration's declared keys, and the key files sshd reads as
    /// they are on disk now (nothing is evaluated). One line per key (and a warning line above a key
    /// with options); none: nobody could log in.
    fn ssh_keys(&self, facts: &SshFacts) -> Result<(String, Vec<String>)>;
    /// `show system ledger <count>`: the ledger's last entries, as a person reads them.
    fn ledger(&self, count: usize, fit: Option<usize>) -> Result<String>;
    /// The proposals waiting for a person (ADR-041): `show system proposals`.
    fn proposals(&self, fit: Option<usize>) -> Result<String>;
    /// `show system remote`: the configuration's remote, and how the last push went (ADR-036).
    fn remote(&self) -> Result<String>;
    /// `request system remote key`: this machine's key for the remote, made the first time.
    fn remote_key(&self) -> Result<String>;
    /// `request system ledger acknowledge` (as `me`, with their password).
    fn acknowledge(&self, me: &str) -> Result<String>;
    /// `request system snapshot take` / `delete`: as `me`, with their password.
    fn snapshot_take(&self, me: &str) -> Result<String>;
    fn snapshot_delete(&self, changes: &[u64], me: &str) -> Result<String>;
    /// The changes whose snapshots are still here, as `show system snapshots` lists them.
    fn snapshot_changes(&self) -> Result<Vec<u64>>;
    /// `show system snapshots`: the snapshots of the data still here.
    fn snapshots(&self) -> Result<String>;
    /// `request system snapshot restore`: put a path back (as `me`, with their password).
    fn restore_data(&self, change: u64, path: &str, me: &str) -> Result<String>;
    /// `show system backups`: the declared backups, their keys, snapshots and last runs (ADR-038).
    fn backups(&self) -> Result<String>;
    /// `request system backup key <name>`: the key typed at the terminal, kept outside the configuration.
    fn backup_key(&self, name: &str, me: &str) -> Result<String>;
    /// `request system secret set|delete|show <name> [user <user>]` (ADR-052): the value, at the broker. `set`
    /// has it typed at the terminal; `show` gives it back. What happened, said.
    fn secret_value(&self, name: &str, user: Option<&str>, act: &crate::secrets::Act, me: &str) -> Result<String>;
    /// The secrets that have a value, as the broker lists them: never a value.
    fn secrets_kept(&self) -> Result<Vec<crate::secrets::Kept>>;
    /// A grant of secret uses to your agent, its end, or your answer to a use that waits: the broker's to take
    /// (a grant asks your password), and what it said.
    fn secret_approval(&self, a: &crate::secrets::Approval) -> Result<String>;
    /// `show system secrets waiting` (your agent's uses that wait for you) or `allowed` (the grants that hold).
    fn secret_approvals(&self, waiting: bool) -> Result<String>;
    /// `host`'s keys as the person running this knows them (their known_hosts, port 22), as `<host> <type> <key>`
    /// lines; none: they have not connected to it and checked it.
    fn known_host_keys(&self, host: &str) -> Result<Vec<String>>;
    /// `request system restore`: put a path back from a backup (as `me`, with their password).
    fn restore_backup(&self, name: &str, snapshot: Option<&str>, path: &str, me: &str) -> Result<String>;
    /// `request system remote clear`: clear the remote's alarm (as `me`, with their password).
    fn remote_clear(&self, me: &str) -> Result<String>;
    /// The remote's incoming branch, fetched into the config repo: its commit (None: there is none).
    fn fetch_incoming(&self) -> Result<Option<String>>;
    /// `request system apply <n>`: show proposal <n>, ask, apply it (as `me`).
    fn apply_proposal(&self, seq: u64, me: &str) -> Result<String>;
    /// `request system decline <n>`: turn a waiting proposal down (ADR-051, amended), after showing it and
    /// asking; never applied after. Who may is the broker's gate (an administrator's password for another's).
    fn decline_proposal(&self, seq: u64, me: &str) -> Result<String>;
    /// Propose `diff` against `base` and stop there (the agent's commit, ADR-041): the proposal's number,
    /// and what the broker's check of it found (ADR-056).
    fn propose(&self, diff: &str, base: &str, reason: &str) -> Result<Proposed>;
    /// The running machine: its versions, uptime, interfaces and disks (facts.rs).
    fn facts(&self) -> Result<crate::facts::Facts>;
    /// `request system revert <change>`: undo that one change (a new change forward), asked as a
    /// commit is (`me`: who is asking; their own folder needs no question).
    fn revert(&self, seq: u64, me: &str) -> Result<String>;
    /// The configurations so far, newest first (at most `count`): the numbers of `rollback <n>` and
    /// `show system commit`. From the ledger (ADR-016): its entries that produced a configuration.
    fn configurations(&self, repo: &Repo, count: usize) -> Result<History>;
    /// `request system update [all]`: the `flake.lock` that `nix flake update` (of `torq`, or with
    /// `all` every input) makes from the configuration at commit `base`.
    fn update_lock(&self, base: &str, all: bool) -> Result<String>;
    /// `set system software torq source`: the `flake.lock` that locking `torq` (with `all`, every
    /// input) makes, from the configuration at commit `base` with its flake.nix as `flake_nix`.
    fn lock_with(&self, base: &str, flake_nix: &str, all: bool) -> Result<String>;
    /// Where this machine's releases are (/etc/torq/releases.json, modules/releases.nix): their flake reference
    /// now (`git+https://…?ref=stable`), and their earlier addresses (torq_wire::releases).
    fn releases(&self) -> Result<torq_wire::releases::Releases>;
    /// Whether commit `rev` of the releases (`repo`) is signed by the release key (release.rs): what
    /// git says of its signature and the version of TorqOS it holds, or why it is refused.
    fn check_release(&self, repo: &str, rev: &str) -> Result<crate::release::Signed>;
    /// The version of TorqOS the machine runs (/etc/os-release's, where it is TorqOS's); None: not
    /// known.
    fn running_version(&self) -> Option<String>;
}


/// The configurations (newest first), and where the ledger says the config repo is — by the
/// broker's own count (`ledgered_commit`), which repairs and interrupted changes are part of.
#[derive(Debug, Clone, PartialEq)]
pub struct History {
    pub configurations: Vec<Configuration>,
    pub at: Option<String>,
}

/// One configuration in the history: the commit, and the ledger entry that made it.
#[derive(Debug, Clone, PartialEq)]
pub struct Configuration {
    pub id: String,
    pub date: String,
    /// Who: the person who approved it, else the actor (`broker` for an automatic rollback).
    pub who: String,
    pub what: String,
    /// The ledger entry (None: read from git, without one).
    pub seq: Option<u64>,
}

/// A person's answer to a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    /// No terminal to ask at (a script, a pipe).
    NobodyToAsk,
}

impl Answer {
    /// What an answer means for the command that asked, `not_done` its outcome declined
    /// ("committed"): yes, go on (None); no, a choice, said, not a failure ("Not committed."); no one
    /// to ask, refused.
    pub fn go_on(self, not_done: &str) -> Result<Option<String>> {
        match self {
            Answer::Yes => Ok(None),
            Answer::No => Ok(Some(format!("Not {not_done}.\n"))),
            Answer::NobodyToAsk => bail!("not {not_done}: this needs a person to approve it at a terminal"),
        }
    }

    /// For a deletion that cannot be undone and changes nothing of the system: a person at a terminal is asked
    /// and their no stops it; a script, with no one to ask, typed the very command and is not refused.
    pub fn unless_no(self, not_done: &str) -> Option<String> {
        match self {
            Answer::No => Some(format!("Not {not_done}.\n")),
            Answer::Yes | Answer::NobodyToAsk => None,
        }
    }
}

/// Where the notice of changes not yet committed is said (Session::pending_note).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pending {
    /// Into configuration mode, with changes from before.
    Entering,
    /// Out of configuration mode (the shell's candidate: kept).
    Leaving,
    /// Out of torqcli (kept).
    Quitting,
    /// At the end of `-c` (a candidate of its own: gone).
    Discarded,
}

/// SSH as an evaluated configuration has it: on, passwords, and (when on) what its keys are read
/// from — the owner, their home and uid, the key files sshd reads, the keys declared — for
/// `ssh_keys` (every way of turning it on counts: `services openssh`, its `sshd` alias, a config
/// file, the old list).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SshFacts {
    pub state: Ssh,
    pub admits: serde_json::Value,
}

/// How many package names an agent's search shows.
const NAMES_SHOWN: usize = 60;

/// `show packages <words>` for an agent: the names in `packages` (this machine's nixpkgs, as torqcli has
/// them) that hold every word, the closest first; said to be names only.
fn names_found(packages: &std::collections::BTreeSet<String>, terms: &[String]) -> String {
    let words: Vec<String> = terms.iter().map(|t| t.to_lowercase()).collect();
    let mut found: Vec<&String> = packages.iter().filter(|n| words.iter().all(|w| n.to_lowercase().contains(w.as_str()))).collect();
    // The name itself, then names that begin with the words, then the rest, each by name.
    found.sort_by_key(|n| {
        let n = n.to_lowercase();
        (!(words.len() == 1 && n == words[0]), !words.iter().all(|w| n.starts_with(w.as_str())))
    });
    if found.is_empty() {
        return format!("No package of this machine has {} in its name. (By name only: an agent's account cannot search the descriptions.)\n", crate::history::one_line(&terms.join(" "), 80));
    }
    let more = if found.len() > NAMES_SHOWN { format!("… and {} more: add a word.\n", found.len() - NAMES_SHOWN) } else { String::new() };
    let names: String = found.iter().take(NAMES_SHOWN).map(|n| format!("  {}\n", crate::history::one_line(n, 80))).collect();
    format!("By name only (an agent's account cannot search the descriptions):\n{names}{more}")
}

/// An agent's proposal as the broker recorded it (`Machine::propose`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Proposed {
    pub seq: u64,
    /// What the broker's check of it found (ADR-056); None: the broker said nothing of a check.
    pub check: Option<ProposalCheck>,
}

/// The broker's check of a proposal, as its entry has it (`data.check`).
#[derive(Debug, Clone, PartialEq)]
pub enum ProposalCheck {
    /// The configuration evaluates with the change; its warnings.
    Valid(Vec<String>),
    /// It could not be checked, and why, in the broker's words.
    NotChecked(String),
}

/// What one evaluation of a changed configuration says (`Machine::evaluate`).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Evaluated {
    /// NixOS's `warnings`.
    pub warnings: Vec<String>,
    /// SSH as it will be.
    pub ssh: SshFacts,
    /// Whether the configuration reads the tree's files (`configDir`).
    pub reads_tree: bool,
    /// SSH as the configuration before the change has it, where the broker read it with the change's evaluation
    /// (ADR-069: SSH on after it). None: not read there (torqcli's own check reads it itself, as ever).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_before: Option<SshFacts>,
}

/// `commit check`'s result, kept with the candidate it checked: a `commit` of exactly those changes
/// on that base uses it instead of evaluating again (`key`: check_key).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Checked {
    pub key: String,
    pub result: Evaluated,
    /// SSH before the change, where it was needed (SSH on after it).
    pub before: Option<SshFacts>,
}

/// What a check is of: what read it (`check_form`), the base, and the exact changes (each file's path and content, or deleted),
/// hashed. Any change to the candidate, or another base, is another key.
pub fn check_key(base: &str, files: &[(String, Option<String>)]) -> String {
    use sha2::{Digest, Sha256};
    let mut sorted: Vec<&(String, Option<String>)> = files.iter().collect();
    sorted.sort();
    let mut h = Sha256::new();
    let mut part = |b: &[u8]| {
        h.update((b.len() as u64).to_le_bytes());
        h.update(b);
    };
    // What read it: a result of another torqcli's Nix is another key.
    part(crate::check_form().as_bytes());
    part(base.as_bytes());
    for (p, c) in sorted {
        part(p.as_bytes());
        match c {
            Some(c) => {
                part(b"+");
                part(c.as_bytes());
            }
            None => part(b"-"),
        }
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Detail on (`| display detail`) for one command, and off again however it ends.
struct Detailed<'m>(Option<&'m dyn Machine>);

impl<'m> Detailed<'m> {
    fn on(m: &'m dyn Machine, on: bool) -> Self {
        if !on {
            return Detailed(None);
        }
        m.set_detail(true);
        Detailed(Some(m))
    }
}

impl Drop for Detailed<'_> {
    fn drop(&mut self) {
        if let Some(m) = self.0 {
            m.set_detail(false);
        }
    }
}

/// `what` run as one step of a command: with detail, named as it starts and said how long it took.
pub fn step<T>(m: &dyn Machine, what: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    if !m.detail() {
        return f();
    }
    m.show(&format!("{what}…"));
    let started = std::time::Instant::now();
    let r = f();
    m.show(&format!("{what}: {} ({})", if r.is_ok() { "done" } else { "failed" }, crate::ui::elapsed(started.elapsed())));
    r
}

/// SSH before a change, at commit `base`: kept from an earlier evaluation of that commit, or
/// evaluated (and kept). Said, with detail, which.
pub fn ssh_before(m: &dyn Machine, cache: &crate::evalcache::Cache, base: &str) -> Result<SshFacts> {
    if let Some(f) = cache.get(base) {
        if m.detail() {
            m.show(&format!("SSH settings before the change: from the cache (commit {} was evaluated before)", short(base)));
        }
        return Ok(f);
    }
    let f = step(m, "Reading the SSH settings before the change (evaluating the configuration in effect)", || m.ssh_at(base))?;
    cache.put(base, &f);
    Ok(f)
}

/// SSH in an evaluated configuration.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Ssh {
    pub on: bool,
    /// Passwords as well as keys (`services openssh settings PasswordAuthentication`).
    pub passwords: bool,
}

/// A commit confirmed waiting for its author.
#[derive(Debug, Clone, PartialEq)]
pub struct Waiting {
    /// Its change (the applied ledger entry).
    pub seq: u64,
    pub deadline: String,
    /// Who made it: the one who may confirm it.
    pub by: Option<String>,
}

/// A commit scheduled with `commit at`, waiting for its time.
#[derive(Debug, Clone, PartialEq)]
pub struct Scheduled {
    /// Its ledger entry (`apply_scheduled`).
    pub seq: u64,
    pub proposal: u64,
    /// When, in local time.
    pub when: String,
    /// Who approved it.
    pub by: Option<String>,
    pub reason: String,
    /// More than 15 minutes past its time: it will not run (the broker refuses it, at the latest when
    /// the next is scheduled).
    pub late: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Operational,
    Configuration,
}

pub struct Session<'a> {
    pub schema: Schema,
    /// Every NixOS setting of the system (nixos.rs): the tree's paths.
    pub tree: crate::nixos::Tree,
    /// The files the schema and the tree were read from, once `follow_schemas` has looked: a switch installs others.
    schemas_read: Option<(PathBuf, PathBuf)>,
    pub repo: Repo,
    /// Where the candidate is kept between sessions; None: a private one (`torqcli -c`), discarded
    /// at the end.
    pub saved: Option<PathBuf>,
    pub mode: Mode,
    /// Where configuration mode is (`edit system`).
    edit: Vec<String>,
    candidate: Option<Candidate>,
    machine: &'a dyn Machine,
    /// Who is at the shell (their login name): their own folder needs no question.
    me: String,
    /// How wide the terminal the output goes to is, read for each command (it may be resized);
    /// None: not a terminal (a script, a test). The shell sets it.
    pub screen: fn() -> Option<usize>,
    /// The width to lay this command's output out to: the screen's, unless a filter reads it
    /// (`| grep` and `| wc -l` count lines, so a line stays one line).
    fit: Option<usize>,
    /// Set by `exit` in operational mode (or `quit`).
    pub done: bool,
    /// Whether the last command's output may be shown a screenful at a time (not `| no-more`).
    pub page: bool,
    /// This session's hold on the shared candidate (`configure exclusive`), until it leaves
    /// configuration mode.
    exclusive: Option<crate::exclusive::Lock>,
    /// The saved candidate as this session last read or wrote it (None: not read since the command
    /// began).
    print: Option<candidate::Print>,
    /// Where SSH as a commit has it is kept between runs (evalcache.rs): the shell's is the person's
    /// own cache folder; a test's none, or its own.
    pub cache: crate::evalcache::Cache,
    /// Whether a person is at a terminal to be asked what a command offers to go on with (installing
    /// what `request system update` loaded): never in a script (`-c`), nor with input not a terminal.
    pub asks: bool,
    /// An operational command run from configuration mode (`run …`): there, an update only loads.
    from_configuration: bool,
}

/// Split a command line into words as a shell does: whitespace-separated, "double" or 'single'
/// quotes for a word with spaces, `|` always its own word.
pub fn words(line: &str) -> Result<Vec<String>> {
    let (mut out, mut cur, mut any) = (Vec::new(), String::new(), false);
    // The quote open, if one is: `"` or `'`.
    let mut open: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        let quoted = open == Some('"');
        match c {
            // Inside single quotes everything is itself, up to the next one.
            _ if open == Some('\'') => {
                if c == '\'' {
                    open = None;
                } else {
                    cur.push(c);
                }
            }
            '"' => {
                open = if quoted { None } else { Some('"') };
                any = true;
            }
            '\'' if !quoted => {
                open = Some('\'');
                any = true;
            }
            // As in a shell's double quotes: `\"` and `\\` are escapes, any other `\` is itself (so a
            // `grep "\d+"` pattern arrives whole).
            '\\' if quoted => match chars.next().context("a line cannot end in \\")? {
                c @ ('"' | '\\') => cur.push(c),
                c => {
                    cur.push('\\');
                    cur.push(c);
                }
            },
            c if c.is_whitespace() && !quoted => {
                if any {
                    word(&mut out, std::mem::take(&mut cur))?;
                    any = false;
                }
            }
            '|' if !quoted => {
                if any {
                    word(&mut out, std::mem::take(&mut cur))?;
                    any = false;
                }
                if in_list(&out) {
                    bail!("a | inside [ ] is a value: quote it (\"|\")");
                }
                out.push("|".into());
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    match open {
        Some('\'') => bail!("missing closing ' (an apostrophe in text: put the text in \"double quotes\")"),
        Some(q) => bail!("missing closing {q}"),
        None => {}
    }
    if any {
        word(&mut out, cur)?;
    }
    Ok(out)
}

/// Where the line's first pipe is: a `|` word outside a list's brackets. A list value that is exactly
/// `|` is written inside them (`set … [ "|" ]`), because a word does not say whether it was quoted.
/// Only a `set` or `delete` line (after `top`, if it has one) has lists: elsewhere a `[` is text
/// (`help "[" | grep x`) and a pipe after it is a pipe.
pub fn pipe_at(w: &[String]) -> Option<usize> {
    let lists = matches!(w.iter().find(|x| *x != "top").map(String::as_str), Some("set" | "delete"));
    let mut open = false;
    for (i, x) in w.iter().enumerate() {
        match x.as_str() {
            "[" if lists && !open => open = true,
            "]" => open = false,
            "|" if !open => return Some(i),
            _ => {}
        }
    }
    None
}

/// Whether the words so far end inside a list's brackets (and no pipe came before them).
fn in_list(w: &[String]) -> bool {
    pipe_at(&[w, &["|".to_string()]].concat()).is_none()
}

/// A word from the text (not a pipe): a quoted `"|"` alone would read as one, so it is refused
/// except inside a list's brackets, where `pipe_at` does not read it as one.
fn word(out: &mut Vec<String>, w: String) -> Result<()> {
    if w == "|" && !in_list(out) {
        bail!("\"|\" alone cannot be a word: it would read as a pipe");
    }
    out.push(w);
    Ok(())
}

impl<'a> Session<'a> {
    pub fn new(schema: Schema, tree: crate::nixos::Tree, repo: Repo, saved: Option<PathBuf>, machine: &'a dyn Machine, me: &str) -> Self {
        Session { schema, tree, schemas_read: None, repo, saved, mode: Mode::Operational, edit: Vec::new(), candidate: None, machine, me: me.into(), screen: || None, fit: None, done: false, page: true, exclusive: None, print: None, cache: crate::evalcache::Cache::none(), asks: false, from_configuration: false }
    }

    /// The whole tree over both kinds of files (whole.rs).
    fn whole(&self) -> crate::whole::Whole<'_> {
        crate::whole::Whole { schema: &self.schema, tree: &self.tree }
    }

    fn candidate(&mut self) -> Result<&mut Candidate> {
        if self.candidate.is_none() {
            let c = match &self.saved {
                Some(p) => {
                    // What it is, read before it: a change after this is one this session has not
                    // seen, so it is never written over (save).
                    self.print = Some(candidate::print_of(p)?);
                    Candidate::load(p, &self.schema)?
                }
                None => None,
            };
            self.candidate = Some(match c {
                Some(c) => c,
                None => Candidate::from_repo(&self.repo, &self.schema, "HEAD")?,
            });
        }
        Ok(self.candidate.as_mut().unwrap())
    }

    /// A write of the shared candidate (exclusive.rs `writing`), if it is still as this session read
    /// it; else refused, and the next command reads it as it is now.
    fn write_shared<T>(&mut self, write: impl FnOnce(&Path, Option<&Candidate>) -> Result<T>) -> Result<Option<T>> {
        let Some(p) = self.saved.clone() else { return Ok(None) };
        let known = self.print;
        let r = crate::exclusive::writing(&p, self.exclusive.is_some(), || {
            if known.is_some() && known != Some(candidate::print_of(&p)?) {
                bail!("not done: another session changed the candidate since this one read it, so nothing here was written over it; the next command reads it as it is now");
            }
            let out = write(&p, self.candidate.as_ref())?;
            Ok((out, candidate::print_of(&p)?))
        });
        match r {
            Ok((out, now)) => {
                self.print = Some(now);
                Ok(Some(out))
            }
            Err(e) => {
                self.candidate = None;
                self.print = None;
                Err(e)
            }
        }
    }

    fn save(&mut self) -> Result<()> {
        self.write_shared(|p, c| c.map_or(Ok(()), |c| c.save(p))).map(drop)
    }

    /// Throw the candidate away: the next edit starts from the active configuration.
    fn discard(&mut self) -> Result<()> {
        self.write_shared(|p, _| Candidate::discard(p))?;
        self.candidate = None;
        self.print = None;
        Ok(())
    }

    /// Whether the shared candidate may still be written by this session (nobody else holds it, and it
    /// is as this session read it): checked before what a write follows — a commit — is done.
    fn may_write(&mut self) -> Result<()> {
        self.write_shared(|_, _| Ok(())).map(drop)
    }

    /// The schema and the tree again, if the system running now has other files for them than those this
    /// session read (a switch installed them): a session that stays open learns the settings of the system
    /// it is on. The first call notes what was read. Whether they changed.
    pub fn follow_schemas(&mut self, schema: &Path, nixos: &Path) -> bool {
        let (Ok(a), Ok(b)) = (std::fs::canonicalize(schema), std::fs::canonicalize(nixos)) else { return false };
        let now = (a, b);
        match &self.schemas_read {
            None => {
                self.schemas_read = Some(now);
                return false;
            }
            Some(was) if *was == now => return false,
            Some(_) => {}
        }
        let read = |p: &Path| std::fs::read_to_string(p).map_err(anyhow::Error::from);
        let (Ok(s), Ok(t)) = (read(&now.0).and_then(|j| Schema::parse(&j)), read(&now.1).and_then(|j| crate::nixos::Tree::parse(&j))) else {
            return false;
        };
        self.schema = s;
        self.tree = t;
        self.schemas_read = Some(now);
        // The candidate is read against the schema: read again, against this one.
        self.reread();
        true
    }

    /// Read the shared candidate again at the next command, as it is on disk now: for a session that lives
    /// beside others changing it (TorqOS Settings), unless this one holds it alone.
    pub fn reread(&mut self) {
        if self.exclusive.is_none() {
            self.candidate = None;
            self.print = None;
        }
    }

    /// Run one command line; returns what to print.
    pub fn exec(&mut self, line: &str) -> Result<String> {
        self.exec_words(&words(line)?)
    }

    /// Whether `line` would commit (not `commit check`): after failed lines the shell asks first, so
    /// a commit never takes part of a paste unseen.
    pub fn commits(&self, line: &str) -> bool {
        // (Read exactly as it would run — abbreviated, or from the top — so no form slips past.)
        fn commits(op: &Op) -> bool {
            match op {
                Op::Commit(o) => !o.check,
                Op::Top { then: Some(op) } => commits(op),
                _ => false,
            }
        }
        words(line).ok().and_then(|w| self.read(&w).ok()).is_some_and(|l| commits(&l.op))
    }

    /// Whether `line` shows all the candidate changes (`show | compare`, from the top): the person
    /// has looked.
    pub fn reviews(&self, line: &str) -> bool {
        let whole = |op: &Op, at_top: bool| at_top && matches!(op, Op::Compare { .. });
        words(line).ok().and_then(|w| self.read(&w).ok()).is_some_and(|l| match &l.op {
            Op::Top { then: Some(op) } => whole(op, true),
            op => whole(op, self.edit.is_empty()),
        })
    }

    /// A line's words as the session runs them: read by the grammar (grammar.rs: abbreviations become
    /// their words; a line that is not a command says why).
    fn read(&self, w: &[String]) -> Result<crate::grammar::Line> {
        crate::grammar::read_line(self.mode, w)
    }

    /// Run one command, already split into words (`torqcli <command>`: as the calling shell split
    /// them; a word that is exactly `|` is a pipe).
    pub fn exec_words(&mut self, w: &[String]) -> Result<String> {
        // A comment (`## software: …` in a saved configuration) is not a command.
        if w.first().is_some_and(|x| x.starts_with('#')) {
            return Ok(String::new());
        }
        if w.is_empty() {
            return Ok(String::new());
        }
        let line = self.read(w)?;
        self.page = line.page;
        self.fit = if line.filters.is_empty() { crate::ui::fit((self.screen)()) } else { None };
        crate::filter::apply(&line.filters, self.run(line.op)?)
    }

    /// How this command's sentences and tables are laid out (ui.rs): to fit the window, unless a
    /// filter reads them. Plain: the shell cleans, then paints, what is printed.
    fn ui(&self) -> crate::ui::Ui {
        crate::ui::Ui::plain_at(self.fit)
    }

    /// A sentence a command answers with, as its own line(s): wrapped to the window (ADR-025, one
    /// output path). Data — a configuration, a comparison, a table — is not a sentence.
    fn said(&self, text: &str) -> String {
        format!("{}\n", self.ui().line("", text))
    }

    /// What the running system needs now (ADR-049), after a change; `waiting`: that change still waits for
    /// its confirmation, and a restart before it undoes it.
    fn needs_note(&self, waiting: bool) -> String {
        match self.machine.needs() {
            Some(l) if waiting && l.starts_with("Restart") => self.said(&format!("{l} Confirm this change first: a restart undoes a change not yet confirmed.")),
            Some(l) => self.said(&l),
            None => String::new(),
        }
    }

    /// A sentence marked `! ` (paint.rs shows it as a warning).
    fn noted(&self, text: &str) -> String {
        format!("{}\n", self.ui().line("! ", text))
    }

    /// The rules between settings (whole::software_allowed) are checked on the whole configuration,
    /// as `commit` checks them — never line by line, where their order would decide. After a change
    /// that breaks one, the person hears it at once; `commit` refuses until it holds.
    fn rules_note(&self, d: &Data) -> String {
        match crate::whole::software_allowed(d) {
            Ok(()) => String::new(),
            Err(e) => self.noted(&format!("{e:#} — `commit` refuses until then")),
        }
    }

    /// Whether `words`, from where configuration mode is, name a place (somewhere to go), not a setting.
    /// Where configuration mode is (`edit system`): its words, for the prompt.
    pub fn edit_path(&self) -> &[String] {
        &self.edit
    }

    /// `words` from where configuration mode is.
    fn here(&self, words: &[String]) -> Vec<String> {
        self.edit.iter().chain(words).cloned().collect()
    }

    fn run(&mut self, op: Op) -> Result<String> {
        self.guard(&op)?;
        match op {
            Op::Configure { exclusive } => self.configure(exclusive),
            Op::ShowActive { path, display } => {
                // The commit named is the one shown: read at that id, not at HEAD again.
                let head = self.repo.head()?;
                let active = self.configuration_of(&head)?;
                let mut out = self.view(&active, &path, display, &format!("commit {head}"))?;
                if path.is_empty() {
                    out.push_str(&self.footer(&head, None)?);
                }
                Ok(out)
            }
            Op::ShowCommits { .. } | Op::ShowRollback { .. } | Op::ShowAlarms { .. } | Op::ShowServices | Op::ShowPackages { .. } | Op::ShowLedger { .. } | Op::ShowVersion | Op::ShowUptime | Op::ShowInterfaces { .. } | Op::ShowStorage | Op::ShowUsers | Op::ShowProposals | Op::ShowSnapshots | Op::ShowBackups | Op::ShowSecrets | Op::ShowSecretsAllowed | Op::ShowSecretsWaiting | Op::ShowAgentActivity(_) | Op::ShowAgent | Op::ShowAgentSessions | Op::ShowRemote | Op::ShowDesktop => {
                self.show_operational(op)
            }
            Op::ClearCommit => self.clear_commit(),
            Op::Request(r) => self.request(r),
            Op::File { action, path } => self.file(action, path),
            Op::Save { file } => self.save_to(&file),
            Op::Load { how, from } => self.load_from(how, &from),
            Op::Exit if self.mode == Mode::Operational => {
                self.done = true;
                // The interactive candidate is kept for the next `configure`: say so on the way out.
                Ok(if self.saved.is_some() && self.uncommitted().unwrap_or(false) { self.pending_note(Pending::Quitting) } else { String::new() })
            }
            Op::Exit if !self.edit.is_empty() => {
                self.up();
                Ok(String::new())
            }
            Op::Exit | Op::End => self.leave(),
            Op::Help { topic } => Ok(self.help(&topic)),
            Op::Up { n } => {
                if self.edit.is_empty() {
                    bail!("already at the top of the configuration");
                }
                for _ in 0..n {
                    if self.edit.is_empty() {
                        break;
                    }
                    self.up();
                }
                Ok(String::new())
            }
            Op::Top { then: None } => {
                self.edit.clear();
                Ok(String::new())
            }
            // A command from the top, as on a network device: back where you were after it — unless
            // it is itself a move (`top edit system`).
            Op::Top { then: Some(op) } => {
                // A move: `edit`, `up`, `exit` (a `top` inside `top` is not a line: grammar.rs).
                let moved = matches!(*op, Op::Edit { .. } | Op::Up { .. } | Op::Top { .. } | Op::Exit | Op::End);
                let was = std::mem::take(&mut self.edit);
                let r = self.run(*op);
                // Back where it was — unless it moved, or left configuration mode (`commit and-quit`).
                if (!moved || r.is_err()) && self.mode == Mode::Configuration {
                    self.edit = was;
                }
                r
            }
            Op::Edit { words } => {
                let full = self.here(&words);
                self.candidate()?;
                if !self.whole().is_place(&full) {
                    // Not a place: no such setting at all (said with a hint), or a setting.
                    if let Err(e) = self.tree.locate(&full) {
                        if crate::whole::hand_words(&full).is_none() {
                            return Err(e);
                        }
                    }
                    bail!("{}: a setting, not a place to go: `set {} <value>`", full.join(" "), words.iter().map(|w| syntax::quote(w)).collect::<Vec<_>>().join(" "));
                }
                self.edit = full;
                Ok(String::new())
            }
            Op::Set { words } => {
                let full = self.here(&words);
                let mut d = self.candidate_data()?;
                let was = d.source.clone();
                let replaces = self.whole().replaced_default(&d, &full);
                self.whole().set(&mut d, &full)?;
                let note = format!("{}{}", replaces.map(|r| self.noted(&r)).unwrap_or_default(), self.rules_note(&d));
                if d.source != was {
                    // A new source is locked now, in the candidate: what `commit` installs is shown first.
                    let shown = self.lock_source(d.source.as_deref().unwrap_or_default(), false)?;
                    self.put_data(d)?;
                    self.save()?;
                    return Ok(format!("{shown}{note}"));
                }
                self.put_data(d)?;
                self.save()?;
                Ok(note)
            }
            Op::Delete { words } => {
                let full = self.here(&words);
                // Nothing after `delete`: everything here (the whole configuration, at the top) — asked
                // first, as on a network device; a script cannot answer, so it is refused there.
                if words.is_empty() {
                    let here = if full.is_empty() { "the whole configuration".to_string() } else { format!("everything under {}", full.join(" ")) };
                    if let Some(stop) = self.machine.ask(&format!("Delete {here}? ")).go_on("deleted")? {
                        return Ok(stop);
                    }
                }
                let mut d = self.candidate_data()?;
                let was = d.settings.clone();
                let done = self.whole().delete(&mut d, &full)?;
                if done == crate::whole::Deleted::NotFound {
                    return Ok(self.noted(&format!("nothing deleted: {} is not set", if full.is_empty() { "anything".to_string() } else { full.join(" ") })));
                }
                let moved = crate::settings::renumbered(&self.tree, &was, &d.settings, &full).map(|m| self.noted(&m)).unwrap_or_default();
                let note = self.rules_note(&d);
                self.put_data(d)?;
                self.save()?;
                Ok(format!("{moved}{note}"))
            }
            Op::ShowCandidate { path, display } => {
                let d = self.candidate_data()?;
                let c = self.candidate()?;
                let (base, lock) = (c.base.clone(), c.lock.clone());
                let here = self.here(&path);
                let mut out = self.view(&d, &here, display, &format!("the candidate, from commit {base}"))?;
                if here.is_empty() {
                    out.push_str(&self.footer(&base, lock.as_deref())?);
                }
                Ok(out)
            }
            Op::Compare { with, display } => self.compare(with, display),
            Op::Rollback { n, path } if path.is_empty() => self.rollback(n),
            Op::Rollback { n, path } => self.rollback_part(n, &path),
            Op::Commit(o) => {
                let _detail = Detailed::on(self.machine, o.detail);
                let quit = o.and_quit;
                let out = self.commit(o)?;
                if !quit {
                    return Ok(out);
                }
                self.mode = Mode::Operational;
                self.edit.clear();
                Ok(format!("{out}{}{}", self.said("Exiting configuration mode"), self.let_go()))
            }
            Op::Run(op) => {
                let (was, from) = (self.mode, self.from_configuration);
                self.from_configuration = was == Mode::Configuration;
                self.mode = Mode::Operational;
                let r = self.run(*op);
                self.mode = was;
                self.from_configuration = from;
                self.done = false;
                r
            }
        }
    }

    /// Up one level: out of a list entry (its name and the list), else one word.
    fn up(&mut self) {
        // One level: a set of named entries is a level of its own (`… virtualHosts example.com` →
        // `… virtualHosts`), as a network device's `interfaces` is above `ge-0/0/0`.
        self.edit.pop();
    }

    /// The one notice of changes not yet committed, and what becomes of them where it is said.
    pub fn pending_note(&self, at: Pending) -> String {
        let then = match at {
            Pending::Entering => "`show | compare` lists them, `rollback 0` discards them",
            Pending::Leaving => "they are kept (`configure` returns to them, `rollback 0` discards them)",
            Pending::Quitting => "they are kept for your next `configure`",
            Pending::Discarded => "they are discarded: these commands work on a candidate of their own (end with `commit` to keep them)",
        };
        self.said(&format!("The candidate has changes not yet committed: {then}."))
    }

    /// Out of configuration mode, saying if the candidate holds changes.
    fn leave(&mut self) -> Result<String> {
        // Leave first: a candidate that cannot be read must not keep anyone in here.
        self.mode = Mode::Operational;
        self.edit.clear();
        let changed = self.uncommitted().unwrap_or(true);
        let kept = match (changed, self.saved.is_some()) {
            (false, _) => String::new(),
            (true, true) => self.pending_note(Pending::Leaving),
            // (A script's: said once, when it ends.)
            (true, false) => String::new(),
        };
        Ok(format!("{kept}{}", self.let_go()))
    }

    /// What a whole configuration at `rev` does not show in its tree, as comments: the software it
    /// runs (`lock`: the candidate's, if it changes it) and the files outside the tree that also set
    /// things (Nix). So `show configuration` names everything that makes the device, and stays a
    /// file `load` reads (`#` lines are comments).
    /// The software the configuration at `rev` runs, as its lock names it.
    fn software(&self, rev: &str) -> Result<Option<String>> {
        Ok(self.repo.file_at(rev, "flake.lock")?.and_then(|b| software_of(&String::from_utf8_lossy(&b))))
    }

    fn footer(&self, rev: &str, lock: Option<&str>) -> Result<String> {
        let mut out = String::new();
        let lock = match lock {
            Some(l) => Some(l.to_string()),
            None => self.repo.file_at(rev, "flake.lock")?.map(|b| String::from_utf8_lossy(&b).into_owned()),
        };
        if let Some(shown) = lock.as_deref().and_then(software_of) {
            out.push_str(&format!("## software: {shown}\n"));
        }
        // A config file attached in the tree is part of the configuration (shown as `<place> config <file>`).
        let attached = self.configuration_of(rev)?.attached;
        let outside: Vec<String> = self
            .repo
            .paths(rev)?
            .into_iter()
            // (flake.nix is TorqOS's own: its software is the line above.)
            .filter(|p| p != "flake.lock" && p != "flake.nix" && p != crate::attach::FILE && !self.schema.describes(p) && crate::settings::top_of(p).is_none())
            .filter(|p| !crate::attach::files(&attached).any(|f| f == p)).map(|p| crate::history::one_line(&p, 60)).collect();
        if !outside.is_empty() {
            out.push_str(&format!("## also set outside this configuration, in Nix: {}\n", outside.join(", ")));
        }
        Ok(out)
    }

    /// A configuration, or the part below `path`, as `display` asks. `origin`: where it comes from
    /// (`| display detail`).
    fn view(&self, d: &Data, path: &[String], display: Option<Display>, origin: &str) -> Result<String> {
        let w = self.whole();
        match display {
            // Nothing set at a place: said, not an empty answer.
            None => w.show(d, path).map(|out| if out.is_empty() && !path.is_empty() { format!("Nothing is set at {}.\n", path.join(" ")) } else { out }),
            Some(Display::Set) => w.display_set(d, path),
            Some(Display::Defaults) => w.display_defaults(d, path),
            Some(Display::Detail) => {
                let mut out = w.show(d, path)?;
                out.push_str(&format!("## {origin}\n"));
                // Each file behind what is shown, with the settings it holds.
                let mut by_file: std::collections::BTreeMap<String, Vec<String>> = Default::default();
                for (words, file) in w.files(d) {
                    if words.starts_with(path) {
                        by_file.entry(file).or_default().push(words.join(" "));
                    }
                }
                for (file, held) in by_file {
                    out.push_str(&format!("## {file}: {}\n", held.join(", ")));
                }
                Ok(out)
            }
            Some(Display::Diff) => bail!("| display diff is for a comparison"),
        }
    }

    fn configure(&mut self, exclusive: bool) -> Result<String> {
        // Held first, so a refusal leaves the session where it was.
        let held = self.hold(exclusive)?;
        self.mode = Mode::Configuration;
        let head = self.repo.head()?;
        let mut out = self.said("Entering configuration mode");
        out.push_str(&held);
        let base = self.candidate()?.base.clone();
        if base == head && self.pending()? > 0 {
            out.push_str(&self.pending_note(Pending::Entering));
        }
        let c = self.candidate()?;
        if c.base != head {
            let (was, now) = (short(&c.base).to_string(), short(&head).to_string());
            out.push_str(&self.said(&format!(
                "The configuration has been changed since your candidate was started ({was} → {now}): \
                 `show | compare` is against the old one, and `commit` will be refused; \
                 `rollback 0` starts over from the current configuration."
            )));
        }
        Ok(out)
    }

    /// Where the shared candidate's lock is (exclusive.rs); None: a private candidate (`-c`), which
    /// nothing else can change.
    fn lock_path(&self) -> Option<PathBuf> {
        self.saved.as_deref().map(crate::exclusive::path_for)
    }

    /// Entering configuration mode: with `exclusive`, the shared candidate taken for this session
    /// alone (refused if another holds it); without, said if another holds it. What it says.
    fn hold(&mut self, exclusive: bool) -> Result<String> {
        let Some(path) = self.lock_path() else {
            return Ok(if exclusive { self.said("This candidate is private already (`torqcli -c`): no other session can change it.") } else { String::new() });
        };
        if self.exclusive.is_some() {
            return Ok(String::new());
        }
        if !exclusive {
            // (A lock that cannot be read is no reason to stay out: changes are refused, by guard.)
            return Ok(match crate::exclusive::seen(&path).ok() {
                Some(crate::exclusive::Seen::Held(who)) => self.said(&format!(
                    "The candidate is held exclusively by {}: you can read it here, not change it, until that session leaves configuration mode.",
                    holder(&who, &crate::history::Clock::system())
                )),
                _ => String::new(),
            });
        }
        let clock = crate::history::Clock::system();
        let (lock, stale) = crate::exclusive::take(&path, &crate::exclusive::Holder::me(), &clock)?;
        self.exclusive = Some(lock);
        // As saved: what this session had in memory may be older than what another one left.
        self.candidate = None;
        self.print = None;
        let mut out = self.said("The candidate is yours alone until you leave configuration mode: your other sessions can read it, not change it.");
        if let Some(h) = stale {
            out.push_str(&self.said(&format!("A lock left by a session that ended without leaving configuration mode ({}, gone) was taken over.", h.describe(&clock))));
        }
        Ok(out)
    }

    /// Out of configuration mode: an exclusive hold on the candidate let go, and said so.
    fn let_go(&mut self) -> String {
        match self.exclusive.take() {
            Some(lock) => {
                drop(lock);
                self.said("The candidate is no longer held exclusively: your other sessions can change it again.")
            }
            None => String::new(),
        }
    }

    /// Another session's `configure exclusive`: the candidate is read here as that session saved it,
    /// and a command that would change it (or commit it) is refused, naming the session.
    fn guard(&mut self, op: &Op) -> Result<()> {
        // The shared candidate is read afresh by every command: another session may have saved it
        // since (and what this one writes is checked against what it read: save).
        if self.saved.is_some() {
            self.candidate = None;
            self.print = None;
        }
        let Some(path) = self.lock_path().filter(|_| self.exclusive.is_none()) else { return Ok(()) };
        // (A lock that cannot be read refuses only a change: it must never keep anyone from looking,
        // or from leaving.)
        let who = match crate::exclusive::seen(&path) {
            Ok(crate::exclusive::Seen::Held(who)) => who,
            Ok(_) => return Ok(()),
            Err(e) if self.changes_candidate(op)? => return Err(e),
            Err(_) => return Ok(()),
        };
        if self.changes_candidate(op)? {
            bail!(
                "not done: the candidate is held exclusively by {} (`configure exclusive`): it can be read here, not changed, until that session leaves configuration mode",
                holder(&who, &crate::history::Clock::system())
            );
        }
        Ok(())
    }

    /// Whether `op` changes the shared candidate, or commits it (`run` and `top` are read through
    /// when the command inside runs).
    fn changes_candidate(&mut self, op: &Op) -> Result<bool> {
        Ok(match op {
            Op::Set { .. } | Op::Delete { .. } | Op::Rollback { .. } | Op::Load { .. } => true,
            Op::File { action, .. } => matches!(action, FileAction::Edit | FileAction::Delete),
            // (A commit of nothing confirms a commit confirmed: the machine's, not the candidate's.)
            Op::Commit(o) => !o.check && self.uncommitted()?,
            Op::Request(r) => matches!(r, syntax::Request::Update { .. } | syntax::Request::SoftwareRollback { .. } | syntax::Request::Pull),
            _ => false,
        })
    }

    fn show_operational(&mut self, op: Op) -> Result<String> {
        match op {
            Op::ShowCommits { display } => {
                let mut out = String::new();
                // A commit at waiting comes first, as the next configuration (Junos's `commit at` line).
                for s in self.machine.scheduled()? {
                    out.push_str(&self.said(&format!(
                        "Scheduled: #{} at {} by {}: {} ({})",
                        s.seq,
                        s.when,
                        s.by.as_deref().unwrap_or("?"),
                        crate::history::one_line(&s.reason, 80),
                        if s.late { "past its time: it will not run" } else { "clear system commit cancels it" }
                    )));
                }
                let h = self.machine.configurations(&self.repo, 50)?;
                let all = &h.configurations;
                // Each configuration: its rollback number (0 is in effect), its change number (the
                // ledger's, as `request system revert` takes it), when, who, what.
                use crate::ui::{Col, Table};
                let mut t = Table::new(&[Col::Left("Rollback"), Col::Left("Change"), Col::Left("When"), Col::Left("By"), Col::Text("What")]);
                for (n, c) in all.iter().enumerate() {
                    t.row(vec![n.to_string(), c.seq.map_or("-".to_string(), |s| format!("#{s}")), c.date.clone(), c.who.clone(), c.what.clone()]);
                    if display == Some(Display::Detail) {
                        t.line(format!("    commit {}", crate::history::one_line(&c.id, 64)));
                    }
                }
                out.push_str(&t.render(&self.ui()));
                // The ledger says where the config repo is (by the broker's count); if it is elsewhere, 0 —
                // what is active — is not the newest line above.
                let head = self.repo.head()?;
                if h.at.as_ref().is_some_and(|at| *at != head) {
                    out.push_str(&format!("## the config repo is at {}, not where the ledger says: `show system alarms`\n", short(&head)));
                }
                Ok(out)
            }
            Op::ShowRollback { n, compare, display } => {
                let n_id = self.commit_at(n)?;
                let n_data = self.configuration_of(&n_id)?;
                match compare {
                    None => Ok(self.view(&n_data, &[], display, &format!("commit {n_id} (rollback {n})"))? + &self.footer(&n_id, None)?),
                    // As on a network device, n is the base: what going from configuration n to
                    // configuration m changes (`+`: what m has).
                    Some(m) => {
                        let m_id = self.commit_at(m)?;
                        match display {
                            Some(Display::Diff) => {
                                let (old, new) = (self.repo.all_files(&n_id)?, self.repo.all_files(&m_id)?);
                                commits_diff(&old, &new)
                            }
                            _ => {
                                let m_data = self.configuration_of(&m_id)?;
                                let out = self.whole().compare(&n_data, &m_data);
                                Ok(if out.is_empty() { self.said(&format!("No differences: configurations {n} and {m} have the same settings.")) } else { out })
                            }
                        }
                    }
                }
            }
            Op::ShowAlarms { display } => self.machine.alarms(display == Some(Display::Detail), self.fit),
            Op::ShowProposals => self.machine.proposals(self.fit),
            Op::ShowSnapshots => self.machine.snapshots(),
            Op::ShowBackups => self.machine.backups(),
            Op::ShowSecrets => crate::secrets::shown(&self.repo, &self.machine.secrets_kept()?),
            Op::ShowSecretsAllowed => self.machine.secret_approvals(false),
            Op::ShowSecretsWaiting => self.machine.secret_approvals(true),
            Op::ShowAgentActivity(view) => crate::agent::activity::shown(&self.me, &view),
            Op::ShowAgent => Ok(crate::agent::setup::shown(&crate::agent::setup::setup()?)),
            Op::ShowAgentSessions => Ok(crate::agent::sessions::shown(&crate::agent::client::Client::mine()?.sessions()?, crate::agent::setup::sessions_max())),
            Op::ShowRemote => self.machine.remote(),
            Op::ShowDesktop => Ok(crate::desktop::shown(&crate::desktop::status(&self.repo, &self.me, &crate::desktop::Paths::of_home()?)?)),
            Op::ShowServices => {
                // What the configuration in effect turns on: NixOS's services (`services <name> enable`,
                // `virtualisation <name> enable`), and what the old list still turns on.
                let head = self.repo.head()?;
                let active = self.configuration_of(&head)?;
                let on_in_tree = self.whole().entries(&active).into_iter().filter_map(|(w, v)| match (w.as_slice(), &v) {
                    ([top, name, enable], crate::tree::Val::One(t)) if (top == "services" || top == "virtualisation") && enable == "enable" && t == "true" => Some(vec![top.clone(), name.clone()]),
                    _ => None,
                });
                let old: Vec<&str> = match active.config.files.get("services.json") {
                    Some(crate::tree::Data::List(l)) => l.iter().filter_map(|n| crate::whole::OLD_SERVICES.iter().find(|(old, _)| old == n)).map(|(_, new)| *new).collect(),
                    _ => vec![],
                };
                let from_old: Vec<Vec<String>> = old.iter().map(|new| new.split(' ').take(2).map(String::from).collect()).collect();
                let on: std::collections::BTreeSet<Vec<String>> = on_in_tree.chain(from_old.iter().cloned()).collect();
                if on.is_empty() {
                    return Ok(self.said("No services are turned on in the configuration: `set services <name> enable true` turns one on (`help <word>` finds it)."));
                }
                let fit = self.ui().width();
                let mut rows = Vec::new();
                for place in &on {
                    let mut help = self.tree.resolve(&[place.clone(), vec!["enable".into()]].concat()).map(|r| r.help.to_string()).unwrap_or_default();
                    // SSH: how TorqOS has it, as the configuration evaluates (modules/services.nix).
                    if place[1] == "openssh" {
                        let ssh = ssh_before(self.machine, &self.cache, &head)?.state;
                        help = if ssh.passwords { "SSH: passwords and keys, repeated wrong guesses blocked; root never logs in".into() } else { "SSH: keys only; root never logs in".into() };
                    }
                    rows.push((place.join(" "), help));
                }
                let mut out = format!("Services the configuration turns on:\n{}", crate::complete::table(&rows, fit));
                if !old.is_empty() {
                    let moves: Vec<String> = old.iter().map(|new| format!("`set {new}`")).collect();
                    let how = format!("Some come from the old list of services (services.json). To move them: {}, `delete torq services enabled`, then commit.", moves.join(", "));
                    out.push_str(&self.noted(&how));
                }
                Ok(out)
            }
            Op::ShowPackages { terms } => {
                // The search asks the Nix daemon, which refuses an agent's account (ADR-056): an agent is
                // given what torqcli itself knows, the names of this machine's nixpkgs, and told so.
                if crate::agent::is_agent(&self.me) {
                    return Ok(names_found(&self.tree.packages, &terms));
                }
                // What the configuration in effect installs, for everyone or for anyone.
                let head = self.repo.head()?;
                let active = self.configuration_of(&head)?;
                let installed = self
                    .whole()
                    .entries(&active)
                    .into_iter()
                    .filter(|(w, _)| w.as_slice() == ["environment", "systemPackages"] || (w.len() == 4 && w[0] == "users" && w[3] == "packages"))
                    .flat_map(|(_, v)| match v {
                        crate::tree::Val::One(p) => vec![p],
                        crate::tree::Val::Many(ps) => ps,
                    })
                    .collect();
                self.machine.search(&terms, &installed, self.fit)
            }
            Op::ShowVersion => {
                let head = self.repo.head()?;
                // The number is the running system's own (its os-release), so a machine made from an image says
                // it before any update; the lock's inputs give only dates (KNOWN-GAPS 6zzf).
                let software = match (self.machine.running_version(), self.software(&head)?) {
                    (Some(v), Some(inputs)) => format!("{v} ({inputs})"),
                    (Some(v), None) => format!("{v} (its flake.lock names no inputs)"),
                    (None, Some(inputs)) => inputs,
                    (None, None) => "(its flake.lock names no inputs)".into(),
                };
                Ok(crate::facts::version(&self.machine.facts()?, &software, &self.ui()))
            }
            Op::ShowUptime => {
                let all = self.machine.configurations(&self.repo, 1)?.configurations;
                let last = all.first().map(|c| {
                    let n = c.seq.map(|s| format!("#{s}, ")).unwrap_or_default();
                    format!("{n}{}, by {}: {}", c.date, c.who, crate::history::one_line(&c.what, usize::MAX))
                });
                Ok(crate::facts::uptime(&self.machine.facts()?, last.as_deref(), &self.ui()))
            }
            Op::ShowInterfaces { name } => crate::facts::interfaces(&self.machine.facts()?, name.as_deref()),
            Op::ShowStorage => Ok(crate::facts::storage(&self.machine.facts()?, &self.ui())),
            Op::ShowUsers => Ok(crate::facts::users(&self.machine.facts()?, &self.ui())),
            Op::ShowLedger { count } => self.machine.ledger(count.unwrap_or(20), self.fit),
            other => bail!("not an operational show: {other:?}"),
        }
    }

    /// The commit n changes back (`rollback <n>`'s numbering: 0 is the current one).
    /// 0 is what is active (HEAD), whatever the ledger says; the others are the ledger's.
    fn commit_at(&self, n: usize) -> Result<String> {
        if n == 0 {
            return self.repo.head();
        }
        let all = self.machine.configurations(&self.repo, n + 1)?.configurations;
        let c = all.get(n).with_context(|| format!("there is no configuration {n}: there are {} (0 to {}; `show system commit` lists them)", all.len(), all.len().saturating_sub(1)))?;
        if !self.repo.has_commit(&c.id)? {
            bail!("configuration {n} (commit {}) is no longer in the config repo", short(&c.id));
        }
        Ok(c.id.clone())
    }

    /// The configuration at commit `id`.
    fn configuration_of(&self, id: &str) -> Result<Data> {
        let files = self.repo.tree_files(&self.schema, id)?;
        data_of(&self.schema, &files)
    }

    /// What `?` dry-runs a line against for `<[Enter]>` (complete.rs): the candidate in configuration
    /// mode, the active configuration in operational mode; nothing, if it cannot be read.
    pub fn help_data(&mut self) -> Data {
        match self.mode {
            Mode::Configuration => self.candidate_data().ok(),
            Mode::Operational => self.repo.head().ok().and_then(|h| self.configuration_of(&h).ok()),
        }
        .unwrap_or_default()
    }

    /// The candidate's tree data.
    fn candidate_data(&mut self) -> Result<Data> {
        let base_source = self.base_source()?;
        let c = self.candidate()?;
        let source = c.source.clone().or(base_source);
        Ok(Data { config: c.config.clone(), settings: c.settings.clone(), attached: c.attached.clone(), source })
    }

    /// The software's source at the candidate's base (its flake.nix).
    fn base_source(&mut self) -> Result<Option<String>> {
        let base = self.candidate()?.base.clone();
        Ok(self.repo.file_at(&base, "flake.nix")?.and_then(|b| crate::software::source_of(&String::from_utf8_lossy(&b))))
    }

    /// Put the tree data back into the candidate (not saved yet).
    fn put_data(&mut self, d: Data) -> Result<()> {
        let c = self.candidate()?;
        (c.config, c.settings, c.attached, c.source) = (d.config, d.settings, d.attached, d.source);
        Ok(())
    }

    /// `help`: how to use torqcli; `help <command>`: that command and what may follow it; `help
    /// <words>`: the commands and settings whose names or descriptions have every word.
    fn help(&self, topic: &[String]) -> String {
        let fit = self.ui().width();
        let mode_name = |m: Mode| if m == Mode::Operational { "operational mode" } else { "configuration mode" };
        if topic.is_empty() {
            let rows: Vec<(String, String)> = crate::grammar::first_words(self.mode).into_iter().map(|(w, h)| (w.to_string(), h.to_string())).collect();
            let how = if self.mode == Mode::Operational { "`configure` edits the configuration" } else { "`commit` makes the candidate the machine's configuration; `exit` leaves" };
            return format!(
                "{}\nCommands:\n{}\n{}\n{}\n",
                crate::ui::hang("", &format!("torqcli, TorqOS's command line, in {} ({how}).", mode_name(self.mode)), Some(fit), fit),
                crate::complete::table(&rows, fit),
                crate::ui::hang("", "Anywhere: `?` lists what may come next, with what each is; Tab completes a word; a word may be shortened while it is the only one it could be (`sh sys al`). `help <command>` explains a command; `help <word>` searches the commands and settings.", Some(fit), fit),
                crate::ui::hang("", "Your agent: `show system agent` here; `torq ask \"<question>\"` at your shell.", Some(fit), fit),
            );
        }
        if let Some((line, help, next)) = crate::grammar::describe(self.mode, topic) {
            let rows: Vec<(String, String)> = next.into_iter().map(|(w, h)| (w, h.to_string())).collect();
            let after = if rows.is_empty() { String::new() } else { format!("What may follow:\n{}", crate::complete::table(&rows, fit)) };
            return format!("{}\n{after}", crate::ui::hang("", &format!("{line}: {help}."), Some(fit), fit));
        }
        // A search: every word found in a command's or a setting's name or its help (found_in); the
        // closest first.
        let terms: Vec<String> = topic.iter().map(|t| t.to_lowercase()).collect();
        let score = |name: &str, help: &str| -> Option<usize> { terms.iter().map(|t| found_in(t, name, help)).try_fold(0, |sum, s| s.map(|s| sum + s)) };
        let mut out = String::new();
        let other = if self.mode == Mode::Operational { Mode::Configuration } else { Mode::Operational };
        for m in [self.mode, other] {
            let mut found: Vec<(usize, String, String)> = crate::grammar::commands(m).into_iter().filter_map(|(l, h)| score(&l, h).map(|s| (s, l, h.to_string()))).collect();
            found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.len().cmp(&b.1.len())).then(a.1.cmp(&b.1)));
            let rows: Vec<(String, String)> = found.into_iter().map(|(_, l, h)| (l, h)).collect();
            if !rows.is_empty() {
                let heading = if m == self.mode { "Commands:".to_string() } else { format!("Commands in {}:", mode_name(m)) };
                out.push_str(&format!("{}{heading}\n{}", if out.is_empty() { "" } else { "\n" }, crate::complete::table(&rows, fit)));
            }
        }
        // What other systems call it, where it is here (`ssh`: services openssh), before the places.
        let usual: Vec<(String, String)> = crate::vocabulary::concepts_of(&terms).into_iter().map(|c| (c.place.to_string(), c.how.to_string())).collect();
        if !usual.is_empty() {
            out.push_str(&format!("{}On TorqOS:\n{}", if out.is_empty() { "" } else { "\n" }, crate::complete::table(&usual, fit)));
        }
        // Places first (a service, a section: what someone searching for "ssh" is looking for), then
        // single settings. A place is said by what turning it on does, else by what it holds.
        let mut places: Vec<(usize, String, String)> = Vec::new();
        let mut settings: Vec<(usize, String, String)> = Vec::new();
        let mut stack: Vec<(Vec<String>, &crate::nixos::Node)> = vec![(vec![], &self.tree.root)];
        while let Some((path, n)) = stack.pop() {
            if path.last().is_some_and(|w| w.starts_with('_')) || (!path.is_empty() && self.tree.fenced(&path)) {
                continue;
            }
            let name = path.join(" ");
            if let Some((_, help)) = &n.setting {
                // Closest first: the better each word is found, then the shorter path.
                if let Some(s) = score(&name, help) {
                    settings.push((usize::MAX - s, name.clone(), help.clone()));
                }
            } else if !path.is_empty() && !n.children.is_empty() && !path.last().is_some_and(|w| w.starts_with('<') || w == "*") {
                let help = n.children.get("enable").and_then(|e| e.setting.as_ref()).map(|(_, h)| h.clone()).unwrap_or_else(|| crate::nixos::section_help(n));
                if let Some(s) = score(&name, "") {
                    places.push((usize::MAX - s, name, help));
                }
            }
            for (w, c) in n.children.iter().rev() {
                stack.push(([path.clone(), vec![w.clone()]].concat(), c));
            }
        }
        let closest = |a: &(usize, String, String), b: &(usize, String, String)| a.0.cmp(&b.0).then(a.1.len().cmp(&b.1.len())).then(a.1.cmp(&b.1));
        places.sort_by(closest);
        settings.sort_by(closest);
        if !places.is_empty() {
            const PLACES: usize = 10;
            let rows: Vec<(String, String)> = places.iter().take(PLACES).map(|(_, p, h)| (p.clone(), h.clone())).collect();
            out.push_str(&format!("{}Places (edit <place>; ? there lists its settings):\n{}", if out.is_empty() { "" } else { "\n" }, crate::complete::table(&rows, fit)));
        }
        if !settings.is_empty() {
            const SHOWN: usize = 25;
            let rows: Vec<(String, String)> = settings.iter().take(SHOWN).map(|(_, p, h)| (p.clone(), h.clone())).collect();
            out.push_str(&format!("{}Settings (set <setting> <value>):\n{}", if out.is_empty() { "" } else { "\n" }, crate::complete::table(&rows, fit)));
            if settings.len() > SHOWN {
                out.push_str(&format!("  … and {} more: more words narrow it (help {} <word>)\n", settings.len() - SHOWN, topic.join(" ")));
            }
        }
        if out.is_empty() {
            return format!("{}\n", crate::ui::hang("", &format!("Nothing has \"{}\" in its name or description. `help` lists the commands; `?` lists what may come next.", topic.join(" ")), Some(fit), fit));
        }
        out
    }

    /// `request system secret …` (ADR-052). A person's own secret is theirs alone: no one else sets, reads or
    /// changes the rule of it; an administrator may delete its value (the broker asks their password).
    fn secret(&mut self, name: &str, user: Option<&str>, act: &crate::secrets::Act) -> Result<String> {
        use crate::secrets::Act;
        let theirs = user.is_some_and(|u| u != self.me);
        if theirs && *act != Act::Delete {
            bail!("{}'s secrets are theirs alone: no one else sets, reads or changes them", user.unwrap_or_default());
        }
        match act {
            Act::Set | Act::SetFile(_) | Act::Show => self.machine.secret_value(name, user, act, &self.me),
            Act::Delete => {
                let kept = self.machine.secrets_kept()?.contains(&(user.map(String::from), name.to_string()));
                let ruled = crate::secrets::read(&self.repo, &self.repo.head()?, user)?.contains_key(name);
                if !kept && !ruled {
                    bail!("there is no secret {name}{}", user.map(|u| format!(" of {u}'s")).unwrap_or_default());
                }
                // What cannot be undone is asked first (the review of 2026-12-18): a value deleted is gone.
                if kept {
                    let whose = user.map(|u| format!("{u}'s secret")).unwrap_or_else(|| "the secret".to_string());
                    if let Some(stop) = self.machine.ask(&format!("Delete the value of {whose} {name}? It cannot be brought back. ")).unless_no("deleted") {
                        return Ok(stop);
                    }
                }
                // The rule first: a commit declined, or refused, leaves the value as it was too, and nothing half done.
                let mut out = String::new();
                if ruled && theirs {
                    out.push_str(&format!("Its rule stays: {}'s to change.\n", user.unwrap_or_default()));
                } else if ruled {
                    out.push_str(&crate::secrets::changed(self.machine, &self.repo, name, user, act)?);
                }
                if kept {
                    match self.machine.secret_value(name, user, act, &self.me) {
                        Ok(said) => out.push_str(&said),
                        Err(e) if !out.is_empty() => bail!("{}but its value was not deleted: {e:#}", out),
                        Err(e) => return Err(e),
                    }
                }
                Ok(out)
            }
            _ => crate::secrets::changed(self.machine, &self.repo, name, user, act),
        }
    }

    /// The changes `request system snapshot delete` names (KNOWN-GAPS 6zzzl): a number as it is (the broker says
    /// if it has no snapshot), a span the snapshots there are in it; in the order named, each once.
    fn snapshots_named(&self, spans: &[(u64, u64)]) -> Result<Vec<u64>> {
        let there = if spans.iter().any(|(a, b)| a != b) { self.machine.snapshot_changes()? } else { Vec::new() };
        let mut out = Vec::new();
        for &(a, b) in spans {
            let mut found: Vec<u64> = if a == b { vec![a] } else { there.iter().copied().filter(|c| (a..=b).contains(c)).collect() };
            // Lowest first, whatever order the list came in (the broker's is newest first).
            found.sort_unstable();
            if found.is_empty() {
                bail!("no snapshot is from before a change from #{a} to #{b} (show system snapshots lists them)");
            }
            for c in found {
                if !out.contains(&c) {
                    out.push(c);
                }
            }
        }
        Ok(out)
    }

    fn request(&mut self, r: syntax::Request) -> Result<String> {
        match r {
            syntax::Request::Repair => self.machine.repair(),
            syntax::Request::Password { user } => self.machine.set_password(user.as_deref().unwrap_or(&self.me.clone())),
            syntax::Request::Revert { change } => self.machine.revert(change, &self.me),
            syntax::Request::Apply { proposal } => self.machine.apply_proposal(proposal, &self.me),
            syntax::Request::Decline { proposal } => self.machine.decline_proposal(proposal, &self.me),
            // The person's own agent, on their own socket: no change to the system, nothing for the broker.
            syntax::Request::AgentForget => {
                if let Some(stop) = self.machine.ask("Forget this conversation? It cannot be brought back. ").unless_no("forgotten") {
                    return Ok(stop);
                }
                crate::agent::client::Client::mine()?.forget()?;
                Ok(format!("{}\n", crate::agent::FORGOTTEN))
            }
            syntax::Request::AgentNew => {
                crate::agent::client::Client::mine()?.new_session()?;
                Ok("A new conversation. Your next question starts it; `show system agent sessions` lists them.\n".to_string())
            }
            syntax::Request::AgentSelect { id } => {
                let list = crate::agent::client::Client::mine()?.select(&id)?;
                Ok(format!("You are now in conversation {}. `show system agent sessions` lists them.\n", list.current))
            }
            syntax::Request::AgentRename { id, title } => {
                crate::agent::client::Client::mine()?.rename(&id, &title)?;
                Ok(format!("Named \"{}\" (your words: the model keeps them).\n", title.trim()))
            }
            syntax::Request::AgentDelete { id } => {
                if let Some(stop) = self.machine.ask(&format!("Delete conversation {id}? It cannot be brought back. ")).unless_no("deleted") {
                    return Ok(stop);
                }
                let list = crate::agent::client::Client::mine()?.delete(&id)?;
                Ok(format!("The conversation is deleted. You are now in conversation {}.\n", list.current))
            }
            syntax::Request::RemoteKey => self.machine.remote_key(),
            syntax::Request::DesktopSave => {
                let s = crate::app::sync_desktop(true)?;
                let mut out = match s.saved {
                    Some(seq) => format!("Saved your desktop in your configuration (change #{seq}).\n"),
                    None => "Your desktop is saved: nothing has changed since.\n".to_string(),
                };
                if s.applied > 0 {
                    out.push_str(&format!("{} settings from your configuration were put on this desktop.\n", s.applied));
                }
                if !s.failed.is_empty() {
                    out.push_str(&format!("! Could not put these on the desktop: {}\n", s.failed.join(", ")));
                }
                Ok(out)
            }
            syntax::Request::DesktopSaving { automatic } => {
                let how = if automatic { crate::desktop::Saving::Automatic } else { crate::desktop::Saving::Manual };
                crate::app::desktop_saving(how)
            }
            syntax::Request::RemoteClear => self.machine.remote_clear(&self.me),
            syntax::Request::LedgerAcknowledge => self.machine.acknowledge(&self.me),
            syntax::Request::RestoreData { change, path } => self.machine.restore_data(change, &path, &self.me),
            syntax::Request::SnapshotTake => self.machine.snapshot_take(&self.me),
            syntax::Request::BackupKey { name } => self.machine.backup_key(&name, &self.me),
            syntax::Request::Secret { name, user, act } => self.secret(&name, user.as_deref(), &act),
            syntax::Request::SecretApproval(a) => {
                use crate::secrets::Approval;
                match &a {
                    Approval::Grant { user: Some(u), .. } if *u != self.me => bail!("{u}'s secrets are theirs alone: you let your agent use your own, or a system secret it is named for"),
                    Approval::Revoke { user: Some(u), .. } if *u != self.me => bail!("{u}'s grants are theirs to end: you end what you gave, of your own secret or of a system secret"),
                    // No `user`: the system's secret, as every command of a secret reads. Where there is none of that
                    // name and the person has one of their own, the line they meant is said.
                    Approval::Grant { name: n, user: None, .. } | Approval::Revoke { name: Some(n), user: None } if !crate::secrets::read(&self.repo, &self.repo.head()?, None)?.contains_key(n) && crate::secrets::read(&self.repo, &self.repo.head()?, Some(&self.me))?.contains_key(n) => {
                        bail!("the system has no secret {n}; you have one of your own by that name: request system secret {} user {}", a.line(), self.me)
                    }
                    _ => {}
                }
                self.machine.secret_approval(&a)
            }
            syntax::Request::Restore { name, snapshot, path } => self.machine.restore_backup(&name, snapshot.as_deref(), &path, &self.me),
            syntax::Request::SnapshotDelete { changes } => {
                let changes = self.snapshots_named(&changes)?;
                self.machine.snapshot_delete(&changes, &self.me)
            }
            syntax::Request::Pull => self.pull(),
            syntax::Request::Update { all, detail } => {
                let _detail = Detailed::on(self.machine, detail);
                let loaded = self.update(all)?;
                self.offer_install(loaded)
            }
            syntax::Request::SoftwareRollback { n, detail } => {
                let _detail = Detailed::on(self.machine, detail);
                let loaded = self.software_rollback(n)?;
                self.offer_install(loaded)
            }
        }
    }

    /// `clear system commit`: cancel the commit scheduled with `commit at`, after asking.
    fn clear_commit(&mut self) -> Result<String> {
        let s = match self.machine.scheduled()?.as_slice() {
            [] => return Ok(self.said("No commit is scheduled.")),
            [s] => s.clone(),
            more => bail!("{} commits are scheduled (a ledger from elsewhere?): `show system commit` lists them", more.len()),
        };
        let by = s.by.as_deref().unwrap_or("?");
        let q = format!("Cancel the commit scheduled for {} by {by} (#{}): {}? ", s.when, s.seq, crate::history::one_line(&s.reason, 80));
        if let Some(stop) = self.machine.ask(&q).go_on("cancelled")? {
            return Ok(stop);
        }
        let n = self.machine.cancel_scheduled(s.seq, &self.me)?;
        Ok(self.said(&format!("commit at {} cancelled (#{n})", s.when)))
    }

    /// After `request system update` or `request system software rollback <n>` loaded software (`loaded`
    /// says what): in operational mode, with a person at the terminal, and the software the candidate's
    /// only change, they are asked whether to install it now — yes commits it (one check, the password
    /// a system change asks); no leaves it in the candidate. Anything else is load-only, as in
    /// configuration mode and in scripts: the candidate's other changes are never committed by
    /// surprise.
    fn offer_install(&mut self, loaded: String) -> Result<String> {
        if self.mode != Mode::Operational || self.from_configuration || !self.asks || self.candidate()?.lock.is_none() {
            return Ok(loaded);
        }
        // The first update of an image's own TorqOS moves it to the releases too (its flake.nix): a
        // change to read in full first.
        if self.base_source()?.as_deref().is_some_and(crate::software::image_own) {
            return Ok(loaded);
        }
        // So does the first update of a machine at the releases' earlier address (its source moves).
        if let Some(old) = self.base_source()? {
            if self.machine.releases()?.moved(&old).is_some() {
                return Ok(loaded);
            }
        }
        let base = self.candidate()?.base.clone();
        if base != self.repo.head()? {
            return Ok(loaded);
        }
        let a = self.against()?;
        let changes = a.changes(&self.schema)?;
        if changes.is_empty() {
            return Ok(loaded);
        }
        if changes.iter().any(|(p, _, _)| p != "flake.lock") {
            return Ok(loaded + &self.said("The candidate also holds other changes, not yet committed: so this waits to be installed with them, by `configure`, `show | compare`, `commit`."));
        }
        match self.machine.ask(&format!("{loaded}{}", self.ui().line("", "Install it now? "))) {
            Answer::Yes => self.commit_as(CommitOptions::default(), true),
            // (`torqcli <command>`: its candidate is its own, gone when it ends.)
            Answer::No if self.saved.is_none() => Ok(self.said("Not installed, and not kept: this run's candidate ends with it (in the shell, an update waits in your candidate for `configure; commit`).")),
            Answer::No => Ok(self.said("Not installed: it stays in the candidate, and `configure; commit` installs it later.")),
            Answer::NobodyToAsk => Ok(loaded),
        }
    }

    /// `request system update [all]`: the newest TorqOS (with `all`, every input) into the candidate.
    fn update(&mut self, all: bool) -> Result<String> {
        let base = self.candidate()?.base.clone();
        let source = self.base_source()?;
        // The releases under an earlier name (a machine installed before they moved): the same releases, checked
        // the same; the update moves the source to their name now, in the candidate, to read before commit
        // (ADR-028, amended 2026-11-12).
        let moving = match &source {
            Some(old) => self.machine.releases()?.moved(old).map(|to| (old.clone(), to)),
            None => None,
        };
        // With a new source in the candidate, the update is of that source (its flake.nix as it will be).
        let new = match self.candidate()?.source.clone() {
            Some(url) if Some(&url) != source.as_ref() => {
                let flake = self.repo.file_at(&base, "flake.nix")?.context("this machine has no flake.nix")?;
                let flake = crate::software::with_source(&String::from_utf8(flake).context("flake.nix is not text")?, &url)?;
                step(self.machine, "Locking the newest software of the new source", || self.machine.lock_with(&base, &flake, all))?
            }
            // An image's own TorqOS has no newer version: the first update moves the machine to the
            // releases (ADR-028), as `set system software torq source` would.
            _ if source.as_deref().is_some_and(crate::software::image_own) => {
                let releases = self.machine.releases()?.url;
                let mut d = self.candidate_data()?;
                d.source = Some(releases.clone());
                let shown = self.lock_source(&releases, all)?;
                self.put_data(d)?;
                self.save()?;
                let moved = self.said(&format!("This machine runs the TorqOS it was installed with: the update moves it to TorqOS's releases ({releases})."));
                return Ok(format!("{moved}{shown}"));
            }
            _ if moving.is_some() => {
                let (old, to) = moving.context("the releases' address")?;
                let mut d = self.candidate_data()?;
                d.source = Some(to.clone());
                let shown = self.lock_source(&to, all)?;
                self.put_data(d)?;
                self.save()?;
                let moved = self.said(&format!("TorqOS's releases have a new address: the update moves this machine's source from {old} to {to} (the same releases, signed by the same key)."));
                return Ok(format!("{moved}{shown}"));
            }
            _ => step(self.machine, "Locking the newest software", || self.machine.update_lock(&base, all))?,
        };
        let signed = self.release_signed(&new)?;
        Ok(format!("{}{signed}", self.load_software(new, "This machine has the newest software: nothing to load.")?))
    }

    /// `set system software torq source <url>`: lock that source (the newest it has; with `all`,
    /// every input too), as `request system update` locks the current one, into the candidate.
    fn lock_source(&mut self, url: &str, all: bool) -> Result<String> {
        let base = self.candidate()?.base.clone();
        let flake = self.repo.file_at(&base, "flake.nix")?.context("this machine has no flake.nix")?;
        let flake = crate::software::with_source(&String::from_utf8(flake).context("flake.nix is not text")?, url)?;
        let lock = step(self.machine, "Locking the newest software of the source", || self.machine.lock_with(&base, &flake, all))?;
        let signed = self.release_signed(&lock)?;
        let base_lock = self.repo.file_at(&base, "flake.lock")?;
        let shown = software_compare(base_lock.as_deref(), &Some(lock.clone()), &self.versions(&base)?);
        self.candidate()?.lock = Some(lock);
        Ok(format!("{shown}{signed}{}", self.said("The new source is locked into the candidate: `commit` installs it.")))
    }

    /// If `lock` takes TorqOS from the releases, the release key's word on that commit (ADR-028): one
    /// it did not sign is refused, before anything is loaded. The version it holds is kept with the
    /// candidate, for `show | compare` and `commit` to show (audit A3).
    fn release_signed(&mut self, lock: &str) -> Result<String> {
        let releases = self.machine.releases()?;
        let Some(rev) = crate::software::release_commit(lock, &releases).map_err(|why| anyhow::anyhow!("refused: {why}"))? else { return Ok(String::new()) };
        // At their address now, whichever name the lock has them by: the same repository.
        let repo = releases.fetch_url();
        let signed = step(self.machine, "Checking the release's signature", || self.machine.check_release(&repo, &rev))?;
        let version = signed.version.filter(|v| crate::release::is_version(&v.number));
        let named = version.as_ref().map(|v| format!(" (TorqOS {})", shown_version(v))).unwrap_or_default();
        self.candidate()?.release = version.map(|v| candidate::Release { rev: rev.clone(), version: v });
        Ok(self.said(&format!("TorqOS release {}{named}: signed by the TorqOS release key.", short(&rev))))
    }

    /// The versions a comparison of software against commit `base` can name: the running one only
    /// if `base` is the configuration in effect (else the old lock is not what runs), and the release
    /// the candidate's software was checked as.
    fn versions(&mut self, base: &str) -> Result<Versions> {
        let running = if self.repo.head()? == base { self.machine.running_version() } else { None };
        Ok(Versions { running, release: self.candidate()?.release.clone() })
    }

    /// `request system pull` (ADR-036): the configuration waiting on the remote — its `incoming`
    /// branch — into the candidate, to read (`show | compare`) and commit, or not. Its settings and
    /// its config files; never this machine's hardware file (hardware does not travel), never its
    /// software (`flake.nix`, `flake.lock`: `request system update` is how software changes).
    /// Nothing is applied: the commit is the person's, as any other.
    fn pull(&mut self) -> Result<String> {
        const HARDWARE: &str = "hardware-configuration.nix";
        let Some(id) = self.machine.fetch_incoming()? else {
            return Ok(self.said("The remote has no incoming configuration (its branch `incoming`): nothing to pull."));
        };
        let base = self.repo.head()?;
        let before = self.pending()?;
        let mut c = Candidate::from_repo(&self.repo, &self.schema, &id)?;
        c.base = base.clone();
        // This machine's hardware, where it is attached here, and nowhere else.
        let here = Candidate::from_repo(&self.repo, &self.schema, &base)?;
        for files in c.attached.values_mut() {
            files.remove(HARDWARE);
        }
        c.attached.retain(|_, f| !f.is_empty());
        for place in here.attached.iter().filter(|(_, f)| f.contains(HARDWARE)).map(|(p, _)| p) {
            c.attached.entry(place.clone()).or_default().insert(HARDWARE.to_string());
        }
        // The remote's config files, where they differ from this machine's; this machine's that the
        // remote has not, gone.
        let theirs: std::collections::BTreeSet<&String> = crate::attach::files(&c.attached).filter(|f| f.as_str() != HARDWARE).collect();
        for f in &theirs {
            let remote = self.repo.file_at(&id, f)?.map(String::from_utf8).transpose().with_context(|| format!("{f}: not text"))?;
            // A file newly attached is shown whole, even if its text is here already (detached, kept):
            // what will be imported is what the person reads (the review of pull).
            let attached_here = crate::attach::files(&here.attached).any(|h| h == *f);
            if !attached_here || remote != self.repo.file_at(&base, f)?.map(String::from_utf8).transpose()? {
                c.nix.insert(f.to_string(), remote);
            }
        }
        for f in crate::attach::files(&here.attached).filter(|f| f.as_str() != HARDWARE && !theirs.contains(f)) {
            c.nix.insert(f.clone(), None);
        }
        self.candidate = Some(c);
        self.save()?;
        let after = self.pending()?;
        let what = match after {
            0 => "it is the same as the configuration in effect".to_string(),
            n => format!("{} from the configuration in effect (`show | compare` lists them; `commit` makes it the machine's)", changes(n)),
        };
        let discarded = if before > 0 { format!(" (The candidate's {} before it were discarded.)", changes(before)) } else { String::new() };
        Ok(self.said(&format!(
            "Loaded the remote's incoming configuration ({}): {what}. Kept as this machine's own: its hardware file and its software. \
             Its boot and file-system settings, and its config files, come with it: read them.{discarded}",
            short(&id)
        )))
    }

    /// `request system software rollback <n>`: commit n's software into the candidate.
    fn software_rollback(&mut self, n: usize) -> Result<String> {
        if self.candidate()?.source.clone().is_some_and(|s| Some(s) != self.base_source().ok().flatten()) {
            bail!("the candidate changes where TorqOS comes from: an earlier configuration's software is of another source (`rollback 0` starts over)");
        }
        let id = self.commit_at(n)?;
        // A lock belongs to the flake.nix it was committed with: configuration n's, if TorqOS came from
        // elsewhere then, is not this one's (audit of 2026-10-31).
        let then = self.repo.file_at(&id, "flake.nix")?.and_then(|b| crate::software::source_of(&String::from_utf8_lossy(&b)));
        let now = self.base_source()?;
        if then != now {
            bail!(
                "configuration {n}'s software came from {}, not {}: a lock belongs to its source (set the source back first)",
                then.as_deref().unwrap_or("(a flake.nix TorqOS does not read)"),
                now.as_deref().unwrap_or("?")
            );
        }
        let lock = self.repo.file_at(&id, "flake.lock")?.with_context(|| format!("configuration {n} has no flake.lock"))?;
        let lock = String::from_utf8(lock).with_context(|| format!("configuration {n}'s flake.lock is not text"))?;
        self.load_software(lock, &format!("Configuration {n} has this machine's software already: nothing to load."))
    }

    /// Put `lock` in the candidate as its software and say what it changes (or `same`, if nothing).
    fn load_software(&mut self, lock: String, same: &str) -> Result<String> {
        if serde_json::from_str::<serde_json::Value>(&lock).map_or(true, |v| !v.is_object()) {
            bail!("that flake.lock is not JSON; nothing loaded");
        }
        let head = self.repo.head()?;
        let base = self.candidate()?.base.clone();
        let base_lock = self.repo.file_at(&base, "flake.lock")?;
        let shown = software_compare(base_lock.as_deref(), &Some(lock.clone()), &self.versions(&base)?);
        let c = self.candidate()?;
        let had = c.lock.is_some();
        c.lock = (!shown.is_empty()).then_some(lock);
        self.save()?;
        let mut out = match (shown.is_empty(), had) {
            (true, false) => self.said(same),
            (true, true) => format!("{}{}", self.said(&same.replace(": nothing to load", "")), self.said("The software loaded into the candidate before is dropped.")),
            (false, _) => format!("{shown}{}", self.said("Loaded into the candidate: `commit` (in configuration mode) installs it.")),
        };
        if base != head {
            out.push_str(&self.said(&format!(
                "The configuration has changed since your candidate was started ({} → {}): `commit` will be \
                 refused; `rollback 0` starts over (without this software), then load it again.",
                short(&base),
                short(&head)
            )));
        }
        Ok(out)
    }

    /// What the candidate changes from its base (`| display diff`: as the raw diff of the files).
    fn compare(&mut self, with: Option<usize>, display: Option<Display>) -> Result<String> {
        let a = match with {
            Some(n) => {
                let id = self.commit_at(n)?;
                self.against_at(&id)?
            }
            None => self.against()?,
        };
        if display == Some(Display::Diff) {
            let scratch = tempfile::tempdir()?;
            return candidate::unified_diff(scratch.path(), &a.changes(&self.schema)?);
        }
        // As on a network device: from `[edit networking]`, what changes there and below it.
        let out = sections_under(&a.compare(&self.whole())?, &self.edit);
        if out.is_empty() {
            let here = if self.edit.is_empty() { String::new() } else { " here".into() };
            let what = with.map_or("the configuration in effect".to_string(), |n| format!("configuration {n} (rollback {n})"));
            return Ok(self.said(&format!("No changes{here}: the candidate is {what}.")));
        }
        Ok(out)
    }

    fn rollback(&mut self, n: usize) -> Result<String> {
        let id = self.commit_at(n)?;
        // A configuration, not software: what the candidate had loaded (`request system update`) stays —
        // except for `rollback 0`, which starts over.
        // The software's source is the base's after it (a configuration, not software), so a lock made for
        // another source is dropped with it: a lock always belongs to the flake.nix it is committed with.
        let other_source = self.candidate()?.source.clone().is_some_and(|s| Some(s) != self.base_source().ok().flatten());
        let kept = if n == 0 || other_source { None } else { self.candidate()?.lock.clone() };
        let before = self.pending()?;
        let mut c = Candidate::from_repo(&self.repo, &self.schema, &id)?;
        c.lock = kept.clone();
        self.candidate = Some(c);
        self.save()?;
        let after = self.pending()?;
        let mut out = match (n, after) {
            (0, _) if before == 0 => "No changes to discard: the candidate is the configuration in effect.".to_string(),
            (0, _) => format!("Discarded {}: the candidate is the configuration in effect.", changes(before)),
            (_, 0) => format!("Loaded configuration {n}: it is the same as the configuration in effect."),
            (_, a) => format!("Loaded configuration {n}: {} from the configuration in effect (`show | compare` lists them; `commit` makes it the machine's).", changes(a)),
        };
        if kept.is_some() {
            out.push_str(" The software loaded into the candidate is kept.");
        }
        Ok(self.said(&out))
    }

    /// `rollback <n> <path>`: the place `path` (from where configuration mode is) put back as
    /// configuration n has it, the rest of the candidate as it is (n = 0: one change undone).
    fn rollback_part(&mut self, n: usize, path: &[String]) -> Result<String> {
        let here = self.here(path);
        let then = self.configuration_of(&self.commit_at(n)?)?;
        let mut d = self.candidate_data()?;
        let before = self.pending()?;
        let whole = self.whole();
        let at = self.tree.locate(&here).map(|l| l.0).unwrap_or_else(|_| here.clone());
        // Out, as the candidate has it; in, as configuration n has it.
        whole.delete(&mut d, &here)?;
        for (words, value) in whole.entries(&then).into_iter().filter(|(w, _)| w.starts_with(&at)) {
            let value: Vec<String> = match value {
                crate::tree::Val::One(v) => vec![v],
                crate::tree::Val::Many(v) => [vec!["[".to_string()], v, vec!["]".to_string()]].concat(),
            };
            whole.set(&mut d, &[words, value].concat())?;
        }
        self.put_data(d)?;
        self.save()?;
        let after = self.pending()?;
        let which = if n == 0 { "the configuration in effect".to_string() } else { format!("configuration {n}") };
        let what = match before.saturating_sub(after) {
            0 if before == after => "it already was".to_string(),
            k => format!("{} undone", changes(k)),
        };
        Ok(self.said(&format!("Put back {} as {which} has it: {what}.", at.join(" "))))
    }

    /// The configuration's Nix files (as `file list` lists them: the candidate's in configuration mode).
    pub fn nix_files(&mut self) -> Vec<String> {
        self.file(FileAction::List, None).map(|out| out.lines().map(|l| l.trim().to_string()).filter(|l| l.ends_with(".nix")).collect()).unwrap_or_default()
    }

    /// How many changes the candidate holds (Against::count).
    fn pending(&mut self) -> Result<usize> {
        let a = self.against()?;
        a.count(&self.whole())
    }

    /// Whether the candidate differs from its base.
    pub fn uncommitted(&mut self) -> Result<bool> {
        if self.candidate.is_none() && self.saved.as_ref().is_none_or(|p| !p.exists()) {
            return Ok(false);
        }
        let a = self.against()?;
        Ok(!a.changes(&self.schema)?.is_empty())
    }

    /// The candidate and what it is based on, read once.
    fn against(&mut self) -> Result<Against> {
        let base = self.candidate()?.base.clone();
        self.against_at(&base)
    }

    /// The candidate and the configuration at commit `base` (its own base, or another one:
    /// `show | compare rollback <n>`), read once.
    fn against_at(&mut self, base: &str) -> Result<Against> {
        let data = self.candidate_data()?;
        let base = base.to_string();
        let (own, new_lock, mut nix) = {
            let c = self.candidate()?;
            (c.base.clone(), c.lock.clone(), c.nix.clone())
        };
        // Against another configuration, the candidate is its edits on top of its own base: its
        // config files and software as the base has them, where it has not changed them.
        let new_lock = if base == own { new_lock } else { new_lock.or(self.repo.file_at(&own, "flake.lock")?.map(|l| String::from_utf8_lossy(&l).into_owned())) };
        if base != own {
            let paths: std::collections::BTreeSet<String> = self.repo.paths(&own)?.into_iter().chain(self.repo.paths(&base)?).filter(|p| p.ends_with(".nix") && p != "flake.nix").collect();
            for p in paths {
                if !nix.contains_key(&p) {
                    let text = self.repo.file_at(&own, &p)?.map(|b| String::from_utf8(b).with_context(|| format!("{p}: not text"))).transpose()?;
                    nix.insert(p, text);
                }
            }
        }
        let files = self.repo.tree_files(&self.schema, &base)?;
        let lock = self.repo.file_at(&base, "flake.lock")?;
        let base_nix = nix.keys().map(|p| Ok((p.clone(), self.repo.file_at(&base, p)?))).collect::<Result<_>>()?;
        let versions = self.versions(&base)?;
        Ok(Against { base, files, lock, data, new_lock, nix, base_nix, versions })
    }

    /// The check of `files` on `base`: `commit check`'s kept result if it is of exactly these (true:
    /// reused), else one evaluation — and, if SSH is on after it and the change can touch SSH
    /// (`ssh_relevant`), SSH before it (kept by commit, evalcache.rs).
    fn checked(&mut self, base: &str, files: &[(String, Option<String>)], ssh_relevant: bool) -> Result<(Checked, bool)> {
        let key = check_key(base, files);
        if let Some(c) = self.candidate()?.checked.clone().filter(|c| c.key == key) {
            if self.machine.detail() {
                self.machine.show("Evaluating the configuration: not again — `commit check` evaluated these same changes");
            }
            return Ok((c, true));
        }
        let m = self.machine;
        let result = step(m, "Evaluating the configuration, as the broker will build it", || m.evaluate(base, files))?;
        // A tree file the configuration does not read would commit and change nothing: a flake.nix
        // that does not pass `configDir` to torq.lib.mkSystem (as `torq pkg` checked).
        if files.iter().any(|(p, _)| p != "flake.lock") && !result.reads_tree {
            bail!("{NOT_READ}");
        }
        let before = if ssh_relevant && result.ssh.state.on { Some(ssh_before(m, &self.cache, base)?) } else { None };
        Ok((Checked { key, result, before }, false))
    }

    /// Whether the change can touch who logs in over SSH: any system-tier change can (a software update
    /// too: TorqOS's own modules may change how SSH is set up; audit of 2026-10-31) — only a person's
    /// own data files cannot.
    fn ssh_relevant(&self, files: &[(String, Option<String>)]) -> bool {
        files.iter().any(|(p, _)| self.schema.tier_of(p) != Some("user"))
    }

    /// After a commit of `files` on `base`: SSH as the commit has it, kept under the commit the broker
    /// made — only if HEAD is that commit (its parent `base`, its files these), so the next commit
    /// need not evaluate the state before it.
    fn keep_after(&self, base: &str, files: &[(String, Option<String>)], ssh: &SshFacts) {
        let Ok(head) = self.repo.head() else { return };
        let ours = self.repo.parent_of(&head).ok().flatten().as_deref() == Some(base)
            && files.iter().all(|(p, c)| self.repo.file_at(&head, p).ok() == Some(c.as_ref().map(|c| c.as_bytes().to_vec())));
        if ours {
            self.cache.put(&head, ssh);
        }
    }

    fn commit(&mut self, o: CommitOptions) -> Result<String> {
        self.commit_as(o, false)
    }

    /// `commit`; `asked`: a person has just said yes to installing what it commits (the question after
    /// `request system update`), having seen what it changes — asked again only if there is more to
    /// read than that (SSH, warnings, notices).
    fn commit_as(&mut self, o: CommitOptions, asked: bool) -> Result<String> {
        let s = self.schema.clone();
        let head = self.repo.head()?;
        let a = self.against()?;
        let base = a.base.clone();
        let changes = a.changes(&s)?;
        let files: Vec<(String, Option<String>)> = changes.iter().map(|(p, _, n)| (p.clone(), n.clone())).collect();
        let ssh_relevant = self.ssh_relevant(&files);
        if o.check {
            if base != head {
                bail!("the configuration has changed since your candidate was started: `rollback 0` starts over");
            }
            // The rules between settings, as `commit` applies them.
            crate::whole::software_allowed(&a.data)?;
            // An agent's account evaluates nothing (ADR-056): its check is the broker's, at its commit.
            if crate::agent::is_agent(&self.me) {
                return Ok(self.said("not checked here: TorqOS checks an agent's change when it is proposed (commit), and says what it found"));
            }
            let (checked, reused) = self.checked(&base, &files, ssh_relevant)?;
            let warned = self.warned(&checked.result.warnings);
            let again = if reused { self.said("As the last `commit check` of these same changes found (not evaluated again):") } else { String::new() };
            // Kept with the candidate: a `commit` of exactly these changes uses it. (Not kept — another
            // session changed or holds the candidate — is no failure: that commit evaluates again.)
            if !reused {
                self.candidate()?.checked = Some(checked);
                let _ = self.save();
            }
            return Ok(format!("{again}{warned}{}", self.said("configuration check succeeds")));
        }
        // `commit at`: the time first, so that nobody approves a change for a time that is refused.
        if o.at.is_some() && changes.is_empty() {
            bail!("nothing to commit at a time: the candidate changes nothing");
        }
        let at = o.at.as_deref().map(|t| self.machine.commit_time(t)).transpose()?;
        // One at a time: said before anything is evaluated, asked, or a password typed.
        if at.is_some() {
            if let Some(s) = self.machine.scheduled()?.into_iter().find(|s| !s.late) {
                bail!("a commit is already scheduled for {} (#{}, by {}): one at a time; `clear system commit` cancels it", s.when, s.seq, s.by.as_deref().unwrap_or("?"));
            }
        }
        // A commit confirmed waiting freezes every other change (the broker refuses them): say so
        // before evaluating, asking or proposing anything.
        let waiting = self.machine.pending_confirm()?;
        if changes.is_empty() {
            let Some(w) = waiting else { return Ok(self.said("commit complete (no changes)")) };
            if o.confirm.is_some() {
                bail!("change #{} is already waiting for confirmation until {}: `commit` confirms it", w.seq, w.deadline);
            }
            // As on network devices: committing again within the window confirms it — but only its author may.
            if w.by.as_deref().is_some_and(|by| by != self.me) {
                bail!("change #{} is waiting for {} to confirm it; it rolls back at {} unless they do", w.seq, w.by.as_deref().unwrap_or("?"), w.deadline);
            }
            let n = self.machine.confirm()?;
            return Ok(self.said(&format!("commit complete: change #{} confirmed (#{n})", w.seq)) + &self.needs_note(false));
        }
        if let Some(w) = waiting {
            bail!(
                "change #{} (commit confirmed) is waiting until {}: nothing else can change until it is confirmed \
                 (`commit` with no changes) or rolled back",
                w.seq, w.deadline
            );
        }
        if base != head {
            bail!(
                "the configuration has changed since your candidate was started ({} → {}): \
                 `rollback 0` starts over from the current configuration",
                short(&base),
                short(&head)
            );
        }
        crate::whole::software_allowed(&a.data)?;
        let tier = self.tier_of(&changes);
        // A person approves at a terminal: a system change, and a change to someone else's folder.
        let others = self.others_folders(&changes);
        // The agent proposes, and a person applies (ADR-040, ADR-041): its commit stops at the
        // proposal — there is no one here to ask, and nothing it could approve. Nothing is evaluated
        // here (ADR-056): the agent's account is refused at the Nix daemon, so the broker has the
        // change checked itself, and its answer is what is said.
        // By its name (`torq-agent-<someone>`), as convenience: the broker is the authority — it refuses an
        // agent's apply whatever torqcli does here.
        if crate::agent::is_agent(&self.me) {
            if o.confirm.is_some() {
                bail!("not proposed: the agent proposes, and a commit confirmed is a person's to make");
            }
            if at.is_some() {
                bail!("not proposed: the agent proposes, and a commit at is a person's to approve");
            }
            let compare = a.compare(&self.whole())?;
            let scratch = tempfile::tempdir()?;
            let diff = candidate::unified_diff(scratch.path(), &changes)?;
            let reason = crate::history::one_line(&o.comment.clone().unwrap_or_else(|| summary(&compare)), usize::MAX);
            self.may_write()?;
            let proposed = self.machine.propose(&diff, &base, &reason)?;
            let kept = self.discard_committed();
            let seq = proposed.seq;
            let (warned, checked) = match &proposed.check {
                Some(ProposalCheck::Valid(warnings)) => (self.warned(warnings), " TorqOS checked it first: the configuration is valid with it.".to_string()),
                Some(ProposalCheck::NotChecked(why)) => (String::new(), format!(" It could not be checked first ({}): it may fail when applied.", crate::history::one_line(why, 200))),
                None => (String::new(), String::new()),
            };
            let said = format!("proposed as #{seq}: a person applies it (request system apply {seq}).{checked}");
            return Ok(warned + &self.said(&said) + &kept);
        }
        // `commit at` lands later, by its schedule: evaluated here, as the person, before it is approved. Any other
        // commit is evaluated once, by the broker, after the password (ADR-069), and what that finds is read then.
        let early = match at {
            Some(_) => Some(self.checked(&base, &files, ssh_relevant)?),
            None => None,
        };
        let warned = match &early {
            Some((checked, reused)) => {
                let note = if *reused { self.said("The candidate is as `commit check` checked it: that check's result is used, not evaluated again.") } else { String::new() };
                note + &self.warned(&checked.result.warnings)
            }
            None => String::new(),
        };
        let compare = a.compare(&self.whole())?;
        let mut shown: String = compare.lines().map(|l| format!("{}\n", crate::history::clean(l))).collect();
        // What there is to read beyond the comparison starts here.
        let compared = shown.len();
        // The comparison as it is; the sentences around it fit the window (ui.rs).
        let ui = self.ui();
        // SSH admits keys only unless passwords are allowed (modules/services.nix, however it is turned
        // on): keys only and none, nobody could log in; with some, approving it approves exactly those
        // (as the changed configuration has them). Whether this turns SSH on is read from the
        // evaluated configurations, before (kept by commit, or evaluated) and after: every way counts.
        if let (true, Some((checked, _))) = (ssh_relevant, &early) {
            let (m, cache) = (self.machine, self.cache.clone());
            let before = checked.before.clone();
            let before = || match before {
                Some(b) => Ok(b),
                None => ssh_before(m, &cache, &base),
            };
            shown.push_str(&ssh_review(self.machine, before, &checked.result.ssh, "committed", &ui)?);
        }
        // How the machine boots: a mistake shows only at the next restart (no `commit confirmed` timer runs
        // on a system that does not come up), so say so before anyone approves it.
        let section = |l: &str| l.strip_prefix("[edit ").and_then(|s| s.strip_suffix(']')).and_then(|s| s.split(' ').next()).map(String::from);
        let boots = compare.lines().filter_map(section).any(|top| matches!(top.as_str(), "fileSystems" | "boot" | "swapDevices"))
            || files.iter().any(|(p, _)| p == "hardware-configuration.nix");
        // A folder as the source: the approval is of its content as it is now (the lock's hash).
        if a.data.source.as_deref().is_some_and(crate::software::writable_folder) && files.iter().any(|(p, _)| p == "flake.nix" || p == "flake.lock") {
            shown.push_str(&format!("{}\n", ui.line("! ", "TorqOS comes from a folder (path:): whoever can write to it decides what the next `request system update` installs.")));
        }
        if boots {
            shown.push_str(&format!("{}\n", ui.line("! ", "This changes how the machine starts (file systems, boot): a mistake shows only at the next restart, where `commit confirmed` cannot undo it; the earlier configurations stay in the boot menu.")));
        }
        // What the configuration warns of (NixOS's `warnings`), with what is approved.
        shown.push_str(&warned);
        let asks = match (tier, others.is_empty()) {
            ("system", _) => Some("This changes the system (all users).".to_string()),
            (_, false) => Some(format!("This changes the settings of: {}.", others.join(", "))),
            _ => None,
        };
        // Already approved (the install question): asked again only with what it did not show.
        let more = shown[compared..].to_string();
        let why = asks.clone().filter(|_| !asked || !more.trim().is_empty());
        let shown = if asked { more } else { shown };
        // Asked: the warnings were shown with the question; not asked, they come with the outcome.
        let warned = if why.is_some() { String::new() } else { warned };
        if let Some(why) = why {
            let commit = at.as_ref().map_or("Commit?".to_string(), |(_, local)| format!("Commit at {local}?"));
            if let Some(stop) = self.machine.ask(&format!("{shown}{} ", ui.line("", &format!("{why} {commit}")))).go_on("committed")? {
                return Ok(stop);
            }
        }
        let (confirm, comment) = (o.confirm, o.comment);
        let scratch = tempfile::tempdir()?;
        let diff = candidate::unified_diff(scratch.path(), &changes)?;
        // One line of text, as the broker takes it (a tab or an escape typed in a comment: shown, not sent).
        let reason = crate::history::one_line(&comment.unwrap_or_else(|| summary(&compare)), usize::MAX);
        // Checked again after the question, which may have waited: another session may hold the
        // candidate now, or have changed it.
        self.may_write()?;
        // Approved now, applied then: the candidate is done with (it is the proposal now).
        if let Some((utc, local)) = at {
            let seq = self.machine.commit_at(&diff, &base, tier, &reason, &utc)?;
            self.discard()?;
            return Ok(warned + &self.said(&format!("commit at {local} scheduled (#{seq}): it lands then unless the configuration changes first; `clear system commit` cancels it")));
        }
        // What the broker's one evaluation found (ADR-069): refused as before where nobody could log in over SSH, or
        // the configuration does not read the tree; SSH's keys and the warnings shown, and asked about again only
        // where there was a question and there is something to read; otherwise said with the outcome.
        let (m, cache) = (self.machine, self.cache.clone());
        let reads_files = files.iter().any(|(p, _)| p != "flake.lock");
        let (mut after, mut said, mut declined) = (None, String::new(), None);
        let mut review = |found: Option<&Evaluated>| -> Result<bool> {
            let Some(found) = found else { return Ok(true) };
            if reads_files && !found.reads_tree {
                bail!("{NOT_READ}");
            }
            let mut read = String::new();
            if ssh_relevant {
                // SSH before the change, as the broker read it with the change (ADR-069); a stand-in that did not: read here.
                let before = || match found.ssh_before.clone() {
                    Some(b) => Ok(b),
                    None => ssh_before(m, &cache, &base),
                };
                read.push_str(&ssh_review(m, before, &found.ssh, "committed", &ui)?);
            }
            read.push_str(&warned_lines(&ui, &found.warnings));
            after = Some(found.ssh.clone());
            match &asks {
                Some(why) if !read.trim().is_empty() => {
                    // The broker waits this long for the answer, its lock held (ADR-069): said with the question.
                    let within = torq_wire::socket::ANSWER_SECONDS / 60;
                    let stop = m.ask(&format!("{read}{} ", ui.line("", &format!("{why} Commit? (answer within {within} minutes)")))).go_on("committed")?;
                    let yes = stop.is_none();
                    declined = stop;
                    Ok(yes)
                }
                _ => {
                    said = read;
                    Ok(true)
                }
            }
        };
        let Some(seq) = self.machine.commit_asking(&diff, &base, tier, &reason, confirm, &files, &mut review)? else {
            // The person said no to what the evaluation found: the broker declined the proposal; the candidate is kept.
            return Ok(declined.unwrap_or_else(|| "Not committed.\n".to_string()));
        };
        if let Some(ssh) = &after {
            self.keep_after(&base, &files, ssh);
        }
        let kept = self.discard_committed();
        Ok(warned + &said + &match confirm {
            Some(m) => format!(
                "{}{}",
                self.said(&format!("commit confirmed will be automatically rolled back in {m} minute{} unless confirmed (change #{seq})", if m == 1 { "" } else { "s" })),
                self.said("commit complete")
            ),
            None => self.said(&format!("commit complete (change #{seq})")),
        } + &kept + &self.needs_note(confirm.is_some()))
    }

    /// The candidate discarded once it is committed (or proposed) — unless another session changed or
    /// took it while the broker worked: then it is that session's, kept, and said so.
    fn discard_committed(&mut self) -> String {
        match self.discard() {
            Ok(()) => String::new(),
            Err(_) => self.said("The candidate was changed or taken by another session meanwhile: it is kept as that session left it."),
        }
    }

    /// What the configuration warns of (NixOS's `warnings`, as `check` read them), one `!` line each.
    fn warned(&self, warnings: &[String]) -> String {
        warned_lines(&self.ui(), warnings)
    }

    /// `file list|show|edit|delete`: the config repo's own Nix files, the escape hatch for what is
    /// not a value (docs/CONFIG-IS-THE-DEVICE.md). In configuration mode, the candidate's (edits
    /// included); otherwise, the active configuration's. Edits wait in the candidate for `commit`.
    fn file(&mut self, action: FileAction, path: Option<String>) -> Result<String> {
        let editing = self.mode == Mode::Configuration;
        let (rev, nix, attached) = if editing {
            let d = self.candidate_data()?;
            let c = self.candidate()?;
            (c.base.clone(), c.nix.clone(), d.attached)
        } else {
            let head = self.repo.head()?;
            let attached = self.configuration_of(&head)?.attached;
            (head, Default::default(), attached)
        };
        let text_of = |s: &Self, p: &str| -> Result<Option<String>> {
            match nix.get(p) {
                Some(t) => Ok(t.clone()),
                None => s.repo.file_at(&rev, p)?.map(|b| String::from_utf8(b).with_context(|| format!("{p}: not text"))).transpose(),
            }
        };
        let Some(path) = path else {
            // `file list`: every Nix file, where each is attached, and what the candidate changed.
            let mut all: std::collections::BTreeSet<String> = self.repo.paths(&rev)?.into_iter().filter(|p| p.ends_with(".nix")).collect();
            all.extend(nix.keys().cloned());
            let mut out = String::new();
            for p in all {
                let state = match nix.get(&p) {
                    Some(None) => " (deleted in the candidate)",
                    Some(Some(_)) if self.repo.file_at(&rev, &p)?.is_none() => " (new in the candidate)",
                    Some(Some(_)) => " (edited in the candidate)",
                    None => "",
                };
                let at: Vec<&str> = attached.iter().filter(|(_, f)| f.contains(&p)).map(|(a, _)| a.as_str()).collect();
                let at: Vec<&str> = at.into_iter().map(|a| if a.is_empty() { "the top" } else { a }).collect();
                let at = if at.is_empty() { String::new() } else { format!("  [attached at: {}]", at.join("; ")) };
                let at = if p == "flake.nix" { "  (TorqOS's own: it builds the machine from the tree)".to_string() } else { at };
                out.push_str(&format!("{p}{state}{at}\n"));
            }
            return Ok(out);
        };
        crate::attach::valid(&path)?;
        match action {
            FileAction::Show => match text_of(self, &path)? {
                Some(t) => Ok(if t.ends_with('\n') || t.is_empty() { t } else { t + "\n" }),
                None => bail!("{path}: no such file in the configuration"),
            },
            FileAction::Edit => {
                let was = text_of(self, &path)?;
                let start = was.clone().unwrap_or_else(|| new_nix_file(&path));
                let Some(mut now) = self.machine.edit(&path, &start)? else { return Ok(self.said(&format!("{path}: unchanged"))) };
                // Not Nix as written: edited again if the person wants (as visudo does); else kept as it
                // is, nothing typed lost — `commit` refuses it until it is Nix.
                let mut broken = None;
                loop {
                    if now.contains('\0') {
                        bail!("{path}: not text; not kept");
                    }
                    let Some(why) = self.machine.nix_syntax(&path, &now)? else { break };
                    match self.machine.ask(&format!("{path} is not Nix as written: {why}\nEdit it again? ")) {
                        Answer::Yes => now = self.machine.edit(&path, &now)?.unwrap_or(now),
                        Answer::No | Answer::NobodyToAsk => {
                            broken = Some(why.lines().next().unwrap_or_default().to_string());
                            break;
                        }
                    }
                }
                if Some(&now) == was.as_ref() {
                    return Ok(self.said(&format!("{path}: unchanged")));
                }
                self.candidate()?.nix.insert(path.clone(), Some(now));
                self.save()?;
                let hint = if crate::attach::files(&attached).any(|f| *f == path) || self.repo.file_at(&rev, &path)?.is_some() {
                    String::new()
                } else {
                    format!(" (not attached anywhere yet: `set <place> config {path}`)")
                };
                if let Some(why) = broken {
                    return Ok(self.said(&format!("{path}: changed in the candidate, but not Nix yet ({why}): `file edit {path}` to fix it; `commit` refuses it until then")));
                }
                Ok(self.said(&format!("{path}: changed in the candidate{hint}; `show | compare` shows it, `commit` makes it so")))
            }
            FileAction::Delete => {
                if text_of(self, &path)?.is_none() {
                    bail!("{path}: no such file in the configuration");
                }
                if let Some((at, _)) = attached.iter().find(|(_, f)| f.contains(&path)) {
                    let place = if at.is_empty() { String::new() } else { format!("{at} ") };
                    bail!("{path} is attached at {}: `delete {place}config {path}` first", if at.is_empty() { "the top" } else { at.as_str() });
                }
                let exists = self.repo.file_at(&rev, &path)?.is_some();
                let c = self.candidate()?;
                if exists { c.nix.insert(path.clone(), None) } else { c.nix.remove(&path) };
                self.save()?;
                Ok(self.said(&format!("{path}: deleted in the candidate")))
            }
            FileAction::List => unreachable!("file list has no path"),
        }
    }

    /// `save <file>`: the whole candidate, from the top, and the content of every config file attached
    /// in it, so the file alone recreates the device (saved.rs). Private (0600): a configuration can
    /// hold secrets.
    fn save_to(&mut self, file: &str) -> Result<String> {
        let d = self.candidate_data()?;
        let tree = self.whole().show(&d, &[])?;
        let (base, nix) = {
            let c = self.candidate()?;
            (c.base.clone(), c.nix.clone())
        };
        // Every Nix file of the configuration as the candidate has it (not only the attached ones: one
        // may import another), except TorqOS's own flake.nix.
        let mut paths: std::collections::BTreeSet<String> = self.repo.paths(&base)?.into_iter().filter(|p| p.ends_with(".nix") && p != "flake.nix").collect();
        paths.extend(nix.keys().cloned());
        let (mut files, mut deleted) = (Vec::new(), Vec::new());
        for rel in paths {
            // Only names `load` reads back: a saved configuration always loads (audit of 2026-10-31).
            crate::attach::valid(&rel).with_context(|| format!("{rel}: a Nix file of the configuration whose name a saved configuration cannot hold"))?;
            let content = match nix.get(&rel) {
                Some(t) => t.clone(),
                None => self.repo.file_at(&base, &rel)?.map(|b| String::from_utf8(b).with_context(|| format!("{rel}: not text"))).transpose()?,
            };
            match content {
                Some(content) => files.push((rel, content)),
                // Deleted in the candidate (and there at its base): saved as a deletion, not left out.
                None if self.repo.file_at(&base, &rel)?.is_some() => deleted.push(rel),
                None => {}
            }
        }
        for rel in crate::attach::files(&d.attached) {
            if !files.iter().any(|(p, _)| p == rel) {
                bail!("{rel} is attached but not in the configuration: `file edit {rel}`, or `delete <place> config`");
            }
        }
        let text = crate::saved::render(&tree, &files, &deleted);
        if text.len() > crate::saved::MAX {
            bail!("the configuration is {} bytes; a saved one is at most {}, so it could not be loaded", text.len(), crate::saved::MAX);
        }
        let path = in_home(file);
        write_private(&path, text.as_bytes())?;
        let n = text.lines().count();
        Ok(self.said(&format!("Wrote {n} line{} of configuration to {}", if n == 1 { "" } else { "s" }, path.display())))
    }

    /// `load override|merge|set <file>`: a saved configuration into the candidate, from the top — all
    /// of it or, if any part is refused, none of it (the candidate is left as it was).
    fn load_from(&mut self, how: LoadHow, from: &LoadFrom) -> Result<String> {
        // A configuration is small: a file far bigger is not one, and is never read whole into memory
        // (read at most one byte past the limit, whatever the file does meanwhile).
        let (file, text) = match from {
            LoadFrom::File(file) => {
                let mut text = String::new();
                std::io::Read::read_to_string(&mut std::io::Read::take(std::fs::File::open(in_home(file))?, crate::saved::MAX as u64 + 1), &mut text)?;
                (file.as_str(), text)
            }
            LoadFrom::Terminal => ("terminal", self.machine.read_terminal(crate::saved::MAX + 1).context("load terminal")?),
        };
        if text.len() > crate::saved::MAX {
            bail!("{file} is not a saved configuration (bigger than the most, {} bytes)", crate::saved::MAX);
        }
        // Nothing to load is never a configuration (an override would empty the candidate).
        if text.trim().is_empty() {
            bail!("load {file}: nothing loaded: {}", if file == "terminal" { "nothing was pasted" } else { "the file is empty" });
        }
        let before = (self.candidate()?.clone(), self.edit.clone());
        let result = match how {
            LoadHow::Set => self.load_set(&text),
            LoadHow::Override | LoadHow::Merge => self.load_tree(&text, how == LoadHow::Override),
        };
        self.edit = before.1;
        match result {
            Ok(out) => Ok(out),
            Err(e) => {
                self.candidate = Some(before.0);
                self.save()?;
                Err(e.context("nothing loaded"))
            }
        }
    }

    /// `load set`: each line a `set` or `delete` command, from the top (what `| display set` writes).
    fn load_set(&mut self, text: &str) -> Result<String> {
        self.edit.clear();
        let (mut n, mut told) = (0, String::new());
        for (i, line) in text.lines().enumerate() {
            let w = words(line).with_context(|| format!("line {}", i + 1))?;
            match w.first().map(String::as_str) {
                None => continue,
                Some(c) if c.starts_with('#') => continue,
                Some("set" | "delete") => {}
                Some(_) => bail!("line {}: only `set` and `delete` lines load (`| display set` writes them)", i + 1),
            }
            let said = self.exec_words(&w).with_context(|| format!("line {}: {}", i + 1, crate::history::one_line(line, 80)))?;
            // A line's warning is shown under its number: in a long file it would not say where it came from.
            if !said.is_empty() {
                told.push_str(&format!("line {}:\n{said}", i + 1));
            }
            n += 1;
        }
        let d = self.candidate_data()?;
        Ok(format!("{told}{}{}", self.said(&format!("load complete ({n} line{})", if n == 1 { "" } else { "s" })), self.rules_note(&d)))
    }

    /// `load override` (the file is the candidate) or `load merge` (the file's settings set onto it).
    fn load_tree(&mut self, text: &str, whole: bool) -> Result<String> {
        let saved = crate::saved::parse(text)?;
        let cur = self.candidate_data()?;
        let mut d = if whole { Data { source: cur.source.clone(), ..Default::default() } } else { cur.clone() };
        for (path, v) in &saved.entries {
            let w = crate::saved::set_words(path, v);
            self.whole().set(&mut d, &w).with_context(|| format!("set {}", w.iter().map(|x| syntax::quote(x)).collect::<Vec<_>>().join(" ")))?;
        }
        let base = self.candidate()?.base.clone();
        let mut nix = if whole { Default::default() } else { self.candidate()?.nix.clone() };
        for (rel, content) in &saved.files {
            let at_base = self.repo.file_at(&base, rel)?;
            if at_base.as_deref() == Some(content.as_bytes()) {
                nix.remove(rel);
            } else {
                nix.insert(rel.clone(), Some(content.clone()));
            }
        }
        for rel in &saved.deleted {
            if self.repo.file_at(&base, rel)?.is_some() {
                nix.insert(rel.clone(), None);
            } else {
                nix.remove(rel);
            }
        }
        // Every attached file has its content. Override: in the file itself, never this machine's own
        // (a cut-short file must not load other Nix than it was saved with; audit of 2026-10-31).
        // Merge: in the file, or the configuration it is merged into.
        for rel in crate::attach::files(&d.attached) {
            let in_file = saved.files.iter().any(|(p, _)| p == rel);
            if whole && !in_file {
                bail!("{rel} is attached but its content is not in the file (a saved configuration carries its config files)");
            }
            if !nix.get(rel).is_some_and(Option::is_some) && self.repo.file_at(&base, rel)?.is_none() {
                bail!("{rel} is attached but its content is neither in the file nor in the configuration");
            }
        }
        // A new source is locked as `set` locks it (what `commit` installs is shown first).
        let mut out = String::new();
        if d.source != cur.source {
            out = self.lock_source(d.source.as_deref().unwrap_or_default(), false)?;
        }
        let note = self.rules_note(&d);
        self.put_data(d)?;
        self.candidate()?.nix = nix;
        self.save()?;
        out.push_str(&self.said("load complete"));
        out.push_str(&note);
        Ok(out)
    }

    /// The tier a set of changed files is: user if every one is a user-tier node's file.
    fn tier_of(&self, changes: &[(String, Option<&[u8]>, Option<String>)]) -> &'static str {
        let user = changes.iter().all(|(p, _, _)| self.schema.tier_of(p) == Some("user"));
        if user { "user" } else { "system" }
    }

    /// The users other than you whose folders (users/<name>/) the changes touch.
    fn others_folders(&self, changes: &[(String, Option<&[u8]>, Option<String>)]) -> Vec<String> {
        let mut names: Vec<String> = changes
            .iter()
            .filter_map(|(p, _, _)| p.strip_prefix("users/")?.split('/').next().map(String::from))
            .filter(|n| *n != self.me)
            .collect();
        names.sort();
        names.dedup();
        names
    }
}

/// Write `bytes` to `path`, private (0600) from the first byte: a new file beside it, then renamed
/// over it, so a reader never sees it half written or with another mode, and a link at `path` is
/// replaced, never written through. Anything there but a plain file (a device, a folder) is refused.
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Ok(m) = std::fs::symlink_metadata(path) {
        if !m.file_type().is_file() && !m.file_type().is_symlink() {
            bail!("{} is not a plain file: not written over", path.display());
        }
    }
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = path.file_name().context("a file name")?.to_string_lossy();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let written = std::io::Write::write_all(&mut f, bytes).and_then(|_| f.sync_all()).and_then(|_| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(written?)
}

/// The tree data in a commit's files: the kept files, nixos/*.json, config-files.json.
fn data_of(s: &Schema, files: &std::collections::BTreeMap<String, Vec<u8>>) -> Result<Data> {
    let config = s.load(files.iter().map(|(p, b)| (p.as_str(), b.as_slice())))?;
    let settings = crate::settings::load(files.iter().map(|(p, b)| (p.as_str(), b.as_slice())))?;
    let attached = crate::attach::load(files.get(crate::attach::FILE).map(Vec::as_slice))?;
    let source = files.get("flake.nix").and_then(|b| crate::software::source_of(&String::from_utf8_lossy(b)));
    Ok(Data { config, settings, attached, source })
}

/// The raw change between two commits: every file (the tree's, the Nix files, `flake.lock`), byte
/// for byte as committed (not as TorqOS would write them now).
fn commits_diff(old: &std::collections::BTreeMap<String, Vec<u8>>, new: &std::collections::BTreeMap<String, Vec<u8>>) -> Result<String> {
    let paths: std::collections::BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let changes: Vec<candidate::RawChange> = paths
        .into_iter()
        .filter(|p| old.get(*p) != new.get(*p))
        .map(|p| (p.clone(), old.get(p).map(Vec::as_slice), new.get(p).map(Vec::as_slice)))
        .collect();
    let scratch = tempfile::tempdir()?;
    candidate::unified_diff_bytes(scratch.path(), &changes)
}

/// The candidate and its base, read once: the base's tree files and `flake.lock`, the candidate's.
struct Against {
    base: String,
    files: std::collections::BTreeMap<String, Vec<u8>>,
    lock: Option<Vec<u8>>,
    data: Data,
    new_lock: Option<String>,
    /// Config files as edited in the candidate, and as they are at the base (None: not there).
    nix: std::collections::BTreeMap<String, Option<String>>,
    base_nix: std::collections::BTreeMap<String, Option<Vec<u8>>>,
    /// The versions its software can be named by.
    versions: Versions,
}

impl Against {
    fn base_data(&self, s: &Schema) -> Result<Data> {
        data_of(s, &self.files)
    }

    /// What the candidate changes: the tree's files (every kind), the config files edited, then the
    /// software. A NixOS settings file changes when its values do, not its formatting.
    fn changes(&self, s: &Schema) -> Result<Vec<candidate::Change<'_>>> {
        let mut c = candidate::changes(s, &self.files, &self.data.config)?;
        let base = self.base_data(s)?;
        let new = crate::settings::files(&self.data.settings);
        let tops: std::collections::BTreeSet<&String> = base.settings.keys().chain(self.data.settings.keys()).collect();
        for top in tops {
            let empty = |v: Option<&serde_json::Value>| v.is_none_or(|v| v.as_object().is_some_and(|o| o.is_empty()));
            let (was, now) = (base.settings.get(top), self.data.settings.get(top));
            if was == now || (empty(was) && empty(now)) {
                continue;
            }
            let path = format!("{}{top}.json", crate::settings::DIR);
            c.push((path.clone(), self.files.get(&path).map(Vec::as_slice), new.get(&path).cloned()));
        }
        // The software's source: the one line of flake.nix (its lock is the candidate's, below).
        if let (Some(src), true) = (&self.data.source, base.source != self.data.source) {
            let was = self.files.get("flake.nix").context("this machine has no flake.nix")?;
            let now = crate::software::with_source(&String::from_utf8_lossy(was), src)?;
            c.push(("flake.nix".to_string(), Some(was.as_slice()), Some(now)));
        }
        if base.attached != self.data.attached {
            let path = crate::attach::FILE.to_string();
            c.push((path.clone(), self.files.get(&path).map(Vec::as_slice), crate::attach::render(&self.data.attached)));
        }
        for (path, text) in &self.nix {
            let was = self.base_nix.get(path).cloned().flatten();
            if was.as_deref() != text.as_deref().map(str::as_bytes) {
                c.push((path.clone(), self.base_nix.get(path).and_then(|b| b.as_deref()), text.clone()));
            }
        }
        c.extend(candidate::lock_change(self.lock.as_deref(), &self.new_lock));
        Ok(c)
    }

    /// `show | compare`: the tree's changes by NixOS path, the config files edited as their raw diffs
    /// (as written: Nix is shown, never interpreted), then the software's.
    fn compare(&self, w: &crate::whole::Whole) -> Result<String> {
        let mut out = w.compare(&self.base_data(w.schema)?, &self.data);
        let edited = self.edited_files();
        if !edited.is_empty() {
            let scratch = tempfile::tempdir()?;
            out.push_str(&format!("[edit config files]\n{}", candidate::unified_diff(scratch.path(), &edited)?));
        }
        out.push_str(&software_compare(self.lock.as_deref(), &self.new_lock, &self.versions));
        Ok(out)
    }

    /// The config files the candidate changes (None: deleted), with what they were.
    fn edited_files(&self) -> Vec<candidate::Change<'_>> {
        self.nix
            .iter()
            .filter(|(p, t)| self.base_nix.get(*p).cloned().flatten().as_deref() != t.as_deref().map(str::as_bytes))
            .map(|(p, t)| (p.clone(), self.base_nix.get(p).and_then(|b| b.as_deref()), t.clone()))
            .collect()
    }

    /// How many changes the candidate holds: each setting added, removed or changed once (a changed
    /// value is a `-` and a `+` of one setting), each software input moved, each config file
    /// changed once — however many lines its diff has.
    fn count(&self, w: &crate::whole::Whole) -> Result<usize> {
        let settings = w.compare(&self.base_data(w.schema)?, &self.data) + &software_compare(self.lock.as_deref(), &self.new_lock, &self.versions);
        Ok(settings_changed(&settings) + self.edited_files().len())
    }
}

/// The versions of TorqOS a comparison of software can name (audit A3): the one running, and the
/// release the candidate's software was checked as (release.rs: read from the commit fetched to
/// check its signature).
#[derive(Debug, Clone, Default, PartialEq)]
struct Versions {
    running: Option<String>,
    release: Option<candidate::Release>,
}

/// A release's version as shown: the tag where the signed release names it (`0.3.0-rc1`), else its
/// number, said to be a release or a pre-release of it (release.rs `Version`).
fn shown_version(v: &crate::release::Version) -> String {
    if v.exact { v.number.clone() } else { format!("{}, a release or a pre-release", v.number) }
}

/// The node a lock takes TorqOS from (the root's `torq` input), and the commit it is locked at.
fn torq_node(lock: &str) -> Option<(String, Option<String>)> {
    let v: serde_json::Value = serde_json::from_str(lock).ok()?;
    let node = v["nodes"]["root"]["inputs"]["torq"].as_str()?;
    Some((node.to_string(), v["nodes"][node]["locked"]["rev"].as_str().map(String::from)))
}

/// The software a candidate changes, as `show | compare` shows it: each input moved, and a
/// downgrade said so. TorqOS is named by its version where it is known — the running one before,
/// the checked release's after (`torq 0.2.1 (2026-11-05)`) — and then a downgrade is by version,
/// not date; without one, by date.
fn software_compare(old: Option<&[u8]>, new: &Option<String>, versions: &Versions) -> String {
    let Some(new) = new else { return String::new() };
    let old = old.map(|o| String::from_utf8_lossy(o).into_owned()).unwrap_or_default();
    if old == *new {
        return String::new();
    }
    let mut out = String::from("[edit system software]\n");
    let moves = crate::pkg::lock_moves(&old, new);
    if moves.is_empty() {
        out.push_str("    flake.lock changes (`| display diff` shows how)\n");
    }
    // TorqOS's version before (the running one, if the old lock names TorqOS) and after (the checked
    // release's, if the new lock is at that commit).
    let (was_torq, is_torq) = (torq_node(&old), torq_node(new));
    let before_version = was_torq.as_ref().and(versions.running.clone()).filter(|v| crate::release::is_version(v));
    let after_version = is_torq.as_ref().zip(versions.release.as_ref()).filter(|((_, rev), r)| rev.as_deref() == Some(r.rev.as_str())).map(|(_, r)| r.version.clone());
    let mut older = false;
    let mut downgrade = None;
    for m in &moves {
        // Names come from upstream flakes: one line each, cleaned, so none can draw a line of its own.
        let name = crate::history::one_line(&m.name, 40);
        let (before, after) = crate::pkg::move_dates(m);
        let named = |v: Option<String>, date: String| match v {
            Some(v) => format!("{v} ({date})"),
            None => date,
        };
        let torq = |n: &Option<(String, Option<String>)>| n.as_ref().is_some_and(|(node, _)| *node == m.name);
        let (vb, va) = (before_version.clone().filter(|_| torq(&was_torq)), after_version.clone().filter(|_| torq(&is_torq)));
        if m.was {
            out.push_str(&format!("-   {name} {};\n", named(vb.clone(), before)));
        }
        if m.is {
            out.push_str(&format!("+   {name} {};\n", named(va.as_ref().map(shown_version), after)));
        }
        // Two version numbers that differ decide. Their numbers only: the running version is its
        // source's (`cli/Cargo.toml`, /etc/os-release), which never says a pre-release, so a
        // pre-release and its release, or the same number rebuilt, go by date.
        let by_version = vb.as_deref().zip(va.as_ref()).and_then(|(b, a)| crate::release::order(crate::release::core(&a.number), crate::release::core(b)).filter(|o| o.is_ne()).map(|o| (o, a, b)));
        match by_version {
            Some((std::cmp::Ordering::Less, a, b)) => downgrade = Some(format!("## TorqOS {} is older than {b}, which runs now: a downgrade\n", a.number)),
            Some(_) => {}
            // Older to the second; an input whose date is unknown on either side says nothing.
            None => older |= matches!((m.before, m.after), (Some(b), Some(a)) if a < b),
        }
    }
    out.push_str(&downgrade.unwrap_or_default());
    if older {
        out.push_str("## older software than now: a downgrade\n");
    }
    out
}

/// The sections of a comparison (`[edit <path>]` and its lines) at or below `path` — and the config
/// files' (`[edit config files]`: whole files, no path); all of them at the top. Nothing there but
/// changes elsewhere: said, so an empty answer never hides them.
fn sections_under(compare: &str, path: &[String]) -> String {
    if path.is_empty() {
        return compare.to_string();
    }
    let out = sections_at(compare, path);
    if out.is_empty() && !compare.trim().is_empty() {
        return "## nothing changes here; elsewhere it does: `top show | compare`\n".into();
    }
    out
}

fn sections_at(compare: &str, path: &[String]) -> String {
    let mut out = String::new();
    let mut keep = false;
    for line in compare.split_inclusive('\n') {
        if let Some(at) = line.trim_end().strip_prefix("[edit").and_then(|s| s.strip_suffix(']')) {
            // (Split as a line is: a name with spaces is quoted there.)
            keep = at.trim() == "config files" || words(at.trim()).is_ok_and(|w| w.starts_with(path));
        }
        if keep {
            out.push_str(line);
        }
    }
    out
}


/// A ledger reason from the comparison: its `+`/`-` lines, short.
fn summary(compare: &str) -> String {
    // Each `+`/`-` line with its section (`[edit torq packages user]` + `+   dev [ jq ];` →
    // `+ users users dev packages [ jq ];`): a ledger reason is read on its own.
    let mut section = String::new();
    let mut lines: Vec<String> = Vec::new();
    let mut was = String::new();
    for l in compare.lines() {
        if let Some(s) = l.strip_prefix("[edit").and_then(|s| s.strip_suffix(']')) {
            section = s.trim().to_string();
        } else if section == "config files" {
            // A raw diff: just which file, and how.
            if let Some(p) = l.strip_prefix("--- ") {
                was = p.strip_prefix("a/").unwrap_or(p).to_string();
            } else if let Some(p) = l.strip_prefix("+++ ") {
                lines.push(match p.strip_prefix("b/") {
                    Some(p) if was == "/dev/null" => format!("+ config file {p}"),
                    Some(p) => format!("~ config file {p}"),
                    None => format!("- config file {was}"),
                });
            }
        } else if let Some((sign, rest)) = l.split_at_checked(1).filter(|(s, _)| *s == "+" || *s == "-") {
            let at = if section.is_empty() { String::new() } else { format!("{section} ") };
            lines.push(format!("{sign} {at}{}", rest.trim()));
        } else if !l.starts_with('#') && !l.trim().is_empty() {
            lines.push(l.trim().to_string());
        }
    }
    let s = lines.join(" ");
    if s.chars().count() > 120 { format!("{}…", s.chars().take(119).collect::<String>()) } else { s }
}

/// Who holds the candidate exclusively, as another session is told (exclusive.rs).
fn holder(who: &Option<crate::exclusive::Holder>, clock: &crate::history::Clock) -> String {
    who.as_ref().map_or("another session of yours".to_string(), |h| h.describe(clock))
}

fn short(id: &str) -> &str {
    &id[..id.len().min(12)]
}

/// The settings a comparison of settings changes (no config file's diff: Against::count): its `+`
/// and `-` lines, each setting (its section and name) once.
fn settings_changed(compare: &str) -> usize {
    let mut section = "";
    let mut seen = std::collections::BTreeSet::new();
    for line in compare.lines() {
        if line.starts_with('[') {
            section = line;
        } else if let Some(rest) = line.strip_prefix('+').or_else(|| line.strip_prefix('-')) {
            let name = rest.split_whitespace().next().unwrap_or_default();
            seen.insert((section, name));
        }
    }
    seen.len()
}

/// What a change does to who can log in over SSH, said before a person approves it (a commit, a
/// revert — `verb`), whenever it changes that, not only when SSH turns on (audit of 2026-11-01):
/// `after` is SSH as the change leaves it, `before` how to know SSH before it (asked only when SSH
/// is on after it; evaluated, or kept from an evaluation of that commit: every way of setting it
/// counts).
/// - Passwords accepted after it, and newly (SSH just on, or passwords just allowed): said so, with
///   the keys if SSH just turned on.
/// - Keys only after it, and none: refused — nobody could log in, and getting back in needs the
///   console. Keys only, and newly so (SSH just on, passwords just turned off) or other keys than
///   before (a key removed, another owner): the keys, approved as they are.
/// What the configuration warns of (NixOS's `warnings`), one `!` line each.
fn warned_lines(ui: &crate::ui::Ui, warnings: &[String]) -> String {
    warnings.iter().map(|w| format!("{}\n", ui.line("! ", &format!("warning: {}", crate::history::clean(w))))).collect()
}

/// A tree file the configuration does not read would commit and change nothing: a flake.nix that does not pass
/// `configDir` to torq.lib.mkSystem (as `torq pkg` checked).
const NOT_READ: &str = "this machine's config does not read its settings files yet: its flake.nix must call \
     torq.lib.mkSystem with `configDir = ./.;` (a system change, made as Nix)";

pub fn ssh_review(m: &dyn Machine, before: impl FnOnce() -> Result<SshFacts>, after: &SshFacts, verb: &str, ui: &crate::ui::Ui) -> Result<String> {
    let now = after.state;
    if !now.on {
        return Ok(String::new());
    }
    let before = before()?;
    let was = before.state;
    let listed = |owner: &str, keys: &[String]| if keys.is_empty() { String::new() } else { format!("Keys that will be able to log in as {owner}:\n{}\n", keys.join("\n")) };
    if now.passwords {
        if was.on && was.passwords {
            return Ok(String::new());
        }
        let mut out = format!("{}\n", ui.line("! ", "SSH will accept passwords as well as keys (services openssh settings PasswordAuthentication): repeated wrong guesses are blocked."));
        if !was.on {
            let (owner, keys) = m.ssh_keys(after)?;
            out.push_str(&listed(&owner, &keys));
        }
        return Ok(out);
    }
    let (owner, keys) = m.ssh_keys(after)?;
    if keys.is_empty() {
        let how = if was.on { "would let in" } else { "lets in" };
        bail!(
            "not {verb}: SSH here {how} {owner}'s keys only, and they have none, so nobody could log in; \
             add a public key to ~/.ssh/authorized_keys first, or allow passwords too \
             (`set services openssh settings PasswordAuthentication true`)"
        );
    }
    if was.on && !was.passwords && m.ssh_keys(&before)? == (owner.clone(), keys.clone()) {
        return Ok(String::new());
    }
    Ok(listed(&owner, &keys))
}

/// The software a configuration's lock names: its own inputs, each with when it is from
/// (`torq 2026-11-01, nixpkgs 2026-10-29`); None if it names none.
fn software_of(lock: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(lock).unwrap_or_default();
    // The machine's own inputs (what it follows from them is theirs).
    let direct: Vec<String> = v["nodes"]["root"]["inputs"].as_object().map(|o| o.iter().filter_map(|(_, n)| n.as_str().map(String::from)).collect()).unwrap_or_default();
    let shown: Vec<String> = crate::pkg::lock_moves("", lock)
        .iter()
        .filter(|m| direct.contains(&m.name))
        .map(|m| format!("{} {}", crate::history::one_line(&m.name, 30), crate::pkg::move_dates(m).1))
        .collect();
    (!shown.is_empty()).then(|| shown.join(", "))
}

/// One line for each configuration `rollback ?` offers, newest first (0, 1, …).
pub fn configuration_lines(h: &History) -> Vec<String> {
    h.configurations.iter().map(|c| format!("{} {}: {}", c.date, c.who, crate::history::one_line(&c.what, 80))).collect()
}

/// "1 change", "3 changes".
fn changes(n: usize) -> String {
    format!("{n} change{}", if n == 1 { "" } else { "s" })
}

/// A file named for `save` and `load`: as given if absolute, otherwise in the home folder (as on a
/// network device), wherever torqcli was started.
fn in_home(file: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(file);
    match std::env::var_os("HOME") {
        Some(home) if path.is_relative() => std::path::Path::new(&home).join(path),
        _ => path.to_path_buf(),
    }
}

/// A new config file as `file edit` starts it: an empty NixOS module, saying what it is and how it
/// is written (comments: Nix ignores them).
fn new_nix_file(path: &str) -> String {
    format!(
        "# {path}: part of this machine's configuration, for what the tree's settings cannot say\n\
         # (Nix code: functions, software built here). Written as in NixOS's configuration.nix:\n\
         #   services.httpd.enable = true;\n\
         # `set <place> config {path}` attaches it; `commit check` evaluates it.\n\
         {{ config, lib, pkgs, ... }}:\n{{\n}}\n"
    )
}

/// How well `term` (small letters) is found for `help`, in a command's or setting's `name` (its
/// words, `services openssh enable`) or its `help`: 4 as a whole part of the name (`hostname` is
/// hostName, `ssh` is not openssh), 3 at the beginning of one or of a word in it (`host`), 2 inside
/// one (`ssh` in openssh), 1 in the help only; None, not at all.
fn found_in(term: &str, name: &str, help: &str) -> Option<usize> {
    let parts: Vec<String> = name.split_whitespace().map(str::to_lowercase).collect();
    let words = words_in(name);
    if parts.iter().any(|p| p == term) {
        Some(4)
    } else if parts.iter().chain(&words).any(|w| w.starts_with(term)) {
        Some(3)
    } else if words.iter().any(|w| w.contains(term)) {
        // (Inside one word, never across two: `ntp` is not in mount|Point.)
        Some(2)
    } else if words_in(help).iter().any(|w| w.starts_with(term)) {
        Some(1)
    } else {
        None
    }
}

/// The words of a text as `help` searches them, small letters: split at anything not a letter or
/// digit, and inside names where a capital starts a word (`mountPoint`: mount, point).
fn words_in(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut last_lower = false;
    for c in text.chars() {
        if (!c.is_alphanumeric() || (c.is_uppercase() && last_lower)) && !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        if c.is_alphanumeric() {
            word.extend(c.to_lowercase());
        }
        last_lower = c.is_lowercase() || c.is_ascii_digit();
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::path::Path;
    use std::process::Command;

    /// Tree files a change writes (None: deletes), as the machine is given them.
    type Files = Vec<(String, Option<String>)>;

    /// Another session, at the moment this one waits: it takes the lock of the candidate saved at the
    /// path, or saves that candidate as the text.
    enum Meanwhile {
        Take(PathBuf),
        Write(PathBuf, String),
    }

    #[derive(Default)]
    struct Fake {
        commits: RefCell<Vec<(String, String, String, String, Option<u32>)>>,
        checks: RefCell<Vec<Files>>,
        answer: bool,
        pending: Option<Waiting>,
        confirmed: RefCell<u32>,
        asked: RefCell<Vec<String>>,
        /// The broker refuses the commit.
        refuse: bool,
        /// The bases `request system update` was asked about.
        bases: RefCell<Vec<String>>,
        /// The ledger's configurations, if a test gives them; else the repo's history stands in.
        ledger: Option<Vec<Configuration>>,
        /// Where the ledger says the repo is, if a test says (else: its newest configuration).
        ledger_at: Option<String>,
        /// SSH before and after a commit, if a test says.
        /// A person answers no (else, with `answer` false, nobody is there to ask).
        no: bool,
        ssh_state: Option<(Ssh, Ssh)>,
        /// The keys turning SSH on would admit, and what was asked about.
        keys: Vec<String>,
        /// The keys before the change, where a test says they differ (else: as after it).
        keys_before: Option<Vec<String>>,
        ssh_asked: RefCell<Vec<serde_json::Value>>,
        /// `| display detail`: on, and what was shown as it happened.
        detail: std::cell::Cell<bool>,
        shown: RefCell<Vec<String>>,
        /// The evaluation fails, saying this.
        broken: Option<String>,
        /// What `file edit` leaves a file as (None: unchanged), and what it was given.
        edit_to: Option<String>,
        edit_again: Option<String>,
        /// What `load … terminal` reads (None: no terminal).
        typed: Option<String>,
        edited: RefCell<Vec<(String, String)>>,
        ssh_calls: RefCell<usize>,
        /// The flake.nix each source was locked with.
        flakes: RefCell<Vec<String>>,
        /// The newest TorqOS is this commit of the releases, signed by the release key or not (else:
        /// `NEWER`, from no releases); and the commits whose signature was checked.
        release: Option<(String, bool)>,
        /// The version the release holds (None: none read), and the one the machine runs.
        release_version: Option<String>,
        /// Its signed commit does not name its tag (an older release): the number alone.
        release_inexact: bool,
        /// When the release is from (else NEWER).
        release_date: Option<u64>,
        running: Option<String>,
        release_checks: RefCell<Vec<String>>,
        /// What the configuration warns of, when checked.
        warnings: Vec<String>,
        /// The commit `fetch_incoming` answers.
        incoming: Option<String>,
        /// What another session does while this one waits (a question, an editor, a paste, a fetch).
        meanwhile: RefCell<Option<Meanwhile>>,
        /// The locks it took.
        taken: RefCell<Vec<crate::exclusive::Lock>>,
        /// `commit at`: what was scheduled (diff, base, tier, reason, at), what is scheduled, what
        /// was cancelled.
        at_commits: RefCell<Vec<(String, String, String, String, String)>>,
        scheduled: Vec<Scheduled>,
        cancelled: RefCell<Vec<u64>>,
        /// The repo a commit lands in, as the broker would make it (else: none does).
        lands_in: Option<PathBuf>,
        /// What happens in that repo once it has landed (another commit, the change amended).
        then_sh: Option<String>,
        /// The secrets that have a value (ADR-052), and what was asked of their values.
        kept: Vec<crate::secrets::Kept>,
        secret_calls: RefCell<Vec<String>>,
        /// The person's known_hosts lines.
        known_hosts: Vec<String>,
        /// What the broker's check of an agent's proposal found (None: it says nothing of one).
        proposal_check: Option<ProposalCheck>,
        /// The commits whose review said no after the broker's evaluation (their reasons): declined, nothing landed.
        declined_asks: RefCell<Vec<String>>,
        /// Answer no to the question asked after the broker's evaluation (yes, per `answer`, before it).
        no_after_evaluation: bool,
        evaluated: Cell<bool>,
    }
    impl Machine for Fake {
        /// One evaluation: the warnings a test gives, and SSH after the change — as the evaluator would:
        /// `services openssh|sshd enable true` in the changed files, or the old list's `ssh`; passwords
        /// only where PasswordAuthentication is true (modules/services.nix: keys only otherwise). A test
        /// may say otherwise (`ssh_state`), or that it fails (`broken`).
        fn evaluate(&self, _base: &str, files: &[(String, Option<String>)]) -> Result<Evaluated> {
            self.checks.borrow_mut().push(files.to_vec());
            if self.detail.get() {
                self.show("  (nix eval's own output)");
            }
            if let Some(why) = &self.broken {
                bail!("{why}");
            }
            let has = |path: &str, f: &dyn Fn(&serde_json::Value) -> bool| {
                files.iter().any(|(p, c)| p == path && c.as_deref().and_then(|c| serde_json::from_str(c).ok()).is_some_and(|v| f(&v)))
            };
            let yes = Some(&serde_json::Value::Bool(true));
            let old = has("services.json", &|v| v.as_array().is_some_and(|a| a.iter().any(|x| x == "ssh")));
            let nixos = has("nixos/services.json", &|v| v.pointer("/openssh/enable") == yes || v.pointer("/sshd/enable") == yes);
            let passwords = has("nixos/services.json", &|v| v.pointer("/openssh/settings/PasswordAuthentication") == yes);
            let state = self.ssh_state.map_or(Ssh { on: old || nixos, passwords }, |s| s.1);
            let paths: Vec<&String> = files.iter().map(|(p, _)| p).collect();
            Ok(Evaluated { warnings: self.warnings.clone(), ssh: SshFacts { state, admits: serde_json::json!({ "when": "after", "files": paths }) }, reads_tree: true, ssh_before: None })
        }
        /// SSH before the change: off, unless a test says.
        fn ssh_at(&self, _base: &str) -> Result<SshFacts> {
            *self.ssh_calls.borrow_mut() += 1;
            Ok(SshFacts { state: self.ssh_state.map_or(Ssh::default(), |s| s.0), admits: serde_json::json!({ "when": "before" }) })
        }
        fn set_detail(&self, on: bool) {
            self.detail.set(on);
        }
        fn detail(&self) -> bool {
            self.detail.get()
        }
        fn show(&self, line: &str) {
            self.shown.borrow_mut().push(line.into());
        }
        /// As the broker does it (ADR-069): one evaluation, after the password — here the same stand-in as
        /// `evaluate` (counted with its checks) — what it found to `review`, and the change lands only on its yes.
        fn commit_asking(&self, diff: &str, base: &str, tier: &str, reason: &str, confirm: Option<u32>, files: &[(String, Option<String>)], review: &mut dyn FnMut(Option<&Evaluated>) -> Result<bool>) -> Result<Option<u64>> {
            if self.refuse {
                bail!("commit refused: busy");
            }
            let found = self.evaluate(base, files)?;
            self.evaluated.set(true);
            let yes = review(Some(&found));
            self.evaluated.set(false);
            if !yes? {
                self.declined_asks.borrow_mut().push(reason.to_string());
                return Ok(None);
            }
            self.commit(diff, base, tier, reason, confirm).map(Some)
        }
        fn commit(&self, diff: &str, base: &str, tier: &str, reason: &str, confirm: Option<u32>) -> Result<u64> {
            if self.refuse {
                bail!("commit refused: busy");
            }
            self.commits.borrow_mut().push((diff.into(), base.into(), tier.into(), reason.into(), confirm));
            if let Some(repo) = &self.lands_in {
                std::fs::write(repo.join(".change.diff"), diff).unwrap();
                sh(repo, "git apply .change.diff && rm .change.diff && git add -A && git commit -qm change");
                if let Some(script) = &self.then_sh {
                    sh(repo, script);
                }
            }
            if self.detail.get() {
                self.show("  (the broker's build output)");
            }
            Ok(42)
        }
        /// The clock is 2026-11-07 12:30 local, an hour east of UTC.
        fn commit_time(&self, text: &str) -> Result<(String, String)> {
            let local = |s: &str| crate::history::parse_ts(&format!("{}:00Z", s.replace(' ', "T"))).map(|t| t - 3600);
            let now = crate::history::parse_ts("2026-11-07T11:30:00Z").unwrap_or(0);
            let t = crate::at::when(text, now, "2026-11-07", &local)?;
            let utc = crate::at::rfc3339(t);
            let shown = crate::history::local_stamp(&utc, &crate::history::Clock { now, offset: 3600 });
            Ok((utc, shown))
        }
        fn commit_at(&self, diff: &str, base: &str, tier: &str, reason: &str, at: &str) -> Result<u64> {
            if self.refuse {
                bail!("commit at refused: busy");
            }
            self.at_commits.borrow_mut().push((diff.into(), base.into(), tier.into(), reason.into(), at.into()));
            Ok(44)
        }
        fn scheduled(&self) -> Result<Vec<Scheduled>> {
            Ok(self.scheduled.clone())
        }
        fn cancel_scheduled(&self, seq: u64, _me: &str) -> Result<u64> {
            self.cancelled.borrow_mut().push(seq);
            Ok(45)
        }
        fn pending_confirm(&self) -> Result<Option<Waiting>> {
            Ok(self.pending.clone())
        }
        fn confirm(&self) -> Result<u64> {
            *self.confirmed.borrow_mut() += 1;
            Ok(43)
        }
        /// (A test's "no" is a script's: nobody to ask; `no` says a person declined.)
        fn ask(&self, q: &str) -> Answer {
            self.meanwhile();
            self.asked.borrow_mut().push(q.into());
            if self.no_after_evaluation && self.evaluated.get() {
                return Answer::No;
            }
            match (self.answer, self.no) {
                (true, _) => Answer::Yes,
                (false, true) => Answer::No,
                (false, false) => Answer::NobodyToAsk,
            }
        }
        /// (The first edit leaves `edit_to`; any later one, `edit_again`.)
        fn edit(&self, path: &str, text: &str) -> Result<Option<String>> {
            self.meanwhile();
            self.edited.borrow_mut().push((path.into(), text.into()));
            Ok(if self.edited.borrow().len() > 1 && self.edit_again.is_some() { self.edit_again.clone() } else { self.edit_to.clone() })
        }
        /// (Not Nix: a text with an unclosed `{`, as far as a test needs.)
        fn nix_syntax(&self, path: &str, text: &str) -> Result<Option<String>> {
            Ok((text.matches('{').count() != text.matches('}').count()).then(|| format!("unexpected end of file, at {path}:3:1")))
        }
        fn read_terminal(&self, _: usize) -> Result<String> {
            self.meanwhile();
            self.typed.clone().context("no terminal")
        }
        fn alarms(&self, detail: bool, _: Option<usize>) -> Result<String> {
            Ok(if detail { "all well\n  running system /nix/store/x\n".into() } else { "all well\n".into() })
        }
        fn search(&self, terms: &[String], _: &std::collections::BTreeSet<String>, _: Option<usize>) -> Result<String> {
            Ok(format!("searched {}\n", terms.join(" ")))
        }
        fn repair(&self) -> Result<String> {
            Ok("repaired\n".into())
        }
        fn set_password(&self, user: &str) -> Result<String> {
            Ok(format!("password of {user}\n"))
        }
        fn ledger(&self, count: usize, fit: Option<usize>) -> Result<String> {
            Ok(format!("ledger {count} fitting {fit:?}\n"))
        }
        fn facts(&self) -> Result<crate::facts::Facts> {
            Ok(crate::facts::Facts { nixos: "26.05".into(), kernel: "6.18".into(), uptime: 60, generations: 2, ..Default::default() })
        }
        fn ssh_keys(&self, facts: &SshFacts) -> Result<(String, Vec<String>)> {
            self.ssh_asked.borrow_mut().push(facts.admits.clone());
            match (&self.keys_before, facts.admits["when"] == "before") {
                (Some(before), true) => Ok(("dev".into(), before.clone())),
                _ => Ok(("dev".into(), self.keys.clone())),
            }
        }
        fn remote(&self) -> Result<String> {
            Ok("no remote\n".into())
        }
        fn fetch_incoming(&self) -> Result<Option<String>> {
            Ok(self.incoming.clone())
        }
        fn remote_clear(&self, me: &str) -> Result<String> {
            Ok(format!("cleared for {me}\\n"))
        }
        fn acknowledge(&self, me: &str) -> Result<String> {
            Ok(format!("acknowledged by {me}\n"))
        }
        fn snapshot_take(&self, me: &str) -> Result<String> {
            Ok(format!("taken for {me}\n"))
        }
        fn snapshot_delete(&self, changes: &[u64], me: &str) -> Result<String> {
            Ok(format!("{} deleted for {me}\n", changes.iter().map(|c| format!("#{c}")).collect::<Vec<_>>().join(" ")))
        }
        fn snapshot_changes(&self) -> Result<Vec<u64>> {
            Ok(vec![15, 13, 7, 5, 3]) // newest first, as the broker lists them
        }
        fn snapshots(&self) -> Result<String> {
            Ok("no snapshots\n".into())
        }
        fn backups(&self) -> Result<String> {
            Ok("no backups\n".into())
        }
        fn secret_value(&self, name: &str, user: Option<&str>, act: &crate::secrets::Act, me: &str) -> Result<String> {
            self.secret_calls.borrow_mut().push(format!("{} {name} {user:?} by {me}", act.verb()));
            Ok(format!("{} {name}\n", act.verb()))
        }
        fn secret_approval(&self, a: &crate::secrets::Approval) -> Result<String> {
            Ok(format!("asked the broker: {}\n", a.args(crate::secrets::Place::Terminal).join(" ")))
        }
        fn secret_approvals(&self, waiting: bool) -> Result<String> {
            let clock = crate::history::Clock { now: 0, offset: 0 };
            Ok(if waiting { crate::secrets::waiting_shown(&serde_json::json!({}), &clock) } else { crate::secrets::allowed_shown(&serde_json::json!({}), &clock) })
        }
        fn secrets_kept(&self) -> Result<Vec<crate::secrets::Kept>> {
            Ok(self.kept.clone())
        }
        fn known_host_keys(&self, host: &str) -> Result<Vec<String>> {
            Ok(self.known_hosts.iter().filter(|l| l.split(' ').next() == Some(host)).cloned().collect())
        }
        fn backup_key(&self, name: &str, me: &str) -> Result<String> {
            Ok(format!("key of {name} for {me}\n"))
        }
        fn restore_backup(&self, name: &str, snapshot: Option<&str>, path: &str, me: &str) -> Result<String> {
            Ok(format!("{path} from {name} {} for {me}\n", snapshot.unwrap_or("latest")))
        }
        fn restore_data(&self, change: u64, path: &str, me: &str) -> Result<String> {
            Ok(format!("{path} before #{change} for {me}\n"))
        }
        fn remote_key(&self) -> Result<String> {
            Ok("ssh-ed25519 AAAA test\n".into())
        }
        fn proposals(&self, _fit: Option<usize>) -> Result<String> {
            Ok("(no proposals)\n".into())
        }
        fn decline_proposal(&self, seq: u64, me: &str) -> Result<String> {
            Ok(format!("declined proposal #{seq} for {me}\n"))
        }
        fn apply_proposal(&self, seq: u64, me: &str) -> Result<String> {
            Ok(format!("applied proposal #{seq} for {me}\n"))
        }
        fn propose(&self, diff: &str, base: &str, reason: &str) -> Result<Proposed> {
            self.commits.borrow_mut().push((diff.into(), base.into(), "proposed".into(), reason.into(), None));
            Ok(Proposed { seq: 41, check: self.proposal_check.clone() })
        }
        fn revert(&self, seq: u64, me: &str) -> Result<String> {
            Ok(format!("reverted {seq} for {me}\n"))
        }
        fn configurations(&self, repo: &Repo, count: usize) -> Result<History> {
            let configurations: Vec<Configuration> = match &self.ledger {
                Some(l) => l.iter().take(count).cloned().collect(),
                None => repo
                    .history(count)?
                    .into_iter()
                    .map(|c| Configuration { id: c.id, date: c.date, who: "dev".into(), what: c.subject, seq: None })
                    .collect(),
            };
            let at = self.ledger_at.clone().or_else(|| configurations.first().map(|c| c.id.clone()));
            Ok(History { configurations, at })
        }
        fn update_lock(&self, base: &str, all: bool) -> Result<String> {
            self.meanwhile();
            self.bases.borrow_mut().push(base.into());
            Ok(self.newest(all, RELEASES_REPO))
        }
        fn lock_with(&self, base: &str, flake_nix: &str, all: bool) -> Result<String> {
            self.bases.borrow_mut().push(base.into());
            self.flakes.borrow_mut().push(flake_nix.into());
            // The releases as a tarball (`github:`), as Nix would lock that source.
            if flake_nix.contains("github:netstacks/torqos-releases") {
                return Ok(r#"{"nodes":{"root":{"inputs":{"torq":"torq"}},"torq":{"locked":{"type":"github","owner":"netstacks","repo":"torqos-releases","rev":"0123456789abcdef0123456789abcdef01234567","narHash":"r"}}},"version":7}"#.into());
            }
            // A release locked at the address the flake names (now, or an earlier one).
            Ok(self.newest(all, if flake_nix.contains("netstacks/torqos-releases") { FORMER_REPO } else { RELEASES_REPO }))
        }
        fn releases(&self) -> Result<torq_wire::releases::Releases> {
            Ok(torq_wire::releases::Releases { url: RELEASES.into(), former: vec![FORMER_REPO.into()] })
        }
        fn check_release(&self, repo: &str, rev: &str) -> Result<crate::release::Signed> {
            // Always at their address now, whichever name the lock has them by.
            assert_eq!(repo, RELEASES_REPO, "the machine's releases");
            self.release_checks.borrow_mut().push(rev.into());
            match &self.release {
                Some((r, true)) if r == rev => Ok(crate::release::Signed { said: "Good \"git\" signature for torqos-release".into(), version: self.release_version.clone().map(|number| crate::release::Version { number, exact: !self.release_inexact }) }),
                _ => bail!("release {} is not signed by the TorqOS release key", &rev[..12]),
            }
        }
        fn running_version(&self) -> Option<String> {
            self.running.clone()
        }
    }
    impl Fake {
        /// The last question asked: after a commit, the one about what the broker's evaluation found, if it asked one.
        fn last_asked(&self) -> String {
            self.asked.borrow().last().cloned().unwrap_or_default()
        }
        fn meanwhile(&self) {
            match self.meanwhile.borrow_mut().take() {
                Some(Meanwhile::Take(p)) => self.taken.borrow_mut().push(crate::exclusive::take(&crate::exclusive::path_for(&p), &crate::exclusive::Holder::me(), &crate::history::Clock::system()).unwrap().0),
                Some(Meanwhile::Write(p, text)) => std::fs::write(p, text).unwrap(),
                None => {}
            }
        }
        /// What locking finds newest: the release (at the releases' address `at`), if a test gives one.
        fn newest(&self, all: bool, at: &str) -> String {
            match &self.release {
                Some((rev, _)) => format!(r#"{{"nodes":{{"root":{{"inputs":{{"torq":"torq"}}}},"torq":{{"locked":{{"type":"git","url":"{at}","rev":"{rev}","lastModified":{},"narHash":"r"}}}}}},"version":7}}"#, self.release_date.unwrap_or(NEWER)),
                None => lock(if all { NEWER_ALL } else { NEWER }),
            }
        }
    }

    fn sh(dir: &Path, script: &str) {
        let st = Command::new("sh").arg("-c").arg(script).current_dir(dir).env("GIT_CONFIG_GLOBAL", "/dev/null").status().unwrap();
        assert!(st.success(), "{script}");
    }
    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        sh(d.path(), "git init -q -b main && git config user.name t && git config user.email t@t \
            && mkdir -p system && printf '{ \"host-name\": \"one\" }\\n' > system/host.json && git add -A && git commit -q -m first \
            && printf '{ \"host-name\": \"two\" }\\n' > system/host.json && git commit -qam second");
        d
    }
    fn w(s: &str) -> Vec<String> {
        words(s).unwrap()
    }
    fn nixos_tree() -> crate::nixos::Tree {
        crate::nixos::Tree::parse(include_str!("nixos-fixture.json")).unwrap()
    }
    fn session<'a>(d: &Path, saved: Option<PathBuf>, m: &'a Fake) -> Session<'a> {
        Session::new(Schema::parse(include_str!("schema-fixture.json")).unwrap(), nixos_tree(), Repo::new(d), saved, m, "dev")
    }
    fn waiting(by: &str) -> Option<Waiting> {
        Some(Waiting { seq: 42, deadline: "soon".into(), by: Some(by.into()) })
    }
    fn run(s: &mut Session, lines: &[&str]) -> String {
        lines.iter().map(|l| s.exec(l).unwrap_or_else(|e| panic!("{l}: {e:#}"))).collect()
    }


    /// `rollback 0 <path>` undoes the changes at one place, the rest of the candidate as it is; `rollback
    /// ?` lists the configurations, as on a network device.
    #[test]
    fn one_change_undone() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set networking hostName three", "set time timeZone UTC"]);
        assert_eq!(s.exec("rollback 0 networking hostName").unwrap(), "Put back networking hostName as the configuration in effect has it: 1 change undone.\n");
        let left = s.exec("show | compare").unwrap();
        assert!(left.contains("timeZone UTC") && !left.contains("hostName"), "{left}");
        assert_eq!(s.exec("rollback 0 netw hostN").unwrap(), "Put back networking hostName as the configuration in effect has it: it already was.\n", "abbreviated, as anywhere");
        s.exec("edit time").unwrap();
        assert!(s.exec("rollback 0 timeZone").unwrap().contains("Put back time timeZone"), "from where `edit` is");
        assert_eq!(s.exec("top show | compare").unwrap(), "No changes: the candidate is the configuration in effect.\n");
    }

    /// A question answered no is a choice, said ("Not deleted."), not a failure; with nobody to ask (a
    /// script), refused.
    #[test]
    fn no_is_an_answer() {
        let (d, m) = (repo(), Fake { no: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        assert_eq!(run(&mut s, &["configure", "edit time", "delete"]), "Entering configuration mode\nNot deleted.\n");
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        let e = format!("{:#}", run_err(&mut s, &["configure"], "delete"));
        assert_eq!(e, "not deleted: this needs a person to approve it at a terminal");
    }

    /// A command that waits — at a question, in the editor, for a paste, for a fetch — checks the
    /// shared candidate again before it writes it: taken meanwhile by `configure exclusive`, or saved
    /// meanwhile by another session, nothing is written over it and nothing is committed. An idle
    /// session never writes back an old copy: every command reads it afresh.
    #[test]
    fn a_command_that_waits_checks_again() {
        let home = tempfile::tempdir().unwrap();
        let saved = home.path().join("torq/candidate.json");
        let held = "not done: the candidate is held exclusively by torqcli process";
        let fresh = || Fake { answer: true, edit_to: Some("{ }\n".into()), typed: Some("set time timeZone UTC\n".into()), ..Default::default() };
        let arm = |m: &Fake, then: Meanwhile| *m.meanwhile.borrow_mut() = Some(then);

        // At "Commit?", answered yes after another session took the candidate: not committed, and its
        // candidate not deleted.
        let (d, m) = (repo(), fresh());
        let mut b = session(d.path(), Some(saved.clone()), &m);
        run(&mut b, &["configure", "set networking hostName three"]);
        arm(&m, Meanwhile::Take(saved.clone()));
        let e = format!("{:#}", b.exec("commit").unwrap_err());
        assert!(e.starts_with(held), "{e}");
        assert!(m.commits.borrow().is_empty(), "nothing committed");
        assert!(saved.exists(), "the holder's candidate kept");
        // `delete` asked, `load … terminal`, `file edit`, `request system update`: each refused at its
        // write.
        for (line, mode) in [("delete", "configure"), ("load merge terminal", "configure"), ("file edit a.nix", "configure"), ("request system update", "")] {
            let d = repo();
            let home = tempfile::tempdir().unwrap();
            let saved = home.path().join("torq/candidate.json");
            let m = fresh();
            let mut b = session(d.path(), Some(saved.clone()), &m);
            if !mode.is_empty() {
                b.exec(mode).unwrap();
            }
            arm(&m, Meanwhile::Take(saved.clone()));
            let e = format!("{:#}", b.exec(line).unwrap_err());
            assert!(e.starts_with(held), "{line}: {e}");
            assert!(!saved.exists(), "{line}: nothing written");
        }

        // Saved meanwhile by another session (the editor open here): not written over.
        let home = tempfile::tempdir().unwrap();
        let saved = home.path().join("torq/candidate.json");
        let d = repo();
        let other = tempfile::tempdir().unwrap();
        let theirs = {
            let p = other.path().join("torq/candidate.json");
            let m = Fake::default();
            let mut s = session(d.path(), Some(p.clone()), &m);
            run(&mut s, &["configure", "set time timeZone Europe/Paris"]);
            std::fs::read_to_string(p).unwrap()
        };
        let m = fresh();
        let mut b = session(d.path(), Some(saved.clone()), &m);
        run(&mut b, &["configure", "set networking hostName three"]);
        arm(&m, Meanwhile::Write(saved.clone(), theirs.clone()));
        let e = format!("{:#}", b.exec("file edit a.nix").unwrap_err());
        assert!(e.starts_with("not done: another session changed the candidate since this one read it"), "{e}");
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), theirs, "theirs, not written over");
        assert!(b.exec("show | compare").unwrap().contains("Europe/Paris"), "the next command reads it as it is now");

        // An idle session: what another saved since it last looked is not lost when it writes.
        let d = repo();
        let m = Fake::default();
        let home = tempfile::tempdir().unwrap();
        let saved = home.path().join("torq/candidate.json");
        let (mut a, mut b) = (session(d.path(), Some(saved.clone()), &m), session(d.path(), Some(saved.clone()), &m));
        run(&mut b, &["configure", "show | compare"]);
        run(&mut a, &["configure", "set time timeZone UTC"]);
        b.exec("set networking hostName three").unwrap();
        let both = a.exec("show | compare").unwrap();
        assert!(both.contains("timeZone UTC") && both.contains("hostName three"), "{both}");
    }

    /// `configure exclusive`: the shared candidate held by one session until it leaves configuration
    /// mode. The person's other sessions read it, cannot change or commit it, and are told which
    /// session holds it; leaving lets go; a lock whose session died is taken over, said so; the
    /// private candidate of `-c` has nothing to lock.
    #[test]
    fn configure_exclusive() {
        let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
        let home = tempfile::tempdir().unwrap();
        let saved = home.path().join("torq/candidate.json");
        let me = std::process::id();
        let mut a = session(d.path(), Some(saved.clone()), &m);
        let mut b = session(d.path(), Some(saved.clone()), &m);
        b.exec("configure").unwrap();
        b.exec("set networking hostName early").unwrap();
        let entered = a.exec("conf excl").unwrap();
        assert!(
            entered.starts_with("Entering configuration mode\nThe candidate is yours alone until you leave configuration mode: your other sessions can read it, not change it.\n"),
            "{entered}"
        );
        assert!(a.exec("show | compare").unwrap().contains("hostName early"), "the holder reads what another session saved before it took the lock");
        a.exec("set time timeZone UTC").unwrap();

        // Another session, already in configuration mode: reads what the holder saved, changes nothing.
        let held = format!("the candidate is held exclusively by torqcli process {me}");
        assert!(b.exec("show | compare").unwrap().contains("+   timeZone UTC;"), "the holder's candidate, as saved");
        for line in [
            "set networking hostName three",
            "delete time",
            "rollback 0",
            "commit",
            "run request system update",
            "run request system pull",
            "run request system software rollback 1",
            "top load merge terminal",
            "file edit a.nix",
            "file delete x.nix",
        ] {
            let e = format!("{:#}", b.exec(line).unwrap_err());
            assert!(e.starts_with(&format!("not done: {held}")) && e.ends_with("until that session leaves configuration mode"), "{line}: {e}");
        }
        assert!(m.commits.borrow().is_empty() && m.asked.borrow().is_empty(), "nothing committed, nothing asked");
        b.exec("commit check").unwrap();
        // Nor can it take the lock; and entering says who has it.
        b.exec("exit").unwrap();
        let e = format!("{:#}", b.exec("configure exclusive").unwrap_err());
        assert!(e.starts_with(&held), "{e}");
        assert_eq!(b.mode, Mode::Operational, "refused: still where it was");
        let entered = b.exec("configure").unwrap();
        assert!(entered.contains(&format!("The candidate is held exclusively by torqcli process {me}")) && entered.contains("you can read it here, not change it"), "{entered}");

        // The private candidate of `-c` is not the shared one: nothing holds it.
        let mut c = session(d.path(), None, &m);
        assert_eq!(c.exec("configure exclusive").unwrap(), "Entering configuration mode\nThis candidate is private already (`torqcli -c`): no other session can change it.\n");
        c.exec("set networking hostName three").unwrap();

        // Leaving lets go, and says so; then the others change it again.
        assert!(a.exec("exit").unwrap().ends_with("The candidate is no longer held exclusively: your other sessions can change it again.\n"));
        b.exec("set networking hostName three").unwrap();
        assert!(b.exec("show | compare").unwrap().contains("timeZone UTC"), "the holder's changes kept");
        // `commit and-quit` leaves too.
        b.exec("exit").unwrap();
        b.exec("configure exclusive").unwrap();
        assert!(b.exec("commit and-quit").unwrap().ends_with("Exiting configuration mode\nThe candidate is no longer held exclusively: your other sessions can change it again.\n"));
        a.exec("configure").unwrap();
        a.exec("set time timeZone Europe/Paris").unwrap();

        // A session that died holding it (its process gone, the kernel's lock with it): taken over.
        let mut gone = Command::new("true").spawn().unwrap();
        let pid = gone.id();
        gone.wait().unwrap();
        std::fs::write(crate::exclusive::path_for(&saved), format!(r#"{{"pid":{pid},"terminal":"pts/9","since":"2026-11-07T09:00:00Z"}}"#)).unwrap();
        a.exec("exit").unwrap();
        let out = a.exec("configure exclusive").unwrap();
        assert!(out.contains(&format!("A lock left by a session that ended without leaving configuration mode (torqcli process {pid} on pts/9, since ")) && out.contains(", gone) was taken over."), "{out}");
        assert!(format!("{:#}", b.exec("request system update").unwrap_err()).contains(&held), "held again");
        // And a session dropped (torqcli ended) lets go too.
        drop(a);
        b.exec("configure").unwrap();
        b.exec("set time timeZone UTC").unwrap();
    }

    /// Every command says what it did, and every way out says what is kept: rollback (what it loaded or
    /// discarded), an empty comparison, a place with nothing set, configure with changes left from
    /// before, exit with them kept, save and load in the home folder.
    #[test]
    fn every_command_says_what_it_did() {
        let (d, m) = (repo(), Fake::default());
        let home = tempfile::tempdir().unwrap();
        let saved = home.path().join("candidate.json");
        let mut s = session(d.path(), Some(saved.clone()), &m);
        assert_eq!(run(&mut s, &["configure", "rollback 0"]), "Entering configuration mode\nNo changes to discard: the candidate is the configuration in effect.\n");
        assert_eq!(s.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.\n");
        assert_eq!(s.exec("show time").unwrap(), "Nothing is set at time.\n");
        s.exec("set time timeZone UTC").unwrap();
        assert!(s.exec("exit").unwrap().starts_with("The candidate has changes not yet committed: they are kept ("));
        assert_eq!(s.exec("exit").unwrap(), "The candidate has changes not yet committed: they are kept for your next `configure`.\n");
        let mut again = session(d.path(), Some(saved), &m);
        assert_eq!(again.exec("configure").unwrap(), "Entering configuration mode\nThe candidate has changes not yet committed: `show | compare` lists them, `rollback 0` discards them.\n");
        assert_eq!(again.exec("rollback 0").unwrap(), "Discarded 1 change: the candidate is the configuration in effect.\n");
        assert_eq!(settings_changed("[edit networking]\n-   hostName two;\n+   hostName one;\n+   domain x;\n[edit time]\n+   timeZone UTC;\n"), 3, "a changed value is one change");
        assert_eq!(in_home("/etc/x.conf"), std::path::PathBuf::from("/etc/x.conf"));
        if let Some(h) = std::env::var_os("HOME") {
            assert_eq!(in_home("mine.conf"), std::path::Path::new(&h).join("mine.conf"), "as on a network device: the home folder");
        }
    }

    /// `help`: the commands of the mode; `help <command>`: that command and what may follow it;
    /// `help <words>`: commands and settings with those words, closest first.
    #[test]
    fn help_lists_explains_and_searches() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        let all = s.exec("help").unwrap();
        for w in ["configure", "file", "help", "request", "show"] {
            assert!(all.contains(&format!("\n  {w} ")), "{w} in: {all}");
        }
        let one = s.exec("help show system").unwrap();
        assert!(one.starts_with("show system: This machine.") && one.contains("alarms") && one.contains("rollback"), "{one}");
        assert_eq!(s.exec("help sh sys").unwrap(), one, "abbreviated, as everywhere");
        let found = s.exec("help commit").unwrap();
        assert!(found.contains("Commands:\n  show system commit") && found.contains("\n  configure "), "the name first, then the help: {found}");
        assert!(found.contains("Commands in configuration mode:\n  commit "), "{found}");
        let none = s.exec("help zzqqx").unwrap();
        assert!(none.starts_with("Nothing has \"zzqqx\" in its name or description."), "{none}");
        // How a word is found: a whole part of a name, its beginning, inside it, or in the help only.
        assert_eq!(found_in("hostname", "networking hostName", ""), Some(4));
        assert_eq!(found_in("host", "networking hostName", ""), Some(3));
        assert_eq!(found_in("ssh", "services openssh enable", ""), Some(2));
        assert_eq!(found_in("daemon", "services openssh enable", "Whether to enable the OpenSSH daemon."), Some(1));
        assert_eq!(found_in("ntp", "fileSystems <name> mountPoint", "Location where it is mounted."), None, "mountPoint is mount and point");
        assert_eq!(words_in("services.openssh.settings PasswordAuthentication mountPoint x86_64"), ["services", "openssh", "settings", "password", "authentication", "mount", "point", "x86", "64"]);
    }
    #[test]
    fn words_split_like_a_shell_with_pipes() {
        assert_eq!(words("show | compare").unwrap(), ["show", "|", "compare"]);
        assert_eq!(words("show|display set").unwrap(), ["show", "|", "display", "set"]);
        assert_eq!(words(r#"commit comment "two words" "#).unwrap(), ["commit", "comment", "two words"]);
        assert_eq!(words(r#"set a "say \"hi\"""#).unwrap(), ["set", "a", "say \"hi\""]);
        assert_eq!(words(r#"set a """#).unwrap(), ["set", "a", ""]);
        assert!(words(r#"set "open"#).is_err());
    }

    /// A `[` only opens a list in a `set` or `delete` line: elsewhere it is text, and a pipe after it is
    /// still a pipe (a word does not say whether it was quoted).
    #[test]
    fn a_bracket_outside_set_does_not_swallow_a_pipe() {
        for line in [r#"help "[" | grep x"#, r#"commit comment "[" | no-more"#, "show | grep [ | wc"] {
            let w = words(line).unwrap();
            let bar = w.iter().position(|x| x == "|");
            assert_eq!(pipe_at(&w), bar, "{line}");
        }
        let line = crate::grammar::read_line(Mode::Operational, &words(r#"help "[" | grep x"#).unwrap()).unwrap();
        assert_eq!(line.filters.len(), 1);
        // Completion after it offers the filters, as after any pipe.
        assert!(!crate::grammar::pipe_next(Mode::Operational, &words(r#"help "[" |"#).unwrap()).is_empty());
        // In a `set` (also from `top`) a list's bar is still a value, and a list holding "[" is one.
        for line in [r#"set a [ "|" ]"#, r#"top set a [ "|" ]"#, r#"delete a [ "|" ]"#, r#"set a [ "[" "|" ]"#] {
            let w = words(line).unwrap();
            assert_eq!(pipe_at(&w), None, "{line}");
        }
    }

    #[test]
    fn a_quoted_bar_alone_is_never_a_pipe() {
        let e = format!("{:#}", words(r#"show "|" compare"#).unwrap_err());
        assert!(e.contains("cannot be a word"), "{e}");
        assert!(words(r#"commit comment "a | b""#).is_ok(), "inside other text it is text");
        assert_eq!(words("grep 'a \\d '\"\"").unwrap(), ["grep", "a \\d "], "single quotes: all literal");
        assert_eq!(words(r#"grep "\d\"\\""#).unwrap(), ["grep", r#"\d"\"#], "double quotes: only \" and \\ escape");
        assert_eq!(words(r#"commit comment "it's""#).unwrap(), ["commit", "comment", "it's"]);
        assert!(words("grep 'open").is_err());
        let e = format!("{:#}", words("commit comment it's fine").unwrap_err());
        assert!(e.contains("put the text in \"double quotes\""), "an apostrophe opens a quote, as in a shell: {e}");
    }

    /// The test machine's releases (as /etc/torq/releases.json says).
    const RELEASES: &str = "git+https://github.com/torqosorg/torqos-releases?ref=stable";
    /// The repository of the releases now, as git fetches it.
    const RELEASES_REPO: &str = "https://github.com/torqosorg/torqos-releases";
    /// Their earlier address (a machine installed from 0.3.2 or before names it).
    const FORMER_REPO: &str = "https://github.com/netstacks/torqos-releases";
    const FORMER: &str = "git+https://github.com/netstacks/torqos-releases?ref=stable";
    /// A `flake.lock` whose `torq` input was last changed at `t` (seconds).
    fn lock(t: u64) -> String {
        format!(r#"{{"nodes":{{"root":{{"inputs":{{"torq":"torq"}}}},"torq":{{"locked":{{"lastModified":{t},"narHash":"h{t}"}}}}}},"version":7}}"#)
    }
    /// The software the fake machine finds newer (`request system update`), and with `all`.
    const NEWER: u64 = 1_793_400_000;
    const NEWER_ALL: u64 = 1_793_500_000;
    /// The test repo, then two commits of software: `OLD` (rollback 1), then `NOW` (rollback 0).
    const OLD: u64 = 1_790_000_000;
    const NOW: u64 = 1_793_000_000;
    /// A grant of a secret's uses, its end and an answer go to the broker as they were typed, and it decides. Not
    /// from here: a grant of another person's secret.
    #[test]
    fn a_grant_goes_to_the_broker_unless_it_is_someone_elses() {
        let d = repo();
        let m = Fake::default();
        let mut s = session(d.path(), None, &m);
        assert_eq!(s.exec("request system secret allow gh for 30 user dev").unwrap(), "asked the broker: secret-grant --name gh --user dev --minutes 30\n");
        assert_eq!(s.exec("request system secret allow revoke gh").unwrap(), "asked the broker: secret-revoke --name gh\n");
        assert_eq!(s.exec("request system secret allow revoke gh user dev").unwrap(), "asked the broker: secret-revoke --name gh --user dev\n");
        let e = format!("{:#}", s.exec("request system secret allow revoke gh user sam").unwrap_err());
        assert!(e.contains("theirs to end"), "{e}");
        assert_eq!(s.exec("request system secret approve 3").unwrap(), "asked the broker: secret-approve 3 --where terminal\n");
        assert_eq!(s.exec("request system secret deny 3").unwrap(), "asked the broker: secret-deny 3 --where terminal\n");
        assert_eq!(s.exec("request system secret deny 3 session").unwrap(), "asked the broker: secret-deny 3 --where terminal --rest-of-session\n");
        let e = format!("{:#}", s.exec("request system secret allow gh for 30 user sam").unwrap_err());
        assert!(e.contains("theirs alone"), "{e}");
        assert_eq!(s.exec("request system secret allow revoke all").unwrap(), "asked the broker: secret-revoke\n", "ending them all");
        // No `user` is the system's secret: with none of that name and one of their own, the line they meant is said.
        sh(d.path(), "mkdir -p users/dev && printf '{\"mine\":{\"kind\":\"token\"}}\\n' > users/dev/secrets.json && git add -A && git commit -q -m mine");
        let e = format!("{:#}", s.exec("request system secret allow mine for 5").unwrap_err());
        assert!(e.ends_with("you have one of your own by that name: request system secret allow mine for 5 user dev"), "{e}");
        // Ending one is read the same way: no `user` is the system's, and theirs is said.
        let e = format!("{:#}", s.exec("request system secret allow revoke mine").unwrap_err());
        assert!(e.ends_with("you have one of your own by that name: request system secret allow revoke mine user dev"), "{e}");
        assert_eq!(s.exec("request system secret allow other for 5").unwrap(), "asked the broker: secret-grant --name other --minutes 5\n", "a name of no one's goes to the broker, which says so");
        assert_eq!(s.exec("show system secrets waiting").unwrap(), "(no use of a secret is waiting for you)\n");
        assert_eq!(s.exec("show system secrets allowed").unwrap(), "(no agent is let use a secret without asking)\n");
    }

    /// ADR-052: a person's own secret is theirs; its rules are commits of their own file, the system's of the
    /// system's; no one else's is set, read or changed from here, and an administrator may delete only its value.
    #[test]
    fn a_secret_is_its_owners_and_its_rules_are_commits() {
        let d = repo();
        let m = Fake { kept: vec![(Some("dev".into()), "gh".into()), (Some("sam".into()), "x".into())], ..Default::default() };
        let mut s = session(d.path(), None, &m);
        assert_eq!(s.exec("request system secret set gh user dev").unwrap(), "set gh\n");
        assert_eq!(s.exec("request system secret show gh user dev").unwrap(), "show gh\n");
        for line in ["request system secret set x user sam", "request system secret show x user sam", "request system secret allow x agent user sam"] {
            let e = format!("{:#}", s.exec(line).unwrap_err());
            assert!(e.contains("sam's secrets are theirs alone"), "{line}: {e}");
        }
        let out = s.exec("request system secret allow gh https api.github.com user dev").unwrap();
        assert_eq!(out, "Changed what dev's secret gh may be used for (change #42).\n");
        let (diff, _, tier, reason, _) = m.commits.borrow().last().unwrap().clone();
        assert_eq!((tier.as_str(), reason.as_str()), ("user", "Secret gh may be sent to api.github.com"));
        assert!(diff.contains("+++ b/users/dev/secrets.json") && diff.contains("\"api.github.com\""), "{diff}");
        // What a secret is for comes first; then who.
        let e = format!("{:#}", s.exec("request system secret allow ci agent dev").unwrap_err());
        assert!(e.contains("not used for anything yet"), "{e}");
        s.exec("request system secret allow ci https api.github.com").unwrap();
        let (diff, _, tier, _, _) = m.commits.borrow().last().unwrap().clone();
        assert_eq!(tier, "system");
        assert!(diff.contains("+++ b/secrets/system.json"), "{diff}");
        // A system secret names whose agent may use it, by its account (ADR-052, amended 2026-11-12; what it writes:
        // secrets::tests::a_grant_to_an_agent_says_whose).
        assert!(s.exec("request system secret allow ci agent").is_err(), "whose agent");
        // Deleting: its value, and for someone else's, only that.
        assert_eq!(s.exec("request system secret delete x user sam").unwrap(), "delete x\n");
        assert!(s.exec("request system secret delete none").is_err(), "nothing to delete");
        assert_eq!(*m.secret_calls.borrow(), ["set gh Some(\"dev\") by dev", "show gh Some(\"dev\") by dev", "delete x Some(\"sam\") by dev"]);
        let shown = s.exec("show system secrets").unwrap();
        assert_eq!(shown, "dev's secrets:\n  gh                   value: set; uses: none\nsam's secrets:\n  x                    value: set; uses: none\n");
    }

    #[test]
    fn the_secrets_rules_shown_as_the_repository_has_them() {
        let d = repo();
        sh(d.path(), "mkdir -p secrets users/dev && printf '%s' '{\"ci\":{\"kind\":\"token\",\"https\":{\"hosts\":[\"api.github.com\"]},\"actors\":[\"torq-agent-dev\"]}}' > secrets/system.json \
            && printf '%s' '{\"deploy\":{\"kind\":\"ssh-key\",\"ssh\":{\"hosts\":[\"github.com\"],\"known\":[\"github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl\"]},\"approve\":\"never\"}}' > users/dev/secrets.json && git add -A && git commit -qm rules");
        let gitlab = "gitlab.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAfuCHKVTjquxvt6CM6tdG4SLp1Btn/nOeHHE5UOzRdf".to_string();
        let m = Fake { kept: vec![(None, "ci".into())], known_hosts: vec![gitlab.clone()], ..Default::default() };
        let mut s = session(d.path(), None, &m);
        let shown = s.exec("show system secrets").unwrap();
        assert_eq!(
            shown,
            "The system's secrets:\n  ci                   token, value: set; HTTPS: api.github.com; torq-agent-dev: yes, ask each use\n                       use: http://127.0.0.1:7800/system/ci/api.github.com/\ndev's secrets:\n  deploy               SSH key, value: none; SSH: github.com; agent: no\n"
        );
        // The same reading, each secret apart (TorqOS Settings' rows): whose, its value or none, its rule.
        use torq_wire::secrets::{Approve, Kind};
        let listed: Vec<crate::secrets::Listed> = crate::secrets::listed(&s.repo, &m.kept).unwrap().into_iter().map(Result::unwrap).collect();
        let row = |l: &crate::secrets::Listed| (l.owner.clone(), l.name.clone(), l.has_value, l.rule.as_ref().map(|r| (r.kind, r.approve)), l.said());
        assert_eq!(
            listed.iter().map(row).collect::<Vec<_>>(),
            [
                (None, "ci".to_string(), true, Some((Kind::Token, Approve::EachUse)), "token, value: set; HTTPS: api.github.com; torq-agent-dev: yes, ask each use".to_string()),
                (Some("dev".to_string()), "deploy".to_string(), false, Some((Kind::SshKey, Approve::EachUse)), "SSH key, value: none; SSH: github.com; agent: no".to_string()),
            ]
        );
        // A rules file that cannot be read is said where its secrets would come; a value of its owner's is still listed.
        sh(d.path(), "printf '%s' '{\"gh\":{\"kind\":\"token\"},\"gh\":{\"kind\":\"token\"}}' > users/dev/secrets.json && git add -A && git commit -qm twice");
        let broken = crate::secrets::listed(&s.repo, &[(Some("dev".into()), "gh".into())]).unwrap();
        assert!(matches!(&broken[1], Err(why) if why.starts_with("users/dev/secrets.json: ")), "{broken:?}");
        assert_eq!(broken[2], Ok(crate::secrets::Listed { owner: Some("dev".into()), name: "gh".into(), has_value: true, rule: None }));
        sh(d.path(), "git reset -q --hard HEAD~1");
        // A change starts from what is there; an SSH host comes with its key, as the person knows it.
        s.exec("request system secret allow deploy ssh gitlab.com user dev").unwrap();
        let (diff, ..) = m.commits.borrow().last().unwrap().clone();
        assert!(diff.contains("\"github.com\"") && diff.contains("+        \"gitlab.com\"") && diff.contains(&gitlab), "{diff}");
        // A host the person never connected to and checked is not allowed.
        let e = format!("{:#}", s.exec("request system secret allow deploy ssh bitbucket.org user dev").unwrap_err());
        assert!(e.contains("no key of bitbucket.org is known"), "{e}");
        s.exec("request system secret delete ci").unwrap();
        let (diff, ..) = m.commits.borrow().last().unwrap().clone();
        assert!(diff.contains("+++ /dev/null") || diff.contains("deleted file"), "the last rule gone, the file with it: {diff}");
    }

    fn repo_with_software() -> tempfile::TempDir {
        let d = repo();
        sh(d.path(), &format!("printf '%s' '{}' > flake.lock && git add -A && git commit -qm old-software", lock(OLD)));
        sh(d.path(), &format!("printf '%s' '{}' > flake.lock && git commit -qam software", lock(NOW)));
        d
    }

    #[test]
    fn request_system_update_loads_the_software_into_the_candidate() {
        let (d, m) = (repo_with_software(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        let out = s.exec("request system update").unwrap();
        let (now, newer) = (crate::pkg::ymd(NOW), crate::pkg::ymd(NEWER));
        assert_eq!(
            out,
            format!("[edit system software]\n-   torq {now};\n+   torq {newer};\nLoaded into the candidate: `commit` (in configuration mode) installs it.\n")
        );
        s.exec("configure").unwrap();
        assert!(s.exec("show | compare").unwrap().starts_with(&format!("[edit system software]\n-   torq {now};")), "nothing else changed");
        let raw = s.exec("show | compare | display diff").unwrap();
        assert!(raw.contains("+++ b/flake.lock") && raw.contains(&format!("h{NEWER}")), "{raw}");
        s.exec("commit check").unwrap();
        assert_eq!(m.checks.borrow().last().unwrap(), &vec![("flake.lock".to_string(), Some(lock(NEWER)))], "checked with the new software");
        assert_eq!(s.exec("commit").unwrap(), "commit complete (change #42)\n");
        let (diff, _, tier, reason, _) = m.commits.borrow()[0].clone();
        assert_eq!(diff, raw, "commit proposes what | display diff showed");
        assert_eq!(tier, "system", "software is the system's");
        assert!(reason.contains(&format!("+ system software torq {newer};")), "{reason}");
        assert!(m.asked.borrow()[0].contains("[edit system software]"), "a person sees it before it is committed");
        // `all`: every input.
        let out = s.exec("run request system update all").unwrap();
        assert!(out.contains(&format!("+   torq {};", crate::pkg::ymd(NEWER_ALL))) && out.ends_with("Loaded into the candidate: `commit` (in configuration mode) installs it.\n"), "{out}");
    }

    /// KNOWN-GAPS 6zzf: `show version` names the running TorqOS's number, an image's before any update, and the
    /// lock's dates beside it; without a number (no os-release version), the dates alone.
    #[test]
    fn show_version_names_the_running_number() {
        let d = repo_with_software();
        let now = crate::pkg::ymd(NOW);
        let m = Fake { running: Some("0.4.0-rc1".into()), ..Default::default() };
        let out = session(d.path(), None, &m).exec("show version").unwrap();
        assert!(out.lines().next().unwrap().ends_with(&format!("0.4.0-rc1 (torq {now})")), "{out}");
        let m = Fake::default();
        let out = session(d.path(), None, &m).exec("show version").unwrap();
        assert!(out.lines().next().unwrap().ends_with(&format!("  torq {now}")), "{out}");
        // A lock that names no inputs: said once, in one pair of brackets.
        let d = repo();
        let m = Fake { running: Some("0.4.0".into()), ..Default::default() };
        let out = session(d.path(), None, &m).exec("show version").unwrap();
        assert!(out.lines().next().unwrap().ends_with("  0.4.0 (its flake.lock names no inputs)"), "{out}");
    }

    /// Audit A3: the software is shown as versions — the running one, and the release's, read from the
    /// commit fetched to check its signature — in `show | compare` and at `commit`; an older version is
    /// a downgrade, said plainly, whatever the dates say. The same number goes by date. Without a
    /// version, dates, as before.
    #[test]
    fn software_is_shown_as_versions() {
        let rev = "0123456789abcdef0123456789abcdef01234567";
        let on_releases = || {
            let d = repo_with_software();
            sh(d.path(), &format!("printf '{{\\n  inputs = {{\\n    torq.url = \"{RELEASES}\";\\n  }};\\n}}\\n' > flake.nix && git add -A && git commit -qm flake"));
            d
        };
        let (now, newer) = (crate::pkg::ymd(NOW), crate::pkg::ymd(NEWER));
        let fake = |release: &str| Fake { answer: true, release: Some((rev.into(), true)), release_version: Some(release.into()), running: Some("0.2.1".into()), ..Default::default() };

        // Newer: both versions, each with its date; no downgrade.
        let (d, m) = (on_releases(), fake("0.2.2"));
        let saved = d.path().join("saved.json");
        let mut s = session(d.path(), Some(saved.clone()), &m);
        let out = s.exec("request system update").unwrap();
        let shown = format!("[edit system software]\n-   torq 0.2.1 ({now});\n+   torq 0.2.2 ({newer});\n");
        assert!(out.starts_with(&shown) && !out.contains("downgrade"), "{out}");
        assert!(out.ends_with("TorqOS release 0123456789ab (TorqOS 0.2.2): signed by the TorqOS release key.\n"), "{out}");
        // Kept with the candidate: another session shows it too, without fetching again.
        let mut again = session(d.path(), Some(saved), &m);
        again.exec("configure").unwrap();
        assert_eq!(again.exec("show | compare").unwrap(), shown);
        assert_eq!(m.release_checks.borrow().len(), 1, "one fetch");
        again.exec("commit").unwrap();
        assert!(m.asked.borrow().last().unwrap().starts_with(&shown), "the commit asks with the versions: {:?}", m.asked.borrow());

        // Older by version, though newer by date (a backport released after): a downgrade, said so.
        let (d, m) = (on_releases(), fake("0.1.9"));
        let mut s = session(d.path(), None, &m);
        let out = s.exec("request system update").unwrap();
        assert!(out.starts_with(&format!("[edit system software]\n-   torq 0.2.1 ({now});\n+   torq 0.1.9 ({newer});\n## TorqOS 0.1.9 is older than 0.2.1, which runs now: a downgrade\n")), "{out}");
        assert!(!out.contains("older software than now"), "the dates do not decide: {out}");
        s.exec("configure").unwrap();
        assert!(s.exec("commit").is_ok());
        assert!(m.asked.borrow().last().unwrap().contains("## TorqOS 0.1.9 is older than 0.2.1, which runs now: a downgrade"), "{:?}", m.asked.borrow());

        // A pre-release is named by the tag its signed commit gives. Its number is the running one's
        // (which never says a pre-release: its source's), so the dates decide: newer, no downgrade;
        // older, the date's downgrade, as for the same number rebuilt.
        let (d, m) = (on_releases(), Fake { running: Some("0.3.0".into()), ..fake("0.3.0-rc1") });
        let mut s = session(d.path(), None, &m);
        let out = s.exec("request system update").unwrap();
        assert!(out.starts_with(&format!("[edit system software]\n-   torq 0.3.0 ({now});\n+   torq 0.3.0-rc1 ({newer});\n")) && !out.contains("downgrade"), "{out}");
        for release in ["0.3.0-rc1", "0.3.0"] {
            let (d, m) = (on_releases(), Fake { running: Some("0.3.0".into()), release_date: Some(OLD), ..fake(release) });
            let mut s = session(d.path(), None, &m);
            let out = s.exec("request system update").unwrap();
            assert!(out.contains("## older software than now: a downgrade\n") && !out.contains("## TorqOS"), "{release}, older by date: {out}");
        }
        // A release whose signed commit does not name its tag: its number, said to be either.
        let (d, m) = (on_releases(), Fake { release_inexact: true, ..fake("0.2.2") });
        let mut s = session(d.path(), None, &m);
        let out = s.exec("request system update").unwrap();
        assert!(out.starts_with(&format!("[edit system software]\n-   torq 0.2.1 ({now});\n+   torq 0.2.2, a release or a pre-release ({newer});\n")), "{out}");
        assert!(out.contains("TorqOS release 0123456789ab (TorqOS 0.2.2, a release or a pre-release): signed"), "{out}");

        // The running version names the old side only against the configuration in effect: a candidate
        // based on an older configuration compares with that one, not with what runs.
        let (d, m) = (on_releases(), fake("0.2.2"));
        let saved = d.path().join("saved.json");
        let mut s = session(d.path(), Some(saved), &m);
        run(&mut s, &["configure", "set time timeZone UTC", "exit"]);
        sh(d.path(), "printf '{ \"host-name\": \"three\" }\\n' > system/host.json && git commit -qam third");
        let out = s.exec("request system update").unwrap();
        assert!(out.starts_with(&format!("[edit system software]\n-   torq {now};\n+   torq 0.2.2 ({newer});\n")), "{out}");

        // No version read from the release, or none known running: dates, as before.
        for m in [Fake { release_version: None, ..fake("") }, Fake { running: None, ..fake("0.2.2") }] {
            let d = on_releases();
            let mut s = session(d.path(), None, &m);
            let out = s.exec("request system update").unwrap();
            let one = |v: &Option<String>, date: &str| v.as_ref().map_or(date.to_string(), |v| format!("{v} ({date})"));
            assert!(out.starts_with(&format!("[edit system software]\n-   torq {};\n+   torq {};\n", one(&m.running, &now), one(&m.release_version, &newer))), "{out}");
            assert!(!out.contains("downgrade"), "{out}");
        }
    }

    /// ADR-028: a machine set up from the image runs the TorqOS inside it; its first update moves it to
    /// the releases. From then on, an update takes only a commit the release key signed.
    #[test]
    fn updates_come_from_the_releases_signed() {
        let rev = "0123456789abcdef0123456789abcdef01234567";
        let image = "path:/nix/store/0123456789abcdfghijklmnpqrsvwxyz-source";
        let machine = |source: &str| {
            let d = repo_with_software();
            sh(d.path(), &format!("printf '{{\\n  inputs = {{\\n    torq.url = \"{source}\";\\n  }};\\n}}\\n' > flake.nix && git add -A && git commit -qm flake"));
            d
        };
        let releases = RELEASES;

        // From the image: moved to the releases, the newest one checked, both in the candidate.
        let d = machine(image);
        let m = Fake { answer: true, release: Some((rev.into(), true)), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        let out = s.exec("request system update").unwrap();
        assert!(out.starts_with(&format!("This machine runs the TorqOS it was installed with: the update moves it to TorqOS's releases ({releases}).\n[edit system software]\n")), "{out}");
        assert!(out.ends_with("TorqOS release 0123456789ab: signed by the TorqOS release key.\nThe new source is locked into the candidate: `commit` installs it.\n"), "{out}");
        assert_eq!(*m.release_checks.borrow(), [rev]);
        assert!(m.flakes.borrow()[0].contains(&format!("torq.url = \"{releases}\";")), "locked as it will be");
        s.exec("configure").unwrap();
        let compare = s.exec("show | compare").unwrap();
        assert!(compare.starts_with(&format!("[edit system software torq]\n-   source {image};\n+   source {releases};\n")), "{compare}");
        assert_eq!(s.exec("commit").unwrap(), "commit complete (change #42)\n");
        assert!(m.commits.borrow()[0].0.contains(&format!("+    torq.url = \"{releases}\";")));

        // A commit the release key did not sign: refused, and nothing is loaded.
        let d = machine(image);
        let m = Fake { answer: true, release: Some((rev.into(), false)), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        let e = format!("{:#}", s.exec("request system update").unwrap_err());
        assert_eq!(e, "release 0123456789ab is not signed by the TorqOS release key");
        s.exec("configure").unwrap();
        assert_eq!(s.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.\n");

        // On the releases already: the update is of them, checked the same way.
        let d = machine(releases);
        let m = Fake { answer: true, release: Some((rev.into(), true)), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        let out = s.exec("request system update").unwrap();
        assert!(out.ends_with("Loaded into the candidate: `commit` (in configuration mode) installs it.\nTorqOS release 0123456789ab: signed by the TorqOS release key.\n"), "{out}");
        let m = Fake { answer: true, release: Some((rev.into(), false)), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        assert!(format!("{:#}", s.exec("request system update").unwrap_err()).contains("not signed by the TorqOS release key"));
        s.exec("configure").unwrap();
        assert_eq!(s.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.\n");
        // At the releases' earlier address (a machine installed from 0.3.2): the update moves the source to their
        // address now, in the candidate, said and shown; the release checked the same, at their address now.
        let d = machine(FORMER);
        let m = Fake { answer: true, release: Some((rev.into(), true)), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        let out = s.exec("request system update").unwrap();
        assert!(out.starts_with(&format!("TorqOS's releases have a new address: the update moves this machine's source from {FORMER} to {releases} (the same releases, signed by the same key).\n")), "{out}");
        assert!(out.contains("TorqOS release 0123456789ab: signed by the TorqOS release key.\n"), "{out}");
        assert_eq!(*m.release_checks.borrow(), [rev]);
        assert!(m.flakes.borrow()[0].contains(&format!("torq.url = \"{releases}\";")), "locked at the address now");
        s.exec("configure").unwrap();
        let compare = s.exec("show | compare").unwrap();
        assert!(compare.starts_with(&format!("[edit system software torq]\n-   source {FORMER};\n+   source {releases};\n")), "{compare}");
        assert_eq!(s.exec("commit").unwrap(), "commit complete (change #42)\n");
        // Not signed: refused at the earlier address too, nothing loaded.
        let d = machine(FORMER);
        let m = Fake { answer: true, release: Some((rev.into(), false)), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        assert!(format!("{:#}", s.exec("request system update").unwrap_err()).contains("not signed by the TorqOS release key"));
        s.exec("configure").unwrap();
        assert_eq!(s.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.\n");
        // Set by hand to the earlier address: still the releases, so still checked (and refused unsigned).
        let d = machine(releases);
        for (signed, ok) in [(true, true), (false, false)] {
            let m = Fake { answer: true, release: Some((rev.into(), signed)), ..Default::default() };
            let mut s = session(d.path(), None, &m);
            s.exec("configure").unwrap();
            let r = s.exec(&format!("set system software torq source \"{FORMER}\""));
            assert_eq!(r.is_ok(), ok, "{r:?}");
            assert_eq!(*m.release_checks.borrow(), [rev], "checked at the earlier address too");
        }
        // The releases as a tarball (`github:`, at the earlier address here): refused, not checked, nothing loaded.
        let d = machine(releases);
        let m = Fake { answer: true, release: Some((rev.into(), true)), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        s.exec("configure").unwrap();
        let e = format!("{:#}", s.exec("set system software torq source github:netstacks/torqos-releases").unwrap_err());
        assert!(e.contains("refused: the releases are taken as git"), "{e}");
        assert!(m.release_checks.borrow().is_empty(), "never taken as checked");
        assert_eq!(s.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.\n");
        // Any other source: no releases, nothing to check.
        let d = machine("github:netstacks/torqos");
        let m = Fake { answer: true, ..Default::default() };
        let mut s = session(d.path(), None, &m);
        s.exec("request system update").unwrap();
        assert!(m.release_checks.borrow().is_empty());
    }

    #[test]
    fn up_to_date_software_loads_nothing() {
        let (d, m) = (repo(), Fake::default());
        sh(d.path(), &format!("printf '%s' '{}' > flake.lock && git add -A && git commit -qm newest", lock(NEWER)));
        let mut s = session(d.path(), None, &m);
        assert_eq!(s.exec("request system update").unwrap(), "This machine has the newest software: nothing to load.\n");
        assert_eq!(s.exec("configure").unwrap(), "Entering configuration mode\n");
        assert_eq!(s.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.
");
    }

    #[test]
    fn software_rollback_loads_an_earlier_commits_software_as_a_downgrade() {
        let (d, m) = (repo_with_software(), Fake::default());
        let saved = d.path().join("saved.json");
        let mut s = session(d.path(), Some(saved.clone()), &m);
        let out = s.exec("request system software rollback 1").unwrap();
        let (now, old) = (crate::pkg::ymd(NOW), crate::pkg::ymd(OLD));
        assert!(out.starts_with(&format!("[edit system software]\n-   torq {now};\n+   torq {old};\n## older software than now: a downgrade\n")), "{out}");
        assert_eq!(
            s.exec("request system software rollback 0").unwrap(),
            "Configuration 0 has this machine's software already.\nThe software loaded into the candidate before is dropped.\n",
            "going back to the base's software drops the downgrade, and says so"
        );
        let e = format!("{:#}", s.exec("request system software rollback 2").unwrap_err());
        assert!(e.contains("configuration 2 has no flake.lock"), "{e}");
        // Software that is not a flake.lock is never loaded.
        let (d2, m2) = (repo_with_software(), Fake::default());
        sh(d2.path(), "printf 'not json' > flake.lock && git commit -qam broken");
        let mut s2 = session(d2.path(), None, &m2);
        let e = format!("{:#}", s2.exec("request system software rollback 0").unwrap_err());
        assert!(e.contains("not JSON; nothing loaded"), "{e}");
        // Loading the same software again leaves nothing to commit; another session sees what is kept.
        s.exec("request system software rollback 1").unwrap();
        let mut again = session(d.path(), Some(saved.clone()), &m);
        again.exec("configure").unwrap();
        assert!(again.exec("show | compare").unwrap().contains(&format!("+   torq {old};")), "the candidate keeps its software");
        assert_eq!(again.exec("exit").unwrap(), "The candidate has changes not yet committed: they are kept (`configure` returns to them, `rollback 0` discards them).\n");
        again.exec("configure").unwrap();
        assert_eq!(again.exec("rollback 0").unwrap(), "Discarded 1 change: the candidate is the configuration in effect.\n");
        assert_eq!(again.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.
", "rollback 0 discards the software too");
        // `rollback <n>` loads a configuration, never its software.
        again.exec("rollback 1").unwrap();
        assert!(!again.exec("show | compare").unwrap().contains("software"), "rollback n leaves the software alone");
    }

    #[test]
    fn the_software_is_loaded_against_the_candidates_base() {
        let (d, m) = (repo_with_software(), Fake::default());
        let mut s = session(d.path(), None, &m);
        s.exec("configure").unwrap();
        s.exec("set system time-zone UTC").unwrap();
        let base = s.repo.head().unwrap();
        sh(d.path(), "printf '{ \"host-name\": \"other\" }\\n' > system/host.json && git commit -qam other");
        let out = s.exec("run request system update").unwrap();
        assert_eq!(m.bases.borrow().as_slice(), [base], "the candidate's base, not HEAD");
        assert!(out.contains("has changed since your candidate was started") && out.contains("`rollback 0` starts over"), "{out}");
    }

    #[test]
    fn rollback_n_keeps_the_loaded_software_rollback_0_drops_it() {
        let (d, m) = (repo_with_software(), Fake::default());
        let mut s = session(d.path(), None, &m);
        s.exec("request system update").unwrap();
        s.exec("configure").unwrap();
        assert_eq!(s.exec("rollback 3").unwrap(), "Loaded configuration 3: 2 changes from the configuration in effect (`show | compare` lists them; `commit` makes it the machine's). The software loaded into the candidate is kept.\n");
        let c = s.exec("show | compare").unwrap();
        assert!(c.contains("hostName one;") && c.contains("[edit system software]"), "{c}");
        assert_eq!(s.exec("rollback 0").unwrap(), "Discarded 2 changes: the candidate is the configuration in effect.\n");
        assert_eq!(s.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.
");
    }

    /// The release's version names the new side only while the lock is at the very commit that was
    /// checked: a lock at another commit (loaded since, or written by someone else) shows its date.
    #[test]
    fn a_release_version_belongs_to_its_commit() {
        let lock = |rev: &str, t: u64| format!(r#"{{"nodes":{{"root":{{"inputs":{{"torq":"torq"}}}},"torq":{{"locked":{{"type":"git","rev":"{rev}","lastModified":{t},"narHash":"h{t}"}}}}}},"version":7}}"#);
        let (checked, other) = ("a".repeat(40), "b".repeat(40));
        let v = Versions { running: Some("0.2.1".into()), release: Some(candidate::Release { rev: checked.clone(), version: crate::release::Version { number: "0.1.0".into(), exact: true } }) };
        let old = lock(&"c".repeat(40), NOW);
        let at = software_compare(Some(old.as_bytes()), &Some(lock(&checked, NEWER)), &v);
        assert!(at.contains("+   torq 0.1.0 (") && at.contains("## TorqOS 0.1.0 is older than 0.2.1"), "{at}");
        let elsewhere = software_compare(Some(old.as_bytes()), &Some(lock(&other, NEWER)), &v);
        assert_eq!(elsewhere, format!("[edit system software]\n-   torq 0.2.1 ({});\n+   torq {};\n", crate::pkg::ymd(NOW), crate::pkg::ymd(NEWER)));
    }

    #[test]
    fn the_software_comparison_shows_every_move_safely() {
        let node = |t: u64| format!(r#"{{"locked":{{"lastModified":{t},"narHash":"h{t}"}}}}"#);
        let lock = |nodes: &[(&str, String)]| {
            let n: Vec<String> = nodes.iter().map(|(k, v)| format!("{}:{v}", serde_json::to_string(k).unwrap())).collect();
            format!(r#"{{"nodes":{{"root":{{}},{}}},"version":7}}"#, n.join(","))
        };
        let (a, b) = (lock(&[("torq", node(NOW)), ("extra", node(OLD))]), lock(&[("torq", node(NOW - 10))]));
        let out = software_compare(Some(a.as_bytes()), &Some(b.clone()), &Versions::default());
        assert!(out.contains("-   extra ") && !out.contains("+   extra"), "a removed input shows: {out}");
        assert!(out.contains("## older software than now: a downgrade"), "ten seconds older, in the same minute, is older: {out}");
        let evil = lock(&[("torq", node(NOW)), ("x;\n+   fine", node(NEWER))]);
        let out = software_compare(Some(b.as_bytes()), &Some(evil), &Versions::default());
        assert!(!out.lines().any(|l| l.starts_with("+   fine")), "a name draws no line of its own: {out}");
    }

    #[test]
    fn loading_the_bases_software_says_it_drops_what_was_loaded() {
        let (d, m) = (repo(), Fake::default());
        sh(d.path(), &format!("printf '%s' '{}' > flake.lock && git add -A && git commit -qm old", lock(OLD)));
        sh(d.path(), &format!("printf '%s' '{}' > flake.lock && git commit -qam newest", lock(NEWER)));
        let mut s = session(d.path(), None, &m);
        s.exec("request system software rollback 1").unwrap();
        assert_eq!(s.exec("request system update").unwrap(), "This machine has the newest software.\nThe software loaded into the candidate before is dropped.\n");
        assert_eq!(s.exec("configure").unwrap(), "Entering configuration mode\n");
        assert_eq!(s.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.
");
    }

    #[test]
    fn a_linked_flake_lock_is_never_followed() {
        let (d, m) = (repo(), Fake::default());
        sh(d.path(), "printf '{}' > real.lock && ln -s real.lock flake.lock && git add -A && git commit -qm link");
        let mut s = session(d.path(), None, &m);
        let e = format!("{:#}", s.exec("request system software rollback 0").unwrap_err());
        assert!(e.contains("flake.lock at") && e.contains("is not a plain file"), "{e}");
    }

    #[test]
    fn a_long_reason_wraps_on_a_screen_not_into_a_filter() {
        let d = repo();
        let head = Repo::new(d.path()).head().unwrap();
        let long = "Install htop and jq for viper, and turn on the firewall";
        let m = Fake { ledger: Some(vec![Configuration { id: head, date: "d".into(), who: "viper".into(), what: long.into(), seq: Some(1) }]), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        let head = "Rollback  Change  When  By     What\n";
        assert_eq!(s.exec("show system commit").unwrap(), format!("{head}0         #1      d     viper  {long}\n"), "no screen (a script): one line");
        s.screen = || Some(60);
        assert_eq!(s.exec("show system commit").unwrap(), format!("{head}0         #1      d     viper  Install htop and jq for\n{0}viper, and turn on the\n{0}firewall\n", " ".repeat(31)), "wrapped under where it starts");
        s.screen = || Some(40);
        assert_eq!(s.exec("show system commit").unwrap(), format!("{head}0         #1      d     viper\n    Install htop and jq for viper, and\n    turn on the firewall\n"), "too narrow beside it: under it");
        #[cfg(target_os = "linux")] // the filters' sandbox
        {
            s.screen = || Some(44);
            assert_eq!(s.exec("show system commit | wc -l").unwrap(), "2\n", "a filter reads one line per commit (and the heading)");
        }
    }

    /// After a commit confirmed rolls back, the config repo is reset to the commit before it: git's
    /// history no longer has it, the ledger does. The numbers are the ledger's.
    /// `show | compare rollback <n>`: the candidate against an earlier configuration — its settings,
    /// and the config files it has from its own base, untouched.
    #[test]
    fn compare_with_an_earlier_configuration() {
        let d = repo();
        sh(d.path(), "printf '{ ... }:\\n{\\n}\\n' > system.nix && git add -A && git commit -qm third");
        let ids: Vec<String> = Repo::new(d.path()).history(3).unwrap().into_iter().map(|c| c.id).collect();
        let conf = |id: &str, what: &str, seq| Configuration { id: id.into(), date: "d".into(), who: "viper".into(), what: what.into(), seq: Some(seq) };
        let m = Fake { ledger: Some(vec![conf(&ids[0], "third", 3), conf(&ids[1], "second", 2), conf(&ids[2], "first", 1)]), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure"]);
        assert_eq!(s.exec("show | compare rollback 0").unwrap(), "No changes: the candidate is configuration 0 (rollback 0).\n");
        let one = s.exec("show | compare rollback 1").unwrap();
        assert!(one.contains("[edit config files]") && one.contains("+++ b/system.nix") && !one.contains("hostName"), "the file it has from its base: {one}");
        let two = s.exec("show | compare rollback 2").unwrap();
        assert!(two.contains("-   hostName one;") && two.contains("+   hostName two;"), "{two}");
        assert_eq!(s.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.\n", "against its own base, as before");
        assert!(s.exec("show | compare rollback 9").unwrap_err().to_string().contains("9"), "a configuration it does not have");
    }

    #[test]
    fn rollback_numbers_are_the_ledgers() {
        let d = repo();
        let ids: Vec<String> = Repo::new(d.path()).history(2).unwrap().into_iter().map(|c| c.id).collect();
        let (two, one) = (ids[0].clone(), ids[1].clone());
        sh(d.path(), "git reset -q --hard HEAD~1");
        let conf = |id: &str, who: &str, what: &str, seq| Configuration { id: id.into(), date: "d".into(), who: who.into(), what: what.into(), seq: Some(seq) };
        let m = Fake {
            ledger: Some(vec![conf(&one, "broker", "Change #2 rolled back", 3), conf(&two, "viper", "host two", 2), conf(&one, "user", "init", 1)]),
            ..Default::default()
        };
        let mut s = session(d.path(), None, &m);
        let commits = s.exec("show system commit").unwrap();
        assert_eq!(commits, "Rollback  Change  When  By      What\n0         #3      d     broker  Change #2 rolled back\n1         #2      d     viper   host two\n2         #1      d     user    init\n", "rollback number, change number");
        assert!(s.exec("show system commit | display detail").unwrap().contains(&format!("    commit {two}\n")));
        assert_eq!(s.exec("request system revert #2").unwrap(), s.exec("request system revert 2").unwrap(), "a change number as the ledger writes it");
        assert_eq!(s.exec("show system rollback 1").unwrap(), "networking {\n    hostName two;\n}\n", "git's history alone has no 1");
        s.exec("configure").unwrap();
        s.exec("rollback 1").unwrap();
        assert!(s.exec("show | compare").unwrap().contains("+   hostName two;"));
        let e = format!("{:#}", s.exec("rollback 3").unwrap_err());
        assert_eq!(e, "there is no configuration 3: there are 3 (0 to 2; `show system commit` lists them)", "the line is named once, by the shell");
    }

    #[test]
    fn a_repo_away_from_the_ledger_is_said() {
        let d = repo();
        let first = Repo::new(d.path()).history(2).unwrap()[1].id.clone();
        let m = Fake { ledger: Some(vec![Configuration { id: first, date: "d".into(), who: "u".into(), what: "w".into(), seq: Some(1) }]), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        let out = s.exec("show system commit").unwrap();
        assert!(out.ends_with("not where the ledger says: `show system alarms`\n"), "{out}");
        s.exec("configure").unwrap();
        s.exec("set system host-name x").unwrap();
        s.exec("rollback 0").unwrap();
        assert_eq!(s.exec("show").unwrap(), "networking {\n    hostName two;\n}\n", "rollback 0: what is active (HEAD)");
        // 0 is what is active for every command, not the ledger's newest.
        assert_eq!(s.exec("run show system rollback 0").unwrap(), "networking {\n    hostName two;\n}\n");
        let e = format!("{:#}", s.exec("run request system software rollback 0").unwrap_err());
        assert!(e.contains("configuration 0 has no flake.lock"), "HEAD's, not the ledger's: {e}");
    }

    #[test]
    fn the_drift_note_counts_as_the_broker_does() {
        // An interrupted change (which numbers nothing) moved the repo: the broker says all is well.
        let d = repo();
        let ids: Vec<String> = Repo::new(d.path()).history(2).unwrap().into_iter().map(|c| c.id).collect();
        let conf = |id: &str| Configuration { id: id.into(), date: "d".into(), who: "u".into(), what: "w".into(), seq: Some(1) };
        let m = Fake { ledger: Some(vec![conf(&ids[1])]), ledger_at: Some(ids[0].clone()), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        assert!(!s.exec("show system commit").unwrap().contains("##"), "no drift");
        // A configuration whose commit is gone says so, not git's error.
        let missing = "0123456789abcdef0123456789abcdef01234567";
        let m = Fake { ledger: Some(vec![conf(&ids[0]), conf(missing)]), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        let e = format!("{:#}", s.exec("show system rollback 1").unwrap_err());
        assert!(e.contains("configuration 1 (commit 0123456789ab) is no longer in the config repo"), "{e}");
    }

    #[test]
    fn the_ledger_and_reverting_one_change() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        assert_eq!(s.exec("show system ledger").unwrap(), "ledger 20 fitting None\n", "no window");
        s.screen = || Some(50);
        assert_eq!(s.exec("show system ledger").unwrap(), "ledger 20 fitting Some(50)\n", "fitting the window");
        #[cfg(target_os = "linux")] // the filters' sandbox
        assert_eq!(s.exec("show system ledger | head").unwrap(), "ledger 20 fitting None\n", "a filter reads whole rows, as before");
        s.screen = || None;
        assert_eq!(s.exec("show system ledger 5 | wc -l").unwrap(), "1\n");
        assert!(format!("{:#}", s.exec("show system ledger 0").unwrap_err()).contains("1 to 10000"));
        assert_eq!(s.exec("request system revert 7").unwrap(), "reverted 7 for dev\n");
        assert!(format!("{:#}", s.exec("request system revert x").unwrap_err()).contains("'x' is not a number (change numbers: 1, 2, …)"));
        // Snapshots, several at once (KNOWN-GAPS 6zzzl): numbers as they are, a span the ones there are in it (the fake
        // has 15, 13, 7, 5 and 3, newest first as the broker lists them), in the order named and a span lowest first, each once; a span with none, a backwards one, or a word, refused.
        assert_eq!(s.exec("request system snapshot delete 13").unwrap(), "#13 deleted for dev\n");
        assert_eq!(s.exec("request system snapshot delete #15,3-7,5").unwrap(), "#15 #3 #5 #7 deleted for dev\n");
        assert_eq!(s.exec("request system snapshot delete 1-100").unwrap(), "#3 #5 #7 #13 #15 deleted for dev\n");
        assert!(format!("{:#}", s.exec("request system snapshot delete 8-12").unwrap_err()).contains("no snapshot is from before a change from #8 to #12"));
        assert!(format!("{:#}", s.exec("request system snapshot delete 7-3").unwrap_err()).contains("goes backwards"));
        assert!(format!("{:#}", s.exec("request system snapshot delete 3,x").unwrap_err()).contains("'x' is not a change number"));
        s.exec("configure").unwrap();
        assert_eq!(s.exec("run request system revert 3").unwrap(), "reverted 3 for dev\n");
    }

    #[test]
    fn turning_ssh_on_shows_the_keys_it_admits_and_needs_one() {
        let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set services openssh enable true"]);
        let e = format!("{:#}", s.exec("commit").unwrap_err());
        assert!(e.contains("lets in dev's keys only, and they have none") && e.contains("PasswordAuthentication true"), "{e}");
        // Asked about the change first (ADR-069: the broker evaluates it after the password); refused once that found
        // nobody could log in: nothing committed, nothing more asked.
        assert!(m.commits.borrow().is_empty() && m.asked.borrow().len() == 1 && !m.last_asked().contains("Keys"), "asked once, nothing committed");
        assert_eq!(m.ssh_asked.borrow()[0]["files"][0], "nixos/services.json", "as the change will have it");
        // The old list is never added to: it says what to set instead.
        let e = format!("{:#}", s.exec("set torq services enabled ssh").unwrap_err());
        assert!(e.contains("old list of services: `set services openssh enable true` turns it on"), "{e}");

        let m = Fake { answer: true, keys: vec!["    256 SHA256:abc dev@mac (ED25519)  (from /home/dev/.ssh/authorized_keys)".into()], ..Default::default() };
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set services openssh enable true"]);
        assert_eq!(s.exec("commit").unwrap(), "commit complete (change #42)\n");
        assert_eq!(m.asked.borrow().len(), 2, "the change, then the keys the evaluation found");
        let q = m.last_asked();
        assert!(q.contains("Keys that will be able to log in as dev:\n    256 SHA256:abc dev@mac (ED25519)  (from /home/dev/.ssh/authorized_keys)\n"), "{q}");
    }

    /// SSH already on: a change to who can log in is checked as turning it on is (audit of
    /// 2026-11-01) — the last key removed, passwords turned off with no key: refused; other keys:
    /// shown; nothing about SSH changed: nothing asked.
    #[test]
    fn a_change_to_who_can_log_in_is_checked_with_ssh_already_on() {
        let keys_only = Ssh { on: true, passwords: false };
        let with_passwords = Ssh { on: true, passwords: true };
        let key = "    256 SHA256:abc dev@mac (ED25519)  (from /home/dev/.ssh/authorized_keys)".to_string();
        let commit = |m: &Fake| {
            let d = repo();
            let mut s = session(d.path(), None, m);
            run(&mut s, &["configure", "set system host-name three"]);
            s.exec("commit").map_err(|e| format!("{e:#}"))
        };
        // The last key removed, SSH keys only.
        let m = Fake { answer: true, ssh_state: Some((keys_only, keys_only)), keys_before: Some(vec![key.clone()]), ..Default::default() };
        let e = commit(&m).unwrap_err();
        assert!(e.contains("not committed: SSH here would let in dev's keys only, and they have none"), "{e}");
        assert!(m.commits.borrow().is_empty());
        // Passwords turned off, no key.
        let m = Fake { answer: true, ssh_state: Some((with_passwords, keys_only)), ..Default::default() };
        assert!(commit(&m).unwrap_err().contains("they have none"));
        // Passwords turned off, with a key: the keys are approved as they are.
        let m = Fake { answer: true, ssh_state: Some((with_passwords, keys_only)), keys: vec![key.clone()], ..Default::default() };
        commit(&m).unwrap();
        assert!(m.last_asked().contains("Keys that will be able to log in as dev:"), "{}", m.last_asked());
        // Other keys than before: shown.
        let m = Fake { answer: true, ssh_state: Some((keys_only, keys_only)), keys: vec![key.clone()], keys_before: Some(vec![]), ..Default::default() };
        commit(&m).unwrap();
        assert!(m.last_asked().contains("Keys that will be able to log in as dev:"));
        // The same keys: nothing to say. Passwords newly allowed: said.
        let m = Fake { answer: true, ssh_state: Some((keys_only, keys_only)), keys: vec![key.clone()], ..Default::default() };
        commit(&m).unwrap();
        assert!(!m.last_asked().contains("Keys that"), "{}", m.last_asked());
        assert_eq!(m.asked.borrow().len(), 1, "nothing more to read: not asked again");
        let m = Fake { answer: true, ssh_state: Some((keys_only, with_passwords)), keys: vec![key], ..Default::default() };
        commit(&m).unwrap();
        assert!(m.last_asked().contains("! SSH will accept passwords"), "{}", m.last_asked());
    }

    #[test]
    fn ssh_already_on_asks_no_keys() {
        let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
        sh(d.path(), "printf '[\\n  \"ssh\"\\n]\\n' > services.json && git add -A && git commit -qm ssh");
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three"]);
        s.exec("commit").unwrap();
        assert!(m.ssh_asked.borrow().is_empty());
    }

    #[test]
    fn show_services_lists_what_the_configuration_turns_on() {
        let (d, m) = (repo(), Fake::default());
        assert!(session(d.path(), None, &m).exec("show services").unwrap().starts_with("No services are turned on"));
        sh(d.path(), "mkdir -p nixos && printf '{\\n  \"openssh\": { \"enable\": true },\\n  \"printing\": { \"enable\": false }\\n}\\n' > nixos/services.json && printf '[\\n  \"podman\"\\n]\\n' > services.json && git add -A && git commit -qm on");
        let out = session(d.path(), None, &m).exec("show services").unwrap();
        assert!(out.starts_with("Services the configuration turns on:\n"), "{out}");
        assert!(out.contains("  services openssh") && out.contains("SSH: keys only; root never logs in"), "{out}");
        assert!(out.contains("  virtualisation podman") && !out.contains("printing"), "the old list's too; only what is on: {out}");
        assert!(out.contains("! Some come from the old list of services (services.json). To move them: `set virtualisation podman enable true`"), "{out}");
    }

    /// The whole device: what it runs, and what is set outside the tree, as comments a file keeps.
    #[test]
    fn show_configuration_names_the_whole_device() {
        let (d, m) = (repo(), Fake::default());
        let lock = r#"{"nodes":{"root":{"inputs":{"torq":"torq","nixpkgs":["torq","nixpkgs"]}},"torq":{"locked":{"lastModified":1793000000}},"nixpkgs":{"locked":{"lastModified":1790000000}}},"version":7}"#;
        sh(d.path(), &format!("printf '%s' '{lock}' > flake.lock && printf '{{ }}\\n' > machine.nix && printf '{{ }}\\n' > flake.nix && git add -A && git commit -qm device"));
        let mut s = session(d.path(), None, &m);
        let out = s.exec("show configuration").unwrap();
        assert_eq!(
            out,
            "networking {\n    hostName two;\n}\n## software: torq 2026-10-26\n## also set outside this configuration, in Nix: machine.nix\n",
            "the machine's own inputs only (nixpkgs follows torq\x27s)"
        );
        assert!(!s.exec("show configuration system").unwrap().contains("##"), "a part of it is just that part");
        assert!(s.exec("show configuration | display set").unwrap().ends_with("in Nix: machine.nix\n"));
        // The candidate names the software it would install.
        s.exec("request system update").unwrap();
        s.exec("configure").unwrap();
        assert!(s.exec("show").unwrap().contains(&format!("## software: torq {}\n", crate::pkg::ymd(NEWER))));
        // And what it shows reads back: comments are not commands.
        let saved = s.exec("run show configuration | display set").unwrap();
        for line in saved.lines() {
            s.exec(line).unwrap_or_else(|e| panic!("{line}: {e:#}"));
        }
    }

    /// A list value that is exactly `|` comes back from `| display set` (KNOWN-GAPS 6q): written inside
    /// brackets, it is a value, not a pipe, and a pipe outside brackets is still a pipe.
    #[test]
    fn a_bar_as_a_lists_value_comes_back_from_display_set() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", r#"set services httpd virtualHosts example.com serverAliases [ "|" a ]"#]);
        let shown = s.exec("show | display set").unwrap();
        assert!(shown.contains(r#"serverAliases [ "|" ]"#), "{shown}");
        let (d2, m2) = (repo(), Fake::default());
        let mut again = session(d2.path(), None, &m2);
        again.exec("configure").unwrap();
        for line in shown.lines() {
            again.exec(line).unwrap_or_else(|e| panic!("{line}: {e:#}"));
        }
        assert_eq!(again.exec("show").unwrap(), s.exec("show").unwrap());
        // `delete` names it the same way, and the pipe after a command is still a pipe.
        again.exec(r#"delete services httpd virtualHosts example.com serverAliases [ "|" ]"#).unwrap();
        assert!(!again.exec("show").unwrap().contains('|'));
        assert!(again.exec("show | wc -l").is_ok());
        // Unquoted inside a list it is not guessed at; the line is refused.
        assert!(words("set a [ b | c ]").is_err());
        assert_eq!(words(r#"show | grep "[" | wc"#).unwrap(), ["show", "|", "grep", "[", "|", "wc"]);
    }

    /// A single value that is exactly `|` comes back from `| display set` too (KNOWN-GAPS 6q): written
    /// `[ "|" ]`, it is the value; after any other value a pipe is still a pipe.
    #[test]
    fn a_bar_as_a_single_value_comes_back_from_display_set() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", r#"set fileSystems /data fsType [ "|" ]"#]);
        let shown = s.exec("show | display set").unwrap();
        assert!(shown.contains(r#"fsType [ "|" ]"#), "{shown}");
        let (d2, m2) = (repo(), Fake::default());
        let mut again = session(d2.path(), None, &m2);
        again.exec("configure").unwrap();
        for line in shown.lines() {
            again.exec(line).unwrap_or_else(|e| panic!("{line}: {e:#}"));
        }
        assert_eq!(again.exec("show | display set").unwrap(), shown);
        // Another value is written plain, and a pipe after it is a pipe.
        run(&mut again, &["set fileSystems /data fsType ext4"]);
        let plain = again.exec("show | display set").unwrap();
        assert!(plain.contains("fsType ext4") && !plain.contains('['), "{plain}");
        assert!(again.exec("show | display set | wc -l").is_ok());
        // Bare, a bar is not a value.
        assert!(words("set fileSystems /data fsType |").is_ok());
        assert!(s.exec("set fileSystems /data fsType |").is_err());
    }

    /// A NixOS setting commits as its nixos/ file, system tier, asked; a person's own packages,
    /// by their NixOS path, stay user tier.
    #[test]
    fn nixos_settings_commit_as_their_files_at_their_tier() {
        let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set virtualisation docker enable true", "set networking firewall allowedTCPPorts [ 80 443 ]"]);
        assert_eq!(s.exec("show | compare").unwrap(), "[edit networking firewall]\n+   allowedTCPPorts [ 80 443 ];\n[edit virtualisation docker]\n+   enable true;\n");
        s.exec("commit check").unwrap();
        let checked: Vec<String> = m.checks.borrow()[0].iter().map(|(p, _)| p.clone()).collect();
        assert_eq!(checked, ["nixos/networking.json", "nixos/virtualisation.json"], "checked as the files it writes");
        assert_eq!(s.exec("commit").unwrap(), "commit complete (change #42)\n");
        let (diff, _, tier, reason, _) = m.commits.borrow()[0].clone();
        assert!(diff.contains("+++ b/nixos/virtualisation.json") && diff.contains("\"enable\": true"), "{diff}");
        assert_eq!(tier, "system");
        assert_eq!(reason, "+ networking firewall allowedTCPPorts [ 80 443 ]; + virtualisation docker enable true;");
        assert!(m.asked.borrow()[0].contains("This changes the system (all users)."));
        // Your own packages, by their NixOS path: your folder, no question.
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set users users dev packages [ htop ]"]);
        assert_eq!(s.exec("commit").unwrap(), "commit complete (change #42)\n");
        assert_eq!(m.commits.borrow()[0].2, "user");
        assert!(m.commits.borrow()[0].0.contains("+++ b/users/dev/packages.json"));
        assert!(m.asked.borrow().is_empty());
    }

    /// Config files: attached in the tree, edited in the candidate, shown as their raw diff, committed
    /// as the files they are (system tier, asked), kept across sessions; SSH counted however it is set.
    /// A file that is not Nix as written: edited again when the person wants, else kept as it is
    /// (nothing typed lost), saying so.
    #[test]
    fn a_file_not_nix_is_edited_again_or_kept_saying_so() {
        let broken = "{ ... }:\n{\n  services.httpd.enable = true;\n";
        let fixed = "{ ... }:\n{\n  services.httpd.enable = true;\n}\n";
        let (d, m) = (repo(), Fake { answer: true, edit_to: Some(broken.into()), edit_again: Some(fixed.into()), ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure"]);
        assert!(s.exec("file edit a.nix").unwrap().starts_with("a.nix: changed in the candidate (not attached"));
        assert_eq!(m.edited.borrow()[1], ("a.nix".into(), broken.into()), "edited again from what was typed");
        assert!(m.asked.borrow()[0].starts_with("a.nix is not Nix as written: unexpected end of file, at a.nix:3:1\nEdit it again?"), "{:?}", m.asked.borrow());
        assert_eq!(s.exec("file show a.nix").unwrap(), fixed);
        let (d, m) = (repo(), Fake { no: true, edit_to: Some(broken.into()), ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure"]);
        assert_eq!(s.exec("file edit a.nix").unwrap(), "a.nix: changed in the candidate, but not Nix yet (unexpected end of file, at a.nix:3:1): `file edit a.nix` to fix it; `commit` refuses it until then\n");
        assert_eq!(s.exec("file show a.nix").unwrap(), broken, "kept as typed");
        assert_eq!(s.exec("rollback 0").unwrap(), "Discarded 1 change: the candidate is the configuration in effect.\n", "a file is one change, however many lines");
        // A sentence a command answers with fits the window (said): not cut mid-word by the terminal.
        s.screen = || Some(40);
        let said = s.exec("rollback 0").unwrap();
        assert!(said.lines().count() > 1 && said.lines().all(|l| l.chars().count() <= 40), "{said}");
    }

    #[test]
    fn config_files_are_part_of_the_configuration() {
        let (d, m) = (repo(), Fake { answer: true, edit_to: Some("{ ... }:\n{\n  services.httpd.enable = true;\n}\n".into()), ..Default::default() });
        let saved = d.path().join("candidate.json");
        let mut s = session(d.path(), Some(saved.clone()), &m);
        run(&mut s, &["configure", "file edit services/httpd.nix"]);
        assert_eq!(m.edited.borrow()[0], ("services/httpd.nix".into(), new_nix_file("services/httpd.nix")), "a new file starts as an empty module, saying what it is");
        assert!(new_nix_file("services/httpd.nix").contains("set <place> config services/httpd.nix") && new_nix_file("x.nix").ends_with("{ config, lib, pkgs, ... }:\n{\n}\n"));
        run(&mut s, &["set services httpd config services/httpd.nix"]);
        assert_eq!(s.exec("show services httpd").unwrap(), "config services/httpd.nix;\n");
        assert_eq!(s.exec("show services | display set").unwrap(), "set services httpd config services/httpd.nix\n", "whole lines, to paste back");
        run(&mut s, &["edit services"]);
        assert_eq!(s.exec("show | display set").unwrap(), "set services httpd config services/httpd.nix\n", "from where you are, too");
        run(&mut s, &["top"]);
        // Another session (the candidate as saved) sees the same.
        let mut s2 = session(d.path(), Some(saved), &m);
        s2.exec("configure").unwrap();
        assert_eq!(s2.exec("file show services/httpd.nix").unwrap(), "{ ... }:\n{\n  services.httpd.enable = true;\n}\n");
        assert_eq!(s2.exec("file list").unwrap(), "services/httpd.nix (new in the candidate)  [attached at: services httpd]\n");
        let compare = s.exec("show | compare").unwrap();
        assert!(compare.starts_with("[edit services httpd]\n+   config services/httpd.nix;\n[edit config files]\n"), "{compare}");
        assert!(compare.contains("+++ b/services/httpd.nix") && compare.contains("+  services.httpd.enable = true;"), "{compare}");
        // Deleting an attached file is refused until it is not attached.
        assert!(s.exec("file delete services/httpd.nix").unwrap_err().to_string().contains("`delete services httpd config services/httpd.nix` first"));
        assert!(s.exec("file edit ../x.nix").is_err() && s.exec("set services httpd config /etc/x.nix").is_err());
        assert_eq!(s.exec("commit").unwrap(), "commit complete (change #42)\n");
        let (diff, _, tier, _, _) = m.commits.borrow()[0].clone();
        assert!(diff.contains("+++ b/config-files.json") && diff.contains("+  \"services httpd\": [\n+    \"services/httpd.nix\"\n+  ]"), "{diff}");
        assert!(diff.contains("+++ b/services/httpd.nix"), "{diff}");
        assert_eq!(tier, "system");
        assert!(m.asked.borrow()[0].contains("services.httpd.enable = true"), "the person approves the Nix as written");
        assert_eq!(m.checks.borrow().len(), 1, "evaluated once, SSH with it: a config file may turn it on");
        // Only a Nix file changed: SSH is still reviewed (it may turn SSH on).
        let (d, m) = (repo(), Fake { answer: true, edit_to: Some("{ ... }: { }\n".into()), ssh_state: Some((Ssh::default(), Ssh { on: true, passwords: true })), ..Default::default() });
        sh(d.path(), "printf '{ ... }:\\n{\\n}\\n' > system.nix && git add -A && git commit -qm nix");
        let saved = d.path().join("c2.json");
        let mut s = session(d.path(), Some(saved.clone()), &m);
        run(&mut s, &["configure", "file edit system.nix"]);
        // Kept as it is edited: another session sees it, with nothing else done.
        let mut s2 = session(d.path(), Some(saved), &m);
        assert_eq!(run(&mut s2, &["configure", "file list"]).lines().last(), Some("system.nix (edited in the candidate)"));
        run(&mut s, &["commit"]);
        assert_eq!(*m.ssh_calls.borrow(), 1);
        let (diff, _, _, reason, _) = m.commits.borrow()[0].clone();
        assert!(diff.contains("+++ b/system.nix"));
        assert_eq!(reason, "~ config file system.nix", "the ledger says which file");
        // A deletion is kept too, and said as one.
        let saved = d.path().join("c3.json");
        run(&mut session(d.path(), Some(saved.clone()), &m), &["configure", "file delete system.nix"]);
        assert_eq!(run(&mut session(d.path(), Some(saved), &m), &["configure", "file list"]).lines().last(), Some("system.nix (deleted in the candidate)"));
        // Unattaching: `delete <place> config`; deleting the place takes it too.
        let mut d2 = crate::whole::Data::default();
        d2.attached.insert("services httpd".into(), ["a.nix".to_string()].into());
        let x = s.whole();
        assert_eq!(x.delete(&mut d2.clone(), &w("services httpd config")).unwrap(), crate::whole::Deleted::Done);
        let mut d3 = d2.clone();
        assert_eq!(x.delete(&mut d3, &w("services httpd")).unwrap(), crate::whole::Deleted::Done);
        assert!(d3.attached.is_empty());
        assert_eq!(x.delete(&mut crate::whole::Data::default(), &w("services httpd config")).unwrap(), crate::whole::Deleted::NotFound);
        // Below named entries, `config` is no name (a reserved word), and no place to attach.
        let mut d4 = crate::whole::Data::default();
        assert!(x.set(&mut d4, &w("services httpd virtualHosts config documentRoot /srv")).unwrap_err().to_string().contains("keeps the word"));
        assert!(x.set(&mut d4, &w("services httpd virtualHosts config x.nix")).is_err() && d4 == Default::default(), "not attached there either");
    }

    /// In operational mode, the active configuration's files; editing is configuration mode's.
    #[test]
    fn file_outside_configuration_mode_only_reads() {
        let (d, m) = (repo(), Fake::default());
        sh(d.path(), "printf '{ ... }: { }\\n' > system.nix && git add -A && git commit -qm nix");
        let mut s = session(d.path(), None, &m);
        assert_eq!(s.exec("file show system.nix").unwrap(), "{ ... }: { }\n");
        assert_eq!(s.exec("file list").unwrap(), "system.nix\n");
        assert!(s.exec("file edit system.nix").unwrap_err().to_string().contains("a configuration-mode command (after `file`): `configure` first"));
        assert!(s.exec("file show flake.nix").is_err(), "the repo's own structure is not a config file");
        assert!(s.exec("show configuration").unwrap().contains("in Nix: system.nix"));
        // Once attached, it is part of the configuration: shown there, not as outside it.
        sh(d.path(), "printf '{ \"services httpd\": \"system.nix\" }\\n' > config-files.json && git add -A && git commit -qm attach");
        let shown = s.exec("show configuration").unwrap();
        assert!(shown.contains("httpd {\n        config system.nix;") && !shown.contains("in Nix"), "{shown}");
        sh(d.path(), "touch flake.nix && git add -A && git commit -qm flake");
        assert!(!s.exec("show configuration").unwrap().contains("in Nix"), "flake.nix is TorqOS's own, not set outside");
        assert_eq!(s.exec("file list").unwrap(), "flake.nix  (TorqOS's own: it builds the machine from the tree)\nsystem.nix  [attached at: services httpd]\n");
        // At the top of the tree, and TorqOS's own flake.nix said as such.
        sh(d.path(), "printf '{ \"\": \"system.nix\" }\\n' > config-files.json && touch flake.nix && git add -A && git commit -qm top");
        assert!(s.exec("show configuration").unwrap().starts_with("config system.nix;\n"));
        assert_eq!(s.exec("file list").unwrap(), "flake.nix  (TorqOS's own: it builds the machine from the tree)\nsystem.nix  [attached at: the top]\n");
        let mut d2 = crate::whole::Data::default();
        s.whole().set(&mut d2, &w("config a.nix")).unwrap();
        assert_eq!(crate::attach::load(crate::attach::render(&d2.attached).as_deref().map(str::as_bytes)).unwrap(), d2.attached, "a top-level attachment reads back");
    }

    /// The layout (ui.rs), through real commands at every window size: each sentence fits the window,
    /// wrapped under where its text starts; the comparison is exactly as it is; without a window,
    /// nothing is wrapped. A window over 80 columns is laid out to 80.
    #[test]
    fn every_window_size() {
        let fits = |text: &str, fit: usize| text.lines().all(|l| crate::ui::width(l) <= fit);
        for (screen, fit) in [(None, None), (Some(12), Some(20)), (Some(40), Some(40)), (Some(80), Some(80)), (Some(200), Some(80))] {
            let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
            let mut s = session(d.path(), None, &m);
            s.screen = match screen {
                None => || None,
                Some(12) => || Some(12),
                Some(40) => || Some(40),
                Some(80) => || Some(80),
                _ => || Some(200),
            };
            run(&mut s, &["configure", "set boot loader timeout 3"]);
            let compare = s.exec("show | compare").unwrap();
            run(&mut s, &["commit"]);
            let asked = m.asked.borrow()[0].clone();
            assert!(asked.starts_with(&compare), "{fit:?}: the comparison as it is:\n{asked}");
            let after = &asked[compare.len()..];
            assert!(after.starts_with("! This changes how"), "{fit:?}: {after}");
            assert!(after.ends_with("Commit? "), "{fit:?}: the answer goes on the same line: {after}");
            match fit {
                None => assert_eq!(after.lines().count(), 2, "no window: one line each: {after}"),
                Some(f) => {
                    assert!(fits(after, f), "{f}: {after}");
                    assert!(after.lines().nth(1).is_some_and(|l| l.starts_with("  ") && !l.starts_with("   ")), "{f}: under its text: {after}");
                }
            }
        }
    }

    /// A delete that renumbers a list's entries says which number each one has now (KNOWN-GAPS 6w):
    /// the entry itself or its last setting; the last entry, or a setting an entry outlives, moves none.
    #[test]
    fn a_delete_says_what_it_renumbered() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        let at = "networking interfaces eth0 ipv4 addresses";
        run(&mut s, &["configure"]);
        for i in 1..=4 {
            run(&mut s, &[&format!("set {at} {i} address 10.0.0.{i}"), &format!("set {at} {i} prefixLength 24")]);
        }
        assert_eq!(run(&mut s, &[&format!("delete {at} 4")]), "", "the last one: none after it");
        assert_eq!(run(&mut s, &[&format!("delete {at} 1 prefixLength")]), "", "the entry is still there");
        assert_eq!(run(&mut s, &["delete netw interf eth0 ipv4 addresses 1"]), format!("! {at}: entries 2 to 3 are now 1 to 2\n"));
        assert_eq!(run(&mut s, &[&format!("delete {at} 1 prefixLength"), &format!("delete {at} 1 address")]), format!("! {at}: entry 2 is now 1\n"), "its last setting takes the entry");
        assert_eq!(run(&mut s, &[&format!("delete {at} 1")]), "");
    }

    /// A change to how the machine starts is said so before anyone approves it; others are not.
    #[test]
    fn boot_changes_are_warned_about() {
        for (line, warned) in [
            ("set fileSystems /boot fsType vfat", true),
            ("set boot loader timeout 3", true),
            ("set virtualisation docker enable true", false),
            ("set environment variables BOOT x", false),
        ] {
            let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
            let mut s = session(d.path(), None, &m);
            run(&mut s, &["configure", line, "commit"]);
            let asked = m.asked.borrow()[0].clone();
            assert_eq!(asked.contains("how the machine starts"), warned, "{line}: {asked}");
        }
        // Editing the attached hardware file is warned about too.
        let (d, m) = (repo(), Fake { answer: true, edit_to: Some("{ ... }: { }\n".into()), ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "file edit hardware-configuration.nix", "commit"]);
        assert!(m.asked.borrow()[0].contains("how the machine starts"));
    }

    /// `system software torq source`: shown from flake.nix, set (locked at once, into the candidate),
    /// committed as flake.nix's one line and the new lock together; never deleted; kept across
    /// sessions; and refused for a flake.nix that is not TorqOS's fixed one.
    #[test]
    fn the_software_source_is_a_setting() {
        let (d, m) = (repo_with_software(), Fake { answer: true, ..Default::default() });
        sh(d.path(), "printf '{\\n  inputs = {\\n    torq.url = \"github:netstacks/torqos\";\\n  };\\n}\\n' > flake.nix && mkdir -p nixos && printf '{ \"dev\": { \"enable\": true } }\\n' > nixos/torq.json && git add -A && git commit -qm flake");
        let saved = d.path().join("candidate.json");
        let mut s = session(d.path(), Some(saved.clone()), &m);
        assert!(s.exec("show configuration system software").unwrap().contains("source github:netstacks/torqos;"));
        s.exec("configure").unwrap();
        let out = s.exec("set system software torq source path:/home/dev/torq").unwrap();
        assert!(out.contains("[edit system software]") && out.contains("locked into the candidate"), "{out}");
        assert!(m.flakes.borrow()[0].contains("torq.url = \"path:/home/dev/torq\";"), "locked with the new flake.nix");
        // Kept: another session (the candidate as saved) has it.
        let mut s2 = session(d.path(), Some(saved), &m);
        s2.exec("configure").unwrap();
        let compare = s2.exec("show | compare").unwrap();
        assert!(compare.starts_with("[edit system software torq]\n-   source github:netstacks/torqos;\n+   source path:/home/dev/torq;\n"), "{compare}");
        assert!(compare.contains("[edit system software]\n"), "and the new lock: {compare}");
        // Not deleted; not anything else; only plain sources.
        assert!(s.exec("delete system software torq source").unwrap_err().to_string().contains("not deleted"));
        assert!(s.exec("set system software torq source file:///etc").is_err());
        assert!(s.exec("set system software torq version 1").is_err());
        // An update is of the new source; an earlier configuration's software is not loaded onto it.
        s.exec("run request system update").unwrap();
        assert_eq!(m.flakes.borrow().len(), 2);
        assert!(m.flakes.borrow()[1].contains("path:/home/dev/torq"), "updated as it will be");
        assert!(s.exec("run request system software rollback 1").unwrap_err().to_string().contains("another source"));
        assert_eq!(s.exec("commit").unwrap(), "commit complete (change #42)\n");
        let (diff, _, tier, reason, _) = m.commits.borrow()[0].clone();
        assert!(diff.contains("-    torq.url = \"github:netstacks/torqos\";\n+    torq.url = \"path:/home/dev/torq\";"), "{diff}");
        assert!(diff.contains("+++ b/flake.lock"), "with its lock: {diff}");
        assert_eq!(tier, "system");
        assert!(reason.starts_with("- system software torq source github:netstacks/torqos; + system software torq source path:/home/dev/torq;"), "{reason}");
        // A flake.nix that is not TorqOS's fixed one: no source shown, none set.
        let (d, m) = (repo(), Fake::default());
        sh(d.path(), "printf '{ }\\n' > flake.nix && git add -A && git commit -qm flake");
        let mut s = session(d.path(), None, &m);
        assert!(!s.exec("show configuration").unwrap().contains("software {"));
        assert!(run(&mut s, &["configure"]).contains("configuration mode"));
        assert!(s.exec("set system software torq source github:a/b").unwrap_err().to_string().contains("not TorqOS's fixed one"));
    }

    /// From the review of S4b: a lock made for a source `rollback <n>` does not keep is dropped with it
    /// (a lock always belongs to the flake.nix it is committed with); a folder as the source is said.
    #[test]
    fn a_lock_never_outlives_its_source() {
        let (d, m) = (repo_with_software(), Fake { answer: true, ..Default::default() });
        sh(d.path(), "printf '{\\n  inputs = {\\n    torq.url = \"github:netstacks/torqos\";\\n  };\\n}\\n' > flake.nix && mkdir -p nixos && printf '{ \"dev\": { \"enable\": true } }\\n' > nixos/torq.json && git add -A && git commit -qm flake");
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system software torq source github:other/torq"]);
        assert_eq!(s.exec("rollback 1").unwrap(), "Loaded configuration 1: 1 change from the configuration in effect (`show | compare` lists them; `commit` makes it the machine's).\n", "not kept: it was for the other source");
        assert!(!s.exec("show | compare").unwrap().contains("[edit system software"), "{}", s.exec("show | compare").unwrap());
        // Software loaded for the machine's own source is kept, as before.
        run(&mut s, &["rollback 0", "run request system update"]);
        assert!(s.exec("rollback 1").unwrap().contains("is kept"));
        // A folder: said in the question.
        run(&mut s, &["rollback 0", "set system software torq source path:/home/dev/torq", "commit"]);
        assert!(m.asked.borrow()[0].contains("comes from a folder"), "{}", m.asked.borrow()[0]);
    }

    /// `save` / `load`: a saved configuration recreates the candidate — the tree, the config files'
    /// content, the software's source — and loads all or nothing.
    #[test]
    fn a_saved_configuration_recreates_the_device() {
        let (d, m) = (repo_with_software(), Fake { answer: true, edit_to: Some("{ ... }:\n{\n  networking.domain = \"x\";\n}\n".into()), ..Default::default() });
        sh(d.path(), "printf '{\\n  inputs = {\\n    torq.url = \"github:netstacks/torqos\";\\n  };\\n}\\n' > flake.nix && git add -A && git commit -qm flake");
        let f = d.path().join("saved.conf");
        let file = f.to_str().unwrap();
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set virtualisation docker enable true", "set networking firewall allowedTCPPorts [ 80 443 ]", "file edit custom/a.nix", "set config custom/a.nix", "set environment variables GREETING \"hello there; {x}\""]);
        let wanted = s.exec("show | compare").unwrap();
        let out = s.exec(&format!("save {file}")).unwrap();
        assert!(out.starts_with("Wrote ") && out.contains(file), "{out}");
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&f).unwrap().permissions()) & 0o777, 0o600, "private");
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(text.contains("## config file custom/a.nix\n##| { ... }:\n") && text.contains("source github:netstacks/torqos;"), "{text}");
        // Override: the file is the candidate — the same changes, from a fresh one.
        run(&mut s, &["rollback 0", "set time timeZone UTC"]);
        assert_eq!(s.exec(&format!("load override {file}")).unwrap(), "load complete\n");
        assert_eq!(s.exec("show | compare").unwrap(), wanted, "recreated exactly (and the time zone set before is gone)");
        // Merge: onto the candidate, which keeps its own.
        run(&mut s, &["rollback 0", "set time timeZone UTC", &format!("load merge {file}")]);
        let merged = s.exec("show | compare").unwrap();
        assert!(merged.contains("+   timeZone UTC;") && merged.contains("+   enable true;"), "{merged}");
        // Set: `| display set` lines, from the top, wherever configuration mode is.
        let lines = d.path().join("lines.set");
        run(&mut s, &["rollback 0", "set virtualisation docker enable true"]);
        std::fs::write(&lines, s.exec("show virtualisation | display set").unwrap() + "## a comment\n\ndelete virtualisation docker enable\nset time timeZone UTC\n").unwrap();
        run(&mut s, &["rollback 0", "edit networking", &format!("load set {}", lines.display()), "top"]);
        assert_eq!(s.exec("show | compare").unwrap(), "[edit time]\n+   timeZone UTC;\n", "the delete took the set before it");
        // All or nothing: one refused statement, and the candidate is as it was.
        std::fs::write(&lines, "set time timeZone UTC\nset torq broker rebuildCommand x\n").unwrap();
        run(&mut s, &["rollback 0", "set virtualisation docker enable true"]);
        let before = s.exec("show | compare").unwrap();
        let e = format!("{:#}", s.exec(&format!("load set {}", lines.display())).unwrap_err());
        assert!(e.contains("nothing loaded") && e.contains("line 2"), "{e}");
        assert_eq!(s.exec("show | compare").unwrap(), before);
        std::fs::write(&f, "virtualisation {\n    docker {\n        enable true;\n    }\n}\ntorq {\n    broker {\n        rebuildCommand x;\n    }\n}\n").unwrap();
        let e = format!("{:#}", s.exec(&format!("load override {file}")).unwrap_err());
        assert!(e.contains("nothing loaded") && e.contains("set torq broker rebuildCommand x"), "{e}");
        assert_eq!(s.exec("show | compare").unwrap(), before, "nothing of it");
        std::fs::write(&f, "virtualisation {\n    docker {\n").unwrap();
        assert!(format!("{:#}", s.exec(&format!("load merge {file}")).unwrap_err()).contains("line 2"));
        // Only `set` and `delete` lines: a file cannot commit, or run anything else.
        std::fs::write(&lines, "set time timeZone UTC\ncommit\n").unwrap();
        let e = format!("{:#}", s.exec(&format!("load set {}", lines.display())).unwrap_err());
        assert!(e.contains("line 2") && e.contains("only `set` and `delete`"), "{e}");
        assert!(m.commits.borrow().is_empty(), "nothing committed");
        assert!(s.exec("load sideways x").is_err() && s.exec("save").is_err());
    }

    /// From the review of S5: every Nix file is saved (one may import another); `| display set`
    /// always loads back (a `|`, an empty list); save writes a new private file and never through a
    /// link or over a device; load refuses a huge file, and an attachment with no content.
    #[test]
    fn save_and_load_keep_everything_and_write_safely() {
        let (d, m) = (repo_with_software(), Fake::default());
        sh(d.path(), "mkdir -p custom && printf '{ ... }: { imports = [ ./helper.nix ]; }\\n' > custom/a.nix && printf '{ ... }: { }\\n' > custom/helper.nix && printf '{ \"\": \"custom/a.nix\" }\\n' > config-files.json && git add -A && git commit -qm nix");
        let f = d.path().join("saved.conf");
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set environment variables PIPE \"a|b\"", "set networking firewall allowedTCPPorts [ ]", &format!("save {}", f.display())]);
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(text.contains("## config file custom/helper.nix\n"), "not attached, still saved: {text}");
        // display set loads back exactly.
        let lines = d.path().join("l.set");
        std::fs::write(&lines, s.exec("show | display set").unwrap()).unwrap();
        let wanted = s.exec("show | compare").unwrap();
        run(&mut s, &["rollback 0", &format!("load set {}", lines.display())]);
        assert_eq!(s.exec("show | compare").unwrap(), wanted);
        // A link at the path is replaced, not written through; a folder or device is refused.
        let target = d.path().join("target");
        std::fs::write(&target, "keep me").unwrap();
        let link = d.path().join("link.conf");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        s.exec(&format!("save {}", link.display())).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep me");
        assert!(!std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        let e = format!("{:#}", s.exec(&format!("save {}", d.path().display())).unwrap_err());
        assert!(e.contains("not a plain file"), "a folder: {e}");
        assert!(format!("{:#}", s.exec("save /dev/null").unwrap_err()).contains("not a plain file"));
        assert!(std::fs::read_dir(d.path()).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")), "no temp file left");
        // Load: not a huge file; not an attachment without content.
        let big = d.path().join("big");
        std::fs::File::create(&big).unwrap().set_len(17 << 20).unwrap();
        assert!(format!("{:#}", s.exec(&format!("load override {}", big.display())).unwrap_err()).contains("not a saved configuration"));
        std::fs::write(&f, "config custom/none.nix;\n").unwrap();
        assert!(format!("{:#}", s.exec(&format!("load override {}", f.display())).unwrap_err()).contains("its content is not in the file"));
    }

    /// From the audit of 2026-10-31: an earlier configuration's software (its lock) is not loaded onto
    /// another source than the one it was locked for.
    #[test]
    fn software_is_rolled_back_only_within_its_source() {
        let (d, m) = (repo_with_software(), Fake::default());
        let flake = |src: &str| format!("printf '{{\\n  inputs = {{\\n    torq.url = \"{src}\";\\n  }};\\n}}\\n' > flake.nix && git add -A && git commit -qm {}", src.replace([':', '/'], "-"));
        sh(d.path(), &flake("github:a/torq"));
        sh(d.path(), &flake("github:b/torq"));
        let mut s = session(d.path(), None, &m);
        let e = format!("{:#}", s.exec("request system software rollback 1").unwrap_err());
        assert!(e.contains("came from github:a/torq, not github:b/torq"), "{e}");
    }

    /// From the second audit (M3): a folder as the source only in dev mode — at `set`, and at
    /// `commit` if dev mode is turned off with a folder still the source.
    #[test]
    fn a_folder_as_the_source_only_in_dev_mode() {
        let (d, m) = (repo_with_software(), Fake { answer: true, ..Default::default() });
        sh(d.path(), "printf '{\\n  inputs = {\\n    torq.url = \"github:netstacks/torqos\";\\n  };\\n}\\n' > flake.nix && git add -A && git commit -qm flake");
        let mut s = session(d.path(), None, &m);
        s.exec("configure").unwrap();
        // A rule between settings: said at once, refused at `commit` — never by the order of lines.
        let out = s.exec("set system software torq source path:/home/dev/torq").unwrap();
        assert!(out.contains("! TorqOS from a folder (path:)") && out.contains("the setting `torq dev enable`") && out.contains("`commit` refuses until then"), "{out}");
        assert!(s.exec("commit").unwrap_err().to_string().contains("the setting `torq dev enable`"));
        assert!(s.exec("commit check").unwrap_err().to_string().contains("the setting `torq dev enable`"), "a check applies the same rules");
        assert!(m.commits.borrow().is_empty());
        // Nothing to load is never a configuration: an empty file or paste loads nothing.
        let empty = d.path().join("empty.conf");
        std::fs::write(&empty, "\n  \n").unwrap();
        assert!(format!("{:#}", s.exec(&format!("load override {}", empty.display())).unwrap_err()).contains("the file is empty"));
        run(&mut s, &["set system software torq source github:netstacks/torqos/v1"]);
        // In dev mode it may; turning dev mode off with the folder still the source does not commit.
        run(&mut s, &["rollback 0", "set torq dev enable true", "set system software torq source path:/home/dev/torq", "set torq dev enable false"]);
        let e = s.exec("commit").unwrap_err().to_string();
        assert!(e.contains("the setting `torq dev enable`"), "{e}");
        assert!(m.commits.borrow().is_empty());
        // A saved configuration holds `system software …` before `torq dev …` (sorted): it loads back
        // whole, its lines in any order — the rule is checked on the result, not line by line.
        let file = d.path().join("dev.conf");
        run(&mut s, &["set torq dev enable true", &format!("save {}", file.display()), "rollback 0"]);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.find("source path:/home/dev/torq").unwrap() < text.find("dev {").unwrap(), "{text}");
        let out = s.exec(&format!("load override {}", file.display())).unwrap();
        assert!(out.ends_with("load complete\n") && !out.contains("refuses"), "{out}");
        assert!(s.exec("show system software").unwrap().contains("path:/home/dev/torq"));
    }

    /// From the audit of 2026-10-31: a deleted Nix file is saved as deleted (not resurrected by a
    /// load); `load override` takes an attached file's content from the file only, never the
    /// machine's own; `save` refuses a file whose name `load` could not read back.
    #[test]
    fn a_saved_configuration_is_the_candidate_exactly() {
        let (d, m) = (repo_with_software(), Fake::default());
        sh(d.path(), "mkdir -p custom && printf '{ ... }: { }\\n' > custom/a.nix && printf '{ ... }: { }\\n' > custom/old.nix && printf '{ \"\": \"custom/a.nix\" }\\n' > config-files.json && git add -A && git commit -qm nix");
        let f = d.path().join("saved.conf");
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "file delete custom/old.nix", &format!("save {}", f.display())]);
        assert!(std::fs::read_to_string(&f).unwrap().contains("## config file deleted custom/old.nix\n"));
        let wanted = s.exec("show | compare").unwrap();
        run(&mut s, &["rollback 0", &format!("load override {}", f.display())]);
        assert_eq!(s.exec("show | compare").unwrap(), wanted);
        assert!(s.exec("file list").unwrap().contains("custom/old.nix (deleted in the candidate)"));
        // A file without the attached one's content (cut short, or hand-made): override refuses it,
        // though this machine has a custom/a.nix; merge may use the machine's.
        std::fs::write(&f, "config custom/a.nix;\n").unwrap();
        let e = format!("{:#}", s.exec(&format!("load override {}", f.display())).unwrap_err());
        assert!(e.contains("its content is not in the file"), "{e}");
        s.exec(&format!("load merge {}", f.display())).unwrap();
        // A Nix file whose name could not be loaded back: save says so, rather than write it.
        sh(d.path(), "printf '{ }\\n' > 'bad name.nix' && git add -A && git commit -qm bad");
        let mut s = session(d.path(), None, &m);
        let e = format!("{:#}", run_err(&mut s, &["configure"], &format!("save {}", f.display())));
        assert!(e.contains("bad name.nix") && e.contains("cannot hold"), "{e}");
        // Bigger than `load` reads: refused at `save`, not written to fail later.
        let (d, m) = (repo(), Fake { edit_to: Some("#".repeat(crate::saved::MAX + 1)), ..Default::default() });
        let mut s = session(d.path(), None, &m);
        let e = format!("{:#}", run_err(&mut s, &["configure", "file edit big.nix"], &format!("save {}", d.path().join("s").display())));
        assert!(e.contains("at most") && !d.path().join("s").exists(), "{e}");
    }

    #[test]
    fn ssh_by_any_path_is_said_as_it_is() {
        // `services openssh`, or NixOS's `sshd` alias for it, with passwords allowed: TorqOS's protections
        // apply either way, and the question says passwords are allowed (keys or not).
        for line in ["set services openssh enable true", "set services sshd enable true"] {
            let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
            let mut s = session(d.path(), None, &m);
            run(&mut s, &["configure", line, "set services openssh settings PasswordAuthentication true"]);
            s.exec("commit").unwrap_or_else(|e| panic!("{line}: {e:#}"));
            let q = m.last_asked();
            assert!(q.contains("! SSH will accept passwords as well as keys") && q.contains("repeated wrong guesses are blocked"), "{line}: {q}");
        }
        // What the evaluation says counts, not what the files look like: already on, nothing to say.
        let on = Ssh { on: true, passwords: true };
        let (d, m) = (repo(), Fake { answer: true, ssh_state: Some((on, on)), ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set services openssh ports [ 2222 ]", "commit"]);
        assert!(!m.last_asked().contains("SSH will accept"), "{}", m.last_asked());
        // Any system-tier change is evaluated (a software update too: audit of 2026-10-31); only a
        // person's own data files, which cannot touch SSH, are not.
        let (d, m) = (repo_with_software(), Fake { answer: true, ssh_state: Some((Ssh::default(), on)), ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "run request system update", "commit"]);
        assert_eq!(*m.ssh_calls.borrow(), 1, "a software update is evaluated for SSH");
        let (d, m) = (repo(), Fake { answer: true, ssh_state: Some((Ssh::default(), on)), ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set users users dev packages [ htop ]", "commit"]);
        assert_eq!(*m.ssh_calls.borrow(), 0, "a person's own packages cannot turn SSH on");
    }

    /// What the configuration warns of (NixOS's `warnings`: a group nothing declares, say; KNOWN-GAPS
    /// 6z) reaches the person: at `commit check`, with the question after the broker's evaluation of a system
    /// change (ADR-069), and with the outcome of a change nobody is asked about.
    #[test]
    fn the_configurations_warnings_are_shown() {
        let warn = "torq: viper's group docker does not exist";
        let fake = || Fake { answer: true, warnings: vec![warn.into()], ..Default::default() };
        let (d, m) = (repo(), fake());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set time timeZone UTC"]);
        assert_eq!(s.exec("commit check").unwrap(), format!("! warning: {warn}\nconfiguration check succeeds\n"));
        assert_eq!(s.exec("commit").unwrap(), "commit complete (change #42)\n", "shown with the question, not again");
        let asked = m.asked.borrow().clone();
        assert!(asked.len() == 2 && !asked[0].contains("warning") && asked[1].contains(&format!("! warning: {warn}\n")), "{asked:?}");
        // No to what it found: nothing lands, the candidate is kept, and it is said as a no is.
        let (d, m) = (repo(), Fake { answer: true, no_after_evaluation: true, warnings: vec![warn.into()], ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set time timeZone UTC"]);
        assert_eq!(s.exec("commit").unwrap(), "Not committed.\n");
        assert!(m.commits.borrow().is_empty() && m.declined_asks.borrow().len() == 1);
        assert!(s.exec("show | compare").unwrap().contains("timeZone"), "the candidate is kept");
        // A person's own settings: no question, so with the outcome.
        let (d, m) = (repo(), fake());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set users users dev packages [ htop ]"]);
        assert_eq!(s.exec("commit").unwrap(), format!("! warning: {warn}\ncommit complete (change #42)\n"));
        assert!(m.asked.borrow().is_empty());
        // Text from the configuration is cleaned before it reaches the terminal.
        let (d, m) = (repo(), Fake { answer: true, warnings: vec!["a\x1b[31m red".into()], ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set time timeZone UTC"]);
        assert!(!s.exec("commit check").unwrap().contains('\x1b'));
    }

    #[test]
    fn fenced_and_reserved_in_the_session() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        s.exec("configure").unwrap();
        for (line, why) in [
            ("set torq broker rebuildCommand x", "not settable in the configuration tree"),
            ("set environment etc torq/broker.json text x", "not settable in the configuration tree"),
            ("set services httpd virtualHosts _x forceSSL true", "the tree holds data only"),
        ] {
            assert!(format!("{:#}", s.exec(line).unwrap_err()).contains(why), "{line}");
        }
        assert_eq!(s.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.
", "nothing changed");
    }

    #[test]
    fn a_raw_diff_between_commits_is_every_file_as_committed() {
        let (d, m) = (repo(), Fake::default());
        sh(d.path(), "printf '{\"nodes\":{}}' > flake.lock && printf '{ }\\n' > flake.nix && git add -A && git commit -qm software");
        let mut s = session(d.path(), None, &m);
        // (1 is the base, as on a network device: what 0 adds is `+`.)
        let raw = s.exec("show system rollback 1 compare 0 | display diff").unwrap();
        assert!(raw.contains("+++ b/flake.lock\n") && raw.contains("+{\"nodes\":{}}") && raw.contains("+++ b/flake.nix\n"), "{raw}");
        assert!(!raw.contains("host.json"), "only what changed: {raw}");
        assert_eq!(s.exec("show system rollback 0 compare 1").unwrap(), "No differences: configurations 0 and 1 have the same settings.\n", "the tree did not change");
    }

    #[test]
    fn set_says_which_default_it_replaces() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        s.exec("configure").unwrap();
        let first = s.exec("set services openssh ports 2222").unwrap();
        assert!(first.contains("services openssh ports replaces NixOS's default [ 22 ]"), "{first}");
        // Once set, it replaces nothing: a second value is not a replacement.
        assert!(!s.exec("set services openssh ports 2200").unwrap().contains("default"));
        assert!(s.exec("set services openssh enable true").unwrap().contains("services openssh enable replaces NixOS's default false"));
        // No known default (nullOr: null), an empty one, and a bad value (refused) say nothing.
        assert!(!s.exec("set time timeZone Europe/Berlin").unwrap().contains("default"));
        assert!(!s.exec("set services httpd extraConfig x").unwrap().contains("default"), "an empty default is not worth a line");
        assert!(s.exec("set services openssh enable maybe").is_err());
    }

    #[test]
    fn display_defaults_lists_what_nothing_sets() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        s.exec("configure").unwrap();
        let out = s.exec("show services openssh | display defaults").unwrap();
        assert!(out.contains("services openssh enable: false\n") && out.contains("services openssh ports: [ 22 ]\n"), "{out}");
        assert!(out.contains("services openssh settings LogLevel: INFO\n"), "{out}");
        assert!(!out.contains("httpd"), "only what is shown: {out}");
        s.exec("set services openssh ports 2222").unwrap();
        let out = s.exec("show services openssh | disp def").unwrap();
        assert!(out.contains("services openssh ports: [ 22 ] (set)\n") && out.contains("enable: false\n"), "abbreviated, and the set one marked: {out}");
        // A whole configuration is too many; a place with no default says so.
        assert!(format!("{:#}", s.exec("show | display defaults").unwrap_err()).contains("needs a place"));
        assert!(s.exec("show torq dev | display defaults").unwrap().contains("torq dev enable: false"));
        // The operational show takes it too.
        s.exec("exit").unwrap();
        assert!(s.exec("show configuration services openssh | display defaults").unwrap().contains("services openssh ports: [ 22 ]"));
    }

    #[test]
    fn display_detail_names_each_users_files() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        // By its NixOS path, and by its old name: the same file.
        run(&mut s, &["configure", "set users users dev packages htop", "set users dev packages jq"]);
        let out = s.exec("show users | display detail").unwrap();
        assert!(out.contains("## users/dev/packages.json: users users dev packages\n") && out.contains("packages [ htop jq ];"), "{out}");
        assert!(!out.contains("system/"), "only what is shown: {out}");
        let net = s.exec("show networking | display detail").unwrap();
        assert!(net.contains("## system/host.json: networking hostName\n") && !net.contains("users/"), "{net}");
    }

    #[test]
    fn display_detail_and_diff_show_what_is_behind() {
        let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        let head = s.repo.head().unwrap();
        let first = s.repo.history(2).unwrap()[1].id.clone();
        assert_eq!(
            s.exec("show configuration | display detail").unwrap(),
            format!("networking {{\n    hostName two;\n}}\n## commit {head}\n## system/host.json: networking hostName\n"),
            "only the settings set (no time-zone here)"
        );
        assert!(s.exec("show configuration users | display detail").unwrap().ends_with(&format!("## commit {head}\n")), "no files below users");
        let commits = s.exec("show system commit | display detail").unwrap();
        assert!(commits.contains(&format!("\n    commit {head}\n")) && commits.ends_with(&format!("    commit {first}\n")), "{commits}");
        assert!(s.exec("show system rollback 1 | display detail").unwrap().contains(&format!("hostName one;\n}}\n## commit {first} (rollback 1)\n")));
        let raw = s.exec("show system rollback 1 compare 0 | display diff").unwrap();
        assert_eq!(raw, "--- a/system/host.json\n+++ b/system/host.json\n@@ -1 +1 @@\n-{ \"host-name\": \"one\" }\n+{ \"host-name\": \"two\" }\n", "the files as committed");
        assert_eq!(s.exec("show system alarms | display detail").unwrap(), "all well\n  running system /nix/store/x\n");
        assert_eq!(s.exec("show system alarms").unwrap(), "all well\n");
        run(&mut s, &["configure", "set system host-name three"]);
        let raw = s.exec("show | compare | display diff").unwrap();
        assert!(raw.contains("+++ b/system/host.json") && raw.contains("+  \"host-name\": \"three\""), "{raw}");
        assert_eq!(s.exec("show | compare | display diff").unwrap(), {
            // What `show | compare | display diff` shows is exactly what commit proposes.
            s.exec("commit").unwrap();
            m.commits.borrow()[0].0.clone()
        });
        run(&mut s, &["set system host-name four"]);
        let detail = s.exec("show networking | display detail").unwrap();
        assert!(detail.contains("hostName four;") && detail.contains(&format!("## the candidate, from commit {head}\n")), "{detail}");
    }

    #[cfg(target_os = "linux")] // the filters' sandbox
    #[test]
    fn filters_work_on_what_a_show_prints() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        assert_eq!(s.exec("show configuration | grep host").unwrap(), "    hostName two;\n");
        assert_eq!(s.exec("show configuration | grep -v host | wc -l").unwrap(), "2\n");
        assert_eq!(s.exec("show configuration | grep nothing").unwrap(), "", "nothing matched: no error");
        assert_eq!(s.exec("show system commit | wc -l").unwrap(), "3\n", "a heading and two configurations");
        assert_eq!(s.exec("show configuration | display set | grep -o 'hostName [a-z]*'").unwrap(), "hostName two\n");
        run(&mut s, &["configure", "set system host-name three", "set system time-zone UTC"]);
        assert_eq!(s.exec("show | compare | grep '^+'").unwrap(), "+   hostName three;\n+   timeZone UTC;\n");
        assert_eq!(s.exec("show time | grep -o 'timeZone [A-Z]*' | tr A-Z a-z").unwrap(), "timezone utc\n");
        assert_eq!(s.exec("run show configuration | grep host").unwrap(), "    hostName two;\n", "run: the active one, filtered");
        assert_eq!(s.exec("run show configuration | grep -c host").unwrap(), "1\n");
        assert!(format!("{:#}", s.exec("show | compare | grep -Q x").unwrap_err()).starts_with("| grep: "));
        assert!(s.exec("set system host-name four | wc -l").is_err());
        assert_eq!(s.exec("show | grep host").unwrap(), "    hostName three;\n", "the refused line changed nothing");
    }

    #[test]
    fn a_user_change_commits_without_asking() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        let out = run(&mut s, &["configure", "set users dev packages jq", "show | compare"]);
        assert!(out.contains("[edit users users dev]\n+   packages [ jq ];\n"), "{out}");
        let out = s.exec("commit").unwrap();
        assert_eq!(out, "commit complete (change #42)\n");
        let c = m.commits.borrow();
        let (diff, base, tier, reason, confirm) = &c[0];
        assert!(diff.contains("+++ b/users/dev/packages.json") && diff.contains("+  \"jq\""), "{diff}");
        assert_eq!((base.as_str(), tier.as_str(), reason.as_str(), *confirm), (s.repo.head().unwrap().as_str(), "user", "+ users users dev packages [ jq ];", None));
        assert!(m.asked.borrow().is_empty(), "user tier: no question");
        assert_eq!(m.checks.borrow().len(), 1, "checked before committing");
        assert_eq!(s.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.
", "the candidate starts over after a commit");
    }

    #[test]
    fn a_system_change_needs_a_person() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three"]);
        let e = format!("{:#}", s.exec("commit").unwrap_err());
        assert!(e.contains("needs a person to approve it"), "{e}");
        assert!(m.commits.borrow().is_empty());
        assert!(m.asked.borrow()[0].contains("-   hostName two;\n+   hostName three;"), "the question shows the change");
        // The candidate is kept for another try.
        assert!(s.exec("show | compare").unwrap().contains("hostName three"));
        let m = Fake { answer: true, ..Fake::default() };
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three", "commit comment \"rename\""]);
        assert_eq!((m.commits.borrow()[0].2.as_str(), m.commits.borrow()[0].3.as_str()), ("system", "rename"));
    }

    #[test]
    fn a_stale_candidate_is_refused_until_rollback_0() {
        let (d, m) = (repo(), Fake { answer: true, ..Fake::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three"]);
        sh(d.path(), "printf '{ \"host-name\": \"elsewhere\" }\\n' > system/host.json && git commit -qam third");
        let e = format!("{:#}", s.exec("commit").unwrap_err());
        assert!(e.contains("has changed since your candidate") && e.contains("rollback 0"), "{e}");
        assert!(format!("{:#}", s.exec("commit check").unwrap_err()).contains("rollback 0"));
        assert!(m.commits.borrow().is_empty());
        run(&mut s, &["rollback 0", "set system host-name three", "commit"]);
        assert_eq!(m.commits.borrow().len(), 1);
    }

    #[test]
    fn rollback_loads_an_earlier_configuration() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        assert_eq!(run(&mut s, &["configure", "rollback 1"]), "Entering configuration mode\nLoaded configuration 1: 1 change from the configuration in effect (`show | compare` lists them; `commit` makes it the machine's).\n");
        assert_eq!(s.exec("show | compare").unwrap(), "[edit networking]\n-   hostName two;\n+   hostName one;\n");
        assert!(format!("{:#}", s.exec("rollback 9").unwrap_err()).contains("there is no configuration 9: there are 2 (0 to 1;"));
        assert!(format!("{:#}", s.exec("rollback x").unwrap_err()).contains("not a number"));
        for huge in ["rollback 18446744073709551615", "run show system rollback 18446744073709551615"] {
            assert!(format!("{:#}", s.exec(huge).unwrap_err()).contains("configuration numbers go from 0 to 10000"), "{huge}");
        }
    }

    /// ADR-036: a pull loads the remote's incoming configuration into the candidate — its settings
    /// and config files — and keeps this machine's hardware file and software; nothing is committed.
    #[test]
    fn a_pull_loads_the_remotes_configuration_but_not_its_hardware() {
        let d = repo();
        sh(d.path(), "printf '{ \"\": \"hardware-configuration.nix\" }\\n' > config-files.json && echo '{ local = 1; }' > hardware-configuration.nix \
            && git add -A && git commit -qm attach \
            && git checkout -q -b incoming && printf '{ \"host-name\": \"three\" }\\n' > system/host.json \
            && echo '{ remote = 1; }' > hardware-configuration.nix && echo '{ extra = 1; }' > extra.nix \
            && printf '{ \"\": [\"hardware-configuration.nix\", \"extra.nix\"] }\\n' > config-files.json && git add -A && git commit -qm incoming \
            && git checkout -q main");
        let id = String::from_utf8(std::process::Command::new("git").args(["-C"]).arg(d.path()).args(["rev-parse", "incoming"]).output().unwrap().stdout).unwrap().trim().to_string();
        let m = Fake { incoming: Some(id.clone()), ..Fake::default() };
        let mut s = session(d.path(), None, &m);
        let out = run(&mut s, &["request system pull"]);
        assert!(out.contains(&format!("Loaded the remote's incoming configuration ({})", short(&id))) && out.contains("Kept as this machine's own: its hardware file and its software"), "{out}");
        let c = s.candidate().unwrap().clone();
        assert!(c.attached[""].contains("extra.nix") && c.attached[""].contains("hardware-configuration.nix"), "{:?}", c.attached);
        assert_eq!(c.nix.get("extra.nix"), Some(&Some("{ extra = 1; }\n".to_string())));
        assert!(!c.nix.contains_key("hardware-configuration.nix"), "the hardware file is this machine's");
        assert!(c.lock.is_none() && c.source.is_none(), "the software is this machine's");
        s.exec("configure").unwrap();
        let compare = s.exec("show | compare").unwrap();
        assert!(compare.contains("+   hostName three;") && !compare.contains("remote = 1"), "{compare}");
        assert!(m.commits.borrow().is_empty(), "nothing is committed");
        // No incoming branch: said, nothing loaded.
        let m = Fake::default();
        let mut s = session(d.path(), None, &m);
        assert!(run(&mut s, &["request system pull"]).contains("nothing to pull"));
    }

    #[test]
    fn commit_check_and_commit_confirmed() {
        let (d, m) = (repo(), Fake { answer: true, ..Fake::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system time-zone UTC"]);
        assert_eq!(s.exec("commit check").unwrap(), "configuration check succeeds\n");
        assert_eq!(m.checks.borrow()[0], [("system/host.json".to_string(), Some("{\n  \"host-name\": \"two\",\n  \"time-zone\": \"UTC\"\n}\n".to_string()))]);
        assert!(m.commits.borrow().is_empty(), "check commits nothing");
        let out = s.exec("commit confirmed 5").unwrap();
        assert!(out.contains("rolled back in 5 minutes"), "{out}");
        assert_eq!(m.commits.borrow()[0].4, Some(5));
        // Committing again, with nothing changed, confirms it.
        let m = Fake { pending: waiting("dev"), ..Fake::default() };
        let mut s = session(d.path(), None, &m);
        assert_eq!(run(&mut s, &["configure", "commit"]), "Entering configuration mode\ncommit complete: change #42 confirmed (#43)\n");
        assert_eq!(*m.confirmed.borrow(), 1);
        let m = Fake::default();
        let mut s = session(d.path(), None, &m);
        assert_eq!(run(&mut s, &["configure", "commit"]), "Entering configuration mode\ncommit complete (no changes)\n");
    }

    /// ADR-041: the agent's commit proposes and stops — no question (no one to ask), never applied;
    /// A switch installs a new schema: a session left open takes it before its next line.
    #[test]
    fn a_session_left_open_learns_the_new_systems_settings() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        let files = tempfile::tempdir().unwrap();
        let mut old: serde_json::Value = serde_json::from_str(include_str!("schema-fixture.json")).unwrap();
        old["nodes"].as_object_mut().unwrap().remove("services");
        let at = |n: &str| files.path().join(n);
        std::fs::write(at("old.json"), old.to_string()).unwrap();
        std::fs::write(at("new.json"), include_str!("schema-fixture.json")).unwrap();
        std::fs::write(at("nixos.json"), include_str!("nixos-fixture.json")).unwrap();
        std::os::unix::fs::symlink(at("old.json"), at("schema.json")).unwrap();
        s.schema = Schema::parse(&old.to_string()).unwrap();
        assert!(!s.follow_schemas(&at("schema.json"), &at("nixos.json")), "the first look notes what was read");
        assert!(!s.follow_schemas(&at("schema.json"), &at("nixos.json")), "nothing changed");
        assert!(!s.schema.nodes.contains_key("services"));
        std::fs::remove_file(at("schema.json")).unwrap();
        std::os::unix::fs::symlink(at("new.json"), at("schema.json")).unwrap();
        assert!(s.follow_schemas(&at("schema.json"), &at("nixos.json")));
        assert!(s.schema.nodes.contains_key("services"), "the new system's settings");
    }

    /// a commit confirmed is not the agent's.
    #[test]
    fn the_agents_commit_proposes_and_stops() {
        let (d, m) = (repo(), Fake { answer: false, ..Fake::default() });
        let mut s = Session::new(Schema::parse(include_str!("schema-fixture.json")).unwrap(), nixos_tree(), Repo::new(d.path()), None, &m, "torq-agent-dev");
        let out = run(&mut s, &["configure", "set system time-zone UTC", "commit"]);
        assert!(out.contains("proposed as #41: a person applies it (request system apply 41)"), "{out}");
        assert!(!out.contains("Commit?") && !out.contains("commit complete"), "{out}");
        assert_eq!(m.commits.borrow().len(), 1);
        assert_eq!(m.commits.borrow()[0].2, "proposed", "proposed, not committed");
        // Nothing is evaluated as the agent (ADR-056: its account is refused at the Nix daemon): not the
        // change, not SSH before it. The broker checks it, and its answer is what is said.
        assert!(m.checks.borrow().is_empty() && *m.ssh_calls.borrow() == 0, "the agent's commit evaluated something");
        let agent = |m: &Fake, lines: &[&str]| {
            let mut s = Session::new(Schema::parse(include_str!("schema-fixture.json")).unwrap(), nixos_tree(), Repo::new(d.path()), None, m, "torq-agent-dev");
            run(&mut s, lines)
        };
        // An evaluation that would fail is never reached, whatever the change touches (SSH too).
        let m = Fake { broken: Some("cannot open connection to remote store 'daemon'".into()), proposal_check: Some(ProposalCheck::Valid(vec!["the option x is deprecated".into()])), ..Fake::default() };
        let out = agent(&m, &["configure", "set services openssh enable true", "commit"]);
        assert!(out.contains("proposed as #41: a person applies it (request system apply 41). TorqOS checked it first: the configuration is valid with it."), "{out}");
        assert!(out.contains("warning: the option x is deprecated") && !out.contains("daemon"), "{out}");
        assert!(m.checks.borrow().is_empty() && *m.ssh_calls.borrow() == 0 && m.asked.borrow().is_empty());
        let out = agent(&m, &["configure", "set system time-zone UTC", "commit check"]);
        assert!(out.contains("TorqOS checks an agent's change when it is proposed") && !out.contains("configuration check succeeds"), "{out}");
        assert!(m.checks.borrow().is_empty(), "the agent's commit check evaluated something");
        // The package search asks the Nix daemon too: said in plain words, not tried.
        let mut s = Session::new(Schema::parse(include_str!("schema-fixture.json")).unwrap(), nixos_tree(), Repo::new(d.path()), None, &m, "torq-agent-dev");
        let out = s.exec("show packages top").unwrap();
        assert!(out.starts_with("By name only (an agent's account cannot search the descriptions):\n") && out.contains("  btop\n") && out.contains("  htop\n"), "{out}");
        assert!(s.exec("show packages nosuchthing").unwrap().starts_with("No package of this machine has nosuchthing in its name."));
        let m = Fake { proposal_check: Some(ProposalCheck::NotChecked("the check did not finish in time".into())), ..Fake::default() };
        let out = agent(&m, &["configure", "set system time-zone UTC", "commit"]);
        assert!(out.contains("proposed as #41: a person applies it (request system apply 41). It could not be checked first (the check did not finish in time): it may fail when applied."), "{out}");
        let mut s = Session::new(Schema::parse(include_str!("schema-fixture.json")).unwrap(), nixos_tree(), Repo::new(d.path()), None, &m, "torq-agent-dev");
        run(&mut s, &["configure", "set system time-zone UTC"]);
        let e = format!("{:#}", s.exec("commit confirmed 5").unwrap_err());
        assert!(e.contains("a commit confirmed is a person's"), "{e}");
    }

    #[test]
    fn a_saved_candidate_outlives_the_session_a_private_one_does_not() {
        let (d, m) = (repo(), Fake::default());
        let state = tempfile::tempdir().unwrap();
        let saved = state.path().join("candidate.json");
        let mut s = session(d.path(), Some(saved.clone()), &m);
        let out = run(&mut s, &["configure", "set users dev packages htop", "exit"]);
        assert!(out.contains("The candidate has changes not yet committed: they are kept"), "{out}");
        assert_eq!(s.mode, Mode::Operational);
        let mut s = session(d.path(), Some(saved.clone()), &m);
        assert!(run(&mut s, &["configure", "show | compare"]).contains("+   packages [ htop ];"));
        // `torqcli -c`: a private candidate; nothing is saved.
        let mut p = session(d.path(), None, &m);
        run(&mut p, &["configure", "set users dev packages jq"]);
        assert!(!fs_has(state.path(), "\"jq\""));
    }

    /// While a commit confirmed waits, a commit with changes is refused before anything is evaluated,
    /// asked or proposed; only its author confirms it (review of 4a12b45).
    #[test]
    fn a_waiting_commit_confirmed_comes_first() {
        let (d, m) = (repo(), Fake { answer: true, pending: waiting("dev"), ..Fake::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three"]);
        let e = format!("{:#}", s.exec("commit").unwrap_err());
        assert!(e.contains("change #42 (commit confirmed) is waiting"), "{e}");
        assert!(m.checks.borrow().is_empty() && m.asked.borrow().is_empty() && m.commits.borrow().is_empty());
        let m = Fake { pending: waiting("ana"), ..Fake::default() };
        let mut s = session(d.path(), None, &m);
        let e = format!("{:#}", run_err(&mut s, &["configure"], "commit"));
        assert!(e.contains("waiting for ana to confirm it"), "{e}");
        assert_eq!(*m.confirmed.borrow(), 0);
        let m = Fake { pending: waiting("dev"), ..Fake::default() };
        let mut s = session(d.path(), None, &m);
        let e = format!("{:#}", run_err(&mut s, &["configure"], "commit confirmed 5"));
        assert!(e.contains("already waiting for confirmation") && e.contains("`commit` confirms it"), "{e}");
    }


    /// `commit at`: the time resolved first, the change asked with it, proposed and scheduled — not
    /// applied — and the candidate done with.
    #[test]
    fn commit_at_schedules_what_is_approved_now() {
        let (d, m) = (repo(), Fake { answer: true, ..Fake::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system time-zone UTC"]);
        let out = s.exec("commit at \"2026-11-08 10:00\"").unwrap();
        assert!(out.contains("commit at 2026-11-08 10:00:00 scheduled (#44)") && out.contains("clear system commit"), "{out}");
        assert!(m.asked.borrow()[0].contains("This changes the system (all users). Commit at 2026-11-08 10:00:00?"), "{:?}", m.asked.borrow());
        let c = m.at_commits.borrow();
        assert_eq!((c[0].1.as_str(), c[0].2.as_str(), c[0].4.as_str()), (s.repo.head().unwrap().as_str(), "system", "2026-11-08T09:00:00Z"));
        assert!(c[0].0.contains("+++ b/system/host.json"), "{}", c[0].0);
        assert!(m.commits.borrow().is_empty(), "scheduled, not applied");
        assert!(s.exec("show | compare").unwrap().starts_with("No changes"), "the candidate is the proposal now");
        // A person's own settings: not asked; a comment, and and-quit.
        let m = Fake::default();
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set users dev packages jq"]);
        let out = s.exec("commit at 14:00 comment \"jq for later\" and-quit").unwrap();
        assert!(out.contains("commit at 2026-11-07 14:00:00 scheduled") && out.ends_with("Exiting configuration mode\n"), "{out}");
        assert!(m.asked.borrow().is_empty());
        let c = m.at_commits.borrow();
        assert_eq!((c[0].2.as_str(), c[0].3.as_str(), c[0].4.as_str()), ("user", "jq for later", "2026-11-07T13:00:00Z"));
        // A time already passed today is tomorrow's.
        let m = Fake::default();
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set users dev packages jq", "commit at 9:15"]);
        assert_eq!(m.at_commits.borrow()[0].4, "2026-11-08T08:15:00Z");
    }

    #[test]
    fn commit_at_refuses_before_anything_is_asked() {
        let (d, m) = (repo(), Fake { answer: true, ..Fake::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system time-zone UTC"]);
        for (bad, why) in [
            ("commit at 25:00", "is not a time"),
            ("commit at tomorrow", "is not a time"),
            ("commit at \"2026-11-07 12:00\"", "has passed"),
            ("commit at 2026-11-07T11:00:00Z", "has passed"),
            ("commit at \"2026-12-08 12:31\"", "more than 30 days"),
            ("commit at 10:00 confirmed 5", "do not go together"),
            ("commit confirmed at 10:00", "do not go together"),
            ("commit at", "<time>"),
        ] {
            assert!(format!("{:#}", s.exec(bad).unwrap_err()).contains(why), "{bad}");
        }
        assert!(m.asked.borrow().is_empty() && m.checks.borrow().is_empty() && m.at_commits.borrow().is_empty());
        // One already waiting: refused before anything is evaluated, asked, or a password typed.
        let w = Fake { answer: true, scheduled: scheduled(), ..Fake::default() };
        let mut s2 = session(d.path(), None, &w);
        let e = format!("{:#}", run_err(&mut s2, &["configure", "set system time-zone UTC"], "commit at 10:00"));
        assert!(e.contains("already scheduled for 2026-11-08 10:00:00 (#50, by ana)") && e.contains("clear system commit"), "{e}");
        assert!(w.asked.borrow().is_empty() && w.checks.borrow().is_empty() && w.at_commits.borrow().is_empty());
        // One past its time is no obstacle (the broker settles it on the record).
        let late = Fake { answer: true, scheduled: scheduled().into_iter().map(|s| Scheduled { late: true, ..s }).collect(), ..Fake::default() };
        let mut s3 = session(d.path(), None, &late);
        run(&mut s3, &["configure", "set system time-zone UTC", "commit at 10:00"]);
        assert_eq!(late.at_commits.borrow().len(), 1);
        assert!(s3.exec("run show system commit").unwrap().contains("(past its time: it will not run)"));
        let mut s = session(d.path(), None, &m);
        let e = format!("{:#}", run_err(&mut s, &["configure"], "commit at 10:00"));
        assert!(e.contains("changes nothing"), "{e}");
        // The agent proposes; a time is a person's to approve.
        let mut s = Session::new(Schema::parse(include_str!("schema-fixture.json")).unwrap(), nixos_tree(), Repo::new(d.path()), None, &m, "torq-agent-dev");
        let e = format!("{:#}", run_err(&mut s, &["configure", "set system time-zone UTC"], "commit at 10:00"));
        assert!(e.contains("a commit at is a person's"), "{e}");
        assert!(m.at_commits.borrow().is_empty() && m.commits.borrow().is_empty());
    }

    fn scheduled() -> Vec<Scheduled> {
        vec![Scheduled { seq: 50, proposal: 49, when: "2026-11-08 10:00:00".into(), by: Some("ana".into()), reason: "night".into(), late: false }]
    }

    #[test]
    fn show_system_commit_lists_the_one_scheduled_and_clear_cancels_it() {
        let (d, m) = (repo(), Fake { answer: true, scheduled: scheduled(), ..Fake::default() });
        let mut s = session(d.path(), None, &m);
        let out = s.exec("show system commit").unwrap();
        assert!(out.starts_with("Scheduled: #50 at 2026-11-08 10:00:00 by ana: night (clear system commit cancels it)\n"), "{out}");
        assert_eq!(s.exec("clear system commit").unwrap(), "commit at 2026-11-08 10:00:00 cancelled (#45)\n");
        assert!(m.asked.borrow()[0].starts_with("Cancel the commit scheduled for 2026-11-08 10:00:00 by ana (#50)"), "{:?}", m.asked.borrow());
        assert_eq!(*m.cancelled.borrow(), [50]);
        // From configuration mode too; abbreviated.
        run(&mut s, &["configure"]);
        s.exec("run cl sy com").unwrap();
        assert_eq!(*m.cancelled.borrow(), [50, 50]);
        // Said no: nothing cancelled. None scheduled: said so.
        let m = Fake { no: true, scheduled: scheduled(), ..Fake::default() };
        let mut s = session(d.path(), None, &m);
        assert_eq!(s.exec("clear system commit").unwrap(), "Not cancelled.\n");
        assert!(m.cancelled.borrow().is_empty());
        let m = Fake::default();
        let mut s = session(d.path(), None, &m);
        assert_eq!(s.exec("clear system commit").unwrap(), "No commit is scheduled.\n");
        assert!(!s.exec("show system commit").unwrap().contains("Scheduled"));
        assert!(format!("{:#}", run_err(&mut s, &["configure"], "clear system commit")).contains("clear"), "an operational command");
    }
    fn run_err(s: &mut Session, before: &[&str], line: &str) -> anyhow::Error {
        run(s, before);
        s.exec(line).unwrap_err()
    }

    #[test]
    fn commit_options_parse_and_are_bounded() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set users dev packages jq"]);
        for (bad, why) in [("commit confirmed 0", "1 to 1440"), ("commit confirmed 1441", "1 to 1440"), ("commit confirmed 99999999999", "1 to 1440"), ("commit now", "one of")] {
            assert!(format!("{:#}", s.exec(bad).unwrap_err()).contains(why), "{bad}");
        }
        assert!(m.checks.borrow().is_empty(), "refused before anything is checked");
        s.exec("commit confirmed 5 comment \"ssh, keys only\"").unwrap();
        let c = m.commits.borrow();
        assert_eq!((c[0].3.as_str(), c[0].4), ("ssh, keys only", Some(5)));
    }

    /// The ledger reason is built from the comparison and starts with `-` for any changed value: it is
    /// passed through as it is (shell.rs gives it to the broker as `--reason=…`).
    #[test]
    fn a_reason_may_start_with_a_dash() {
        let (d, m) = (repo(), Fake { answer: true, ..Fake::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three", "commit"]);
        assert_eq!(m.commits.borrow()[0].3, "- networking hostName two; + networking hostName three;");
    }

    /// Your own folder is yours; anyone else's takes a person's yes, like a system change.
    #[test]
    fn another_users_folder_needs_a_person() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        s.schema.nodes.get_mut("users").unwrap().values.as_mut().unwrap().insert("ana".into(), String::new());
        run(&mut s, &["configure", "set users ana packages vim"]);
        let e = format!("{:#}", s.exec("commit").unwrap_err());
        assert!(e.contains("needs a person"), "{e}");
        assert!(m.asked.borrow()[0].contains("This changes the settings of: ana."), "{:?}", m.asked.borrow());
        assert!(m.commits.borrow().is_empty());
    }

    /// A refused commit keeps the candidate; `-c`'s exit does not promise to keep it.
    #[test]
    fn a_failed_commit_keeps_the_candidate() {
        let (d, m) = (repo(), Fake { refuse: true, ..Fake::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set users dev packages jq"]);
        assert!(format!("{:#}", s.exec("commit").unwrap_err()).contains("busy"));
        assert!(s.exec("show | compare").unwrap().contains("+   packages [ jq ];"));
        assert_eq!(s.exec("exit").unwrap(), "", "a script's candidate: said once, when it ends");
    }

    fn fs_has(dir: &Path, needle: &str) -> bool {
        std::fs::read_dir(dir).unwrap().flatten().any(|e| std::fs::read_to_string(e.path()).unwrap_or_default().contains(needle))
    }

    /// `edit` / `up` / `top` move through the tree; commands are relative to where you are.
    #[test]
    fn moving_through_the_tree() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "edit services httpd virtualHosts example.com", "set forceSSL true"]);
        assert_eq!(s.edit_path(), w("services httpd virtualHosts example.com"));
        assert_eq!(s.exec("show").unwrap(), "forceSSL true;\n");
        run(&mut s, &["up"]);
        assert_eq!(s.edit_path(), w("services httpd virtualHosts"), "one level: the set of entries is a level of its own");
        run(&mut s, &["up"]);
        assert_eq!(s.edit_path(), w("services httpd"));
        assert!(format!("{:#}", s.exec("edit enable").unwrap_err()).contains("a setting, not a place to go: `set enable <value>`"));
        run(&mut s, &["top", "edit system", "set time-zone UTC"]);
        // (Its NixOS place is `time`, not `system`: seen from the top.)
        assert!(s.exec("top show | compare").unwrap().contains("[edit time]\n+   timeZone UTC;"), "an old name, from where you are");
        run(&mut s, &["top"]);
        assert!(format!("{:#}", s.exec("up").unwrap_err()).contains("already at the top"));
        // `exit` goes up a level, and out of configuration mode at the top.
        run(&mut s, &["edit virtualisation", "exit"]);
        assert_eq!((s.mode, s.edit_path().is_empty()), (Mode::Configuration, true));
        run(&mut s, &["edit virtualisation", "exit configuration-mode"]);
        assert_eq!(s.mode, Mode::Operational);
    }

    /// Deleting a whole container or list entry takes `all`, so a slip cannot take everything below.
    #[test]
    fn delete_takes_everything_below_as_on_a_network_device() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set users users dev packages [ jq ]", "set environment systemPackages [ htop vim ]"]);
        run(&mut s, &["set virtualisation docker enable true", "set virtualisation docker rootless enable true"]);
        // `all` is no word of `delete` any more: here it would be a setting's name.
        assert!(s.exec("delete virtualisation docker enable all").is_err());
        // From where you are: a place goes whole; a value alone; a whole list.
        run(&mut s, &["edit virtualisation docker"]);
        assert_eq!(s.exec("delete rootless").unwrap(), "");
        run(&mut s, &["top", "delete environment systemPackages htop"]);
        assert!(s.exec("show | compare").unwrap().contains("vim") && !s.exec("show | compare").unwrap().contains("htop"));
        run(&mut s, &["delete environment systemPackages", "delete users users dev packages"]);
        let c = s.exec("show | compare").unwrap();
        assert_eq!(c, "[edit virtualisation docker]\n+   enable true;\n");
        // What is not set: a warning, nothing deleted, no error (a paste goes on).
        assert_eq!(s.exec("delete time timeZone").unwrap(), "! nothing deleted: time timeZone is not set\n");
        assert_eq!(s.exec("delete virtualisation docker rootless").unwrap(), "! nothing deleted: virtualisation docker rootless is not set\n");
        assert_eq!(s.exec("show | compare").unwrap(), c, "nothing changed");
        assert!(s.exec("delete nonsense").unwrap_err().to_string().contains("no such setting"), "an unknown path is still an error");
    }

    /// `delete` with nothing after it is everything here: asked first; refused without a yes.
    /// `up <n>`, `top <command>` (back where you were after it, unless it moves), `commit and-quit`, and
    /// no `run configure` inside configuration mode.
    /// `show | compare` from where configuration mode is: what changes there and below it.
    #[test]
    fn compare_at_the_edit_level() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set time timeZone UTC", "set services httpd virtualHosts \"a b\" documentRoot /srv", "edit networking", "set hostName three"]);
        assert_eq!(s.exec("show | compare").unwrap(), "[edit networking]\n-   hostName two;\n+   hostName three;\n");
        run(&mut s, &["top", "edit services httpd virtualHosts \"a b\""]);
        assert!(s.exec("show | compare").unwrap().contains("documentRoot /srv"), "a quoted name in a section");
        run(&mut s, &["top"]);
        let all = s.exec("show | compare").unwrap();
        assert!(all.contains("hostName three") && all.contains("timeZone UTC") && all.contains("documentRoot"), "{all}");
        assert!(s.reviews("show | compare") && !{ s.exec("edit networking").unwrap(); s.reviews("show | compare") }, "only the whole is a review");
    }

    /// Whether a line commits, or reviews, is read as the line runs: abbreviated, or from the top —
    /// no form slips past the question after failed lines (review of 91bbf66).
    #[test]
    fn commits_and_reviews_whatever_their_form() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "edit networking"]);
        for line in ["commit", "com", "comm and", "commit an", "commit at 10:00", "top commit", "to com", "commit comment x"] {
            assert!(s.commits(line), "{line}");
        }
        for line in ["commit check", "comm ch", "show | compare", "commi" , "top commit check"] {
            assert_eq!(s.commits(line), line == "commi", "{line}");
        }
        assert!(!s.reviews("show | compare"), "a part is no review");
        assert!(s.reviews("top show | compare") && s.reviews("to sh | comp"), "from the top: the whole");
        // An empty word is never another word (`exit ""` is not `exit configuration-mode`).
        assert!(s.exec_words(&["exit".to_string(), String::new()]).is_err());
        assert_eq!(s.edit_path(), w("networking"));
        // `top <command>` comes back; `top commit and-quit` leaves configuration mode for good.
        run(&mut s, &["top show time"]);
        assert_eq!(s.edit_path(), w("networking"), "back where it was");
        // At a level where nothing changes but elsewhere something does: said.
        run(&mut s, &["top set time timeZone UTC"]);
        assert!(s.exec("show | compare").unwrap().contains("nothing changes here; elsewhere it does"));
    }

    /// `request system password [<user>]`: your own, or another person's (the broker sets it).
    #[test]
    fn a_password_is_requested_for_you_or_someone() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        assert_eq!(s.exec("request system password").unwrap(), "password of dev\n");
        assert_eq!(s.exec("req sys pass alice").unwrap(), "password of alice\n");
    }

    #[test]
    fn moving_as_on_a_network_device() {
        let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "edit services httpd virtualHosts example.com", "up 9"]);
        assert!(s.edit_path().is_empty(), "up as far as there is: {:?}", s.edit_path());
        run(&mut s, &["edit networking", "top set time timeZone UTC"]);
        assert_eq!(s.edit_path(), w("networking"), "back where it was");
        assert!(s.exec("top show time").unwrap().contains("timeZone UTC"));
        run(&mut s, &["top edit virtualisation"]);
        assert_eq!(s.edit_path(), w("virtualisation"), "a move moves");
        assert!(format!("{:#}", s.exec("run configure").unwrap_err()).contains("'configure' is not a word here (after `run`)"));
        assert!(format!("{:#}", s.exec("edit").unwrap_err()).contains("needs <path> (where to go)"));
        assert!(format!("{:#}", s.exec("set").unwrap_err()).contains("needs <path> (the setting and its value)"));
        assert!(format!("{:#}", s.exec("edit nosuch").unwrap_err()).contains("nosuch"));
        let out = s.exec("commit and-quit").unwrap();
        assert!(out.ends_with("Exiting configuration mode\n") && s.mode == Mode::Operational, "{out}");
        assert_eq!(m.commits.borrow().len(), 1);
    }

    #[test]
    fn a_bare_delete_asks_first() {
        let (d, no) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &no);
        run(&mut s, &["configure", "set virtualisation docker enable true", "edit virtualisation"]);
        let e = format!("{:#}", s.exec("delete").unwrap_err());
        assert_eq!(e, "not deleted: this needs a person to approve it at a terminal", "a script cannot answer: refused");
        assert_eq!(no.asked.borrow().as_slice(), ["Delete everything under virtualisation? "]);
        assert!(s.exec("show | compare").unwrap().contains("enable true"), "nothing deleted");
        // With a yes, everything under it goes.
        let (d, yes) = (repo(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &yes);
        run(&mut s, &["configure", "set virtualisation docker enable true", "edit virtualisation", "delete", "top"]);
        assert_eq!(yes.asked.borrow().as_slice(), ["Delete everything under virtualisation? "]);
        assert!(!s.exec("show").unwrap().contains("docker"), "{}", s.exec("show").unwrap());
        // At the top it is the whole configuration, asked as such.
        let (d, no) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &no);
        assert!(run_err(&mut s, &["configure"], "delete").to_string().starts_with("not deleted"), "refused: a script cannot answer");
        assert_eq!(no.asked.borrow().as_slice(), ["Delete the whole configuration? "]);
        // With a yes there, everything goes: TorqOS's own files and nixos/ alike.
        let (d, yes) = (repo(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &yes);
        run(&mut s, &["configure", "set virtualisation docker enable true", "set system time-zone UTC", "delete"]);
        assert_eq!(s.exec("show").unwrap(), "", "nothing left");
    }

    /// `load set` shows what its lines print (a warning, what a delete renumbered), each under its
    /// line's number in the file, before "load complete".
    #[test]
    fn load_set_shows_what_its_lines_say() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        let at = "networking interfaces eth0 ipv4 addresses";
        let lines = d.path().join("l.set");
        std::fs::write(&lines, format!("set {at} 1 address 10.0.0.1\nset {at} 2 address 10.0.0.2\n\n# a note\ndelete {at} 1\ndelete time timeZone\n")).unwrap();
        let out = run(&mut s, &["configure", &format!("load set {}", lines.display())]);
        assert_eq!(
            out.lines().skip_while(|l| !l.starts_with("line ")).collect::<Vec<_>>(),
            ["line 5:", &format!("! {at}: entry 2 is now 1"), "line 6:", "! nothing deleted: time timeZone is not set", "load complete (4 lines)"],
            "{out}"
        );
    }

    /// `load … terminal`: what is pasted, up to Ctrl-D — brace format for override and merge, `set`
    /// lines for `load set`; all or nothing as from a file.
    #[test]
    fn load_from_the_terminal() {
        let d = repo();
        let m = Fake { typed: Some("/* pasted */\nvirtualisation {\n    docker {\n        enable true;\n    }\n}\n".into()), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        assert_eq!(run(&mut s, &["configure", "load merge terminal"]).lines().last(), Some("load complete"));
        let c = s.exec("show | compare").unwrap();
        assert!(c.contains("[edit virtualisation docker]\n+   enable true;"), "{c}");
        let m = Fake { typed: Some("set environment variables A one\n# a note\nset environment variables B two\n".into()), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        assert!(run(&mut s, &["configure", "load set terminal"]).contains("load complete (2 lines)"));
        assert!(s.exec("show | compare").unwrap().contains("+   B two;"));
        let m = Fake { typed: Some("set environment variables A one\nset nonsense x\n".into()), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        let e = format!("{:#}", run_err(&mut s, &["configure"], "load set terminal"));
        assert!(e.starts_with("nothing loaded: line 2: set nonsense x"), "the line is named once, by the shell: {e}");
        assert_eq!(s.exec("show | compare").unwrap(), "No changes: the candidate is the configuration in effect.
", "all or nothing");
        // No terminal (a script): said.
        let m = Fake::default();
        let mut s = session(d.path(), None, &m);
        assert!(format!("{:#}", run_err(&mut s, &["configure"], "load merge terminal")).contains("no terminal"));
    }

    /// Out of an entry is into its set, a place of its own (as a network device's `interfaces`); a
    /// command word cannot name an entry (review of f705cc8).
    #[test]
    fn up_goes_one_level_at_a_time() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "edit services httpd virtualHosts example.com", "up"]);
        assert_eq!(s.edit_path(), w("services httpd virtualHosts"));
        assert!(s.exec("set example.org forceSSL true").is_ok(), "an entry, from its set");
        run(&mut s, &["up", "up", "up"]);
        assert!(s.edit_path().is_empty());
        // `config` as an entry's name would be ambiguous (`<place> config <file>`); `all` is a name now.
        assert!(format!("{:#}", s.exec("set services httpd virtualHosts config forceSSL true").unwrap_err()).contains("keeps the word for a command"));
        s.schema.nodes.get_mut("users").unwrap().values.as_mut().unwrap().insert("config".into(), String::new());
        assert!(format!("{:#}", s.exec("set users config packages vim").unwrap_err()).contains("keeps the word for a command"), "the old names too");
        run(&mut s, &["set services httpd virtualHosts all forceSSL true"]);
    }

    #[test]
    fn earlier_configurations_and_their_differences() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        assert_eq!(s.exec("show system rollback 1").unwrap(), "networking {\n    hostName one;\n}\n");
        // As on a network device: 0 is the base, `+` is what 1 has.
        assert_eq!(s.exec("show system rollback 0 compare 1").unwrap(), "[edit networking]\n-   hostName two;\n+   hostName one;\n");
        assert_eq!(s.exec("show system rollback 1 compare 0").unwrap(), "[edit networking]\n-   hostName one;\n+   hostName two;\n");
        assert!(format!("{:#}", s.exec("show system rollback 5").unwrap_err()).contains("there is no configuration 5: there are 2 (0 to 1;"));
        assert!(format!("{:#}", s.exec("show system rollback x").unwrap_err()).contains("not a number"));
    }

    #[test]
    fn services_alarms_packages_and_requests() {
        let (d, m) = (repo(), Fake::default());
        sh(d.path(), "echo '[\"ssh\"]' > services.json && git add -A && git commit -qm ssh");
        let mut s = session(d.path(), None, &m);
        let out = s.exec("show services").unwrap();
        assert!(out.contains("  services openssh") && out.contains("To move them: `set services openssh enable true`, `delete torq services enabled`, then commit."), "{out}");
        assert_eq!(s.exec("show system alarms").unwrap(), "all well\n");
        assert_eq!(s.exec("show packages ripgrep").unwrap(), "searched ripgrep\n");
        assert_eq!(s.exec("request system repair").unwrap(), "repaired\n");
        let e = format!("{:#}", s.exec("request system software rollback 0").unwrap_err());
        assert!(e.contains("configuration 0 has no flake.lock"), "{e}");
        let out = s.exec("request system update").unwrap();
        assert!(out.contains("+   torq ") && !out.contains("-   torq") && !out.contains("downgrade"), "a repo without a flake.lock: torq comes, nothing goes, no downgrade claimed: {out}");
        assert_eq!(s.exec("config").unwrap().lines().next(), Some("Entering configuration mode"));
    }

    #[test]
    fn operational_mode_shows_the_active_configuration() {
        let (d, m) = (repo(), Fake::default());
        let mut s = session(d.path(), None, &m);
        assert_eq!(s.exec("show configuration").unwrap(), "networking {\n    hostName two;\n}\n");
        assert_eq!(s.exec("show configuration | display set").unwrap(), "set networking hostName two\n");
        assert!(s.exec("show system commit").unwrap().lines().nth(1).is_some_and(|l| l.starts_with("0 ")));
        assert!(format!("{:#}", s.exec("set system host-name x").unwrap_err()).contains("'set' is a configuration-mode command: `configure` first"));
        run(&mut s, &["configure", "set system host-name three"]);
        assert_eq!(s.exec("run show configuration").unwrap(), "networking {\n    hostName two;\n}\n", "run: the active one");
        assert_eq!(s.mode, Mode::Configuration);
        s.exec("exit").unwrap();
        s.exec("exit").unwrap();
        assert!(s.done);
    }

    /// A commit evaluates the configuration once (the check, which reads SSH and the tree with it);
    /// SSH before the change only when SSH is on after it, and then from the cache once that commit
    /// was evaluated — and a commit the broker lands keeps its own SSH there for the next one.
    #[test]
    fn a_commit_evaluates_once_and_ssh_before_it_comes_from_the_cache() {
        let keys_only = Ssh { on: true, passwords: false };
        let key = "    256 SHA256:abc dev@mac (ED25519)  (from /home/dev/.ssh/authorized_keys)".to_string();
        // SSH off after it: one evaluation, nothing more.
        let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three", "commit"]);
        assert_eq!((m.checks.borrow().len(), *m.ssh_calls.borrow()), (1, 0));
        // SSH on after it: the state before is evaluated once, then kept by commit.
        let cache = tempfile::tempdir().unwrap();
        let (d, m) = (repo(), Fake { answer: true, ssh_state: Some((keys_only, keys_only)), keys: vec![key.clone()], lands_in: None, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        s.cache = crate::evalcache::Cache::at(&cache.path().join("torq"));
        run(&mut s, &["configure", "set system host-name three", "commit"]);
        assert_eq!((m.checks.borrow().len(), *m.ssh_calls.borrow()), (1, 1), "the check, and SSH before it");
        let mut s = session(d.path(), None, &m);
        s.cache = crate::evalcache::Cache::at(&cache.path().join("torq"));
        run(&mut s, &["configure", "set system host-name four", "commit"]);
        assert_eq!((m.checks.borrow().len(), *m.ssh_calls.borrow()), (2, 1), "the same base again: SSH before it from the cache");
        // The commit the broker made keeps SSH as it has it: the next commit, on it, evaluates once.
        let m = Fake { answer: true, ssh_state: Some((keys_only, keys_only)), keys: vec![key], lands_in: Some(d.path().to_path_buf()), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        s.cache = crate::evalcache::Cache::at(&cache.path().join("torq"));
        let before = Repo::new(d.path()).head().unwrap();
        run(&mut s, &["configure", "set system host-name five", "commit"]);
        let after = Repo::new(d.path()).head().unwrap();
        assert_ne!(before, after, "the change landed");
        assert_eq!(crate::evalcache::Cache::at(&cache.path().join("torq")).get(&after).map(|f| f.admits["when"].clone()), Some(serde_json::json!("after")), "kept as the commit has it");
        let mut s = session(d.path(), None, &m);
        s.cache = crate::evalcache::Cache::at(&cache.path().join("torq"));
        run(&mut s, &["configure", "set system host-name six", "commit"]);
        assert_eq!((m.checks.borrow().len(), *m.ssh_calls.borrow()), (2, 0), "one evaluation each, nothing before");
        // Without a cache, SSH before is evaluated each time.
        let m = Fake { answer: true, ssh_state: Some((keys_only, keys_only)), keys: vec!["k".into()], ..Default::default() };
        for host in ["seven", "eight"] {
            let mut s = session(d.path(), None, &m);
            run(&mut s, &["configure", &format!("set system host-name {host}"), "commit"]);
        }
        assert_eq!(*m.ssh_calls.borrow(), 2);
    }

    /// `commit check` then `commit`: the broker evaluates the commit itself, once, after the password (ADR-069), so the
    /// check's result is not what is approved, and not said to be. `commit at`, which lands later, uses it — unless the
    /// candidate changed, or its base moved; said plainly when it is used.
    #[test]
    fn commit_after_commit_check_uses_its_result() {
        let (d, m) = (repo(), Fake { answer: true, warnings: vec!["w1".into()], ..Default::default() });
        let saved = d.path().join("candidate.json");
        let mut s = session(d.path(), Some(saved.clone()), &m);
        run(&mut s, &["configure", "set system host-name three"]);
        assert!(s.exec("commit check").unwrap().ends_with("configuration check succeeds\n"));
        assert_eq!(m.checks.borrow().len(), 1);
        // Another session, the same shared candidate: its commit is the broker's to evaluate, once.
        let mut s2 = session(d.path(), Some(saved.clone()), &m);
        s2.exec("configure").unwrap();
        assert_eq!(s2.exec("commit").unwrap(), "commit complete (change #42)\n");
        assert_eq!(m.checks.borrow().len(), 2, "the broker's evaluation, after the password");
        let asked = m.asked.borrow().clone();
        assert!(!asked[0].contains("not evaluated again") && asked[1].contains("! warning: w1"), "{asked:?}");
        // `commit at`: the check is used, and said so.
        let (d, m) = (repo(), Fake { answer: true, warnings: vec!["w1".into()], ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three", "commit check"]);
        s.exec("commit at \"2026-11-08 10:00\"").unwrap();
        assert_eq!(m.checks.borrow().len(), 1, "not evaluated again");
        let q = m.asked.borrow()[0].clone();
        assert!(q.contains("that check's result is used, not evaluated again") && q.contains("! warning: w1"), "said, with the check's warnings: {q}");
        // Changed after the check: evaluated again.
        let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three", "commit check", "set system host-name four", "commit at 10:00"]);
        assert_eq!(m.checks.borrow().len(), 2);
        assert_eq!(m.checks.borrow()[1][0].1.as_deref().map(|c| c.contains("four")), Some(true), "the candidate as it is");
        assert!(!m.asked.borrow()[0].contains("not evaluated again"));
        // Changed and changed back: the same changes, the same check.
        let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three", "commit check", "set system host-name four", "set system host-name three", "commit at 10:00"]);
        assert_eq!(m.checks.borrow().len(), 1);
        // The base moved: the kept check is of another configuration (and the commit is refused).
        let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three", "commit check"]);
        let c = s.candidate().unwrap();
        let (base, files) = (c.base.clone(), c.checked.clone().unwrap().key);
        assert_eq!(files, check_key(&base, &[("system/host.json".into(), Some("{\n  \"host-name\": \"three\"\n}\n".into()))]));
        assert_ne!(check_key(&base, &[]), check_key("other", &[]), "the base is part of the key");
        assert_ne!(check_key(&base, &[("a".into(), None)]), check_key(&base, &[("a".into(), Some(String::new()))]), "deleted is not empty");
        sh(d.path(), "printf x > other && git add -A && git commit -qm moved");
        assert!(format!("{:#}", s.exec("commit").unwrap_err()).contains("has changed since your candidate was started"));
        assert_eq!(m.checks.borrow().len(), 1);
        // A check that failed is no result: the commit is evaluated (and fails) again — by the broker, after the question.
        let (d, m) = (repo(), Fake { answer: true, broken: Some("error: undefined variable 'x'".into()), ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three"]);
        assert!(s.exec("commit check").is_err() && s.exec("commit").is_err());
        assert_eq!(m.checks.borrow().len(), 2);
        assert!(m.asked.borrow().len() == 1 && m.commits.borrow().is_empty(), "asked about the change; its evaluation failed; nothing committed");
    }

    /// In operational mode, the software an update loads is offered for install at once — when it is
    /// the candidate's only change and a person is there to answer; otherwise it is loaded, as ever.
    #[test]
    fn an_update_offers_to_install_what_it_loads() {
        let newer = crate::pkg::ymd(NEWER);
        // Yes: committed, with one check and no second question.
        let (d, m) = (repo_with_software(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        s.asks = true;
        assert_eq!(s.exec("request system update").unwrap(), "commit complete (change #42)\n");
        assert_eq!((m.asked.borrow().len(), m.checks.borrow().len(), m.commits.borrow().len()), (1, 1, 1));
        let q = m.asked.borrow()[0].clone();
        assert!(q.contains(&format!("+   torq {newer};")) && q.ends_with("Install it now? "), "what it loads, then the question: {q}");
        assert_eq!(m.commits.borrow()[0].2, "system");
        // With more to read than the software (SSH): asked again, with that alone.
        let on = Ssh { on: true, passwords: true };
        let (d, m) = (repo_with_software(), Fake { answer: true, ssh_state: Some((Ssh::default(), on)), ..Default::default() });
        let mut s = session(d.path(), None, &m);
        s.asks = true;
        s.exec("request system update").unwrap();
        assert_eq!(m.asked.borrow().len(), 2);
        let again = m.asked.borrow()[1].clone();
        assert!(again.contains("SSH will accept passwords") && !again.contains("torq") && again.contains("Commit?"), "{again}");
        // No: left in the candidate, said how to install it later.
        let (d, m) = (repo_with_software(), Fake { no: true, ..Default::default() });
        let saved = d.path().join("candidate.json");
        let mut s = session(d.path(), Some(saved), &m);
        s.asks = true;
        assert_eq!(s.exec("request system update").unwrap(), "Not installed: it stays in the candidate, and `configure; commit` installs it later.\n");
        let (d2, m2) = (repo_with_software(), Fake { no: true, ..Default::default() });
        let mut one = session(d2.path(), None, &m2);
        one.asks = true;
        assert!(one.exec("request system update").unwrap().starts_with("Not installed, and not kept"), "a candidate of its own says so");
        assert!(m.commits.borrow().is_empty() && m.checks.borrow().is_empty());
        assert!(s.uncommitted().unwrap(), "still in the candidate");
        // Other changes in the candidate: never committed by surprise — loaded, and said why it waits.
        run(&mut s, &["configure", "set system host-name three", "exit"]);
        let out = s.exec("request system update").unwrap();
        assert!(out.contains(&format!("+   torq {newer};")) && out.contains("also holds other changes") && out.contains("`configure`, `show | compare`, `commit`"), "{out}");
        assert_eq!(m.asked.borrow().len(), 1, "not asked again");
        // A script, or input that is no terminal: loaded only, never a question to hang on.
        let (d, m) = (repo_with_software(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        assert!(s.exec("request system update").unwrap().ends_with("Loaded into the candidate: `commit` (in configuration mode) installs it.\n"));
        assert!(m.asked.borrow().is_empty() && m.commits.borrow().is_empty());
        // Configuration mode: loaded only.
        let mut s = session(d.path(), None, &m);
        s.asks = true;
        run(&mut s, &["configure", "run request system update"]);
        assert!(m.asked.borrow().is_empty() && m.commits.borrow().is_empty());
        // A software rollback is offered as an update is.
        let (d, m) = (repo_with_software(), Fake { answer: true, ledger: None, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        s.asks = true;
        assert_eq!(s.exec("request system software rollback 1").unwrap(), "commit complete (change #42)\n");
        assert!(m.asked.borrow()[0].ends_with("Install it now? "));
        // An error is said, and nothing committed: the broker's evaluation fails, after the install question (ADR-069).
        let (d, m) = (repo_with_software(), Fake { answer: true, broken: Some("error: attribute 'x' missing".into()), ..Default::default() });
        let mut s = session(d.path(), None, &m);
        s.asks = true;
        assert!(format!("{:#}", s.exec("request system update").unwrap_err()).contains("attribute 'x' missing"));
        assert!(m.commits.borrow().is_empty() && m.asked.borrow().len() == 1);
    }

    /// `| display detail`: each step named as it starts and how long it took, the machine's own
    /// output with it, shown as it happens; without it, nothing is shown along the way.
    #[test]
    fn display_detail_shows_each_step_as_it_happens() {
        let (d, m) = (repo(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three", "commit"]);
        assert!(m.shown.borrow().is_empty(), "nothing along the way");
        run(&mut s, &["set system host-name four", "commit | display detail"]);
        let shown = m.shown.borrow().clone();
        let at = |l: &str| shown.iter().position(|x| x.starts_with(l)).unwrap_or_else(|| panic!("{l}: {shown:?}"));
        // The broker evaluates it (ADR-069), then builds it: its output, in that order.
        assert!(at("  (nix eval's own output)") < at("  (the broker's build output)"));
        assert!(!shown.iter().any(|l| l.starts_with("Evaluating the configuration, as the broker will build it")), "not evaluated here: {shown:?}");
        assert!(!m.detail.get(), "for that command alone");
        // A check then: its own steps; the update's steps too.
        m.shown.borrow_mut().clear();
        run(&mut s, &["set system host-name five", "commit check | display detail", "commit confirmed 5"]);
        assert!(m.shown.borrow().iter().any(|l| l.starts_with("Evaluating the configuration, as the broker will build it: done (")), "{:?}", m.shown.borrow());
        let (d, m) = (repo_with_software(), Fake { answer: true, ..Default::default() });
        let mut s = session(d.path(), None, &m);
        s.exec("request system update | display detail").unwrap();
        assert!(m.shown.borrow().iter().any(|l| l.starts_with("Locking the newest software: done")), "{:?}", m.shown.borrow());
        // Failed: said so, with its time.
        let (d, m) = (repo(), Fake { answer: true, broken: Some("error: x".into()), ..Default::default() });
        let mut s = session(d.path(), None, &m);
        run(&mut s, &["configure", "set system host-name three"]);
        assert!(s.exec("commit check | display detail").is_err());
        assert!(m.shown.borrow().iter().any(|l| l.starts_with("Evaluating the configuration, as the broker will build it: failed (")));
        assert!(!m.detail.get(), "off again after an error");
    }

    /// SSH after a commit is kept under the new HEAD only when HEAD is that commit: its parent the
    /// base, its files the change's. Not when nothing landed, when what landed differs, or when another
    /// commit came after it.
    #[test]
    fn ssh_is_kept_only_under_the_commit_that_landed() {
        // Each case its own cache: the cases' repositories are alike, and commits made within one
        // second (as in the build sandbox) get the same ids, so one cache would answer across cases.
        let commit = |lands: bool, then: Option<&str>| {
            let cache = tempfile::tempdir().unwrap();
            let kept = crate::evalcache::Cache::at(&cache.path().join("torq"));
            let d = repo();
            let m = Fake { answer: true, lands_in: lands.then(|| d.path().to_path_buf()), then_sh: then.map(String::from), ..Default::default() };
            let mut s = session(d.path(), None, &m);
            s.cache = kept.clone();
            let base = Repo::new(d.path()).head().unwrap();
            run(&mut s, &["configure", "set system host-name three", "commit"]);
            let head = Repo::new(d.path()).head().unwrap();
            let parent = Repo::new(d.path()).parent_of(&head).unwrap().unwrap();
            (base, head, parent, kept, (d, cache))
        };
        // Landed as it was: kept (SSH off after it, so nothing was kept before it).
        let (base, head, _, kept, _d) = commit(true, None);
        assert!(kept.get(&base).is_none() && kept.get(&head).is_some());
        // Nothing landed: HEAD is still the base, which is not the change.
        let (base, head, _, kept, _d) = commit(false, None);
        assert_eq!(base, head);
        assert!(kept.get(&base).is_none());
        // Landed on the base, but with other content.
        let (base, head, parent, kept, _d) = commit(true, Some("printf '{ \"host-name\": \"other\" }\\n' > system/host.json && git commit -q --amend -am amended"));
        assert_eq!(parent, base);
        assert!(kept.get(&head).is_none() && kept.get(&base).is_none());
        // Landed, then another commit after it (its files the change's, its parent not the base).
        let (base, head, parent, kept, _d) = commit(true, Some("printf x > other && git add -A && git commit -qm later"));
        assert_ne!(parent, base);
        assert!(kept.get(&head).is_none() && kept.get(&parent).is_none());
    }

    /// The install is offered only on a candidate based on the configuration in effect, and never for
    /// an image's first update (it moves the machine to the releases: its flake.nix too).
    #[test]
    fn the_install_is_offered_only_where_the_update_is_all_there_is() {
        // The configuration moved since the candidate was started: loaded, said, not offered.
        let (d, m) = (repo_with_software(), Fake { no: true, ..Default::default() });
        let saved = d.path().join("candidate.json");
        let mut s = session(d.path(), Some(saved.clone()), &m);
        s.asks = true;
        s.exec("request system update").unwrap();
        assert_eq!(m.asked.borrow().len(), 1);
        sh(d.path(), "printf x > other && git add -A && git commit -qm moved");
        let mut s = session(d.path(), Some(saved), &m);
        s.asks = true;
        let out = s.exec("request system update").unwrap();
        assert!(out.contains("`commit` will be refused"), "{out}");
        assert_eq!(m.asked.borrow().len(), 1, "not offered");
        // An image's first update: loaded, not offered, and not called other changes.
        let d = repo_with_software();
        sh(d.path(), "printf '{\\n  inputs = {\\n    torq.url = \"path:/nix/store/0123456789abcdfghijklmnpqrsvwxyz-source\";\\n  };\\n}\\n' > flake.nix && git add -A && git commit -qm flake");
        let m = Fake { answer: true, release: Some(("0123456789abcdef0123456789abcdef01234567".into(), true)), ..Default::default() };
        let mut s = session(d.path(), None, &m);
        s.asks = true;
        let out = s.exec("request system update").unwrap();
        assert!(out.starts_with("This machine runs the TorqOS it was installed with") && !out.contains("other changes"), "{out}");
        assert!(m.asked.borrow().is_empty() && m.commits.borrow().is_empty());
    }
}

#[cfg(test)]
mod answers {
    use super::Answer;

    #[test]
    fn a_deletion_stops_at_a_persons_no_and_not_for_a_script() {
        assert_eq!(Answer::No.unless_no("deleted").as_deref(), Some("Not deleted.\n"));
        assert_eq!(Answer::Yes.unless_no("deleted"), None);
        assert_eq!(Answer::NobodyToAsk.unless_no("deleted"), None);
        // A change to the system is another matter: no one to ask is a refusal.
        assert!(Answer::NobodyToAsk.go_on("committed").is_err());
    }
}
