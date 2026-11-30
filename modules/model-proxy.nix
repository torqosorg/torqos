# The model proxy and the agents' closed network (ADR-057).
#
# Two things, on wherever a person has an agent account (`torq.agent.people`):
#
# 1. `torq-model-proxy`, a service with an account of its own, listening on this machine only
#    (127.0.0.1, port 7801). An agent's engine asks its model there (Claude Code's ANTHROPIC_BASE_URL), and the
#    proxy passes each request to the model's service as it came and writes a line to that person's record
#    (/var/lib/torq-model-proxy/<person>/, which the person reads and no agent does). It names the caller from
#    the kernel's word (its socket diagnostics), never from what the caller says. It is also the agents' way to the
#    sites they may reach (HTTPS_PROXY): sign-in, the owner's list (`torq.agent.network.hosts`), every site
#    where the owner opens the web (`torq.agent.network.web`). Each site asked for is recorded, allowed or not.
#
# 2. The fence around the agents' accounts: a rule of the kernel's own packet filter, by the account a
#    connection belongs to. An agent's account reaches the proxy (and the secrets daemon, which names its
#    caller the same way and asks the person), and nothing else: no other address, of this machine or any
#    other, IPv4 or IPv6, and no DNS. Other accounts are not touched by it. The services that would look a
#    name up for anyone who asks (nscd, systemd-resolved) are closed to the agents where they run
#    (modules/agent.nix, modules/agent-run.sh) and on the system bus (below).
#
# All of `torq.*` is never an agent's to propose (the broker's rule, broker/src/agent.rs), so no agent can
# list a site or open the web. `torq.modelProxy.*` is not the configuration tree's either
# (modules/settings-fence.nix): where the proxy listens and what it is built from are TorqOS's.
{ config, lib, pkgs, ... }:

