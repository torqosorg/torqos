//! First-boot setup (docs/INSTALL.md): on the TorqOS image, before the machine has a configuration,
//! the console asks for one — the machine's name and time zone, the owner's account and password,
//! how to log in remotely — writes the config repo from TorqOS's template, the owner's password
//! outside it, and hands the repo to the broker (`torq-broker setup`: built, switched to, ledgered
//! as change #1). It runs as root, on the console, only while there is no config repo
//! (modules/setup.nix).

use anyhow::{bail, Context, Result};
use serde_json::json;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// What the image keeps for setup (modules/setup.nix): its own TorqOS source, the lock pinning it,
/// its disk's hardware file.
const IMAGE: &str = "/etc/torq/image";
/// Nix's caches for the broker's builds (its HOME is /root: modules/broker.nix).
const BUILD_CACHE: &str = "/root/.cache/nix";
/// The broker's history: set up means it has its first entry (change #1).
const LEDGER: &str = "/var/lib/torq/state/ledger.jsonl";
const REPO: &str = "/var/lib/torq/config";
const PASSWORDS: &str = "/var/lib/torq/secrets/passwords";
const BROKER: &str = "/run/current-system/sw/bin/torq-broker";
const SYSTEMD_RUN: &str = "/run/current-system/sw/bin/systemd-run";
const JOURNALCTL: &str = "/run/current-system/sw/bin/journalctl";
const NIX_STORE: &str = "/run/current-system/sw/bin/nix-store";
/// The broker's own service while it sets the machine up (its log: `journalctl -u torq-setup-broker`).
const BROKER_UNIT: &str = "torq-setup-broker";
const WELCOME: &str = "Welcome to TorqOS. This machine has no configuration yet: a few questions set it up.";
/// TorqOS's wordmark, shown over the welcome (modules/branding.nix).
pub(crate) const BANNER: &str = "/etc/torq/banner";

/// How the owner logs in from other machines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remote {
    No,
    Password,
    Key,
    Both,
}

/// What setup asked.
pub struct Answers {
    pub host: String,
    pub zone: String,
    pub user: String,
    /// The owner's password, hashed (SHA-512 crypt, as NixOS reads it): the password itself is never kept.
    pub hash: String,
    pub remote: Remote,
    pub key: Option<String>,
}

/// A host name: one label of letters, digits and hyphens, at most 63 (RFC 1123; modules/host.nix).
pub fn valid_host(h: &str) -> Result<()> {
    let ok = !h.is_empty()
        && h.len() <= 63
        && h.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !h.starts_with('-')
        && !h.ends_with('-');
    if !ok {
        bail!("'{h}': one word of lowercase letters, digits and hyphens (at most 63), like torq or web-01");
    }
    Ok(())
}

/// A time zone this machine has (`zoneinfo`: its tzdata), like Europe/Berlin or UTC.
pub fn valid_zone(z: &str, zoneinfo: &Path) -> Result<()> {
    let plain = !z.is_empty() && !z.contains("..") && !z.starts_with('/') && z.chars().all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c));
    if !plain || !zoneinfo.join(z).is_file() {
        bail!("'{z}' is not a time zone here: like Europe/Berlin, America/New_York or UTC");
    }
    Ok(())
}

/// The owner's login name: a lowercase name the broker takes as a person's (pkg::valid_user), not one
/// of the system's own accounts.
pub fn valid_user(u: &str) -> Result<()> {
    const SYSTEM: &[&str] = &["root", "nobody", "daemon", "bin", "sshd", "messagebus", "nixbld", "systemd-network", "systemd-resolve"];
    if !crate::pkg::valid_user(u) || u.len() > 32 || SYSTEM.contains(&u) {
        bail!("'{u}': a login name of lowercase letters, digits, _ and - (starting with a letter), not a system account");
    }
    Ok(())
}

/// One SSH public key line (`ssh-ed25519 AAAA… comment`), as it is pasted: one line of a type
/// TorqOS admits, and a key as OpenSSH reads it (pkg::key_id) — a malformed one would leave a
/// keys-only machine with nobody able to log in. The line returned trimmed.
pub fn valid_key(k: &str) -> Result<String> {
    const TYPES: &[&str] = &[
        "ssh-ed25519",
        "ssh-rsa",
        "ecdsa-sha2-nistp256",
        "ecdsa-sha2-nistp384",
        "ecdsa-sha2-nistp521",
        "sk-ssh-ed25519@openssh.com",
        "sk-ecdsa-sha2-nistp256@openssh.com",
    ];
    let k = k.trim();
    let mut parts = k.split_whitespace();
    let (kind, body) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    let base64 = body.len() >= 16 && body.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b));
    if !TYPES.contains(&kind) || !base64 || k.contains(['\n', '\r']) || k.chars().any(char::is_control) || crate::pkg::key_id(k)?.is_none() {
        bail!("not an SSH public key: one line like `ssh-ed25519 AAAAC3Nza… you@laptop` (the .pub file's content)");
    }
    Ok(k.to_string())
}

/// This machine's hardware file: the one the installer detected (`detected`, ADR-031), when TorqOS
/// was installed from the ISO; otherwise the image's own, a virtual machine's (`image`).
pub fn hardware_file(image: &Path, detected: &Path) -> PathBuf {
    if detected.is_file() { detected.to_path_buf() } else { image.join("hardware-configuration.nix") }
}

/// The drivers from outside the kernel a hardware file names (`boot.extraModulePackages`, one line as
/// nixos-generate-config writes it), if any: what the installer carries for the first build has none
/// of them (ADR-048 5, KNOWN-GAPS 6zu).
fn own_drivers(hardware: &str) -> Option<String> {
    let named = hardware.lines().find_map(|l| l.trim().strip_prefix("boot.extraModulePackages = [")?.strip_suffix("];"))?.trim();
    (!named.is_empty()).then(|| named.to_string())
}

/// What to say before a build when the hardware file among `files` names a driver from outside the
/// kernel (`own_drivers`). Broadcom's `broadcom_sta` is unfree, which TorqOS refuses unless told
/// otherwise (modules/unfree.nix): no network helps it, so that case does not say one would.
fn driver_notice(files: &[(String, Vec<u8>)]) -> Option<String> {
    let (_, hardware) = files.iter().find(|(rel, _)| rel == "hardware-configuration.nix")?;
    let drivers = own_drivers(&String::from_utf8_lossy(hardware))?;
    Some(if drivers.contains("broadcom_sta") {
        format!("This machine's hardware needs Broadcom's Wi-Fi driver ({drivers}). It is not free software, and TorqOS allows none unless told to: the first build will fail, with a network or without one. A different network adapter (a USB one, say) avoids it.")
    } else {
        format!("This machine's hardware needs a driver that is not in the kernel ({drivers}). The installer does not carry it: the first build fetches it, and needs the network for that.")
    })
}

/// What setup and adopt print before the build for the files they wrote: the driver sentence
/// (`driver_notice`) on a line of its own after a blank one, or nothing.
fn notice_before_build(files: &[(String, Vec<u8>)]) -> String {
    driver_notice(files).map(|n| format!("\n{n}\n")).unwrap_or_default()
}

