//! The broker on a socket (ADR-040): who is asking is the kernel's answer, never the caller's.
//!
//! `torq-broker.socket` hands each connection to `torq-broker serve` (systemd, `Accept=yes`): the
//! connection is its standard input and output. The caller's uid comes from `SO_PEERCRED`; what it
//! asks for is one JSON line (`Request`); what it may do is decided here (`gate`), by that uid and
//! the change's tier; a system change asks the caller's password, checked through PAM. Then the
//! broker runs as it always has — as root, the request's arguments plus the identity this module
//! decided — and its output comes back as `Frame` lines, its exit code last.

use crate::policy::{self, Tier};
use anyhow::{bail, Context, Result};
// The socket's words, shared with its callers (ADR-044).
pub use torq_wire::socket::{Frame, Request, NEED_PASSWORD, SOCKET};

/// What every agent account's name begins with: `torq-agent-<person>` (ADR-051 3). A name is not
/// what makes an account an agent — the broker's map is (`caller`) — but no agent is named otherwise.
pub const AGENT_PREFIX: &str = "torq-agent-";
/// What the account a person's projects' VMs run as is named: `torq-project-<person>` (ADR-062, amended 2026-12-18;
/// modules/agent-guest.nix). It asks the broker nothing (`gate`): what runs as it is a hypervisor and its shares, and
/// what could ever speak through it is a project's code.
pub const PROJECT_PREFIX: &str = "torq-project-";
/// The PAM service a system change's password is checked against (modules/broker.nix).
pub const PAM_SERVICE: &str = "torq-approve";
/// The group whose members may approve a system change (with their password).
pub const ADMINS: &str = "wheel";
/// A request is a line, and no line is longer than this (a large diff, with room).
pub const MAX_REQUEST: u64 = 8 << 20;
/// The uids NixOS gives normal accounts (people): `isNormalUser` starts at 1000; Nix's build users
/// start at 30001, and are not people.
pub const PEOPLE_UIDS: std::ops::Range<u32> = 1000..30000;
/// Where faillock counts a password's failures: root's alone (modules/broker.nix), so that a program
/// running as the person cannot reset its own count between guesses.
pub const FAILLOCK_DIR: &str = "/run/torq/faillock";
/// How long a caller has to send its request, and to take each piece of the reply, in seconds.
pub const TIMEOUT_SECONDS: u64 = 10;


/// The account at the other end of the socket, as the kernel and the machine's own files say.
#[derive(Debug, Clone, PartialEq)]
pub struct Caller {
    pub uid: u32,
    pub name: String,
    /// The person this account is the agent of: it is in the broker's map of agents
    /// (/etc/torq/broker.json, `torq.agent.people`) and is not a person's uid. None: not an agent.
    pub agent_for: Option<String>,
    pub admin: bool,
    /// A normal account (NixOS gives people uids from 1000): not a service's, which proposes nothing.
    pub person: bool,
}

/// What a command needs from its caller.
#[derive(Debug, PartialEq)]
pub enum Gate {
    Open,
    Password,
    Refused(String),
}

/// The change a command acts on: its tier and the files it touches (a proposal's, for `apply`; an
/// applied change's, for `revert`).
#[derive(Debug)]
pub struct Change {
    pub tier: Tier,
    pub files: Vec<String>,
    /// Whether it newly makes a secret of a person's own `without-asking` (a proposal's `standing`): theirs to
    /// do, with their password.
    pub standing: bool,
    /// Whether it is an agent's proposal (`read_first`): applied only with its person's password (ADR-071).
    pub agent: bool,
}

/// Flags no caller may send: the broker's settings (they are /etc/torq/broker.json's), who is
/// asking and who approves (the kernel's), and files (they come in the request).
const NOT_FROM_CALLERS: &[&str] = &[
    "--repo", "--state-dir", "--rebuild-cmd", "--build-cmd", "--activate-cmd", "--boot-cmd", "--schedule-cmd",
    "--commit-at-cmd", "--commit-at-cancel-cmd", "--check-cmd", "--evaluate-cmd", "--current-system", "--system-profile", "--actor", "--agent", "--approved-by", "--diff", "--hash-file", "--key-file", "--value-file",
];

/// Refuse arguments that name the caller, a file, or the broker's settings.
pub fn check_args(args: &[String]) -> Result<()> {
    for a in args {
        let flag = a.split_once('=').map_or(a.as_str(), |(f, _)| f);
        if NOT_FROM_CALLERS.contains(&flag) {
            bail!("{flag} is not taken from a caller: who is asking is the kernel's answer, and a file comes in the request");
        }
    }
    Ok(())
}

/// The account with `uid`, from /etc/passwd's text; an admin if /etc/group's `wheel` lists it; an
/// agent if `agents` (the broker's map, agent account → person) names it and its uid is no person's —
/// a person's account is never an agent, whatever it is called.
pub fn caller(uid: u32, passwd: &str, group: &str, agents: &crate::agent::Limits) -> Result<Caller> {
    let name = passwd
        .lines()
        .filter_map(|l| {
            let mut f = l.split(':');
            let name = f.next()?;
            let id = f.nth(1)?.parse::<u32>().ok()?;
            (id == uid).then(|| name.to_string())
        })
        .next()
        .with_context(|| format!("no account has uid {uid}"))?;
    if !policy::user_name_ok(&name) {
        bail!("the account {name:?} is not one TorqOS acts for");
    }
    let admin = group.lines().any(|l| {
        let f: Vec<&str> = l.split(':').collect();
        f.len() == 4 && f[0] == ADMINS && f[3].split(',').any(|m| m == name)
    });
    let person = PEOPLE_UIDS.contains(&uid);
    let agent_for = if person { None } else { agents.serves(&name).map(String::from) };
    Ok(Caller { uid, agent_for, person, name, admin })
}

/// Read-only commands: open to every account (the ledger says what changed, never a secret: a
/// password's hash is kept outside it).
const OBSERVE: &[&str] = &["log", "verify", "status", "show", "remote", "snapshots", "backups", "scheduled", "session", "secrets", "secret-grants"];

