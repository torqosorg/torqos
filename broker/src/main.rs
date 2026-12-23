// No unsafe code and no dead code, ever: `forbid` cannot be undone by any `#[allow]` below it,
// so the compiler is the guard (docs/DECISIONS.md ADR-020).
#![forbid(unsafe_code)]
// (In a test build, the test harness itself marks `main` `allow(dead_code)`, which `forbid` would
// reject: there it is `deny`. The real binary, which the Nix build compiles, forbids it, so an
// `allow(dead_code)` in the source never builds.)
#![cfg_attr(not(test), forbid(dead_code))]
#![cfg_attr(test, deny(dead_code))]

use anyhow::{Context, Result};

mod serve;

use torq_broker::config::{self, Requested, Settings};
use torq_broker::{ledger::Entry, policy::Actor, Broker, Busy};
use torq_wire::socket::{BUSY, OK, REFUSED};
use serde_json::json;
use std::path::{Path, PathBuf};

/// TorqOS change broker — the only writer of the system config repo.
///
/// Run as root on a TorqOS machine, it takes its settings only from /etc/torq/broker.json and
/// refuses flags or TORQ_* variables that differ from it. Everything it runs gets a fixed, cleared
/// environment.
struct Cli {
    repo: Option<PathBuf>,
    state_dir: Option<PathBuf>,
    rebuild_cmd: Option<String>,
    build_cmd: Option<String>,
    activate_cmd: Option<String>,
    boot_cmd: Option<String>,
    schedule_cmd: Option<String>,
    commit_at_cmd: Option<String>,
    commit_at_cancel_cmd: Option<String>,
    check_cmd: Option<String>,
    evaluate_cmd: Option<String>,
    current_system: Option<PathBuf>,
    system_profile: Option<PathBuf>,
    /// The agent account a request is for (ADR-051 3): the socket adds it, from the kernel's answer.
    agent: Option<String>,
    /// A change of the person's own, approved without a password: no reconcile in their name (KNOWN-GAPS 6zf).
    own_settings: bool,
    json: bool,
    cmd: Cmd,
}

enum Cmd {
    Init,
    Setup,
    Password { user: String, hash_file: PathBuf, approved_by: String },
    Propose { diff: PathBuf, reason: String, actor: Actor, tainted: bool, base: Option<String>, session: Option<String>, limited: bool },
    SessionStart,
    SessionTaint { id: String, source: String },
    SessionShow { id: String },
    Show { seq: u64 },
    Apply { seq: u64, approved_by: String, confirm_tainted: bool, confirm: Option<u32>, ask: bool },
    Confirm { approved_by: String },
    ExpireConfirm { seq: Option<u64>, reboot: bool },
    Schedule { seq: u64, at: String, approved_by: String },
    RunScheduled { timer: u64 },
    CancelScheduled { seq: u64, approved_by: String },
    Decline { seq: u64, approved_by: String },
    Scheduled,
    ResumeScheduled,
    Revert { seq: u64, approved_by: String },
    Reconcile { approved_by: String },
    Repair { approved_by: String },
    Log { brief: bool },
    Verify,
    Status,
    Serve,
    RemoteKey,
    Push,
    RemoteShow,
    RemoteClear { approved_by: String },
    Acknowledge { approved_by: String },
    FetchIncoming,
    BreakGlass { by: String, reason: String },
    Snapshots,
    VerifyStore,
    RestoreData { seq: u64, path: String, approved_by: String },
    SnapshotTake { approved_by: String },
    SnapshotDelete { changes: Vec<u64>, approved_by: String },
    Backups,
    BackupKey { name: String, key_file: PathBuf, approved_by: String },
    BackupRestore { name: String, snapshot: Option<String>, path: String, approved_by: String },
    SecretSet { name: String, user: Option<String>, value_file: PathBuf, approved_by: String },
    SecretDelete { name: String, user: Option<String>, approved_by: String },
    SecretShow { name: String, user: Option<String>, approved_by: String },
    Secrets,
    SecretUse { name: String, user: Option<String>, host: String, client_port: Option<u16>, server_port: Option<u16>, session: Option<String>, grant: Option<String>, ssh: bool, reason: Option<String>, waiting: Option<u64> },
    SecretGrant { name: String, user: Option<String>, minutes: u32, replace: bool, approved_by: String },
    SecretRevoke { name: Option<String>, user: Option<String>, approved_by: String },
    SecretGrants,
    SecretWaiting { approved_by: String },
    SecretAnswer { n: u64, approved: bool, rest: bool, place: String, approved_by: String },
    SecretAgent { client_port: u16, server_port: u16, session: Option<String> },
    SecretModelKey { agent: String, provider: String },
    AdoptKey { url: String },
    AdoptInspect { url: String },
    Adopt { url: String, own: PathBuf, head: String, tip: String, user: String },
}

