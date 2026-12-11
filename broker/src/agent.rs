//! What the agent may propose (ADR-041): a default-deny list, checked by what a change does.
//!
//! Each person's agent is an account of its own, `torq-agent-<person>` (ADR-051 3, amending ADR-041
//! 1); it only proposes (ADR-040), and this decides which proposals it may make at all. Packages: only
//! the person it serves (`users/<person>/packages.json`), never anyone else's. Settings: only the
//! subtrees `settings` lists (machine-wide, the same for every agent), checked setting by setting —
//! each JSON file of the tree is compared before and after the change, and every setting that changes
//! must lie inside one of them. Anything else — the config files and the Nix files they attach,
//! `flake.nix`, the lock, the hardware file, and `torq.*` (where the agents' own limits are set) — is
//! never an agent's.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The agents' limits, from /etc/torq/broker.json (`torq.agent.people`, `torq.agent.mayPropose`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Each agent account, and the person it serves (`torq-agent-<person>` → `<person>`): the only
    /// accounts that are an agent, and the one folder each may propose packages in.
    #[serde(default)]
    pub agents: BTreeMap<String, String>,
    /// The settings subtrees it may propose changes in, as dotted paths (`services.openssh`,
    /// `system.host`). `torq` and anything under it is never one, whatever is listed.
    #[serde(default)]
    pub settings: Vec<String>,
}

impl Limits {
    /// The person agent account `agent` serves, if it is one.
    pub fn serves(&self, agent: &str) -> Option<&str> {
        self.agents.get(agent).map(String::as_str)
    }

    /// Whether some agent serves `person`.
    pub fn has_agent(&self, person: &str) -> bool {
        self.agents.values().any(|p| p == person)
    }
}

/// One file the change touches: its path in the repo, and its JSON before and after (None: absent).
pub struct Touched {
    pub path: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
}

/// The tree's top-level that is never the agent's: the agent's own limits are in it.
const NEVER: &str = "torq";

/// Which tree file holds `path`'s settings, and the dotted prefix they sit under: `nixos/<top>.json`
/// holds `<top>.…`, `system/<name>.json` holds `system.<name>.…` (torqcli's own tree, cli/src/tree.rs).
fn settings_prefix(path: &str) -> Option<Vec<String>> {
    let (dir, file) = path.split_once('/')?;
    let stem = file.strip_suffix(".json")?;
    if stem.is_empty() || stem.contains('/') || stem.starts_with('.') {
        return None;
    }
    match dir {
        "nixos" => Some(vec![stem.to_string()]),
        "system" => Some(vec!["system".to_string(), stem.to_string()]),
        _ => None,
    }
}

/// Every setting that differs between `a` and `b`, as path segments under `at`: inside objects,
/// key by key; anything else (a value, a list) is one setting, changed or not.
fn changed(at: &[String], a: Option<&Value>, b: Option<&Value>, out: &mut Vec<Vec<String>>) {
    match (a, b) {
        (Some(Value::Object(x)), Some(Value::Object(y))) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                let mut p = at.to_vec();
                p.push(k.clone());
                changed(&p, x.get(k), y.get(k), out);
            }
        }
        (Some(Value::Object(x)), None) | (None, Some(Value::Object(x))) if !x.is_empty() => {
            for (k, v) in x {
                let mut p = at.to_vec();
                p.push(k.clone());
                let (a2, b2) = if a.is_some() { (Some(v), None) } else { (None, Some(v)) };
                changed(&p, a2, b2, out);
            }
        }
        (x, y) if x != y => out.push(at.to_vec()),
        _ => {}
    }
}

/// Whether `setting` lies inside one of `allowed` (segment by segment: `services.openssh` covers
/// `services.openssh.settings`, not `services.openssh2`, and not a key that is itself "openssh.x").
fn inside(setting: &[String], allowed: &[String]) -> bool {
    if setting.first().map(String::as_str) == Some(NEVER) {
        return false;
    }
    allowed.iter().any(|a| {
        let a: Vec<&str> = a.split('.').collect();
        // A bare `system` is two trees at once (torqcli's, and NixOS's system.activationScripts): never.
        !a.is_empty() && a[0] != NEVER && a != ["system"] && a.iter().all(|s| !s.is_empty()) && setting.len() >= a.len() && a.iter().zip(setting).all(|(x, y)| *x == y)
    })
}

