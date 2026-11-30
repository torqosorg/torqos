# A local model for the agents (ADR-061): a model that runs on this machine, asked by opencode through TorqOS's
# model proxy and recorded there as Anthropic's requests are.
#
# `torq agent local model <name>` names one of the models TorqOS knows (local-model/catalogue.nix): nothing else is
# taken, here or by torqcli (the setting is a closed set of names). Not set, the default: no model, no account, no
# unit, nothing fetched. Set: the file is fetched by Nix when the system is built, from the address the catalogue
# pins to a commit, and checked against its SHA-256; nothing is fetched while it runs.
#
# It runs as `torq-llm`, a locked system account alone in its own group, in a unit with no network at all (a network
# namespace of its own with nothing in it, unix sockets only). llama.cpp's server listens on a unix socket,
# /run/torq-llm/llm.sock, in a directory that only its own account, the model proxy's (its group) and root can
# enter. So nothing but the model proxy reaches it; the agents' accounts reach the proxy (ADR-057), which passes on
# one request alone, `POST /local/v1/chat/completions`, and records it. Every program run as an agent also has
# the directory hidden (modules/agent.nix, modules/agent-run.sh).
#
# All of `torq.*` is never an agent's to propose (the broker's rule): no agent chooses its model, or changes this
# unit. `torq.localModel.*` (what the model runs with, the catalogue) is not the configuration tree's either
# (modules/settings-fence.nix).
{ config, lib, pkgs, ... }:

let
  cfg = config.torq.agent.local;
  own = config.torq.localModel;
  chosen = if cfg.model == null then null else own.catalogue.${cfg.model};
  enabled = chosen != null;
  account = "torq-llm";
  proxyAccount = "torq-model-proxy";
  noShell = "${pkgs.shadow}/bin/nologin";
  # Where it listens (proxy/src/lib.rs, `LOCAL_SOCKET`: the proxy's constant, not a setting).
  dir = "/run/torq-llm";
  socket = "${dir}/llm.sock";
  context = if cfg.context != null then cfg.context else chosen.context;
  memory = if cfg.memory != null then cfg.memory else chosen.memory;
  # What opencode may ask for in one answer: the catalogue's, and never more than a quarter of the context.
  output = lib.min chosen.output (context / 4);
  file = pkgs.fetchurl {
    name = "${cfg.model}.gguf";
    inherit (chosen) url sha256;
  };
  # llama.cpp's server, and only what it is told here. Not one flag that fetches anything (-hf, --model-url, the
  # presets), nor its web pages, its slots' view, its tools or its fetcher of other sites (--tools,
  # --ui-mcp-proxy: off by default, never on). `--offline`: it never looks for its old cache online at its start.
  # One conversation at a time (`-np 1`), with the whole context. Its name to the API is the catalogue's.
  args = [
    "-m" "${file}"
    "--host" socket
    "--offline"
    "--no-ui"
    "--no-slots"
    "-np" "1"
    "-c" (toString context)
    # What it keeps of earlier prompts in memory besides the conversation under way (a conversation and its title
    # are asked in turn, and each would otherwise be read again from its start): bounded, within the unit's memory.
    "--cache-ram" "1024"
    "--jinja"
    "-a" cfg.model
  ] ++ lib.optionals (cfg.threads != null) [ "-t" (toString cfg.threads) ]
    ++ lib.optionals (chosen.template != null) [ "--chat-template" chosen.template ]
    # A file that says it holds less than the context it is run with (a test's tiny model, whose file says 2048):
    # llama.cpp would cut the context to that; told otherwise.
    ++ lib.optionals (chosen.contextKey != null) [ "--override-kv" "${chosen.contextKey}=int:${toString context}" ];
  # As root, before it starts: its directory there, the account's, the proxy's group, set-group-id so that the
  # socket made in it is the proxy's group's too; and the socket a start before left (llama-server does not remove
  # it, and then cannot listen).
  prepare = pkgs.writeShellScript "torq-llm-prepare" ''
    set -eu
    ${pkgs.coreutils}/bin/mkdir -p ${dir}
    ${pkgs.coreutils}/bin/chown ${account}:${proxyAccount} ${dir}
    ${pkgs.coreutils}/bin/chmod 2750 ${dir}
    ${pkgs.coreutils}/bin/rm -f ${socket}
  '';
  entry = lib.types.submodule {
    options = {
      title = lib.mkOption { type = lib.types.str; };
      url = lib.mkOption { type = lib.types.strMatching "https://huggingface[.]co/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+/resolve/[0-9a-f]{40}/([A-Za-z0-9_.-]+/)*[A-Za-z0-9_.-]+[.]gguf"; };
      sha256 = lib.mkOption { type = lib.types.strMatching "[0-9a-f]{64}"; };
      bytes = lib.mkOption { type = lib.types.ints.positive; };
      licence = lib.mkOption { type = lib.types.str; };
      context = lib.mkOption { type = lib.types.ints.between 512 262144; };
      output = lib.mkOption { type = lib.types.ints.positive; };
      memory = lib.mkOption { type = lib.types.strMatching "[1-9][0-9]*[MG]"; };
      template = lib.mkOption { type = lib.types.nullOr (lib.types.strMatching "[a-z0-9_.-]+"); };
      contextKey = lib.mkOption { type = lib.types.nullOr (lib.types.strMatching "[a-z0-9_]+[.]context_length"); default = null; };
    };
  };