/// The config repo's files for `a`: TorqOS's template (`template`: its templates/config) with the
/// answers, the image's lock (`image`), this machine's hardware file (`hardware`: `hardware_file`),
/// TorqOS from `source` (a store path), for
/// `system` ("aarch64-linux"). `flake.nix` comes last: setup runs only while it is missing.
pub fn files(a: &Answers, template: &Path, image: &Path, hardware: &Path, source: &str, system: &str) -> Result<Vec<(String, Vec<u8>)>> {
    let read = |p: PathBuf| std::fs::read(&p).with_context(|| format!("reading {}", p.display()));
    let flake = String::from_utf8(read(template.join("flake.nix"))?).context("flake.nix: not text")?;
    let platform = "system = \"aarch64-linux\";";
    if flake.matches(platform).count() != 1 {
        bail!("TorqOS's template flake.nix does not name its platform once (`{platform}`)");
    }
    let flake = crate::software::with_source(&flake.replace(platform, &format!("system = \"{system}\";")), &format!("path:{source}"))?;
    let torq = json!({ "user": a.user });
    let pretty = |v: serde_json::Value| format!("{}\n", serde_json::to_string_pretty(&v).unwrap_or_default()).into_bytes();
    let mut out: Vec<(String, Vec<u8>)> = vec![
        ("flake.lock".into(), read(image.join("flake.lock"))?),
        ("config-files.json".into(), read(template.join("config-files.json"))?),
        ("hardware-configuration.nix".into(), read(hardware.to_path_buf())?),
        ("nixos/boot.json".into(), read(template.join("nixos/boot.json"))?),
        ("nixos/torq.json".into(), pretty(torq)),
        ("system/host.json".into(), pretty(json!({ "host-name": a.host, "time-zone": a.zone }))),
    ];
    // Remote login: NixOS's own SSH (TorqOS's protections apply: modules/services.nix), with
    // passwords allowed if that was the answer.
    if a.remote != Remote::No {
        let passwords = matches!(a.remote, Remote::Password | Remote::Both);
        let mut openssh = json!({ "enable": true });
        if passwords {
            openssh["settings"] = json!({ "PasswordAuthentication": true });
        }
        out.push(("nixos/services.json".into(), pretty(json!({ "openssh": openssh }))));
    }
    if let Some(key) = &a.key {
        // A public key is not a secret: the configuration declares whose keys log in.
        out.push(("nixos/users.json".into(), pretty(json!({ "users": { a.user.clone(): { "openssh": { "authorizedKeys": { "keys": [key] } } } } }))));
    }
    out.push(("flake.nix".into(), flake.into_bytes()));
    Ok(out)
}

/// The console's setup: ask, write, hand to the broker; again from the start if anything fails.
pub fn run() -> Result<()> {
    if !rustix::process::geteuid().is_root() {
        bail!("setup is the image's first boot, run as root on the console");
    }
    // The image only: what is in the config repo then is a setup's own, cut short, and starting
    // clean removes it. Anywhere else it is a machine's configuration.
    if !Path::new(IMAGE).join("source").exists() {
        bail!("setup is the TorqOS image's, before its first configuration: this machine is not the image");
    }
    // Set up means the history has its first entry: a setup cut short before that (its files
    // written, its build begun) starts again.
    if std::fs::metadata(LEDGER).is_ok_and(|m| m.len() > 0) {
        bail!("this machine is already set up (its history: {LEDGER})");
    }
    let repo = Path::new(REPO);
    // The network first (ADR-048, amended): what follows offers what needs it only when it is there.
    println!("\n{}\n", welcome());
    let mut online = crate::network::step(&welcome)?;
    let mut first = true;
    loop {
        // Anything a setup cut short left: gone, to start clean. That includes Nix's caches of the
        // broker's build (HOME=/root): Nix writes them without waiting for the disk, so a power cut
        // mid-build can leave them damaged ("database disk image is malformed"), and every later
        // build would fail on them. Before change #1 nothing else on the image uses them.
        let _ = std::fs::remove_dir_all(repo);
        let _ = std::fs::remove_dir_all(BUILD_CACHE);
        online = offer_network(&mut first, online, || println!("\n{}\n", welcome()), || crate::network::step(&welcome))?;
        const HOW: &str = "How should this machine start?\n  1  as a new machine\n  2  from a repository: become the machine it holds";
        if online {
            println!("\n{HOW}");
        } else {
            println!("\nOffline, so a new machine: starting from your own repository needs the network (connect one and restart setup).");
        }
        // Shown again with the question, if the console is taken over (`asked`).
        let heading = || format!("{}\n\n{HOW}", welcome());
        // Starting from a repository needs the network; offline, a new machine is the one way.
        let adopting = online
            && until(|| line_under(&heading, "Start", "1"), |c| match c {
                "1" => Ok(false),
                "2" => Ok(true),
                _ => bail!("1 or 2"),
            })?;
        let (user, done, what) = if adopting {
            match adopt_questions()? {
                None => continue,
                Some(a) => {
                    let done = adopt(&a);
                    (a.user, done, "TorqOS has adopted the repository's configuration: its history goes on here")
                }
            }
        } else {
            // An adoption given up leaves nothing: not its staged copy, not the host key it pinned.
            for f in ["/var/lib/torq/state/remote/known_hosts", "/var/lib/torq/state/adopt-ledger.jsonl"] {
                let _ = std::fs::remove_file(f);
            }
            let _ = std::fs::remove_dir_all("/var/lib/torq/state/adopt.git");
            let a = ask()?;
            let done = apply(&a);
            (a.user, done, "TorqOS is set up (change #1 in its history)")
        };
        match done {
            Ok(()) => {
                let sbin = "/run/current-system/sw/bin";
                // On real hardware the broker's unit restarts the machine (`broker_run`); if setup is still here to
                // see it, it says so.
                if metal() {
                    println!("\n{what}. Restarting into it; then log in as {user}.\n");
                    return Ok(());
                }
                println!("\n{what}. Log in as {user}.\n");
                // The console's login prompt, now that there is someone to log in.
                let _ = std::process::Command::new(format!("{sbin}/systemctl")).args(["start", "--no-block", "getty@tty1.service"]).status();
                return Ok(());
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(repo);
                let _ = std::fs::remove_file(Path::new(PASSWORDS).join(&user));
                println!("\nSetup did not finish: {e:#}\nNothing was kept; starting over.");
            }
        }
    }
}

/// Starting over after a build that failed: a machine that had no network is offered one again (`step`),
/// since the build may have failed for want of it; one that had one is left as it is.
fn network_again(online: bool, step: impl FnOnce() -> Result<bool>) -> Result<bool> {
    if online { Ok(true) } else { step() }
}

/// The network at the top of each pass of setup's loop: not on the first (`first`, which this
/// clears: the network step has just run), and on every later one the welcome (`show`) and
/// `network_again`.
fn offer_network(first: &mut bool, online: bool, show: impl FnOnce(), step: impl FnOnce() -> Result<bool>) -> Result<bool> {
    if std::mem::take(first) {
        return Ok(online);
    }
    show();
    network_again(online, step)
}