/// The command line, declared with clap's builder (its derive macros write an `allow(dead_code)`,
/// which this crate forbids): every flag, its variable, its help — as `torq-broker --help` shows.
fn command_line() -> clap::Command {
    use clap::{value_parser, Arg, ArgAction, Command};
    let opt = |name: &'static str, var: &'static str, help: &'static str| Arg::new(name).long(name).env(var).help(help);
    let path = |name: &'static str, var: &'static str, help: &'static str| opt(name, var, help).value_parser(value_parser!(PathBuf));
    let flag = |name: &'static str, help: &'static str| Arg::new(name).long(name).action(ArgAction::SetTrue).help(help);
    let by = || Arg::new("approved-by").long("approved-by").required(true);
    let seq = || Arg::new("seq").required(true).value_parser(value_parser!(u64));
    let agent = || Arg::new("agent").long("agent").help("The agent account this is for (torq-agent-<person>; the socket adds it, from the kernel's answer): its proposals and sessions are judged by the person it serves.");
    let own_settings = || Arg::new("own-settings").long("own-settings").action(ArgAction::SetTrue).help("The socket's, for a change wholly in the person's own folder, approved without a password: an operation cut short is left for an administrator to finish, not finished in their name (KNOWN-GAPS 6zf).");
    Command::new("torq-broker")
        .version(env!("CARGO_PKG_VERSION"))
        .about("TorqOS change broker — the only writer of the system config repo.")
        .long_about(
            "TorqOS change broker — the only writer of the system config repo.\n\nRun as root on a TorqOS machine, it takes its \
             settings only from /etc/torq/broker.json and refuses flags or TORQ_* variables that differ from it. Everything it runs gets a \
             fixed, cleared environment.",
        )
        .subcommand_required(true)
        .arg(path("repo", "TORQ_CONFIG_REPO", "Path to the config git repository [default: /var/lib/torq/config]."))
        .arg(path("state-dir", "TORQ_STATE_DIR", "Directory for the ledger and broker state [default: /var/lib/torq/state]."))
        .arg(opt(
            "rebuild-cmd",
            "TORQ_REBUILD_CMD",
            "Command run after each commit; `{flake}` is the config repo at the commit (git+file://…?rev=…), `{repo}` its path [default: build the commit with nix, make it the system profile, switch to it in a transient unit (torq-switch)].",
        ))
        .arg(opt(
            "build-cmd",
            "TORQ_BUILD_CMD",
            "`apply --confirm`: build the system and print its store path; `{flake}`, `{repo}` [default: nix build --no-update-lock-file --out-link {link} --print-out-paths {flake}#nixosConfigurations.torq...].",
        ))
        .arg(opt("activate-cmd", "TORQ_ACTIVATE_CMD", "Activate an existing system (rollback of an unconfirmed commit); `{system}`."))
        .arg(opt("boot-cmd", "TORQ_BOOT_CMD", "Make a system the boot default (`confirm`); `{system}`, `{profile}`."))
        .arg(opt("schedule-cmd", "TORQ_SCHEDULE_CMD", "Schedule `{broker} expire-confirm {seq}` after `{seconds}` [default: a transient systemd timer]."))
        .arg(opt("commit-at-cmd", "TORQ_COMMIT_AT_CMD", "`commit at`: arm the timer that runs `{broker} run-scheduled {id}` at `{at}` [default: a transient systemd timer]."))
        .arg(opt("commit-at-cancel-cmd", "TORQ_COMMIT_AT_CANCEL_CMD", "`commit at`: stop schedule `{id}`'s timer [default: systemctl stop torq-commit-at-{id}.timer]."))
        .arg(opt("check-cmd", "TORQ_CHECK_CMD", "Check an agent's proposal before it is recorded: `{tree}`, the git tree the change leaves; one line of JSON on its output [default: torq --check-tree in a transient unit, as torq-check]."))
        .arg(opt("evaluate-cmd", "TORQ_EVALUATE_CMD", "`apply --ask`: evaluate the prepared commit once before its person answers; `{flake}`, `{apply}`; JSON on its output [default: nix eval --no-eval-cache --json {flake}#nixosConfigurations --apply {apply}]."))
        .arg(path(
            "current-system",
            "TORQ_CURRENT_SYSTEM",
            "Link to the running system, recorded after every rebuild and compared by `status` [default: /run/current-system].",
        ))
        .arg(path(
            "system-profile",
            "TORQ_SYSTEM_PROFILE",
            "The system profile: what the next boot starts, compared by `status` [default: /nix/var/nix/profiles/system].",
        ))
        .arg(flag(
            "json",
            "Machine-readable output: one JSON value per command (a ledger entry, or the status), and `{\"error\": \"...\"}` on failure. For the `torq` CLI (ADR-014); people get plain text.",
        ).global(true))
        .subcommand(Command::new("init").about("Initialise the config repo and ledger (idempotent)."))
        .subcommand(
            Command::new("password")
                .about("Set a person's password: its hash (SHA-512 or yescrypt crypt) read from a file, set at once and kept outside the config repo; ledgered without the hash.")
                .arg(Arg::new("user").long("user").required(true))
                .arg(Arg::new("hash-file").long("hash-file").required(true).value_parser(value_parser!(PathBuf)))
                .arg(by()),
        )
        .subcommand(Command::new("setup").about("First-boot setup: take over the config repo just written, build and switch to it, ledger it (once)."))
        .subcommand(
            Command::new("propose")
                .about("Submit a change (unified diff against the repo) for review.")
                .arg(Arg::new("diff").long("diff").required(true).value_parser(value_parser!(PathBuf)))
                .arg(Arg::new("reason").long("reason").required(true))
                .arg(Arg::new("actor").long("actor").default_value("user").value_parser(["user", "agent"]))
                .arg(flag("tainted", "The change was made from untrusted content (web, email, downloads): the one who applies it is asked to confirm that. An agent's proposal is always marked so."))
                .arg(Arg::new("base").long("base").help("The commit this change was prepared against: refused if the configuration has moved on."))
                .arg(Arg::new("session").long("session").help("The agent's session (session-start): the proposal's entry carries what the session reported reading."))
                .arg(flag("waiting-limited", "The socket's, for a person who is no administrator: refused while 20 of their proposals wait (KNOWN-GAPS 6zf)."))
                .arg(agent()),
        )
        .subcommand(Command::new("session-start").about("The agent starts a session (ADR-042): its record kept by the broker (ledgered in the proposals that cite it); its id printed.").arg(agent()))
        .subcommand(
            Command::new("session-taint")
                .about("The agent's session read untrusted text: added to its record for good (nothing clears it).")
                .arg(Arg::new("id").required(true))
                .arg(Arg::new("source").long("source").required(true).help("What it read: a tool's name."))
                .arg(agent()),
        )
        .subcommand(Command::new("session").about("The broker's record of one of the agent's sessions.").arg(Arg::new("id").required(true)))
        .subcommand(Command::new("show").about("Show a proposal or applied change.").arg(seq()))
        .subcommand(
            Command::new("apply")
                .about("Approve and apply a proposal: commit, rebuild, ledger.")
                .arg(seq())
                .arg(by())
                .arg(own_settings())
                .arg(Arg::new("confirm-tainted").long("confirm-tainted").action(ArgAction::SetTrue).help("The one applying it has read it: needed for a proposal the ledger marks tainted (every one of an agent's, and one made from untrusted text)."))
                .arg(Arg::new("confirm").long("confirm").value_name("MINUTES").value_parser(value_parser!(u32)).help(
                    "Commit confirmed: activate without making it the boot default, and roll it back unless `confirm` runs within this many minutes (a reboot rolls it back too).",
                ))
                .arg(Arg::new("ask").long("ask").action(ArgAction::SetTrue).help(
                    "Evaluate the change once before it lands (ADR-069): print {\"ask\": <what was found>} on one line, read one line (`yes` lands it; anything else, or nothing, declines it).",
                )),
        )
        .subcommand(Command::new("confirm").about("Keep the commit confirmed that is waiting: make it the boot default.").arg(by()))
        .subcommand(
            Command::new("expire-confirm")
                .about("Roll back the commit confirmed that is waiting (its timer runs this at the deadline).")
                .arg(Arg::new("seq").value_parser(value_parser!(u64)).help("Only if this applied change, or the timer it names, is the one waiting."))
                .arg(flag("reboot", "Run at boot: the machine restarted before the change was confirmed.")),
        )
        .subcommand(
            Command::new("schedule")
                .about("Commit at: approve a proposal now, to be applied at a time (one at a time); its timer applies it then as the one who approved it, unless the configuration has moved on.")
                .arg(seq())
                .arg(Arg::new("at").long("at").required(true).help("When: an RFC 3339 time, in the future, at most 30 days away."))
                .arg(by()),
        )
        .subcommand(Command::new("run-scheduled").about("Apply the commit scheduled with this timer id, or refuse it on the record (its timer runs this).").arg(Arg::new("id").required(true).value_parser(value_parser!(u64))))
        .subcommand(Command::new("cancel-scheduled").about("Cancel a scheduled commit (its `apply_scheduled` entry): ledgered, its timer stopped.").arg(seq()).arg(by()))
        .subcommand(Command::new("decline").about("Decline a waiting proposal (ADR-051, amended): ledgered as declined, never applied after by any path; a commit scheduled for it is cancelled.").arg(seq()).arg(by()))
        .subcommand(Command::new("scheduled").about("The commits scheduled and waiting for their time."))
        .subcommand(Command::new("resume-scheduled").about("At boot: arm again the timers of commits scheduled before the restart; refuse those whose time passed meanwhile."))
        .subcommand(Command::new("revert").about("Undo one applied change: a new commit that reverts it, rebuild, ledger.").arg(seq()).arg(by()).arg(own_settings()))
        .subcommand(
            Command::new("reconcile")
                .about("Finish an apply or revert whose broker died: discard its unledgered commit, reset to the last ledgered config, rebuild, and ledger it. apply and revert do this first on their own.")
                .arg(by()),
        )
        .subcommand(
            Command::new("repair")
                .about("Return the machine to its last ledgered configuration after drift (switched outside the broker, a changed boot default, a failed restore): rebuild it and ledger that. Never automatic (ADR-012). Refuses when the config repo itself was changed outside the broker.")
                .arg(by()),
        )
        .subcommand(Command::new("log").about("Print the ledger.").arg(flag("brief", "Leave out proposals' full diffs (for listing: the diffs make the ledger large).")))
        .subcommand(Command::new("verify").about("Verify the ledger hash chain."))
        .subcommand(Command::new("status").about(
            "Compare the machine with its ledger: running system, config repo, interrupted operations, ledger chain. Exits 1 if anything is not as ledgered, 75 if an operation is running.",
        ))
        .subcommand(Command::new("remote-key").about("The machine's key for the config repo's remote (ADR-036): made the first time, kept after; its public half printed, to add to the repository as a deploy key with write access."))
        .subcommand(Command::new("push").about("Push the configuration and the ledger to the remote now (after every change it is pushed anyway; this is the timer's retry): the remote's ledger checked first."))
        .subcommand(Command::new("remote").about("The remote: its URL, the last push, what its ledger said of this one then, and its alarm, if any."))
        .subcommand(Command::new("adopt-key").about("First-boot setup: this machine's key for a repository it is about to adopt (ADR-036), made the first time.").arg(Arg::new("url").long("url").required(true)))
        .subcommand(Command::new("adopt-inspect").about("First-boot setup: fetch the repository into a staging copy and check it (its ledger one line, every push extending the last, its chain whole, main the commit it ends at); changes nothing of the machine.").arg(Arg::new("url").long("url").required(true)))
        .subcommand(Command::new("adopt").about("First-boot setup: become the machine the repository holds: its history and ledger, this machine's hardware file and software (the files in --own) as a new commit, built, switched to, ledgered.").arg(Arg::new("url").long("url").required(true)).arg(Arg::new("own").long("own").required(true).value_parser(value_parser!(PathBuf))).arg(Arg::new("head").long("head").required(true)).arg(Arg::new("tip").long("tip").required(true)).arg(Arg::new("user").long("user").required(true)))
        .subcommand(Command::new("break-glass").about("A root shell is about to open (torq break-glass, ADR-035): who and why into the ledger, and to the remote if there is one. Exits 3 if the remote has not got it.").arg(Arg::new("by").long("by").required(true)).arg(Arg::new("reason").long("reason").required(true)))
        .subcommand(Command::new("snapshot-take").about("A snapshot of the data now (ADR-038), ledgered.").arg(by()))
        .subcommand(Command::new("snapshot-delete").about("The snapshots of these changes gone (ADR-038): each on the record first; none if one cannot go.").arg(Arg::new("changes").required(true).num_args(1..=1000).value_parser(value_parser!(u64))).arg(by()))
        .subcommand(Command::new("verify-store").about("Check the running system's store paths against what the store recorded when each was built (the audit of M3, M5); kept for status."))
        .subcommand(Command::new("snapshots").about("The snapshots of the data this machine still has (ADR-038)."))
        .subcommand(Command::new("restore-data").about("Put a path back as it was before a change (ADR-038): as its owner, what is there set aside, ledgered.").arg(seq()).arg(Arg::new("path").long("path").required(true)).arg(by()))
        .subcommand(Command::new("backups").about("The backups the configuration declares (ADR-038): whether each has its key, the snapshots its repository holds, and how it last ran. Read only."))
        .subcommand(Command::new("backup-key").about("Keep a declared backup's key (its passphrase, read from a file) root's alone, outside the config repo, where its passwordFile points; ledgered without the key.").arg(Arg::new("name").long("name").required(true)).arg(Arg::new("key-file").long("key-file").required(true).value_parser(value_parser!(PathBuf))).arg(by()))
        .subcommand(Command::new("backup-restore").about("Put a path back from a declared backup (ADR-038): restic restores it where only root can reach it, then its owner writes it, what is there set aside; ledgered.").arg(Arg::new("name").long("name").required(true)).arg(Arg::new("snapshot").long("snapshot").help("A snapshot's id [default: latest].")).arg(Arg::new("path").long("path").required(true)).arg(by()))
        .subcommand(Command::new("secret-use").about("For the secrets daemon alone (ADR-052): one use of a secret, judged by its rule, the caller read from the kernel's word of the loopback connection (or from the grant of its agent socket); its value printed, or {\"waiting\": N} for a use that waits for its person, which is asked about again with --waiting N.").arg(Arg::new("name").long("name").required(true)).arg(Arg::new("user").long("user")).arg(Arg::new("host").long("host").required(true)).arg(Arg::new("client-port").long("client-port").value_parser(value_parser!(u16))).arg(Arg::new("server-port").long("server-port").value_parser(value_parser!(u16))).arg(Arg::new("session").long("session")).arg(Arg::new("grant").long("grant").conflicts_with_all(["client-port", "server-port", "session"])).arg(Arg::new("ssh").long("ssh").action(ArgAction::SetTrue).help("A signature for SSH to the host, not an HTTPS request")).arg(Arg::new("reason").long("reason").help("The agent's own words for what the use is for: shown to the person asked as the agent's, one cleaned line")).arg(Arg::new("waiting").long("waiting").value_parser(value_parser!(u64)).help("The number this very use was told it waits under: how it stands now")))
        .subcommand(
            Command::new("secret-grant")
                .about("The approver lets their own agent use one secret without asking, whatever it reads meanwhile (ADR-051, ADR-052 4): the secret (--name; --user: their own, else the system's) for MINUTES (1 to 480); ledgered.")
                .arg(Arg::new("name").long("name").required(true))
                .arg(Arg::new("user").long("user"))
                .arg(Arg::new("minutes").long("minutes").value_parser(value_parser!(u32)).required(true))
                .arg(Arg::new("replace").long("replace").action(ArgAction::SetTrue).help("End the approver's grant of the same thing that holds already, in the same step that makes this one (a grant refused leaves it as it was)"))
                .arg(by()),
        )
        .subcommand(
            Command::new("secret-revoke")
                .about("End the approver's grants of secret uses now (ledgered): of one secret (--name; --user: their own, else the system's, as secret-grant reads it), or with no name, every one they gave.")
                .arg(Arg::new("name").long("name"))
                .arg(Arg::new("user").long("user").requires("name"))
                .arg(by()),
        )
        .subcommand(Command::new("secret-grants").about("The grants of secret uses that hold now: whose, what each covers, and until when."))
        .subcommand(Command::new("secret-waiting").about("The agent's uses of secrets that wait for the approver's answer.").arg(by()))
        .subcommand(Command::new("secret-approve").about("Approve the waiting use SEQ, once (only the person whose agent asks; ledgered).").arg(Arg::new("seq").required(true).value_parser(value_parser!(u64))).arg(Arg::new("where").long("where").default_value("terminal")).arg(by()))
        .subcommand(Command::new("secret-deny").about("Deny the waiting use SEQ (only the person whose agent asks; ledgered).").arg(Arg::new("seq").required(true).value_parser(value_parser!(u64))).arg(Arg::new("rest-of-session").long("rest-of-session").action(ArgAction::SetTrue).help("And do not ask again about this secret in this session")).arg(Arg::new("where").long("where").default_value("terminal")).arg(by()))
        .subcommand(Command::new("secret-agent").about("For the secrets daemon alone (ADR-052): an SSH agent socket granted to the one connected (read from the kernel), and the keys it may use (public halves only).").arg(Arg::new("client-port").long("client-port").required(true).value_parser(value_parser!(u16))).arg(Arg::new("server-port").long("server-port").required(true).value_parser(value_parser!(u16))).arg(Arg::new("session").long("session")))
        .subcommand(Command::new("secret-model-key").about("For the model proxy alone (ADR-059): the key of a provider's models for an agent's account, the person's own before the machine's, as {\"key\": {\"secret\", \"value\"}}, or {\"none\": {\"why\"}}.").arg(Arg::new("agent-account").long("agent-account").required(true)).arg(Arg::new("provider").long("provider").required(true)))
        .subcommand(Command::new("secrets").about("The secrets that have a value (ADR-052): whose, and their names. Never a value."))
        .subcommand(Command::new("secret-set").about("Keep a secret's value (read from a file) encrypted, root's alone, outside the config repo: the system's, or with --user a person's own; ledgered without the value.").arg(Arg::new("name").long("name").required(true)).arg(Arg::new("user").long("user")).arg(Arg::new("value-file").long("value-file").required(true).value_parser(value_parser!(PathBuf))).arg(by()))
        .subcommand(Command::new("secret-delete").about("Delete a secret's value (its rule stays the configuration's): ledgered.").arg(Arg::new("name").long("name").required(true)).arg(Arg::new("user").long("user")).arg(by()))
        .subcommand(Command::new("secret-show").about("Print a secret's value, to the one who asked: on the record first.").arg(Arg::new("name").long("name").required(true)).arg(Arg::new("user").long("user")).arg(by()))
        .subcommand(Command::new("fetch-incoming").about("Fetch the remote's `incoming` branch into the config repo (refs/torq/incoming), for torqcli's `request system pull` to load into a candidate: nothing is applied."))
        .subcommand(Command::new("ledger-acknowledge").about("A person has looked into where the ledger and the repository disagree: said no more, and on the record.").arg(by()))
        .subcommand(Command::new("remote-clear").about("Clear the remote's alarm, having looked into it (ledgered): the next push checks the remote's whole history again, and raises it again if it is still true.").arg(by()))
        .subcommand(Command::new("serve").about(
            "Answer one request on the socket (torq-broker.socket hands it the connection as standard input and output): the caller from the kernel (SO_PEERCRED), what it may do by its account and the change's tier, a system change's password through PAM (ADR-040).",
        ))
}

