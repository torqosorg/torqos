# NixOS VM test: what an agent keeps, bounded (ADR-060). /var/lib on btrfs, as a TorqOS install has it
# (hosts/image); alice and bob each have an agent; the engine is Claude Code, standing in (tests/stand-in-engine.nix).
# The claims, each a subtest that fails if its guard is taken out:
# - `torq agent history days` reaches Claude Code's settings that the agent's account cannot override
#   (`cleanupPeriodDays`), as Claude Code reads them inside the agent's sandbox, and the tree has it, 1 to 365;
# - each agent's home is a btrfs subvolume of its own, made at the machine's start, with `torq agent home limit` as
#   its quota (the disk's quotas in their simple mode), and `show system agent` says what it holds of it;
# - past the limit, the agent's writes fail; `torq ask` then says, in words, that the home is full and what to do,
#   and asks nothing; deleting works, and it answers again; alice's own files on the same disk, and bob's agent,
#   are under no such limit;
# - the agent cannot change its limit, turn the quotas off, make a subvolume of its own (whose writes the limit
#   would not count), or propose a new limit;
# - a home that is not yet a subvolume is not touched while the machine runs (said: from the next start), and is
#   made one at the next start, with everything it held as it was; a copy left by a start that ended part way is
#   deleted, never taken for the home.
# opencode's old conversations, deleted by the agent's service at its start, are tests/agent-opencode.nix's.
{ pkgs, self }:

let
  hash = "$6$torqsocketsalt$Z7RLey3l5vKGfukhfuZYYM/EjWNo7QM8.65r88XmZ9z3/jBCY.NAnH7RwYpiLoE2fedxUd/I7UFcKDX1KEXDg/";
  claude = import ./stand-in-engine.nix { inherit pkgs; };
  # The disk /var/lib is on: btrfs, empty. Copied into the test machine's own state before it starts (writable, and
  # kept across the restart below).
  varlib = pkgs.runCommand "torq-agent-home-varlib.img" { nativeBuildInputs = [ pkgs.btrfs-progs ]; } ''
    truncate -s 1G $out
    mkfs.btrfs -q -L varlib $out
  '';
