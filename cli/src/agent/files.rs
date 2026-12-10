//! Person-side execution of agent file requests (ADR-064).
//!
//! `torq-agent-<person>` has no OS access to `/home/<person>` (`ProtectHome=true`). When the internal agent
//! calls `read_file` or `edit_file` on a path inside the person's home, it sends `Event::FileRequest` over
//! `/run/torq-agent/<person>.sock`. The person's own client (`torq ask`, `torq-agent-ui`, `torq-agent-applet`)
//! validates the path, shows the person what is requested, asks for approval, and — only if approved —
//! performs that single bounded read or edit as `<person>`.

use anyhow::{bail, Context, Result};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use torq_wire::agent::{sensitive_home_path, FileOp, MAX_FILE_BYTES};

/// Validate and resolve `req_path` strictly inside `home`, refusing parent traversal, sensitive
/// directories (`~/.ssh`, `~/.gnupg`, `~/.config/torq`, …), and symlinks that escape `home`.
pub fn resolve_in_home(home: &Path, req_path: &str) -> Result<(PathBuf, String)> {
    let home_canon = home.canonicalize().with_context(|| format!("resolving home {}", home.display()))?;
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
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("path {req_path:?} may not contain `..` or root traversal")
            }
        }
    }
    if parts.is_empty() {
        bail!("path {req_path:?} names your home directory itself, not a file");
    }
    let rel = parts.join("/");
    if sensitive_home_path(&rel) {
        bail!("refused: ~/{rel} is in a sensitive directory and cannot be accessed by your agent");
    }
    let joined = home_canon.join(&rel);
    // Check deepest existing ancestor stays inside `home_canon` (blocks symlink escape).
    let mut ancestor = joined.parent().unwrap_or(&home_canon);
    while !ancestor.exists() {
        ancestor = ancestor.parent().unwrap_or(&home_canon);
    }
    let anc_canon = ancestor.canonicalize().with_context(|| format!("resolving {}", ancestor.display()))?;
    if !anc_canon.starts_with(&home_canon) {
        bail!("refused: ~/{rel} resolves outside your home directory");
    }
    // If the target itself already exists, verify its real path stays inside `home_canon` too.
    if joined.exists() {
        let target_canon = joined.canonicalize().with_context(|| format!("resolving ~/{rel}"))?;
        if !target_canon.starts_with(&home_canon) {
            bail!("refused: ~/{rel} is a link outside your home directory");
        }
        if let Ok(canon_rel) = target_canon.strip_prefix(&home_canon) {
            if sensitive_home_path(&canon_rel.to_string_lossy()) {
                bail!("refused: ~/{rel} links into a sensitive directory");
            }
        }
    }
    Ok((joined, rel))
}

/// Format a human-readable approval summary (cleaned of escape sequences) for terminal or GUI.
pub fn prompt_text(op: FileOp, path: &str, reason: &str, old_text: Option<&str>, new_text: Option<&str>) -> String {
    let clean = crate::history::clean;
    let p = clean(path);
    let r = clean(reason);
    match op {
        FileOp::Read => format!("Your agent asks to READ {p}\n  Reason: {r}"),
        FileOp::Edit => {
            let mut out = format!("Your agent asks to EDIT {p}\n  Reason: {r}\n");
            let old = old_text.unwrap_or("");
            let new = new_text.unwrap_or("");
            if old.is_empty() {
                out.push_str("  (create/write file)\n");
            } else {
                for line in old.lines().take(20) {
                    out.push_str(&format!("  - {}\n", clean(line)));
                }
            }
            for line in new.lines().take(20) {
                out.push_str(&format!("  + {}\n", clean(line)));
            }
            out.trim_end().to_string()
        }
    }
}

