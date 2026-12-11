//! The machine, as TorqOS's tools for an agent run things on it (`torq-mcp`): a program run with
//! nothing of the caller's environment but a fixed PATH, its home and plain output, its input closed, its
//! output and its time bounded (tools::bounded); torqcli, by its absolute path, for proposals and for the
//! session at the broker.

use crate::{clean, tools};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Machine {
    pub home: PathBuf,
}

impl Machine {
    fn command(&self, program: &Path, args: &[String]) -> Command {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .env_clear()
            .env("PATH", "/run/current-system/sw/bin")
            .env("HOME", &self.home)
            // Every per-account settings and cache place in `home`, and Nix's user settings none at all: a program
            // run here reads no settings a command of the agent's could have planted (the security reader, 2026-12-10:
            // `plugin-files` in a user nix.conf would be loaded by torqcli's evaluation).
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("XDG_CACHE_HOME", self.home.join(".cache"))
            .env("XDG_DATA_HOME", self.home.join(".local/share"))
            .env("XDG_STATE_HOME", self.home.join(".local/state"))
            .env("NIX_USER_CONF_FILES", "/dev/null")
            .env("NO_COLOR", "1")
            .env("TERM", "dumb")
            .env("LANG", "C.UTF-8");
        cmd
    }
}

impl tools::Host for Machine {
    fn run(&self, program: &Path, args: &[String]) -> Result<String> {
        tools::bounded(self.command(program, args), tools::MAX_PROGRAM_BYTES, tools::PROGRAM_TIMEOUT).with_context(|| format!("running {}", program.display()))
    }

    fn propose(&self, script: &str, session: &str) -> Result<String> {
        let mut cmd = self.command(Path::new(tools::TORQCLI), &["-c".into(), script.into()]);
        cmd.env("TORQ_AGENT_SESSION", session);
        tools::bounded(cmd, tools::MAX_PROGRAM_BYTES, tools::PROPOSE_TIMEOUT).context("running torqcli to propose")
    }

    fn session(&self, args: &[&str]) -> Result<String> {
        let mut a: Vec<String> = vec!["agent".into(), "session".into()];
        a.extend(args.iter().map(|s| s.to_string()));
        // A start past its time may still have been made at the broker, which then counts it against the agent's sessions
        // this hour: said so, never taken as made — only for a start that ran out of time, not one that failed to run.
        let started = std::time::Instant::now();
        let out = within(self.command(Path::new(tools::TORQCLI), &a), SESSION_TIMEOUT).with_context(|| {
            let late = args.first() == Some(&"start") && started.elapsed() >= SESSION_TIMEOUT;
            format!("running torqcli agent session{}", if late { " (the broker may have started it all the same: it counts against this hour's sessions)" } else { "" })
        })?;
        if !out.status.success() {
            bail!("{}", clean::clean(String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// How long a call to the broker about the session may take (it answers in well under a second; the
/// socket's own limit is 10 s a step): past it, the call has failed — and a report that failed ends the
/// session, never taken as made.
pub const SESSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// `cmd`'s output, its input closed, in a process group of its own, each output at most 1 MiB; killed, and an
/// error, if it has not ended within `limit`.
fn within(mut cmd: Command, limit: std::time::Duration) -> Result<std::process::Output> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    let mut child = cmd.process_group(0).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let group = rustix::process::Pid::from_child(&child);
    // Each output read on a thread of its own, sent back when it ends — waited for by the same deadline as the
    // program, so a descendant in a session of its own (setsid, out of the group's kill) holding an output open
    // cannot keep this waiting (step 5's second review).
    let (tx, rx) = std::sync::mpsc::channel::<(bool, Vec<u8>)>();
    for (is_out, pipe) in [(true, child.stdout.take().map(|o| Box::new(o) as Box<dyn Read + Send>)), (false, child.stderr.take().map(|e| Box::new(e) as Box<dyn Read + Send>))] {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut b = Vec::new();
            if let Some(p) = pipe {
                let _ = p.take(tools::MAX_PROGRAM_BYTES as u64).read_to_end(&mut b);
            }
            let _ = tx.send((is_out, b));
        });
    }
    drop(tx);
    let deadline = std::time::Instant::now() + limit;
    let gone = |child: &mut std::process::Child| {
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        let _ = child.kill();
        let _ = child.wait();
    };
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if std::time::Instant::now() >= deadline {
            gone(&mut child);
            bail!("no answer within {} s", limit.as_secs());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    // Nothing it left behind in its group holds its output open.
    let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    for _ in 0..2 {
        match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
            Ok((true, b)) => stdout = b,
            Ok((false, b)) => stderr = b,
            Err(_) => bail!("its output was still held open {} s after it began (by something it left running)", limit.as_secs()),
        }
    }
    Ok(std::process::Output { status, stdout, stderr })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_call_is_bounded() {
        let sh = |s: &str| {
            let mut c = Command::new("/bin/sh");
            c.args(["-c", s]);
            c
        };
        let o = within(sh("echo id; echo why >&2"), std::time::Duration::from_secs(5)).unwrap();
        assert_eq!((o.stdout.as_slice(), o.stderr.as_slice()), (b"id\n".as_slice(), b"why\n".as_slice()));
        let t = std::time::Instant::now();
        // A child holding the output open goes with it (its group).
        let e = within(sh("(sleep 60) & sleep 60"), std::time::Duration::from_millis(300)).unwrap_err();
        assert!(e.to_string().contains("no answer within"), "{e}");
        assert!(t.elapsed() < std::time::Duration::from_secs(10), "{:?}", t.elapsed());
        assert_eq!(SESSION_TIMEOUT.as_secs(), 30);
        // A descendant in a session of its own, out of the group's kill, holding the output: still bounded. The
        // program ends only once the descendant is in its session (it makes `ready` there): ended before, the
        // group's kill could take the descendant first, and nothing would hold the output (seen under load,
        // 2026-11-30).
        let t = std::time::Instant::now();
        let setsid = format!("{}/setsid", option_env!("TORQ_TOOLS_BIN").unwrap_or("/run/current-system/sw/bin"));
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let ready = ready.display();
        let e = within(sh(&format!("{setsid} /bin/sh -c ': > {ready}; exec sleep 60' & while [ ! -e {ready} ]; do sleep 0.01; done; echo id")), std::time::Duration::from_secs(3)).unwrap_err();
        assert!(e.to_string().contains("still held open"), "{e}");
        assert!(t.elapsed() < std::time::Duration::from_secs(10), "{:?}", t.elapsed());
    }

    /// TorqOS's tools are run with every per-account settings place in the home they are given, and no Nix user
    /// settings at all: nothing from the caller's environment, nothing a command could have planted elsewhere.
    #[test]
    fn the_tools_read_no_settings_but_their_own_homes() {
        let m = Machine { home: PathBuf::from("/var/lib/torq-agent-memory/alice/tools-home") };
        let c = m.command(Path::new("/bin/true"), &[]);
        let env: std::collections::HashMap<_, _> = c.get_envs().filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string()))).collect();
        assert_eq!(env["NIX_USER_CONF_FILES"], "/dev/null");
        for k in ["HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
            assert!(env[k].starts_with("/var/lib/torq-agent-memory/alice/tools-home"), "{k}={}", env[k]);
        }
    }
}