/// What `cmd` needs from `who`: `change` is what it acts on (`apply`, `revert`), `user` whose
/// password it sets (`password`). An `apply --confirm` is `apply-confirmed`: while it waits, no
/// one else's change can be made, and only an administrator may hold the machine so.
pub fn gate(who: &Caller, cmd: &str, change: Option<&Change>, user: Option<&str>) -> Gate {
    let admins_only = || {
        if who.admin {
            Gate::Password
        } else {
            Gate::Refused(format!("{} is not an administrator of this machine: a system change needs one", who.name))
        }
    };
    // The account a person's projects' VMs run as is refused everything, before anything else is looked at (ADR-062,
    // amended 2026-12-18): held more strictly than an agent, which may propose and read the ledger. It proposes nothing,
    // approves nothing, uses and answers for no secret, and is shown nothing; whatever the broker's map says of it.
    // (A person is never named so: modules/agent.nix asserts it; one who were is a person, by their uid.)
    if !who.person && who.name.starts_with(PROJECT_PREFIX) {
        return Gate::Refused(format!("{} is the account of a person's projects' VMs: it asks the broker nothing", who.name));
    }
    // A model's key is the model proxy's to ask, and it asks nothing else (ADR-059): the proxy adds the key to the
    // requests of the agent the kernel named to it, so its word for which agent adds no trust it does not have.
    if who.name == torq_wire::secrets::MODEL_PROXY && !who.person {
        return if cmd == "secret-model-key" { Gate::Open } else { Gate::Refused("the model proxy asks for a model's key, and nothing else".into()) };
    }
    if cmd == "secret-model-key" {
        return Gate::Refused("a model's key is asked by the model proxy alone".into());
    }
    // A use of a secret is the secrets daemon's to ask, and it asks nothing else (ADR-052): who the use is for,
    // the broker reads from the kernel itself.
    if who.name == torq_wire::secrets::DAEMON {
        return if matches!(cmd, "secret-use" | "secret-agent") { Gate::Open } else { Gate::Refused("the secrets daemon asks for uses of secrets, and nothing else".into()) };
    }
    if matches!(cmd, "secret-use" | "secret-agent") {
        return Gate::Refused("a use of a secret is asked by the secrets daemon, for the one connected to it".into());
    }
    if OBSERVE.contains(&cmd) {
        return Gate::Open;
    }
    if who.agent_for.is_some() {
        // It proposes, and keeps the broker told of what its sessions read (session.rs).
        return if matches!(cmd, "propose" | "session-start" | "session-taint") {
            Gate::Open
        } else {
            Gate::Refused("the agent proposes; a person applies".into())
        };
    }
    // A service's account (nobody, a daemon's) proposes nothing: the ledger is people's, and the
    // agent's, and every proposal stays in it for good.
    if !who.person {
        return Gate::Refused(format!("{} is not a person's account: only people, and the agent, propose changes", who.name));
    }
    // A person's secrets' rules and projects are theirs alone (ADR-052, ADR-062): an administrator's password applies, schedules or
    // undoes no change to anyone else's. What the agent may do with a secret is its owner's to say.
    if let (Some(c), "apply" | "apply-confirmed" | "revert" | "schedule") = (change, cmd) {
        if let Some((f, what)) = c.files.iter().find_map(|f| policy::personal(f).filter(|(owner, _)| *owner != who.name).map(|(_, what)| (f, what))) {
            return Gate::Refused(format!("{f}: a person's {what} are theirs alone to change"));
        }
    }
    match cmd {
        "propose" => Gate::Open,
        // A session is the agent's: its record is its reports, and no one else's.
        "session-start" | "session-taint" => Gate::Refused("a session is the agent's: a person's reads are their own".into()),
        // Leave for their agent to use a secret without asking (ADR-051 and ADR-052 4, amended 2026-11-13): theirs
        // alone to give, with their password, so that no program running as them gives it quietly; ended at any time.
        "secret-grant" => Gate::Password,
        "secret-revoke" => Gate::Open,
        // The uses that wait for their answer: each person their own (`with_identity` says whose).
        "secret-waiting" => Gate::Open,
        // An answer to a waiting use: the person its agent serves (`user`: the waiting use's own word for whom),
        // and no one else. Not an administrator: their password is no answer for someone else's agent.
        "secret-approve" | "secret-deny" if user == Some(who.name.as_str()) => Gate::Open,
        // One refusal for a use that is someone else's and for one that does not wait (answered, or its wait ran
        // out): told apart, they would say to anyone which numbers wait for other people.
        "secret-approve" | "secret-deny" => Gate::Refused("no use with that number waits for your answer: it was answered already, its wait ran out, or it is someone else's agent's (`show system secrets waiting` lists yours)".into()),
        // A person's, not everyone's: it goes to the network, as root (the review of pull).
        "fetch-incoming" => Gate::Open,
        "apply-confirmed" => match change {
            Some(c) if c.tier == Tier::Forbidden => Gate::Refused("that change touches what no one may change".into()),
            Some(_) => admins_only(),
            None => Gate::Refused("no such change".into()),
        },
        // A commit at is approved now, as an apply is: the same person, the same password.
        "apply" | "revert" | "schedule" => match change {
            None => Gate::Refused("no such change".into()),
            Some(c) if c.tier == Tier::Forbidden => Gate::Refused("that change touches what no one may change".into()),
            // A person's own settings are theirs: no password (KNOWN-GAPS 6a — someone else's are not).
            // But for making a secret of theirs `without-asking`: it outlives the moment, as a grant does, and
            // no program running as them says it quietly.
            Some(c) if theirs(&who.name, c) && c.standing => Gate::Password,
            Some(c) if theirs(&who.name, c) => Gate::Open,
            Some(_) => admins_only(),
        },
        // Their own password: the current one first, as passwd asks.
        "password" if user == Some(who.name.as_str()) => Gate::Password,
        // Declining a waiting proposal (ADR-051, amended): the person whose own folder it wholly is, or
        // whose agent proposed it (`user`: the ledger's word for whom that agent serves), as their own
        // apply is — no password; anyone else's, an administrator's, with their password.
        "decline" => match change {
            None => Gate::Refused("that is not a proposal: only a waiting proposal is declined".into()),
            Some(c) if theirs(&who.name, c) || user == Some(who.name.as_str()) => Gate::Open,
            Some(_) => admins_only(),
        },
        // A commit at, by the one who approved it (`user`: theirs); anyone else's, an administrator's.
        "cancel-scheduled" if user == Some(who.name.as_str()) => Gate::Open,
        "cancel-scheduled" => admins_only(),
        // A secret's value (ADR-052): a person's own is theirs, as their own settings are; reading it back
        // takes their password, so no program of their session reads it unseen. No one else sets or reads
        // it, an administrator included, who may only delete it. The system's are an administrator's.
        "secret-set" | "secret-delete" if user == Some(who.name.as_str()) => Gate::Open,
        "secret-show" if user == Some(who.name.as_str()) => Gate::Password,
        "secret-set" | "secret-show" if user.is_some() => Gate::Refused("a person's secret is theirs alone: no one else sets or reads it, an administrator included".into()),
        "secret-set" | "secret-delete" | "secret-show" => admins_only(),
        "password" | "confirm" | "reconcile" | "repair" | "remote-key" | "remote-clear" | "restore-data" | "ledger-acknowledge" | "snapshot-take" | "snapshot-delete" | "backup-key" | "backup-restore" => admins_only(),
        other => Gate::Refused(format!("`{other}` is not run over the socket (it is the machine's own, as root)")),
    }
}

/// What an administrator does to the machine's configuration and its state, which `torq.adminsNeedPassword false`
/// lets them do without their password (ADR-071), as sudo's `wheelNeedsPassword`. Never what shows or gives a secret,
/// a key or a password (`secret-*`, `backup-key`, `remote-key`, `password`, `restore-data`), and never an agent's
/// proposal applied: a person reads it and says yes with their password, whatever this machine's setting says.
const WITHOUT_PASSWORD: &[&str] = &["apply", "apply-confirmed", "revert", "schedule", "confirm", "decline", "cancel-scheduled", "repair", "reconcile"];

/// `gate`'s answer, where the machine's administrators need no password (`need` false): a password `gate` asks of an
/// administrator for a change to the machine is not asked. Everything else stays as `gate` said.
pub fn without_password(g: Gate, who: &Caller, cmd: &str, change: Option<&Change>, need: bool) -> Gate {
    let agents = change.is_some_and(|c| c.agent && matches!(cmd, "apply" | "apply-confirmed" | "schedule"));
    let standing = change.is_some_and(|c| c.standing);
    match g {
        Gate::Password if !need && who.admin && who.person && who.agent_for.is_none() && WITHOUT_PASSWORD.contains(&cmd) && !agents && !standing => Gate::Open,
        g => g,
    }
}

/// Whether `gate` let `cmd` through as the caller's own change, with no password: then the broker is told
/// (`--own-settings`) not to finish an operation cut short in their name (KNOWN-GAPS 6zf). `gate`'s own answer,
/// before `without_password`: an administrator let through by `torq.adminsNeedPassword false` may reconcile.
pub fn own_settings(gate: &Gate, cmd: &str) -> bool {
    matches!(gate, Gate::Open) && matches!(cmd, "apply" | "revert")
}

/// Whether change `c` is wholly within `name`'s own folder of the configuration: theirs to make.
pub fn theirs(name: &str, c: &Change) -> bool {
    c.tier <= Tier::User && !c.files.is_empty() && c.files.iter().all(|f| own(name, f))
}

