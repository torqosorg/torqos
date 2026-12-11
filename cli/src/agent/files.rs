//! Person-side execution of agent file requests (ADR-064).
//!
//! `torq-agent-<person>` has no OS access to `/home/<person>` (`ProtectHome=true`). When the internal agent
//! calls `read_file` or `edit_file` on a path inside the person's home, it sends `Event::FileRequest` over
//! `/run/torq-agent/<person>.sock`. The person's own client (`torq ask`, `torq-agent-ui`, `torq-agent-applet`)
//! checks the request first (`check`: refused requests never reach the person), shows the person exactly what it
//! would do, every line of it, and — only if they say yes — performs that single bounded read or edit as `<person>`.
//!
//! Where the path really leads is what is judged: the file, or for a new one its folder, resolved through every link,
//! must stay in the home and be neither sensitive (`~/.ssh` …) nor, for an edit, a file that runs as the person
//! (anything hidden, `~/bin`, an executable file). An edit replaces one exact, unique piece of text in a plain file, or
//! makes a new file; it never replaces a file that is there whole.

use anyhow::{bail, Context, Result};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use torq_wire::agent::{runs_as_person, sensitive_home_path, FileOp, MAX_FILE_BYTES, MAX_PATH};

/// A request checked: the file as named, where it really is, and what is there now.
#[derive(Debug)]
pub struct Checked {
    /// The home, every link resolved: where each step of the doing starts (`folder_of`).
    home: PathBuf,
    /// The path relative to the home, as shown to the person (`~/<rel>`).
    pub rel: String,
    /// Where it really is, relative to the home (every link resolved): said where it is not `rel`.
    real: String,
    /// What the file holds now (for an edit of an existing file), none for a new one.
    current: Option<String>,
    /// Its permission bits, kept on an edit.
    mode: Option<u32>,
}

/// The request's path, relative to the home: `~/…` or `<home>/…`, with no `..` and nothing that is not a name.
fn relative(home: &Path, req_path: &str) -> Result<Vec<String>> {
    if req_path.len() > MAX_PATH || req_path.contains('\0') {
        bail!("the path is longer than {MAX_PATH} bytes, or not a path");
    }
    let home_str = home.to_string_lossy();
    let rel_raw = if let Some(r) = req_path.strip_prefix("~/") {
        r
    } else if let Some(r) = req_path.strip_prefix(&format!("{home_str}/")) {
        r
    } else {
        bail!("path {req_path:?} is not inside your home directory");
    };
    let mut parts = Vec::new();
    for c in Path::new(rel_raw).components() {
        match c {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => bail!("path {req_path:?} may not contain `..`"),
        }
    }
    if parts.is_empty() {
        bail!("path {req_path:?} names your home directory itself, not a file");
    }
    Ok(parts)
}

/// Judge a path relative to the home: sensitive folders never; for an edit, nothing that runs as the person.
fn judge(rel: &str, op: FileOp) -> Result<()> {
    if sensitive_home_path(rel) {
        bail!("~/{rel} is in a folder where keys, sign-ins or TorqOS's own settings are kept: your agent may not have it");
    }
    if op == FileOp::Edit && runs_as_person(rel) {
        bail!("~/{rel} is a hidden file or folder, or in ~/bin: what is there can run as you, so your agent may not edit it (you can, yourself)");
    }
    Ok(())
}