/// The command line read into `Cli` (clap exits with its usage on a mistake, as before).
fn parse_cli() -> Cli {
    let m = command_line().get_matches();
    let s = |m: &clap::ArgMatches, k: &str| m.get_one::<String>(k).cloned();
    let p = |m: &clap::ArgMatches, k: &str| m.get_one::<PathBuf>(k).cloned();
    let by = |m: &clap::ArgMatches| s(m, "approved-by").unwrap_or_default();
    let seq = |m: &clap::ArgMatches| m.get_one::<u64>("seq").copied();
    let (name, sub) = m.subcommand().expect("a subcommand is required");
    let cmd = match name {
        "init" => Cmd::Init,
        "setup" => Cmd::Setup,
        "password" => Cmd::Password { user: s(sub, "user").unwrap_or_default(), hash_file: p(sub, "hash-file").unwrap_or_default(), approved_by: by(sub) },
        "propose" => Cmd::Propose {
            diff: p(sub, "diff").unwrap_or_default(),
            reason: s(sub, "reason").unwrap_or_default(),
            actor: s(sub, "actor").unwrap_or_default().parse().unwrap_or(Actor::User),
            tainted: sub.get_flag("tainted"),
            base: s(sub, "base"),
            session: s(sub, "session"),
            limited: sub.get_flag("waiting-limited"),
        },
        "show" => Cmd::Show { seq: seq(sub).unwrap_or_default() },
        "session-start" => Cmd::SessionStart,
        "session-taint" => Cmd::SessionTaint { id: s(sub, "id").unwrap_or_default(), source: s(sub, "source").unwrap_or_default() },
        "session" => Cmd::SessionShow { id: s(sub, "id").unwrap_or_default() },
        "apply" => Cmd::Apply {
            seq: seq(sub).unwrap_or_default(),
            approved_by: by(sub),
            confirm_tainted: sub.get_flag("confirm-tainted"),
            confirm: sub.get_one::<u32>("confirm").copied(),
            ask: sub.get_flag("ask"),
        },
        "confirm" => Cmd::Confirm { approved_by: by(sub) },
        "expire-confirm" => Cmd::ExpireConfirm { seq: seq(sub), reboot: sub.get_flag("reboot") },
        "schedule" => Cmd::Schedule { seq: seq(sub).unwrap_or_default(), at: s(sub, "at").unwrap_or_default(), approved_by: by(sub) },
        "run-scheduled" => Cmd::RunScheduled { timer: *sub.get_one::<u64>("id").unwrap_or(&0) },
        "cancel-scheduled" => Cmd::CancelScheduled { seq: seq(sub).unwrap_or_default(), approved_by: by(sub) },
        "decline" => Cmd::Decline { seq: seq(sub).unwrap_or_default(), approved_by: by(sub) },
        "scheduled" => Cmd::Scheduled,
        "resume-scheduled" => Cmd::ResumeScheduled,
        "revert" => Cmd::Revert { seq: seq(sub).unwrap_or_default(), approved_by: by(sub) },
        "reconcile" => Cmd::Reconcile { approved_by: by(sub) },
        "repair" => Cmd::Repair { approved_by: by(sub) },
        "log" => Cmd::Log { brief: sub.get_flag("brief") },
        "verify" => Cmd::Verify,
        "status" => Cmd::Status,
        "serve" => Cmd::Serve,
        "remote-key" => Cmd::RemoteKey,
        "push" => Cmd::Push,
        "remote" => Cmd::RemoteShow,
        "remote-clear" => Cmd::RemoteClear { approved_by: by(sub) },
        "ledger-acknowledge" => Cmd::Acknowledge { approved_by: by(sub) },
        "fetch-incoming" => Cmd::FetchIncoming,
        "backups" => Cmd::Backups,
        "secrets" => Cmd::Secrets,
        "secret-use" => Cmd::SecretUse { name: s(sub, "name").unwrap_or_default(), user: s(sub, "user"), host: s(sub, "host").unwrap_or_default(), client_port: sub.get_one::<u16>("client-port").copied(), server_port: sub.get_one::<u16>("server-port").copied(), session: s(sub, "session"), grant: s(sub, "grant"), ssh: sub.get_flag("ssh"), reason: s(sub, "reason"), waiting: sub.get_one::<u64>("waiting").copied() },
        "secret-grant" => Cmd::SecretGrant { name: s(sub, "name").unwrap_or_default(), user: s(sub, "user"), minutes: sub.get_one::<u32>("minutes").copied().unwrap_or_default(), replace: sub.get_flag("replace"), approved_by: by(sub) },
        "secret-revoke" => Cmd::SecretRevoke { name: s(sub, "name"), user: s(sub, "user"), approved_by: by(sub) },
        "secret-grants" => Cmd::SecretGrants,
        "secret-waiting" => Cmd::SecretWaiting { approved_by: by(sub) },
        "secret-approve" => Cmd::SecretAnswer { n: seq(sub).unwrap_or_default(), approved: true, rest: false, place: s(sub, "where").unwrap_or_default(), approved_by: by(sub) },
        "secret-deny" => Cmd::SecretAnswer { n: seq(sub).unwrap_or_default(), approved: false, rest: sub.get_flag("rest-of-session"), place: s(sub, "where").unwrap_or_default(), approved_by: by(sub) },
        "secret-agent" => Cmd::SecretAgent { client_port: *sub.get_one::<u16>("client-port").unwrap_or(&0), server_port: *sub.get_one::<u16>("server-port").unwrap_or(&0), session: s(sub, "session") },
        "secret-model-key" => Cmd::SecretModelKey { agent: s(sub, "agent-account").unwrap_or_default(), provider: s(sub, "provider").unwrap_or_default() },
        "secret-set" => Cmd::SecretSet { name: s(sub, "name").unwrap_or_default(), user: s(sub, "user"), value_file: p(sub, "value-file").unwrap_or_default(), approved_by: by(sub) },
        "secret-delete" => Cmd::SecretDelete { name: s(sub, "name").unwrap_or_default(), user: s(sub, "user"), approved_by: by(sub) },
        "secret-show" => Cmd::SecretShow { name: s(sub, "name").unwrap_or_default(), user: s(sub, "user"), approved_by: by(sub) },
        "backup-key" => Cmd::BackupKey { name: s(sub, "name").unwrap_or_default(), key_file: p(sub, "key-file").unwrap_or_default(), approved_by: by(sub) },
        "backup-restore" => Cmd::BackupRestore { name: s(sub, "name").unwrap_or_default(), snapshot: s(sub, "snapshot"), path: s(sub, "path").unwrap_or_default(), approved_by: by(sub) },
        "snapshots" => Cmd::Snapshots,
        "verify-store" => Cmd::VerifyStore,
        "snapshot-take" => Cmd::SnapshotTake { approved_by: by(sub) },
        "snapshot-delete" => Cmd::SnapshotDelete { changes: sub.get_many::<u64>("changes").map(|c| c.copied().collect()).unwrap_or_default(), approved_by: by(sub) },
        "restore-data" => Cmd::RestoreData { seq: *sub.get_one::<u64>("seq").unwrap_or(&0), path: s(sub, "path").unwrap_or_default(), approved_by: by(sub) },
        "break-glass" => Cmd::BreakGlass { by: s(sub, "by").unwrap_or_default(), reason: s(sub, "reason").unwrap_or_default() },
        "adopt-key" => Cmd::AdoptKey { url: s(sub, "url").unwrap_or_default() },
        "adopt-inspect" => Cmd::AdoptInspect { url: s(sub, "url").unwrap_or_default() },
        "adopt" => Cmd::Adopt { url: s(sub, "url").unwrap_or_default(), own: p(sub, "own").unwrap_or_default(), head: s(sub, "head").unwrap_or_default(), tip: s(sub, "tip").unwrap_or_default(), user: s(sub, "user").unwrap_or_default() },
        other => unreachable!("clap knows no subcommand {other}"),
    };
    Cli {
        repo: p(&m, "repo"),
        state_dir: p(&m, "state-dir"),
        rebuild_cmd: s(&m, "rebuild-cmd"),
        build_cmd: s(&m, "build-cmd"),
        activate_cmd: s(&m, "activate-cmd"),
        boot_cmd: s(&m, "boot-cmd"),
        schedule_cmd: s(&m, "schedule-cmd"),
        commit_at_cmd: s(&m, "commit-at-cmd"),
        commit_at_cancel_cmd: s(&m, "commit-at-cancel-cmd"),
        check_cmd: s(&m, "check-cmd"),
        evaluate_cmd: s(&m, "evaluate-cmd"),
        current_system: p(&m, "current-system"),
        system_profile: p(&m, "system-profile"),
        agent: sub.try_get_one::<String>("agent").ok().flatten().cloned(),
        own_settings: sub.try_get_one::<bool>("own-settings").ok().flatten().copied().unwrap_or(false),
        json: m.get_flag("json"),
        cmd,
    }
}

