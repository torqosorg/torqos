# What the configuration tree may never change (docs/CONFIG-IS-THE-DEVICE.md). Enforced when the
# system is evaluated (modules/nixos-settings.nix), so a configuration whose tree breaks it does not
# build, whoever proposed it; exported in /etc/torq/nixos-schema.json for torqcli to say so early.
#
# Two rules:
#  1. The tree is data. A key starting with `_` (NixOS's `_type` turns a set into mkMerge, mkForce,
#     mkIf…; `_module` is the module system's own) is refused anywhere, lists included.
#  2. The broker's own inputs are not the tree's: the commands and paths it runs as root, what its
#     settings file and PATH are built from, its units, its files in /etc (by where they land, not by
#     their key), and plumbing that could swap any package.
#
# This is not the boundary for the AI. Settings that run code as root (a service's script, sudo
# rules, wrappers, tmpfiles, binary caches, groups) are ordinary system-tier power when a person
# approves them; what an agent may propose at all is a default-deny allow-list at the broker, keyed on
# its identity (KNOWN-GAPS #4, M3). Changing what is fenced here is a change to TorqOS itself, or a
# reviewed .nix file.
#
#     NixOS's old names for a place (`users.extraUsers` for `users.users`) are refused too: through
#     one, a setting would be out of every rule written for its real name (audit of 2026-11-01, N2).
#
#  3. A person's password is never in the configuration: everyone on the machine can read it, and
#     its history keeps every value forever (a hash there can be cracked offline). Passwords live
#     in /var/lib/torq/secrets (modules/accounts.nix); `request system password` changes one.
#     A backup's key is kept the same way (modules/backup.nix): `request system backup key` gives it.
#
# A pattern is a path; a segment ending in `*` matches any entry name starting with what precedes it.
{ lib }:

