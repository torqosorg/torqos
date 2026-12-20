//! `apply --ask` (ADR-069): the broker evaluates a commit once, after the password, puts what it found to the person,
//! and lands it only on their yes — building the derivation it evaluated, not the flake again.

// No unsafe code and no dead code, ever (docs/DECISIONS.md ADR-020).
#![forbid(unsafe_code)]
#![forbid(dead_code)]

use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use torq_broker::{policy::Actor, Broker};

const SYS1: &str = "/nix/store/aaa-system-1";
const SYS2: &str = "/nix/store/bbb-system-2";
/// The system's installable, as the build commands name it: what `apply --ask` replaces with the derivation.
const TOPLEVEL: &str = "{flake}#nixosConfigurations.torq.config.system.build.toplevel";
const NIGHT_LIGHT: &str = "--- a/desktop.nix\n+++ b/desktop.nix\n@@ -1 +1 @@\n-{ nightLight = false; }\n+{ nightLight = true; }\n";
/// An evaluation that succeeds: the derivation (DRV), the tree read, SSH off, and a warning of NixOS's on stderr.
const EVALUATES: &str = r#"printf '%s\n' '{"drv":"DRV","readsTree":true,"ssh":{"on":false,"passwords":false}}'; echo 'evaluation warning: hello' >&2"#;

/// A machine whose commands log what they were given, in order, to `log`; its store a folder holding one derivation.
struct Machine {
    dir: tempfile::TempDir,
    b: Broker,
    drv: PathBuf,
}

impl Machine {
    fn new(evaluate: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("config");
        fs::create_dir_all(repo.join("users")).unwrap();
        fs::write(repo.join("desktop.nix"), "{ nightLight = false; }\n").unwrap();
        fs::write(repo.join("users/casey.nix"), "{ theme = \"dark\"; }\n").unwrap();
        fs::create_dir_all(repo.join("users/casey")).unwrap();
        fs::write(repo.join("users/casey/desktop.json"), "{\"save\": \"manual\"}\n").unwrap();
        let (cur, profile) = (dir.path().join("current-system"), dir.path().join("profile"));
        std::os::unix::fs::symlink(SYS1, &cur).unwrap();
        std::os::unix::fs::symlink(SYS1, &profile).unwrap();
        fs::write(dir.path().join("boot_id"), "boot-1\n").unwrap();
        let store = dir.path().join("store");
        fs::create_dir_all(&store).unwrap();
        // 32 characters of Nix's base 32 (no e, o, t or u).
        let drv = store.join("0123456789abcdfghijklmnpqrsvwxyz-nixos-system-torq.drv");
        fs::write(&drv, "").unwrap();
        let fill = |s: &str| {
            s.replace("CUR", &cur.display().to_string())
                .replace("PROFILE", &profile.display().to_string())
                .replace("LOG", &dir.path().join("log").display().to_string())
                .replace("DRV", &drv.display().to_string())
                .replace("SYS2", SYS2)
        };
        let b = Broker::new(&repo, dir.path().join("state"), fill(&format!("echo rebuild {TOPLEVEL} >> LOG")))
            .with_current_system(&cur)
            .with_system_profile(&profile)
            .with_confirm_commands(
                &fill(&format!("echo build {TOPLEVEL} >> LOG && echo SYS2")),
                &fill("ln -sfn {system} CUR && echo activate {system} >> LOG"),
                &fill("ln -sfn {system} PROFILE && echo boot {system} >> LOG"),
                &fill("echo schedule {seq} >> LOG"),
            )
            .with_boot_id_file(dir.path().join("boot_id"))
            .with_exe("/nix/store/old-broker/bin/torq-broker")
            .with_evaluate(fill(&format!("echo evaluate {{flake}} >> LOG; {evaluate}")), "torq", &store);
        b.init().unwrap();
        Machine { dir, b, drv }
    }
    fn log(&self) -> String {
        fs::read_to_string(self.dir.path().join("log")).unwrap_or_default()
    }
    fn propose(&self, diff: &str) -> u64 {
        let d = self.dir.path().join("change.diff");
        fs::write(&d, diff).unwrap();
        self.b.propose_on(Some(&self.b.repo.head().unwrap()), &d, "Night light", Actor::User, false).unwrap().body.seq
    }
    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(self.b.repo.root()).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }
    fn prepared(&self) -> String {
        self.git(&["rev-parse", "-q", "--verify", "refs/torq/prepared"])
    }
    fn last(&self) -> torq_broker::ledger::Entry {
        self.b.ledger.read_all().unwrap().pop().unwrap()
    }
    /// The derivation's path as the build is given it: shell-quoted, its output named.
    fn built(&self) -> String {
        format!("'{}^out'", self.drv.display())
    }
}