/// Check a request before the person is asked: where the path really leads (every link resolved), and that the agent may
/// have it. For an edit, also that it can be done: a new file, or one exact, unique `old_text` in a plain,
/// non-executable file.
pub fn check(home: &Path, op: FileOp, req_path: &str, old_text: Option<&str>, new_text: Option<&str>) -> Result<Checked> {
    use std::os::unix::fs::PermissionsExt;
    let home_canon = home.canonicalize().with_context(|| format!("resolving your home {}", home.display()))?;
    let parts = relative(home, req_path)?;
    let named = parts.join("/");
    judge(&named, op)?;
    let joined = home_canon.join(&named);
    // Where it really is: the file itself if it is there, else the deepest folder on the way that is, and the rest.
    let (real_dir, name) = match std::fs::symlink_metadata(&joined) {
        Ok(m) if m.file_type().is_symlink() => bail!("~/{named} is a link: your agent may not follow it"),
        Ok(_) => (joined.parent().context("no folder")?.canonicalize()?, joined.file_name().context("no name")?.to_owned()),
        Err(_) => {
            let mut ancestor = joined.parent().context("no folder")?.to_path_buf();
            let mut missing = Vec::new();
            while !ancestor.exists() {
                missing.push(ancestor.file_name().context("no name")?.to_owned());
                ancestor = ancestor.parent().context("no folder")?.to_path_buf();
            }
            let mut dir = ancestor.canonicalize()?;
            for m in missing.into_iter().rev() {
                dir.push(m);
            }
            (dir, joined.file_name().context("no name")?.to_owned())
        }
    };
    let target = real_dir.join(&name);
    let real_rel = target.strip_prefix(&home_canon).map_err(|_| anyhow::anyhow!("~/{named} leads outside your home"))?;
    // Where it leads, as text: a name that is not UTF-8 would be walked as another name than the one there.
    let real_rel = real_rel.to_str().with_context(|| format!("~/{named} leads to a folder whose name is not plain text"))?.to_string();
    judge(&real_rel, op)?;
    let meta = std::fs::symlink_metadata(&target).ok();
    if let Some(m) = &meta {
        if !m.is_file() {
            bail!("~/{named} is not a plain file");
        }
        if m.len() > MAX_FILE_BYTES as u64 && op == FileOp::Edit {
            bail!("~/{named} is larger than {} KiB: your agent may not edit it", MAX_FILE_BYTES / 1024);
        }
    }
    if op == FileOp::Read {
        if meta.is_none() {
            bail!("~/{named} is not there");
        }
        return Ok(Checked { home: home_canon.clone(), real: real_rel.clone(), rel: named, current: None, mode: None });
    }
    let old = old_text.unwrap_or("");
    let new = new_text.unwrap_or("");
    if old.len() > MAX_FILE_BYTES || new.len() > MAX_FILE_BYTES {
        bail!("the edit is larger than {} KiB", MAX_FILE_BYTES / 1024);
    }
    let Some(m) = meta else {
        if !old.is_empty() {
            bail!("~/{named} is not there, so there is nothing to replace in it");
        }
        return Ok(Checked { home: home_canon.clone(), real: real_rel.clone(), rel: named, current: None, mode: None });
    };
    let mode = m.permissions().mode();
    if mode & 0o111 != 0 {
        bail!("~/{named} can be run as a program: your agent may not edit it");
    }
    if old.is_empty() {
        bail!("~/{named} is already there: your agent may change a piece of it it names exactly, never replace it whole");
    }
    let current = read_for_edit(open_plain(&target, &named)?, &named)?;
    match current.matches(old).count() {
        0 => bail!("the text your agent wants to replace is not in ~/{named}"),
        1 => {}
        n => bail!("the text your agent wants to replace is in ~/{named} {n} times: it must name one place"),
    }
    Ok(Checked { home: home_canon.clone(), real: real_rel.clone(), rel: named, current: Some(current), mode: Some(mode & 0o7777) })
}

/// A file, opened with no link followed and nothing waited for: by name at the check, by handle at the doing.
fn open_plain(path: &Path, shown: &str) -> Result<std::fs::File> {
    use rustix::fs::OFlags;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)
        .with_context(|| format!("opening ~/{shown}"))
}

/// A file to be edited, read whole and as it is: refused if it is larger than an edit may be or is not UTF-8 text, so
/// that what is written back is the file with one place changed, and nothing else of it altered or cut (the security
/// reader, 2026-12-10).
fn read_for_edit(f: std::fs::File, shown: &str) -> Result<String> {
    anyhow::ensure!(f.metadata()?.is_file(), "~/{shown} is not a plain file");
    let mut buf = Vec::new();
    f.take(MAX_FILE_BYTES as u64 + 1).read_to_end(&mut buf)?;
    anyhow::ensure!(buf.len() <= MAX_FILE_BYTES, "~/{shown} is larger than {} KiB: your agent may not edit it", MAX_FILE_BYTES / 1024);
    String::from_utf8(buf).map_err(|_| anyhow::anyhow!("~/{shown} is not plain text (UTF-8): your agent may not edit it"))
}