rec {
  # NixOS's aliases of a place the rules name: set at the real name, as torqcli does. Every rename in the
  # nixpkgs this flake takes whose new name is a place the rules name (mkRenamedOptionModule and
  # mkAliasOptionModule in nixos/modules; the systemd ones, the audit of 2026-12-18, L5).
  renamed = [
    { from = [ "users" "extraUsers" ]; to = "users.users"; }
    { from = [ "users" "extraGroups" ]; to = "users.groups"; }
    { from = [ "jobs" ]; to = "systemd.services"; }
    { from = [ "boot" "systemd" "services" ]; to = "systemd.services"; }
    { from = [ "boot" "systemd" "sockets" ]; to = "systemd.sockets"; }
    { from = [ "boot" "systemd" "targets" ]; to = "systemd.targets"; }
  ];
  aliases = map (a: a.from) renamed;

  # A drop-in for every unit of a type (`service.d`, `socket.d`, …): systemd applies it to TorqOS's units too,
  # whatever their names. `systemd.units.service` with `overrideStrategy = "asDropin"` is written as one.
  unitTypes = [ "service" "socket" "slice" "timer" "path" "mount" "automount" "swap" "target" "scope" "device" ];

  patterns = aliases ++ map (t: [ "systemd" "units" t ]) unitTypes ++ map (t: [ "systemd" "user" "units" t ]) unitTypes ++ [
    [ "torq" "broker" ]
    [ "torq" "packages" ]
    [ "torq" "cli" "package" ]
    [ "torq" "agent" "package" ]
    # TorqOS's own programs and plumbing, set by its flake or its modules, never by a machine's tree (the audit of
    # 2026-12-18, N6): the secrets daemon and TorqOS Settings as built; the projects' VMs' system, how it is evaluated,
    # and the programs root's torq-project-prepare runs for a project (each a file in the store, no more).
    [ "torq" "secrets" "package" ]
    [ "torq" "desktop" "settingsPackage" ]
    [ "torq" "agent" "guest" ]
    [ "torq" "agent" "guestModules" ]
    [ "torq" "agent" "microvmModule" ]
    [ "torq" "agent" "nixosSystem" ]
    [ "torq" "agent" "projectPrograms" ]
    # The model proxy's own (ADR-057): what it is built from, where it listens. The owner's settings for it
    # are `torq.agent.network.*`, which are the tree's.
    [ "torq" "modelProxy" ]
    # The local model's own (ADR-061): what it runs with, the catalogue of models. The owner's settings for it are
    # `torq.agent.local.*`, which are the tree's.
    [ "torq" "localModel" ]
    [ "torq" "schema" ]
    [ "torq" "nixosSchema" ]
    [ "torq" "releases" ]
    [ "torq" "branding" ]
    # The ISO installer's own mode (ADR-031): never a machine's.
    [ "torq" "installer" ]
    [ "nixpkgs" ]
    [ "nix" "package" ]
    [ "systemd" "package" ]
    [ "system" "build" ]
    [ "environment" "etc" "torq/*" ]
    [ "environment" "etc" "torq" ]
    [ "systemd" "services" "torq-*" ]
    [ "systemd" "timers" "torq-*" ]
    [ "systemd" "units" "torq-*" ]
    # The agents' slice (modules/model-proxy.nix), and `torq.slice`, the parent systemd gives it by its name.
    [ "systemd" "slices" "torq-*" ]
    [ "systemd" "slices" "torq" ]
    [ "systemd" "units" "torq.*" ]
    # What runs as a person when they log in (ADR-065): TorqOS's own, never the tree's.
    [ "systemd" "user" "services" "torq-*" ]
    [ "systemd" "user" "sockets" "torq-*" ]
    [ "systemd" "user" "units" "torq-*" ]
    # The broker's door and its password gate (ADR-040): its socket, and the PAM stack that checks the
    # password (the audit of M3, L3).
    [ "systemd" "sockets" "torq-*" ]
    [ "security" "pam" "services" "torq-*" ]
    # And what decides who answers for whom there: su, sudo, and the lockout's count.
    [ "security" "pam" "services" "su" ]
    [ "security" "pam" "services" "sudo" ]
  ];

  # The settings TorqOS keeps in files of its own (torqcli's whole.rs MAP): one setting, one place —
  # set in nixos/ too, the tree would show one value and NixOS build another. `*`: any entry's name.
  elsewhere = [
    [ "networking" "hostName" ]
    [ "time" "timeZone" ]
    [ "environment" "systemPackages" ]
    [ "users" "users" "*" "packages" ]
    [ "users" "users" "*" "flatpaks" ]
    [ "users" "users" "*" "agent" "project" "*" "folder" ]
    [ "users" "users" "*" "agent" "project" "*" "harness" ]
    [ "torq" "services" "enabled" ]
  ];
  keptElsewhere = path: builtins.any (pat:
    builtins.length path == builtins.length pat && builtins.all lib.id (lib.zipListsWith segmentMatches pat path)
  ) elsewhere;

  # Rule 3: an account's password, in any of NixOS's forms.
  passwords = map (p: [ "users" "users" "*" p ]) [ "password" "hashedPassword" "initialPassword" "initialHashedPassword" "hashedPasswordFile" "passwordFile" ];
  # And a backup's key, which is kept as a password is (modules/backup.nix): never pointed elsewhere.
  backupKeys = [ [ "services" "restic" "backups" "*" "passwordFile" ] [ "systemd" "services" "restic-backups-*" "environment" "RESTIC_PASSWORD*" ] ];
  # And what would be a repository's credentials written into it (rclone's keys): they have no protected
  # place yet (KNOWN-GAPS 6zm), and the configuration is not one.
  backupSecrets = [ [ "services" "restic" "backups" "*" "rcloneConfig" ] ];
  # A backup's own arguments that would carry its key, or do without one.
  passwordArgs = path: v: matchesAny [ [ "services" "restic" "backups" "*" "extraBackupArgs" ] ] path
    && builtins.isList v && lib.any (a: builtins.isString a && lib.hasInfix "password" (lib.toLower a)) v;

  segmentMatches = pat: seg:
    if lib.hasSuffix "*" pat then lib.hasPrefix (lib.removeSuffix "*" pat) seg else pat == seg;

  # Whether `path` (a list of words) is, or is below, one of `pats`.
  matchesAny = pats: path: builtins.any (pat:
    builtins.length path >= builtins.length pat
    && builtins.all lib.id (lib.zipListsWith segmentMatches pat (lib.take (builtins.length pat) path))
  ) pats;

  # Whether `path` is, or is below, a fenced setting.
  fenced = matchesAny patterns;

  # NixOS's modular services (`system.services.<name>`, nixos/modules/system/service/systemd/system.nix) name
  # the units they make by joining with `-` the names they are nested under: the service's own unit is its name
  # (`systemd.service` is `systemd.services.""`), a unit `u` of it is `<name>-u`, a service `s` inside it
  # `<name>-s`, and a name "" adds nothing. So `system.services.torq.services.broker`, or `torq` with a unit
  # `broker`, is `torq-broker.service`. Every name such a tree's data gives a unit, the first that is one of
  # TorqOS's (`torq-…`), or null (the audit of 2026-12-18, L5).
  modularUnitNames = prefix: s:
    let
      dash = a: b: if b == "" then a else if a == "" then b else "${a}-${b}";
      attrs = x: if builtins.isAttrs x then x else { };
      units = lib.concatMap (t: map (dash prefix) (builtins.attrNames (attrs (attrs (attrs s).systemd or { }).${t} or { }))) [ "services" "sockets" ];
      inner = lib.concatLists (lib.mapAttrsToList (n: sub: modularUnitNames (dash prefix n) sub) (attrs ((attrs s).services or { })));
    in [ prefix ] ++ units ++ inner;
  modularTorqUnit = v: lib.findFirst (n: lib.hasPrefix "torq-" n) null
    (lib.concatLists (lib.mapAttrsToList modularUnitNames (if builtins.isAttrs v then v else { })));

  # Where an /etc entry lands: its `target`, else its name, as path segments — empty and `.`
  # segments dropped (`/torq`, `./torq`, `torq//x`). A `..` is kept, and refused (`problem`): where
  # `x/../torq/broker.json` lands is /etc/torq/broker.json (audit of 2026-11-03).
  etcSegments = name: e:
    let t = if builtins.isAttrs e && builtins.isString (e.target or null) then e.target else name;
    in lib.filter (seg: seg != "" && seg != ".") (lib.splitString "/" t);
  etcTarget = name: e: lib.concatStringsSep "/" (etcSegments name e);

  # The first problem in a value set under `path`: a key starting with `_`, a fenced setting, or an
  # /etc entry landing in torq/. null if none.
  problem = path: v:
    let
      here = lib.concatStringsSep "." path;
      underscore = lib.findFirst (k: lib.hasPrefix "_" k) null (if builtins.isAttrs v then builtins.attrNames v else [ ]);
      etc = path == [ "environment" "etc" ] && builtins.isAttrs v;
      landsInTorq = lib.findFirst (k: let t = etcTarget k v.${k}; in t == "torq" || lib.hasPrefix "torq/" t) null
        (if etc then builtins.attrNames v else [ ]);
      climbs = lib.findFirst (k: builtins.elem ".." (etcSegments k v.${k})) null (if etc then builtins.attrNames v else [ ]);
      inner = if builtins.isAttrs v then lib.mapAttrsToList (k: x: problem (path ++ [ k ]) x) v
        else if builtins.isList v then lib.imap0 (i: x: problem (path ++ [ "[${toString i}]" ]) x) v
        else [ ];
    in
    if underscore != null then "${here}.${underscore}: a key starting with _ is a NixOS module directive (mkForce, mkMerge, …), not a setting: the tree holds data only"
    else if matchesAny aliases path then "${here}: NixOS's old name for ${(lib.findFirst (a: matchesAny [ a.from ] path) null renamed).to}: set it there (one place, every rule)"
    else if path == [ "system" "services" ] && modularTorqUnit v != null then "system.services: makes the unit ${modularTorqUnit v}, which is TorqOS's own: not settable in the configuration tree"
    else if keptElsewhere path then "${here}: kept in its own file by TorqOS (as torqcli writes it), not in nixos/"
    else if matchesAny backupKeys path then "${here}: a backup's key is never in the configuration, nor pointed at from it: it is kept root's alone, outside it (`request system backup key <name>` gives it)"
    else if matchesAny backupSecrets path then "${here}: a repository's credentials are never in the configuration (everyone can read it): put them in a file of root's and point rcloneConfigFile or environmentFile at it"
    else if passwordArgs path v then "${here}: a backup's key is not passed in its arguments: it is kept root's alone (`request system backup key <name>` gives it)"
    else if matchesAny passwords path then "${here}: a password is never in the configuration (everyone can read it, and its history keeps it): `request system password <user>` sets one"
    else if path == [ "specialisation" ] then "specialisation: a second system, out of every rule here, is not the tree's: put it in an attached .nix file (config-files.json), reviewed as code"
    else if fenced path then "${here}: not settable in the configuration tree (it reaches the broker or TorqOS itself)"
    else if climbs != null then "environment.etc.${climbs}: a `..` in where an /etc file lands: not settable in the configuration tree"
    else if landsInTorq != null then "environment.etc.${landsInTorq}: lands in /etc/torq, the broker's: not settable in the configuration tree"
    else lib.findFirst (p: p != null) null inner;
}
