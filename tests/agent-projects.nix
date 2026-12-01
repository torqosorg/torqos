# NixOS VM test: a project's VM on the host (ADR-062 2): its unit, root's part of it, and what the VM's own programs
# are given and can see. cloud-hypervisor stands in (it writes down what it was given and what it sees, then waits:
# a VM inside this test's VM would be too slow to boot on the check host, tests/agent-guest.nix); virtiofsd is the
# real one. The claims, each failing if its guard is taken out:
# - a person's project starts in its unit as their agent account: virtiofsd serves the project's folder, bound for
#   the unit, at a place of its own (/run/torq-project-vm/folder), and the VM is told the folder's own path;
# - nothing of any home is seen from the unit (ProtectHome), and the bound folder is root's alone outside it;
# - the VM's own folder and disks are made by the launcher, as the agent, in its home;
# - refused, saying why, before anything runs: a project the person's file does not name; a folder reached through
#   a link (one put where the folder was, to ~/.ssh); a folder in the home that is not the person's own; another
#   person's project, asked for in one's own unit;
# - its one way out is the model proxy's socket for projects, which names the project by its unit (the record says
#   so) and turns away the same agent outside a project's unit;
# - a session's way in: the session folder is the person's and their agent's alone, the bridge in it reaches the guest's
#   sshd through the VM's vsock, with this start's key; the person starts and stops their project's VM (polkit), and
#   another person does neither;
# - the way back fenced: the folder's git hooks, git settings and .envrc are read-only to the VM's programs (a link
#   where one would be: the project is not started), the rest of the folder theirs to write;
# - stopped, the bind is undone and its place, and the session folder, removed.
{ pkgs, self }:

let
  # cloud-hypervisor, standing in: what it was given, as whom it runs, what it sees, then it waits to be stopped.
  standIn = pkgs.writeShellScript "cloud-hypervisor" ''
    api=""
    prev=""
    for a in "$@"; do [ "$prev" = --api-socket ] && api=$a; prev=$a; done
    state=$(${pkgs.coreutils}/bin/dirname "$api")
    printf '%s\n' "$@" > "$state/args"
    # Its vsock socket, as cloud-hypervisor's hybrid vsock answers a host's connection: `CONNECT <port>`, `OK <port>`; the
    # guest standing in says what it was asked.
    ${pkgs.socat}/bin/socat UNIX-LISTEN:"$state/vsock.sock",fork SYSTEM:'read l; echo "OK 1"; echo "guest got: $l"' &
    ${pkgs.coreutils}/bin/id -un > "$state/who"
    ${pkgs.coreutils}/bin/ls -A /run/torq-project-vm/folder > "$state/sees" 2>&1
    { ${pkgs.coreutils}/bin/ls -la /run/torq-project-vm /run/torq-project-vm/folder; ${pkgs.coreutils}/bin/cat /proc/self/mountinfo; } > "$state/debug" 2>&1
    ${pkgs.coreutils}/bin/cat /run/torq-project-vm/path > "$state/path"
    # The way back: what the person's own programs run from the folder, as the VM's programs find it.
    f=/run/torq-project-vm/folder
    { echo hook > $f/.git/hooks/pre-commit && echo "hook: written" || echo "hook: refused"
      echo "[core]" >> $f/.git/config && echo "config: written" || echo "config: refused"
      echo "use flake" >> $f/.envrc && echo "envrc: written" || echo "envrc: refused"
      ${pkgs.coreutils}/bin/rm -rf $f/.git/hooks && echo "hooks: removed" || echo "hooks: not removed"
      echo plain > $f/plain && echo "plain: written" || echo "plain: refused"; } > "$state/fence" 2>&1
    # The guest's way out, as cloud-hypervisor makes it for a connection to its port 7801 (held open while the answer
    # comes, as a guest's is: a caller that closes its side is taken as gone).
    { printf 'CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\n\r\n'; ${pkgs.coreutils}/bin/sleep 45; } | ${pkgs.coreutils}/bin/timeout 60 ${pkgs.socat}/bin/socat -d -d -t 50 - UNIX-CONNECT:"$state/vsock.sock_7801" > "$state/proxy-answer" 2>&1
    { ${pkgs.coreutils}/bin/ls -A /home 2>&1; ${pkgs.coreutils}/bin/ls /home/alice 2>&1; } > "$state/home"
    exec ${pkgs.coreutils}/bin/sleep infinity
  '';