/// What the summary says of development mode (`torq.dev.enable`, which makes sudo ask no password): that the
/// tree's settings turn it on; and, when the configuration attaches Nix files, that those were not read for it.
/// A Nix file is code: only evaluating it could say, so it is not guessed at.
fn dev_notes(found: &serde_json::Value) -> Vec<&'static str> {
    let mut notes = vec![];
    if found["dev"].as_bool().unwrap_or(false) {
        notes.push("It turns development mode on (the setting `torq dev enable`): sudo asks no password here either. For developing TorqOS only.");
    }
    if found["files"].as_array().is_some_and(|f| !f.is_empty()) {
        notes.push("Its attached Nix files were not read for development mode: if one turns it on, this machine becomes a development machine.");
    }
    notes
}

/// What adopting a repository asked (ADR-036).
struct Adopting {
    url: String,
    host: String,
    user: String,
    /// What was shown: adopted exactly, or not at all.
    head: String,
    tip: String,
    hash: String,
}

/// The broker, as root, for one answer (`--json`): its JSON, or what it said went wrong.
fn broker_says(args: &[&str]) -> Result<serde_json::Value> {
    let out = std::process::Command::new(BROKER).arg("--json").args(args).output().context("running the broker")?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    if !out.status.success() {
        bail!("{}", v["error"].as_str().map(String::from).unwrap_or_else(|| String::from_utf8_lossy(&out.stderr).trim().to_string()));
    }
    Ok(v)
}

/// Which repository, this machine's key for it, what it holds, and the owner's password. None: the
/// person went back.
fn adopt_questions() -> Result<Option<Adopting>> {
    let (url, key) = loop {
        let url = line("The repository's SSH URL (git@host:path; nothing to go back)", "")?;
        if url.is_empty() {
            return Ok(None);
        }
        match broker_says(&["adopt-key", "--url", &url]) {
            Ok(v) => break (url, v["public_key"].as_str().unwrap_or_default().to_string()),
            Err(e) => println!("  {}", crate::history::clean(&format!("{e:#}"))),
        }
    };
    println!("\nThis machine's key:\n\n{key}\n\nAdd it to the repository as a deploy key, with write access: only someone who can\nadminister the repository can, and that is what says this machine may be it.");
    let found = loop {
        line("Press Enter when it is added", "")?;
        println!("  Reading the repository and checking its ledger ...");
        match broker_says(&["adopt-inspect", "--url", &url]) {
            Ok(v) => break v,
            Err(e) => {
                println!("  {}", crate::history::clean(&format!("{e:#}")));
                if !confirm("Try again? (yes / no)")? {
                    return Ok(None);
                }
            }
        }
    };
    let text = |k: &str| crate::history::one_line(found[k].as_str().unwrap_or("?"), 80);
    let (host, user, head, tip) = (text("host"), text("user"), text("head"), text("tip"));
    if let Err(e) = valid_user(&user) {
        println!("  The repository's configuration is not one to adopt: {}", crate::history::clean(&format!("{e:#}")));
        return Ok(None);
    }
    // At most a few of a list, so that the rest of this stays on the screen.
    let list = |k: &str| {
        let all: Vec<String> = found[k].as_array().into_iter().flatten().filter_map(|v| v.as_str()).map(|s| crate::history::one_line(s, 40)).collect();
        let more = all.len().saturating_sub(6);
        (!all.is_empty()).then(|| format!("{}{}", all[..all.len().min(6)].join(", "), if more > 0 { format!(", and {more} more") } else { String::new() }))
    };
    println!(
        "\n  machine {host}, owner {user}, {} changes in its history ({} ledger entries)\n  its configuration commit {}, its ledger commit {}",
        found["changes"].as_u64().unwrap_or(0),
        found["entries"].as_u64().unwrap_or(0),
        head,
        tip
    );
    println!("  the remote's host key {}", crate::history::one_line(found["host_key"].as_str().unwrap_or("(none pinned)"), 120));
    println!("  Compare these with the old machine's, or the host's published key: whoever answered first is who this reads.");
    println!("\n  This configuration will run on this machine as root: any of its settings and files can do anything.");
    println!("  Its SSH setting: {}.", if found["ssh"].as_bool().unwrap_or(false) { "on" } else { "not on (other settings or files could still turn it on)" });
    if let Some(k) = list("keyed") {
        println!("  SSH keys of: {k}");
    }
    if let Some(f) = list("files") {
        println!("  Nix files it attaches (any NixOS configuration): {f}");
    }
    match found["remote"].as_str() {
        Some(r) if r == url => {}
        Some(r) => println!("  ! It names another remote: {}", crate::history::one_line(r, 100)),
        None => println!("  ! It names no remote: this machine will not push there until the setting `torq remote url` is set."),
    }
    for note in dev_notes(&found) {
        println!("  ! {note}");
    }
    println!("  This machine's own hardware file and software take the place of the repository's.");
    let hash = loop {
        let p = secret(&format!("{user}'s password (on this machine)"))?;
        if p.chars().count() < 8 {
            println!("  At least 8 characters, please.");
            continue;
        }
        if secret("Password again")? != p {
            println!("  They differ; once more.");
            continue;
        }
        break hash(&p)?;
    };
    if !confirm("Become this machine? (yes / no)")? {
        return Ok(None);
    }
    Ok(Some(Adopting { url, host, user, hash, head, tip }))
}

/// The password, this machine's own files, and the broker to do the rest (as `apply` hands over).
fn adopt(a: &Adopting) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let image = Path::new(IMAGE);
    let source = std::fs::canonicalize(image.join("source")).context("the image's own TorqOS")?;
    let system = match std::env::consts::ARCH {
        "aarch64" => "aarch64-linux",
        "x86_64" => "x86_64-linux",
        other => bail!("TorqOS is not built for {other}"),
    };
    let hardware = hardware_file(image, &Path::new("/").join(crate::install::DETECTED));
    // This machine's hardware file and software: as a new machine's, whatever the answers.
    let answers = Answers { host: a.host.clone(), zone: "UTC".into(), user: a.user.clone(), hash: String::new(), remote: Remote::No, key: None };
    let mine = files(&answers, &source.join("templates/config"), image, &hardware, &source.to_string_lossy(), system)?;
    let own = Path::new("/run/torq-adopt");
    let _ = std::fs::remove_dir_all(own);
    std::fs::DirBuilder::new().mode(0o700).create(own)?;
    for (rel, bytes) in mine.iter().filter(|(r, _)| matches!(r.as_str(), "hardware-configuration.nix" | "flake.nix" | "flake.lock")) {
        std::fs::write(own.join(rel), bytes).with_context(|| format!("writing {rel}"))?;
    }
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(PASSWORDS)?;
    let file = Path::new(PASSWORDS).join(&a.user);
    let _ = std::fs::remove_file(&file);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file)?;
    writeln!(f, "{}", a.hash)?;
    // The hardware file is this machine's own, so a driver it names is needed whatever the repository holds.
    print!("{}", notice_before_build(&mine));
    println!();
    let ok = {
        let _p = crate::run::Progress::start("Building this machine's system and switching to it");
        std::process::Command::new(SYSTEMD_RUN)
            .args(broker_run(&["adopt", "--url", &a.url, "--own", "/run/torq-adopt", "--head", &a.head, "--tip", &a.tip, "--user", &a.user], metal()))
            .status()
            .context("running the broker")?
            .success()
    };
    if !ok {
        let log = broker_log();
        bail!("the repository was not adopted:\n{}", cause(&log).lines().map(crate::history::clean).collect::<Vec<_>>().join("\n"));
    }
    Ok(())
}