in
pkgs.testers.runNixOSTest {
  name = "torq-agent-home";
  # `torq unfree` sets nixpkgs.config (modules/unfree.nix), so the node builds its own package set.
  node.pkgsReadOnly = false;

  nodes.machine = { pkgs, lib, ... }: {
    imports = [ self.nixosModules.default ];
    boot.initrd.supportedFilesystems = [ "btrfs" ];
    # Relative to the machine's state folder, where the test script puts it.
    virtualisation.qemu.drives = [{ name = "varlib"; file = "varlib.img"; driveExtraOpts = { format = "raw"; }; }];
    virtualisation.fileSystems."/var/lib" = { device = "/dev/disk/by-label/varlib"; fsType = "btrfs"; neededForBoot = true; };
    torq.user = "alice";
    torq.desktop.enable = false;
    users.users.root.hashedPasswordFile = lib.mkForce null;
    users.users.alice = { hashedPasswordFile = lib.mkForce null; hashedPassword = hash; };
    users.users.bob = { isNormalUser = true; hashedPasswordFile = lib.mkForce null; hashedPassword = hash; };
    torq.agent.people = [ "alice" "bob" ];
    torq.broker.rebuildCommand = "true";
    nix.settings.min-free = 0;
    torq.unfree.packages = [ "claude-code" ];
    torq.agent.tools = [ "claude-code" ];
    torq.agent.engine = "claude-code";
    torq.agent.claudeCode = claude;
    # The settings this test is about: not their defaults, so that what reaches each place is these.
    torq.agent.history.days = 7;
    torq.agent.home.limit = "100M";
    environment.systemPackages = [ pkgs.btrfs-progs pkgs.jq pkgs.socat ];
  };

  testScript = ''
    import json, shlex, shutil
    shutil.copyfile("${varlib}", machine.state_dir / "varlib.img")
    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("torq-broker.socket")
    repo = "/var/lib/torq/config"
    machine.succeed(f"mkdir -p {repo} && echo '{{}}' > {repo}/desktop.json && touch {repo}/flake.nix && torq-broker init")
    home = "/var/lib/torq-agent-alice"

    def as_user(user, cmd, ok=True):
        code, out = machine.execute(f"su - {user} -c {shlex.quote(cmd)} 2>&1")
        assert (code == 0) == ok, f"{user}: {cmd}: exit {code}, expected {'success' if ok else 'failure'}:\n{out}"
        return out

    def show(user="alice"):
        return as_user(user, "torqcli -c 'show system agent'")

    def written(person="alice"):
        return json.loads(machine.succeed(f"cat /run/torq-agent-home/{person}.json"))

    def a_subvolume(path):
        return machine.succeed(f"stat -c %i {path}").strip() == "256"

    with subtest("how long a conversation is kept: Claude Code's own setting, where the agent's account cannot change it"):
        assert json.loads(machine.succeed("cat /etc/torq/claude-code/managed-settings.json"))["cleanupPeriodDays"] == 7
        # As Claude Code reads it, inside the agent's sandbox (/etc/claude-code there is TorqOS's).
        out = as_user("alice", "torq agent run -- jq -c .cleanupPeriodDays /etc/claude-code/managed-settings.json")
        assert out.strip().splitlines()[-1] == "7", out
        as_user("alice", "torq agent run -- sh -c 'echo {} > /etc/claude-code/managed-settings.json'", ok=False)
        assert json.loads(machine.succeed("cat /etc/torq/agent-tools.json"))["historyDays"] == 7
        # (Read with jq in the machine: the whole schema is megabytes.)
        days = json.loads(machine.succeed("jq -c '[.settings[] | select(.loc == [\"torq\", \"agent\", \"history\", \"days\"]) | .type.range]' /etc/torq/nixos-schema.json"))
        assert days == [[1, 365]], days
        form = json.loads(machine.succeed("jq -c '[.settings[] | select(.loc == [\"torq\", \"agent\", \"home\", \"limit\"]) | .type.form]' /etc/torq/nixos-schema.json"))
        assert len(form) == 1 and form[0].startswith("a size"), form

    with subtest("each agent's home: a subvolume of its own, made at the machine's start, with its limit"):
        machine.wait_for_unit("torq-agent-homes.service")
        for person in ["alice", "bob"]:
            path = f"/var/lib/torq-agent-{person}"
            assert a_subvolume(path), f"{person}'s agent's home is not a subvolume"
            assert machine.succeed(f"stat -c %U:%a {path}").strip() == f"torq-agent-{person}:700"
            w = written(person)
            assert w["state"] == "limited" and w["limit"] == 100 << 20 and w["usage"].startswith("/sys/fs/btrfs/"), w
            assert machine.succeed(f"cat {w['usage']}/max_referenced").strip() == str(100 << 20)
        assert "squota" in machine.succeed("btrfs quota status /var/lib")
        # Only the agents' homes have a limit: nothing else on the disk does.
        rows = machine.succeed("btrfs qgroup show -re --raw /var/lib").splitlines()[2:]
        with_limit = [r.split()[-1] for r in rows if r.split()[3] != "none"]
        assert sorted(with_limit) == ["torq-agent-alice", "torq-agent-bob"], rows
        out = show()
        assert "Its home:     /var/lib/torq-agent-alice" in out and "used of its limit of 100 MB (`torq agent home limit`)" in out, out
        assert "A conversation no one has touched for 7 days is deleted (`torq agent history days`)" in out, out

    with subtest("signed in, the agent answers"):
        as_user("alice", "torq agent run -- claude --stand-in-login")
        assert "Hello alice." in as_user("alice", "torq ask hello")

    with subtest("past the limit, the agent's writes fail, and alice is told in words what is full and what to do"):
        out = as_user("alice", "torq agent run -- dd if=/dev/zero of=big bs=1M count=150", ok=False)
        assert "Disk quota exceeded" in out, out
        machine.succeed("sync")
        assert "Space:      Full: " in show()
        out = as_user("alice", "torq ask hello", ok=False)
        assert "Your agent's home is full: it holds all its limit allows, 100 MB (`torq agent home limit`), so Claude Code cannot write down what it does, and nothing was asked." in out, out
        assert "torq ask --forget" in out and "set torq agent home limit 20G" in out and "untouched for 7 days" in out, out
        # alice's own files, on the same disk, are under no limit; nor is bob's agent.
        machine.succeed("mkdir -m 700 /var/lib/alice-own && chown alice /var/lib/alice-own")
        as_user("alice", "dd if=/dev/zero of=/var/lib/alice-own/big bs=1M count=150")
        machine.succeed("su -s /bin/sh torq-agent-bob -c 'dd if=/dev/zero of=/var/lib/torq-agent-bob/f bs=1M count=20'")
        machine.succeed("rm -r /var/lib/alice-own")
        # Deleting works when full; then it answers again.
        as_user("alice", "torq agent run -- rm big")
        machine.succeed("sync")
        assert "Hello alice." in as_user("alice", "torq ask hello")

    with subtest("the agent cannot change its limit, turn the quotas off, make a subvolume of its own, or propose a new limit"):
        for cmd in ["btrfs qgroup limit none .", "btrfs qgroup limit 1T .", "btrfs quota disable .", "btrfs subvolume create sub", "btrfs subvolume snapshot . snap"]:
            out = as_user("alice", f"torq agent run -- {cmd}", ok=False)
            assert "Operation not permitted" in out, (cmd, out)
        # (The control: the same subvolume made by root, where the agent's was refused.)
        machine.succeed(f"btrfs subvolume create {home}/by-root && btrfs subvolume delete {home}/by-root")
        assert machine.succeed(f"cat {written()['usage']}/max_referenced").strip() == str(100 << 20)
        base = machine.succeed(f"git -C {repo} rev-parse HEAD").strip()
        diff = '--- /dev/null\n+++ b/nixos/torq.json\n@@ -0,0 +1 @@\n+{"agent":{"home":{"limit":"1T"}}}\n'
        request = json.dumps({"args": ["--json", "propose", f"--base={base}", "--reason=more room"], "diff": diff})
        frames = machine.succeed(f"su -s /bin/sh torq-agent-alice -c {shlex.quote(f'printf %s\\\\n {shlex.quote(request)} | socat -t 30 - UNIX-CONNECT:/run/torq/broker.sock')}")
        said = [json.loads(l) for l in frames.splitlines()]
        assert [f["exit"] for f in said if "exit" in f] == [1], said
        assert "torq.agent.home.limit" in "".join(f.get("out", "") + f.get("err", "") for f in said), said

    with subtest("a home not yet a subvolume: left as it is while the machine runs, made one at its next start with all it held"):
        # alice's agent's home as an older TorqOS left it: a plain folder, with what an engine keeps.
        machine.succeed(f"systemctl stop torq-agent@alice.service && mv {home} /var/lib/old-home && install -d -m 700 -o torq-agent-alice -g torq-agent-alice {home} && cp -a /var/lib/old-home/. {home}/ && btrfs subvolume delete /var/lib/old-home")
        machine.succeed(f"su -s /bin/sh torq-agent-alice -c 'cd {home} && echo kept > note && chmod 640 note && ln -s note link && ln note hard && mkdir -p deep/er && echo x > deep/er/f'")
        assert not a_subvolume(home)
        machine.succeed("systemctl restart torq-agent-homes.service")
        assert written()["state"] == "later" and not a_subvolume(home), written()
        assert "Not limited yet: its home becomes a subvolume of its own, with its limit, when the machine next starts (to 100 MB" in show()
        # A copy left by a start that ended part way: deleted at the next, never taken for the home.
        machine.succeed("btrfs subvolume create /var/lib/.torq-agent-alice.new && echo stale > /var/lib/.torq-agent-alice.new/stale")
        machine.shutdown()
        machine.start()
        machine.wait_for_unit("multi-user.target")
        machine.wait_for_unit("torq-agent-homes.service")
        assert a_subvolume(home) and written()["state"] == "limited", written()
        machine.fail("test -e /var/lib/.torq-agent-alice.new")
        machine.fail(f"test -e {home}/stale")
        assert machine.succeed(f"stat -c %U:%a {home}").strip() == "torq-agent-alice:700"
        assert machine.succeed(f"stat -c '%U %a %h' {home}/note").strip() == "torq-agent-alice 640 2"
        assert machine.succeed(f"readlink {home}/link").strip() == "note" and machine.succeed(f"cat {home}/deep/er/f").strip() == "x"
        machine.succeed(f"test -e {home}/.stand-in/signed-in")
        # And it answers, in the same conversation as before.
        machine.wait_for_unit("torq-broker.socket")
        assert "Hello alice." in as_user("alice", "torq ask hello")
  '';
}