in
pkgs.testers.runNixOSTest {
  name = "torq-agent-projects";
  node.pkgsReadOnly = false;

  nodes.machine = { pkgs, lib, ... }: {
    imports = [ self.nixosModules.default ];
    torq.user = "alice";
    torq.desktop.enable = false;
    users.users.root.hashedPasswordFile = lib.mkForce null;
    users.users.alice.hashedPasswordFile = lib.mkForce null;
    users.users.bob = { isNormalUser = true; hashedPasswordFile = lib.mkForce null; };
    torq.agent.people = [ "alice" "bob" ];
    torq.broker.rebuildCommand = "true";
    torq.agent.projects.harness.opencode.enable = true;
    # The guest, standing in: nothing boots it here, but its disk is made.
    torq.agent.guest = lib.mkForce { kernel = "/nowhere/vmlinux"; initrd = "/nowhere/initrd"; cmdline = "console=ttyS0"; volumes = [ { image = "var.img"; label = "torq-var"; size = 16; } ]; };
    torq.agent.projectPrograms.TORQ_CLOUD_HYPERVISOR = "${standIn}";
    environment.systemPackages = [ pkgs.acl pkgs.socat ];
    # (No one logs in to this test machine: its script is root.)
    users.allowNoPasswordLogin = true;
    # A quarter of it, the VM's memory when nothing is set: past the launcher's least (256 MiB).
    virtualisation.memorySize = 2048;
    # The site the guest asks for, at a public address (TEST-NET-3) this machine, with no network, never reaches:
    # allowed, recorded, not reached.
    networking.extraHosts = "203.0.113.1 example.org";
  };

  testScript = ''
    import base64, json
    machine.wait_for_unit("multi-user.target")
    projects = "/var/lib/torq/config/users/alice/projects.json"
    machine.succeed("mkdir -p /var/lib/torq/config/users/alice /var/lib/torq/config/users/bob")
    machine.succeed("echo '{}' > /var/lib/torq/config/users/bob/projects.json")
    machine.succeed(f"""cat > {projects} <<'EOF'
    {{"web.folder": "/home/alice/My Code/web", "linked.folder": "/home/alice/linked", "link.folder": "/home/alice/link", "theirs.folder": "/home/alice/theirs", "gone.folder": "/home/alice/gone"}}
    EOF""")
    # alice's folder, given to her agent as torqcli gives it (ACLs, as her), beside what is hers alone.
    machine.succeed("su - alice -c 'mkdir -p \"/home/alice/My Code/web\" ~/.ssh && echo code > \"/home/alice/My Code/web/main.rs\" && echo key > ~/.ssh/id && chmod 700 ~/.ssh'")
    machine.succeed("su - alice -c 'cd \"/home/alice/My Code/web\" && mkdir -p .git/hooks && echo \"[core]\" > .git/config && echo \"export X=1\" > .envrc'")
    machine.succeed("su - alice -c 'setfacl -R -m u:torq-agent-alice:rwX \"/home/alice/My Code/web\" && setfacl -R -d -m u:torq-agent-alice:rwX,u:alice:rwX \"/home/alice/My Code/web\"'")
    state = "/var/lib/torq-agent-alice/projects/web"

    with subtest("a project starts in its unit, as the agent, its folder shared at a place of the unit's own"):
        # Started by alice herself: her own project's unit is hers to start (polkit), no administrator needed.
        machine.succeed("su - alice -c \"systemctl start torq-project-alice@web.service\"")
        # (The proxy waits up to 30 s for the site, which this machine, with no network, never reaches.)
        machine.wait_until_succeeds(f"test -s {state}/home", timeout=120)
        who = machine.succeed(f"cat {state}/who").strip()
        assert who == "torq-agent-alice", who
        sees = machine.succeed(f"cat {state}/sees")
        assert sorted(sees.split()) == [".envrc", ".git", "main.rs"], sees + machine.succeed(f"cat {state}/debug | grep -v nix/store")
        path = machine.succeed(f"cat {state}/path")
        assert path.strip() == "/home/alice/My Code/web", path
        args = machine.succeed(f"cat {state}/args").splitlines()
        coded = base64.b64encode(b"/home/alice/My Code/web").decode()
        assert any(a.startswith("oem_strings=[") and f"io.systemd.credential.binary:torq.folder={coded}" in a for a in args), args
        assert f"socket={state}/project.sock,tag=project" in args, args
        # virtiofsd, the real one, as the agent, serving the bound folder (not the home's path).
        procs = machine.succeed("ps -eo user:20,args | grep '[v]irtiofsd'")
        assert "--shared-dir=/run/torq-project-vm/folder" in procs and "--shared-dir=/nix/store" in procs, procs
        assert all(l.split()[0] == "torq-agent-alice" for l in procs.splitlines()), procs
        assert "--sandbox=namespace" in procs, procs


    with subtest("its way out: the model proxy, which names the project by its unit; anything else there is turned away"):
        answer = machine.succeed(f"cat {state}/proxy-answer")
        # Allowed, and not reached: this test machine has no network.
        assert "HTTP/1.1 502" in answer, "answer: " + repr(answer) + machine.succeed(f"ls -la {state} /run/torq-model-proxy; ss -xlp | grep torq; journalctl -b -u torq-model-proxy -o cat | tail -20")
        link = machine.succeed(f"readlink {state}/vsock.sock_7801").strip()
        assert link == "/run/torq-model-proxy/projects.sock", link
        lines = [json.loads(l) for l in machine.succeed("cat /var/lib/torq-model-proxy/alice/*.jsonl").splitlines()]
        reached = [l for l in lines if l.get("host") == "example.org"]
        assert len(reached) == 1 and reached[0]["project"] == "web" and reached[0]["allowed"] and reached[0]["why"] == "web" and reached[0]["agent"] == "torq-agent-alice", lines
        # The same agent, outside a project's unit: no project, so not served there.
        _, out = machine.execute("printf 'CONNECT example.org:443 HTTP/1.1\\r\\n\\r\\n' | runuser -u torq-agent-alice -- timeout 10 socat -d -d -t 5 - UNIX-CONNECT:/run/torq-model-proxy/projects.sock 2>&1")
        assert "HTTP/1.1 403" in out and "the caller is none" in out, out + machine.succeed("journalctl -b -u torq-model-proxy -o cat | tail -5")

    with subtest("a session's way in: the person's and their agent's alone; the bridge reaches the guest's sshd"):
        session = "/run/torq-session/alice/web"
        mode = machine.succeed(f"stat -c %U:%a {session}; ls -la {session}")
        # (Its group bits show the ACL's mask, r-x: the folder's own group has nothing, below.)
        assert mode.startswith("torq-agent-alice:750"), mode
        acl = machine.succeed(f"getfacl -p {session}")
        assert "user:alice:r-x" in acl and "group::---" in acl and "other::---" in acl and "user:bob" not in acl, acl
        key = machine.succeed(f"su - alice -c 'head -c 35 {session}/key'")
        assert key.startswith("-----BEGIN OPENSSH PRIVATE KEY-----"), key
        out = machine.succeed(f"su - alice -c 'timeout 10 socat -t 2 - UNIX-CONNECT:{session}/session.sock < /dev/null'")
        assert "guest got: CONNECT 22" in out, out
        # The key the guest was given is this start's.
        coded = base64.b64encode(machine.succeed(f"cat {session}/key.pub").strip().encode()).decode()
        assert f"io.systemd.credential.binary:torq.ssh={coded}" in machine.succeed(f"cat {state}/args"), "the guest's key"
        machine.fail(f"su - bob -c 'ls {session}'")
        machine.fail(f"su - bob -c 'cat {session}/key'")
        # Nor does bob start or stop alice's project.
        machine.fail("su - bob -c 'systemctl stop torq-project-alice@web.service'")
        machine.succeed("systemctl is-active torq-project-alice@web.service")

    with subtest("the way back fenced: what the person's own programs run from the folder is read-only to the VM"):
        said = machine.succeed(f"cat {state}/fence")
        for line in ["hook: refused", "config: refused", "envrc: refused", "hooks: not removed", "plain: written"]:
            assert line in said, said
        mounts = machine.succeed("findmnt -R -n -o TARGET,OPTIONS /run/torq-project/alice/web/folder")
        for rel in [".git/config", ".git/hooks", ".envrc"]:
            assert any(l.split()[0].endswith(rel) and "ro," in l for l in mounts.splitlines()), mounts
        assert machine.succeed("cat '/home/alice/My Code/web/.envrc'").strip() == "export X=1"
        machine.succeed("test ! -e '/home/alice/My Code/web/.git/hooks/pre-commit'")
    with subtest("nothing of any home is seen from the unit, and the bound folder is root's outside it"):
        seen = machine.succeed(f"cat {state}/home")
        assert "alice" not in seen.splitlines()[0:1] and ".ssh" not in seen and "My Code" not in seen, seen
        assert machine.succeed("stat -c %U:%a /run/torq-project/alice").strip() == "root:700"
        machine.fail("runuser -u torq-agent-alice -- ls /run/torq-project/alice")
        assert "/run/torq-project/alice/web/folder" in machine.succeed("findmnt -n -o TARGET,OPTIONS /run/torq-project/alice/web/folder")
        assert "nosuid" in machine.succeed("findmnt -n -o OPTIONS /run/torq-project/alice/web/folder")

    with subtest("the VM's own folder and disk, made by the launcher, as the agent, in its home"):
        assert machine.succeed(f"stat -c %U {state} {state}/var.img").split() == ["torq-agent-alice", "torq-agent-alice"]
        assert "torq-var" in machine.succeed(f"${pkgs.e2fsprogs}/bin/dumpe2fs -h {state}/var.img 2>/dev/null | grep 'volume name'")

    with subtest("stopped: the bind undone, its place removed"):
        machine.succeed("su - alice -c \"systemctl stop torq-project-alice@web.service\"")
        # (Root's part stops once the VM's unit no longer needs it.)
        machine.wait_until_fails("findmnt /run/torq-project/alice/web/folder", timeout=30)
        machine.fail("test -e /run/torq-project/alice/web")
        machine.fail("test -e /run/torq-session/alice/web")
        machine.succeed("test -e \"/home/alice/My Code/web/main.rs\"")

    def refused(unit, why):
        machine.fail(f"systemctl start '{unit}'")
        prepare = unit.replace("torq-project-", "torq-project-prepare-", 1)
        said = machine.succeed(f"journalctl -b -u '{unit}' -u '{prepare}' -o cat")
        assert why in said, said
        assert "torq-project-vm" not in machine.succeed("ps -eo args"), "nothing ran"

    with subtest("refused, saying why: no such project; a link where the folder was; not the person's own; another's"):
        refused("torq-project-alice@nope.service", "alice has no project nope")
        machine.succeed("su - alice -c 'ln -s ~/.ssh ~/link'")
        refused("torq-project-alice@link.service", "/home/alice/link: not a folder reached without a link on its way")
        machine.succeed("mkdir /home/alice/theirs")
        refused("torq-project-alice@theirs.service", "/home/alice/theirs: not alice's own folder")
        refused("torq-project-alice@gone.service", "/home/alice/gone: not a folder reached without a link")
        refused("torq-project-bob@web.service", "bob has no project web")
        # A link where a fenced file would be: it cannot be fenced, so not started.
        machine.succeed("su - alice -c 'mkdir -p ~/linked && ln -s /tmp ~/linked/.vscode'")
        refused("torq-project-alice@linked.service", "/home/alice/linked/.vscode: a link, so it cannot be fenced")
        machine.fail("findmnt /run/torq-project/alice/linked/folder")
        machine.fail("test -e /run/torq-project/alice/link")
  '';
}