fn ask() -> Result<Answers> {
    let host = until(|| line("Machine name", "torq"), |h| valid_host(h).map(|()| h.to_string()))?;
    let zone = until(|| line("Time zone", "UTC"), |z| valid_zone(z, Path::new("/etc/zoneinfo")).map(|()| z.to_string()))?;
    let user = until(|| line("Your user name", ""), |u| valid_user(u).map(|()| u.to_string()))?;
    let hash = loop {
        let p = secret("Password")?;
        if p.chars().count() < 8 {
            println!("  At least 8 characters, please.");
            continue;
        }
        if secret("Password again")? != p {
            println!("  They differ; once more.");
            continue;
        }
        break hash(&p)?;
    };
    println!("\nLogging in from other machines (SSH):\n  1  not at all\n  2  with your password\n  3  with an SSH key\n  4  with either");
    let remote = until(
        // Not at all unless asked for (SECURITY-MODEL: keys only unless passwords are set; audit of
        // 2026-11-01, N7): Enter turns nothing on.
        || line("Choose", "1"),
        |c| match c {
            "1" => Ok(Remote::No),
            "2" => Ok(Remote::Password),
            "3" => Ok(Remote::Key),
            "4" => Ok(Remote::Both),
            _ => bail!("1, 2, 3 or 4"),
        },
    )?;
    let key = if matches!(remote, Remote::Key | Remote::Both) { Some(until(|| line("Your SSH public key (paste one line)", ""), valid_key)?) } else { None };
    let a = Answers { host, zone, user, hash, remote, key };
    let how = match a.remote {
        Remote::No => "not from other machines",
        Remote::Password => "SSH with your password",
        Remote::Key => "SSH with your key",
        Remote::Both => "SSH with your password or key",
    };
    println!("\n  machine {}, time zone {}, user {}, logging in: {how}", a.host, a.zone, a.user);
    if !confirm("Set up the machine with these? (yes / no)")? {
        return ask();
    }
    Ok(a)
}

/// Write the configuration and the password, and hand them to the broker.
fn apply(a: &Answers) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let image = Path::new(IMAGE);
    let source = std::fs::canonicalize(image.join("source")).context("the image's own TorqOS")?;
    let system = match std::env::consts::ARCH {
        "aarch64" => "aarch64-linux",
        "x86_64" => "x86_64-linux",
        other => bail!("TorqOS is not built for {other}"),
    };
    let hardware = hardware_file(image, &Path::new("/").join(crate::install::DETECTED));
    let files = files(a, &source.join("templates/config"), image, &hardware, &source.to_string_lossy(), system)?;
    // The password first, outside the repo, readable by the system only: a new file (whatever was
    // there before, a link included, is gone first).
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(PASSWORDS)?;
    let file = Path::new(PASSWORDS).join(&a.user);
    let _ = std::fs::remove_file(&file);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file)?;
    writeln!(f, "{}", a.hash)?;
    for (rel, bytes) in &files {
        let p = Path::new(REPO).join(rel);
        std::fs::DirBuilder::new().recursive(true).mode(0o755).create(p.parent().unwrap_or(Path::new(REPO)))?;
        std::fs::write(&p, bytes).with_context(|| format!("writing {}", p.display()))?;
    }
    register_carried(&Path::new("/").join(crate::install::REGISTRATION))?;
    // Said before the build, which would otherwise fetch it, or fail offline, without a word (ADR-048 5).
    print!("{}", notice_before_build(&files));
    // The broker as a service of its own, not a child of this console program: the switch starts the
    // console's login prompt, which takes the console from setup (and stops this unit) — the broker
    // finishes regardless, and records change #1.
    println!();
    let ok = {
        let _p = crate::run::Progress::start("Building this machine's system and switching to it");
        std::process::Command::new(SYSTEMD_RUN)
            .args(broker_run(&["setup"], metal()))
            .status()
            .context("running the broker")?
            .success()
    };
    if !ok {
        let log = broker_log();
        bail!("the new configuration did not build:\n{}", cause(&log));
    }
    Ok(())
}

/// Whether this is real hardware (`systemd-detect-virt` finds no virtual machine or container).
fn metal() -> bool {
    std::process::Command::new("/run/current-system/sw/bin/systemd-detect-virt").arg("--quiet").status().is_ok_and(|s| !s.success())
}

/// systemd-run's arguments for the broker's setup or adoption (`args`), as a unit of its own: the switch
/// to the new system starts the console's login prompt, which stops setup's unit, and the broker finishes
/// regardless. On real hardware (`metal`) that unit then restarts the machine into what it built (ADR-048,
/// amended): the image's boot had no firmware, so drivers that wanted it (graphics, Wi-Fi) gave up, and only
/// a new boot loads them. Setup itself cannot: by then the switch has stopped it.
fn broker_run(args: &[&str], metal: bool) -> Vec<String> {
    let mut v: Vec<String> = ["--wait", "--collect", "--quiet", &format!("--unit={BROKER_UNIT}"), "--property=StandardOutput=journal", "--property=StandardError=journal"].iter().map(|s| s.to_string()).collect();
    if metal {
        v.extend(["/run/current-system/sw/bin/sh".to_string(), "-c".to_string(), RESTART_AFTER.to_string(), BROKER.to_string()]);
    } else {
        v.push(BROKER.to_string());
    }
    v.extend(args.iter().map(|s| s.to_string()));
    v
}

/// The broker (`$0`, its arguments `$@`), then, if it succeeded, a restart: what the console says, a few
/// seconds to read it, and the restart. The broker's own exit status otherwise.
const RESTART_AFTER: &str = "\"$0\" \"$@\" || exit; echo 'TorqOS is set up: restarting into it.' > /dev/console; sleep 5; exec /run/current-system/sw/bin/systemctl reboot";