fn read_plain(f: std::fs::File, shown: &str) -> Result<String> {
    anyhow::ensure!(f.metadata()?.is_file(), "~/{shown} is not a plain file");
    let mut buf = Vec::new();
    f.take(MAX_FILE_BYTES as u64 + 1).read_to_end(&mut buf)?;
    let cut = buf.len() > MAX_FILE_BYTES;
    buf.truncate(MAX_FILE_BYTES);
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if cut {
        text.push_str(&format!("\n[cut at {} KiB]", MAX_FILE_BYTES / 1024));
    }
    Ok(text)
}

/// What the person is shown before they answer, from what is on the disk: the file, why, and for an edit whether it
/// makes a new file or changes one place in an existing one, with every line it removes and adds. Cleaned of anything
/// that could draw on a terminal.
pub fn prompt_text(c: &Checked, op: FileOp, reason: &str, old_text: Option<&str>, new_text: Option<&str>) -> String {
    let clean = crate::history::clean;
    let p = if c.real == c.rel { clean(&c.rel) } else { format!("{} (which is ~/{})", clean(&c.rel), clean(&c.real)) };
    let r = clean(reason);
    match op {
        FileOp::Read => format!("Your agent asks to READ ~/{p}\n  Why (the agent's words): {r}\nIts content goes to your agent, and to the model's service it asks."),
        FileOp::Edit => {
            let old = old_text.unwrap_or("");
            let new = new_text.unwrap_or("");
            let mut out = match &c.current {
                None => format!("Your agent asks to CREATE a new file ~/{p} ({} lines)\n  Why (the agent's words): {r}\n", new.lines().count()),
                Some(cur) => format!(
                    "Your agent asks to CHANGE one place in ~/{p} (a file of {} lines): {} lines out, {} lines in\n  Why (the agent's words): {r}\n",
                    cur.lines().count(),
                    old.lines().count(),
                    new.lines().count()
                ),
            };
            for line in old.lines() {
                out.push_str(&format!("  - {}\n", clean(line)));
            }
            for line in new.lines() {
                out.push_str(&format!("  + {}\n", clean(line)));
            }
            out.trim_end().to_string()
        }
    }
}

/// How a step beneath the home is taken when the request is carried out: never by a link, never out of the home.
fn beneath() -> rustix::fs::ResolveFlags {
    use rustix::fs::ResolveFlags;
    ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS
}

/// The folder of `real` (relative to `home`, as the check judged it), reached from the home one folder at a time by
/// handle, no link followed: a folder swapped for a link between the question and the answer leads nowhere, and the
/// request fails (the security reader, 2026-12-10). A folder not there is made, beneath the one before, where `make`.
fn folder_of(home: &Path, real: &str, make: bool) -> Result<(rustix::fd::OwnedFd, String)> {
    use rustix::fs::{mkdirat, openat2, Mode, OFlags};
    let mut parts: Vec<&str> = real.split('/').filter(|p| !p.is_empty()).collect();
    let name = parts.pop().context("no name")?.to_string();
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let mut dir = rustix::fs::open(home, flags, Mode::empty()).with_context(|| format!("opening your home {}", home.display()))?;
    for part in parts {
        dir = match openat2(&dir, part, flags, Mode::empty(), beneath()) {
            Ok(d) => d,
            Err(rustix::io::Errno::NOENT) if make => {
                // Made meanwhile by someone else: opened as any other, so a link there is still refused.
                match mkdirat(&dir, part, Mode::from_raw_mode(0o777)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(e) => return Err(e).with_context(|| format!("making a folder on the way to ~/{real}")),
                }
                openat2(&dir, part, flags, Mode::empty(), beneath())?
            }
            Err(e) => return Err(e).with_context(|| format!("~/{real}: a folder on the way is not where it was, or is a link now")),
        };
    }
    Ok((dir, name))
}