let
  cfg = config.torq.modelProxy;
  net = config.torq.agent.network;
  # Each agent account and its person (modules/agent.nix).
  agents = config.torq.agent.agents;
  enabled = agents != { };
  account = "torq-model-proxy";
  noShell = "${pkgs.shadow}/bin/nologin";
  # The record (wire/src/activity.rs, `DIR`): torqcli reads it there, as the person.
  record = "/var/lib/torq-model-proxy";
  address = "http://127.0.0.1:${toString cfg.port}";
  # What the proxy is told (proxy/src/lib.rs, `Settings`). Named in the unit by its store path, so a change
  # of any of it restarts the proxy.
  settings = pkgs.writeText "torq-model-proxy.json" (builtins.toJSON ({
    inherit (cfg) port;
    inherit agents;
    inherit (net) hosts web;
    # Whether a local model answers here (modules/local-model.nix, ADR-061): where it is, the proxy's own constant.
    local = config.torq.localModel.socket != null;
    # Projects' VMs (ADR-062 4), where a harness is enabled: served on a socket of their own (below), the web as the
    # owner says for them.
  } // lib.optionalAttrs projectsServed {
    projects.web = config.torq.agent.projects.web;
  }));
  # Where projects' VMs reach the proxy (ADR-062 4): where a harness is enabled, as their VMs are (modules/agent-guest.nix).
  projectsServed = lib.any (h: h.enable) (lib.attrValues config.torq.agent.harness);
  projectsSocket = "/run/torq-model-proxy/projects.sock";
  secretsPort = 7800; # wire/src/secrets.rs, `PORT`
  nft = lib.getExe pkgs.nftables;
  quoted = names: lib.concatMapStringsSep ", " (n: "\"${n}\"") names;
  # The fence, as the kernel's packet filter takes it. A table of its own, replaced whole in one step (the
  # first two lines make "delete" safe where there is none yet). Only packets that belong to a socket of an
  # agent's account are judged; every other packet leaves the chain untouched (policy accept). An agent's
  # packet is let through to the proxy's port on 127.0.0.1, from 127.0.0.1 exactly (the daemons name their caller
  # by its ports, which on another loopback address anyone could take), and the secrets daemon's, where there is one,
  # and refused otherwise, at once, so a program fails quickly and says "connection refused".
  rules = pkgs.writeText "torq-agents.nft" ''
    table inet torq_agents
    delete table inet torq_agents
    table inet torq_agents {
      chain out {
        type filter hook output priority filter; policy accept;
        meta skuid { ${quoted (lib.attrNames agents)} } jump agent
      }
      chain agent {
        oifname "lo" ip saddr 127.0.0.1 ip daddr 127.0.0.1 tcp dport { ${lib.concatMapStringsSep ", " toString ([ cfg.port ] ++ lib.optional config.torq.secrets.enable secretsPort)} } accept
        ${ownRules}meta l4proto tcp reject with tcp reset
        reject with icmpx admin-prohibited
      }
    ${ownInput}
    }
  '';
  # opencode's own HTTP server (ADR-058), where it is the engine: `opencode acp` drives itself through a server it
  # opens on 127.0.0.1, and the fence would refuse it its own connection. Each person's agent gets a port of its
  # own for it (7810 and up, in the order of the agents' names: adding a person can move the ports of those after,
  # which changes their units' environment, so a switch restarts those that run), and the fence lets through to
  # that port, and back from it, exactly what goes between sockets of that agent's own service: by the account on
  # the way out, by the receiving socket's control group on the way in (a set per agent, `own_<n>`, which the
  # agent's service puts its control group in as it starts, `torq-agent-own-port`). So no other account reaches the
  # server (its packets are let in, and the server's answers are dropped before they reach anyone but the agent's
  # service), and the agent reaches nothing else through the port (a program of the agent's that listens there in
  # the server's place is not in the set, and nor is anything another account listens there with). The server also
  # asks a password, new at every start (agent/src/service/engine.rs).
  #
  # A connection to the port counts only if it began with a SYN to the port that the fence saw reach a socket in the
  # set: that SYN marks the connection (conntrack's mark, `mark`), and every later packet to the port, and every packet
  # from it, must carry the mark. Without it, TCP's simultaneous open got through (the security reader, 2026-11-17):
  # another account's program bound to the port while it is free and connecting to an agent's socket that is
  # connecting to the port at the same moment sends a SYN *from* the port to a socket in the set, which was taken;
  # the connection was then established, and the agent's later packets to the port were not new. The mark is one
  # byte, the conntrack mark's top one (0xff000000), a value of its own for each agent (its index + 1), set with the
  # rest of the mark kept as it was: no other user of the mark is clobbered (none in TorqOS; NixOS's own firewall uses
  # none; tools that use one, a VPN's, use low bits), and one agent's mark is no use on another's port.
  opencodeBridged = config.torq.agent.assistant == "opencode";
  agentNames = lib.attrNames agents;
  firstOwnPort = 7810;
  lastOwnPort = 7999;
  markMask = "0xff000000";
  hex = n: "0x${lib.toLower (lib.fixedWidthString 8 "0" (lib.toHexString n))}";
  ownPorts = lib.optionalAttrs opencodeBridged (lib.listToAttrs (lib.imap0 (i: a: lib.nameValuePair a { port = firstOwnPort + i; set = "own_${toString i}"; mark = hex ((i + 1) * 16777216); }) agentNames));
  ownRules = lib.concatStrings (lib.mapAttrsToList (a: o: ''
    meta skuid "${a}" oifname "lo" ip saddr 127.0.0.1 ip daddr 127.0.0.1 tcp dport ${toString o.port} accept
    meta skuid "${a}" oifname "lo" ip saddr 127.0.0.1 ip daddr 127.0.0.1 tcp sport ${toString o.port} ct direction reply accept
  '') ownPorts);
  # On the way in: a new connection to the port only to a socket in the set, and marked; anything else to the port
  # only if marked; anything from the port only if marked, and to a socket in the set. (`nft list` prints these
  # sets as `typeof socket cgroupv2 level 0`: how nftables 1.1.6 prints that key, whatever its level; the rules say
  # level 3, and are what is matched.)
  ownInput = lib.optionalString (ownPorts != { }) ''
    ${lib.concatStrings (lib.mapAttrsToList (_: o: ''
      set ${o.set} {
        typeof socket cgroupv2 level 3
      }
    '') ownPorts)}
      chain in {
        type filter hook input priority filter; policy accept;
    ${lib.concatStrings (lib.mapAttrsToList (_: o: ''
        iifname "lo" tcp dport ${toString o.port} ct state new socket cgroupv2 level 3 @${o.set} ct mark set ct mark and 0x00ffffff or ${o.mark} accept
        iifname "lo" tcp dport ${toString o.port} ct mark and ${markMask} != ${o.mark} drop
        iifname "lo" tcp sport ${toString o.port} ct mark and ${markMask} == ${o.mark} socket cgroupv2 level 3 @${o.set} accept
        iifname "lo" tcp sport ${toString o.port} drop
    '') ownPorts)}  }
  '';
  # `torq-agent-own-port add|remove <agent>`: the control group this runs in (the agent's service's, whose
  # ExecStartPre and ExecStopPost run it as root) put in, or taken out of, that agent's set. And `restore`: each
  # running agent service's group put back, after the fence's table was loaded anew (a reload empties the sets).
  ownPort = pkgs.writeShellApplication {
    name = "torq-agent-own-port";
    runtimeInputs = [ pkgs.nftables pkgs.coreutils pkgs.gnused config.systemd.package ];
    text = ''
      set_of() {
        case "$1" in
          ${lib.concatStrings (lib.mapAttrsToList (a: o: "${a}) echo ${o.set} ;;\n") ownPorts)}
          *) echo "torq-agent-own-port: $1 has no port of its own for opencode" >&2; exit 2 ;;
        esac
      }
      case "''${1-}" in
        add | remove)
          set=$(set_of "''${2:?torq-agent-own-port add|remove <agent>}")
          group=$(sed -n 's|^0::/||p' /proc/self/cgroup)
          case "$group" in
            system.slice/system-torq\\x2dagent.slice/torq-agent@*.service) ;;
            *) echo "torq-agent-own-port: run from an agent's service only, not from $group" >&2; exit 2 ;;
          esac
          if [ "$1" = add ]; then
            nft add element inet torq_agents "$set" "{ \"$group\" }"
          else
            nft delete element inet torq_agents "$set" "{ \"$group\" }"
          fi
          ;;
        restore)
          ${lib.concatStrings (lib.mapAttrsToList (a: o: ''
          group=$(systemctl show -P ControlGroup -- "torq-agent@${agents.${a}}.service" || true)
          if [ -n "$group" ]; then
            nft add element inet torq_agents ${o.set} "{ \"''${group#/}\" }" || echo "torq-agent-own-port: ${a}'s service could not be named again: its opencode cannot reach its own server until it starts again" >&2
          fi
          '') ownPorts)}
          ;;
        *) echo "usage: torq-agent-own-port add|remove <agent> | restore" >&2; exit 2 ;;
      esac
    '';
  };
  # Whether the fence is there for one agent account, by the kernel's word and not by its unit's: the unit stays
  # active through a `nft flush ruleset` or a table deleted by hand, which leave the account the whole network
  # (the security reader, 2026-11-17). The table must be loaded, its rule must name the account (nft writes the
  # account by its number, or by its name), and its chain must refuse. Asked by the agent's service before it
  # starts (modules/agent.nix) and by `torq agent run` (modules/agent-run.sh), as root.
  fenceCheck = pkgs.writeShellApplication {
    name = "torq-agent-fence-check";
    runtimeInputs = [ pkgs.nftables pkgs.coreutils pkgs.gnugrep pkgs.getent ];
    text = ''
      agent=''${1:?torq-agent-fence-check <agent account>}
      refuse() {
        echo "the fence that closes $agent's network is not in place ($1), and nothing is run as the agent without it. An administrator can put it back: systemctl restart torq-agent-network" >&2
        exit 1
      }
      uid=$(getent passwd -- "$agent" | cut -d: -f3) || refuse "no such account"
      [ -n "$uid" ] || refuse "no such account"
      table=$(nft list table inet torq_agents 2>/dev/null) || refuse "its table, inet torq_agents, is not loaded"
      rule=$(printf '%s\n' "$table" | grep -E '^[[:space:]]*meta skuid .* jump agent$' || true)
      # The rule's words, one a line: the account named, by its name or its number.
      printf '%s\n' "$rule" | tr -d '{},"' | tr -s ' \t' '\n' | grep -qx -e "$agent" -e "$uid" || refuse "its rule does not name $agent"
      printf '%s\n' "$table" | grep -qE '^[[:space:]]*reject with icmpx admin-prohibited$' || refuse "its chain refuses nothing"
      # Where opencode is the engine: the rules that keep everyone else from the agent's own port (ownInput).
      case "$agent" in
        ${lib.concatStrings (lib.mapAttrsToList (a: o: "${a}) port=${toString o.port} mark=${o.mark} ;;\n") ownPorts)}
        *) port="" mark="" ;;
      esac
      if [ -n "$port" ]; then
        for want in "tcp dport $port ct mark & ${markMask} != $mark drop" "tcp sport $port drop"; do
          printf '%s\n' "$table" | grep -qxE "[[:space:]]*iifname \"lo\" $want" || refuse "its rule that keeps every other account from opencode's own port, $port, is not there"
        done
      fi
    '';
  };