fn main() {
    let cli = parse_cli();
    if matches!(cli.cmd, Cmd::Serve) {
        std::process::exit(serve::serve());
    }
    let json = cli.json;
    // How the request came, read before the environment is cleared: from `serve` (the socket), or
    // through sudo — what root says about itself, marked as such (ADR-040). Neither: the machine's
    // own units, setup, or root at a shell.
    let (via, caller) = match (std::env::var("TORQ_VIA").ok().as_deref(), std::env::var_os("SUDO_UID")) {
        (Some("socket"), _) if config::running_as_root() => (Some("socket".to_string()), std::env::var("TORQ_CALLER").ok()),
        (_, Some(_)) => (Some("sudo".to_string()), None),
        _ => (None, None),
    };
    if let Err(e) = run(cli, via, caller) {
        // Another operation is running: "try again later", exit 75 (EX_TEMPFAIL) from any command.
        let busy = e.downcast_ref::<Busy>().is_some();
        if json {
            println!("{}", json!({ "error": format!("{e:#}"), "busy": busy }));
        } else {
            eprintln!("Error: {e:?}");
        }
        std::process::exit(if busy { BUSY } else { REFUSED });
    }
}

/// `apply --ask`'s question (ADR-069): what was found, on one line of stdout, and the answer, one line of stdin (no more
/// than a few bytes of it read): `yes` alone lands the change. Over the socket, `serve` relays both (serve.rs).
fn ask_on_stdio(findings: &serde_json::Value) -> Result<bool> {
    use std::io::{BufRead, Read, Write};
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", json!({ "ask": findings }))?;
    out.flush()?;
    let mut line = String::new();
    std::io::stdin().lock().take(16).read_line(&mut line).context("reading the answer")?;
    Ok(line.trim_end_matches(['\n', '\r']) == "yes")
}