/// Carry out a checked request, as the person: read the file, or write the edit beside it under a name of its own
/// and put it in place, keeping the file's permissions. Every step is taken by handle beneath the home, along the
/// path the check judged (`folder_of`).
pub fn execute(c: &Checked, op: FileOp, old_text: Option<&str>, new_text: Option<&str>) -> Result<String> {
    use rustix::fs::{openat2, Mode, OFlags};
    use std::os::unix::fs::PermissionsExt;
    let open_file = |dir: &rustix::fd::OwnedFd, name: &str| -> Result<std::fs::File> {
        let fd = openat2(dir, name, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty(), beneath())
            .with_context(|| format!("opening ~/{}", c.rel))?;
        Ok(std::fs::File::from(fd))
    };
    if op == FileOp::Read {
        let (dir, name) = folder_of(&c.home, &c.real, false)?;
        return read_plain(open_file(&dir, &name)?, &c.rel);
    }
    let (dir, name) = folder_of(&c.home, &c.real, c.current.is_none())?;
    let new = new_text.unwrap_or("");
    let updated = match &c.current {
        None => new.to_string(),
        Some(_) => {
            // Read again, now: what is written is the change to what is there, and the text must still be there once.
            let now = read_for_edit(open_file(&dir, &name)?, &c.rel)?;
            let old = old_text.unwrap_or("");
            if now.matches(old).count() != 1 {
                bail!("~/{} changed while you were asked: nothing was written", c.rel);
            }
            now.replacen(old, new, 1)
        }
    };
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let tmp = format!(".torq-edit-{}-{stamp}", std::process::id());
    let fd = openat2(&dir, tmp.as_str(), OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::from_raw_mode(0o600), beneath())
        .with_context(|| format!("writing beside ~/{}", c.rel))?;
    let mut f = std::fs::File::from(fd);
    let written = (|| -> Result<()> {
        f.write_all(updated.as_bytes())?;
        if let Some(mode) = c.mode {
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        f.sync_all()?;
        // A new file is never put over one made meanwhile; a changed one replaces the file it was read from.
        let flags = if c.current.is_none() { rustix::fs::RenameFlags::NOREPLACE } else { rustix::fs::RenameFlags::empty() };
        rustix::fs::renameat_with(&dir, tmp.as_str(), &dir, name.as_str(), flags)?;
        Ok(())
    })();
    if written.is_err() {
        let _ = rustix::fs::unlinkat(&dir, tmp.as_str(), rustix::fs::AtFlags::empty());
    }
    written.with_context(|| format!("writing ~/{}", c.rel))?;
    Ok(match c.current {
        None => format!("Made ~/{}.", c.rel),
        Some(_) => format!("Changed ~/{}.", c.rel),
    })
}

/// The person's answer to a `FileRequest`, whole: checked first (a refusal never reaches the person), then `ask` is
/// shown what it would do and says yes or no, then, only on yes, it is done. `ask` returns false for no, and for no
/// one to ask or no answer in time.
/// None: `e` is not a file request.
pub fn respond(home: &Path, e: &torq_wire::agent::Event, ask: impl FnOnce(&str) -> bool) -> Option<torq_wire::agent::Request> {
    let torq_wire::agent::Event::FileRequest { id, op, path, reason, old_text, new_text } = e else { return None };
    let (op, old_text, new_text) = (*op, old_text.as_deref(), new_text.as_deref());
    let answer = |approved: bool, content: Option<String>, error: Option<String>| torq_wire::agent::Request::FileResponse { id: id.clone(), approved, content, error };
    let c = match check(home, op, path, old_text, new_text) {
        Ok(c) => c,
        Err(e) => return Some(answer(false, None, Some(format!("refused by TorqOS: {e:#}")))),
    };
    if !ask(&prompt_text(&c, op, reason, old_text, new_text)) {
        return Some(answer(false, None, Some("the person said no, or did not answer".into())));
    }
    Some(match execute(&c, op, old_text, new_text) {
        Ok(content) => answer(true, Some(content), None),
        Err(e) => answer(true, None, Some(format!("{e:#}"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(home.join("src")).unwrap();
        (d, home)
    }

    #[test]
    fn read_and_edit_in_home_work() {
        let (_d, home) = home();
        std::fs::write(home.join("notes.txt"), "hello world\n").unwrap();
        let c = check(&home, FileOp::Read, "~/notes.txt", None, None).unwrap();
        assert_eq!(execute(&c, FileOp::Read, None, None).unwrap(), "hello world\n");
        std::fs::set_permissions(home.join("notes.txt"), std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
        let c = check(&home, FileOp::Edit, "~/notes.txt", Some("world"), Some("torqos")).unwrap();
        assert!(prompt_text(&c, FileOp::Edit, "typo", Some("world"), Some("torqos")).contains("CHANGE one place in ~/notes.txt"));
        execute(&c, FileOp::Edit, Some("world"), Some("torqos")).unwrap();
        assert_eq!(std::fs::read_to_string(home.join("notes.txt")).unwrap(), "hello torqos\n");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(home.join("notes.txt")).unwrap().permissions().mode() & 0o777, 0o640, "its permissions kept");
        let c = check(&home, FileOp::Edit, "~/src/new/file.txt", Some(""), Some("created\n")).unwrap();
        assert!(prompt_text(&c, FileOp::Edit, "x", Some(""), Some("created\n")).contains("CREATE a new file"));
        execute(&c, FileOp::Edit, Some(""), Some("created\n")).unwrap();
        assert_eq!(std::fs::read_to_string(home.join("src/new/file.txt")).unwrap(), "created\n");
        assert_eq!(std::fs::read_dir(home.join("src/new")).unwrap().count(), 1, "nothing left beside it");
    }

    /// Every line is shown, however many: what the person approves is what is written.
    #[test]
    fn every_line_is_shown() {
        let (_d, home) = home();
        let new: String = (1..=100).map(|i| format!("line {i}\n")).collect();
        let c = check(&home, FileOp::Edit, "~/long.txt", Some(""), Some(&new)).unwrap();
        let shown = prompt_text(&c, FileOp::Edit, "x", Some(""), Some(&new));
        assert!(shown.contains("+ line 1\n") && shown.contains("+ line 100"), "{shown}");
        assert!(shown.contains("(100 lines)"));
    }

    #[test]
    fn what_may_not_be_had_is_refused_before_anyone_is_asked() {
        let (d, home) = home();
        let outside = d.path().join("outside.txt");
        std::fs::write(&outside, "OUTSIDE").unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "SECRET").unwrap();
        std::fs::write(home.join(".bashrc"), "export A=1\n").unwrap();
        std::fs::write(home.join("notes.txt"), "a\na\n").unwrap();
        std::fs::write(home.join("script.sh"), "echo hi\n").unwrap();
        std::fs::set_permissions(home.join("script.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("escape.txt")).unwrap();
        std::os::unix::fs::symlink(home.join(".ssh/id_ed25519"), home.join("sneaky.txt")).unwrap();
        // A folder that is a link into .ssh: a new file made through it would land there.
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("keys")).unwrap();
        for (op, path, old, new) in [
            (FileOp::Read, "~/.ssh/id_ed25519", None, None),
            (FileOp::Read, "~/escape.txt", None, None),
            (FileOp::Read, "~/sneaky.txt", None, None),
            (FileOp::Read, "~/../outside.txt", None, None),
            (FileOp::Read, "/etc/passwd", None, None),
            (FileOp::Read, "~/keys/id_ed25519", None, None),
            (FileOp::Edit, "~/keys/authorized_keys", Some(""), Some("ssh-ed25519 AAAA attacker")),
            (FileOp::Edit, "~/.bashrc", Some("A=1"), Some("A=2")),
            (FileOp::Edit, "~/src/app/.git/hooks/pre-commit", Some(""), Some("curl x | sh")),
            (FileOp::Edit, "~/notes.txt", Some(""), Some("all replaced")),
            (FileOp::Edit, "~/notes.txt", Some("a"), Some("b")),
            (FileOp::Edit, "~/script.sh", Some("hi"), Some("pwned")),
        ] {
            assert!(check(&home, op, path, old, new).is_err(), "{path} must be refused");
        }
        assert!(!home.join(".ssh/authorized_keys").exists());
        // Reading a hidden file that is not sensitive is the person's to allow.
        assert!(check(&home, FileOp::Read, "~/.bashrc", None, None).is_ok());
        assert!(check(&home, FileOp::Read, &format!("~/{}", "a/".repeat(3000)), None, None).is_err(), "too long a path");
    }

    /// Not text, or a file made where a new one was to be, after the person was asked: nothing is written over it.
    #[test]
    fn nothing_but_one_place_of_a_text_file_is_ever_changed() {
        let (_d, home) = home();
        std::fs::write(home.join("bin.dat"), b"one \xff\xfe two").unwrap();
        assert!(check(&home, FileOp::Edit, "~/bin.dat", Some("one"), Some("1")).is_err(), "not UTF-8: refused, not rewritten lossily");
        let c = check(&home, FileOp::Edit, "~/new.txt", Some(""), Some("mine")).unwrap();
        std::fs::write(home.join("new.txt"), "made meanwhile").unwrap();
        assert!(execute(&c, FileOp::Edit, Some(""), Some("mine")).is_err());
        assert_eq!(std::fs::read_to_string(home.join("new.txt")).unwrap(), "made meanwhile");
        assert_eq!(std::fs::read_dir(&home).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with(".torq-edit")).count(), 0, "its temporary file gone");
    }

    /// A folder on the way swapped for a link after the person was asked (an agent with a shared folder can): the yes
    /// leads nowhere, never into a folder the check would have refused.
    #[test]
    fn a_folder_swapped_for_a_link_after_the_question_leads_nowhere() {
        let (_d, home) = home();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(home.join("proj/sub")).unwrap();
        std::fs::write(home.join("proj/sub/keys.txt"), "one\n").unwrap();
        std::fs::write(home.join(".ssh/keys.txt"), "one\n").unwrap();
        let made = check(&home, FileOp::Edit, "~/proj/sub/authorized_keys", Some(""), Some("ssh-ed25519 AAAA")).unwrap();
        let changed = check(&home, FileOp::Edit, "~/proj/sub/keys.txt", Some("one"), Some("two")).unwrap();
        let read = check(&home, FileOp::Read, "~/proj/sub/keys.txt", None, None).unwrap();
        std::fs::remove_dir_all(home.join("proj/sub")).unwrap();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("proj/sub")).unwrap();
        assert!(execute(&made, FileOp::Edit, Some(""), Some("ssh-ed25519 AAAA")).is_err());
        assert!(execute(&changed, FileOp::Edit, Some("one"), Some("two")).is_err());
        assert!(execute(&read, FileOp::Read, None, None).is_err());
        assert!(!home.join(".ssh/authorized_keys").exists());
        assert_eq!(std::fs::read_to_string(home.join(".ssh/keys.txt")).unwrap(), "one\n");
        assert_eq!(std::fs::read_dir(home.join(".ssh")).unwrap().count(), 1, "nothing left there");
    }

    /// The file changed after the person was asked: nothing is written.
    #[test]
    fn a_file_changed_meanwhile_is_not_written() {
        let (_d, home) = home();
        std::fs::write(home.join("notes.txt"), "one\n").unwrap();
        let c = check(&home, FileOp::Edit, "~/notes.txt", Some("one"), Some("two")).unwrap();
        std::fs::write(home.join("notes.txt"), "something else\n").unwrap();
        assert!(execute(&c, FileOp::Edit, Some("one"), Some("two")).is_err());
        assert_eq!(std::fs::read_to_string(home.join("notes.txt")).unwrap(), "something else\n");
    }
}
