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
  # A model's service chosen (ADR-064): TorqOS's own agent asks Anthropic's model — with whatever else `extra` says.
  withEngine = extra: {
    imports = [ extra ];
    torq.agent.provider = "anthropic";
    torq.agent.model = "claude-sonnet-4-5";
  };
  serviceJson = c: builtins.fromJSON c.environment.etc."torq/agent-service.json".text;
  ours = ms: lib.filter (m: lib.hasInfix "torq.agent" m || lib.hasInfix "torq-agent" m || lib.hasInfix "torq-project" m || lib.hasInfix "torq-secrets" m || lib.hasInfix "torq-llm" m || lib.hasInfix "torq-check" m || lib.hasInfix "torq-model-proxy" m || lib.hasInfix "torq_agents" m || lib.hasInfix "ptrace_scope" m) ms;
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
    (refuses "a key file still set" { torq.agent.doctor.apiKeyFile = "/var/lib/torq/secrets/model.key"; } "`torq doctor` and `torq agent propose` are gone")
    # Removed with ADR-064 (coding tools are not the machine's agent any more): each refused in words, with what to
    # delete and what took its place, never as an option NixOS does not know.
    (refuses "the engine still set" { torq.agent.engine = "claude-code"; } "`torq agent engine` is still set, in ")
    (refuses "the engine still set, said" { torq.agent.engine = "opencode"; } "`delete torq agent engine`")
    (refuses "the engine: what took its place" { torq.agent.engine = "claude-code"; } "Coding tools are not the machine's agent any more (ADR-064): TorqOS's own agent asks the model you choose")
    (refuses "the tools still set" { torq.agent.tools = [ "claude-code" ]; } "`torq agent tools` is still set, in ")
    (refuses "the tools: what to do instead" { torq.agent.tools = [ "opencode" ]; } "Coding tools are no longer installed for the agent accounts (ADR-064)")
    (refuses "the plain command still set" { torq.agent.plainCommand = false; } "`torq agent plainCommand` is still set, in ")
    (refuses "the plain command: why" { torq.agent.plainCommand = true; } "TorqOS no longer puts a `claude` of its own on people's PATH (ADR-064)")
    (refuses "opencode's model still set" { torq.agent.opencodeModel = "local"; } "`torq agent opencodeModel` is still set, in ")
    # And nothing of them is left to set besides: the internal options that carried them are gone.
    (let c = configOf { }; in
      if !(c.torq.agent ? claudeCode) && !(c.torq.agent ? opencode) && !(c.torq.agent ? opencodeEnvironment)
        && !(c.torq.modelProxy ? opencodePorts) && !(c.torq.modelProxy ? opencodePortRange) && !(c.torq.modelProxy ? ownPort)
      then "the coding tools' internal options are gone"
      else throw "agent-assertions: an internal option of the coding tools is still there")
    (let
      said = ms: lib.filter (lib.hasInfix "is still set") ms;
      off = said (failing { torq.agent.doctor = { enable = true; journal = false; }; });
      doctorOnly = said (failing { torq.agent.doctor.enable = true; });
      # The same, set where a machine sets it: the tree's own file, which the words name.
      inTheTree = said (failing { imports = [ (import ../modules/nixos-settings.nix ./removed-settings) ]; });
    in
      if lib.any (lib.hasInfix "journal") (off ++ doctorOnly) then throw "agent-assertions: the journal is spoken of where it was not on: ${builtins.toJSON off}"
      else if lib.length doctorOnly != 1 || lib.any (lib.hasInfix "delete torq agent model") doctorOnly then throw "agent-assertions: a setting that is not set is named to delete: ${builtins.toJSON doctorOnly}"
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
    # No coding tool is installed for the agents any more (ADR-064): nothing in an agent's own profile, no `claude`
    # on people's PATH, nothing of Claude Code's settings for the agents, whatever provider is chosen.
    (let
      cs = [ (configOf { }) (configOf (withEngine { })) (configOf { torq.unfree.packages = [ "claude-code" ]; }) ];
      clean = c: c.users.users.torq-agent-dev.packages == [ ]
        && !(lib.any (p: lib.elem (lib.getName p) [ "claude" "claude-code" "opencode" ]) c.environment.systemPackages)
        && !(lib.any (n: lib.hasPrefix "torq/claude-code" n || lib.hasPrefix "claude-code" n || lib.hasPrefix "opencode" n || n == "torq/agent-tools.json") (lib.attrNames c.environment.etc));
    in
      if lib.all clean cs then "no coding tool for the agents" else throw "agent-assertions: a coding tool, its settings or the plain claude is still put on the machine")
    # The provider (ADR-064): a model named for each but the local one; the local one only where a local model is set;
    # an endpoint exactly where the provider is `custom`.
    (let ms = ours (failing (withEngine { })); in if ms == [ ] then "a provider and its model" else throw "agent-assertions: a provider with its model is refused: ${builtins.toJSON ms}")
    (refuses "a provider without a model" { torq.agent.provider = "anthropic"; } "torq.agent.provider: anthropic needs the model the agent asks: `set torq agent model <its name>`")
    (refuses "openai without a model" { torq.agent.provider = "openai"; } "torq.agent.provider: openai needs the model the agent asks")
    (refuses "the local model where none is set" { torq.agent.provider = "local"; } "torq.agent.provider: `local` is the model on this machine, and none is set")
    (refuses "custom without its endpoint" { torq.agent.provider = "custom"; torq.agent.model = "m"; } "torq.agent.endpoint: it says where `torq agent provider custom` is asked, and only that")
    (refuses "an endpoint without custom" (withEngine { torq.agent.endpoint = "https://llm.example.com/v1"; }) "torq.agent.endpoint: it says where `torq agent provider custom` is asked, and only that")
    (refuses "an endpoint and no provider" { torq.agent.endpoint = "https://llm.example.com/v1"; } "torq.agent.endpoint: it says where `torq agent provider custom` is asked")
    (if !(builtins.tryEval (configOf { torq.agent.endpoint = "http://llm.example.com/v1"; }).torq.agent.endpoint).success
      && !(builtins.tryEval (configOf { torq.agent.endpoint = "https://user:pw@llm.example.com/v1"; }).torq.agent.endpoint).success
      && !(builtins.tryEval (configOf { torq.agent.model = "a model; rm -rf /"; }).torq.agent.model).success
      && !(builtins.tryEval (configOf { torq.agent.provider = "claude-code"; }).torq.agent.provider).success
    then "an endpoint is HTTPS with no sign-in in it; a model is a name; a provider one of five"
    else throw "agent-assertions: torq.agent.endpoint, model or provider takes what it should not")
    # The agent's service is where a provider is chosen, and nowhere else: not on a plain machine. And no
    # second account for the agent anywhere (the old loop's `torq-resident-<person>`, removed). What the service
    # reads (/etc/torq/agent-service.json) says the provider and model, and nothing else is told it.
    (let plain = configOf { }; engine = configOf (withEngine { }); has = c: c.systemd.services ? "torq-agent@dev" || c.systemd.sockets ? "torq-agent@dev"; in
      if !(has plain) && has engine
        && !(plain.users.users ? torq-resident-dev) && !(engine.users.users ? torq-resident-dev)
        && (let settings = builtins.fromJSON (builtins.unsafeDiscardStringContext engine.environment.etc."torq/broker.json".text); in !(settings ? residents) && !(settings ? model) && settings.agent.agents == { torq-agent-dev = "dev"; })
        && serviceJson engine == { provider = "anthropic"; model = "claude-sonnet-4-5"; endpoint = null; journal = false; historyDays = 30; sessionsMax = 50; proxyPort = 7801; }
        && serviceJson plain == { provider = null; model = null; endpoint = null; journal = false; historyDays = 30; sessionsMax = 50; proxyPort = 7801; }
      then "the service is where a provider is"
      else throw "agent-assertions: the agent's service is not exactly where a provider is chosen: ${builtins.toJSON (serviceJson engine)}")
    (let
      custom = configOf { torq.agent = { provider = "custom"; model = "my-model"; endpoint = "https://llm.example.com:8443/v1"; journal = true; history.days = 9; }; };
      local = configOf { torq.agent = { provider = "local"; local.model = "qwen3-4b-instruct-2507-q4km"; }; };
      openrouter = configOf { torq.agent = { provider = "openrouter"; model = "anthropic/claude-sonnet-4.5"; }; };
    in
      if serviceJson custom == { provider = "custom"; model = "my-model"; endpoint = "https://llm.example.com:8443/v1"; journal = true; historyDays = 9; sessionsMax = 50; proxyPort = 7801; }
        && ours (failing { torq.agent = { provider = "custom"; model = "my-model"; endpoint = "https://llm.example.com:8443/v1"; }; }) == [ ]
        && serviceJson local == { provider = "local"; model = "qwen3-4b-instruct-2507-q4km"; endpoint = null; journal = false; historyDays = 30; sessionsMax = 50; proxyPort = 7801; }
        && ours (failing { torq.agent = { provider = "local"; local.model = "qwen3-4b-instruct-2507-q4km"; }; }) == [ ]
        && (serviceJson openrouter).model == "anthropic/claude-sonnet-4.5" && (serviceJson openrouter).provider == "openrouter"
      then "agent-service.json for each provider"
      else throw "agent-assertions: /etc/torq/agent-service.json is not as ADR-064 says: ${builtins.toJSON (map serviceJson [ custom local openrouter ])}")
    # The old switch for the service is gone, and says what took its place.
    (refuses "the old service switch" { torq.agent.service.enable = false; } "torq.agent.provider")
    # The unit is TorqOS's agent, as the person's one agent account, in the launcher's sandbox and more: who it
    # runs as, what it runs, what it may write, what it cannot see. (The whole text is held by the rule below
    # and tests/agent-units.nix; this says the lines the fence is.)
    (let unit = (configOf (withEngine { })).systemd.services."torq-agent@dev"; sc = unit.serviceConfig; in
      if sc.User == "torq-agent-dev" && sc.Group == "torq-agent-dev" && lib.hasSuffix "/bin/torq-agent-service dev" sc.ExecStart
        # Through torq-agent-scope: the socket families' filter and Landlock's scopes first (the security reader, 2026-11-17).
        # The person's name is its one argument: what it asks is the configuration's (/etc/torq/agent-service.json).
        && builtins.match "/nix/store/[^ ]+/bin/torq-agent-scope --families /nix/store/[^ ]+-torq-agent-socket-families.bpf -- /nix/store/[^ ]+/bin/torq-agent-service dev" sc.ExecStart != null
        && sc.ProtectHome == true && !(sc ? PrivateTmp) && sc.NoNewPrivileges && sc.CapabilityBoundingSet == "" && sc.AmbientCapabilities == ""
        && sc.ProtectSystem == "strict" && sc.ReadWritePaths == [ "/var/lib/torq-agent-dev" ] && sc.InaccessiblePaths == [ "-/run/credentials" "-/run/nscd" "-/run/systemd/resolve" "-/run/avahi-daemon" "-/run/torq-llm" ]
        # The model proxy and the fence (ADR-057): never started without the fence that closes the account's
        # network, told where the proxy is, and the services that look a name up for anyone hidden. Nothing of a
        # coding tool's settings bound in (ADR-064).
        && builtins.elem "torq-agent-network.service" unit.requires && builtins.elem "torq-agent-network.service" unit.after
        && builtins.elem "torq-model-proxy.socket" unit.bindsTo && builtins.elem "torq-model-proxy.socket" unit.after
        && unit.environment.HTTPS_PROXY == "http://127.0.0.1:7801" && !(unit.environment ? TORQ_OPENCODE_PORT) && !(unit.environment ? OPENCODE_CONFIG_CONTENT)
        && !(sc ? BindReadOnlyPaths) && !(sc ? SocketBindAllow) && !(sc ? SocketBindDeny)
        # Bounded: what it runs cannot take the machine's memory or fill its process table (ADR-064).
        && sc.MemoryMax == "40%" && sc.TasksMax == 256 && sc.OOMPolicy == "continue"
        && sc.StateDirectory == "torq-agent-memory/dev" && sc.RestrictNamespaces && sc.ProtectControlGroups
        && !(sc ? LoadCredential) && lib.length sc.ExecStartPre == 1 && lib.hasPrefix "+/nix/store/" (lib.head sc.ExecStartPre) && lib.hasSuffix "/bin/torq-agent-fence-check torq-agent-dev" (lib.head sc.ExecStartPre) && (sc.ExecStopPost or [ ]) == [ ] && !(sc ? Delegate) && !(sc ? RemoveIPC)
        # Decided, not forgotten (2026-11-15): no MemoryDenyWriteExecute (modules/agent.nix says why). And a /dev/shm,
        # /tmp and /var/tmp of the unit's own.
        && !(sc ? MemoryDenyWriteExecute) && sc.TemporaryFileSystem == [ "/dev/shm:mode=1777,nosuid,nodev,size=1G" "/tmp:mode=1777,nosuid,nodev,size=1G" "/var/tmp:mode=1777,nosuid,nodev,size=1G" ]
      then "the unit is TorqOS's agent, fenced"
      else throw "agent-assertions: the agent's unit is not as it should be: ${builtins.toJSON sc}")
    # What the service's sandbox rests on besides: said, where the agent has a service.
    # Each the per-instance assertion's own message, which the template's check (below) does not share.
    (refuses "a delegated agent unit" (withEngine { systemd.services."torq-agent@dev".serviceConfig.Delegate = true; }) "systemd.services.\"torq-agent@dev\": no Delegate or DelegateSubgroup")
    (refuses "an agent unit's subgroup" (withEngine { systemd.services."torq-agent@dev".serviceConfig.DelegateSubgroup = "x"; }) "systemd.services.\"torq-agent@dev\": no Delegate or DelegateSubgroup")
    (refuses "a delegated template" (withEngine { systemd.services."torq-agent@".serviceConfig.Delegate = true; }) "in any torq-agent@ unit")
    # The agent's units say only what TorqOS's module writes (modules/agent.nix, intendedText): another part of
    # the configuration that changes one is refused here, at evaluation, by the unit and the setting. (The units
    # as built are held to the same text: tests/agent-units.nix. The control is "a provider and its model", above.)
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
    # A rules file that polkit reads first answers first (the audit of 2026-12-18, N7): by its name, its target, a
    # target that climbs, or a folder of its own where the rules are. One that sorts after, or is no rules file, is not refused.
    (refuses "a polkit rule that sorts first" { environment.etc."polkit-1/rules.d/00-a.rules".text = "// first"; } "\"polkit-1/rules.d/00-a.rules\": a polkit rules file whose name sorts before TorqOS's")
    (refuses "a polkit rule that sorts first, by its target" { environment.etc.innocent = { target = "/polkit-1//rules.d/./0.rules"; text = "// first"; }; } "\"innocent\": a polkit rules file")
    (refuses "a polkit rule that sorts first, climbing" { environment.etc.innocent = { target = "x/../polkit-1/rules.d/0.rules"; text = "// first"; }; } "\"innocent\": a polkit rules file")
    (refuses "polkit's rules folder replaced" { environment.etc."polkit-1/rules.d".source = ./removed-settings; } "\"polkit-1/rules.d\": a polkit rules file")
    (let ms = ours (failing { environment.etc."polkit-1/rules.d/50-later.rules".text = "// after"; environment.etc."polkit-1/rules.d/0-notes.txt".text = "x"; }); in
      if ms == [ ] then "a polkit rule that sorts after" else throw "agent-assertions: a polkit rule after TorqOS's is refused: ${builtins.toJSON ms}")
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
          && (configOf { torq.agent.projects.harness.opencode.enable = true; }).systemd.sockets.torq-model-proxy.socketConfig.ListenStream == [ "127.0.0.1:7801" "/run/torq-model-proxy/projects.sock" ]
          && builtins.elem "torq-model-proxy.socket" c.systemd.services.torq-agent-network.bindsTo
          && builtins.elem "torq-model-proxy.socket" c.systemd.services.torq-model-proxy.requires
          # Closed by default; what every program run as an agent is told of the proxy; nothing for a coding tool.
          && c.torq.agent.network.hosts == [ ] && !c.torq.agent.network.web
          && c.environment.etc."torq/agent-environment".text == "ANTHROPIC_BASE_URL=http://127.0.0.1:7801\nHTTPS_PROXY=http://127.0.0.1:7801\nNO_PROXY=127.0.0.1,localhost\nhttps_proxy=http://127.0.0.1:7801\nno_proxy=127.0.0.1,localhost\n"
          && !(c.environment.etc ? "claude-code/managed-settings.json") && !(c.environment.etc ? "torq/claude-code/managed-settings.json")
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
      # NixOS's nftables service replaces a table by its name (the audit of 2026-12-18, N7): one of its own named as the
      # fence's, by its attribute or by its `name`, or its ruleset or deletions naming it, is refused.
      (refuses "a table of NixOS's named as the fence's" { networking.nftables = { enable = true; tables.torq_agents = { family = "inet"; content = "chain out { }"; }; }; } "the table networking.nftables.tables.torq_agents names torq_agents")
      (refuses "a table of NixOS's named as the fence's, by its name" { networking.nftables = { enable = true; tables.mine = { name = "torq_agents"; family = "inet"; content = "chain out { }"; }; }; } "the table networking.nftables.tables.mine names torq_agents")
      (refuses "the fence's table in NixOS's ruleset" { networking.nftables = { enable = true; ruleset = "delete table inet torq_agents"; }; } "networking.nftables.ruleset names torq_agents")
      (refuses "the fence's table in NixOS's deletions" { networking.nftables = { enable = true; extraDeletions = "delete table inet torq_agents"; }; } "networking.nftables.extraDeletions names torq_agents")
      (let ms = ours (failing { networking.nftables = { enable = true; tables.mine = { family = "inet"; content = "chain out { }"; }; }; }); in
        if ms == [ ] then "a table of NixOS's of another name" else throw "agent-assertions: a table of another name is refused: ${builtins.toJSON ms}")
      # The owner's settings for the agents' network are torq.*, never an agent's to propose.
      (refuses "the agents' network as something an agent may propose" { torq.agent.mayPropose.settings = [ "torq.agent.network" ]; } "torq.* is never the agent's")
      # And where the proxy listens, or what it is built from, is not the configuration tree's at all.
      (let fence = import ../modules/settings-fence.nix { inherit lib; }; in
        if fence.fenced [ "torq" "modelProxy" "package" ] && fence.fenced [ "torq" "modelProxy" "port" ] && !(fence.fenced [ "torq" "agent" "network" "hosts" ]) && !(fence.fenced [ "torq" "agent" "network" "web" ])
        then "the proxy's own settings are fenced, the owner's are the tree's"
        else throw "agent-assertions: the settings fence does not hold torq.modelProxy, or holds the owner's own settings")
    ])
    # What an agent keeps, bounded (ADR-060): how long the agent's service keeps a conversation, in what it reads at
    # its start, 30 days unless set, 1 to 365; the home's limit, 10G unless set, at least 100M, given to the unit
    # that sets it at each start, which the agent's service comes after. Both the tree's, never an agent's.
    (let
      plain = configOf { };
      set = configOf (withEngine { torq.agent.history.days = 7; torq.agent.home.limit = "20G"; });
      unit = set.systemd.services."torq-agent@dev";
      fence = import ../modules/settings-fence.nix { inherit lib; };
      bad = v: !(builtins.tryEval (builtins.deepSeq v v)).success;
    in
      if (serviceJson plain).historyDays == 30 && (serviceJson set).historyDays == 7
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
    # each held by an assertion; only a name TorqOS knows; the agent told to ask it (ADR-064, `torq agent provider
    # local`); its own settings not the tree's.
    (let
      said = "users.users.torq-llm: the local model's account (ADR-061) is a system account in its own group and no other, alone in that group, with no password, no shell, no home and no SSH key";
      unitSaid = "systemd.services.torq-llm: the local model's unit has no network";
      local = extra: { imports = [ extra ]; torq.agent.local.model = "qwen3-4b-instruct-2507-q4km"; };
      asksLocal = { torq.agent.provider = "local"; };
    in lib.concatStringsSep ", " [
      (let c = configOf (withEngine { }); in
        if !(c.users.users ? torq-llm) && !(c.systemd.services ? torq-llm) && !(c.systemd.tmpfiles.settings ? "10-torq-llm") && c.torq.localModel.socket == null
          && (serviceJson c).provider == "anthropic"
        then "no local model, nothing of it" else throw "agent-assertions: a machine with no local model has something of one")
      (let c = configOf (local asksLocal); unit = c.systemd.services.torq-llm.serviceConfig; in
        if c.users.users.torq-llm.group == "torq-llm" && c.torq.localModel.socket == "/run/torq-llm/llm.sock"
          && unit.PrivateNetwork && unit.RestrictAddressFamilies == [ "AF_UNIX" ] && unit.IPAddressDeny == "any" && unit.MemoryDenyWriteExecute
          && unit.MemoryMax == "7G" && unit.WorkingDirectory == "/var/empty" && lib.hasInfix "/bin/env -i " unit.ExecStart
          && lib.hasInfix " --offline " unit.ExecStart && lib.hasInfix " --host /run/torq-llm/llm.sock " unit.ExecStart && !(lib.hasInfix " -hf " unit.ExecStart)
          && (let d = c.systemd.tmpfiles.settings."10-torq-llm"."/run/torq-llm".d; in d.mode == "2750" && d.user == "torq-llm" && d.group == "torq-model-proxy")
          && builtins.elem "-/run/torq-llm" c.systemd.services."torq-agent@dev".serviceConfig.InaccessiblePaths
          && (serviceJson c).provider == "local" && (serviceJson c).model == "qwen3-4b-instruct-2507-q4km"
          && ours (failing (local asksLocal)) == [ ]
        then "a local model: its account, its unit without a network, the agent told to ask it" else throw "agent-assertions: the local model is not as TorqOS's module sets it")
      # A local model set, and another provider chosen: the local one runs, the agent asks the one chosen.
      (let c = configOf (local (withEngine { })); in
        if c.systemd.services ? torq-llm && (serviceJson c).provider == "anthropic" && (serviceJson c).model == "claude-sonnet-4-5" then "a local model beside another provider"
        else throw "agent-assertions: a local model set changes the provider chosen")
      (let c = configOf (local { torq.agent.local = { threads = 3; context = 8192; memory = "5G"; }; }); unit = c.systemd.services.torq-llm.serviceConfig; in
        if lib.hasInfix " -t 3" unit.ExecStart && lib.hasInfix " -c 8192 " unit.ExecStart && unit.MemoryMax == "5G" then "its threads, context and memory are settings"
        else throw "agent-assertions: the local model's threads, context or memory are not followed")
      # Only a name TorqOS knows: a file or an address is no model.
      (if !(builtins.tryEval (configOf { torq.agent.local.model = "https://example.org/m.gguf"; }).torq.agent.local.model).success then "only a model TorqOS knows"
        else throw "agent-assertions: torq.agent.local.model takes a name TorqOS does not know")
      (refuses "the agent asks the local model, where none is set" asksLocal "torq.agent.provider: `local` is the model on this machine, and none is set")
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
    # The audit of 2026-12-18, L6: each agent's account and the secrets daemon's are held to what they are said to be,
    # as the checker's, the proxy's and the local model's are: no group but its own (by the account or by a group's
    # members), no password, never one the Nix daemon serves.
    (let said = "users.users.torq-agent-dev: dev's agent account (ADR-051 3) is a system account in its own group and no other"; in lib.concatStringsSep ", " [
      (refuses "an agent in wheel, by the group's members" { users.groups.wheel.members = [ "torq-agent-dev" ]; } said)
      (refuses "an agent in another group" { users.users.torq-agent-dev.extraGroups = [ "wheel" ]; } said)
      (refuses "an agent the Nix daemon serves" { nix.settings.allowed-users = [ "torq-agent-dev" ]; } said)
      (refuses "an agent the Nix daemon trusts, by its group" { nix.settings.trusted-users = [ "@torq-agent-dev" ]; } said)
      (refuses "everyone served by the Nix daemon" { nix.settings.allowed-users = [ "*" ]; } said)
      (refuses "a password for an agent" { users.users.torq-agent-dev.hashedPassword = lib.mkForce "$6$x$y"; } said)
      (refuses "an SSH key for an agent" { users.users.torq-agent-dev.openssh.authorizedKeys.keys = [ "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAsQmVpCCIItKDMwqNcgAQIAJH9uMP0VsxjvXJkusubc x" ]; } said)
      (refuses "another account in an agent's group" { users.users.dev.group = lib.mkForce "torq-agent-dev"; } said)
      (refuses "another account in an agent's group, by its groups" { users.users.dev.extraGroups = [ "torq-agent-dev" ]; } said)
      (refuses "another account in an agent's group, as a member" { users.groups.torq-agent-dev.members = [ "dev" ]; } said)
      # The journal's group is the one more it may have, and only by its own setting.
      (let ms = ours (failing { torq.agent.journal = true; }); in if ms == [ ] then "the journal's group, by `torq agent journal`" else throw "agent-assertions: torq.agent.journal is refused: ${builtins.toJSON ms}")
      (refuses "the journal's group, set by hand" { users.users.torq-agent-dev.extraGroups = [ "systemd-journal" ]; } said)
    ])
    (let said = "users.users.torq-secrets: the secrets daemon's account (ADR-052) is a system account in its own group and no other"; in lib.concatStringsSep ", " [
      (refuses "the secrets daemon in wheel, by the group's members" { users.groups.wheel.members = [ "torq-secrets" ]; } said)
      (refuses "the secrets daemon in another group" { users.users.torq-secrets.extraGroups = [ "wheel" ]; } said)
      (refuses "the secrets daemon served by the Nix daemon" { nix.settings.allowed-users = [ "@torq-secrets" ]; } said)
      (refuses "a password for the secrets daemon" { users.users.torq-secrets.hashedPassword = lib.mkForce "$6$x$y"; } said)
      (refuses "another account in the secrets daemon's group" { users.users.dev.group = lib.mkForce "torq-secrets"; } said)
      (refuses "another account in the secrets daemon's group, by its groups" { users.users.dev.extraGroups = [ "torq-secrets" ]; } said)
      (refuses "another account in the secrets daemon's group, as a member" { users.groups.torq-secrets.members = [ "dev" ]; } said)
    ])
    # The account a person's projects' VMs run as (ADR-062, amended 2026-12-18; the audit's M1): there where a harness
    # is enabled, `torq-project-<person>`, never the person's agent's; its unit runs as it, keeps what it keeps outside
    # the agent's home, and is the tree's to change no more than any TorqOS unit; the account is held as the others are.
    (let
      projects = extra: { imports = [ extra ]; torq.agent.projects.harness.opencode.enable = true; };
      said = "users.users.torq-project-dev: the account dev's projects' VMs run as (ADR-062) is a system account in its own group and no other";
      c = configOf (projects { });
      unit = c.systemd.services."torq-project-dev@".serviceConfig;
      fence = import ../modules/settings-fence.nix { inherit lib; };
    in lib.concatStringsSep ", " [
      (let ms = ours (failing (projects { })); in if ms == [ ] then "projects, plain" else throw "agent-assertions: a plain configuration with a projects' harness fails: ${builtins.toJSON ms}")
      (if (configOf { }).torq.agent.projectAccounts == { } && !((configOf { }).users.users ? torq-project-dev) then "no harness, no projects' account"
        else throw "agent-assertions: a projects' account is made where no harness is enabled")
      (if c.torq.agent.projectAccounts == { torq-project-dev = "dev"; } && c.torq.agent.agents == { torq-agent-dev = "dev"; }
          && unit.User == "torq-project-dev" && unit.Group == "torq-project-dev" && unit.SupplementaryGroups == [ "kvm" ]
          && lib.hasInfix " --state /var/lib/torq-project-dev/%i " unit.ExecStart && !(lib.hasInfix "torq-agent-dev" unit.ExecStart)
          && unit.ReadWritePaths == [ "/var/lib/torq-project-dev" "/run/torq-session/dev/%i" ] && unit.RestrictAddressFamilies == [ "AF_UNIX" ]
          && c.users.users.torq-project-dev.extraGroups == [ ] && c.users.users.torq-project-dev.home == "/var/empty"
        then "a project's VM runs as the projects' account, and keeps its own outside the agent's home"
        else throw "agent-assertions: a project's VM's unit is not the projects' account's: ${builtins.toJSON { inherit (unit) User Group ExecStart ReadWritePaths; }}")
      (if fence.fenced [ "systemd" "services" "torq-project-dev@" "serviceConfig" "User" ] && fence.fenced [ "systemd" "services" "torq-project-prepare-dev@" ] && fence.fenced [ "torq" "modelProxy" ]
        then "the projects' units are not the tree's"
        else throw "agent-assertions: the settings fence does not hold the projects' units")
      (refuses "the projects' account in the hypervisor's group" (projects { users.users.torq-project-dev.extraGroups = [ "kvm" ]; }) said)
      (refuses "the projects' account in wheel, by the group's members" (projects { users.groups.wheel.members = [ "torq-project-dev" ]; }) said)
      (refuses "the projects' account served by the Nix daemon" (projects { nix.settings.allowed-users = [ "torq-project-dev" ]; }) said)
      (refuses "a password for the projects' account" (projects { users.users.torq-project-dev.hashedPassword = lib.mkForce "$6$x$y"; }) said)
      (refuses "a shell for the projects' account" (projects ({ pkgs, ... }: { users.users.torq-project-dev.shell = lib.mkForce pkgs.bash; })) said)
      (refuses "a home for the projects' account" (projects { users.users.torq-project-dev.home = lib.mkForce "/var/lib/torq-agent-dev"; }) said)
      (refuses "a lingering projects' account" (projects { users.users.torq-project-dev.linger = lib.mkForce true; }) said)
      (refuses "another account in the projects' account's group" (projects { users.users.torq-agent-dev.group = lib.mkForce "torq-project-dev"; }) said)
      (refuses "another account in the projects' account's group, by its groups" (projects { users.users.dev.extraGroups = [ "torq-project-dev" ]; }) said)
      (refuses "another account in the projects' account's group, as a member" (projects { users.groups.torq-project-dev.members = [ "dev" ]; }) said)
      # A person named prepare-<someone>: their VMs' unit would be the unit that prepares <someone>'s.
      (refuses "a person named as the unit that prepares another's" (projects { torq.agent.people = [ "dev" "prepare-dev" ]; users.users.prepare-dev.isNormalUser = true; }) "prepare-dev begins `prepare-`")
      (refuses "an SSH key for the projects' account" (projects { users.users.torq-project-dev.openssh.authorizedKeys.keys = [ "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAsQmVpCCIItKDMwqNcgAQIAJH9uMP0VsxjvXJkusubc x" ]; }) said)
      # Its name's limit is measured against the account: `torq-project-<name>` (18 characters of name).
      (refuses "too long for a projects' account" (projects { torq.agent.people = [ "dev" "abcdefghijklmnopqrs" ]; users.users.abcdefghijklmnopqrs.isNormalUser = true; }) "abcdefghijklmnopqrs is too long a name to have projects (at most 18 characters)")
      (let ms = ours (failing (projects { torq.agent.people = [ "dev" "abcdefghijklmnopqr" ]; users.users.abcdefghijklmnopqr.isNormalUser = true; })); in
        if ms == [ ] then "18 characters fit a projects' account" else throw "agent-assertions: a name of 18 characters is refused for projects: ${builtins.toJSON ms}")
      (refuses "a person named as a projects' account" { users.users.torq-project-y.isNormalUser = true; } "torq-project-y is a person named as an agent account is")
      (refuses "a person in people named as a projects' account" { torq.agent.people = [ "torq-project-x" ]; users.users.torq-project-x.isNormalUser = true; } "torq-project-x is named as an agent account is")
      # polkit's rule refuses it as it refuses an agent.
      (if lib.hasInfix "subject.user.indexOf(\"torq-project-\") === 0" c.environment.etc."polkit-1/rules.d/00-torq-agents.rules".text then "polkit refuses the projects' accounts"
        else throw "agent-assertions: polkit's rule does not name the projects' accounts")
    ])
    (refuses "SETENV in sudoers text" ({ config, ... }: {
      security.sudo.extraConfig = "%wheel ALL=(root) NOPASSWD: SETENV: ${config.torq.agent.launcher}/bin/torq-agent-run";
    }) "a rule for torq-agent-run with SETENV")
  ];
in
pkgs.runCommand "torq-agent-assertions" { } ''
  echo ${lib.escapeShellArg (lib.concatStringsSep "\n" cases)} > $out
''
