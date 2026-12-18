# NixOS VM test: what an agent keeps, bounded (ADR-060). /var/lib on btrfs as a TorqOS install has it, the
# subvolume @var-lib (hosts/image/disk.nix); alice and bob each have an agent; it is TorqOS's own (ADR-064), asking a
# stand-in model (tests/stand-in-model.nix) through the model proxy. The claims, each a subtest that fails if its
# guard is taken out:
# - `torq agent history days` reaches what the agent's service reads, and the tree has it, 1 to 365: a conversation
#   untouched for longer is not continued at the service's start, one younger is;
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
{ pkgs, self }:

let
  hash = "$6$torqsocketsalt$Z7RLey3l5vKGfukhfuZYYM/EjWNo7QM8.65r88XmZ9z3/jBCY.NAnH7RwYpiLoE2fedxUd/I7UFcKDX1KEXDg/";
  model = import ./stand-in-model.nix { inherit pkgs; };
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

  nodes.internet = model.internet;

  nodes.machine = { pkgs, lib, ... }: {
    imports = [ self.nixosModules.default model.machine ];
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
    # TorqOS's own agent, asking the stand-in model.
    torq.agent.provider = "anthropic";
    torq.agent.model = "stand-in-model";
    # The settings this test is about: not their defaults, so that what reaches each place is these.
    torq.agent.history.days = 7;
    torq.agent.home.limit = "100M";
    environment.systemPackages = [ pkgs.btrfs-progs pkgs.jq pkgs.socat pkgs.python3 ];
  };

  testScript = ''
    import json, shlex, shutil, time
    shutil.copyfile("${varlib}", machine.state_dir / "varlib.img")
    internet.start()
    machine.start()
    machine.wait_for_unit("multi-user.target")
    # The disk image is made in the build sandbox, so its /var/lib is the build user's (uid 1000, alice here): an
    # installed machine's is root's. Put right, and what tmpfiles refused under it made (the model proxy's record).
    if machine.succeed("stat -c %u /var/lib").strip() != "0":
        machine.succeed("chown root:root /var/lib && chmod 755 /var/lib && systemd-tmpfiles --create && systemctl restart torq-model-proxy.service")
    machine.wait_for_unit("torq-broker.socket")
    repo = "/var/lib/torq/config"
    machine.succeed(f"mkdir -p {repo} && echo '{{}}' > {repo}/desktop.json && touch {repo}/flake.nix && torq-broker init")
    home = "/var/lib/torq-agent-alice"
    mem = "/var/lib/torq-agent-memory/alice"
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

    with subtest("how long a conversation is kept: what the agent's service reads, which the agent's account cannot change"):
        assert json.loads(machine.succeed("cat /etc/torq/agent-service.json"))["historyDays"] == 7
        as_user("alice", "torq agent run -- sh -c 'echo {} > /etc/torq/agent-service.json'", ok=False)
        assert json.loads(machine.succeed("cat /etc/torq/agent-service.json"))["historyDays"] == 7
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
        assert "Home:         /var/lib/torq-agent-alice" in out and "of 100 MB used (`torq agent home limit`)" in out, out
        assert "A conversation untouched for 7 days is deleted (the setting `torq agent history days`)" in out, out

    with subtest("with the machine's key, the agent answers"):
        machine.succeed("printf %s sk-ant-agent-home-test-key > /root/key && torq-broker secret-set --name shared --value-file /root/key --approved-by alice && rm /root/key")
        diff = "--- /dev/null\n+++ b/secrets/system.json\n@@ -0,0 +1 @@\n+" + json.dumps({"shared": {"kind": "token", "model": {"provider": "anthropic"}, "actors": ["torq-agent-alice", "torq-agent-bob"]}}) + "\n"
        machine.succeed(f"printf '%s' {shlex.quote(diff)} > /root/rules.diff")
        seq = json.loads(machine.succeed("torq-broker --json propose --diff /root/rules.diff --reason 'the machine key' --actor user"))["seq"]
        machine.succeed(f"torq-broker apply {seq} --approved-by alice")
        internet.wait_for_open_port(443)
        code, out = machine.execute("su - alice -c 'torq ask hello' 2>&1")
        if "Hello alice." not in out:
            print(machine.execute("ls -la /var/lib/torq-model-proxy /var/lib/torq-model-proxy/alice; getfacl -p /var/lib/torq-model-proxy/alice; findmnt /var/lib; journalctl -b -u torq-model-proxy -u systemd-tmpfiles-setup --no-pager | tail -40")[1])
        assert "Hello alice." in out, out

    with subtest("a conversation untouched longer than `torq agent history days` is not continued; a younger one is"):
        def kept_since(days, current):
            # The conversation as the service keeps it (agent/src/service/kept.rs, ADR-067), last touched `days` ago;
            # and, when it is not the one selected, a young one that is.
            now = int(time.time())
            c = {"v": 1, "id": "torq-1-1", "title": "hello", "title_from": "question",
                 "created_unix": now - days * 86400, "updated_unix": now - days * 86400, "questions": 3,
                 "messages": [{"role": "user", "text": "hello"}, {"role": "assistant", "text": "Hello alice.", "tool_calls": []}]}
            other = {"v": 1, "id": "torq-1-2", "title": "", "title_from": "question", "created_unix": now, "updated_unix": now, "questions": 0, "messages": []}
            machine.succeed("systemctl stop torq-agent@alice.service")
            machine.succeed(f"mkdir -p {mem}/sessions && chown torq-agent-alice:torq-agent-alice {mem}/sessions && chmod 700 {mem}/sessions")
            for name, doc in [("torq-1-1", c), ("torq-1-2", other)]:
                machine.succeed(f"printf '%s' {shlex.quote(json.dumps(doc))} > {mem}/sessions/{name}.json && chown torq-agent-alice:torq-agent-alice {mem}/sessions/{name}.json && chmod 600 {mem}/sessions/{name}.json")
            chosen = "torq-1-1" if current else "torq-1-2"
            machine.succeed(f"printf '%s' {chosen} > {mem}/current && chown torq-agent-alice:torq-agent-alice {mem}/current && chmod 600 {mem}/current")
        status = "printf '%s\\n' '{\"type\":\"status\"}' | socat -t 10 - UNIX-CONNECT:/run/torq-agent/alice.sock"
        kept_since(6, current=True)
        assert json.loads(as_user("alice", status))["turns"] == 3
        assert as_user("alice", "torq ask 'remember?'").strip() == "You said hello."
        # Older than the days, and not the one selected: deleted at the next start; the selected one is never.
        kept_since(8, current=False)
        assert json.loads(as_user("alice", status))["turns"] == 0
        machine.fail(f"test -e {mem}/sessions/torq-1-1.json")
        assert as_user("alice", "torq ask 'remember?'").strip() == "I remember nothing."

    with subtest("a coding tool's old sign-in in an agent's home is deleted, as the agent, at the next run; a link it made leads nowhere else"):
        old = [".claude/.credentials.json", ".local/share/opencode/auth.json", ".config/opencode/auth.json"]
        for p in old:
            machine.succeed(f"su -s /bin/sh torq-agent-alice -c 'mkdir -p $(dirname {home}/{p}) && echo SIGN-IN > {home}/{p}'")
        machine.succeed(f"su -s /bin/sh torq-agent-alice -c 'echo mine > {home}/.claude/settings.json'")
        # bob's agent's sign-in file, a link to a file of root's: the link deleted, never what it leads to.
        machine.succeed("echo root-own > /var/lib/root-own && chmod 644 /var/lib/root-own")
        machine.succeed("su -s /bin/sh torq-agent-bob -c 'mkdir -p /var/lib/torq-agent-bob/.claude && ln -s /var/lib/root-own /var/lib/torq-agent-bob/.claude/.credentials.json'")
        machine.succeed("systemctl restart torq-agent-homes.service")
        for p in old:
            machine.fail(f"test -e {home}/{p}")
        assert machine.succeed(f"cat {home}/.claude/settings.json").strip() == "mine", "only the sign-ins"
        machine.fail("test -L /var/lib/torq-agent-bob/.claude/.credentials.json")
        assert machine.succeed("cat /var/lib/root-own").strip() == "root-own"
        machine.succeed("rm /var/lib/root-own")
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
        assert "Space:        Full: " in show()
        out = as_user("alice", "torq ask hello", ok=False)
        assert "Your agent's home is full: it holds all its limit allows, 100 MB (`torq agent home limit`), so TorqOS Agent cannot write down what it does, and nothing was asked." in out, out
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
        # What the service keeps, which a command the agent runs (the same account) can write, has a limit of its own.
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
        # alice's agent's home as an older TorqOS left it: a plain folder, with what an agent keeps, and a subvolume
        # inside it (made before the agents' filter refused that).
        machine.succeed(f"mv {home} /var/lib/old-home && install -d -m 700 -o torq-agent-alice -g torq-agent-alice {home} && cp -a /var/lib/old-home/. {home}/ && btrfs subvolume delete /var/lib/old-home")
        machine.succeed(f"su -s /bin/sh torq-agent-alice -c 'cd {home} && echo kept > note && chmod 640 note && ln -s note link && ln note hard && mkdir -p deep/er && echo x > deep/er/f'")
        machine.succeed(f"btrfs subvolume create {home}/nested && echo inner > {home}/nested/f && chown -R torq-agent-alice:torq-agent-alice {home}/nested")
        machine.succeed("systemctl restart torq-agent-homes.service")
        w = written()
        assert w["state"] == "blocked" and "at the machine's next start" in w["why"] and not a_subvolume(home), w
        out = as_user("alice", "torq ask hello", ok=False)
        assert "so nothing was asked: your agent's home (/var/lib/torq-agent-alice): it becomes a subvolume of its own, with its limit, at the machine's next start" in out, out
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
        assert "so nothing was asked: your agent's home (/var/lib/torq-agent-alice): it could not be copied into a subvolume of its own" in out and "torq agent home limit off" in out, out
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
        assert subvolumes() == ["@var-lib", "torq-agent-alice", "torq-agent-bob", "torq-agent-memory/alice", "torq-agent-memory/bob"], subvolumes()
        assert machine.succeed(f"cat {home}/kept").strip() == "mine", "what the home held before is still there"
        assert machine.succeed(f"ls -A {staging}").strip() == ""
        assert "Hello alice." in as_user("alice", "torq ask hello")
  '';
}
