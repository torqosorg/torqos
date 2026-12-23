# The model proxy and the agents' closed network (ADR-057).
#
# Two things, on wherever a person has an agent account (`torq.agent.people`):
#
# 1. `torq-model-proxy`, a service with an account of its own, listening on this machine only
#    (127.0.0.1, port 7801). An agent's engine asks its model there (Claude Code's ANTHROPIC_BASE_URL), and the
#    proxy passes each request to the model's service as it came and writes a line to that person's record
#    (/var/lib/torq-model-proxy/<person>/, which the person reads and no agent does). It names the caller from
#    the kernel's word (its socket diagnostics), never from what the caller says. It is also the agents' way to the
#    sites they may reach (HTTPS_PROXY): the owner's list (`torq.agent.network.hosts`), every site
#    where the owner opens the web (`torq.agent.network.web`); and for projects' VMs with
#    Claude Code, its sign-in (audit L2). Each site asked for is recorded, allowed or not.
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
    # Where a custom OpenAI-compatible model's service is (ADR-064, `torq agent endpoint`): asked at /custom/v1/chat/completions.
    custom_endpoint = config.torq.agent.endpoint;
    # The one model the agents ask (ADR-064): while their web is closed, a request for another is refused.
    model = let a = config.torq.agent; in if a.model != null then a.model else if a.provider == "local" then a.local.model else null;
    # Projects' VMs (ADR-062 4), where a harness is enabled: served on a socket of their own (below), the web as the
    # owner says for them.
    # And the account each person's projects' VMs run as (modules/agent-guest.nix): a caller on that socket is a
    # project's VM only as that account, in that person's project's unit; never as the person's agent's.
  } // lib.optionalAttrs projectsServed {
    projects = {
      web = config.torq.agent.projects.web;
      # Claude Code signs in, and renews its sign-in, at `platform.claude.com`: allowed unlisted to the projects'
      # VMs where it is a harness, and to no agent (audit L2; proxy/src/policy.rs, `SIGN_IN`).
      sign_in = config.torq.agent.projects.harness.claude-code.enable;
      accounts = projectAccounts;
    };
  }));
  # Each account a person's projects' VMs run as, and that person (modules/agent-guest.nix); none where no harness is enabled.
  projectAccounts = config.torq.agent.projectAccounts;
  # Where projects' VMs reach the proxy (ADR-062 4): where a harness is enabled, as their VMs are (modules/agent-guest.nix).
  projectsServed = lib.any (h: h.enable) (lib.attrValues config.torq.agent.projects.harness);
  projectsSocket = "/run/torq-model-proxy/projects.sock";
  secretsPort = 7800; # wire/src/secrets.rs, `PORT`
  nft = lib.getExe pkgs.nftables;
  quoted = names: lib.concatMapStringsSep ", " (n: "\"${n}\"") names;
  # NixOS's own nftables tables named as the fence's, whatever their family (one name, one table to look for).
  nftOwnTables = lib.attrNames (lib.filterAttrs (_: t: t.name == "torq_agents") config.networking.nftables.tables);
  # The fence, as the kernel's packet filter takes it. A table of its own, replaced whole in one step (the
  # first two lines make "delete" safe where there is none yet). Only packets that belong to a socket of an
  # agent's account are judged; every other packet leaves the chain untouched (policy accept). An agent's
  # packet is let through to the proxy's port on 127.0.0.1, from 127.0.0.1 exactly (the daemons name their caller
  # by its ports, which on another loopback address anyone could take), and the secrets daemon's, where there is one,
  # and refused otherwise, at once, so a program fails quickly and says "connection refused".
  # The accounts the projects' VMs run as (ADR-062, modules/agent-guest.nix) have no network at all: their unit makes
  # unix sockets only, and its way to the proxy is the proxy's unix socket for projects. Whatever else were ever run as
  # one is refused every packet here, the proxy's port and the secrets daemon's included.
  rules = pkgs.writeText "torq-agents.nft" ''
    table inet torq_agents
    delete table inet torq_agents
    table inet torq_agents {
      chain out {
        type filter hook output priority filter; policy accept;
        meta skuid { ${quoted (lib.attrNames agents)} } jump agent
    ${lib.optionalString (projectAccounts != { }) "    meta skuid { ${quoted (lib.attrNames projectAccounts)} } reject with icmpx admin-prohibited\n"}  }
      chain agent {
        oifname "lo" ip saddr 127.0.0.1 ip daddr 127.0.0.1 tcp dport { ${lib.concatMapStringsSep ", " toString ([ cfg.port ] ++ lib.optional config.torq.secrets.enable secretsPort)} } accept
        meta l4proto tcp reject with tcp reset
        reject with icmpx admin-prohibited
      }
    }
  '';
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
        The sites the agents may reach, besides their model. A name (`github.com`), or
        `*.name` for every site under it. None, by default. An agent's account reaches nothing on the network
        directly; a program run as an agent reaches a site only through TorqOS's model proxy, as HTTPS, and
        only a site listed here. Each site an agent asks for is recorded, allowed or refused (the agent's
        activity); what passes to an allowed site is encrypted between the agent and the site and is not
        recorded. A site listed here can be read by the agents, and anything they can read can be sent to it.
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
        # The fence is a table of its own in the kernel's packet filter. NixOS's nftables service, told to
        # empty everything before it loads its own rules, would empty the fence too.
        assertion = !(config.networking.nftables.enable && config.networking.nftables.flushRuleset);
        message = "networking.nftables.flushRuleset: with it, NixOS's firewall empties every table of the packet filter when it loads, and the fence that closes the agents' accounts' network (table inet torq_agents, ADR-057) with them. Leave it off (NixOS then replaces only its own tables), or take the agents away (`delete torq agent people`).";
      }
      {
        # NixOS's nftables service replaces each table it has, by its name, when it loads: a table of NixOS's named as
        # the fence's would take its place, and one that kept the lines the fence's check looks for would pass it. Its
        # own rules and deletions are text, and could delete the fence's table or write another (the audit of
        # 2026-12-18, N7).
        assertion = nftOwnTables == [ ]
          && !(lib.hasInfix "torq_agents" config.networking.nftables.ruleset)
          && !(lib.hasInfix "torq_agents" config.networking.nftables.extraDeletions);
        message = "networking.nftables: ${lib.concatStringsSep "; " (map (n: "the table networking.nftables.tables.${n}") nftOwnTables
          ++ lib.optional (lib.hasInfix "torq_agents" config.networking.nftables.ruleset) "networking.nftables.ruleset"
          ++ lib.optional (lib.hasInfix "torq_agents" config.networking.nftables.extraDeletions) "networking.nftables.extraDeletions")} names torq_agents, the table of the fence that closes the agents' accounts' network (ADR-057), which TorqOS alone loads (torq-agent-network.service). Give it another name.";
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
    # not another person, not any agent's account. The top folder can be passed through, not listed. The
    # folder's mode carries the rule's limit (an ACL's mask is its group class), so it is 0750: the group,
    # which has no members, gets r-x there, and the person's own r-x entry is not masked to nothing.
    systemd.tmpfiles.settings."10-torq-model-proxy" = {
      ${record}.d = { mode = "0711"; user = account; group = account; };
    } // lib.mapAttrs' (_: person: lib.nameValuePair "${record}/${person}" {
      d = { mode = "0750"; user = account; group = account; };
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
        # connect to that: the proxy serves only a connection of the account a person's projects' VMs run as, whose process
        # is in a unit of one of that person's projects, by the kernel's word, and turns every other away, that person's
        # agent among them (proxy/src/project.rs, proxy/src/lib.rs `serve_projects`).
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
        ExecReload = pkgs.writeShellScript "torq-agent-network-reload" ''
          if ! ${nft} -f ${rules}; then
            echo "the fence's rules could not be loaded: the fence is stopped, and every agent with it" >&2
            ${config.systemd.package}/bin/systemctl stop --no-block torq-agent-network.service
            exit 1
          fi
        '';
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
    };

    # systemd-resolved answers a name for anyone on the system bus, and so does avahi (mDNS, where a desktop runs it:
    # modules/cosmic/cosmic.nix; it also browses and publishes on the local network for whoever asks). An agent's
    # account is refused at both, and so is the account a person's projects' VMs run as (it was the agent's own until
    # 2026-12-18, and its unit makes unix sockets): a name looked up is a message sent, and the fence closes DNS. (Avahi's own socket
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
        '') (lib.attrNames agents ++ lib.attrNames projectAccounts)}</busconfig>
      '')
    ];

    # What the launcher of `torq agent run` sets for every program it runs as an agent, one NAME=value a line.
    environment.etc."torq/agent-environment".text = lib.concatStrings (lib.mapAttrsToList (k: v: "${k}=${v}\n") cfg.agentEnvironment);
  };
}