in
{
  options.torq.localModel = {
    catalogue = lib.mkOption {
      type = lib.types.attrsOf entry;
      internal = true;
      description = "The local models TorqOS knows, by name: the only ones `torq agent local model` takes (local-model/catalogue.nix, defined below, so that another definition adds to them and cannot take them away). A VM test adds a tiny one; nothing a machine's configuration tree says can (modules/settings-fence.nix).";
    };
    package = lib.mkOption {
      type = lib.types.package;
      internal = true;
      default = pkgs.callPackage ../local-model/package.nix { };
      defaultText = lib.literalExpression "pkgs.callPackage ../local-model/package.nix { }";
      description = "llama.cpp, as the local model runs it (nixpkgs' with every x86 CPU variant, local-model/package.nix).";
    };
    socket = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      internal = true;
      readOnly = true;
      default = if enabled then socket else null;
      description = "Where the local model listens, where one is set: the model proxy passes the agents' requests for it there (modules/model-proxy.nix).";
    };
    opencode = lib.mkOption {
      type = lib.types.nullOr lib.types.attrs;
      internal = true;
      readOnly = true;
      default = if enabled then { name = cfg.model; inherit (chosen) title; inherit context output; } else null;
      description = "What opencode is told of the local model, where one is set (modules/agent.nix): its name, its title, its context and the most it asks for in one answer.";
    };
  };

  options.torq.agent.local = {
    model = lib.mkOption {
      type = lib.types.nullOr (lib.types.enum (lib.attrNames own.catalogue));
      default = null;
      example = "qwen3-4b-instruct-2507-q4km";
      description = ''
        A model that runs on this machine, for the agents: opencode asks it (`torq agent assistant opencode`), through
        TorqOS's model proxy, which records each request as it records Anthropic's. No account, no key and no
        network: what the agent asks stays on this machine. Only a model TorqOS knows: `qwen3-4b-instruct-2507-q4km`
        (Qwen3 4B Instruct 2507, Apache-2.0, a 2.5 GB download, 5 to 6 GB of memory while it runs) or
        `qwen2.5-coder-1.5b-instruct-q4km` (Qwen2.5 Coder 1.5B Instruct, Apache-2.0, 1.1 GB, 2 to 3 GB). The file
        is downloaded when the system is built, from Hugging Face, and checked; it is part of the system from then
        on. Not set, the default: no model, nothing downloaded.

        On the processor alone, a model is slow: on a machine without AVX2 a first question of opencode's takes
        minutes. A recent laptop's processor answers in seconds to a minute. Smaller is faster and less able.
      '';
    };
    threads = lib.mkOption {
      type = lib.types.nullOr (lib.types.ints.between 1 1024);
      default = null;
      description = "How many of the processor's threads the local model uses. Not set: as many as llama.cpp chooses (the processor's cores). Fewer leaves more of the machine to everything else, and answers more slowly.";
    };
    context = lib.mkOption {
      type = lib.types.nullOr (lib.types.ints.between 2048 262144);
      default = null;
      description = "How many tokens of a conversation the local model holds (its context). Not set: the model's own default in TorqOS's list (16384). More takes more memory; opencode is told the same number, and makes a long conversation shorter when it nears it.";
    };
    memory = lib.mkOption {
      type = lib.types.nullOr (lib.types.strMatching "[1-9][0-9]*[MG]");
      default = null;
      example = "8G";
      description = "The most memory the local model may use (systemd's MemoryMax: `6G`, `4096M`). Not set: enough for the model at its default context, by TorqOS's list. Past it, the model is stopped and started again.";
    };
  };

  config = lib.mkMerge [ { torq.localModel.catalogue = import ../local-model/catalogue.nix; } (lib.mkIf enabled {
    assertions = [
      {
        # Its account is what it is said to be, as the model proxy's is (modules/model-proxy.nix): each line is one way
        # it could become more (tests/agent-assertions.nix).
        assertion = let u = config.users.users.${account}; in
          u.isSystemUser && !u.isNormalUser && u.group == account && u.extraGroups == [ ]
          && lib.all (g: !(builtins.elem account g.members)) (lib.attrValues config.users.groups)
          && config.users.groups.${account}.members == [ ]
          && lib.all (n: n == account || config.users.users.${n}.group != account) (lib.attrNames config.users.users)
          && u.hashedPassword == "!" && u.password == null && u.hashedPasswordFile == null
          && u.initialPassword == null && u.initialHashedPassword == null
          && u.shell == noShell && u.home == "/var/empty" && !u.createHome
          && u.openssh.authorizedKeys.keys == [ ] && u.openssh.authorizedKeys.keyFiles == [ ];
        message = "users.users.${account}: the local model's account (ADR-061) is a system account in its own group and no other, alone in that group, with no password, no shell, no home and no SSH key: it reads everything the agents ask the local model.";
      }
      {
        # The proxy is the one way to it, and is there only where a person has an agent.
        assertion = config.torq.agent.agents != { };
        message = "torq.agent.local.model: a local model is for the agents, asked through TorqOS's model proxy, and no one has an agent (`torq agent people`).";
      }
      {
        # Its unit says what is written here and keeps the network closed, whatever else the configuration says of it.
        assertion = let s = config.systemd.services.torq-llm.serviceConfig; in
          s.PrivateNetwork == true && s.RestrictAddressFamilies == [ "AF_UNIX" ] && s.IPAddressDeny == "any"
          && s.User == account && s.Group == account && s.CapabilityBoundingSet == "" && s.NoNewPrivileges == true
          && s.ProtectSystem == "strict" && s.ReadWritePaths == [ dir ];
        message = "systemd.services.torq-llm: the local model's unit has no network (PrivateNetwork, unix sockets only, no address), runs as ${account} with no privilege, and writes only ${dir} (ADR-061).";
      }
    ];

    users.users.${account} = {
      isSystemUser = true;
      group = account;
      description = "TorqOS local model (answers the agents, through the model proxy only)";
      hashedPassword = "!";
      shell = noShell;
      home = "/var/empty";
      createHome = false;
    };
    users.groups.${account} = { };

    # Its directory, from boot, and kept while the machine runs (not a RuntimeDirectory, which systemd removes at every
    # stop and restart: a directory removed takes away with it the mounts that hide it from the agents' programs
    # already running, and the one made in its place is seen by them).
    systemd.tmpfiles.settings."10-torq-llm".${dir}.d = { mode = "2750"; user = account; group = proxyAccount; };

    systemd.services.torq-llm = {
      description = "TorqOS: the agents' local model, ${chosen.title}, asked only through the model proxy (ADR-061)";
      wantedBy = [ "multi-user.target" ];
      after = [ "systemd-tmpfiles-setup.service" ];
      serviceConfig = {
        ExecStartPre = "+${prepare}";
        # Its environment emptied: llama.cpp takes any of its flags from LLAMA_ARG_* too (and HF_TOKEN, LLAMA_CACHE,
        # GGML_BACKEND_PATH, a library to load), and whatever the service manager gives every unit is not read.
        ExecStart = "${pkgs.coreutils}/bin/env -i ${lib.getExe' own.package "llama-server"} ${lib.escapeShellArgs args}";
        User = account;
        Group = account;
        # ggml loads its CPU code from its own package, and from the working directory: an empty one.
        WorkingDirectory = "/var/empty";
        # It makes its socket, and nothing else; the socket is the proxy's group's (the directory's set-group-id),
        # and no one else's.
        ReadWritePaths = [ dir ];
        UMask = "0007";
        # No network at all: a namespace of its own with nothing in it, unix sockets only, no address. (A socket
        # in the filesystem is reached across namespaces.)
        PrivateNetwork = true;
        RestrictAddressFamilies = [ "AF_UNIX" ];
        IPAddressDeny = "any";
        NoNewPrivileges = true;
        CapabilityBoundingSet = "";
        AmbientCapabilities = "";
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        PrivateDevices = true;
        PrivateIPC = true;
        PrivateUsers = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectControlGroups = true;
        ProtectClock = true;
        ProtectHostname = true;
        ProtectProc = "invisible";
        ProcSubset = "pid";
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        RemoveIPC = true;
        KeyringMode = "private";
        SystemCallArchitectures = "native";
        SystemCallFilter = [ "@system-service" "~@privileged" ];
        SystemCallErrorNumber = "EPERM";
        # What the agents ask passes through it: no core of it.
        LimitCORE = 0;
        MemoryMax = memory;
        TasksMax = 256;
        # It stops cleanly on an interrupt.
        KillSignal = "SIGINT";
        Restart = "on-failure";
        RestartSec = 5;
      };
    };
  })
  ];
}