fn print_entry(e: &Entry) -> Result<()> {
    println!("{}", serde_json::to_string(e)?);
    Ok(())
}

/// Resolve the settings (config.rs), then take over from the caller: every child (git, sh, the
/// rebuild) gets the broker's own environment and `/` (`config::command`), and files its umask, and
/// nothing of the caller's — GIT_*, NIX_*, LD_*, their HOME and its .gitconfig, their
/// current directory — may reach a root broker's work. Path arguments are made absolute first, so a
/// relative `--diff` still means what the caller meant.
fn settings(cli: &mut Cli) -> Result<Settings> {
    let abs = |p: &mut PathBuf| -> Result<()> {
        *p = std::path::absolute(&*p).with_context(|| format!("resolving {}", p.display()))?;
        Ok(())
    };
    for p in [&mut cli.repo, &mut cli.state_dir, &mut cli.current_system, &mut cli.system_profile].into_iter().flatten() {
        abs(p)?;
    }
    if let Cmd::Propose { diff, .. } = &mut cli.cmd {
        abs(diff)?;
    }
    let root = config::running_as_root();
    let path = std::env::var("PATH").unwrap_or_default();
    let home = if root { PathBuf::from("/root") } else { std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into()) };
    let asked = Requested {
        repo: cli.repo.clone(),
        state_dir: cli.state_dir.clone(),
        rebuild: cli.rebuild_cmd.clone(),
        build: cli.build_cmd.clone(),
        activate: cli.activate_cmd.clone(),
        boot: cli.boot_cmd.clone(),
        schedule: cli.schedule_cmd.clone(),
        commit_at: cli.commit_at_cmd.clone(),
        commit_at_cancel: cli.commit_at_cancel_cmd.clone(),
        check: cli.check_cmd.clone(),
        evaluate: cli.evaluate_cmd.clone(),
        current_system: cli.current_system.clone(),
        system_profile: cli.system_profile.clone(),
    };
    // Only a root broker uses the file, so only it reads it: a malformed or newer one must not
    // break a test broker. The rollback of an unconfirmed commit is run by the broker that made it,
    // which may be older than the file the change installed: it reads leniently.
    let lenient = matches!(cli.cmd, Cmd::ExpireConfirm { .. });
    let fixed = if root { Settings::read(Path::new(config::FIXED), lenient)? } else { None };
    let s = config::resolve(root, fixed, asked, Settings::defaults(path, home))?;
    let inherited = std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)));
    config::take_over_process(&config::environment(&s, inherited))?;
    Ok(s)
}

