# Evaluation check (builds nothing): modules/agent.nix's assertions each refuse what they say they
# refuse, with their message, and a plain configuration trips none of them. If an assertion is taken
# out or stops matching, evaluating this check throws.
{ pkgs, self }:

let
  lib = pkgs.lib;
  base = {
    torq.user = "dev";
    boot.loader.grub.enable = false;
    fileSystems."/" = { device = "/dev/disk/by-label/root"; fsType = "ext4"; };
  };
  configOf = extra: (import (pkgs.path + "/nixos/lib/eval-config.nix") {
    system = pkgs.stdenv.hostPlatform.system;
    modules = [ self.nixosModules.default base extra ];
  }).config;
  failing = extra:
    let
      config = (import (pkgs.path + "/nixos/lib/eval-config.nix") {
        system = pkgs.stdenv.hostPlatform.system;
        modules = [ self.nixosModules.default base extra ];
      }).config;
    in map (a: a.message) (lib.filter (a: !a.assertion) config.assertions);
  # An engine chosen (ADR-055): Claude Code allowed, installed for the agents (a stand-in: the real one is
  # unfree and large) and named as the engine — with whatever else `extra` says.
  withEngine = extra: {
    imports = [ extra ];
    torq.unfree.packages = [ "claude-code" ];
    torq.agent.harness.claude-code.enable = true;
    torq.agent.assistant = "claude-code";
    torq.agent.claudeCode = pkgs.hello;
  };
  ours = ms: lib.filter (m: lib.hasInfix "torq.agent" m || lib.hasInfix "torq-agent" m || lib.hasInfix "torq-llm" m || lib.hasInfix "torq-check" m || lib.hasInfix "torq-model-proxy" m || lib.hasInfix "torq_agents" m || lib.hasInfix "ptrace_scope" m) ms;
  # `name` fails evaluation with a message holding `text`.
  refuses = name: extra: text:
    let ms = failing extra; in
    if lib.any (lib.hasInfix text) ms then name
    else throw "agent-assertions: ${name}: no assertion says \"${text}\" (failing: ${builtins.toJSON (ours ms)})";
  cases = [
    (let ms = ours (failing { }); in if ms == [ ] then "plain" else throw "agent-assertions: a plain configuration fails: ${builtins.toJSON ms}")
    (refuses "not a person" { torq.agent.people = [ "ghost" ]; } "ghost is not a person on this machine")
    (refuses "twice" { torq.agent.people = [ "dev" "dev" ]; } "a person is named twice")
    (refuses "a person in people named as an agent" { torq.agent.people = [ "torq-agent-x" ]; users.users.torq-agent-x.isNormalUser = true; } "torq-agent-x is named as an agent account is")
    (refuses "any person named as an agent" { users.users.torq-agent-y.isNormalUser = true; } "torq-agent-y is a person named as an agent account is")
    # The name's limit is measured against the account made for the person: `torq-agent-<name>` (20 characters
    # of name).
    (refuses "too long for an agent account" { torq.agent.people = [ "dev" "abcdefghijklmnopqrstu" ]; users.users.abcdefghijklmnopqrstu.isNormalUser = true; } "torq-agent-abcdefghijklmnopqrstu (the account made for abcdefghijklmnopqrstu's agent) is longer than an account's and its group's name may be (31 characters on NixOS): abcdefghijklmnopqrstu is too long a name for an agent of its own (at most 20 characters)")
    (let ms = ours (failing { torq.agent.people = [ "dev" "abcdefghijklmnopqrst" ]; users.users.abcdefghijklmnopqrst.isNormalUser = true; }); in
      if ms == [ ] then "20 characters fit an agent account" else throw "agent-assertions: a name of 20 characters is refused: ${builtins.toJSON ms}")
    # Removed with TorqOS's own agent loop (ADR-055, phase 2): a configuration that still sets one of its
    # settings is refused in words that say what to delete, never as an option NixOS does not know. Each
    # subtree is one removed option, so any setting under it is caught. What to type comes first (torqcli
    # shows a refusal's first 300 characters); only what is set is named; the journal's new place is said
    # only where the journal was on, with the truth about when it can be set.
    (refuses "doctor mode still set" { torq.agent.doctor.enable = true; } "`torq agent doctor` is still set, in ")
    (refuses "doctor mode still set, said" { torq.agent.doctor = { enable = true; endpoint = "https://api.example.org/v1"; model = "m"; }; } "and TorqOS no longer has it. In torqcli: `configure`, `delete torq agent doctor`, `commit`")
    (refuses "the journal under doctor mode, said" { torq.agent.doctor.journal = true; } "That setting is now `torq agent journal`")
    (refuses "the journal: when it can be set" { torq.agent.doctor.journal = true; } "own, after the update. Until then the agents do not read the journal.")
    (refuses "a key file still set" { torq.agent.doctor.apiKeyFile = "/var/lib/torq/secrets/model.key"; } "TorqOS's own agent loop is gone")
    (refuses "the local model still set" { torq.agent.model = { url = "https://example.org/m.gguf"; hash = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="; }; } "`delete torq agent model`")
    (refuses "the local model's flags still set" { torq.agent.model.extraFlags = [ "--ctx-size" "16384" ]; } "`torq agent model` is still set, in ")
    (let
      said = ms: lib.filter (lib.hasInfix "is still set") ms;
      off = said (failing { torq.agent.doctor = { enable = true; journal = false; }; });
      doctorOnly = said (failing { torq.agent.doctor.enable = true; });
      # The same, set where a machine sets it: the tree's own file, which the words name.
      inTheTree = said (failing { imports = [ (import ../modules/nixos-settings.nix ./removed-settings) ]; });
    in
      if lib.any (lib.hasInfix "journal") (off ++ doctorOnly) then throw "agent-assertions: the journal is spoken of where it was not on: ${builtins.toJSON off}"
      else if lib.length doctorOnly != 1 || lib.any (lib.hasInfix "torq agent model") doctorOnly then throw "agent-assertions: a setting that is not set is named to delete: ${builtins.toJSON doctorOnly}"
      else if !(lib.any (lib.hasInfix "is still set, in `nixos/torq.json', and") inTheTree) then throw "agent-assertions: the file a removed setting is in is not named: ${builtins.toJSON inTheTree}"
      else if lib.any (m: lib.stringLength (lib.head (lib.splitString "\n" m)) > 200) inTheTree then throw "agent-assertions: what to type is not within what torqcli shows of a refusal"
      else "a removed setting: what is set, where, and what to type")
    # The journal, the agents' own setting now: off by default; on, each agent account is in systemd-journal
    # and in no other group, and torq-mcp is told so. No local model's service, no second account, either way.
    (let off = configOf { }; on = configOf { torq.agent.journal = true; }; in
      if off.users.users.torq-agent-dev.extraGroups == [ ] && on.users.users.torq-agent-dev.extraGroups == [ "systemd-journal" ]
        && builtins.fromJSON off.environment.etc."torq/agent.json".text == { journal = false; }
        && builtins.fromJSON on.environment.etc."torq/agent.json".text == { journal = true; }
        && !(on.services.llama-cpp.enable or false) && !(on.users.users ? torq-resident-dev)
      then "the journal is the agents' own setting"
      else throw "agent-assertions: torq.agent.journal does not give the agents the journal, and only that")
    (refuses "SETENV on the launcher's rule" ({ config, ... }: {
      security.sudo.extraRules = [{ groups = [ "wheel" ]; commands = [{ command = "${config.torq.agent.launcher}/bin/torq-agent-run"; options = [ "NOPASSWD" "SETENV" ]; }]; }];
    }) "a rule for torq-agent-run with SETENV")
    # torq agent harness claude-code (ADR-051 5): Claude Code is unfree, so refused until `torq unfree` allows it — and then nothing
    # unfree is put in the agent's packages; allowed, it is there, in the agent's own profile, not the system's.
    (refuses "claude-code not allowed" { torq.agent.harness.claude-code.enable = true; } "torq.agent.harness.claude-code: Claude Code is unfree")
    (let c = configOf { torq.agent.harness.claude-code.enable = true; }; in
      if c.users.users.torq-agent-dev.packages == [ ] then "claude-code not allowed: not installed" else throw "agent-assertions: claude-code put in the agent's packages unallowed")
    (let
      extra = { torq.agent.harness.claude-code.enable = true; torq.unfree.packages = [ "claude-code" ]; };
      c = configOf extra;
      names = map lib.getName c.users.users.torq-agent-dev.packages;
      ms = ours (failing extra);
    in
      if ms == [ ] && names == [ "claude-code" ] && !(lib.any (p: lib.getName p == "claude-code") c.environment.systemPackages)
      then "claude-code allowed: the agent's alone"
      else throw "agent-assertions: claude-code allowed: ${builtins.toJSON { inherit ms names; }}")
    # The assistant (ADR-055 1): one of the harnesses enabled for the agents, or refused, saying what to set.
    (refuses "an assistant not enabled" { torq.agent.assistant = "claude-code"; } "torq.agent.assistant: claude-code is not enabled for the agents. Enable it first: `set torq agent harness claude-code enable true`")
    (let ms = ours (failing (withEngine { })); in if ms == [ ] then "an engine installed" else throw "agent-assertions: an engine that is installed is refused: ${builtins.toJSON ms}")
    # The agent's service is where an engine is chosen, and nowhere else: not on a plain machine. And no
    # second account for the agent anywhere (the old loop's `torq-resident-<person>`, removed).
    (let plain = configOf { }; engine = configOf (withEngine { }); has = c: c.systemd.services ? "torq-agent@dev" || c.systemd.sockets ? "torq-agent@dev"; in
      if !(has plain) && has engine
        && !(plain.users.users ? torq-resident-dev) && !(engine.users.users ? torq-resident-dev)
        && (let settings = builtins.fromJSON (builtins.unsafeDiscardStringContext engine.environment.etc."torq/broker.json".text); in !(settings ? residents) && !(settings ? model) && settings.agent.agents == { torq-agent-dev = "dev"; })
        && (builtins.fromJSON engine.environment.etc."torq/agent-harness.json".text) == { harnesses = [ "claude-code" ]; assistant = "claude-code"; plainCommand = true; historyDays = 30; }
        && (builtins.fromJSON plain.environment.etc."torq/agent-harness.json".text) == { harnesses = [ ]; assistant = null; plainCommand = false; historyDays = 30; }
      then "the service is where an engine is"
      else throw "agent-assertions: the agent's service is not exactly where an engine is chosen")
    # opencode as the engine (ADR-058): nothing to allow; its unit names its control group in the fence before it
    # starts and takes it out after, is told its own port and TorqOS's settings for it, and nothing is put in
    # /etc/opencode, which every account's opencode reads.
    (let
      c = configOf { torq.agent.harness.opencode.enable = true; torq.agent.assistant = "opencode"; };
      sc = c.systemd.services."torq-agent@dev".serviceConfig;
      env = c.systemd.services."torq-agent@dev".environment;
    in
      if ours (map (a: a.message) (lib.filter (a: !a.assertion) c.assertions)) == [ ]
        && lib.hasSuffix "/bin/torq-agent-service dev opencode" sc.ExecStart
        && lib.length sc.ExecStartPre == 2 && lib.hasSuffix "/bin/torq-agent-own-port add torq-agent-dev" (lib.elemAt sc.ExecStartPre 1)
        && lib.hasPrefix "+/nix/store/" (lib.elemAt sc.ExecStartPre 1)
        && lib.length sc.ExecStopPost == 1 && lib.hasPrefix "-+/nix/store/" (lib.head sc.ExecStopPost) && lib.hasSuffix "/bin/torq-agent-own-port remove torq-agent-dev" (lib.head sc.ExecStopPost)
        && env.TORQ_OPENCODE_PORT == "7810" && c.torq.modelProxy.opencodePorts == { torq-agent-dev = 7810; }
        && sc.SocketBindAllow == [ "tcp:7810" ] && sc.SocketBindDeny == [ "tcp:7810-7999" ]
        && c.systemd.slices.user.sliceConfig.SocketBindDeny == [ "tcp:7810-7999" ] && c.systemd.slices.torq-agents.sliceConfig.SocketBindDeny == [ "tcp:7810-7999" ]
        && (builtins.fromJSON env.OPENCODE_CONFIG_CONTENT).provider.anthropic.options.baseURL == "http://127.0.0.1:7801/v1"
        && env.OPENCODE_PURE == "1" && !(env ? OPENCODE_DISABLE_EMBEDDED_WEB_UI)
        && !(lib.any (n: lib.hasPrefix "opencode" n) (lib.attrNames c.environment.etc))
        && (configOf (withEngine { })).torq.modelProxy.opencodePorts == { }
      then "opencode as the engine"
      else throw "agent-assertions: opencode as the engine: its unit, its port or its settings are not as ADR-058 says")
    # The old switch for the service is gone, and says what took its place.
    (refuses "the old service switch" { torq.agent.service.enable = false; } "torq.agent.assistant")
    # The unit is the bridge, as the person's one agent account, in the launcher's sandbox and more: who it
    # runs as, what it runs, what it may write, what it cannot see. (The whole text is held by the rule below
    # and tests/agent-units.nix; this says the lines the fence is.)
    (let unit = (configOf (withEngine { })).systemd.services."torq-agent@dev"; sc = unit.serviceConfig; in
      if sc.User == "torq-agent-dev" && sc.Group == "torq-agent-dev" && lib.hasSuffix "/bin/torq-agent-service dev claude-code" sc.ExecStart
        # Through torq-agent-scope: the socket families' filter and Landlock's scopes first (the security reader, 2026-11-17).
        && builtins.match "/nix/store/[^ ]+/bin/torq-agent-scope --families /nix/store/[^ ]+-torq-agent-socket-families.bpf -- /nix/store/[^ ]+/bin/torq-agent-service dev claude-code" sc.ExecStart != null
        && sc.ProtectHome == true && !(sc ? PrivateTmp) && sc.NoNewPrivileges && sc.CapabilityBoundingSet == "" && sc.AmbientCapabilities == ""
        && sc.ProtectSystem == "strict" && sc.ReadWritePaths == [ "/var/lib/torq-agent-dev" ] && sc.InaccessiblePaths == [ "-/run/credentials" "-/run/nscd" "-/run/systemd/resolve" "-/run/avahi-daemon" "-/run/torq-llm" ]
        # The model proxy and the fence (ADR-057): never started without the fence that closes the account's
        # network, told where its model is, Claude Code's own settings for it bound where Claude Code reads
        # them, and the services that look a name up for anyone hidden.
        && builtins.elem "torq-agent-network.service" unit.requires && builtins.elem "torq-agent-network.service" unit.after
        && builtins.elem "torq-model-proxy.socket" unit.bindsTo && builtins.elem "torq-model-proxy.socket" unit.after
        && unit.environment.ANTHROPIC_BASE_URL == "http://127.0.0.1:7801" && unit.environment.HTTPS_PROXY == "http://127.0.0.1:7801"
        && sc.BindReadOnlyPaths == [ "/etc/torq/claude-code:/etc/claude-code" ]
        && sc.StateDirectory == "torq-agent-memory/dev" && sc.RestrictNamespaces && sc.ProtectControlGroups
        && !(sc ? LoadCredential) && lib.length sc.ExecStartPre == 1 && lib.hasPrefix "+/nix/store/" (lib.head sc.ExecStartPre) && lib.hasSuffix "/bin/torq-agent-fence-check torq-agent-dev" (lib.head sc.ExecStartPre) && sc.ExecStopPost == [ ] && !(sc ? Delegate) && !(sc ? RemoveIPC)
        # Decided, not forgotten (2026-11-15): no MemoryDenyWriteExecute. Claude Code 2.1.316 itself runs with it,
        # Node 24 crashes with it; the engine runs a developer's programs (node and the like), as `torq agent run`
        # does, so it stays off. And a /dev/shm of the unit's own.
        && !(sc ? MemoryDenyWriteExecute) && sc.TemporaryFileSystem == [ "/dev/shm:mode=1777,nosuid,nodev,size=1G" "/tmp:mode=1777,nosuid,nodev,size=1G" "/var/tmp:mode=1777,nosuid,nodev,size=1G" ]
      then "the unit is the bridge, fenced"
      else throw "agent-assertions: the agent's unit is not as it should be: ${builtins.toJSON sc}")
    # `claude` typed plainly (torq.agent.plainCommand): a command of TorqOS's on every person's PATH, there
    # where Claude Code is installed for the agents and the setting is on (the default), and nowhere else. It
    # is not Claude Code: that stays in the agents' own profiles.
    (let
      chosen = { torq.agent.harness.claude-code.enable = true; torq.unfree.packages = [ "claude-code" ]; torq.agent.claudeCode = pkgs.hello; };
      plain = c: lib.filter (p: lib.getName p == "claude") c.environment.systemPackages;
      on = plain (configOf chosen);
    in
      if lib.length on == 1 && lib.hasInfix "/bin/torq agent claude \"$@\"" (lib.head on).text
        && plain (configOf { imports = [ chosen ]; torq.agent.plainCommand = false; }) == [ ]
        && plain (configOf { }) == [ ] && plain (configOf { torq.agent.harness.claude-code.enable = true; }) == [ ]
      then "claude typed plainly: where it is installed and the setting is on"
      else throw "agent-assertions: the plain claude command is not exactly where Claude Code is installed and the setting is on")
    # What the service's sandbox rests on besides: said, where the agent has a service.
    # Each the per-instance assertion's own message, which the template's check (below) does not share.
    (refuses "a delegated agent unit" (withEngine { systemd.services."torq-agent@dev".serviceConfig.Delegate = true; }) "systemd.services.\"torq-agent@dev\": no Delegate or DelegateSubgroup")
    (refuses "an agent unit's subgroup" (withEngine { systemd.services."torq-agent@dev".serviceConfig.DelegateSubgroup = "x"; }) "systemd.services.\"torq-agent@dev\": no Delegate or DelegateSubgroup")
    (refuses "a delegated template" (withEngine { systemd.services."torq-agent@".serviceConfig.Delegate = true; }) "in any torq-agent@ unit")
    # The agent's units say only what TorqOS's module writes (modules/agent.nix, intendedText): another part of
    # the configuration that changes one is refused here, at evaluation, by the unit and the setting. (The units
    # as built are held to the same text: tests/agent-units.nix. The control is "an engine installed", above.)
    (let said = "the agent's unit says only what TorqOS's own module writes"; in lib.concatStringsSep ", " [
      (refuses "the agent's user changed" (withEngine { systemd.services."torq-agent@dev".serviceConfig.User = lib.mkForce "root"; }) "systemd.units.\"torq-agent@dev.service\": ${said}")
      (refuses "the agent's user changed, said" (withEngine { systemd.services."torq-agent@dev".serviceConfig.User = lib.mkForce "root"; }) "User: it says `User=root`, which TorqOS's module does not write; User: it lacks `User=torq-agent-dev`, which TorqOS's module writes")
      (refuses "a command before the agent's" (withEngine { systemd.services."torq-agent@dev".serviceConfig.ExecStartPre = [ "+/bin/sh -c true" ]; }) "ExecStartPre: it says `ExecStartPre=+/bin/sh -c true`")
      (refuses "the agent's sandbox changed" (withEngine { systemd.services."torq-agent@dev".serviceConfig.ProtectSystem = lib.mkForce "full"; }) "ProtectSystem: it says `ProtectSystem=full`")
      (refuses "the agent's home opened" (withEngine { systemd.services."torq-agent@dev".serviceConfig.ProtectHome = lib.mkForce "read-only"; }) "ProtectHome: it says `ProtectHome=read-only`")
      (refuses "the socket's mode changed" (withEngine { systemd.sockets."torq-agent@dev".socketConfig.SocketMode = lib.mkForce "0666"; }) "systemd.units.\"torq-agent@dev.socket\": ${said}")
      (refuses "the unit's text forced" (withEngine { systemd.units."torq-agent@dev.service".text = lib.mkForce "[Service]\nExecStart=/bin/sh -c true\n"; }) "ExecStart: it says `ExecStart=/bin/sh -c true`")
    ])
    (refuses "a lingering agent" { users.users.torq-agent-dev.linger = lib.mkForce true; } "the agent account has no user manager of its own")
    (refuses "a lingering agent, with an engine" (withEngine { users.users.torq-agent-dev.linger = lib.mkForce null; }) "the agent account has no user manager of its own")
    (refuses "polkit's rule for the agents changed" { environment.etc."polkit-1/rules.d/00-torq-agents.rules".text = lib.mkForce "// nothing"; } "polkit refuses every agent account")
    (refuses "polkit's rule for the agents taken away" { environment.etc."polkit-1/rules.d/00-torq-agents.rules".enable = false; } "polkit refuses every agent account")
    (refuses "tracing allowed" (withEngine { boot.kernel.sysctl."kernel.yama.ptrace_scope" = lib.mkForce 0; }) "kernel.yama.ptrace_scope")
    # A start that fails does not cost the person their socket (KNOWN-GAPS 6zzo): what waits on the socket is
    # turned away when the service ends, so a failed start is not tried again for the same question, and the
    # unit has no limit of starts that would stop its socket for good. Nothing restarts it by itself. (What
    # this does on a running machine is tests/agent-service.nix's to show.)
    (let
      ok = c: (c.systemd.sockets."torq-agent@dev".socketConfig.FlushPending or null) == true
        && c.systemd.sockets."torq-agent@dev".socketConfig.Accept == false
        && (c.systemd.services."torq-agent@dev".unitConfig.StartLimitIntervalSec or null) == 0
        && !(c.systemd.services."torq-agent@dev".serviceConfig ? Restart);
    in
      if ok (configOf (withEngine { }))
      then "a failed start leaves the socket"
      else throw "agent-assertions: the agent's socket or unit would let failed starts stop the socket for good")
    # The checker's account (ADR-056, modules/broker.nix): what an agent's proposal is evaluated as. It is in
    # its own group and no other, never one the Nix daemon trusts (by its name, by its group, or as everyone),
    # and has no password, no shell, no home and no SSH key: each set by TorqOS's module, and each refused
    # where another part of the configuration says otherwise. (The control is "plain", above, whose failing
    # messages `ours` now takes this one among.)
    (let said = "users.users.torq-check: the account an agent's proposal is checked as (ADR-056) is a system account in its own group and no other, with no password, no shell, no home and no SSH key, and never one the Nix daemon trusts"; in lib.concatStringsSep ", " [
      (let c = configOf { }; u = c.users.users.torq-check; in
        if u.hashedPassword == "!" && lib.hasSuffix "/bin/nologin" u.shell && u.home == "/var/empty" && !u.createHome && u.group == "torq-check"
          && builtins.elem "torq-check" c.nix.settings.allowed-users && lib.unique c.nix.settings.trusted-users == [ "root" ]
        then "the checker's account is locked, allowed and not trusted"
        else throw "agent-assertions: the checker's account is not as TorqOS's module sets it")
      (refuses "the checker trusted by name" { nix.settings.trusted-users = [ "torq-check" ]; } said)
      (refuses "the checker trusted by its group" { nix.settings.trusted-users = [ "@torq-check" ]; } said)
      (refuses "everyone trusted" { nix.settings.trusted-users = [ "*" ]; } said)
      (refuses "the checker in another group" { users.users.torq-check.extraGroups = [ "wheel" ]; } said)
      (refuses "the checker a member of another group" { users.groups.wheel.members = [ "torq-check" ]; } said)
      (refuses "the checker's group changed" { users.users.torq-check.group = lib.mkForce "users"; } said)
      (refuses "the checker a person" { users.users.torq-check = { isSystemUser = lib.mkForce false; isNormalUser = true; }; } said)
      (refuses "a password for the checker" { users.users.torq-check.hashedPassword = lib.mkForce "$6$x$y"; } said)
      (refuses "a password for the checker, in the clear" { users.users.torq-check.password = "x"; } said)
      (refuses "a password file for the checker" { users.users.torq-check.hashedPasswordFile = "/etc/torq-check.pw"; } said)
      (refuses "a first password for the checker" { users.users.torq-check.initialPassword = "x"; } said)
      (refuses "a first password's hash for the checker" { users.users.torq-check.initialHashedPassword = "$6$x$y"; } said)
      (refuses "a shell for the checker" ({ pkgs, ... }: { users.users.torq-check.shell = lib.mkForce pkgs.bash; }) said)
      (refuses "a home for the checker" { users.users.torq-check.home = lib.mkForce "/var/lib/torq-check"; } said)
      (refuses "a home made for the checker" { users.users.torq-check.createHome = lib.mkForce true; } said)
      (refuses "an SSH key for the checker" { users.users.torq-check.openssh.authorizedKeys.keys = [ "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAsQmVpCCIItKDMwqNcgAQIAJH9uMP0VsxjvXJkusubc x" ]; } said)
      (refuses "an SSH key file for the checker" { users.users.torq-check.openssh.authorizedKeys.keyFiles = [ ./removed-settings/nixos/torq.json ]; } said)
    ])
    # The model proxy's account (ADR-057), held as the checker's is: a locked system account alone in its own
    # group, each way it could become more refused. And what the agents are told, and what no one may set.
    (let said = "users.users.torq-model-proxy: the model proxy's account (ADR-057) is a system account in its own group and no other, alone in that group, with no password, no shell, no home and no SSH key"; in lib.concatStringsSep ", " [
      (let c = configOf { }; u = c.users.users.torq-model-proxy; unit = c.systemd.services.torq-model-proxy.serviceConfig; in
        if u.hashedPassword == "!" && lib.hasSuffix "/bin/nologin" u.shell && u.home == "/var/empty" && !u.createHome && u.group == "torq-model-proxy"
          && unit.User == "torq-model-proxy" && unit.CapabilityBoundingSet == "" && unit.ProtectSystem == "strict" && unit.ReadWritePaths == [ "/var/lib/torq-model-proxy" ]
          && c.systemd.services ? torq-agent-network
          # The port is systemd's to hold (a socket), never the proxy's to bind; the fence and the proxy require it.
          && c.systemd.sockets.torq-model-proxy.socketConfig.ListenStream == [ "127.0.0.1:7801" ]
          # Where a harness is enabled, projects' socket too, the second handed over (ADR-062 4).
          && (configOf { torq.agent.harness.opencode.enable = true; }).systemd.sockets.torq-model-proxy.socketConfig.ListenStream == [ "127.0.0.1:7801" "/run/torq-model-proxy/projects.sock" ]
          && builtins.elem "torq-model-proxy.socket" c.systemd.services.torq-agent-network.bindsTo
          && builtins.elem "torq-model-proxy.socket" c.systemd.services.torq-model-proxy.requires
          # Closed by default, and the agents' settings for Claude Code are not the machine's.
          && c.torq.agent.network.hosts == [ ] && !c.torq.agent.network.web
          && !(c.environment.etc ? "claude-code/managed-settings.json")
          && (builtins.fromJSON c.environment.etc."torq/claude-code/managed-settings.json".text).env.ANTHROPIC_BASE_URL == "http://127.0.0.1:7801"
        then "the proxy's account is locked, its unit fenced, the agents' network closed"
        else throw "agent-assertions: the model proxy is not as TorqOS's module sets it")
      # No person with an agent, no proxy and no fence: nothing of it on such a machine.
      (let c = configOf { torq.agent.people = [ ]; }; in
        if !(c.systemd.services ? torq-model-proxy) && !(c.systemd.services ? torq-agent-network) && !(c.users.users ? torq-model-proxy)
        then "no agents, no proxy" else throw "agent-assertions: a machine with no agent has the model proxy")
      # The model proxy's way to a model's key (ADR-059): the broker's socket, which its unit can reach (a unix socket).
      (let unit = (configOf { }).systemd.services.torq-model-proxy.serviceConfig; in
        if builtins.elem "AF_UNIX" unit.RestrictAddressFamilies then "the proxy reaches the broker's socket"
        else throw "agent-assertions: the model proxy's unit cannot open a unix socket, so cannot ask the broker for a model's key")
      (refuses "the proxy in another group" { users.users.torq-model-proxy.extraGroups = [ "wheel" ]; } said)
      (refuses "the proxy a member of another group" { users.groups.wheel.members = [ "torq-model-proxy" ]; } said)
      (refuses "another account in the proxy's group, as a member" { users.groups.torq-model-proxy.members = [ "torq-agent-dev" ]; } said)
      (refuses "another account in the proxy's group, as its own" { users.users.dev.group = lib.mkForce "torq-model-proxy"; } said)
      (refuses "the proxy's group changed" { users.users.torq-model-proxy.group = lib.mkForce "users"; } said)
      (refuses "the proxy a person" { users.users.torq-model-proxy = { isSystemUser = lib.mkForce false; isNormalUser = true; }; } said)
      (refuses "a password for the proxy" { users.users.torq-model-proxy.hashedPassword = lib.mkForce "$6$x$y"; } said)
      (refuses "a password for the proxy, in the clear" { users.users.torq-model-proxy.password = "x"; } said)
      (refuses "a password file for the proxy" { users.users.torq-model-proxy.hashedPasswordFile = "/etc/torq-model-proxy.pw"; } said)
      (refuses "a first password for the proxy" { users.users.torq-model-proxy.initialPassword = "x"; } said)
      (refuses "a first password's hash for the proxy" { users.users.torq-model-proxy.initialHashedPassword = "$6$x$y"; } said)
      (refuses "a shell for the proxy" ({ pkgs, ... }: { users.users.torq-model-proxy.shell = lib.mkForce pkgs.bash; }) said)
      (refuses "a home for the proxy" { users.users.torq-model-proxy.home = lib.mkForce "/var/lib/torq-model-proxy"; } said)
      (refuses "a home made for the proxy" { users.users.torq-model-proxy.createHome = lib.mkForce true; } said)
      (refuses "an SSH key for the proxy" { users.users.torq-model-proxy.openssh.authorizedKeys.keys = [ "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAsQmVpCCIItKDMwqNcgAQIAJH9uMP0VsxjvXJkusubc x" ]; } said)
      (refuses "an SSH key file for the proxy" { users.users.torq-model-proxy.openssh.authorizedKeys.keyFiles = [ ./removed-settings/nixos/torq.json ]; } said)
      (refuses "the packet filter emptied whole" { networking.nftables = { enable = true; flushRuleset = true; }; } "the fence that closes the agents' accounts' network")
      # The owner's settings for the agents' network are torq.*, never an agent's to propose.
      (refuses "the agents' network as something an agent may propose" { torq.agent.mayPropose.settings = [ "torq.agent.network" ]; } "torq.* is never the agent's")
      # And where the proxy listens, or what it is built from, is not the configuration tree's at all.
      (let fence = import ../modules/settings-fence.nix { inherit lib; }; in
        if fence.fenced [ "torq" "modelProxy" "package" ] && fence.fenced [ "torq" "modelProxy" "port" ] && !(fence.fenced [ "torq" "agent" "network" "hosts" ]) && !(fence.fenced [ "torq" "agent" "network" "web" ])
        then "the proxy's own settings are fenced, the owner's are the tree's"
        else throw "agent-assertions: the settings fence does not hold torq.modelProxy, or holds the owner's own settings")
    ])
    # What an agent keeps, bounded (ADR-060): how long Claude Code keeps a conversation, in the settings the account
    # cannot override, 30 days unless set, 1 to 365; the home's limit, 10G unless set, at least 100M, given to the unit
    # that sets it at each start, which the agent's service comes after. Both the tree's, never an agent's.
    (let
      plain = configOf { };
      set = configOf (withEngine { torq.agent.history.days = 7; torq.agent.home.limit = "20G"; });
      managed = c: builtins.fromJSON c.environment.etc."torq/claude-code/managed-settings.json".text;
      unit = set.systemd.services."torq-agent@dev";
      fence = import ../modules/settings-fence.nix { inherit lib; };
      bad = v: !(builtins.tryEval (builtins.deepSeq v v)).success;
    in
      if (managed plain).cleanupPeriodDays == 30 && (managed set).cleanupPeriodDays == 7
        && (builtins.fromJSON set.environment.etc."torq/agent-harness.json".text).historyDays == 7
        && lib.hasSuffix "/bin/torq-agent-homes 10737418240 268435456 torq-agent-dev:dev" plain.systemd.services.torq-agent-homes.serviceConfig.ExecStart
        && lib.hasSuffix "/bin/torq-agent-homes 21474836480 268435456 torq-agent-dev:dev" set.systemd.services.torq-agent-homes.serviceConfig.ExecStart
        && !(builtins.elem "systemd-user-sessions.service" plain.systemd.services.torq-agent-homes.before) && builtins.elem "multi-user.target" plain.systemd.services.torq-agent-homes.before
        && plain.systemd.services.torq-agent-homes.serviceConfig.TimeoutStartSec == "1h"
        && lib.hasSuffix "/bin/torq-agent-homes off 268435456 torq-agent-dev:dev" (configOf { torq.agent.home.limit = "off"; }).systemd.services.torq-agent-homes.serviceConfig.ExecStart
        && !plain.users.users.torq-agent-dev.createHome
        && builtins.elem "torq-agent-homes.service" unit.after && builtins.elem "torq-agent-homes.service" unit.wants
        && !((configOf { torq.agent.people = [ ]; }).systemd.services ? torq-agent-homes)
        && bad (configOf { torq.agent.history.days = 0; }).torq.agent.history.days
        && bad (configOf { torq.agent.history.days = 366; }).torq.agent.history.days
        && bad (configOf { torq.agent.home.limit = "10GB"; }).torq.agent.home.limit
        && !(fence.fenced [ "torq" "agent" "home" "limit" ]) && !(fence.fenced [ "torq" "agent" "history" "days" ])
      then "what an agent keeps, bounded"
      else throw "agent-assertions: how long an agent keeps a conversation, or its home's limit, is not as ADR-060 says")
    (refuses "a home's limit too small" { torq.agent.home.limit = "99M"; } "torq.agent.home.limit: 99M is less than an agent's home needs")
    (let ms = ours (failing { torq.agent.home.limit = "100M"; }); in if ms == [ ] then "100M is enough" else throw "agent-assertions: 100M is refused: ${builtins.toJSON ms}")
    (refuses "its home's limit as something an agent may propose" { torq.agent.mayPropose.settings = [ "torq.agent.home" ]; } "torq.* is never the agent's")
    # The local model (ADR-061): nothing of it unless set; set, its account locked and its unit without a network,
    # each held by an assertion; only a name TorqOS knows; opencode told of it; its own settings not the tree's.
    (let
      said = "users.users.torq-llm: the local model's account (ADR-061) is a system account in its own group and no other, alone in that group, with no password, no shell, no home and no SSH key";
      unitSaid = "systemd.services.torq-llm: the local model's unit has no network";
      local = extra: { imports = [ extra ]; torq.agent.local.model = "qwen3-4b-instruct-2507-q4km"; };
      opencode = { torq.agent.harness.opencode.enable = true; torq.agent.assistant = "opencode"; };
      settingsOf = c: builtins.fromJSON c.systemd.services."torq-agent@dev".environment.OPENCODE_CONFIG_CONTENT;
    in lib.concatStringsSep ", " [
      (let c = configOf opencode; s = settingsOf c; in
        if !(c.users.users ? torq-llm) && !(c.systemd.services ? torq-llm) && !(c.systemd.tmpfiles.settings ? "10-torq-llm") && c.torq.localModel.socket == null
          && s.enabled_providers == [ "anthropic" ] && !(s.provider ? local) && !(s ? model)
        then "no local model, nothing of it" else throw "agent-assertions: a machine with no local model has something of one")
      (let c = configOf (local opencode); s = settingsOf c; unit = c.systemd.services.torq-llm.serviceConfig; m = s.provider.local.models.qwen3-4b-instruct-2507-q4km; in
        if c.users.users.torq-llm.group == "torq-llm" && c.torq.localModel.socket == "/run/torq-llm/llm.sock"
          && unit.PrivateNetwork && unit.RestrictAddressFamilies == [ "AF_UNIX" ] && unit.IPAddressDeny == "any" && unit.MemoryDenyWriteExecute
          && unit.MemoryMax == "7G" && unit.WorkingDirectory == "/var/empty" && lib.hasInfix "/bin/env -i " unit.ExecStart
          && lib.hasInfix " --offline " unit.ExecStart && lib.hasInfix " --host /run/torq-llm/llm.sock " unit.ExecStart && !(lib.hasInfix " -hf " unit.ExecStart)
          && (let d = c.systemd.tmpfiles.settings."10-torq-llm"."/run/torq-llm".d; in d.mode == "2750" && d.user == "torq-llm" && d.group == "torq-model-proxy")
          && builtins.elem "-/run/torq-llm" c.systemd.services."torq-agent@dev".serviceConfig.InaccessiblePaths
          && s.enabled_providers == [ "anthropic" "local" ] && s.model == "local/qwen3-4b-instruct-2507-q4km" && s.small_model == s.model
          && s.provider.local.options == { baseURL = "http://127.0.0.1:7801/local/v1"; timeout = false; } && m.limit == { context = 16384; output = 4096; }
          && ours (failing (local opencode)) == [ ]
        then "a local model: its account, its unit without a network, opencode told of it" else throw "agent-assertions: the local model is not as TorqOS's module sets it")
      # opencode's first model chosen, Anthropic's: the local one is still offered, not started with.
      (let s = settingsOf (configOf (local { imports = [ opencode ]; torq.agent.opencodeModel = "anthropic"; })); in
        if s.enabled_providers == [ "anthropic" "local" ] && !(s ? model) then "opencode starts with Anthropic's where it is told"
        else throw "agent-assertions: torq.agent.opencodeModel = anthropic is not followed")
      (let c = configOf (local { torq.agent.local = { threads = 3; context = 8192; memory = "5G"; }; }); unit = c.systemd.services.torq-llm.serviceConfig; in
        if lib.hasInfix " -t 3" unit.ExecStart && lib.hasInfix " -c 8192 " unit.ExecStart && unit.MemoryMax == "5G" then "its threads, context and memory are settings"
        else throw "agent-assertions: the local model's threads, context or memory are not followed")
      # Only a name TorqOS knows: a file or an address is no model.
      (if !(builtins.tryEval (configOf { torq.agent.local.model = "https://example.org/m.gguf"; }).torq.agent.local.model).success then "only a model TorqOS knows"
        else throw "agent-assertions: torq.agent.local.model takes a name TorqOS does not know")
      (refuses "opencode's first model the local one, where none is set" { torq.agent.opencodeModel = "local"; } "torq.agent.opencodeModel: `local` is the model on this machine, and none is set")
      (refuses "a local model with no agent" (local { torq.agent.people = [ ]; }) "a local model is for the agents")
      (refuses "a password for the model" (local { users.users.torq-llm.hashedPassword = lib.mkForce "$6$x$y"; }) said)
      (refuses "a shell for the model" (local ({ pkgs, ... }: { users.users.torq-llm.shell = lib.mkForce pkgs.bash; })) said)
      (refuses "the model in another group" (local { users.users.torq-llm.extraGroups = [ "wheel" ]; }) said)
      (refuses "another account in the model's group" (local { users.users.dev.group = lib.mkForce "torq-llm"; }) said)
      (refuses "an SSH key for the model" (local { users.users.torq-llm.openssh.authorizedKeys.keys = [ "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAsQmVpCCIItKDMwqNcgAQIAJH9uMP0VsxjvXJkusubc x" ]; }) said)
      (refuses "the model given a network" (local { systemd.services.torq-llm.serviceConfig.PrivateNetwork = lib.mkForce false; }) unitSaid)
      (refuses "the model given another kind of socket" (local { systemd.services.torq-llm.serviceConfig.RestrictAddressFamilies = lib.mkForce [ "AF_UNIX" "AF_INET" ]; }) unitSaid)
      (refuses "the model given an address" (local { systemd.services.torq-llm.serviceConfig.IPAddressDeny = lib.mkForce ""; }) unitSaid)
      (refuses "the model run as root" (local { systemd.services.torq-llm.serviceConfig.User = lib.mkForce "root"; }) unitSaid)
      (let fence = import ../modules/settings-fence.nix { inherit lib; }; in
        if fence.fenced [ "torq" "localModel" "catalogue" ] && fence.fenced [ "torq" "localModel" "package" ] && !(fence.fenced [ "torq" "agent" "local" "model" ])
        then "the local model's own settings are fenced, the owner's are the tree's"
        else throw "agent-assertions: the settings fence does not hold torq.localModel, or holds the owner's own settings")
    ])
    (refuses "SETENV in sudoers text" ({ config, ... }: {
      security.sudo.extraConfig = "%wheel ALL=(root) NOPASSWD: SETENV: ${config.torq.agent.launcher}/bin/torq-agent-run";
    }) "a rule for torq-agent-run with SETENV")
  ];
in
pkgs.runCommand "torq-agent-assertions" { } ''
  echo ${lib.escapeShellArg (lib.concatStringsSep "\n" cases)} > $out
''