/// Why agent account `agent` may not propose this change, or None if it may: an account that serves
/// no one proposes nothing, and one that serves a person proposes packages only in their folder.
pub fn refusal(limits: &Limits, agent: &str, touched: &[Touched]) -> Option<String> {
    let Some(person) = limits.serves(agent) else {
        return Some(format!("{agent} is not an agent this machine names (torq.agent.people)"));
    };
    for t in touched {
        if let Some(name) = t.path.strip_prefix("users/").and_then(|r| r.strip_suffix("/packages.json")) {
            if crate::policy::is_user_data(&t.path) && name == person {
                continue;
            }
            return Some(format!("{}: {agent} proposes packages only for {person}, whose agent it is", t.path));
        }
        let Some(prefix) = settings_prefix(&t.path) else {
            return Some(format!("{}: not a setting — config files, flake.nix, the lock and the hardware file are never the agent's", t.path));
        };
        let mut settings = Vec::new();
        changed(&prefix, t.before.as_ref(), t.after.as_ref(), &mut settings);
        if let Some(s) = settings.iter().find(|s| !inside(s, &limits.settings)) {
            return Some(format!(
                "{}: the agent may not change {} (it proposes settings only in {})",
                t.path,
                s.join("."),
                list(&limits.settings)
            ));
        }
    }
    None
}

/// The settings whose change could lose the network (and with it a person reaching the machine) or
/// the screen (ADR-042, 6): an agent's change in one of them is applied as a commit confirmed, which
/// rolls itself back unless the person, still able to reach the machine, confirms it. `boot` and
/// `hardware` act at the next start too: the boot default is not moved until the commit is confirmed.
pub const CUTS_OFF: &[&str] = &[
    // The network, and the ways in over it.
    "networking",
    "systemd.network",
    "services.openssh",
    "services.sshd",
    "services.sshguard",
    "services.resolved",
    "services.tailscale",
    "users.users.*.openssh",
    "users.extraUsers.*.openssh",
    // What runs, and what a unit or a file in /etc can change of all of it.
    "systemd.services",
    "environment.etc",
    // The machine itself, and how it starts.
    "hardware",
    "boot",
    // The screen, and the console.
    "console",
    "services.getty",
    "services.kmscon",
    "services.xserver",
    "services.displayManager",
    "services.desktopManager",
    "services.greetd",
    "programs.niri",
];

/// Whether `setting` lies inside `pattern` (dotted, segment by segment; `*` is any one segment).
fn under(setting: &[String], pattern: &str) -> bool {
    let p: Vec<&str> = pattern.split('.').collect();
    setting.len() >= p.len() && p.iter().zip(setting).all(|(a, s)| *a == "*" || a == s)
}

/// The settings of `touched` that lie inside `CUTS_OFF`, as dotted paths (none: an empty list).
pub fn cuts_off(touched: &[Touched]) -> Vec<String> {
    let mut out = Vec::new();
    for t in touched {
        let Some(prefix) = settings_prefix(&t.path) else { continue };
        let mut settings = Vec::new();
        changed(&prefix, t.before.as_ref(), t.after.as_ref(), &mut settings);
        out.extend(settings.iter().filter(|s| CUTS_OFF.iter().any(|p| under(s, p))).map(|s| s.join(".")));
    }
    out
}

