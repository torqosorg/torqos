# NixOS VM test: what an agent keeps, bounded (ADR-060). /var/lib on btrfs as a TorqOS install has it, the
# subvolume @var-lib (hosts/image/disk.nix); alice and bob each have an agent; the engine is Claude Code, standing
# in (tests/stand-in-engine.nix). The claims, each a subtest that fails if its guard is taken out:
# - `torq agent history days` reaches Claude Code's settings that the agent's account cannot override
#   (`cleanupPeriodDays`), as Claude Code reads them inside the agent's sandbox, and the tree has it, 1 to 365;
# - each agent's home, and what its service keeps, is a btrfs subvolume of its own from the start (made, never
#   converted), with its limit as its quota (the disk's quotas in their simple mode), and `show system agent`
#   says what the home holds of it;
# - no file's blocks are shared into the home from elsewhere on the disk (a clone, a dedupe, copy_file_range are
#   refused; `cp` copies instead, and what it copies is counted); /tmp, /var/tmp and /dev/shm under `torq agent
#   run` are memory, not the disk;
# - past the limit, the agent's writes fail; `torq ask` then says, in words, that the home is full and what to do,
#   and asks nothing; deleting works, and it answers again; alice's own files on the same disk, and bob's agent,
#   are under no such limit; what the service keeps has a limit of its own;
# - the agent cannot change its limit, turn the quotas off, make a subvolume of its own, or propose a new limit;
# - a conversion cut short is finished, or undone, at the next run: after the swap, nothing is left behind; before
#   it, the home is put back as it was;
# - a home that is a folder is not converted while the machine runs, and until it is the agent does not run (fail
#   closed: `torq ask` and `torq agent run` say why); one that cannot be copied (a path longer than PATH_MAX) is left
#   as it was and fails closed the same; once it can be, the next start converts it with everything it held, a
#   subvolume inside it included, and leaves no subvolume outside the limits.
# opencode's old conversations, deleted by the agent's service at its start, are tests/agent-opencode.nix's.
{ pkgs, self }:

