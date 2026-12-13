# What each person's agent keeps, bounded (ADR-060): how long its engine keeps a conversation, and how much
# its home may hold.
#
# - `torq agent history days` (30): a conversation untouched that long is deleted: the agent's service starts afresh
#   when the one it kept is older (agent/src/service/kept.rs, ADR-064).
# - `torq agent home limit` (10G; `off`): the most the agent's home (/var/lib/torq-agent-<person>) may hold, a hard
#   limit, btrfs's own. torq-agent-homes.service makes each home a subvolume of its own from the start (one made
#   before this TorqOS is converted at a start of the machine), and sets that subvolume's quota
#   (modules/agent-home.sh); what the agent's service keeps, which its engine can write too, gets 256 MiB. On
#   another file system there is no limit, and the person is told so (`show system agent`, the Agent page). Where
#   the limit is set on btrfs and is not in place, the agent does not run (fail closed), and says why.
#
# Both are `torq.*`, so never the agent's to propose (ADR-041), and the agent cannot change its quota itself:
# that is root's; it may not make a subvolume of its own, nor share another file's blocks into its home (a clone),
# neither of which the quota would count (modules/agent-socket-families.c); and it has no other place to write on
# that disk (its /tmp and /var/tmp are in memory: modules/agent.nix, modules/agent-run.sh).
{ config, lib, pkgs, ... }:

let
  cfg = config.torq.agent;
  agents = cfg.agents;
  # A size as the setting says it (`10G`): bytes, a mebibyte, gibibyte or tebibyte being 1024 of the one before.
  sizeMatch = builtins.match "([1-9][0-9]*)([MGT])" cfg.home.limit;
  unit = { M = 1048576; G = 1073741824; T = 1099511627776; };
  limitBytes = lib.toInt (builtins.elemAt sizeMatch 0) * unit.${builtins.elemAt sizeMatch 1};
  # What each agent's service keeps (/var/lib/torq-agent-memory/<person>: the conversation's name, its count), writable
  # by its engine too (the same account): a limit of its own, 256 MiB, far more than it ever holds.
  memoryLimit = 256 * unit.M;
  homes = pkgs.writeShellApplication {
    name = "torq-agent-homes";
    runtimeInputs = [ pkgs.btrfs-progs pkgs.coreutils pkgs.findutils pkgs.util-linux pkgs.procps config.systemd.package ];
    text = builtins.readFile ./agent-home.sh;
  };
in
{
  options.torq.agent.history.days = lib.mkOption {
    type = lib.types.ints.between 1 365;
    default = 30;
    description = ''
      How many days your agent keeps a conversation no one has touched: one older is deleted. 30 by default,
      from 1 to 365: your agent's service starts a new conversation when the one it kept is older.
      The conversation your agent is in is never deleted while you use it: each question touches it. What the model
      proxy records of what your agent asked (`show system agent activity`) is kept apart from this, with a size of
      its own.
    '';
  };

  options.torq.agent.sessions.max = lib.mkOption {
    type = lib.types.ints.between 1 1000;
    default = 50;
    description = ''
      The most conversations each person's agent keeps (ADR-067): past it, the oldest no one is in is deleted,
      and the agent's window says so ("Older conversations removed"). 50 by default, from 1 to 1000. Each is one
      file in the agent's state folder, bounded as a conversation is; one untouched for
      `torq agent history days` is deleted anyway. The current conversation is never deleted to make room: with
      1, a new one comes only after the current one is deleted.
    '';
  };

  options.torq.agent.home.limit = lib.mkOption {
    # At most six digits: in bytes, a number Nix holds whatever the unit (999999T is less than 2^63).
    type = lib.types.strMatching "off|[1-9][0-9]{0,5}[MGT]";
    # On by default, at 10G: the owner's choice, 2026-11-22 (ADR-060).
    default = "10G";
    example = "20G";
    description = ''
      The most each agent's home (/var/lib/torq-agent-<person>: its conversations, its sign-in, what it
      downloads or makes there) may hold: a number and M, G or T (a G is 1024 M), at least 100M; or `off`. 10G
      by default. Past it, what your agent writes there fails, and your agent says so; deleting still works.
      Only on btrfs, the file system TorqOS installs: each agent's home is a subvolume of its own (one made
      before this TorqOS is made one when the machine starts), and the disk's quotas are turned on, in their
      simple mode (only the agents' homes, and what their services keep, have a limit; nothing else on the
      disk does). Elsewhere there is no limit, and your agent's page says so. Where the limit is set on btrfs
      and cannot be put in place, your agent does not run, and says why. A changed limit holds at once. `off`:
      no limit, and no quota is ever turned on. The folders you share with your agent are yours, and not
      under it.
    '';
  };

  config = lib.mkIf (agents != { }) {
    assertions = [{
      assertion = cfg.home.limit == "off" || limitBytes >= 100 * unit.M;
      message = "torq.agent.home.limit: ${cfg.home.limit} is less than an agent's home needs (its sign-in, its settings, a conversation): at least 100M (or off).";
    }];

    # Each agent's places (its home, what its service keeps) made, or made subvolumes of their own, with their
    # limits: at each start of the machine and again at each change of the configuration (the limit, the people).
    # People can log in meanwhile; only what runs as an agent waits for it: the agent's service (After=, in
    # modules/agent.nix) and `torq agent run` (which refuses until this is active, modules/agent-run.sh).
    systemd.services.torq-agent-homes = {
      description = "TorqOS: each agent's home, with its limit (ADR-060)";
      wantedBy = [ "multi-user.target" ];
      after = [ "local-fs.target" ];
      before = [ "multi-user.target" ];
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        # A home made a subvolume is copied: at most an hour, and what was cut short is undone at the next run.
        TimeoutStartSec = "1h";
        # What it made of each home, one file a person, everyone's to read (torq-wire's home.rs).
        RuntimeDirectory = "torq-agent-home";
        RuntimeDirectoryMode = "0755";
        ExecStart = "${homes}/bin/torq-agent-homes ${if cfg.home.limit == "off" then "off" else toString limitBytes} ${toString memoryLimit} ${lib.concatStringsSep " " (lib.mapAttrsToList (agent: person: "${agent}:${person}") agents)}";
      };
    };
  };
}