/// The broker's log of this setup (its unit's journal): enough of it to hold the cause, which Nix
/// prints before its summary, not after.
fn broker_log() -> String {
    std::process::Command::new(JOURNALCTL)
        .args(["-u", BROKER_UNIT, "-o", "cat", "-n", "400", "--no-pager"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// What to show of a failed build's log: from the first error on (which derivation failed, and the
/// last lines of its own log, which Nix prints with it), at most `CAUSE_LINES`; with no error line,
/// the log's end.
fn cause(log: &str) -> String {
    const CAUSE_LINES: usize = 24;
    let lines: Vec<&str> = log.trim_end().lines().collect();
    let from = lines.iter().position(|l| l.trim_start().starts_with("error:")).unwrap_or(lines.len().saturating_sub(12));
    let shown = &lines[from..lines.len().min(from + CAUSE_LINES)];
    let more = lines.len() - from - shown.len();
    let mut out = shown.join("\n");
    if more > 0 {
        out.push_str(&format!("\n({more} more lines: journalctl -u {BROKER_UNIT})"));
    }
    out
}

/// What the installer copied onto this disk for the first build (ADR-048 5, install.rs `carry`): its
/// registration (`reg`) loaded into this disk's Nix database, so change #1 builds from it with no
/// network. Once: the file goes after. None (an image, not an install from the ISO), nothing to do.
fn register_carried(reg: &Path) -> Result<()> {
    if !reg.is_file() {
        return Ok(());
    }
    let f = std::fs::File::open(reg).with_context(|| format!("reading {}", reg.display()))?;
    let o = std::process::Command::new(NIX_STORE).arg("--load-db").stdin(f).output().context("running nix-store")?;
    if !o.status.success() {
        bail!("registering what the installer copied for the first build: {}", String::from_utf8_lossy(&o.stderr).trim());
    }
    std::fs::remove_file(reg).with_context(|| format!("removing {}", reg.display()))
}

/// Ask until `check` takes the answer, saying why it did not.
pub(crate) fn until<T>(mut ask: impl FnMut() -> Result<String>, check: impl Fn(&str) -> Result<T>) -> Result<T> {
    loop {
        match check(&ask()?) {
            Ok(v) => return Ok(v),
            Err(e) => println!("  {e:#}"),
        }
    }
}

/// One answer, `default` if none is typed.
fn line(question: &str, default: &str) -> Result<String> {
    line_under(&welcome, question, default)
}

/// A yes or no answer, asked until it is one: "y" or "yes" is yes, "n" or "no" is no.
fn confirm(question: &str) -> Result<bool> {
    loop {
        match line(question, "yes")?.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => println!("  Please answer yes or no."),
        }
    }
}

/// One answer under `heading` (shown again if the console is taken over: `asked`), `default` if
/// none is typed.
pub(crate) fn line_under(heading: &dyn Fn() -> String, question: &str, default: &str) -> Result<String> {
    asked(heading, &if default.is_empty() { format!("{question}: ") } else { format!("{question} [{default}]: ") })?;
    let mut s = String::new();
    if std::io::stdin().lock().read_line(&mut s)? == 0 {
        bail!("the console closed");
    }
    let s = s.trim();
    Ok(if s.is_empty() { default.to_string() } else { s.to_string() })
}

/// A secret, not shown as it is typed.
fn secret(question: &str) -> Result<String> {
    let _hidden = crate::shell::Echo::set(false);
    asked(&welcome, &format!("{question}: "))?;
    let mut s = String::new();
    if std::io::stdin().lock().read_line(&mut s)? == 0 {
        bail!("the console closed");
    }
    println!();
    Ok(s.trim_end_matches(['\n', '\r']).to_string())
}

/// The welcome, under TorqOS's wordmark when the system has one.
fn welcome() -> String {
    match std::fs::read_to_string(BANNER) {
        Ok(banner) => format!("{}\n  TorqOS {}\n\n{WELCOME}", banner.trim_end(), env!("CARGO_PKG_VERSION")),
        Err(_) => format!("TorqOS {}\n\n{WELCOME}", env!("CARGO_PKG_VERSION")),
    }
}

/// Ask, and wait until an answer is typed. A graphics driver loading late (bochs-drm on QEMU's
/// standard VGA, seconds into setup; a GPU's on real hardware) takes the console over, and what was on
/// the screen may be lost — the question with it, leaving a screen that asks nothing. Such a console
/// changes size (VGA text's 80x25 to the framebuffer's), so while waiting a size change means the
/// question is shown again, under `heading`. (Not timed to the driver: nothing tells whether one is
/// coming, or when.) A console hands over one line a read, so nothing typed sits unread in stdin's
/// buffer while this waits on the terminal itself.
fn asked(heading: &dyn Fn() -> String, prompt: &str) -> Result<()> {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    let stdin = std::io::stdin();
    let size = || rustix::termios::tcgetwinsize(&stdin).ok().map(|w| (w.ws_row, w.ws_col));
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut was = size();
    loop {
        let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
        if poll(&mut fds, Some(&Timespec { tv_sec: 0, tv_nsec: 500_000_000 }))? > 0 {
            return Ok(());
        }
        let now = size();
        if now != was {
            was = now;
            print!("\n{}\n\n{prompt}", heading());
            std::io::stdout().flush()?;
        }
    }
}

/// A password as NixOS reads it: SHA-512 crypt, with many rounds (slow to guess, quick to check
/// once). `request system password` uses the same.
pub fn hash(password: &str) -> Result<String> {
    let params = sha_crypt::Sha512Params::new(200_000).map_err(|e| anyhow::anyhow!("hashing the password: {e:?}"))?;
    sha_crypt::sha512_simple(password, &params).map_err(|e| anyhow::anyhow!("hashing the password: {e:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answers(remote: Remote, key: Option<&str>) -> Answers {
        Answers { host: "web-01".into(), zone: "UTC".into(), user: "alice".into(), hash: "$6$x$y".into(), remote, key: key.map(String::from) }
    }

    #[test]
    fn answers_are_checked() {
        valid_host("web-01").unwrap();
        for bad in ["", "-a", "a-", "Web", "a.b", "a b", &"a".repeat(64)] {
            assert!(valid_host(bad).is_err(), "{bad:?}");
        }
        let zones = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(zones.path().join("Europe")).unwrap();
        std::fs::write(zones.path().join("Europe/Berlin"), "").unwrap();
        valid_zone("Europe/Berlin", zones.path()).unwrap();
        for bad in ["Europe/Nowhere", "../etc/passwd", "/etc/passwd", "Europe", ""] {
            assert!(valid_zone(bad, zones.path()).is_err(), "{bad:?}");
        }
        valid_user("alice").unwrap();
        for bad in ["root", "Alice", "1x", "a b", "nobody", ""] {
            assert!(valid_user(bad).is_err(), "{bad:?}");
        }
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBvgBOByqNMQxVNX1cIbQG/J5i0lGrLOjoNzyapKOo5G alice@laptop";
        assert_eq!(valid_key(&format!("  {key}\n")).unwrap(), key);
        // Shaped like a key, but not one (the audit's): OpenSSH says so.
        for bad in ["ssh-ed25519 AAAAAAAAAAAAAAAA", "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGtorq alice@laptop", "ssh-dss AAAAB3NzaC1kc3MAAACBAx", "hello", "ssh-ed25519", "ssh-ed25519 not*base64*at-all!"] {
            assert!(valid_key(bad).is_err(), "{bad:?}");
        }
    }

    /// The files are TorqOS's template with the answers: TorqOS from the image's store path, the
    /// machine's platform, SSH as chosen, the password nowhere in them, flake.nix last.
    #[test]
    fn the_config_repo_from_the_template() {
        // Read where the repo is (the dev shell); the package's own build has only cli/, and skips it.
        let template = Path::new(env!("CARGO_MANIFEST_DIR")).join("../templates/config");
        if !template.join("flake.nix").exists() {
            return;
        }
        let image = tempfile::tempdir().unwrap();
        std::fs::write(image.path().join("flake.lock"), "{\"lock\":1}\n").unwrap();
        std::fs::write(image.path().join("hardware-configuration.nix"), "{ ... }: { }\n").unwrap();
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGtorq alice@laptop";
        let src = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-source";
        let f = files(&answers(Remote::Both, Some(key)), &template, image.path(), &image.path().join("hardware-configuration.nix"), src, "x86_64-linux").unwrap();
        let get = |name: &str| String::from_utf8(f.iter().find(|(p, _)| p == name).unwrap_or_else(|| panic!("{name}")).1.clone()).unwrap();
        assert_eq!(f.last().unwrap().0, "flake.nix", "written last: setup runs while it is missing");
        let flake = get("flake.nix");
        assert!(flake.contains(&format!("torq.url = \"path:{src}\";")) && flake.contains("system = \"x86_64-linux\";"), "{flake}");
        assert_eq!(crate::software::source_of(&flake), Some(format!("path:{src}")));
        assert!(!crate::software::writable_folder(&format!("path:{src}")), "a store path: any machine's");
        assert!(hash("correct horse").unwrap().starts_with("$6$rounds=200000$"), "slow to guess");
        assert_eq!(serde_json::from_str::<serde_json::Value>(&get("nixos/torq.json")).unwrap(), json!({ "user": "alice" }));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&get("system/host.json")).unwrap(), json!({ "host-name": "web-01", "time-zone": "UTC" }));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&get("nixos/services.json")).unwrap(), json!({ "openssh": { "enable": true, "settings": { "PasswordAuthentication": true } } }));
        assert!(get("nixos/users.json").contains(key));
        assert_eq!(get("flake.lock"), "{\"lock\":1}\n");
        assert!(f.iter().all(|(_, b)| !String::from_utf8_lossy(b).contains("$6$")), "the password is never in the repo");
        // No remote login: no SSH at all; a key only: no passwords over SSH.
        let none = files(&answers(Remote::No, None), &template, image.path(), &image.path().join("hardware-configuration.nix"), "/nix/store/abc-source", "aarch64-linux").unwrap();
        assert!(none.iter().all(|(p, _)| p != "nixos/services.json" && p != "nixos/users.json"));
        let keyed = files(&answers(Remote::Key, Some(key)), &template, image.path(), &image.path().join("hardware-configuration.nix"), "/nix/store/abc-source", "aarch64-linux").unwrap();
        let services = &keyed.iter().find(|(p, _)| p == "nixos/services.json").unwrap().1;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(services).unwrap(), json!({ "openssh": { "enable": true } }), "keys only: NixOS's SSH, as TorqOS sets it up");
    }

    /// Installed from the ISO, the machine's own hardware (what the installer detected) is the one
    /// in its config repo; installed from the image, the image's (ADR-031).
    #[test]
    fn the_detected_hardware_over_the_images() {
        let image = tempfile::tempdir().unwrap();
        std::fs::write(image.path().join("hardware-configuration.nix"), "# the image's\n").unwrap();
        let detected = image.path().join("install/hardware-configuration.nix");
        assert_eq!(hardware_file(image.path(), &detected), image.path().join("hardware-configuration.nix"), "none detected: the image's");
        std::fs::create_dir_all(detected.parent().unwrap()).unwrap();
        std::fs::write(&detected, "# detected\n").unwrap();
        assert_eq!(hardware_file(image.path(), &detected), detected, "detected: that one");
        std::fs::remove_file(&detected).unwrap();
        std::fs::create_dir(&detected).unwrap();
        assert_eq!(hardware_file(image.path(), &detected), image.path().join("hardware-configuration.nix"), "only a file counts");
    }

    /// A hardware file that names a driver from outside the kernel is one the first build needs the
    /// network for; one that names none, or has no such line (the image's), is not.
    #[test]
    fn drivers_the_installer_does_not_carry() {
        let file = |named: &str| format!("{{ config, ... }}:\n{{\n  boot.kernelModules = [ \"kvm-intel\" \"wl\" ];\n  boot.extraModulePackages = [{named}];\n}}\n");
        assert_eq!(own_drivers(&file(" config.boot.kernelPackages.broadcom_sta ")).as_deref(), Some("config.boot.kernelPackages.broadcom_sta"));
        assert_eq!(own_drivers(&file(" ")), None);
        assert_eq!(own_drivers("{ ... }: { }\n"), None);
    }

    /// What setup and adopt say before a build, from the hardware file among the files they write: a
    /// driver the installer does not carry needs the network; Broadcom's unfree one fails with or without
    /// one, and does not say a network would help. No driver, no hardware file: nothing said.
    #[test]
    fn the_driver_sentence() {
        let hw = |named: &str| vec![("hardware-configuration.nix".to_string(), format!("{{ ... }}:\n{{\n  boot.extraModulePackages = [{named}];\n}}\n").into_bytes())];
        let other = driver_notice(&hw(" config.boot.kernelPackages.v4l2loopback ")).unwrap();
        assert!(other.contains("v4l2loopback") && other.contains("needs the network"), "{other}");
        let broadcom = driver_notice(&hw(" config.boot.kernelPackages.broadcom_sta ")).unwrap();
        assert!(broadcom.contains("broadcom_sta") && broadcom.contains("not free software") && broadcom.contains("with a network or without one"), "{broadcom}");
        assert!(!broadcom.contains("needs the network"), "{broadcom}");
        assert_eq!(driver_notice(&hw(" ")), None);
        assert_eq!(driver_notice(&[("flake.nix".to_string(), b"boot.extraModulePackages = [ x ];".to_vec())]), None, "only the hardware file is read");
    }

    /// The summary of an adopted configuration on development mode: set in the tree, said; attached Nix files,
    /// said to be unread; neither, nothing.
    #[test]
    fn development_mode_in_the_summary() {
        use serde_json::json;
        assert!(dev_notes(&json!({"dev": false, "files": []})).is_empty());
        let tree = dev_notes(&json!({"dev": true, "files": []}));
        assert_eq!(tree.len(), 1);
        assert!(tree[0].contains("turns development mode on"));
        let attached = dev_notes(&json!({"dev": false, "files": ["extra.nix"]}));
        assert_eq!(attached.len(), 1);
        assert!(attached[0].contains("not read for development mode"));
        assert_eq!(dev_notes(&json!({"dev": true, "files": ["extra.nix"]})).len(), 2);
    }

    /// A setup started over offers the network again to a machine that had none, and leaves one that had.
    #[test]
    fn a_new_start_offers_wifi_again_only_when_offline() {
        let mut asked = 0;
        assert!(!network_again(false, || { asked += 1; Ok(false) }).unwrap());
        assert!(network_again(false, || { asked += 1; Ok(true) }).unwrap(), "joined this time");
        assert_eq!(asked, 2);
        assert!(network_again(true, || panic!("already online")).unwrap());
        assert!(network_again(false, || bail!("no console")).is_err());
    }

    /// The loop's own use of it: the first pass asks nothing (the step has just run) whatever the
    /// state, every later pass shows the welcome, and offers the network only if there is none.
    #[test]
    fn the_loop_offers_wifi_from_its_second_pass() {
        let (mut shown, mut asked) = (0, 0);
        let mut first = true;
        assert!(!offer_network(&mut first, false, || shown += 1, || { asked += 1; Ok(true) }).unwrap());
        assert!(!first);
        assert_eq!((shown, asked), (0, 0), "not on the first pass");
        assert!(offer_network(&mut first, false, || shown += 1, || { asked += 1; Ok(true) }).unwrap(), "offline: offered, joined");
        assert_eq!((shown, asked), (1, 1));
        assert!(offer_network(&mut first, true, || shown += 1, || { asked += 1; Ok(false) }).unwrap(), "online: kept");
        assert_eq!((shown, asked), (2, 1), "the welcome again, no question");
    }

    /// What adopt prints from the files it really writes (`files`, with a hardware file that names a
    /// driver), and the same for setup's; none for a plain hardware file.
    #[test]
    fn adopt_prints_the_driver_sentence_from_its_files() {
        let template = Path::new(env!("CARGO_MANIFEST_DIR")).join("../templates/config");
        if !template.join("flake.nix").exists() {
            return;
        }
        let image = tempfile::tempdir().unwrap();
        std::fs::write(image.path().join("flake.lock"), "{\"lock\":1}\n").unwrap();
        let hw = image.path().join("hardware-configuration.nix");
        let answers = Answers { host: "box".into(), zone: "UTC".into(), user: "alice".into(), hash: String::new(), remote: Remote::No, key: None };
        let mine = |text: &str| {
            std::fs::write(&hw, text).unwrap();
            files(&answers, &template, image.path(), &hw, "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-source", "x86_64-linux").unwrap()
        };
        assert_eq!(notice_before_build(&mine("{ ... }: { }\n")), "");
        let said = notice_before_build(&mine("{ ... }:\n{\n  boot.extraModulePackages = [ config.boot.kernelPackages.broadcom_sta ];\n}\n"));
        assert!(said.starts_with('\n') && said.ends_with(".\n") && said.contains("broadcom_sta") && said.contains("not free software"), "{said:?}");
    }
}