fn run(mut cli: Cli, via: Option<String>, caller: Option<String>) -> Result<()> {
    let json = cli.json;
    let s = settings(&mut cli)?;
    let mut b = Broker::new(&s.repo, &s.state_dir, &s.rebuild)
        .with_current_system(&s.current_system)
        .with_system_profile(&s.system_profile)
        .with_confirm_commands(&s.build, &s.activate, &s.boot, &s.schedule)
        .with_snapshots(&s.snapshot)
        .with_backups(&s.backups)
        .with_backup_restore(&s.restore)
        .with_people(&s.people)
        .with_agent_limits(&s.agent)
        .with_check(&s.check, torq_broker::check::WAIT, torq_broker::check::TURN)
        .with_evaluate(&s.evaluate, &s.config_name, "/nix/store")
        .as_agent(cli.agent.as_deref())
        .reconciling(!cli.own_settings)
        .with_remote(s.remote.as_deref())
        .with_nix_cache(s.home.join(".cache/nix"))
        // On a real machine the rollback uses the old system's own commands (its etc/torq/broker.json).
        .with_anchor_settings(config::running_as_root());
    b.ledger.set_via(via, caller);
    // Whatever a command that writes the ledger does — and however it ends — the remote gets it
    // afterwards (ADR-036): best-effort, never failing the command.
    let writes = matches!(
        cli.cmd,
        Cmd::Init | Cmd::Setup | Cmd::Password { .. } | Cmd::Propose { .. } | Cmd::Apply { .. } | Cmd::Confirm { .. } | Cmd::SessionStart | Cmd::SessionTaint { .. } | Cmd::SecretGrant { .. } | Cmd::SecretRevoke { .. } | Cmd::SecretAnswer { .. }
            | Cmd::ExpireConfirm { .. } | Cmd::Schedule { .. } | Cmd::RunScheduled { .. } | Cmd::CancelScheduled { .. } | Cmd::Decline { .. } | Cmd::ResumeScheduled | Cmd::Revert { .. } | Cmd::Reconcile { .. } | Cmd::Repair { .. } | Cmd::RemoteClear { .. } | Cmd::RestoreData { .. } | Cmd::Acknowledge { .. } | Cmd::SnapshotTake { .. } | Cmd::SnapshotDelete { .. } | Cmd::BackupKey { .. } | Cmd::BackupRestore { .. } | Cmd::SecretSet { .. } | Cmd::SecretDelete { .. } | Cmd::SecretShow { .. }
    );
    let _push = writes.then_some(PushAfter(&b, b.ledger.read_all().map_or(0, |l| l.len())));
    let sched = torq_broker::at::Scheduler::new(&b, &s.commit_at, &s.commit_at_cancel);
    match cli.cmd {
        Cmd::Serve => unreachable!("served before the settings are read"),
        Cmd::RemoteKey => {
            let r = b.remote()?.context("no remote is set: in torqcli: `configure; set torq remote url <ssh url>; commit` first (a system change)")?;
            let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
            let key = r.public_key(host.trim())?;
            if json {
                println!("{}", json!({ "public_key": key, "url": r.url }));
            } else {
                println!("{key}\n\nAdd it to {} as a deploy key, with write access; then: torq-broker push", r.url);
            }
        }
        Cmd::Push => match (b.sync_remote()?, json) {
            (p, true) => println!("{}", json!({ "pushed": p })),
            (None, false) => println!("no remote is set (or an operation is running, which pushes when it is done)"),
            (Some(p), false) if p.ok => println!("pushed: the remote has the configuration and {} ledger entries", p.entries),
            (Some(p), false) => {
                println!("not pushed: {}", printable(p.error.as_deref().unwrap_or("?")));
                std::process::exit(REFUSED);
            }
        },
        Cmd::AdoptKey { url } => {
            let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
            let key = b.adopt_key(&url, host.trim())?;
            println!("{}", if json { json!({ "public_key": key }).to_string() } else { key });
        }
        Cmd::AdoptInspect { url } => {
            let a = b.adopt_inspect(&url)?;
            println!("{}", if json { serde_json::to_string(&a)? } else { format!("{a:?}") });
        }
        Cmd::Adopt { url, own, head, tip, user } => {
            let e = b.adopt(&url, &own, &head, &tip, &user)?;
            if json {
                return print_entry(&e);
            }
            println!("{} (ledger #{})", printable(&e.body.reason), e.body.seq);
        }
        Cmd::BreakGlass { by, reason } => {
            let (e, unsent) = b.break_glass(&by, &reason)?;
            println!("on the record: ledger #{} ({} breaks the glass)", e.body.seq, printable(&by));
            if let Some(why) = unsent {
                println!("the remote has not got it: {}", printable(&why));
                std::process::exit(3);
            }
        }
        Cmd::Snapshots => println!("{}", serde_json::to_string(&b.snapshots()?)?),
        Cmd::VerifyStore => {
            let c = b.verify_store()?;
            println!("{}", serde_json::to_string(&c)?);
            if !c.modified.is_empty() {
                std::process::exit(REFUSED);
            }
        }
        Cmd::SnapshotTake { approved_by } => println!("{}", serde_json::to_string(&b.snapshot_now(&approved_by)?)?),
        Cmd::SnapshotDelete { changes, approved_by } => println!("{}", serde_json::to_string(&b.delete_snapshots(&changes, &approved_by)?)?),
        Cmd::RestoreData { seq, path, approved_by } => {
            let e = b.restore_data(seq, &path, &approved_by)?;
            println!("{}", serde_json::to_string(&e)?);
        }
        Cmd::FetchIncoming => {
            let id = b.fetch_incoming()?;
            if json {
                println!("{}", json!({ "incoming": id }));
            } else {
                println!("{}", id.as_deref().map_or("the remote has no incoming branch".to_string(), |c| format!("incoming: {c} (refs/torq/incoming)")));
            }
        }
        Cmd::Acknowledge { approved_by } => {
            let e = b.acknowledge_disagreements(&approved_by)?;
            println!("{}", serde_json::to_string(&e)?);
        }
        Cmd::RemoteClear { approved_by } => {
            let e = b.clear_remote_alarm(&approved_by)?;
            if json {
                return print_entry(&e);
            }
            println!("{} (ledger #{})", printable(&e.body.reason), e.body.seq);
        }
        Cmd::RemoteShow => {
            let r = b.remote()?;
            let last = r.as_ref().and_then(|r| r.last());
            let key = r.as_ref().is_some_and(|r| r.key().exists());
            if json {
                let alarm = r.as_ref().and_then(|r| r.alarm());
                println!("{}", json!({ "url": r.as_ref().map(|r| r.url.clone()), "key": key, "last": last, "alarm": alarm }));
            } else {
                match (&r, &last) {
                    (None, _) => println!("no remote: this machine's configuration and ledger are kept here only"),
                    (Some(r), None) => println!("remote {} (key: {}): nothing pushed yet", r.url, if key { "made" } else { "none yet" }),
                    (Some(r), Some(p)) => println!("remote {}: last push {} at {}{}", r.url, if p.ok { "went through" } else { "failed" }, p.at, p.error.as_deref().map(|e| format!(" — {}", printable(e))).unwrap_or_default()),
                }
            }
        }
        Cmd::Init => {
            b.init()?;
            if json {
                println!("{}", json!({ "initialised": s.repo, "ledger": b.ledger.path() }));
            } else {
                println!("initialised {} (ledger: {})", s.repo.display(), b.ledger.path().display());
            }
        }
        Cmd::Backups => println!("{}", serde_json::to_string(&b.backups())?),
        Cmd::BackupKey { name, key_file, approved_by } => {
            let key = plain_file(&key_file, torq_broker::backup::KEY_MAX as u64 + 1, "the key")?;
            let e = b.set_backup_key(&name, key.strip_suffix('\n').unwrap_or(&key), &approved_by)?;
            if json {
                return print_entry(&e);
            }
            println!("{} (ledger #{})", printable(&e.body.reason), e.body.seq);
        }
        Cmd::Secrets => println!("{}", serde_json::to_string(&b.kept_secrets())?),
        // Always JSON, as show is: the value for the daemon to put in one request, and nothing else.
        Cmd::SecretUse { name, user, host, client_port, server_port, session, grant, ssh, reason, waiting } => {
            no_core()?;
            use torq_broker::secrets::{Owner, Use};
            // Who: the kernel's answer for the loopback connection, or the grant of the agent socket it came through
            // (itself read from the kernel when that socket was asked for).
            let (actor, session) = match (grant, client_port, server_port) {
                (Some(g), None, None) => {
                    let g = b.grant(&g)?;
                    (g.actor, g.session)
                }
                (None, Some(c), Some(s)) => (connected(c, s)?.0, session),
                _ => anyhow::bail!("refused: a use names its connection (--client-port and --server-port) or its grant"),
            };
            let u = Use { owner: Owner::of(user.as_deref())?, name, host, actor, session, ssh };
            let g = match waiting {
                Some(n) => b.resume_use(&u, n)?,
                None => b.begin_use(&u, reason.as_deref().unwrap_or_default())?,
            };
            // A use that waits for its person says so, with its number: the daemon asks again about it.
            let g = match g {
                torq_broker::secrets::Used::Granted(g) => g,
                torq_broker::secrets::Used::Waiting(n) => {
                    println!("{}", json!({ "waiting": n }));
                    return Ok(());
                }
            };
            println!("{}", json!({ "value": g.value, "header": g.header, "prefix": g.prefix, "known": g.known, "actor": u.actor }));
        }
        // Always JSON, as secret-use is: the value for the model proxy, which alone may ask (the socket's gate), and nothing else.
        Cmd::SecretModelKey { agent, provider } => {
            no_core()?;
            let provider = torq_wire::secrets::Provider::from_word(&provider).with_context(|| format!("refused: {provider:?} is not a model's service TorqOS keeps a key for"))?;
            println!("{}", serde_json::to_string(&b.model_key(&agent, provider)?)?);
        }
        Cmd::SecretAgent { client_port, server_port, session } => {
            let (actor, uid) = connected(client_port, server_port)?;
            let grant = b.grant_agent(&actor, uid, session.as_deref())?;
            println!("{}", json!({ "grant": grant, "actor": actor, "uid": uid, "keys": b.ssh_keys_for(&actor) }));
        }
        Cmd::SecretSet { name, user, value_file, approved_by } => {
            no_core()?;
            let owner = torq_broker::secrets::Owner::of(user.as_deref())?;
            let value = plain_file(&value_file, torq_broker::secrets::VALUE_MAX as u64 + 1, "the value")?;
            let e = b.set_secret(&owner, &name, value.strip_suffix('\n').unwrap_or(&value), &approved_by)?;
            if json {
                return print_entry(&e);
            }
            println!("{} (ledger #{})", printable(&e.body.reason), e.body.seq);
        }
        Cmd::SecretDelete { name, user, approved_by } => {
            let e = b.delete_secret(&torq_broker::secrets::Owner::of(user.as_deref())?, &name, &approved_by)?;
            if json {
                return print_entry(&e);
            }
            println!("{} (ledger #{})", printable(&e.body.reason), e.body.seq);
        }
        // Always JSON: a value is printed for a program to hand on, never mixed with words.
        Cmd::SecretShow { name, user, approved_by } => {
            no_core()?;
            let (e, value) = b.show_secret(&torq_broker::secrets::Owner::of(user.as_deref())?, &name, &approved_by)?;
            println!("{}", json!({ "seq": e.body.seq, "value": value }));
        }
        Cmd::BackupRestore { name, snapshot, path, approved_by } => println!("{}", serde_json::to_string(&b.restore_backup(&name, snapshot.as_deref(), &path, &approved_by)?)?),
        Cmd::Password { user, hash_file, approved_by } => {
            // (A file, as a diff is passed: the caller's standard input is sudo's, for its own password.)
            let hash = plain_file(&hash_file, 1024, "the hash")?;
            let e = b.set_password(&user, hash.trim_end(), &approved_by)?;
            if json {
                return print_entry(&e);
            }
            println!("{} (ledger #{})", printable(&e.body.reason), e.body.seq);
        }
        Cmd::Setup => {
            let e = b.set_up()?;
            if json {
                return print_entry(&e);
            }
            println!("set up: change #{} (commit {})", e.body.seq, e.body.data["commit"].as_str().unwrap_or_default());
        }
        Cmd::Propose { diff, reason, actor, tainted, base, session, limited } => {
            // A person's proposal is no agent's, whatever it says (the socket adds --agent only with --actor agent).
            if actor == Actor::User && cli.agent.is_some() {
                anyhow::bail!("refused: --agent goes with --actor agent");
            }
            if limited {
                b.person_may_propose()?;
            }
            let e = b.propose_in(base.as_deref(), &diff, &reason, actor, tainted, session.as_deref())?;
            if json {
                return print_entry(&e);
            }
            println!("proposal #{} · tier: {} · actor: {}{}", e.body.seq, e.body.tier, e.body.actor,
                if e.body.tainted { " · TAINTED" } else { "" });
            // (Names as the proposal wrote them: escaped as everything shown is, audit of 2026-11-01, L1.)
            println!("files: {}", printable(&e.body.data["files"].to_string()));
            println!("\n{}", printable_text(&b.proposal_text(&e, "diff").unwrap_or_default()));
            println!("approve with: torq-broker apply {} --approved-by <name>", e.body.seq);
        }
        Cmd::SessionStart => {
            let r = torq_broker::session::start(&b)?;
            println!("{}", json!({ "session": r.id }));
        }
        Cmd::SessionTaint { id, source } => println!("{}", serde_json::to_string(&torq_broker::session::taint(&b, &id, &source)?)?),
        Cmd::SessionShow { id } => match torq_broker::session::read(&b, &id)? {
            Some(r) => println!("{}", serde_json::to_string(&r)?),
            None => anyhow::bail!("no such session"),
        },
        Cmd::SecretGrant { name, user, minutes, replace, approved_by } => {
            use torq_broker::session::{grant_secret, Covers};
            // A person's own secret is the approver's own, and no one else's: whose, the socket says from the kernel.
            if user.as_deref().is_some_and(|u| u != approved_by) {
                anyhow::bail!("refused: a grant is of one's own secrets, or the system's: not another person's");
            }
            let e = grant_secret(&b, &approved_by, Covers { name, system: user.is_none() }, minutes, replace)?;
            if json {
                return print_entry(&e);
            }
            println!("{} (ledger #{}): until {}", printable(&e.body.reason), e.body.seq, e.body.data["until"].as_str().unwrap_or("?"));
        }
        Cmd::SecretRevoke { name, user, approved_by } => {
            // A person's own secret is the approver's own, as a grant of one is: whose, the socket says from the kernel.
            if user.as_deref().is_some_and(|u| u != approved_by) {
                anyhow::bail!("refused: a grant is ended by the person who gave it: not another person's");
            }
            let ended = torq_broker::session::revoke_secrets(&b, &approved_by, &which_grants(name, user.is_some()))?;
            if json {
                println!("{}", json!({ "revoked": ended }));
                return Ok(());
            }
            for e in &ended {
                println!("{} (ledger #{})", printable(&e.body.reason), e.body.seq);
            }
            if ended.is_empty() {
                println!("{} has no such grant to revoke", printable(&approved_by));
            }
        }
        Cmd::SecretGrants => {
            println!("{}", json!({ "grants": torq_broker::session::active(&b.ledger.read_all()?) }));
        }
        Cmd::SecretWaiting { approved_by } => println!("{}", json!({ "waiting": b.waiting_asks(&approved_by)? })),
        Cmd::SecretAnswer { n, approved, rest, place, approved_by } => {
            let e = b.answer_ask(n, &approved_by, approved, rest, &place)?;
            if json {
                return print_entry(&e);
            }
            println!("{} (ledger #{})", printable(&e.body.reason), e.body.seq);
        }
        Cmd::Show { seq } => {
            let mut e = b.ledger.get(seq)?;
            // A proposal's diff and what it does, from beside the ledger, as if they were in it: what a
            // person reads is what was proposed (N19).
            if e.body.kind == "proposal" {
                for what in ["diff", "effect"] {
                    if let Ok(t) = b.proposal_text(&e, what) {
                        e.body.data[what] = t.into();
                    }
                }
            }
            if json {
                return print_entry(&e);
            }
            println!("{}", printable_text(&serde_json::to_string_pretty(&e)?));
            if let Some(c) = e.body.data.get("commit").and_then(|c| c.as_str()) {
                println!("\n{}", printable_text(&b.repo.show(c)?));
            }
        }
        Cmd::Apply { seq, approved_by, confirm_tainted, confirm, ask } => {
            let e = match (ask, confirm) {
                (true, _) => b.apply_ask(seq, &approved_by, confirm_tainted, confirm, &mut ask_on_stdio)?,
                (false, Some(minutes)) => b.apply_confirmed(seq, &approved_by, confirm_tainted, minutes)?,
                (false, None) => b.apply(seq, &approved_by, confirm_tainted)?,
            };
            if json {
                return print_entry(&e);
            }
            if e.body.kind == "declined" {
                println!("not applied: proposal #{seq} is declined (ledger #{})", e.body.seq);
                return Ok(());
            }
            println!("applied #{} as commit {} (ledger #{})", seq, e.body.data["commit"], e.body.seq);
            if let Some(deadline) = e.body.data["confirm"]["deadline"].as_str() {
                println!("rolls back at {deadline} unless confirmed: torq-broker confirm --approved-by <name>");
            } else {
                println!("undo with: torq-broker revert {} --approved-by <name>", e.body.seq);
            }
        }
        Cmd::Confirm { approved_by } => {
            let e = b.confirm(&approved_by)?;
            if json {
                return print_entry(&e);
            }
            println!("confirmed #{} (ledger #{}): it is now the boot default", e.body.data["applied"], e.body.seq);
        }
        Cmd::ExpireConfirm { seq, reboot } => match (b.expire_confirm(seq, reboot)?, json) {
            (e, true) => println!("{}", json!({ "rolled_back": e })),
            (Some(e), false) => println!("{} (ledger #{})", e.body.reason, e.body.seq),
            (None, false) => println!("nothing is waiting for confirmation"),
        },
        Cmd::Schedule { seq, at, approved_by } => {
            let e = sched.schedule(seq, &approved_by, &at)?;
            if json {
                return print_entry(&e);
            }
            println!("proposal #{seq} is scheduled for {} (ledger #{}): torq-broker cancel-scheduled {} cancels it", e.body.data["at"].as_str().unwrap_or("?"), e.body.seq, e.body.seq);
        }
        Cmd::RunScheduled { timer } => match (sched.run(timer)?, json) {
            (e, true) => println!("{}", json!({ "ran": e })),
            (Some(e), false) => println!("{} (ledger #{})", printable(&e.body.reason), e.body.seq),
            (None, false) => println!("nothing is scheduled by that id"),
        },
        Cmd::CancelScheduled { seq, approved_by } => {
            let e = sched.cancel(seq, &approved_by)?;
            if json {
                return print_entry(&e);
            }
            println!("{} (ledger #{})", printable(&e.body.reason), e.body.seq);
        }
        Cmd::Decline { seq, approved_by } => {
            let e = sched.decline(seq, &approved_by)?;
            if json {
                return print_entry(&e);
            }
            println!("{} (ledger #{}): it is never applied", printable(&e.body.reason), e.body.seq);
        }
        Cmd::Scheduled => println!("{}", json!({ "scheduled": sched.scheduled()? })),
        Cmd::ResumeScheduled => {
            for e in sched.resume()? {
                println!("{} (ledger #{})", printable(&e.body.reason), e.body.seq);
            }
        }
        Cmd::Revert { seq, approved_by } => {
            let e = b.revert(seq, &approved_by)?;
            if json {
                return print_entry(&e);
            }
            println!("reverted #{} as commit {} (ledger #{})", seq, e.body.data["commit"], e.body.seq);
        }
        Cmd::Reconcile { approved_by } => match (b.reconcile(&approved_by)?, json) {
            (e, true) => println!("{}", json!({ "reconciled": e })),
            (Some(e), false) => println!("{} (ledger #{})", e.body.reason, e.body.seq),
            (None, false) => println!("nothing to reconcile"),
        },
        Cmd::Repair { approved_by } => {
            let e = b.repair(&approved_by)?;
            if json {
                return print_entry(&e);
            }
            println!("{} (ledger #{})", printable(&e.body.reason), e.body.seq);
        }
        Cmd::Log { brief } => {
            for mut e in b.ledger.read_all()? {
                if brief {
                    if let Some(d) = e.body.data.as_object_mut() {
                        d.remove("diff");
                    }
                }
                if json {
                    print_entry(&e)?;
                } else {
                    // Ledger text comes from whoever proposed: never let it drive the terminal.
                    println!(
                        "#{:<4} {} {:<12} {:<9} {:<6}{} {}",
                        e.body.seq, printable(&e.body.ts), printable(&e.body.kind), printable(&e.body.tier), printable(&e.body.actor),
                        if e.body.tainted { " ⚠" } else { "" }, printable(&e.body.reason)
                    );
                }
            }
        }
        Cmd::Verify => {
            let n = b.ledger.verify()?;
            if json {
                println!("{}", json!({ "entries": n }));
            } else {
                println!("ledger OK: {n} entries, chain intact");
            }
        }
        Cmd::Status => {
            let s = b.status()?;
            let problems = s.problems();
            if json && s.busy.is_some() {
                // Mid-operation, pending.json exists and the tree may be half-applied: reporting
                // `interrupted` or `dirty` now would describe a running change as a broken one.
                println!("{}", json!({ "ok": false, "busy": s.busy, "problems": [] }));
                std::process::exit(BUSY);
            }
            if json {
                println!(
                    "{}",
                    json!({
                        "ok": problems.is_empty() && s.busy.is_none(),
                        "busy": s.busy,
                        "problems": problems,
                        "ledger_entries": s.ledger.as_ref().ok(),
                        "ledger_error": s.ledger.as_ref().err(),
                        "head": s.head,
                        "ledgered_commit": s.ledgered_commit,
                        "running_system": s.running_system,
                        "next_boot": s.next_boot,
                        "ledgered_system": s.ledgered_system,
                        "checked_running_system": s.ledgered_system.is_some(),
                        "earlier": s.earlier,
                        "dirty": s.dirty,
                        "interrupted": s.interrupted,
                        "unrestored": s.unrestored,
                        "pending_confirm": s.pending_confirm,
                        "disagreements": s.disagreements,
                        "torn": s.torn,
                        "store_modified": s.store_modified,
                        "remote_alarm": s.remote_alarm.as_ref().map(|a| json!({ "at": a.at, "why": a.why })),
                    })
                );
                std::process::exit(if s.busy.is_some() { BUSY } else if problems.is_empty() { OK } else { REFUSED });
            }
            if let Some(who) = &s.busy {
                println!("a broker operation is running ({who}); not checked — try again when it is done");
                std::process::exit(BUSY); // EX_TEMPFAIL: "busy" without parsing the text
            }
            let or = |v: &Option<String>, none: &str| v.clone().unwrap_or_else(|| none.to_string());
            println!("ledger          {}", match &s.ledger { Ok(n) => format!("OK, {n} entries"), Err(e) => e.clone() });
            println!("config repo     {}  (ledgered: {})", or(&s.head, "?"), or(&s.ledgered_commit, "none"));
            println!(
                "running system  {}  (ledgered: {})",
                or(&s.running_system, "?"),
                or(&s.ledgered_system, "not recorded yet: from the next change on")
            );
            if let Some(n) = s.earlier {
                println!(
                    "note            running an earlier ledgered system (#{n}'s), not the latest: started from an older \
                     boot entry, say"
                );
            }
            if let Some(pc) = &s.pending_confirm {
                println!(
                    "waiting         change #{} (commit confirmed) rolls back at {} unless confirmed; \
                     the next boot starts the system before it",
                    pc.applied, pc.deadline
                );
            }
            if problems.is_empty() && s.ledgered_system.is_none() {
                println!("OK as far as recorded: the running system cannot be checked until a change records it");
            } else if problems.is_empty() {
                println!("OK: the machine is as the ledger says");
            } else {
                for p in &problems {
                    println!("PROBLEM: {p}");
                }
                std::process::exit(REFUSED);
            }
        }
    }
    Ok(())
}

