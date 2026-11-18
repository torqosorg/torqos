# What each person's agent keeps, bounded (ADR-060): how long its engine keeps a conversation, and how much
# its home may hold.
#
# - `torq agent history days` (30): a conversation untouched that long is deleted. Claude Code is told so in the
#   settings an account cannot override (`cleanupPeriodDays`, /etc/torq/claude-code/managed-settings.json:
#   modules/model-proxy.nix); it sweeps its own transcripts. opencode has no such setting: the agent's service
#   deletes its old conversations at its start, through opencode's own `session delete` (agent/src/service).
# - `torq agent home limit` (10G): the most the agent's home (/var/lib/torq-agent-<person>) may hold, a hard
#   limit, btrfs's own. torq-agent-homes.service makes each home a subvolume of its own, at a start of the
#   machine, and sets that subvolume's quota (modules/agent-home.sh). On another file system there is no limit,
#   and the person is told so (`show system agent`, the Agent page).
#
# Both are `torq.*`, so never the agent's to propose (ADR-041), and the agent cannot change its quota itself:
# that is root's, and it may not make a subvolume of its own, whose writes the home's quota would not count
# (modules/agent-socket-families.c).
{ config, lib, pkgs, ... }:

let
  cfg = config.torq.agent;
  agents = cfg.agents;
  # A size as the setting says it (`10G`): bytes, a mebibyte, gibibyte or tebibyte being 1024 of the one before.
  sizeMatch = builtins.match "([1-9][0-9]*)([MGT])" cfg.home.limit;
  unit = { M = 1048576; G = 1073741824; T = 1099511627776; };
  limitBytes = lib.toInt (builtins.elemAt sizeMatch 0) * unit.${builtins.elemAt sizeMatch 1};
  homes = pkgs.writeShellApplication {
    name = "torq-agent-homes";
    runtimeInputs = [ pkgs.btrfs-progs pkgs.coreutils pkgs.util-linux pkgs.procps config.systemd.package ];
    text = builtins.readFile ./agent-home.sh;
  };
in
{
  options.torq.agent.history.days = lib.mkOption {
    type = lib.types.ints.between 1 365;
    default = 30;
    description = ''
      How many days your agent keeps a conversation no one has touched: one older is deleted. 30 by default,
      from 1 to 365. Claude Code deletes its own (its `cleanupPeriodDays`, which TorqOS sets for the agents, at
      most once a day, a few seconds after it starts); for opencode, which has no such setting, your agent's
      service deletes them when it starts. The conversation your agent is in is never deleted while you use it:
      each question touches it. What the model proxy records of what your agent asked (`show system agent
      activity`) is kept apart from this, with a size of its own.
    '';
  };

  options.torq.agent.home.limit = lib.mkOption {
    # At most six digits: in bytes, a number Nix holds whatever the unit (999999T is less than 2^63).
    type = lib.types.strMatching "[1-9][0-9]{0,5}[MGT]";
    default = "10G";
    example = "20G";
    description = ''
      The most each agent's home (/var/lib/torq-agent-<person>: its conversations, its sign-in, what it
      downloads or makes there) may hold: a number and M, G or T (a G is 1024 M), at least 100M. 10G by
      default. Past it, what your agent writes there fails, and your agent says so; deleting still works. Only
      on btrfs, the file system TorqOS installs: each agent's home is made a subvolume of its own when the
      machine starts, and the disk's quotas are turned on, in their simple mode (only these homes have a
      limit; nothing else on the disk does). Elsewhere there is no limit, and your agent's page says so. A
      changed limit holds at once. The folders you share with your agent are yours, and not under it.
    '';
  };

  config = lib.mkIf (agents != { }) {
    assertions = [{
      assertion = limitBytes >= 100 * unit.M;
      message = "torq.agent.home.limit: ${cfg.home.limit} is less than an agent's home needs (its sign-in, its settings, a conversation): at least 100M.";
    }];

    # Each agent's home made a subvolume of its own with its limit, at each start of the machine before anyone
    # can log in (so nothing runs as an agent yet), and again at each change of the configuration (the limit,
    # the people): a home made since the machine started is limited from its next start, and said so.
    systemd.services.torq-agent-homes = {
      description = "TorqOS: each agent's home, with its limit (ADR-060)";
      wantedBy = [ "multi-user.target" ];
      after = [ "local-fs.target" ];
      before = [ "systemd-user-sessions.service" ];
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        # What it made of each home, one file a person, everyone's to read (torq-wire's home.rs).
        RuntimeDirectory = "torq-agent-home";
        RuntimeDirectoryMode = "0755";
        ExecStart = "${homes}/bin/torq-agent-homes ${toString limitBytes} ${lib.concatStringsSep " " (lib.mapAttrsToList (agent: person: "${agent}:${person}") agents)}";
      };
    };
  };
}