/// Two first configurations as setup writes them (`files`), from hardware files as the installer writes
/// them (`install::hardware_file`): every answer setup takes different between them, and the hardware
/// too — an AMD laptop with Wi-Fi, SSH by key; an Intel desktop, no Wi-Fi, no SSH. The derivations that
/// differ between the two are the ones a first boot may build; the image carries their other inputs
/// (ADR-048 5, hosts/image/first-build.nix). Kept in hosts/image/first-build/, checked here: they must be
/// what setup writes today. `TORQ_WRITE_FIXTURES=1 cargo test first_configurations` writes them again.
#[cfg(test)]
mod first_configurations {
    use super::*;
    use crate::install::{hardware_file, Found};

    const AMD: &str = "# Do not modify this file!  It was generated by 'nixos-generate-config'\n\
# and may be overwritten by future invocations.  Please make changes\n\
# to /etc/nixos/configuration.nix instead.\n\
{ config, lib, pkgs, modulesPath, ... }:\n\
\n\
{\n\
  imports =\n\
    [ (modulesPath + \"/installer/scan/not-detected.nix\")\n\
    ];\n\
\n\
  boot.initrd.availableKernelModules = [ \"nvme\" \"xhci_pci\" \"thunderbolt\" \"usb_storage\" \"sd_mod\" \"sdhci_pci\" ];\n\
  boot.initrd.kernelModules = [ ];\n\
  boot.kernelModules = [ \"kvm-amd\" ];\n\
  boot.extraModulePackages = [ ];\n\
\n\
  networking.useDHCP = lib.mkDefault true;\n\
\n\
  nixpkgs.hostPlatform = lib.mkDefault \"x86_64-linux\";\n\
  hardware.cpu.amd.updateMicrocode = lib.mkDefault config.hardware.enableRedistributableFirmware;\n\
}\n";