/// Yes: what was found was asked about, the prepared commit lands, and its derivation — not the flake — is built.
#[test]
fn yes_lands_the_evaluated_commit_and_builds_its_derivation() {
    let m = Machine::new(EVALUATES);
    let before = m.b.repo.head().unwrap();
    let seq = m.propose(NIGHT_LIGHT);
    let mut seen: Vec<Value> = Vec::new();
    let mut prepared_then = String::new();
    let a = m
        .b
        .apply_ask(seq, "casey", false, None, &mut |found| {
            seen.push(found.clone());
            prepared_then = m.prepared();
            // While the person reads, nothing has landed.
            assert_eq!(m.b.repo.head().unwrap(), before);
            Ok(true)
        })
        .unwrap();
    assert_eq!(seen.len(), 1, "asked once");
    let f = &seen[0];
    assert_eq!((f["evaluated"].as_bool(), f["ok"].as_bool(), f["readsTree"].as_bool()), (Some(true), Some(true), Some(true)));
    assert!(f["stderr"].as_str().unwrap().contains("evaluation warning: hello"), "{f}");
    assert_eq!(a.body.kind, "applied");
    let head = m.b.repo.head().unwrap();
    assert_eq!(a.body.data["commit"].as_str(), Some(head.as_str()));
    assert_eq!(prepared_then, head, "what landed is the commit that was evaluated");
    assert_eq!(m.git(&["rev-parse", "HEAD~1"]), before);
    assert!(m.prepared().is_empty(), "the prepared ref is gone");
    let log = m.log();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 2, "one evaluation, one build: {log}");
    assert_eq!(lines[0], format!("evaluate git+file://{}?rev={head}", m.b.repo.root().display()), "the build's own URL, at that commit");
    assert_eq!(lines[1], format!("rebuild {}", m.built().trim_matches('\'')), "{log}");
    assert!(fs::read_to_string(m.b.repo.root().join("desktop.nix")).unwrap().contains("true"));
    m.b.ledger.verify().unwrap();
}

/// No: nothing lands, nothing is built, and the proposal is declined on the record, so nothing is left waiting.
#[test]
fn no_declines_it_and_lands_nothing() {
    let m = Machine::new(EVALUATES);
    let before = m.b.repo.head().unwrap();
    let seq = m.propose(NIGHT_LIGHT);
    let e = m.b.apply_ask(seq, "casey", false, None, &mut |_| Ok(false)).unwrap();
    assert_eq!((e.body.kind.as_str(), e.body.actor.as_str(), e.body.data["proposal"].as_u64()), ("declined", "broker", Some(seq)));
    assert!(e.body.reason.starts_with("not applied:"), "{}", e.body.reason);
    assert_eq!(m.b.repo.head().unwrap(), before);
    assert!(!m.log().contains("rebuild"), "{}", m.log());
    assert!(m.prepared().is_empty());
    assert!(fs::read_to_string(m.b.repo.root().join("desktop.nix")).unwrap().contains("false"));
    assert!(format!("{:#}", m.b.apply(seq, "casey", false).unwrap_err()).contains("declined"), "declined: not applied later");
    m.b.ledger.verify().unwrap();
}

/// No answer (the caller hung up, or the time ran out): as a no, and said as an error.
#[test]
fn no_answer_is_a_no() {
    let m = Machine::new(EVALUATES);
    let before = m.b.repo.head().unwrap();
    let seq = m.propose(NIGHT_LIGHT);
    let e = m.b.apply_ask(seq, "casey", false, None, &mut |_| anyhow::bail!("the caller hung up")).unwrap_err();
    assert!(format!("{e:#}").contains("hung up"), "{e:#}");
    assert_eq!((m.last().body.kind.as_str(), m.b.repo.head().unwrap()), ("declined", before));
    assert!(m.prepared().is_empty() && !m.log().contains("rebuild"));
}