/// The account named `name`, as `caller` reads it for its uid.
pub fn account(name: &str, passwd: &str, group: &str, agents: &crate::agent::Limits) -> Result<Caller> {
    let uid = passwd
        .lines()
        .find_map(|l| {
            let mut f = l.split(':');
            (f.next()? == name).then(|| f.nth(1)?.parse::<u32>().ok()).flatten()
        })
        .with_context(|| format!("no account is named {name:?}"))?;
    let c = caller(uid, passwd, group, agents)?;
    if c.name != name {
        bail!("{name:?} shares its uid with {:?}: not one account", c.name);
    }
    Ok(c)
}

/// Whether `file` is in `name`'s own folder of the configuration.
fn own(name: &str, file: &str) -> bool {
    policy::is_user_data(file) && file.strip_prefix("users/").and_then(|r| r.split_once('/')).is_some_and(|(n, _)| n == name)
}

/// The arguments the broker runs with: the caller's, then who it is, as this module decided.
/// `diff`, `hash` and `key` are the private files the request's own came to.
pub fn with_identity(args: &[String], cmd: &str, who: &Caller, diff: Option<&str>, hash: Option<&str>, key: Option<&str>) -> Result<Vec<String>> {
    let mut a = args.to_vec();
    match cmd {
        "propose" => {
            // What the gate sees of a proposal is what it does on the commit it was judged on: without one,
            // a diff can be nothing at that commit and something at the next (the audit of M3, H1).
            if !args.iter().any(|x| x == "--base" || x.starts_with("--base=")) {
                bail!("a proposal needs --base, the commit it was prepared against");
            }
            match &who.agent_for {
                // Which agent: the broker judges its proposal by the person it serves (ADR-051 3).
                Some(_) => a.extend(["--actor".into(), "agent".into(), "--agent".into(), who.name.clone()]),
                // A person who is no administrator: their waiting proposals limited (KNOWN-GAPS 6zf).
                None if !who.admin => a.extend(["--actor".into(), "user".into(), "--waiting-limited".into()]),
                None => a.extend(["--actor".into(), "user".into()]),
            }
            a.extend(["--diff".into(), diff.context("a proposal needs its diff, in the request")?.into()]);
        }
        // A session is its agent account's own: no other agent starts, reports into or cites it.
        // (Anyone else's is refused by the gate: a session is an agent's.)
        "session-start" | "session-taint" if who.agent_for.is_some() => a.extend(["--agent".into(), who.name.clone()]),
        "password" => {
            a.extend(["--hash-file".into(), hash.context("a password needs its hash, in the request")?.into()]);
            a.extend(["--approved-by".into(), who.name.clone()]);
        }
        "backup-key" => {
            a.extend(["--key-file".into(), key.context("a backup's key comes in the request")?.into()]);
            a.extend(["--approved-by".into(), who.name.clone()]);
        }
        // A secret's value comes as a backup's key does: in the request's `key`.
        "secret-set" => {
            a.extend(["--value-file".into(), key.context("a secret's value comes in the request")?.into()]);
            a.extend(["--approved-by".into(), who.name.clone()]);
        }
        "secret-delete" | "secret-show" => a.extend(["--approved-by".into(), who.name.clone()]),
        "apply" | "revert" | "schedule" | "cancel-scheduled" | "decline" | "secret-grant" | "secret-revoke" | "secret-waiting" | "secret-approve" | "secret-deny" | "confirm" | "reconcile" | "repair" | "remote-clear" | "restore-data" | "ledger-acknowledge" | "snapshot-take" | "snapshot-delete" | "backup-restore" => a.extend(["--approved-by".into(), who.name.clone()]),
        _ => {}
    }
    Ok(a)
}

/// Check `name`'s password through PAM (`torq-approve`: pam_unix, with faillock counting the
/// failures), as the broker — root — can. Nothing is kept: the password goes when this returns.
pub fn password_ok(name: &str, password: &str) -> bool {
    use nonstick::items::Items;
    use nonstick::{AuthnFlags, ConversationAdapter, PamShared, Transaction, TransactionBuilder};
    use std::ffi::{OsStr, OsString};
    struct Answer<'a> {
        name: &'a str,
        password: &'a str,
    }
    impl ConversationAdapter for Answer<'_> {
        fn prompt(&self, _: impl AsRef<OsStr>) -> nonstick::Result<OsString> {
            Ok(self.name.into())
        }
        fn masked_prompt(&self, _: impl AsRef<OsStr>) -> nonstick::Result<OsString> {
            Ok(self.password.into())
        }
        fn error_msg(&self, _: impl AsRef<OsStr>) {}
        fn info_msg(&self, _: impl AsRef<OsStr>) {}
    }
    let Ok(mut t) = TransactionBuilder::new_with_service(PAM_SERVICE).username(name).build(Answer { name, password }.into_conversation()) else {
        return false;
    };
    // The account as PAM ended up with: a module may change it, and then it is not this person.
    t.authenticate(AuthnFlags::DISALLOW_NULL_AUTHTOK).is_ok()
        && t.account_management(AuthnFlags::DISALLOW_NULL_AUTHTOK).is_ok()
        && t.items().user().is_ok_and(|u| u.as_deref() == Some(OsStr::new(name)))
}

/// The polkit action a desktop's approval of a system change is (modules/desktop.nix; `auth_self`: the
/// caller's own password, asked by COSMIC's agent, every time).
pub const APPROVE_ACTION: &str = "org.torqos.approve";

/// A value of a logind record (`KEY=value` lines).
fn record<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
}

fn graphical(session: &str) -> bool {
    matches!(record(session, "TYPE"), Some("wayland" | "x11"))
}

/// Whether a process belongs to a person's graphical session (ADR-045 5): in the session itself, or among
/// the applications of a user manager whose person has one logged in. Anything else (a text console, SSH, a
/// system service) is as it was: its own record says so. `cgroup` is /proc/<pid>/cgroup, `session` reads
/// logind's record of a session, and `user` is logind's record of the caller's account.
pub fn on_the_desktop(cgroup: &str, session: impl Fn(&str) -> Option<String>, user: Option<&str>) -> bool {
    let Some(path) = cgroup.lines().find_map(|l| l.strip_prefix("0::")) else { return false };
    for part in path.split('/') {
        if let Some(id) = part.strip_prefix("session-").and_then(|s| s.strip_suffix(".scope")) {
            return session(id).is_some_and(|s| graphical(&s));
        }
        if part.starts_with("user@") && part.ends_with(".service") {
            return user.and_then(|u| record(u, "SESSIONS")).is_some_and(|ids| ids.split_whitespace().any(|id| session(id).is_some_and(|s| graphical(&s))));
        }
    }
    false
}