    /// A KVM guest, as nixos-generate-config writes one (the installer test's machine is one).
    const QEMU: &str = "# Do not modify this file!  It was generated by 'nixos-generate-config'\n\
# and may be overwritten by future invocations.  Please make changes\n\
# to /etc/nixos/configuration.nix instead.\n\
{ config, lib, pkgs, modulesPath, ... }:\n\
\n\
{\n\
  imports =\n\
    [ (modulesPath + \"/profiles/qemu-guest.nix\")\n\
    ];\n\
\n\
  boot.initrd.availableKernelModules = [ \"ahci\" \"xhci_pci\" \"virtio_pci\" \"virtio_scsi\" \"sr_mod\" \"virtio_blk\" ];\n\
  boot.initrd.kernelModules = [ ];\n\
  boot.kernelModules = [ \"kvm-amd\" ];\n\
  boot.extraModulePackages = [ ];\n\
\n\
  networking.useDHCP = lib.mkDefault true;\n\
\n\
  nixpkgs.hostPlatform = lib.mkDefault \"x86_64-linux\";\n\
}\n";

    const INTEL: &str = "# Do not modify this file!  It was generated by 'nixos-generate-config'\n\
# and may be overwritten by future invocations.  Please make changes\n\
# to /etc/nixos/configuration.nix instead.\n\
{ config, lib, pkgs, modulesPath, ... }:\n\
\n\
{\n\
  imports =\n\
    [ (modulesPath + \"/installer/scan/not-detected.nix\")\n\
    ];\n\
\n\
  boot.initrd.availableKernelModules = [ \"xhci_pci\" \"ahci\" \"usbhid\" \"usb_storage\" \"sd_mod\" ];\n\
  boot.initrd.kernelModules = [ ];\n\
  boot.kernelModules = [ \"kvm-intel\" ];\n\
  boot.extraModulePackages = [ ];\n\
\n\
  networking.useDHCP = lib.mkDefault true;\n\
\n\
  nixpkgs.hostPlatform = lib.mkDefault \"x86_64-linux\";\n\
  hardware.cpu.intel.updateMicrocode = lib.mkDefault config.hardware.enableRedistributableFirmware;\n\
}\n";

