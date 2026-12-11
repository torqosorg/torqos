//! torq-agent-scope as the agent's service starts each command (ADR-064, the security reader, 2026-12-10): with
//! `--write-only` folders it writes nowhere else, and it signals nothing it did not start (not the process that
//! started it). Its building here is also what puts the program beside the service's unit tests, which run it.

use std::process::Command;

fn scope() -> Command {
    Command::new(env!("CARGO_BIN_EXE_torq-agent-scope"))
}

#[test]
fn writes_only_where_it_is_told_and_signals_nothing_outside() {
    let d = tempfile::tempdir().unwrap();
    let (yes, no) = (d.path().join("yes"), d.path().join("no"));
    std::fs::create_dir_all(&yes).unwrap();
    std::fs::create_dir_all(&no).unwrap();
    let script = format!(
        "echo a > {y}/f && echo WROTE-YES; echo b > {n}/f && echo WROTE-NO; mkdir {n}/d && echo MADE-NO; kill -0 $PPID && echo SIGNALLED",
        y = yes.display(),
        n = no.display()
    );
    let out = scope().args(["--write-only"]).arg(&yes).args(["--write-only", "/dev/null", "--", "/bin/sh", "-c", &script]).output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("WROTE-YES"), "{said} {}", String::from_utf8_lossy(&out.stderr));
    assert!(!said.contains("WROTE-NO") && !said.contains("MADE-NO") && !no.join("f").exists() && !no.join("d").exists(), "{said}");
    assert!(!said.contains("SIGNALLED"), "{said}");
    // The control: without `--write-only` the folders are as the sandbox has them.
    let out = scope().args(["--", "/bin/sh", "-c", &format!("echo b > {}/f && echo WROTE-NO", no.display())]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("WROTE-NO"));
}