in
{
  options.torq.modelProxy = {
    package = lib.mkOption {
      type = lib.types.package;
      description = "torq-model-proxy package (set by the TorqOS flake).";
    };
    port = lib.mkOption {
      type = lib.types.port;
      internal = true;
      readOnly = true;
      default = 7801;
      description = "Where the model proxy listens, on 127.0.0.1.";
    };
    agentEnvironment = lib.mkOption {
      type = lib.types.attrsOf (lib.types.strMatching "[^ \n'\"=]+");
      internal = true;
      readOnly = true;
      # Both spellings of the proxy's settings: programs differ in which they read.
      default = {
        ANTHROPIC_BASE_URL = address;
        HTTPS_PROXY = address;
        https_proxy = address;
        NO_PROXY = "127.0.0.1,localhost";
        no_proxy = "127.0.0.1,localhost";
      };
      description = "What every program run as an agent is told of the proxy: the agent's service and the launcher of `torq agent run` set it (modules/agent.nix).";
    };
    opencodePorts = lib.mkOption {
      type = lib.types.attrsOf lib.types.port;
      internal = true;
      readOnly = true;
      default = lib.mapAttrs (_: o: o.port) ownPorts;
      description = "Where opencode is the engine: each agent account's own port for opencode's own server, on 127.0.0.1, which the fence lets only that agent's service reach (ADR-058).";
    };
    opencodePortRange = lib.mkOption {
      type = lib.types.str;
      internal = true;
      readOnly = true;
      default = "${toString firstOwnPort}-${toString lastOwnPort}";
      description = "The ports kept for opencode's own servers (ADR-058): no person's program binds them, nor a program run as an agent at a terminal, nor an agent's service but on its own port.";
    };
    ownPort = lib.mkOption {
      type = lib.types.package;
      internal = true;
      readOnly = true;
      default = ownPort;
      description = "`torq-agent-own-port add|remove <agent>`: the agent's service's control group named in the fence as the one place its opencode port leads (its ExecStartPre and ExecStopPost, modules/agent.nix).";
    };
    fenceCheck = lib.mkOption {
      type = lib.types.package;
      internal = true;
      readOnly = true;
      default = fenceCheck;
      description = "`torq-agent-fence-check <agent account>`: whether the fence's table is loaded and closes that account, asked before anything starts as an agent (the agent's service, `torq agent run`).";
    };
    fence = lib.mkOption {
      type = lib.types.str;
      internal = true;
      readOnly = true;
      default = "torq-agent-network.service";
      description = "The unit that closes the agents' accounts' network, there wherever a person has an agent: nothing is run as an agent unless it is up (modules/agent.nix, modules/agent-run.sh).";
    };
  };

  options.torq.agent.network = {
    hosts = lib.mkOption {
      type = lib.types.listOf (lib.types.strMatching "([*][.])?[A-Za-z0-9_-]+([.][A-Za-z0-9_-]+)*");
      default = [ ];
      example = [ "github.com" "*.githubusercontent.com" ];
      description = ''
        The sites the agents may reach, besides their model and signing in to it. A name (`github.com`), or
        `*.name` for every site under it. None, by default. An agent's account reaches nothing on the network
        directly; a program run as an agent reaches a site only through TorqOS's model proxy, as HTTPS, and
        only a site listed here. Each site an agent asks for is recorded, allowed or refused (the agent's
        activity); what passes to an allowed site is encrypted between the agent and the site and is not
        recorded. A site listed here can be read by the agents, and anything they can read can be sent to it.

        Two names matter for Claude Code. Its claude.ai connectors (tools that run at Anthropic and act in
        your accounts, such as Gmail) need `api.anthropic.com` and `mcp-proxy.anthropic.com`: unlisted, the
        agents have no connectors. Listing `api.anthropic.com` also lets a program run as an agent ask the
        model directly, past the record.
      '';
    };
    web = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Whether the whole web is open to the agents. Off by default. On, a program run as an agent can read
        any website, and can send anything it can read (its own files, the folders you share with it, what
        its tools return) to any website. The record then shows only which sites it reached and when, not
        what was sent or read. On, a program run as an agent can also reach the model's service by its address
        in numbers (the proxy refuses its name, not every address it has), past the record: what it asks the
        model that way is not recorded. Off, the agents reach only the sites in `torq agent network hosts`, and a
        request that would have the model's service reach the network for them is refused: its own tools (Claude
        Code's web search and page fetching among them) and the MCP servers a request names (ADR-059, amended).
      '';
    };
  };

  config = lib.mkIf enabled {
    assertions = [
      {
        # The proxy's account is what it is said to be, whatever else the configuration says of it, as the
        # checker's is (modules/broker.nix): each line is one way it could become more (tests/agent-assertions.nix).
        assertion = let u = config.users.users.${account}; in
          u.isSystemUser && !u.isNormalUser && u.group == account && u.extraGroups == [ ]
          && lib.all (g: !(builtins.elem account g.members)) (lib.attrValues config.users.groups)
          # No one else is in its group: the record's files are readable by that group.
          && config.users.groups.${account}.members == [ ]
          && lib.all (n: n == account || config.users.users.${n}.group != account) (lib.attrNames config.users.users)
          && u.hashedPassword == "!" && u.password == null && u.hashedPasswordFile == null
          && u.initialPassword == null && u.initialHashedPassword == null
          && u.shell == noShell && u.home == "/var/empty" && !u.createHome
          && u.openssh.authorizedKeys.keys == [ ] && u.openssh.authorizedKeys.keyFiles == [ ];
        message = "users.users.${account}: the model proxy's account (ADR-057) is a system account in its own group and no other, alone in that group, with no password, no shell, no home and no SSH key: it sees what every agent asks its model, writes each person's record, and is handed the agents' API keys (ADR-059).";
      }
      {
        # opencode's own ports, 7810 and up: below the next service TorqOS knows of (8000), one for each agent.
        assertion = lib.length (lib.attrNames ownPorts) <= 190;
        message = "torq.agent.people: where opencode is the engine, each person's agent has a port of its own on this machine for opencode's own server (7810 and up), and there are at most 190: ${toString (lib.length agentNames)} people have an agent.";
      }
      {
        # The fence is a table of its own in the kernel's packet filter. NixOS's nftables service, told to
        # empty everything before it loads its own rules, would empty the fence too.
        assertion = !(config.networking.nftables.enable && config.networking.nftables.flushRuleset);
        message = "networking.nftables.flushRuleset: with it, NixOS's firewall empties every table of the packet filter when it loads, and the fence that closes the agents' accounts' network (table inet torq_agents, ADR-057) with them. Leave it off (NixOS then replaces only its own tables), or take the agents away (`delete torq agent people`).";
      }
    ];

    users.users.${account} = {
      isSystemUser = true;
      group = account;
      description = "TorqOS model proxy (passes on what the agents ask their model, and records it)";
      hashedPassword = "!";
      shell = noShell;
      home = "/var/empty";
      createHome = false;
    };
    users.groups.${account} = { };

    # The record: a folder for each person, the proxy's own. The person reads it by an access rule for them
    # alone (their own group is everyone's, `users`); files made in it inherit the rule. No one else but root:
    # not another person, not any agent's account. The top folder can be passed through, not listed.
    systemd.tmpfiles.settings."10-torq-model-proxy" = {
      ${record}.d = { mode = "0711"; user = account; group = account; };
    } // lib.mapAttrs' (_: person: lib.nameValuePair "${record}/${person}" {
      d = { mode = "0700"; user = account; group = account; };
      # The person, here and in every file made here; the rule for new files said whole, so that the folder's
      # group (which no one is in) is given nothing by it.
      "a+".argument = "u:${person}:r-x,d:u::rwx,d:g::---,d:o::---,d:u:${person}:r-x";
    }) agents;

    # Who holds the port: systemd, from early boot (sockets.target, before anyone logs in or anything runs as an
    # agent), across every restart of the proxy, which is handed the socket and never binds it. 7801 is an
    # unprivileged port: were it ever free (the proxy not started yet, crashed, restarting), any account could
    # listen there, and the agents' requests, the person's sign-in with them, would go to it. Stopped, the
    # socket, or failed, takes the proxy, the fence and every agent's service down with it (`bindsTo`, below:
    # `requires` would not stop them when it fails by itself).
    systemd.sockets.torq-model-proxy = {
      description = "TorqOS model proxy: its port, held for it (ADR-057)";
      wantedBy = [ "sockets.target" ];
      socketConfig = {
        # Its port; and where a harness is enabled, projects' socket, the second handed over (ADR-062 4). Anyone may
        # connect to that: the proxy serves only a connection whose process is in a project's VM's unit, by the kernel's
        # word, and turns every other away (proxy/src/project.rs).
        ListenStream = [ "127.0.0.1:${toString cfg.port}" ] ++ lib.optional projectsServed projectsSocket;
        SocketMode = "0666";
        Accept = false;
      };
    };

    systemd.services.torq-model-proxy = {
      description = "TorqOS model proxy: what the agents ask their model, recorded; the sites they may reach (ADR-057)";
      wantedBy = [ "multi-user.target" ];
      requires = [ "torq-model-proxy.socket" ];
      after = [ "torq-model-proxy.socket" "network.target" "systemd-tmpfiles-setup.service" ];      # Restarted for as long as it fails, never given up on: a service that reaches systemd's limit of starts
      # puts its socket in the failed state, and a failed socket's port is free again.
      unitConfig.StartLimitIntervalSec = 0;
      serviceConfig = {
        ExecStart = "${lib.getExe cfg.package} serve ${settings}";
        User = account;
        Group = account;
        Restart = "on-failure";
        RestartSec = 2;
        # It writes the record and nothing else; a file of it is the proxy's and readable by its group, which
        # is what a person's access rule is limited by.
        ReadWritePaths = [ record ];
        UMask = "0027";
        # What passes through it is what the agents read: no core of it.
        LimitCORE = 0;
        NoNewPrivileges = true;
        CapabilityBoundingSet = "";
        AmbientCapabilities = "";
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectControlGroups = true;
        ProtectClock = true;
        ProtectHostname = true;
        # Not a /proc of its own kind (ProcSubset): it reads the machine's routes and addresses there (/proc/net), at
        # each connection out. Not a user namespace (PrivateUsers): the kernel names its callers by their real numbers.
        ProtectProc = "invisible";
        # The network, unix sockets for the machine's own name lookups, and netlink: the kernel's socket diagnostics,
        # which name each caller (torq_wire::peer).
        RestrictAddressFamilies = [ "AF_INET" "AF_INET6" "AF_UNIX" "AF_NETLINK" ];
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        SystemCallArchitectures = "native";
        SystemCallFilter = [ "@system-service" "~@privileged" ];
        # Bounded: so many requests at once for each agent, each read up to a bound (wire/src/activity.rs).
        MemoryMax = "2G";
        TasksMax = 128;
        LimitNOFILE = 8192;
      };
    };

    # The fence. Loaded before the network is up and before anything can run as an agent; replaced in one
    # step when the agents change (reload, not restart: a restart would stop the agents' services, which
    # require it). Stopped, the table goes, and so does every agent's service; `torq agent run` refuses to
    # start anything while it is not up.
    systemd.services.torq-agent-network = {
      description = "TorqOS: the agents' accounts reach the network only through the model proxy (ADR-057)";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-pre.target" ];
      before = [ "network-pre.target" ];
      # Never up while the proxy's port is not held for it: the fence lets an agent's packets through to that
      # port whoever listens there.
      bindsTo = [ "torq-model-proxy.socket" ];
      after = [ "torq-model-proxy.socket" "systemd-sysusers.service" "systemd-modules-load.service" ];
      reloadIfChanged = true;
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        ExecStart = "${nft} -f ${rules}";
        # A reload that fails stops the fence, and with it every agent's service and every `torq agent run`
        # (the slice below): the unit is never left up over rules it could not load.
        ExecReload = pkgs.writeShellScript "torq-agent-network-reload" (''
          if ! ${nft} -f ${rules}; then
            echo "the fence's rules could not be loaded: the fence is stopped, and every agent with it" >&2
            ${config.systemd.package}/bin/systemctl stop --no-block torq-agent-network.service
            exit 1
          fi
        '' + lib.optionalString (ownPorts != { }) ''
          # The table loaded anew has its sets empty: each running agent service named in its own again
          # (opencode's own port, ownInput).
          ${ownPort}/bin/torq-agent-own-port restore
        '');
        # Not there already is as good as deleted.
        ExecStop = "-${nft} delete table inet torq_agents";
      };
    };

    # Where `torq agent run` puts each program it runs as an agent (a scope of its own, modules/agent-run.sh):
    # bound to the fence, so that the fence stopped, by an administrator or by a reload that failed, ends every
    # one of them, as it stops the agents' services.
    systemd.slices.torq-agents = {
      description = "TorqOS: the programs run as an agent at a terminal (torq agent run)";
      bindsTo = [ "torq-agent-network.service" ];
      after = [ "torq-agent-network.service" ];
      # opencode's own ports (ownPorts): no program run as an agent at a terminal binds one (it would stand where
      # the person's opencode listens).
      sliceConfig.SocketBindDeny = lib.optional (ownPorts != { }) "tcp:${cfg.opencodePortRange}";
    };

    # And no person's program binds one (the security reader, 2026-11-17): any account could otherwise take a
    # person's port while it is free, and their opencode would never start (a web server for development on 7810
    # does it without meaning to). The kernel refuses the bind (systemd's socket-bind programs, cgroup BPF on the
    # slice, which hold for everything under it: every login session and every person's own user manager).
    # System services an administrator installs are not under it: one that binds such a port is not stopped
    # (KNOWN-GAPS 6zzy), and the bridge says the port is taken.
    systemd.slices.user = lib.mkIf (ownPorts != { }) {
      overrideStrategy = "asDropin";
      sliceConfig.SocketBindDeny = [ "tcp:${cfg.opencodePortRange}" ];
    };

    # systemd-resolved answers a name for anyone on the system bus, and so does avahi (mDNS, where a desktop runs it:
    # modules/cosmic/cosmic.nix; it also browses and publishes on the local network for whoever asks). An agent's
    # account is refused at both: a name looked up is a message sent, and the fence closes DNS. (Avahi's own socket
    # is hidden where an agent runs: modules/agent.nix, modules/agent-run.sh.)
    services.dbus.packages = [
      (pkgs.writeTextDir "share/dbus-1/system.d/torq-agents.conf" ''
        <?xml version="1.0"?>
        <!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
          "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
        <busconfig>
        ${lib.concatMapStrings (a: ''
          <policy user="${a}">
            <deny send_destination="org.freedesktop.resolve1"/>
            <deny send_destination="org.freedesktop.Avahi"/>
          </policy>
        '') (lib.attrNames agents)}</busconfig>
      '')
    ];

    # Claude Code's settings for the agents (ADR-057): where its model is and how it reaches a site. Claude
    # Code reads /etc/claude-code/managed-settings.json before every other settings file, and the account
    # cannot override it. That file would hold for every account on the machine, so it is not put there: it is
    # kept here, and shown as /etc/claude-code only inside an agent's sandbox (the agent's service and `torq
    # agent run`, modules/agent.nix). A person's own Claude Code sees an /etc/claude-code with no settings in it.
    # And how long it keeps a conversation no one has touched (`torq agent history days`, ADR-060): Claude Code's
    # own sweep deletes older transcripts (2.1.316: a few seconds after it starts, at most once a day). Set here,
    # where the account cannot override it: Claude Code 2.1.316 then never skips the sweep for not knowing the value
    # (it skips it where the value could also come from its organisation's settings and those could not be read).
    environment.etc."torq/claude-code/managed-settings.json".text = builtins.toJSON { env = cfg.agentEnvironment; cleanupPeriodDays = config.torq.agent.history.days; };
    environment.etc."claude-code/README".text = ''
      TorqOS keeps no settings for Claude Code here: a Claude Code you run as yourself is not managed by it.
      Inside an agent's account this folder shows the agents' settings instead (/etc/torq/claude-code): the
      agents ask their model through TorqOS's model proxy, which keeps a record of each request.
    '';
    # What the launcher of `torq agent run` sets for every program it runs as an agent, one NAME=value a line.
    # And, where opencode is one of the agents' tools, what it is told (modules/agent.nix): its settings, one line of JSON.
    environment.etc."torq/agent-environment".text = lib.concatStrings (lib.mapAttrsToList (k: v: "${k}=${v}\n") (cfg.agentEnvironment // config.torq.agent.opencodeEnvironment));
  };
}
