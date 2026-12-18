//! Which project's VM is connected (ADR-062 4): by the kernel's word, never by what the caller says.
//!
//! A project's VM reaches the proxy only through its own vsock: cloud-hypervisor, running in the VM's unit
//! (`torq-project-<person>@<project>.service`, modules/agent-guest.nix) as the account of that person's projects
//! (`torq-project-<person>`: never their agent's, which is turned away here whatever unit its process is in), connects to
//! the proxy's projects socket for each connection the guest makes. The socket names the connecting process
//! (SO_PEERCRED: its pid and uid, as it was when it connected, and it stays connected); the pid's control group,
//! which systemd made and no account but root may move a process out of or into (the unit's group is not delegated), names the
//! person and the project. The group is found in the cgroup tree (each project unit's `cgroup.procs`), not in /proc:
//! the proxy sees no other account's /proc (ProtectProc). A process in no project's unit, an agent's programs
//! among them, is no project, and is turned away.

use std::path::Path;

/// The cgroup tree, as the proxy sees it.
pub const CGROUPS: &str = "/sys/fs/cgroup/system.slice";

/// `name` as systemd writes it in a unit's name (`unit_name_escape`, for what TorqOS's names hold): `-` as `\x2d`.
fn escaped(name: &str) -> String {
    name.replace('-', "\\x2d")
}

/// The project whose VM's unit holds `pid`, among `people`'s (each a person with projects): its person and its name.
/// In `root` (CGROUPS), each person's project units are in their slice,
/// `system-torq\x2dproject\x2d<person>.slice/torq-project-<person>@<project>.service`.
pub fn of_pid<'a>(root: &Path, pid: u32, people: impl IntoIterator<Item = &'a str>) -> Option<(String, String)> {
    let pid = pid.to_string();
    for person in people {
        let slice = root.join(format!("system-{}.slice", escaped(&format!("torq-project-{person}"))));
        let Ok(units) = std::fs::read_dir(&slice) else { continue };
        let prefix = format!("torq-project-{person}@");
        for unit in units.flatten() {
            let name = unit.file_name().to_string_lossy().into_owned();
            let Some(project) = name.strip_prefix(&prefix).and_then(|r| r.strip_suffix(".service")) else { continue };
            if !torq_wire::projects::name_ok(project) {
                continue;
            }
            let procs = std::fs::read_to_string(unit.path().join("cgroup.procs")).unwrap_or_default();
            if procs.lines().any(|l| l.trim() == pid) {
                return Some((person.to_string(), project.to_string()));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_project_whose_unit_holds_a_process() {
        let d = tempfile::tempdir().unwrap();
        let unit = |person: &str, project: &str, procs: &str| {
            let dir = d.path().join(format!("system-{}.slice", escaped(&format!("torq-project-{person}")))).join(format!("torq-project-{person}@{project}.service"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("cgroup.procs"), procs).unwrap();
        };
        unit("alice", "web", "10\n11\n");
        unit("alice", "api.v2", "20\n");
        unit("mary-jane", "notes", "30\n");
        // A unit of another kind in the slice, and one named as no project is.
        unit("alice", "../x", "40\n");
        std::fs::create_dir_all(d.path().join("system-torq\\x2dproject\\x2dalice.slice/other.service")).unwrap();
        let people = ["alice", "bob", "mary-jane"];
        assert_eq!(of_pid(d.path(), 11, people), Some(("alice".into(), "web".into())));
        assert_eq!(of_pid(d.path(), 20, people), Some(("alice".into(), "api.v2".into())));
        assert_eq!(of_pid(d.path(), 30, people), Some(("mary-jane".into(), "notes".into())));
        assert_eq!(of_pid(d.path(), 1, people), None, "in no project's unit");
        assert_eq!(of_pid(d.path(), 40, people), None, "not a project's name");
        assert_eq!(of_pid(d.path(), 11, ["bob"]), None, "only the people given");
        assert_eq!(of_pid(d.path(), 1, ["alice"]), None);
    }
}