    #[test]
    fn first_configurations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let template = root.join("templates/config");
        // The package's own build has only cli/, and skips it (as the_config_repo_from_the_template).
        if !template.join("flake.nix").exists() {
            return;
        }
        let file_systems = std::fs::read_to_string(root.join("hosts/installer/file-systems.nix")).unwrap();
        let write = std::env::var_os("TORQ_WRITE_FIXTURES").is_some();
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGtorqfirstbuildfixturekeyonlyxxxxxxxxxxxx owner@laptop";
        // Three kinds of machine, two of each: within a kind, everything that is each machine's own differs
        // (names, the time zone, the key, the drivers detected); the kind does not. Between them, every
        // answer setup offers is had by some kind: AMD and Intel, Wi-Fi and none, SSH not at all, by key,
        // by password (which brings sshguard). What differs within a kind is built at a first boot; the rest
        // is carried built. Probes (`probe-*`) are machines no kind is — the owner's Zenbook as setup made
        // it, other mixes, a VM — which checks.first-build-offline proves build from what is carried.
        let amd2 = AMD.replace("\"nvme\" \"xhci_pci\" \"thunderbolt\" \"usb_storage\" \"sd_mod\" \"sdhci_pci\"", "\"nvme\" \"xhci_pci\" \"usbhid\" \"uas\" \"sd_mod\"");
        let intel2 = INTEL.replace("\"xhci_pci\" \"ahci\" \"usbhid\" \"usb_storage\" \"sd_mod\"", "\"vmd\" \"xhci_pci\" \"ahci\" \"nvme\" \"usb_storage\" \"sd_mod\" \"rtsx_pci_sdmmc\"");
        let intel3 = INTEL.replace("\"xhci_pci\" \"ahci\" \"usbhid\" \"usb_storage\" \"sd_mod\"", "\"xhci_pci\" \"thunderbolt\" \"nvme\" \"usb_storage\" \"sd_mod\"");
        let intel4 = INTEL.replace("\"xhci_pci\" \"ahci\" \"usbhid\" \"usb_storage\" \"sd_mod\"", "\"xhci_pci\" \"nvme\" \"usbhid\" \"sdhci_pci\"");
        assert!(amd2 != AMD && intel2 != INTEL && intel3 != INTEL && intel4 != INTEL, "each machine of a kind has its own drivers");
        let key2 = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGtorqfirstbuildfixturekeytwoxxxxxxxxxxxxxx carol@desk";
        let ans = |host: &str, zone: &str, user: &str, remote: Remote, key: Option<&str>| Answers { host: host.into(), zone: zone.into(), user: user.into(), hash: "$6$x$y".into(), remote, key: key.map(String::from) };
        let wifi = || Found { wireless: true };
        let none = || Found { wireless: false };
        let cases = [
            ("amd-wifi-1", AMD.to_string(), wifi(), ans("laptop", "Europe/Berlin", "alice", Remote::Key, Some(key))),
            ("amd-wifi-2", amd2, wifi(), ans("zen-16", "America/Chicago", "carol", Remote::Key, Some(key2))),
            ("intel-1", INTEL.to_string(), none(), ans("desk-2", "UTC", "bob", Remote::No, None)),
            ("intel-2", intel2, none(), ans("office", "Asia/Tokyo", "dave", Remote::No, None)),
            ("intel-wifi-pw-1", intel3, wifi(), ans("thinkpad", "Europe/London", "erin", Remote::Password, None)),
            ("intel-wifi-pw-2", intel4, wifi(), ans("xps-13", "Australia/Sydney", "frank", Remote::Both, Some(key))),
            // Probes: what a person really answers.
            ("probe-zenbook", AMD.to_string(), wifi(), ans("torqlaptop", "UTC", "cwdavis", Remote::Password, None)),
            ("probe-amd-desk", AMD.replace("\"thunderbolt\" ", ""), none(), ans("tower", "America/New_York", "gina", Remote::Both, Some(key2))),
            ("probe-intel-laptop", INTEL.to_string(), wifi(), ans("notebook", "UTC", "hal", Remote::Key, Some(key))),
            ("probe-vm", QEMU.to_string(), none(), ans("server-1", "UTC", "ops", Remote::Password, None)),
        ];
        let mut stale = vec![];
        for (name, detected, found, a) in cases {
            let image = tempfile::tempdir().unwrap();
            std::fs::write(image.path().join("flake.lock"), "{}\n").unwrap();
            let hw = image.path().join("hardware-configuration.nix");
            std::fs::write(&hw, hardware_file(&detected, &found, &file_systems).unwrap()).unwrap();
            let dir = root.join("hosts/image/first-build").join(name);
            // Not the flake: the image's build calls mkSystem on the folder itself (its lock is the image's).
            for (path, bytes) in files(&a, &template, image.path(), &hw, "/nix/store/00000000000000000000000000000000-source", "x86_64-linux").unwrap() {
                if path == "flake.nix" || path == "flake.lock" {
                    continue;
                }
                let at = dir.join(&path);
                if write {
                    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                    std::fs::write(&at, &bytes).unwrap();
                } else if std::fs::read(&at).ok().as_deref() != Some(&bytes[..]) {
                    stale.push(at.display().to_string());
                }
            }
        }
        assert!(stale.is_empty(), "hosts/image/first-build/ is not what setup writes; run TORQ_WRITE_FIXTURES=1 cargo test first_configurations: {stale:?}");
    }
}

#[cfg(test)]
mod cause_of_a_failure {
    use super::cause;

    /// A failed build shows its first error and what follows it — the derivation and its own log —
    /// not the summary Nix ends with; without an error line, the log's end.
    #[test]
    fn the_first_error_and_what_follows() {
        let mut log: Vec<String> = (0..50).map(|i| format!("building something {i}")).collect();
        log.push("error: builder for '/nix/store/x-sshguard-2.5.1.drv' failed with exit code 1;".into());
        log.push("       last 10 log lines:".into());
        log.push("       > configure: error: no C compiler".into());
        log.extend((0..40).map(|i| format!("error: Cannot build ... {i}")));
        let shown = cause(&log.join("\n"));
        assert!(shown.starts_with("error: builder for '/nix/store/x-sshguard-2.5.1.drv'"), "{shown}");
        assert!(shown.contains("no C compiler"), "{shown}");
        assert!(shown.lines().count() <= 25 && shown.ends_with("more lines: journalctl -u torq-setup-broker)"), "{shown}");
        let quiet: String = (0..30).map(|i| format!("line {i}\n")).collect();
        assert_eq!(cause(&quiet).lines().next(), Some("line 18"), "no error: the last 12");
    }
}

#[cfg(test)]
mod restart_after_setup {
    use super::*;

    /// On real hardware the broker's unit restarts the machine after a setup that succeeded, never after one
    /// that failed (its status kept); in a VM the broker runs alone.
    #[test]
    fn the_broker_unit_restarts_only_real_hardware_and_only_on_success() {
        let vm = broker_run(&["setup"], false);
        assert_eq!(&vm[vm.len() - 2..], [BROKER, "setup"]);
        assert!(!vm.iter().any(|a| a.contains("reboot")));
        let metal = broker_run(&["adopt", "--url", "u"], true);
        let at = metal.iter().position(|a| a == "-c").unwrap();
        assert_eq!(metal[at + 1], RESTART_AFTER);
        assert_eq!(&metal[at + 2..], [BROKER, "adopt", "--url", "u"], "the broker is $0, its arguments $@");
        assert!(metal.iter().any(|a| a == &format!("--unit={BROKER_UNIT}")));
        // A failed broker: its status, and no restart (nothing after `|| exit` runs).
        let st = std::process::Command::new("sh").args(["-c", RESTART_AFTER, "false"]).status().unwrap();
        assert_eq!(st.code(), Some(1));
    }
}