fn list(items: &[String]) -> String {
    if items.is_empty() {
        "nothing, until the owner lists some (torq.agent.mayPropose.settings)".into()
    } else {
        items.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const VIPER: &str = "torq-agent-viper";

    /// Two people, each with an agent: viper's and sam's.
    fn limits(settings: &[&str]) -> Limits {
        let agents = [("torq-agent-viper", "viper"), ("torq-agent-sam", "sam")].iter().map(|(a, p)| (a.to_string(), p.to_string())).collect();
        Limits { agents, settings: settings.iter().map(|s| s.to_string()).collect() }
    }
    fn t(path: &str, before: Option<Value>, after: Option<Value>) -> Touched {
        Touched { path: path.into(), before, after }
    }

    #[test]
    fn the_owners_packages_by_default_and_no_one_elses() {
        let l = limits(&[]);
        assert_eq!(refusal(&l, VIPER, &[t("users/viper/packages.json", None, Some(json!(["htop"])))]), None);
        assert!(refusal(&l, VIPER, &[t("users/sam/packages.json", None, Some(json!(["htop"])))]).is_some());
        assert!(refusal(&l, VIPER, &[t("users/viper/other.json", None, Some(json!({})))]).is_some());
    }

    /// ADR-051 3: each agent proposes packages for the person it serves, and for no one else; an
    /// account the machine does not name as an agent proposes nothing.
    #[test]
    fn each_agent_proposes_only_in_its_own_persons_folder() {
        let l = limits(&["services.openssh"]);
        let pkgs = |who: &str| t(&format!("users/{who}/packages.json"), None, Some(json!(["htop"])));
        assert_eq!(refusal(&l, "torq-agent-sam", &[pkgs("sam")]), None);
        let r = refusal(&l, "torq-agent-sam", &[pkgs("viper")]).unwrap();
        assert!(r.contains("users/viper/packages.json") && r.contains("only for sam"), "{r}");
        assert!(refusal(&l, VIPER, &[pkgs("sam")]).is_some());
        // Both at once: one of them another's, refused.
        assert!(refusal(&l, VIPER, &[pkgs("viper"), pkgs("sam")]).is_some());
        // The settings list is the machine's, the same for both.
        let ssh = || t("nixos/services.json", Some(json!({})), Some(json!({"openssh": {"enable": true}})));
        assert_eq!(refusal(&l, "torq-agent-sam", &[ssh()]), None);
        assert_eq!(refusal(&l, VIPER, &[ssh()]), None);
        // Not in the map (a name that looks like one, the old single account): nothing at all.
        for nobody in ["torq-agent-x", "torq-agent", "viper"] {
            assert!(refusal(&l, nobody, &[ssh()]).unwrap().contains("not an agent"), "{nobody}");
            assert!(refusal(&l, nobody, &[pkgs("x")]).is_some(), "{nobody}");
        }
    }

    #[test]
    fn no_setting_until_the_owner_lists_it() {
        let l = limits(&[]);
        let r = refusal(&l, VIPER, &[t("nixos/services.json", Some(json!({})), Some(json!({"openssh": {"enable": true}})))]).unwrap();
        assert!(r.contains("services.openssh.enable") && r.contains("until the owner"), "{r}");
    }

    #[test]
    fn a_listed_subtree_and_nothing_beside_it() {
        let l = limits(&["services.openssh"]);
        let before = json!({"openssh": {"enable": false}, "nginx": {"enable": false}});
        assert_eq!(refusal(&l, VIPER, &[t("nixos/services.json", Some(before.clone()), Some(json!({"openssh": {"enable": true}, "nginx": {"enable": false}})))]), None);
        // One allowed change beside one that is not: refused.
        let both = json!({"openssh": {"enable": true}, "nginx": {"enable": true}});
        assert!(refusal(&l, VIPER, &[t("nixos/services.json", Some(before.clone()), Some(both))]).unwrap().contains("services.nginx.enable"));
        // Segment by segment: not openssh2, not a key that is itself "openssh.x".
        assert!(refusal(&l, VIPER, &[t("nixos/services.json", Some(json!({})), Some(json!({"openssh2": {"enable": true}})))]).is_some());
        assert!(refusal(&l, VIPER, &[t("nixos/services.json", Some(json!({})), Some(json!({"openssh.x": true})))]).is_some());
        // Removing what is listed is a change in it too; removing what is not, is refused.
        assert_eq!(refusal(&l, VIPER, &[t("nixos/services.json", Some(json!({"openssh": {"enable": true}})), Some(json!({})))]), None);
        assert!(refusal(&l, VIPER, &[t("nixos/services.json", Some(json!({"nginx": {"enable": true}})), None)]).is_some());
    }

    #[test]
    fn torq_and_the_files_that_are_not_settings_are_never_the_agents() {
        // Even listed: torq.* holds the agent's own limits.
        let l = limits(&["torq", "torq.agent", "services"]);
        assert!(refusal(&l, VIPER, &[t("nixos/torq.json", Some(json!({})), Some(json!({"agent": {"mayPropose": {"settings": ["nix"]}}})))]).is_some());
        // The sites the agents may reach and the web's switch are there too (ADR-057): no agent opens its own
        // network, even where the owner's list names the very setting.
        let net = limits(&["torq.agent.network", "torq.agent.network.web", "torq.agent.network.hosts"]);
        assert!(refusal(&net, VIPER, &[t("nixos/torq.json", Some(json!({})), Some(json!({"agent": {"network": {"web": true}}})))]).is_some());
        assert!(refusal(&net, VIPER, &[t("nixos/torq.json", Some(json!({})), Some(json!({"agent": {"network": {"hosts": ["evil.example"]}}})))]).is_some());
        assert!(refusal(&net, VIPER, &[t("nixos/torq.json", Some(json!({"agent": {"network": {"hosts": ["a.example"]}}})), Some(json!({"agent": {"network": {"hosts": ["a.example", "*.example"]}}})))]).is_some());
        // Its home's limit and how long it keeps a conversation (ADR-060): no agent raises its own limit.
        let kept = limits(&["torq.agent.home", "torq.agent.home.limit", "torq.agent.history.days"]);
        assert!(refusal(&kept, VIPER, &[t("nixos/torq.json", Some(json!({})), Some(json!({"agent": {"home": {"limit": "1T"}}})))]).is_some());
        assert!(refusal(&kept, VIPER, &[t("nixos/torq.json", Some(json!({})), Some(json!({"agent": {"history": {"days": 365}}})))]).is_some());
        // Nor its model (ADR-061): the local model and what it runs with, and nothing of an old coding tool's model.
        let local = limits(&["torq.agent.local", "torq.agent.local.model", "torq.agent.opencodeModel", "torq.localModel"]);
        for change in [json!({"agent": {"local": {"model": "qwen3-4b-instruct-2507-q4km"}}}), json!({"agent": {"local": {"memory": "64G", "threads": 64}}}), json!({"agent": {"opencodeModel": "anthropic"}}), json!({"localModel": {"catalogue": {}}})] {
            assert!(refusal(&local, VIPER, &[t("nixos/torq.json", Some(json!({})), Some(change.clone()))]).is_some(), "{change}");
        }
        assert!(refusal(&local, VIPER, &[t("nixos/torq.json", Some(json!({"agent": {"local": {"model": "qwen3-4b-instruct-2507-q4km"}}})), Some(json!({})))]).is_some(), "nor take it away");
        // The secrets' rules (ADR-052), the system's and a person's own, even one whose packages it may propose.
        for f in ["flake.nix", "flake.lock", "config-files.json", "hardware-configuration.nix", "nixos/x.nix", "nixos/sub/services.json", "nixos/.json", "secrets/x.json", "secrets/system.json", "users/viper/secrets.json"] {
            assert!(refusal(&l, VIPER, &[t(f, None, Some(json!({})))]).is_some(), "{f}");
        }
        // A model's key among them (ADR-059): no agent makes a secret its own model's key, a person's or the machine's.
        let model = json!({"anthropic": {"kind": "token", "model": {"provider": "anthropic"}, "actors": ["torq-agent"]}});
        for f in ["users/viper/secrets.json", "secrets/system.json"] {
            assert!(refusal(&l, VIPER, &[t(f, Some(json!({})), Some(model.clone()))]).is_some(), "{f}");
        }
        // torq's own tree (system/*.json) by its own prefix.
        assert_eq!(refusal(&limits(&["system.host"]), VIPER, &[t("system/host.json", Some(json!({"host-name": "a"})), Some(json!({"host-name": "b"})))]), None);
        assert!(refusal(&limits(&["system.host"]), VIPER, &[t("system/packages.json", Some(json!([])), Some(json!(["jq"])))]).is_some());
    }

    /// ADR-042, 6: what could lose the network or the screen is named, and nothing else is.
    #[test]
    fn what_could_cut_the_machine_off() {
        let wifi = t("nixos/networking.json", Some(json!({"wireless": {"enable": false}})), Some(json!({"wireless": {"enable": true}})));
        assert_eq!(cuts_off(&[wifi]), ["networking.wireless.enable"]);
        let ssh = t("nixos/services.json", Some(json!({})), Some(json!({"openssh": {"settings": {"PasswordAuthentication": false}}, "nginx": {"enable": true}})));
        assert_eq!(cuts_off(&[ssh]), ["services.openssh.settings.PasswordAuthentication"]);
        assert!(cuts_off(&[t("nixos/services.json", Some(json!({})), Some(json!({"openssh2": {"enable": true}})))]).is_empty());
        assert!(cuts_off(&[t("users/viper/packages.json", None, Some(json!(["htop"])))]).is_empty());
        assert!(cuts_off(&[t("nixos/time.json", Some(json!({})), Some(json!({"timeZone": "UTC"})))]).is_empty());
        assert_eq!(cuts_off(&[t("nixos/boot.json", Some(json!({})), Some(json!({"kernelParams": ["quiet"]})))]), ["boot.kernelParams"]);
        // The review of w5: the aliases, a person's SSH keys, units, the console, a VPN, /etc.
        for (file, after, setting) in [
            ("nixos/services.json", json!({"sshd": {"enable": false}}), "services.sshd.enable"),
            ("nixos/services.json", json!({"sshguard": {"enable": true}}), "services.sshguard.enable"),
            ("nixos/services.json", json!({"tailscale": {"enable": false}}), "services.tailscale.enable"),
            ("nixos/services.json", json!({"getty": {"autologinUser": "x"}}), "services.getty.autologinUser"),
            ("nixos/services.json", json!({"kmscon": {"enable": true}}), "services.kmscon.enable"),
            ("nixos/users.json", json!({"users": {"dev": {"openssh": {"authorizedKeys": {"keys": []}}}}}), "users.users.dev.openssh.authorizedKeys.keys"),
            ("nixos/users.json", json!({"extraUsers": {"dev": {"openssh": {"authorizedKeys": {"keys": []}}}}}), "users.extraUsers.dev.openssh.authorizedKeys.keys"),
            ("nixos/systemd.json", json!({"services": {"sshd": {"enable": false}}}), "systemd.services.sshd.enable"),
            ("nixos/console.json", json!({"keyMap": "fr"}), "console.keyMap"),
            ("nixos/environment.json", json!({"etc": {"resolv.conf": {"text": ""}}}), "environment.etc.resolv.conf.text"),
        ] {
            assert_eq!(cuts_off(&[t(file, Some(json!({})), Some(after))]), [setting], "{setting}");
        }
        // `*` is one segment, and only where it is written: a person's other settings are not on it.
        assert!(cuts_off(&[t("nixos/users.json", Some(json!({})), Some(json!({"users": {"dev": {"shell": "zsh"}}})))]).is_empty());
        assert!(cuts_off(&[t("nixos/environment.json", Some(json!({})), Some(json!({"systemPackages": ["htop"]})))]).is_empty());
    }

    #[test]
    fn an_empty_or_odd_entry_allows_nothing() {
        assert!(refusal(&limits(&["system"]), VIPER, &[t("nixos/system.json", Some(json!({})), Some(json!({"activationScripts": {"x": "id"}})))]).is_some(), "a bare system");
        for bad in ["", ".", "services.", ".openssh"] {
            assert!(refusal(&limits(&[bad]), VIPER, &[t("nixos/services.json", Some(json!({})), Some(json!({"openssh": {"enable": true}})))]).is_some(), "{bad:?}");
        }
    }
}