/// A small file a secret came in (a hash, a backup's key): a plain file, never followed through a link
/// (it is opened as root), at most `max` bytes of it.
fn plain_file(path: &Path, max: u64, what: &str) -> Result<String> {
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new().read(true).custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32).open(path).with_context(|| format!("reading {what} (a plain file, not a link)"))?;
    if !f.metadata()?.is_file() {
        anyhow::bail!("{what} is not in a plain file");
    }
    let mut s = String::new();
    std::io::Read::read_to_string(&mut std::io::Read::take(f, max), &mut s)?;
    Ok(s)
}

// Ledger text and proposed diffs are written by whoever proposed, the agent included, and must not
// be able to make one thing look like another on a terminal (escape sequences, carriage returns,
// bidi overrides — "Trojan Source" — invisible characters). Show those as visible escapes: which
// characters is torq-wire's one table, the CLI's `history::clean` too.
use torq_wire::clean::hidden;

/// One line: every hidden character escaped, newlines included.
fn printable(s: &str) -> String {
    s.chars().map(|c| if hidden(c) { c.escape_unicode().to_string() } else { c.to_string() }).collect()
}

/// Multi-line text (diffs, `git show`): keeps newlines and tabs, escapes every other hidden character.
fn printable_text(s: &str) -> String {
    s.chars()
        .map(|c| if hidden(c) && c != '\n' && c != '\t' { c.escape_unicode().to_string() } else { c.to_string() })
        .collect()
}