/// Execute a single person-approved `Read` or `Edit` inside `home`.
pub fn execute_approved(home: &Path, op: FileOp, req_path: &str, old_text: Option<&str>, new_text: Option<&str>) -> Result<String> {
    use rustix::fs::OFlags;
    use std::os::unix::fs::OpenOptionsExt;

    let (target, rel) = resolve_in_home(home, req_path)?;
    match op {
        FileOp::Read => {
            let f = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
                .open(&target)
                .with_context(|| format!("opening ~/{rel}"))?;
            anyhow::ensure!(f.metadata()?.is_file(), "~/{rel} is not a regular file");
            let mut buf = Vec::new();
            f.take(MAX_FILE_BYTES as u64 + 1).read_to_end(&mut buf)?;
            let cut = buf.len() > MAX_FILE_BYTES;
            if cut {
                buf.truncate(MAX_FILE_BYTES);
            }
            let mut text = String::from_utf8_lossy(&buf).into_owned();
            if cut {
                text.push_str(&format!("\n[truncated at {} KiB]", MAX_FILE_BYTES / 1024));
            }
            Ok(text)
        }
        FileOp::Edit => {
            let old = old_text.unwrap_or("");
            let new = new_text.unwrap_or("");
            if old.len() > MAX_FILE_BYTES || new.len() > MAX_FILE_BYTES {
                bail!("edit exceeds {} KiB limit", MAX_FILE_BYTES / 1024);
            }
            let updated = if old.is_empty() && !target.exists() {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                new.to_string()
            } else {
                let f = std::fs::OpenOptions::new()
                    .read(true)
                    .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
                    .open(&target)
                    .with_context(|| format!("opening ~/{rel}"))?;
                anyhow::ensure!(f.metadata()?.is_file(), "~/{rel} is not a regular file");
                let mut current = String::new();
                f.take(MAX_FILE_BYTES as u64 + 1).read_to_string(&mut current)?;
                anyhow::ensure!(current.len() <= MAX_FILE_BYTES, "~/{rel} exceeds {} KiB", MAX_FILE_BYTES / 1024);
                if old.is_empty() {
                    new.to_string()
                } else {
                    let matches: Vec<_> = current.match_indices(old).collect();
                    if matches.is_empty() {
                        bail!("old_text was not found in ~/{rel}");
                    }
                    if matches.len() > 1 {
                        bail!("old_text matched {} places in ~/{rel}", matches.len());
                    }
                    current.replacen(old, new, 1)
                }
            };
            let tmp = target.with_extension("torq-edit-tmp");
            let _ = std::fs::remove_file(&tmp);
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(OFlags::NOFOLLOW.bits() as i32)
                .open(&tmp)?;
            f.write_all(updated.as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, &target)?;
            Ok(format!("Updated ~/{rel}."))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_and_edit_in_home_work_and_escapes_are_refused() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let outside = d.path().join("outside.txt");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join("notes.txt"), "hello world\n").unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "SECRET").unwrap();
        std::fs::write(&outside, "OUTSIDE").unwrap();
        std::os::unix::fs::symlink(&outside, home.join("escape.txt")).unwrap();
        std::os::unix::fs::symlink(home.join(".ssh/id_ed25519"), home.join("sneaky.txt")).unwrap();

        assert_eq!(execute_approved(&home, FileOp::Read, "~/notes.txt", None, None).unwrap(), "hello world\n");
        execute_approved(&home, FileOp::Edit, "~/notes.txt", Some("world"), Some("torqos")).unwrap();
        assert_eq!(std::fs::read_to_string(home.join("notes.txt")).unwrap(), "hello torqos\n");
        // Creating a new file with empty old_text works.
        execute_approved(&home, FileOp::Edit, "~/newdir/file.txt", Some(""), Some("created\n")).unwrap();
        assert_eq!(std::fs::read_to_string(home.join("newdir/file.txt")).unwrap(), "created\n");

        // Sensitive paths, symlinks escaping home, symlinks into .ssh, and traversal are all refused.
        for bad in ["~/.ssh/id_ed25519", "~/escape.txt", "~/sneaky.txt", "~/../outside.txt", "/etc/passwd"] {
            assert!(execute_approved(&home, FileOp::Read, bad, None, None).is_err(), "{bad} must be refused");
            assert!(execute_approved(&home, FileOp::Edit, bad, Some("a"), Some("b")).is_err(), "{bad} must be refused");
        }
    }
}
