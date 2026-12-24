//! A person's projects (ADR-062 1): the folders they give their agent, in `users/<person>/projects.json`, written
//! by torqcli (`set users <you> agent project <name> folder <path>`, `… harness <harness>`) as one object whose
//! keys are `<project>.<setting>`. The broker checks a change of it against this before it is committed, and the
//! agent's sessions read it at their start; no module reads it, so a project is added without a build.
//! A person's alone: no one else changes it, an administrator included, and no agent proposes it.

use std::path::{Component, Path};

/// Its name in a person's folder of the configuration.
pub const FILE: &str = "projects.json";

/// What in a project's folder the person's own programs run, or are told to run, from the folder: git's hooks and its
/// settings (`core.hooksPath`, `core.fsmonitor`, filters), direnv's, the editors', and Claude Code's (its settings and
/// its MCP servers). Each is read-only to the project's VM (ADR-062 3, torq-project-prepare), made empty first where it is not there,
/// and the folders they are in cannot be moved (ADR-062, amended 2026-12-20): the agent
/// works in the folder, and nothing it writes there is run as the person by their own next `git commit` or `cd` (but
/// what else of `.git` git reads, `commondir` and `modules`, is not fenced: KNOWN-GAPS 6zzzf, L1).
pub const FENCED: &[&str] = &[".git/config", ".git/hooks", ".envrc", ".vscode", ".idea", ".claude/settings.json", ".claude/settings.local.json", ".mcp.json"];

/// The most projects one person has, and the longest folder a project names.
pub const MAX_PROJECTS: usize = 64;
const MAX_FOLDER: usize = 4096;

/// One project, as its file says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// Its name (`web`).
    pub name: String,
    /// Its folder, as given: absolute, in its plain form.
    pub folder: String,
    /// The harness its sessions run, if one is chosen (`claude-code`).
    pub harness: Option<String>,
}

/// A project's name: a plain word, as torqcli takes a list entry's (cli/src/tree.rs, `check_name`), and never
/// `config` (torqcli's word for attaching a file).
pub fn name_ok(name: &str) -> bool {
    let mut c = name.chars();
    name.len() <= 64
        && c.next().is_some_and(|f| f.is_ascii_alphanumeric() || f == '_')
        && c.all(|x| x.is_ascii_alphanumeric() || "_.-".contains(x))
        && name != "config"
}

/// A harness's word (`claude-code`, a custom one's name).
pub fn harness_ok(word: &str) -> bool {
    let mut c = word.chars();
    word.len() <= 64 && c.next().is_some_and(|f| f.is_ascii_lowercase() || f.is_ascii_digit()) && c.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '-' || x == '_')
}

/// A folder as a project names it: absolute, in its plain form (no `.`, `..`, doubled or trailing `/`), not `/`,
/// no control character. Whether it is a folder, and whose, is for the session's start to see.
pub fn folder_ok(folder: &str) -> bool {
    // Segment by segment, as written: `Path::components` drops a `.` inside a path without a word.
    let plain = folder.split('/').skip(1).all(|s| !s.is_empty() && s != "." && s != "..");
    folder.len() <= MAX_FOLDER
        && folder.starts_with('/')
        && folder != "/"
        && !folder.ends_with('/')
        && !folder.contains("//")
        && !folder.chars().any(char::is_control)
        && plain
}

/// Whether `folder` is one a person whose home is `home` may give their agent: inside their home, not the home
/// itself, and nowhere under a hidden folder of it (`~/.ssh`, `~/.config`: keys and settings live there).
pub fn in_home(folder: &str, home: &str) -> bool {
    Path::new(folder).strip_prefix(home).is_ok_and(|rest| {
        let parts: Vec<_> = rest.components().collect();
        !parts.is_empty() && parts.iter().all(|c| matches!(c, Component::Normal(n) if !n.to_string_lossy().starts_with('.')))
    })
}