/// A configuration that does not evaluate: why is put to the person, and nothing lands.
#[test]
fn a_failed_evaluation_is_said_and_lands_nothing() {
    let m = Machine::new("echo \"error: undefined variable 'x'\" >&2; exit 1");
    let before = m.b.repo.head().unwrap();
    let seq = m.propose(NIGHT_LIGHT);
    let mut seen = Vec::new();
    let e = m.b.apply_ask(seq, "casey", false, None, &mut |f| {
        seen.push(f.clone());
        Ok(true)
    });
    assert!(format!("{:#}", e.unwrap_err()).contains("does not evaluate"));
    assert_eq!((seen[0]["ok"].as_bool(), seen[0]["code"].as_i64()), (Some(false), Some(1)));
    assert!(seen[0]["stderr"].as_str().unwrap().contains("undefined variable 'x'"));
    assert_eq!((m.last().body.kind.as_str(), m.b.repo.head().unwrap()), ("declined", before));
    assert!(m.prepared().is_empty() && !m.log().contains("rebuild"));
    // An answer that names no derivation in the store is no evaluation either.
    let m = Machine::new(r#"printf '%s\n' '{"drv":"/elsewhere/x.drv","readsTree":true,"ssh":{}}'"#);
    let seq = m.propose(NIGHT_LIGHT);
    assert!(format!("{:#}", m.b.apply_ask(seq, "casey", false, None, &mut |_| Ok(true)).unwrap_err()).contains("named no derivation"));
    assert_eq!(m.last().body.kind, "declined");
}

/// The configuration changed by hand while the person read: nothing lands on top of it.
#[test]
fn a_change_made_meanwhile_lands_nothing() {
    let m = Machine::new(EVALUATES);
    let seq = m.propose(NIGHT_LIGHT);
    let e = m.b.apply_ask(seq, "casey", false, None, &mut |_| {
        fs::write(m.b.repo.root().join("users/casey.nix"), "{ theme = \"light\"; }\n").unwrap();
        m.git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qam", "by hand"]);
        Ok(true)
    });
    assert!(format!("{:#}", e.unwrap_err()).contains("changed outside the broker while you read"));
    assert_eq!(m.last().body.kind, "declined");
    assert!(m.prepared().is_empty() && !m.log().contains("rebuild"));
}

/// The derivation gone by the time of the yes (a garbage collection): the commit is built as `apply` builds it.
#[test]
fn a_vanished_derivation_is_built_from_the_flake() {
    let m = Machine::new(EVALUATES);
    let seq = m.propose(NIGHT_LIGHT);
    m.b.apply_ask(seq, "casey", false, None, &mut |_| {
        fs::remove_file(&m.drv).unwrap();
        Ok(true)
    })
    .unwrap();
    let head = m.b.repo.head().unwrap();
    assert!(m.log().ends_with(&format!("rebuild git+file://{}?rev={head}#nixosConfigurations.torq.config.system.build.toplevel\n", m.b.repo.root().display())), "{}", m.log());
}

/// `--ask` with `--confirm`: the derivation is what the commit confirmed builds, and the rest is as `apply_confirmed`.
#[test]
fn a_commit_confirmed_builds_its_derivation() {
    let m = Machine::new(EVALUATES);
    let seq = m.propose(NIGHT_LIGHT);
    let a = m.b.apply_ask(seq, "casey", false, Some(10), &mut |_| Ok(true)).unwrap();
    assert_eq!(a.body.data["confirm"]["minutes"].as_u64(), Some(10));
    assert_eq!(a.body.data["system"], SYS2);
    let log = m.log();
    assert!(log.contains(&format!("build {}\n", m.built().trim_matches('\''))), "{log}");
    assert!(!log.contains("#nixosConfigurations"), "the flake is not evaluated again: {log}");
}

/// A change no module reads builds nothing: not evaluated, still asked (with nothing to show).
#[test]
fn a_change_that_builds_nothing_is_not_evaluated() {
    let m = Machine::new(EVALUATES);
    let d = m.dir.path().join("dj.diff");
    fs::write(&d, "--- a/users/casey/desktop.json\n+++ b/users/casey/desktop.json\n@@ -1 +1 @@\n-{\"save\": \"manual\"}\n+{\"save\": \"manual\", \"cosmic\": {\"com.system76.CosmicPanel.Panel/v1/size\": \"M\"}}\n").unwrap();
    let seq = m.b.propose(&d, "desktop", Actor::User, false).unwrap().body.seq;
    let mut seen = Vec::new();
    m.b.apply_ask(seq, "casey", false, None, &mut |f| {
        seen.push(f.clone());
        Ok(true)
    })
    .unwrap();
    assert_eq!(seen, vec![serde_json::json!({ "evaluated": false })]);
    assert!(!m.log().contains("evaluate"), "{}", m.log());
}

/// A broker with no evaluation command, or a proposal a schedule is to apply: refused before anything is made.
#[test]
fn refused_where_it_cannot_ask() {
    let m = Machine::new(EVALUATES);
    let seq = m.propose(NIGHT_LIGHT);
    let plain = Broker::new(m.b.repo.root(), m.dir.path().join("state"), "true");
    let e = plain.apply_ask(seq, "casey", false, None, &mut |_| Ok(true)).unwrap_err();
    assert!(format!("{e:#}").contains("apply it without --ask"), "{e:#}");
    let sched = torq_broker::at::Scheduler::new(&m.b, "true", "true");
    let at = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sched.schedule(seq, "casey", &at).unwrap_or_else(|e| panic!("{e:#}"));
    let e = m.b.apply_ask(seq, "casey", false, None, &mut |_| Ok(true)).unwrap_err();
    assert!(format!("{e:#}").contains("scheduled"), "{e:#}");
    assert!(m.prepared().is_empty() && !m.log().contains("evaluate"));
}

/// The broker binary itself: `apply --ask` prints its question as one line and reads `yes` from its standard input.
#[test]
fn the_command_asks_on_its_output_and_reads_its_input() {
    let m = Machine::new(EVALUATES);
    let seq = m.propose(NIGHT_LIGHT);
    let run = |answer: &str| {
        use std::io::Write;
        let mut c = Command::new(env!("CARGO_BIN_EXE_torq-broker"))
            .arg("--repo").arg(m.b.repo.root())
            .arg("--state-dir").arg(m.dir.path().join("state"))
            .arg("--current-system").arg(m.dir.path().join("current-system"))
            .arg("--system-profile").arg(m.dir.path().join("profile"))
            .args(["--rebuild-cmd", "true", "--evaluate-cmd"])
            .arg(format!("echo evaluate >&2; {}", EVALUATES.replace("DRV", "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-x.drv")))
            .args(["--json", "apply", &seq.to_string(), "--approved-by", "casey", "--ask"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(answer.as_bytes()).unwrap();
        c.wait_with_output().unwrap()
    };
    let out = run("no\n");
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let asked: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(asked["ask"]["evaluated"], true, "{text}");
    let entry: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(entry["kind"], "declined", "{text}");
    assert!(out.status.success(), "a no is an answer, not a failure: {}", String::from_utf8_lossy(&out.stderr));
}

/// SSH on after the change: SSH before it is read by the broker too, before the question — evaluated the first time, and
/// kept from the commit `apply --ask` landed after that, so the person's two minutes are not spent evaluating.
#[test]
fn ssh_before_is_read_before_the_question_and_kept() {
    let evaluate = r#"case {apply} in *drv*) printf '%s\n' '{"drv":"DRV","readsTree":true,"ssh":{"on":true,"passwords":false,"admits":"after"}}';; *) printf '%s\n' '{"on":true,"passwords":true,"admits":"before"}';; esac"#;
    let m = Machine::new(evaluate);
    let first = m.b.repo.head().unwrap();
    let seq = m.propose(NIGHT_LIGHT);
    let mut seen = Vec::new();
    m.b.apply_ask(seq, "casey", false, None, &mut |f| {
        seen.push(f.clone());
        Ok(true)
    })
    .unwrap();
    assert_eq!(seen[0]["sshBefore"], serde_json::json!({ "on": true, "passwords": true, "admits": "before" }));
    let evaluated = |log: &str| log.lines().filter(|l| l.starts_with("evaluate ")).map(String::from).collect::<Vec<_>>();
    let root = m.b.repo.root().display().to_string();
    let landed = m.b.repo.head().unwrap();
    assert_eq!(evaluated(&m.log()), [format!("evaluate git+file://{root}?rev={landed}"), format!("evaluate git+file://{root}?rev={first}")], "the change, then SSH before it");
    // The next commit: SSH before it is the last one's after, kept; one evaluation.
    let d = m.dir.path().join("theme.diff");
    fs::write(&d, "--- a/users/casey.nix\n+++ b/users/casey.nix\n@@ -1 +1 @@\n-{ theme = \"dark\"; }\n+{ theme = \"light\"; }\n").unwrap();
    let seq = m.b.propose_on(Some(&landed), &d, "theme", Actor::User, false).unwrap().body.seq;
    m.b.apply_ask(seq, "casey", false, None, &mut |f| {
        seen.push(f.clone());
        Ok(true)
    })
    .unwrap();
    assert_eq!(seen[1]["sshBefore"]["admits"], "after", "the last commit's SSH, as it was evaluated");
    assert_eq!(evaluated(&m.log()).len(), 3, "{}", m.log());
    let a = m.last();
    assert_eq!(a.body.data["derivation"].as_str(), Some(m.drv.to_str().unwrap()), "what was built, on the record");
}

/// A build command that does not name the system's installable (a machine's own, a test's) builds what it builds: the
/// derivation is not put in its place, and the record says nothing of one.
#[test]
fn a_derivation_is_on_the_record_only_where_it_was_built() {
    let m = Machine::new(EVALUATES);
    let store = m.drv.parent().unwrap().to_path_buf();
    let b = Broker::new(m.b.repo.root(), m.dir.path().join("state"), "true").with_evaluate(EVALUATES.replace("DRV", m.drv.to_str().unwrap()), "torq", &store);
    let seq = m.propose(NIGHT_LIGHT);
    let a = b.apply_ask(seq, "casey", false, None, &mut |_| Ok(true)).unwrap();
    assert_eq!(a.body.kind, "applied");
    assert!(a.body.data.get("derivation").is_none(), "{}", a.body.data);
}