/// Pushes to the remote when dropped: after a command that writes the ledger, however it ended.
/// The broker, and how long its ledger was: a command that wrote nothing has nothing to send (a
/// refused proposal, over and over, was a way to keep the network and the lock busy: the audit of M3, M1).
struct PushAfter<'a>(&'a Broker, usize);

impl Drop for PushAfter<'_> {
    fn drop(&mut self) {
        if self.0.ledger.read_all().map_or(true, |l| l.len() != self.1) {
            let _ = self.0.sync_remote();
        }
    }
}

/// While it holds a secret's value (ADR-052), the broker leaves no core: not dumpable, so nothing of its memory
/// is written or read out, and no core for what it runs either (systemd-creds), whose limit it inherits —
/// systemd-coredump keeps nothing of a process whose limit is 0.
fn no_core() -> Result<()> {
    use rustix::process::{set_dumpable_behavior, setrlimit, DumpableBehavior, Resource, Rlimit};
    set_dumpable_behavior(DumpableBehavior::NotDumpable).context("protecting the value")?;
    setrlimit(Resource::Core, Rlimit { current: Some(0), maximum: Some(0) }).context("protecting the value")?;
    Ok(())
}

/// Who holds the client end of the loopback connection from `client` to the secrets daemon at `server`, by the
/// kernel's own word (ADR-052): that account and its uid. Both ends are asked for: the other must be the daemon's.
/// Each is the one socket with exactly those two ends, 127.0.0.1 at both (`torq_wire::peer`, as the model proxy
/// names its caller: one question of the kernel, whatever else is open). The daemon is not taken at its word for
/// who asks: even a daemon that lied could use a secret only for someone connected to it.
fn connected(client: u16, server: u16) -> Result<(String, u32)> {
    use torq_wire::peer::uid_of_loopback;
    use torq_wire::secrets::{DAEMON, PORT};
    if server != PORT {
        anyhow::bail!("refused: a use is of a connection to the secrets daemon's port ({PORT})");
    }
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let (passwd, group) = (read("/etc/passwd"), read("/etc/group"));
    // Only the account's name is wanted: whom an agent serves is not read here (no agent map is passed).
    let account = |uid: u32| torq_broker::socket::caller(uid, &passwd, &group, &Default::default()).map(|c| c.name);
    let asked = |local: u16, remote: u16| uid_of_loopback(local, remote).context("asking the kernel who holds the connection");
    let daemon = asked(server, client)?.map(account).transpose()?;
    if daemon.as_deref() != Some(DAEMON) {
        anyhow::bail!("refused: no connection from 127.0.0.1:{client} to the secrets daemon");
    }
    let uid = asked(client, server)?.context("refused: the connection has gone")?;
    Ok((account(uid)?, uid))
}

/// Which grants `secret-revoke` ends: one secret's (`own`: the approver's own of that name, else the system's, as
/// `secret-grant` reads the same words), or with no name, every one.
fn which_grants(name: Option<String>, own: bool) -> torq_broker::session::Ending {
    use torq_broker::session::Ending;
    match name {
        Some(name) => Ending::Secret { name, system: !own },
        None => Ending::Everything,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use torq_broker::session::Ending;

    /// `secret-revoke` reads whose secret as `secret-grant` does, and takes no line that could mean two things.
    /// `secret-grant` is of one named secret for minutes: the kinds that went (all secrets, "this session", the
    /// word for holding under untrusted text) are no arguments any more.
    #[test]
    fn secret_revoke_names_one_thing_and_a_grant_is_one_secret_for_minutes() {
        let read = |args: &[&str]| {
            let m = command_line().try_get_matches_from(["torq-broker", "secret-revoke"].iter().chain(args).chain(&["--approved-by", "dev"])).map_err(|e| e.kind())?;
            let (_, sub) = m.subcommand().expect("a command");
            Ok::<_, clap::error::ErrorKind>(which_grants(sub.get_one::<String>("name").cloned(), sub.get_one::<String>("user").is_some()))
        };
        assert_eq!(read(&[]), Ok(Ending::Everything));
        assert_eq!(read(&["--name", "gh"]), Ok(Ending::Secret { name: "gh".into(), system: true }));
        assert_eq!(read(&["--name", "gh", "--user", "dev"]), Ok(Ending::Secret { name: "gh".into(), system: false }));
        for no in [&["--all"][..], &["--user", "dev"]] {
            assert!(read(no).is_err(), "{no:?}");
        }
        let grant = |args: &[&str]| command_line().try_get_matches_from(["torq-broker", "secret-grant"].iter().chain(args).chain(&["--approved-by", "dev"])).is_ok();
        assert!(grant(&["--name", "gh", "--minutes", "60"]) && grant(&["--name", "gh", "--user", "dev", "--minutes", "60", "--replace"]));
        for no in [&["--all", "--minutes", "60"][..], &["--name", "gh", "--session"], &["--name", "gh", "--minutes", "60", "--tainted-too"], &["--name", "gh"], &["--minutes", "60"]] {
            assert!(!grant(no), "{no:?}");
        }
    }
}