let
  hash = "$6$torqsocketsalt$Z7RLey3l5vKGfukhfuZYYM/EjWNo7QM8.65r88XmZ9z3/jBCY.NAnH7RwYpiLoE2fedxUd/I7UFcKDX1KEXDg/";
  claude = import ./stand-in-engine.nix { inherit pkgs; };
  # The disk /var/lib is on: btrfs, with /var/lib the subvolume @var-lib, as hosts/image/disk.nix makes it. Copied
  # into the test machine's own state before it starts (writable, and kept across the restarts below).
  varlib = pkgs.runCommand "torq-agent-home-varlib.img" { nativeBuildInputs = [ pkgs.btrfs-progs ]; } ''
    mkdir -p root/@var-lib
    truncate -s 1G $out
    mkfs.btrfs -q -L varlib --rootdir root --subvol @var-lib $out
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
    virtualisation.fileSystems."/var/lib" = { device = "/dev/disk/by-label/varlib"; fsType = "btrfs"; options = [ "subvol=@var-lib" ]; neededForBoot = true; };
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
    environment.systemPackages = [ pkgs.btrfs-progs pkgs.jq pkgs.socat pkgs.python3 ];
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
    staging = "/var/lib/.torq-agent-homes"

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

    def used(path=home):
        machine.succeed("sync")
        return int(machine.succeed(f"btrfs qgroup show -rF --raw {path} | tail -n 1").split()[1])

    def subvolumes():
        return sorted(l.split(" path ", 1)[1] for l in machine.succeed("btrfs subvolume list /var/lib").splitlines())

    def restart():
        machine.shutdown()
        machine.start()
        machine.wait_for_unit("multi-user.target")
        machine.wait_for_unit("torq-agent-homes.service")
        machine.wait_for_unit("torq-broker.socket")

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
        assert len(form) == 1 and form[0].startswith("a size") and form[0].endswith("or off"), form

    with subtest("each agent's places: subvolumes of their own from the start, with their limits"):
        machine.wait_for_unit("torq-agent-homes.service")
        assert "subvol=/@var-lib" in machine.succeed("findmnt -n -o OPTIONS /var/lib"), "the install's layout: /var/lib a subvolume of its own"
        said = machine.succeed("journalctl -b -u torq-agent-homes -o cat")
        for person in ["alice", "bob"]:
            for path, limit in [(f"/var/lib/torq-agent-{person}", 100 << 20), (f"/var/lib/torq-agent-memory/{person}", 256 << 20)]:
                assert a_subvolume(path), f"{path} is not a subvolume"
                assert machine.succeed(f"stat -c %U:%a {path}").strip() == f"torq-agent-{person}:700"
                assert f"{path}: made, a subvolume of its own" in said, said
                assert int(machine.succeed(f"btrfs qgroup show -reF --raw {path} | tail -n 1").split()[3]) == limit
            w = written(person)
            assert w["state"] == "limited" and w["limit"] == 100 << 20 and w["usage"].startswith("/sys/fs/btrfs/"), w
        assert "converted" not in said and "with all it held" not in said, "a new home is never converted"
        assert "squota" in machine.succeed("btrfs quota status /var/lib")
        # Only the agents' places have a limit: nothing else on the disk does.
        rows = machine.succeed("btrfs qgroup show -re --raw /var/lib").splitlines()[2:]
        with_limit = sorted(r.split()[-1] for r in rows if r.split()[3] != "none")
        assert with_limit == ["@var-lib/torq-agent-alice", "@var-lib/torq-agent-bob", "@var-lib/torq-agent-memory/alice", "@var-lib/torq-agent-memory/bob"], rows
        out = show()
        assert "Its home:     /var/lib/torq-agent-alice" in out and "used of its limit of 100 MB (`torq agent home limit`)" in out, out
        assert "A conversation no one has touched for 7 days is deleted (`torq agent history days`)" in out, out

    with subtest("signed in, the agent answers"):
        as_user("alice", "torq agent run -- claude --stand-in-login")
        assert "Hello alice." in as_user("alice", "torq ask hello")

    with subtest("no file's blocks are shared into the home from elsewhere on the disk; a copy is written anew, and counted"):
        machine.succeed("install -d -m 755 /var/lib/readable && dd if=/dev/urandom of=/var/lib/readable/big bs=1M count=40 status=none && chmod 644 /var/lib/readable/big")
        out = as_user("alice", "torq agent run -- cp --reflink=always /var/lib/readable/big clone", ok=False)
        assert "Operation not supported" in out, out
        probe = "import fcntl, os, sys; s = os.open('/var/lib/readable/big', os.O_RDONLY); d = os.open('probe', os.O_RDWR | os.O_CREAT, 0o600)\n"
        probe += "for name, call in [('copy_file_range', lambda: os.copy_file_range(s, d, 1 << 20)), ('FICLONE', lambda: fcntl.ioctl(d, 0x40049409, s)), ('FIDEDUPERANGE', lambda: fcntl.ioctl(s, 0xC0189436, bytearray(24)))]:\n"
        probe += "    try:\n        call(); print(name, 'done')\n    except OSError as e:\n        print(name, e.errno)\n"
        out = as_user("alice", f"torq agent run -- python3 -c {shlex.quote(probe)}")
        assert "copy_file_range 18" in out and "FICLONE 95" in out and "FIDEDUPERANGE 95" in out, out
        # (The control: root, outside the agent's filter, clones the same file there.)
        machine.succeed(f"cp --reflink=always /var/lib/readable/big {home}/by-root && rm {home}/by-root")
        before = used()
        as_user("alice", "torq agent run -- sh -c 'rm -f probe && cp --reflink=auto /var/lib/readable/big copy && cmp /var/lib/readable/big copy'")
        assert used() - before >= 40 << 20, (before, used())
        as_user("alice", "torq agent run -- rm copy")
        machine.succeed("rm -r /var/lib/readable")
        # Its /tmp, /var/tmp and /dev/shm at a terminal are memory, not the disk.
        out = as_user("alice", "torq agent run -- stat -f -c %T /tmp /var/tmp /dev/shm")
        assert out.split()[-3:] == ["tmpfs", "tmpfs", "tmpfs"], out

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
        machine.succeed("su -s /bin/sh torq-agent-bob -c 'dd if=/dev/zero of=/var/lib/torq-agent-bob/f bs=1M count=20 && rm /var/lib/torq-agent-bob/f'")
        machine.succeed("rm -r /var/lib/alice-own")
        # Deleting works when full; then it answers again.
        as_user("alice", "torq agent run -- rm big")
        machine.succeed("sync")
        assert "Hello alice." in as_user("alice", "torq ask hello")
        # What the service keeps, which the engine (the same account) can write, has a limit of its own.
        code, out = machine.execute("su -s /bin/sh torq-agent-alice -c 'dd if=/dev/zero of=/var/lib/torq-agent-memory/alice/big bs=1M count=300' 2>&1")
        assert code != 0 and "Disk quota exceeded" in out, out
        machine.succeed("rm /var/lib/torq-agent-memory/alice/big && sync")

    with subtest("the agent cannot change its limit, turn the quotas off, make a subvolume of its own, or propose a new limit"):
        for cmd in ["btrfs qgroup limit none .", "btrfs qgroup limit 1T .", "btrfs quota disable .", "btrfs subvolume create sub", "btrfs subvolume snapshot . snap"]:
            out = as_user("alice", f"torq agent run -- {cmd}", ok=False)
            assert "Operation not permitted" in out, (cmd, out)
        # (The control: the same subvolume made by root, where the agent's was refused.)
        machine.succeed(f"btrfs subvolume create {home}/by-root && btrfs subvolume delete {home}/by-root")
        assert machine.succeed(f"cat {written()['usage']}/max_referenced").strip() == str(100 << 20)
        base = machine.succeed(f"git -C {repo} rev-parse HEAD").strip()
        diff = '--- /dev/null\n+++ b/nixos/torq.json\n@@ -0,0 +1 @@\n+{"agent":{"home":{"limit":"off"}}}\n'
        request = json.dumps({"args": ["--json", "propose", f"--base={base}", "--reason=more room"], "diff": diff})
        frames = machine.succeed(f"su -s /bin/sh torq-agent-alice -c {shlex.quote(f'printf %s\\\\n {shlex.quote(request)} | socat -t 30 - UNIX-CONNECT:/run/torq/broker.sock')}")
        said = [json.loads(l) for l in frames.splitlines()]
        assert [f["exit"] for f in said if "exit" in f] == [1], said
        assert "torq.agent.home.limit" in "".join(f.get("out", "") + f.get("err", "") for f in said), said

    with subtest("a conversion cut short is finished, or undone, at the next run"):
        machine.succeed("systemctl stop torq-agent@alice.service")
        machine.succeed(f"su -s /bin/sh torq-agent-alice -c 'echo mine > {home}/kept'")
        # Cut after the swap: the whole copy in place (the home), the old tree still in staging, with the mark.
        machine.succeed(f"install -d -m 700 {staging}/torq-agent-alice && echo old > {staging}/torq-agent-alice/f && btrfs subvolume create {staging}/torq-agent-alice/inner && touch {staging}/torq-agent-alice.copied")
        machine.succeed("systemctl restart torq-agent-homes.service")
        assert machine.succeed(f"ls -A {staging}").strip() == "", "something left behind"
        assert written()["state"] == "limited" and machine.succeed(f"cat {home}/kept").strip() == "mine"
        assert not [s for s in subvolumes() if ".torq-agent-homes" in s], subvolumes()
        # Cut before it: the old tree moved aside (the home gone), a copy part made, no mark.
        machine.succeed(f"mv -T {home} {staging}/torq-agent-alice && btrfs subvolume create {staging}/torq-agent-alice.new && echo part > {staging}/torq-agent-alice.new/f")
        machine.succeed("systemctl restart torq-agent-homes.service")
        assert machine.succeed(f"ls -A {staging}").strip() == "", "something left behind"
        assert a_subvolume(home) and written()["state"] == "limited" and machine.succeed(f"cat {home}/kept").strip() == "mine", written()
        assert "put back as it was" in machine.succeed("journalctl -u torq-agent-homes -o cat")

    with subtest("a home that is a folder: not converted while the machine runs, and until it is, the agent does not run"):
        # alice's agent's home as an older TorqOS left it: a plain folder, with what an engine keeps, and a subvolume
        # inside it (made before the agents' filter refused that).
        machine.succeed(f"mv {home} /var/lib/old-home && install -d -m 700 -o torq-agent-alice -g torq-agent-alice {home} && cp -a /var/lib/old-home/. {home}/ && btrfs subvolume delete /var/lib/old-home")
        machine.succeed(f"su -s /bin/sh torq-agent-alice -c 'cd {home} && echo kept > note && chmod 640 note && ln -s note link && ln note hard && mkdir -p deep/er && echo x > deep/er/f'")
        machine.succeed(f"btrfs subvolume create {home}/nested && echo inner > {home}/nested/f && chown -R torq-agent-alice:torq-agent-alice {home}/nested")
        machine.succeed("systemctl restart torq-agent-homes.service")
        w = written()
        assert w["state"] == "blocked" and "at the machine's next start" in w["why"] and not a_subvolume(home), w
        out = as_user("alice", "torq ask hello", ok=False)
        assert "Your agent does not run: your agent's home (/var/lib/torq-agent-alice): it becomes a subvolume of its own, with its limit, at the machine's next start" in out, out
        out = as_user("alice", "torq agent run -- true", ok=False)
        assert "torq agent run: your agent does not run: your agent's home (/var/lib/torq-agent-alice): it becomes a subvolume" in out, out
        assert "Its limit is not in place, so your agent does not run" in show()

    with subtest("one that cannot be copied (a path longer than PATH_MAX) is left as it was, and fails closed with words"):
        machine.succeed(f"cd {home} && d=$(printf 'x%.0s' $(seq 200)) && for i in $(seq 25); do mkdir $d && cd $d; done && echo deep > f && chown -R torq-agent-alice:torq-agent-alice {home}")
        restart()
        w = written()
        assert w["state"] == "blocked" and "could not be copied into a subvolume of its own" in w["why"], w
        assert not a_subvolume(home) and machine.succeed(f"cat {home}/note").strip() == "kept", "left as it was"
        assert machine.succeed(f"ls -A {staging}").strip() == "", "nothing left in staging"
        assert not [s for s in subvolumes() if ".torq-agent-homes" in s], subvolumes()
        out = as_user("alice", "torq ask hello", ok=False)
        assert "Your agent does not run: your agent's home (/var/lib/torq-agent-alice): it could not be copied into a subvolume of its own" in out and "torq agent home limit off" in out, out
        as_user("alice", "torq agent run -- true", ok=False)

    with subtest("once it can be copied, the next start converts it with all it held, and leaves no subvolume outside the limits"):
        machine.succeed(f"rm -rf {home}/xxxxxxxxxx*")
        restart()
        assert a_subvolume(home) and written()["state"] == "limited", written()
        assert "made a subvolume of its own, with all it held" in machine.succeed("journalctl -b -u torq-agent-homes -o cat")
        assert machine.succeed(f"stat -c %U:%a {home}").strip() == "torq-agent-alice:700"
        assert machine.succeed(f"stat -c '%U %a %h' {home}/note").strip() == "torq-agent-alice 640 2"
        assert machine.succeed(f"readlink {home}/link").strip() == "note" and machine.succeed(f"cat {home}/deep/er/f").strip() == "x"
        # The subvolume that was inside it: its files kept, now the home's own (counted), the subvolume itself gone.
        assert machine.succeed(f"cat {home}/nested/f").strip() == "inner" and not a_subvolume(f"{home}/nested")
        assert subvolumes() == ["@var-lib", "@var-lib/torq-agent-alice", "@var-lib/torq-agent-bob", "@var-lib/torq-agent-memory/alice", "@var-lib/torq-agent-memory/bob"], subvolumes()
        machine.succeed(f"test -e {home}/.stand-in/signed-in")
        assert machine.succeed(f"ls -A {staging}").strip() == ""
        assert "Hello alice." in as_user("alice", "torq ask hello")
  '';
}