/// When a process started, from its /proc/<pid>/stat: with its pid and uid, what polkit names it by, so
/// that a pid used again is not taken for it. (After the name, which may hold anything: the last `)`.)
pub fn start_time(stat: &str) -> Option<u64> {
    stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:x:0:0::/root:/bin/sh\nviper:x:1000:100::/home/viper:/bin/zsh\nsam:x:1001:100::/home/sam:/bin/zsh\ntorq-agent-viper:x:990:990::/var/lib/torq-agent-viper:/run/current-system/sw/bin/nologin\ntorq-agent-sam:x:991:991::/var/lib/torq-agent-sam:/run/current-system/sw/bin/nologin\ntorq-agent-x:x:992:992::/var/empty:/run/current-system/sw/bin/nologin\ntorq-agent-pat:x:1002:100::/home/pat:/bin/zsh\nnobody:x:65534:65534::/var/empty:/run/current-system/sw/bin/nologin\nsshd:x:998:998::/var/empty:/run/current-system/sw/bin/nologin\ntorq-resident-viper:x:980:980::/var/empty:/run/current-system/sw/bin/nologin\ntorq-resident-dave:x:981:981::/var/empty:/run/current-system/sw/bin/nologin\ntorq-resident-pat:x:1003:100::/home/pat2:/bin/zsh\ntorq-resident-sam:x:982:982::/var/empty:/run/current-system/sw/bin/nologin\ntorq-secrets:x:989:989::/var/empty:/run/current-system/sw/bin/nologin\ntorq-model-proxy:x:988:988::/var/empty:/run/current-system/sw/bin/nologin\ntorq-project-viper:x:979:979::/var/empty:/run/current-system/sw/bin/nologin\ntorq-project-pat:x:1004:100::/home/pat3:/bin/zsh\n";
    /// The broker's map: viper's and sam's agents, and one (`torq-agent-pat`) that names a person's
    /// account — which is a person, never an agent.
    fn agents() -> crate::agent::Limits {
        let agents = [("torq-agent-viper", "viper"), ("torq-agent-sam", "sam"), ("torq-agent-pat", "pat")].iter().map(|(a, p)| (a.to_string(), p.to_string())).collect();
        crate::agent::Limits { agents, settings: vec![] }
    }
    const GROUP: &str = "root:x:0:\nwheel:x:1:viper\nusers:x:100:sam\n";

    fn who(uid: u32) -> Caller {
        caller(uid, PASSWD, GROUP, &agents()).unwrap()
    }
    fn change(tier: Tier, files: &[&str]) -> Change {
        Change { tier, files: files.iter().map(|f| f.to_string()).collect(), standing: false, agent: false }
    }

    #[test]
    fn the_caller_is_the_uid() {
        assert_eq!(who(1000), Caller { uid: 1000, name: "viper".into(), agent_for: None, admin: true, person: true });
        assert_eq!(who(1001), Caller { uid: 1001, name: "sam".into(), agent_for: None, admin: false, person: true });
        assert!(!who(65534).person && !who(998).person && !who(990).person);
        assert!(who(990).agent_for.as_deref() == Some("viper") && !who(990).admin);
        assert!(caller(4242, PASSWD, GROUP, &agents()).is_err(), "no account");
        // A name that is only a prefix of a wheel member's is not one.
        assert!(!caller(1, "vipe:x:1:1::/:/bin/sh\n", GROUP, &agents()).unwrap().admin);
    }

    /// ADR-051 3: an agent is an account the broker's map names, and whose uid is no person's — the
    /// name alone makes nothing an agent, and each agent is told apart by the person it serves.
    #[test]
    fn an_agent_is_the_maps_and_never_a_person() {
        assert_eq!(who(990).agent_for.as_deref(), Some("viper"));
        assert_eq!(who(991).agent_for.as_deref(), Some("sam"));
        // Named like one, not in the map: no agent (and no person: it proposes nothing).
        assert_eq!(who(992).agent_for, None);
        assert!(matches!(gate(&who(992), "propose", None, None), Gate::Refused(_)));
        assert!(matches!(gate(&who(992), "session-start", None, None), Gate::Refused(_)));
        // In the map, with a person's uid: a person, never an agent.
        let pat = who(1002);
        assert!(pat.person && pat.agent_for.is_none(), "{pat:?}");
        assert!(matches!(gate(&pat, "session-start", None, None), Gate::Refused(_)));
        let p = with_identity(&["propose".into(), "--base=c".into()], "propose", &pat, Some("/run/d"), None, None).unwrap();
        assert!(p.contains(&"user".to_string()) && !p.contains(&"--agent".to_string()), "{p:?}");
        // A person who is no administrator: their waiting proposals limited; an administrator's not (KNOWN-GAPS 6zf).
        let limited = |uid| with_identity(&["propose".into(), "--base=c".into()], "propose", &who(uid), Some("/run/d"), None, None).unwrap().contains(&"--waiting-limited".to_string());
        assert!(limited(1001) && !limited(1000));
        // With no map at all (an older broker.json), nothing is an agent.
        assert_eq!(caller(990, PASSWD, GROUP, &crate::agent::Limits::default()).unwrap().agent_for, None);
        // Each agent's identity is its own account, as the kernel says.
        let s = with_identity(&["session-start".into()], "session-start", &who(991), None, None, None).unwrap();
        assert_eq!(s, ["session-start", "--agent", "torq-agent-sam"]);
        assert_eq!(with_identity(&["session-start".into()], "session-start", &who(1000), None, None, None).unwrap(), ["session-start"], "a person names no agent");
        assert!(matches!(gate(&who(1000), "session-start", None, None), Gate::Refused(_)));
        assert!(check_args(&["propose".into(), "--agent=torq-agent-viper".into()]).is_err(), "no caller names its agent");
    }

    /// The old loop's second account for a person, `torq-resident-<person>` (ADR-051 3 amended 2026-11-11;
    /// removed in phase 2 of ADR-055): an account so named, where one is left on a machine, is no agent and no
    /// person. It proposes nothing, starts no session and answers nothing; the broker's map never names it.
    #[test]
    fn an_account_named_as_the_old_loops_was_is_no_agent() {
        for uid in [980, 981, 982] {
            let c = who(uid);
            assert!(c.agent_for.is_none() && !c.person && !c.admin, "{c:?}");
            for cmd in ["propose", "session-start", "session-taint", "apply", "revert", "decline", "password", "secret-grant", "fetch-incoming"] {
                assert!(matches!(gate(&c, cmd, Some(&change(Tier::User, &["users/viper/packages.json"])), Some("viper")), Gate::Refused(_)), "{uid} {cmd}");
            }
        }
        // With a person's uid it is a person, as any account is: never an agent.
        let pat = who(1003);
        assert!(pat.person && pat.agent_for.is_none(), "{pat:?}");
        // What the broker runs with for an agent's request names its own account, and nothing else.
        let p = with_identity(&["propose".into(), "--base=c".into()], "propose", &who(990), Some("/run/d"), None, None).unwrap();
        assert_eq!(p, ["propose", "--base=c", "--actor", "agent", "--agent", "torq-agent-viper", "--diff", "/run/d"]);
        let t = with_identity(&["session-taint".into(), "x".into()], "session-taint", &who(990), None, None, None).unwrap();
        assert_eq!(t, ["session-taint", "x", "--agent", "torq-agent-viper"]);
        assert_eq!(account("torq-resident-viper", PASSWD, GROUP, &agents()).unwrap(), who(980));
    }

    #[test]
    fn reading_is_open_to_everyone() {
        for uid in [1000, 1001, 990] {
            for cmd in OBSERVE {
                assert_eq!(gate(&who(uid), cmd, None, None), Gate::Open, "{uid} {cmd}");
            }
        }
    }

    #[test]
    fn a_persons_own_settings_are_theirs() {
        let mine = change(Tier::User, &["users/sam/packages.json"]);
        // No root shell over the socket, for anyone: break-glass is sudo's, with who sudo says it is.
        for uid in [1000, 1001] {
            assert!(matches!(gate(&who(uid), "break-glass", None, None), Gate::Refused(_)), "{uid}");
            // A person without the group is refused; an administrator gives their password.
            for cmd in ["snapshot-take", "snapshot-delete", "restore-data"] {
                assert_eq!(gate(&who(1000), cmd, None, None), Gate::Password, "{cmd}");
                assert!(matches!(gate(&who(1001), cmd, None, None), Gate::Refused(_)), "{cmd}");
            }
        }
        assert_eq!(gate(&who(1001), "apply", Some(&mine), None), Gate::Open);
        assert_eq!(gate(&who(1001), "revert", Some(&mine), None), Gate::Open);
        // Theirs, no password: an operation cut short is not finished in their name (KNOWN-GAPS 6zf).
        for cmd in ["apply", "revert"] {
            assert!(own_settings(&gate(&who(1001), cmd, Some(&mine), None), cmd), "{cmd}");
        }
        assert!(!own_settings(&gate(&who(1000), "apply", Some(&mine), None), "apply"), "sam's, with viper's password: an administrator's");
        assert!(!own_settings(&Gate::Open, "reconcile") && !own_settings(&Gate::Open, "decline"));
        // Someone else's are not: an administrator, with their password; anyone else, refused (6a).
        let theirs = change(Tier::User, &["users/viper/packages.json"]);
        assert!(matches!(gate(&who(1001), "apply", Some(&theirs), None), Gate::Refused(_)));
        assert_eq!(gate(&who(1000), "apply", Some(&mine), None), Gate::Password);
        // Their own and someone else's at once: someone else's.
        let both = change(Tier::User, &["users/sam/packages.json", "users/viper/packages.json"]);
        assert!(matches!(gate(&who(1001), "apply", Some(&both), None), Gate::Refused(_)));
    }

    #[test]
    fn a_system_change_asks_an_administrators_password() {
        let sys = change(Tier::System, &["nixos/services.json"]);
        assert_eq!(gate(&who(1000), "apply", Some(&sys), None), Gate::Password);
        assert!(matches!(gate(&who(1001), "apply", Some(&sys), None), Gate::Refused(_)));
        for cmd in ["confirm", "reconcile", "repair"] {
            assert_eq!(gate(&who(1000), cmd, None, None), Gate::Password, "{cmd}");
            assert!(matches!(gate(&who(1001), cmd, None, None), Gate::Refused(_)), "{cmd}");
        }
        assert!(matches!(gate(&who(1000), "apply", Some(&change(Tier::Forbidden, &[".git/config"])), None), Gate::Refused(_)));
        assert!(matches!(gate(&who(1000), "apply", None, None), Gate::Refused(_)), "no such change");
    }

    /// ADR-052: a person's own secret is theirs alone; the system's an administrator's; none of it the agent's.
    #[test]
    fn a_secret_is_its_owners() {
        assert_eq!(gate(&who(1001), "secret-set", None, Some("sam")), Gate::Open);
        assert_eq!(gate(&who(1001), "secret-delete", None, Some("sam")), Gate::Open);
        assert_eq!(gate(&who(1001), "secret-show", None, Some("sam")), Gate::Password, "read back with their password");
        // No one else sets or reads it, an administrator included, who may only delete it.
        for cmd in ["secret-set", "secret-show"] {
            assert!(matches!(gate(&who(1000), cmd, None, Some("sam")), Gate::Refused(_)), "{cmd}");
            assert!(matches!(gate(&who(1001), cmd, None, Some("viper")), Gate::Refused(_)), "{cmd}");
        }
        assert_eq!(gate(&who(1000), "secret-delete", None, Some("sam")), Gate::Password);
        assert!(matches!(gate(&who(1001), "secret-delete", None, Some("viper")), Gate::Refused(_)));
        for cmd in ["secret-set", "secret-delete", "secret-show"] {
            assert_eq!(gate(&who(1000), cmd, None, None), Gate::Password, "{cmd}: the system's");
            assert!(matches!(gate(&who(1001), cmd, None, None), Gate::Refused(_)), "{cmd}");
            for user in [None, Some("torq-agent"), Some("sam")] {
                assert!(matches!(gate(&who(990), cmd, None, user), Gate::Refused(_)), "{cmd} {user:?}: never the agent's");
            }
            assert!(matches!(gate(&who(65534), cmd, None, Some("nobody")), Gate::Refused(_)), "{cmd}: a service's account has none");
        }
        // Their rules too: an administrator's password changes no one else's, whatever else the change holds.
        let sams = change(Tier::User, &["users/sam/secrets.json"]);
        assert_eq!(gate(&who(1001), "apply", Some(&sams), None), Gate::Open);
        for cmd in ["apply", "apply-confirmed", "revert", "schedule"] {
            assert!(matches!(gate(&who(1000), cmd, Some(&sams), None), Gate::Refused(_)), "{cmd}");
        }
        let mixed = change(Tier::System, &["nixos/services.json", "users/sam/secrets.json"]);
        assert!(matches!(gate(&who(1000), "apply", Some(&mixed), None), Gate::Refused(_)));
        assert_eq!(gate(&who(1000), "apply", Some(&change(Tier::User, &["users/viper/secrets.json"])), None), Gate::Open, "their own, as any of theirs");
        // A use is the daemon's to ask, and it asks nothing else; no one else asks one, a person nor the agent.
        assert_eq!(gate(&who(989), "secret-use", None, None), Gate::Open);
        assert_eq!(gate(&who(989), "secret-agent", None, None), Gate::Open);
        for cmd in ["log", "secret-show", "secret-set", "propose", "apply"] {
            assert!(matches!(gate(&who(989), cmd, None, Some("sam")), Gate::Refused(_)), "{cmd}");
        }
        for uid in [1000, 1001, 990, 65534] {
            assert!(matches!(gate(&who(uid), "secret-use", None, None), Gate::Refused(_)), "{uid}");
            assert!(matches!(gate(&who(uid), "secret-agent", None, None), Gate::Refused(_)), "{uid}");
        }
        // A model's key is the model proxy's to ask (ADR-059), and it asks nothing else; no one else asks one: not the
        // secrets daemon, not a person or an administrator, not an agent, not root, not another service.
        assert_eq!(gate(&who(988), "secret-model-key", None, None), Gate::Open);
        for cmd in ["log", "status", "secret-use", "secret-agent", "secret-show", "propose", "apply"] {
            assert!(matches!(gate(&who(988), cmd, None, None), Gate::Refused(_)), "{cmd}");
        }
        for uid in [0, 989, 1000, 1001, 990, 991, 998, 65534] {
            assert!(matches!(gate(&who(uid), "secret-model-key", None, None), Gate::Refused(_)), "{uid}");
        }
        // A person who were named as the proxy is still a person, not the proxy.
        let person = caller(1000, &PASSWD.replace("viper:x:1000", "torq-model-proxy:x:1000").replace("torq-model-proxy:x:988", "proxy:x:988"), GROUP, &agents()).unwrap();
        assert!(matches!(gate(&person, "secret-model-key", None, None), Gate::Refused(_)));
        let s = with_identity(&["secret-set".into(), "--name=t".into(), "--user=sam".into()], "secret-set", &who(1001), None, None, Some("/run/v")).unwrap();
        assert_eq!(s, ["secret-set", "--name=t", "--user=sam", "--value-file", "/run/v", "--approved-by", "sam"]);
        assert!(with_identity(&["secret-set".into()], "secret-set", &who(1001), None, None, None).is_err(), "a value comes in the request");
        assert!(check_args(&["secret-set".into(), "--value-file=/etc/shadow".into()]).is_err());
        // The model proxy's question passes, word for word as it sends it (proxy/src/key.rs).
        assert!(check_args(&["--json", "secret-model-key", "--agent-account", "torq-agent-sam", "--provider", "anthropic"].map(String::from)).is_ok());
    }

    #[test]
    fn a_password_is_the_persons_own_or_an_administrators() {
        assert_eq!(gate(&who(1001), "password", None, Some("sam")), Gate::Password);
        assert!(matches!(gate(&who(1001), "password", None, Some("viper")), Gate::Refused(_)));
        assert_eq!(gate(&who(1000), "password", None, Some("sam")), Gate::Password);
    }


    #[test]
    fn who_is_on_the_desktop() {
        let session = |id: &str| match id {
            "7" => Some("TYPE=wayland\nCLASS=user\n".to_string()),
            "4" => Some("TYPE=unspecified\nCLASS=manager\n".to_string()),
            "9" => Some("TYPE=tty\nREMOTE=1\n".to_string()),
            _ => None,
        };
        let cg = |p: &str| format!("0::{p}\n");
        let logged_in = "NAME=viper\nSESSIONS=7 4\n";
        // In the graphical session, and among its applications.
        assert!(on_the_desktop(&cg("/user.slice/user-1000.slice/session-7.scope"), session, Some(logged_in)));
        assert!(on_the_desktop(&cg("/user.slice/user-1000.slice/user@1000.service/app.slice/app-cosmic.scope"), session, Some(logged_in)));
        // SSH and the text console stay as they were, even with a desktop logged in beside them.
        assert!(!on_the_desktop(&cg("/user.slice/user-1000.slice/session-9.scope"), session, Some(logged_in)));
        // A user manager with no desktop logged in: a server's.
        assert!(!on_the_desktop(&cg("/user.slice/user-1000.slice/user@1000.service/app.slice/x.service"), session, Some("NAME=viper\nSESSIONS=9 4\n")));
        assert!(!on_the_desktop(&cg("/user.slice/user-1000.slice/user@1000.service/app.slice/x.service"), session, None));
        // A system service; a session no record names; nothing to read.
        assert!(!on_the_desktop(&cg("/system.slice/backdoor.service"), session, Some(logged_in)));
        assert!(!on_the_desktop(&cg("/user.slice/user-1000.slice/session-77.scope"), session, Some(logged_in)));
        assert!(!on_the_desktop("", session, Some(logged_in)));
    }

    #[test]
    fn a_process_is_named_by_when_it_started() {
        let rest: Vec<String> = (3..=30).map(|n| n.to_string()).collect();
        // A name with spaces and a `)` in it does not move the fields.
        assert_eq!(start_time(&format!("42 (ev)il na me) {}", rest.join(" "))), Some(22));
        assert_eq!(start_time("nonsense"), None);
    }
    #[test]
    fn the_agent_proposes_and_nothing_more() {
        let a = who(990);
        assert_eq!(gate(&a, "propose", None, None), Gate::Open);
        let own = change(Tier::User, &["users/torq-agent-viper/packages.json"]);
        for cmd in ["apply", "revert", "confirm", "reconcile", "repair", "password", "init", "setup", "expire-confirm", "serve"] {
            assert!(matches!(gate(&a, cmd, Some(&own), Some("torq-agent-viper")), Gate::Refused(_)), "{cmd}");
        }
    }

    #[test]
    fn the_machines_own_commands_are_not_on_the_socket() {
        for cmd in ["init", "setup", "expire-confirm", "serve", "push", "nonsense"] {
            assert!(matches!(gate(&who(1000), cmd, None, None), Gate::Refused(_)), "{cmd}");
        }
    }

    #[test]
    fn no_caller_names_itself_a_file_or_a_setting() {
        for bad in ["--actor", "--actor=agent", "--approved-by=viper", "--diff", "--hash-file=/etc/shadow", "--repo=/tmp/x", "--rebuild-cmd", "--state-dir"] {
            assert!(check_args(&["apply".into(), "3".into(), bad.into()]).is_err(), "{bad}");
        }
        assert!(check_args(&["--json".into(), "apply".into(), "3".into(), "--confirm".into(), "5".into(), "--confirm-tainted".into()]).is_ok());
        // A value that only looks like a flag is a value: `--reason=--actor` names nothing.
        assert!(check_args(&["propose".into(), "--reason=--actor x".into()]).is_ok());
    }

    #[test]
    fn identity_is_added_not_taken() {
        let a = with_identity(&["apply".into(), "3".into()], "apply", &who(1001), None, None, None).unwrap();
        assert_eq!(a, ["apply", "3", "--approved-by", "sam"]);
        assert!(with_identity(&["propose".into(), "--reason".into(), "x".into()], "propose", &who(1000), Some("/run/d"), None, None).is_err(), "no base");
        let p = with_identity(&["propose".into(), "--base=c".into(), "--reason".into(), "x".into()], "propose", &who(990), Some("/run/d"), None, None).unwrap();
        assert_eq!(p, ["propose", "--base=c", "--reason", "x", "--actor", "agent", "--agent", "torq-agent-viper", "--diff", "/run/d"]);
        assert!(with_identity(&["propose".into()], "propose", &who(1000), None, None, None).is_err(), "a proposal brings its diff");
    }


    /// Decline (ADR-051, amended): the person whose folder a proposal wholly is, or whose agent proposed
    /// it, without a password; anyone else's an administrator's, with theirs; never an agent, nor a
    /// service; only a proposal. Who declined is the kernel's answer.
    #[test]
    fn who_may_decline() {
        let sams = change(Tier::User, &["users/sam/packages.json"]);
        let vipers = change(Tier::User, &["users/viper/packages.json"]);
        let sys = change(Tier::System, &["nixos/services.json"]);
        assert_eq!(gate(&who(1001), "decline", Some(&sams), None), Gate::Open, "sam's own folder");
        assert_eq!(gate(&who(1001), "decline", Some(&sys), Some("sam")), Gate::Open, "sam's agent proposed it");
        assert!(matches!(gate(&who(1001), "decline", Some(&vipers), None), Gate::Refused(_)), "another's, not an administrator");
        assert!(matches!(gate(&who(1001), "decline", Some(&vipers), Some("viper")), Gate::Refused(_)), "another's agent's");
        assert!(matches!(gate(&who(1001), "decline", Some(&sys), None), Gate::Refused(_)));
        assert_eq!(gate(&who(1000), "decline", Some(&sams), Some("sam")), Gate::Password, "an administrator, with their password");
        assert_eq!(gate(&who(1000), "decline", Some(&vipers), None), Gate::Open, "viper's own folder");
        for agent in [990, 991] {
            for c in [&sams, &vipers, &sys] {
                assert!(matches!(gate(&who(agent), "decline", Some(c), Some("sam")), Gate::Refused(_)), "an agent declines nothing");
            }
        }
        assert!(matches!(gate(&who(65534), "decline", Some(&sams), None), Gate::Refused(_)), "a service");
        assert!(matches!(gate(&who(1000), "decline", None, None), Gate::Refused(_)), "not a proposal");
        let a = with_identity(&["decline".into(), "7".into()], "decline", &who(1001), None, None, None).unwrap();
        assert_eq!(a, ["decline", "7", "--approved-by", "sam"]);
    }
    /// The audit of ADR-040 (2026-11-04, its 2): `apply --confirm` holds every other change back
    /// until it is confirmed or expires — an administrator's to do, own folder or not.
    #[test]
    fn holding_the_machine_is_an_administrators() {
        let mine = change(Tier::User, &["users/sam/packages.json"]);
        assert!(matches!(gate(&who(1001), "apply-confirmed", Some(&mine), None), Gate::Refused(_)));
        assert_eq!(gate(&who(1000), "apply-confirmed", Some(&mine), None), Gate::Password);
        assert!(matches!(gate(&who(990), "apply-confirmed", Some(&mine), None), Gate::Refused(_)));
    }

    /// `commit at`: approved now, as an apply is (a person's own settings theirs, a system change an
    /// administrator's with their password); cancelled by an administrator; run only by its timer.
    #[test]
    fn a_commit_at_is_approved_as_an_apply_is() {
        let sys = change(Tier::System, &["nixos/services.json"]);
        let mine = change(Tier::User, &["users/sam/packages.json"]);
        assert_eq!(gate(&who(1000), "schedule", Some(&sys), None), Gate::Password);
        assert!(matches!(gate(&who(1001), "schedule", Some(&sys), None), Gate::Refused(_)));
        assert_eq!(gate(&who(1001), "schedule", Some(&mine), None), Gate::Open);
        assert!(matches!(gate(&who(1000), "schedule", None, None), Gate::Refused(_)), "no such proposal");
        assert!(matches!(gate(&who(1000), "schedule", Some(&change(Tier::Forbidden, &[".git/config"])), None), Gate::Refused(_)));
        assert!(matches!(gate(&who(990), "schedule", Some(&mine), None), Gate::Refused(_)), "the agent");
        assert_eq!(gate(&who(1000), "cancel-scheduled", None, None), Gate::Password);
        assert!(matches!(gate(&who(1001), "cancel-scheduled", None, None), Gate::Refused(_)));
        // Its approver cancels their own without a password (`user`: who approved it, as the ledger says).
        assert_eq!(gate(&who(1001), "cancel-scheduled", None, Some("sam")), Gate::Open);
        assert!(matches!(gate(&who(1001), "cancel-scheduled", None, Some("viper")), Gate::Refused(_)));
        assert!(matches!(gate(&who(990), "cancel-scheduled", None, Some("torq-agent-viper")), Gate::Refused(_)), "the agent cancels nothing");
        assert_eq!(account("sam", PASSWD, GROUP, &agents()).unwrap(), who(1001));
        assert!(account("nobody-here", PASSWD, GROUP, &agents()).is_err());
        assert!(account("sam", "sam:x:1000:100::/:/bin/sh\nviper:x:1000:100::/:/bin/sh\n", GROUP, &agents()).is_ok());
        assert!(account("viper", "sam:x:1000:100::/:/bin/sh\nviper:x:1000:100::/:/bin/sh\n", GROUP, &agents()).is_err(), "a uid shared is not one account");
        for uid in [1000, 1001, 990] {
            assert!(matches!(gate(&who(uid), "run-scheduled", None, None), Gate::Refused(_)), "{uid}");
            assert!(matches!(gate(&who(uid), "resume-scheduled", None, None), Gate::Refused(_)), "{uid}");
            assert_eq!(gate(&who(uid), "scheduled", None, None), Gate::Open, "{uid}");
        }
        let a = with_identity(&["schedule".into(), "3".into(), "--at=x".into()], "schedule", &who(1001), None, None, None).unwrap();
        assert_eq!(a, ["schedule", "3", "--at=x", "--approved-by", "sam"]);
        assert!(check_args(&["schedule".into(), "--commit-at-cmd=true".into()]).is_err());
        assert!(check_args(&["schedule".into(), "--commit-at-cancel-cmd".into()]).is_err());
    }

    /// What checks an agent's proposal is the machine's setting, never the proposer's (ADR-056): an agent that
    /// could name its own checker would have its proposals found valid by it, and run a command as root.
    #[test]
    fn no_caller_names_the_checker() {
        assert!(check_args(&["propose".into(), "--check-cmd=echo '{\"ok\":true,\"warnings\":[]}'".into()]).is_err());
        assert!(check_args(&["--check-cmd".into(), "true".into(), "propose".into()]).is_err());
        assert!(check_args(&["apply".into(), "3".into(), "--ask".into(), "--evaluate-cmd=echo {}".into()]).is_err());
        assert!(check_args(&["apply".into(), "3".into(), "--ask".into()]).is_ok());
        assert!(check_args(&["propose".into(), "--reason=--check-cmd true".into()]).is_ok(), "a reason that only says so is a reason");
    }

    /// ADR-042 (amended): the agent's sessions are the agent's. And there is no trust to give it (session
    /// trust, removed in phase 2 of ADR-055): its commands are no commands of the broker's for anyone.
    #[test]
    fn sessions_are_the_agents_and_there_is_no_trust_to_give() {
        let a = who(990);
        for cmd in ["session-start", "session-taint"] {
            assert_eq!(gate(&a, cmd, None, None), Gate::Open, "{cmd}");
            for uid in [1000, 1001, 65534] {
                assert!(matches!(gate(&who(uid), cmd, None, None), Gate::Refused(_)), "{cmd} {uid}");
            }
        }
        for uid in [1000, 1001, 990] {
            assert_eq!(gate(&who(uid), "session", None, None), Gate::Open);
        }
        assert!(!OBSERVE.contains(&"trust"));
        for cmd in ["trust-grant", "trust-revoke", "trust"] {
            assert!(matches!(gate(&a, cmd, None, None), Gate::Refused(_)), "the agent: {cmd}");
            // A person's is refused at the gate too, an administrator's included: it never reaches the broker.
            for uid in [1000, 1001] {
                assert_eq!(gate(&who(uid), cmd, None, None), Gate::Refused(format!("`{cmd}` is not run over the socket (it is the machine's own, as root)")), "{cmd} {uid}");
            }
        }
    }

    /// The review of pull: a fetch goes to the network, as root — a person's, not everyone's.
    #[test]
    fn only_people_fetch_from_the_remote() {
        assert_eq!(gate(&who(1001), "fetch-incoming", None, None), Gate::Open);
        assert!(matches!(gate(&who(990), "fetch-incoming", None, None), Gate::Refused(_)), "the agent");
        assert!(matches!(gate(&who(65534), "fetch-incoming", None, None), Gate::Refused(_)), "nobody");
    }

    /// The account a person's projects' VMs run as (ADR-062, amended 2026-12-18) is refused everything, what every
    /// other account may read included: it is held more strictly than an agent. Whatever the broker's map says of it.
    #[test]
    fn the_projects_account_asks_the_broker_nothing() {
        let vm = who(979);
        assert_eq!((vm.name.as_str(), vm.person, vm.admin, vm.agent_for.as_deref()), ("torq-project-viper", false, false, None));
        let sys = change(Tier::System, &["nixos/settings.json"]);
        let own = change(Tier::User, &["users/viper/packages.json"]);
        let refused = |who: &Caller, cmd: &str, c: Option<&Change>, user: Option<&str>| match gate(who, cmd, c, user) {
            Gate::Refused(why) => assert!(why.contains("it asks the broker nothing"), "{cmd}: {why}"),
            other => panic!("{cmd}: {other:?} for a projects' account"),
        };
        // What an agent may: proposing, and its sessions.
        for cmd in ["propose", "session-start", "session-taint"] {
            refused(&vm, cmd, None, None);
        }
        // What a person may, for themselves, for the person it is named for, or as an administrator.
        for cmd in ["apply", "apply-confirmed", "revert", "schedule", "decline"] {
            for c in [&sys, &own] {
                refused(&vm, cmd, Some(c), Some("viper"));
            }
        }
        for cmd in [
            "secret-set", "secret-show", "secret-delete", "secret-grant", "secret-revoke", "secret-waiting", "secret-approve", "secret-deny", "password", "cancel-scheduled", "fetch-incoming", "confirm",
            "reconcile", "repair", "remote-key", "remote-clear", "restore-data", "ledger-acknowledge", "snapshot-take", "snapshot-delete", "backup-key", "backup-restore",
        ] {
            for user in [None, Some("viper"), Some("torq-project-viper")] {
                refused(&vm, cmd, None, user);
            }
        }
        // What the secrets daemon and the model proxy alone ask.
        for cmd in ["secret-use", "secret-agent", "secret-model-key"] {
            refused(&vm, cmd, None, None);
        }
        // And what every other account may read: the ledger, the proposals, which secrets there are.
        for cmd in OBSERVE {
            refused(&vm, cmd, None, None);
        }
        refused(&vm, "serve", None, None);
        // A map that named it an agent's account (the configuration's, were it ever wrong) gives it nothing.
        let mut named = agents();
        named.agents.insert("torq-project-viper".into(), "viper".into());
        let as_agent = caller(979, PASSWD, GROUP, &named).unwrap();
        assert_eq!(as_agent.agent_for.as_deref(), Some("viper"));
        for cmd in ["propose", "session-start", "log", "secrets"] {
            refused(&as_agent, cmd, None, None);
        }
        // An agent's account is not caught by it (it proposes, and reads), nor is a person, whatever they are called.
        assert_eq!(gate(&who(990), "propose", None, None), Gate::Open);
        assert_eq!(gate(&who(990), "log", None, None), Gate::Open);
        let pat = who(1004);
        assert!(pat.person && pat.name == "torq-project-pat");
        assert_eq!(gate(&pat, "propose", None, None), Gate::Open, "a person, by their uid");
    }

    /// Its 5: a service's account (nobody, sshd) proposes nothing — every proposal stays in the
    /// ledger for good; reading is still everyone's.
    #[test]
    fn services_propose_nothing() {
        for uid in [65534, 998] {
            assert!(matches!(gate(&who(uid), "propose", None, None), Gate::Refused(_)), "{uid}");
            assert_eq!(gate(&who(uid), "log", None, None), Gate::Open, "{uid}");
        }
    }

    /// ADR-038: a backup's key and a restore from it are an administrator's, with their password; the
    /// list is everyone's. The key comes in the request, never as a path, and never from the agent.
    #[test]
    fn a_backup_is_an_administrators() {
        for cmd in ["backup-key", "backup-restore"] {
            assert_eq!(gate(&who(1000), cmd, None, None), Gate::Password, "{cmd}");
            for uid in [1001, 990, 65534] {
                assert!(matches!(gate(&who(uid), cmd, None, None), Gate::Refused(_)), "{cmd} {uid}");
            }
        }
        for uid in [1000, 1001, 990] {
            assert_eq!(gate(&who(uid), "backups", None, None), Gate::Open, "{uid}");
        }
        assert!(check_args(&["backup-key".into(), "--name=home".into(), "--key-file=/etc/shadow".into()]).is_err());
        let k = with_identity(&["backup-key".into(), "--name".into(), "home".into()], "backup-key", &who(1000), None, None, Some("/run/k")).unwrap();
        assert_eq!(k, ["backup-key", "--name", "home", "--key-file", "/run/k", "--approved-by", "viper"]);
        assert!(with_identity(&["backup-key".into()], "backup-key", &who(1000), None, None, None).is_err(), "a key comes in the request");
        let r = with_identity(&["backup-restore".into(), "--name=home".into(), "--path=/home/sam".into()], "backup-restore", &who(1000), None, None, None).unwrap();
        assert_eq!(r.last().map(String::as_str), Some("viper"));
    }

    /// ADR-051 and ADR-052 4, amended 2026-11-13: a waiting use of a secret is answered by the person its agent serves (`user`:
    /// the broker's own record of the use), and by no one else: not the agent's account, not another person,
    /// not an administrator, not a service. An answer needs no password; who gave it is the kernel's word.
    #[test]
    fn a_waiting_use_is_answered_by_its_person_alone() {
        for cmd in ["secret-approve", "secret-deny"] {
            assert_eq!(gate(&who(1000), cmd, None, Some("viper")), Gate::Open, "{cmd}: viper's agent asks viper");
            assert_eq!(gate(&who(1001), cmd, None, Some("sam")), Gate::Open, "{cmd}");
            // viper's agent account, an account named as the old loop's second one was, sam, a service, the secrets daemon: none of them viper.
            for uid in [990, 980, 1001, 65534, 989] {
                assert!(matches!(gate(&who(uid), cmd, None, Some("viper")), Gate::Refused(_)), "{cmd} {uid}");
            }
            assert!(matches!(gate(&who(1000), cmd, None, Some("sam")), Gate::Refused(_)), "{cmd}: an administrator is not sam");
            assert!(matches!(gate(&who(991), cmd, None, Some("sam")), Gate::Refused(_)), "{cmd}: sam's agent is not sam");
            for uid in [1000, 1001, 990] {
                assert!(matches!(gate(&who(uid), cmd, None, None), Gate::Refused(_)), "{cmd} {uid}: no such use");
            }
            let a = with_identity(&[cmd.to_string(), "7".into()], cmd, &who(1001), None, None, None).unwrap();
            assert_eq!(a, [cmd, "7", "--approved-by", "sam"]);
        }
        assert!(check_args(&["secret-approve".into(), "7".into(), "--approved-by=viper".into()]).is_err());
    }

    /// ADR-051 and ADR-052 4, amended 2026-11-13: leave for their agent to use a secret unasked is a person's own to give, with
    /// their password; taken back without one. Never the agent's, nor a service's.
    #[test]
    fn a_grant_of_secret_uses_is_a_persons_with_their_password() {
        for uid in [1000, 1001] {
            assert_eq!(gate(&who(uid), "secret-grant", None, None), Gate::Password, "{uid}");
            assert_eq!(gate(&who(uid), "secret-revoke", None, None), Gate::Open, "{uid}");
            assert_eq!(gate(&who(uid), "secret-waiting", None, None), Gate::Open, "{uid}");
        }
        for cmd in ["secret-grant", "secret-revoke", "secret-waiting"] {
            for uid in [990, 980, 65534, 989] {
                assert!(matches!(gate(&who(uid), cmd, None, Some("viper")), Gate::Refused(_)), "{cmd} {uid}");
            }
            let a = with_identity(&[cmd.to_string()], cmd, &who(1001), None, None, None).unwrap();
            assert_eq!(a, [cmd, "--approved-by", "sam"], "whose it is, is the kernel's answer");
        }
        for uid in [1000, 1001, 990] {
            assert_eq!(gate(&who(uid), "secret-grants", None, None), Gate::Open, "what is granted is on the record for all: {uid}");
        }
    }

    /// `without-asking` outlives the moment, as a grant does: a person's own change that newly says it of a
    /// secret of theirs asks their password, where any other change of their own rules asks nothing. Never an
    /// administrator's to make for them.
    #[test]
    fn making_a_secret_without_asking_asks_the_persons_password() {
        let mut c = change(Tier::User, &["users/sam/secrets.json"]);
        assert_eq!(gate(&who(1001), "apply", Some(&c), None), Gate::Open);
        c.standing = true;
        for cmd in ["apply", "schedule"] {
            assert_eq!(gate(&who(1001), cmd, Some(&c), None), Gate::Password, "{cmd}");
            assert!(matches!(gate(&who(1000), cmd, Some(&c), None), Gate::Refused(_)), "{cmd}: never an administrator's");
            assert!(matches!(gate(&who(991), cmd, Some(&c), None), Gate::Refused(_)), "{cmd}: never the agent's");
        }
    }

    /// `torq.adminsNeedPassword false` (ADR-071): an administrator's change to the machine is made without their
    /// password; a secret, a key, a password, a standing rule and an agent's proposal still ask it; no one else gains.
    #[test]
    fn administrators_without_a_password_where_the_machine_says_so() {
        let sys = change(Tier::System, &["nixos/services.json"]);
        let ask = |who: &Caller, cmd: &str, c: Option<&Change>, need: bool| without_password(gate(who, cmd, c, None), who, cmd, c, need);
        for cmd in ["apply", "apply-confirmed", "revert", "schedule", "repair", "confirm", "reconcile"] {
            assert_eq!(ask(&who(1000), cmd, Some(&sys), true), Gate::Password, "{cmd}: the default asks");
            assert_eq!(ask(&who(1000), cmd, Some(&sys), false), Gate::Open, "{cmd}");
        }
        // Not an administrator: refused as ever.
        assert!(matches!(ask(&who(1001), "apply", Some(&sys), false), Gate::Refused(_)));
        // An agent: proposes, applies nothing.
        assert!(matches!(ask(&who(990), "apply", Some(&sys), false), Gate::Refused(_)));
        // An agent's proposal: its person's password, whatever the setting.
        let agents = Change { agent: true, ..change(Tier::System, &["nixos/services.json"]) };
        assert_eq!(ask(&who(1000), "apply", Some(&agents), false), Gate::Password);
        assert_eq!(ask(&who(1000), "apply-confirmed", Some(&agents), false), Gate::Password);
        // Undoing it, or declining it, is not applying it.
        assert_eq!(ask(&who(1000), "revert", Some(&agents), false), Gate::Open);
        // A secret made without-asking: theirs to say with their password.
        let standing = Change { standing: true, ..change(Tier::User, &["users/viper/secrets.json"]) };
        assert_eq!(ask(&who(1000), "apply", Some(&standing), false), Gate::Password);
        // What shows or gives a secret, a key or a password.
        for cmd in ["secret-grant", "backup-key", "remote-key", "secret-set", "secret-show", "restore-data", "password"] {
            assert_eq!(ask(&who(1000), cmd, None, false), gate(&who(1000), cmd, None, None), "{cmd}");
        }
        assert_eq!(ask(&who(1000), "password", None, false), Gate::Password);
    }
}