/// The projects `bytes` (a `projects.json`) holds, each with a folder, in its shape: names, settings and folders as
/// above, no more than `MAX_PROJECTS`, and no project's folder inside another's (or the same). Where `home` is
/// given, each folder is inside it (`in_home`). Else, in words, what is wrong.
pub fn parse(bytes: &[u8], home: Option<&str>) -> Result<Vec<Project>, String> {
    let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| format!("not JSON ({e})"))?;
    let obj = v.as_object().ok_or("not a JSON object")?;
    let mut by_name: std::collections::BTreeMap<&str, (Option<&str>, Option<&str>)> = Default::default();
    for (k, x) in obj {
        let (name, setting) = k.rsplit_once('.').ok_or_else(|| format!("\"{k}\" names no project (<project>.<setting>)"))?;
        if !name_ok(name) {
            return Err(format!("\"{name}\" is not a project's name: letters, digits, _ . and -, starting with a letter, a digit or _"));
        }
        let x = x.as_str().ok_or_else(|| format!("\"{k}\" is not a string"))?;
        let p = by_name.entry(name).or_default();
        match setting {
            "folder" => p.0 = Some(x),
            "harness" => p.1 = Some(x),
            _ => return Err(format!("\"{k}\": a project has a folder and a harness, nothing else")),
        }
    }
    if by_name.len() > MAX_PROJECTS {
        return Err(format!("{} projects: at most {MAX_PROJECTS}", by_name.len()));
    }
    let mut out = Vec::new();
    for (name, (folder, harness)) in by_name {
        let folder = folder.ok_or_else(|| format!("project {name} has no folder (set users <you> agent project {name} folder <path>)"))?;
        if !folder_ok(folder) {
            return Err(format!("project {name}: {folder:?} is not a folder's path in its plain form (absolute, no . or .., no / at the end)"));
        }
        if let Some(home) = home.filter(|h| !in_home(folder, h)) {
            return Err(format!("project {name}: {folder} is not inside your home ({home}), or is the home itself or a hidden folder of it"));
        }
        if let Some(h) = harness.filter(|h| !harness_ok(h)) {
            return Err(format!("project {name}: {h:?} is not a harness's name"));
        }
        out.push(Project { name: name.to_string(), folder: folder.to_string(), harness: harness.map(String::from) });
    }
    for a in &out {
        if let Some(b) = out.iter().find(|b| b.name != a.name && Path::new(&a.folder).starts_with(&b.folder)) {
            return Err(format!("project {}: its folder {} is inside project {}'s ({}); a folder is one project's", a.name, a.folder, b.name, b.folder));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: Option<&str> = Some("/home/alice");

    #[test]
    fn a_projects_file_read() {
        let p = parse(br#"{"web.folder":"/home/alice/code/web","web.harness":"claude-code","api.v2.folder":"/home/alice/code/api"}"#, HOME).unwrap();
        assert_eq!(
            p,
            [
                Project { name: "api.v2".into(), folder: "/home/alice/code/api".into(), harness: None },
                Project { name: "web".into(), folder: "/home/alice/code/web".into(), harness: Some("claude-code".into()) },
            ]
        );
        assert_eq!(parse(b"{}", HOME).unwrap(), []);
        // A folder with a space in its name is a folder.
        assert!(parse(br#"{"notes.folder":"/home/alice/My Notes"}"#, HOME).is_ok());
    }

    #[test]
    fn what_is_refused_and_why() {
        for (bad, why) in [
            (r#"[]"#, "not a JSON object"),
            (r#"{"folder":"/home/alice/x"}"#, "names no project"),
            (r#"{"../x.folder":"/home/alice/x"}"#, "not a project's name"),
            (r#"{"config.folder":"/home/alice/x"}"#, "not a project's name"),
            (r#"{"web.colour":"red"}"#, "nothing else"),
            (r#"{"web.harness":"claude-code"}"#, "has no folder"),
            (r#"{"web.folder":7}"#, "not a string"),
            (r#"{"web.folder":"code/web"}"#, "plain form"),
            (r#"{"web.folder":"/home/alice/../bob"}"#, "plain form"),
            (r#"{"web.folder":"/home/alice/./web"}"#, "plain form"),
            (r#"{"web.folder":"/home/alice/web/"}"#, "plain form"),
            (r#"{"web.folder":"/home//alice/web"}"#, "plain form"),
            (r#"{"web.folder":"/"}"#, "plain form"),
            (r#"{"web.folder":"/home/alice/w\neb"}"#, "plain form"),
            (r#"{"web.folder":"/home/alice"}"#, "not inside your home"),
            (r#"{"web.folder":"/home/alice/.ssh"}"#, "not inside your home"),
            (r#"{"web.folder":"/home/alice/.config/x"}"#, "not inside your home"),
            (r#"{"web.folder":"/home/alicex/web"}"#, "not inside your home"),
            (r#"{"web.folder":"/home/bob/web"}"#, "not inside your home"),
            (r#"{"web.folder":"/etc"}"#, "not inside your home"),
            (r#"{"web.folder":"/home/alice/w","web.harness":"Claude Code"}"#, "not a harness's name"),
            (r#"{"a.folder":"/home/alice/code","b.folder":"/home/alice/code/b"}"#, "inside project a's"),
            (r#"{"a.folder":"/home/alice/code","b.folder":"/home/alice/code"}"#, "inside project"),
        ] {
            let e = parse(bad.as_bytes(), HOME).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
        // Only a name that begins the same is no folder inside another.
        assert!(parse(br#"{"a.folder":"/home/alice/code","b.folder":"/home/alice/code2"}"#, HOME).is_ok());
        // Without a home to hold them to, the shape alone.
        assert!(parse(br#"{"web.folder":"/srv/web"}"#, None).is_ok());
        let many: String = (0..=MAX_PROJECTS).map(|i| format!("\"p{i}.folder\":\"/home/alice/p{i}\"")).collect::<Vec<_>>().join(",");
        assert!(parse(format!("{{{many}}}").as_bytes(), HOME).unwrap_err().contains("at most"));
    }
}
