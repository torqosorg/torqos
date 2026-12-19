//! What an evaluation of a machine's configuration reads of it (ADR-069): the same Nix for torqcli's `commit check`
//! and for the broker's evaluation of a commit before it lands, so that both say the same of the same configuration.

/// SSH as configuration `x` has it: whether it is on, whether it takes passwords, and who it lets in by key (the
/// owner, their declared keys and key files, where their home is).
pub const SSH_NIX: &str = "x: let o = x.services.openssh; in { on = o.enable; passwords = o.settings.PasswordAuthentication != false; \
    admits = if !o.enable then null else let name = x.torq.user; u = x.users.users.${name} or null; \
    k = if u == null then { keys = []; keyFiles = []; } else u.openssh.authorizedKeys; in \
    { owner = name; files = o.authorizedKeysFiles; declared = k.keys ++ map builtins.readFile k.keyFiles; exists = u != null; \
    home = if u == null then null else u.home or null; uid = if u == null then null else u.uid or null; }; }";

/// What a check reads of configuration `c` (with `ssh` bound to `SSH_NIX`): its toplevel's derivation (forced, so its
/// errors and NixOS's warnings appear), whether it reads the tree's files, and SSH.
pub const EVALUATE_NIX: &str = "{ drv = builtins.unsafeDiscardStringContext c.system.build.toplevel.drvPath; readsTree = (c.torq.packages.configDir or null) != null; ssh = ssh c; }";

/// A configuration's name, as `nixosConfigurations.<name>` and in Nix source: letters, digits, `-` and `_`.
pub fn config_name_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') && !name.starts_with('-')
}

/// The function `nix eval --apply` is given over a flake's `nixosConfigurations`: `{ missing = [names]; }` when it has
/// none named `name`, else `what` of its configuration `c`. `name` must pass `config_name_ok`.
pub fn over_configurations(name: &str, what: &str) -> String {
    format!("cs: if !(cs ? \"{name}\") then {{ missing = builtins.attrNames cs; }} else let c = cs.\"{name}\".config; ssh = {SSH_NIX}; in {what}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_plain() {
        assert!(config_name_ok("torq") && config_name_ok("my_host-2"));
        for bad in ["", "-x", "a\"b", "a b", "a.b", "${x}", &"x".repeat(65)] {
            assert!(!config_name_ok(bad), "{bad}");
        }
        assert!(over_configurations("torq", EVALUATE_NIX).starts_with("cs: if !(cs ? \"torq\")"));
    }
}
