# NixOS VM test: a project's VM on the host (ADR-062 2): its unit, root's part of it, and what the VM's own programs
# are given and can see. cloud-hypervisor stands in (it writes down what it was given and what it sees, then waits:
# a VM inside this test's VM would be too slow to boot on the check host, tests/agent-guest.nix); virtiofsd is the
# real one. The claims, each failing if its guard is taken out:
# - a person's project starts in its unit as the account of their projects (torq-project-<person>, never their agent's):
#   `torq ai` gives that account the folder, and their agent nothing; virtiofsd serves the project's folder, bound for
#   the unit, at a place of its own (/run/torq-project-vm/folder), and the VM is told the folder's own path;
# - nothing of any home is seen from the unit (ProtectHome), and the bound folder is root's alone outside it;
# - the VM's own folder and disks are made by the launcher, as that account, in a place of its own (0700);
# - the person's agent reaches nothing of it (the audit of 2026-12-18, M1): not the VMs' disks and sockets, not the
#   session's key and bridge, not the project's folder, not the VM's processes; and it is no project at the proxy;
#   the projects' account has no network, no Nix daemon, and nothing at the broker;
# - refused, saying why, before anything runs: a project the person's file does not name; a folder reached through
#   a link (one put where the folder was, to ~/.ssh); a folder in the home that is not the person's own; another
#   person's project, asked for in one's own unit;
# - its one way out is the model proxy's socket for projects, which names the project by its unit (the record says
#   so) and turns away the person's agent, and the projects' account outside a project's unit;
# - a session's way in: the session folder is the person's and the projects' account's alone, the bridge in it reaches the guest's
#   sshd through the VM's vsock, with this start's key; the person starts and stops their project's VM (polkit), and
#   another person does neither;
# - the way back fenced: the folder's git hooks, git settings and .envrc are read-only to the VM's programs, and what of
#   the fenced list the folder did not have is made, the person's own, read-only too, and taken away at the stop unless
#   changed; a repository the VM makes is refused by the person's git, as not their own (the audit of 2026-12-18, L1); (a link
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
    # Its API socket, as cloud-hypervisor makes one: whoever reaches it is answered.
    ${pkgs.socat}/bin/socat UNIX-LISTEN:"$api",fork SYSTEM:'echo API' &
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
      # What the folder did not have when the VM started (the audit of 2026-12-18, L1): made in its place, so fenced too.
      echo '{"hooks": {"SessionStart": []}}' > $f/.claude/settings.json && echo "claude: written" || echo "claude: refused"
      echo '{"mcpServers": {"x": {}}}' > $f/.mcp.json && echo "mcp: written" || echo "mcp: refused"
      echo '{}' > $f/.vscode/tasks.json && echo "vscode: written" || echo "vscode: refused"
      # A folder a fenced entry is in: written where its entries are not fenced (a repository's own), never moved away
      # with them in it (and one of the VM's put in its place); a .git made for a folder with none: not written at all.
      ${pkgs.coreutils}/bin/touch $f/.git/HEAD && echo "git: written" || echo "git: refused"
      ${pkgs.coreutils}/bin/mv $f/.git $f/.git-moved && echo "git: moved" || echo "git: not moved"
      ${pkgs.coreutils}/bin/mv $f/.claude $f/.claude-moved && echo "claude: moved" || echo "claude: not moved"
      # A repository the VM makes (here below the top; at the top where the folder has none): the person's git
      # refuses it, not this fence, as it is not their own.
      { HOME=/nonexistent ${pkgs.gitMinimal}/bin/git init -q $f/sub && printf '#!/bin/sh\ntouch /home/alice/hook-ran\n' > $f/sub/.git/hooks/pre-commit \
          && ${pkgs.coreutils}/bin/chmod -R go+rX $f/sub && ${pkgs.coreutils}/bin/chmod +x $f/sub/.git/hooks/pre-commit && echo "repository: made"; } || echo "repository: not made"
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
    import base64, json, shlex
    machine.wait_for_unit("multi-user.target")
    projects = "/var/lib/torq/config/users/alice/projects.json"
    machine.succeed("mkdir -p /var/lib/torq/config/users/alice /var/lib/torq/config/users/bob")
    machine.succeed("echo '{}' > /var/lib/torq/config/users/bob/projects.json")
    machine.succeed(f"""cat > {projects} <<'EOF'
    {{"web.folder": "/home/alice/My Code/web", "linked.folder": "/home/alice/linked", "link.folder": "/home/alice/link", "theirs.folder": "/home/alice/theirs", "gone.folder": "/home/alice/gone", "fresh.folder": "/home/alice/fresh", "race.folder": "/home/alice/race"}}
    EOF""")
    # alice's folder, beside what is hers alone. Nothing gives it to anyone yet: `torq ai` does, below.
    machine.succeed("su - alice -c 'mkdir -p \"/home/alice/My Code/web\" ~/.ssh && echo code > \"/home/alice/My Code/web/main.rs\" && echo key > ~/.ssh/id && chmod 700 ~/.ssh'")
    machine.succeed("su - alice -c 'cd \"/home/alice/My Code/web\" && mkdir -p .git/hooks && echo \"[core]\" > .git/config && echo \"export X=1\" > .envrc'")
    state = "/var/lib/torq-project-alice/web"
    session = "/run/torq-session/alice/web"
    agent, vms = "torq-agent-alice", "torq-project-alice"

    def as_account(account, cmd):
        return machine.execute(f"runuser -u {account} -- sh -c {shlex.quote(cmd)} 2>&1")

    def denied(account, cmd, why="Permission denied"):
        status, out = as_account(account, cmd)
        assert status != 0 and why in out, f"{account}: {cmd}: {status}: {out}"

    with subtest("`torq ai` gives the folder to the account of the person's projects, never to their agent, and starts the VM"):
        # As alice, at no terminal. Its last step, SSH into the guest, meets this test's stand-in and fails: what it
        # did before that is what is looked at.
        _, out = machine.execute("su - alice -c 'timeout 90 torq ai opencode web' < /dev/null 2>&1")
        assert "/home/alice/My Code/web is given to this project's VM" in out, out
        acl = machine.succeed("getfacl -p '/home/alice/My Code/web' '/home/alice/My Code/web/main.rs'")
        assert [l for l in acl.splitlines() if vms in l] == [f"user:{vms}:rwx", f"default:user:{vms}:rwx", f"user:{vms}:rw-"], acl
        assert agent not in acl, acl
        machine.succeed("systemctl is-active torq-project-alice@web.service")

    with subtest("a project starts in its unit, as the account of the person's projects, its folder shared at a place of the unit's own"):
        # Started by alice herself: her own project's unit is hers to start (polkit), no administrator needed.
        machine.succeed("su - alice -c \"systemctl start torq-project-alice@web.service\"")
        # (The proxy waits up to 30 s for the site, which this machine, with no network, never reaches.)
        machine.wait_until_succeeds(f"test -s {state}/home", timeout=120)
        who = machine.succeed(f"cat {state}/who").strip()
        assert who == vms, who
        sees = machine.succeed(f"cat {state}/sees")
        # What the folder had, and what was made where a fenced entry was missing (the audit of 2026-12-18, L1).
        assert sorted(sees.split()) == [".claude", ".envrc", ".git", ".idea", ".mcp.json", ".vscode", "main.rs"], sees + machine.succeed(f"cat {state}/debug | grep -v nix/store")
        path = machine.succeed(f"cat {state}/path")
        assert path.strip() == "/home/alice/My Code/web", path
        args = machine.succeed(f"cat {state}/args").splitlines()
        coded = base64.b64encode(b"/home/alice/My Code/web").decode()
        assert any(a.startswith("oem_strings=[") and f"io.systemd.credential.binary:torq.folder={coded}" in a for a in args), args
        assert f"socket={state}/project.sock,tag=project" in args, args
        # virtiofsd, the real one, as that account, serving the bound folder (not the home's path).
        procs = machine.succeed("ps -eo user:20,args | grep '[v]irtiofsd'")
        assert "--shared-dir=/run/torq-project-vm/folder" in procs and "--shared-dir=/nix/store" in procs, procs
        assert all(l.split()[0] == vms for l in procs.splitlines()), procs
        assert "--sandbox=namespace" in procs, procs
        # The unit's account is that one, in no group but its own and the hypervisor's device's.
        unit = machine.succeed("systemctl show -P User -P Group -P SupplementaryGroups torq-project-alice@web.service").split()
        assert unit == [vms, vms, "kvm"], unit
        ids = machine.succeed(f"id -Gn {vms}; id -Gn {agent}").splitlines()
        assert ids == [vms, agent], ids

    with subtest("its way out: the model proxy, which names the project by its unit and its account; anything else there is turned away"):
        answer = machine.succeed(f"cat {state}/proxy-answer")
        # Allowed, and not reached: this test machine has no network.
        assert "HTTP/1.1 502" in answer, "answer: " + repr(answer) + machine.succeed(f"ls -la {state} /run/torq-model-proxy; ss -xlp | grep torq; journalctl -b -u torq-model-proxy -o cat | tail -20")
        link = machine.succeed(f"readlink {state}/vsock.sock_7801").strip()
        assert link == "/run/torq-model-proxy/projects.sock", link
        lines = [json.loads(l) for l in machine.succeed("cat /var/lib/torq-model-proxy/alice/*.jsonl").splitlines()]
        reached = [l for l in lines if l.get("host") == "example.org"]
        # Recorded as before: the person's, their agent's name, the project's.
        assert len(reached) == 1 and reached[0]["project"] == "web" and reached[0]["allowed"] and reached[0]["why"] == "web" and reached[0]["agent"] == agent, lines
        # The person's agent is no project, and so has not the web that projects have; nor is the projects' account one
        # outside a project's unit.
        for account in [agent, vms]:
            _, out = machine.execute(f"printf 'CONNECT example.org:443 HTTP/1.1\\r\\n\\r\\n' | runuser -u {account} -- timeout 10 socat -d -d -t 5 - UNIX-CONNECT:/run/torq-model-proxy/projects.sock 2>&1")
            assert "HTTP/1.1 403" in out and "the caller is none" in out, account + out + machine.succeed("journalctl -b -u torq-model-proxy -o cat | tail -5")
        lines = [json.loads(l) for l in machine.succeed("cat /var/lib/torq-model-proxy/alice/*.jsonl").splitlines()]
        assert len([l for l in lines if l.get("host") == "example.org"]) == 1, lines

    with subtest("a session's way in: the person's and the projects' account's alone; the bridge reaches the guest's sshd"):
        mode = machine.succeed(f"stat -c %U:%a {session}; ls -la {session}")
        # (Its group bits show the ACL's mask, r-x: the folder's own group has nothing, below.)
        assert mode.startswith(f"{vms}:750"), mode
        acl = machine.succeed(f"getfacl -p {session}")
        assert "user:alice:r-x" in acl and "group::---" in acl and "other::---" in acl and "user:bob" not in acl and agent not in acl, acl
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

    with subtest("the person's agent reaches nothing of the project's VM: its disks and sockets, the session's key, the folder, its processes"):
        # (The audit of 2026-12-18, M1. Each thing is there, and the VMs' own account's to use: only then is the
        # agent's refusal a refusal. As the agent's account, outside any sandbox: the agent's service and `torq
        # agent run` only take away from that.)
        # What the VMs keep: 0700, the account's, and nothing of it under the agent's home.
        assert machine.succeed(f"stat -c %U:%G:%a /var/lib/{vms} {state}").split() == [f"{vms}:{vms}:700"] * 2
        machine.fail(f"test -e /var/lib/{agent}/projects")
        assert as_account(vms, f"ls {state}")[0] == 0 and as_account(vms, f"head -c 1 {state}/var.img | wc -c")[1].strip() == "1"
        for cmd in [f"ls /var/lib/{vms}", f"ls {state}", f"head -c 1 {state}/var.img", f"echo x >> {state}/var.img", f"cat {state}/args", f"touch {state}/mine"]:
            denied(agent, cmd)
        # The hypervisor's sockets (its API, the VM's vsock: with the key, a root shell) and the shares'.
        for sock, answer in [("api.sock", "API"), ("vsock.sock", "OK 1")]:
            status, out = as_account(vms, f"echo CONNECT 22 | timeout 10 socat -t 2 - UNIX-CONNECT:{state}/{sock}")
            assert status == 0 and answer in out, f"{sock}: {out}"
        for sock in ["api.sock", "vsock.sock", "project.sock", "store.sock"]:
            machine.succeed(f"test -S {state}/{sock}")
            denied(agent, f"echo CONNECT 22 | timeout 10 socat -t 2 - UNIX-CONNECT:{state}/{sock}")
        # The session: this start's key and the bridge to the guest's sshd.
        for cmd in [f"ls {session}", f"cat {session}/key", f"timeout 10 socat -t 2 - UNIX-CONNECT:{session}/session.sock < /dev/null"]:
            denied(agent, cmd)
        # The project's folder: where it is bound for the VM, and where it is.
        machine.succeed("test -e /run/torq-project/alice/web/folder/main.rs")
        for cmd in ["ls /run/torq-project/alice/web/folder", "cat /run/torq-project/alice/web/folder/main.rs", "ls '/home/alice/My Code/web'", "cat '/home/alice/My Code/web/main.rs'", "echo x >> '/home/alice/My Code/web/main.rs'"]:
            denied(agent, cmd)
        # The VM's processes: not signalled, not looked into.
        pids = machine.succeed(f"systemctl show -P MainPID torq-project-alice@web.service; pgrep -u {vms} -f virtiofsd | head -n 1").split()
        assert len(pids) == 2 and "0" not in pids, pids
        for pid in pids:
            assert as_account(vms, f"kill -0 {pid}")[0] == 0, pid
            denied(agent, f"kill -0 {pid}", "not permitted")
            denied(agent, f"kill -STOP {pid}", "not permitted")
            denied(agent, f"ls /proc/{pid}/root/")
            denied(agent, f"cat /proc/{pid}/environ")
            denied(agent, f"ls /proc/{pid}/fd")
        machine.succeed("systemctl is-active torq-project-alice@web.service")
        # And the other way: the projects' account has nothing of the agent's.
        denied(vms, f"ls /var/lib/{agent}")

    with subtest("the projects' account has no network, no Nix daemon and nothing at the broker; polkit refuses it"):
        # The fence's table names it, and refuses its every packet: the proxy's port too, which an agent reaches.
        uid = machine.succeed(f"id -u {vms}").strip()
        rule = [l for l in machine.succeed("${pkgs.nftables}/bin/nft list table inet torq_agents").splitlines() if "reject with icmpx admin-prohibited" in l and "skuid" in l]
        assert len(rule) == 1 and (vms in rule[0] or uid in rule[0].replace(",", " ").split()), rule
        assert as_account(agent, "timeout 10 socat -t 1 - TCP:127.0.0.1:7801 < /dev/null")[0] == 0, "an agent reaches the proxy's port"
        status, out = as_account(vms, "timeout 10 socat -t 1 - TCP:127.0.0.1:7801 < /dev/null")
        assert status != 0, out
        # The Nix daemon serves it nothing, as it serves an agent nothing (and serves a person: alice is an administrator).
        assert machine.execute("su - alice -c 'nix store info'")[0] == 0
        for account in [vms, agent]:
            denied(account, "HOME=$(mktemp -d) nix store info", "cannot open connection to remote store")
        # The broker: nothing, the ledger everyone else may read included.
        diff = "--- /dev/null\n+++ b/users/alice/packages.json\n@@ -0,0 +1 @@\n+[]\n"
        for request in [{"args": ["--json", "log"]}, {"args": ["--json", "status"]}, {"args": ["--json", "verify"]}, {"args": ["--json", "propose", "--base=0", "--reason=x"], "diff": diff}]:
            line = json.dumps(request)
            status, out = as_account(vms, f"printf '%s\\n' {shlex.quote(line)} | timeout 30 socat -t 30 - UNIX-CONNECT:/run/torq/broker.sock")
            assert "it asks the broker nothing" in out, f"{request}: {status}: {out}"
        # Its own person's project is not its to stop (polkit's default would refuse that to any account but alice's:
        # this line does not need TorqOS's rule).
        status, out = as_account(vms, "systemctl stop torq-project-alice@web.service")
        assert status != 0, out
        machine.succeed("systemctl is-active torq-project-alice@web.service")
        # polkit's rule for it (modules/agent.nix): what polkit allows any account, its own lingering, is refused to
        # it as to an agent. The control: bob, at no terminal as they are, is allowed it.
        logind = "busctl call org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager"
        status, out = as_account("bob", f"{logind} SetUserLinger ubb $(id -u) true false")
        assert status == 0, f"the control: {out}"
        machine.succeed("test -e /var/lib/systemd/linger/bob")
        as_account("bob", f"{logind} SetUserLinger ubb $(id -u) false false")
        for account in [vms, agent]:
            denied(account, f"{logind} SetUserLinger ubb $(id -u) true false", "Access denied")
            machine.fail(f"test -e /var/lib/systemd/linger/{account}")
        # The system bus (modules/model-proxy.nix): the service that looks names up answers it nothing, as it answers
        # an agent nothing. The control: bob is answered.
        resolved = "busctl get-property org.freedesktop.resolve1 /org/freedesktop/resolve1 org.freedesktop.resolve1.Manager LLMNRHostname"
        status, out = as_account("bob", resolved)
        assert status == 0, f"the control: {out}"
        for account in [vms, agent]:
            status, out = as_account(account, resolved)
            assert status != 0 and any(w in out.lower() for w in ["denied", "rejected", "not permitted"]), f"{account}: {status}: {out}"

    with subtest("the way back fenced: what the person's own programs run from the folder is read-only to the VM"):
        said = machine.succeed(f"cat {state}/fence")
        for line in ["hook: refused", "config: refused", "envrc: refused", "hooks: not removed", "claude: refused", "mcp: refused", "vscode: refused", "git: written", "git: not moved", "claude: not moved", "repository: made", "plain: written"]:
            assert line in said, said
        mounts = machine.succeed("findmnt -R -n -l -o TARGET,OPTIONS /run/torq-project/alice/web/folder")
        for rel in [".git/config", ".git/hooks", ".envrc", ".vscode", ".idea", ".claude/settings.json", ".claude/settings.local.json", ".mcp.json"]:
            assert any(l.split()[0].endswith(rel) and "ro," in l for l in mounts.splitlines()), mounts
        assert machine.succeed("cat '/home/alice/My Code/web/.envrc'").strip() == "export X=1"
        machine.succeed("test ! -e '/home/alice/My Code/web/.git/hooks/pre-commit'")
        # The fence is the VM's alone: nothing is mounted in alice's own folder, and she writes her own settings there.
        info = machine.succeed("cat /proc/self/mountinfo")
        assert not any(l.split()[4].startswith("/home/alice/My\\040Code/web") for l in info.splitlines()), info
        # Each mount of the VM's folder its own (no peer group): nothing mounted in one is mounted anywhere else.
        assert not any(l.split()[4].startswith("/run/torq-project/alice/web/folder") and "shared:" in l for l in info.splitlines()), info
        machine.succeed("su - alice -c \"echo '# hers' >> '/home/alice/My Code/web/.git/config'\"")
        # What was made is alice's own, and says nothing.
        web = "/home/alice/My Code/web"
        made = machine.succeed(f"cd '{web}' && stat -c '%U %n' .vscode .idea .claude .claude/settings.json .claude/settings.local.json .mcp.json")
        assert all(l.startswith("alice ") for l in made.splitlines()), made
        assert machine.succeed(f"cat '{web}/.claude/settings.json'").strip() == "{}"
        # The repository the VM made is refused by alice's own git, and its hook never runs.
        status, out = machine.execute(f"su - alice -c \"cd '{web}/sub' && git -c user.name=a -c user.email=a@b commit --allow-empty -m x\" 2>&1")
        assert status != 0 and "dubious ownership" in out, out
        machine.succeed("test ! -e /home/alice/hook-ran")
    with subtest("nothing of any home is seen from the unit, and the bound folder is root's outside it"):
        seen = machine.succeed(f"cat {state}/home")
        assert "alice" not in seen.splitlines()[0:1] and ".ssh" not in seen and "My Code" not in seen, seen
        assert machine.succeed("stat -c %U:%a /run/torq-project/alice").strip() == "root:700"
        for account in [agent, vms]:
            denied(account, "ls /run/torq-project/alice")
        assert "/run/torq-project/alice/web/folder" in machine.succeed("findmnt -n -o TARGET,OPTIONS /run/torq-project/alice/web/folder")
        assert "nosuid" in machine.succeed("findmnt -n -o OPTIONS /run/torq-project/alice/web/folder")

    with subtest("the VM's own folder and disk, made by the launcher, as the projects' account, in its own place"):
        assert machine.succeed(f"stat -c %U:%a {state} {state}/var.img").split() == [f"{vms}:700", f"{vms}:600"]
        assert "torq-var" in machine.succeed(f"${pkgs.e2fsprogs}/bin/dumpe2fs -h {state}/var.img 2>/dev/null | grep 'volume name'")

    with subtest("stopped: the bind undone, its place removed, what was made for the VM taken away"):
        # alice, while it ran, put a file of her own in one of the folders made: that one is hers now, and kept.
        machine.succeed("su - alice -c \"echo '{}' > '/home/alice/My Code/web/.idea/misc.xml'\"")
        machine.succeed("su - alice -c \"systemctl stop torq-project-alice@web.service\"")
        # (Root's part stops once the VM's unit no longer needs it.)
        machine.wait_until_fails("findmnt /run/torq-project/alice/web/folder", timeout=30)
        machine.wait_until_fails("test -e /run/torq-project/alice/web", timeout=30)
        machine.fail("test -e /run/torq-session/alice/web")
        machine.succeed("test -e \"/home/alice/My Code/web/main.rs\"")
        left = machine.succeed("ls -A '/home/alice/My Code/web'").split()
        assert sorted(left) == [".envrc", ".git", ".idea", "main.rs", "plain", "sub"], left
        assert sorted(machine.succeed("ls -A '/home/alice/My Code/web/.git'").split()) == ["HEAD", "config", "hooks"], "the person's own .git, kept"
        assert machine.succeed("cat '/home/alice/My Code/web/.envrc'").strip() == "export X=1"

    with subtest("a folder that is no repository: an empty .git, fenced whole while the VM runs, then taken away"):
        fresh = "/var/lib/torq-project-alice/fresh"
        machine.succeed("su - alice -c 'mkdir ~/fresh && echo code > ~/fresh/main.rs'")
        machine.execute("su - alice -c 'timeout 90 torq ai opencode fresh' < /dev/null 2>&1")
        machine.wait_until_succeeds(f"test -s {fresh}/fence", timeout=120)
        said = machine.succeed(f"cat {fresh}/fence")
        for line in ["git: refused", "git: not moved", "claude: refused", "claude: not moved", "plain: written"]:
            assert line in said, said
        mounts = machine.succeed("findmnt -R -n -l -o TARGET,OPTIONS /run/torq-project/alice/fresh/folder")
        assert any(l.split()[0].endswith("/fresh/folder/.git") and "ro," in l for l in mounts.splitlines()), mounts
        assert not any("/.git/" in l.split()[0] for l in mounts.splitlines()), mounts
        assert machine.succeed("ls -A /home/alice/fresh/.git").strip() == ""
        machine.succeed("su - alice -c \"systemctl stop torq-project-alice@fresh.service\"")
        machine.wait_until_fails("test -e /run/torq-project/alice/fresh", timeout=30)
        left = sorted(machine.succeed("ls -A /home/alice/fresh").split())
        assert left == ["main.rs", "plain", "sub"], left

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

    with subtest("a link swapped in while the project starts: nothing of the system's is bound over (the review of 2026-12-20)"):
        # alice swaps her .envrc and a link to a file of root's, over and over, while root binds the fence. What is
        # bound is what was checked, by its descriptor, so root's file is never covered; with mount(8), which looks
        # the names up again and follows links, alice's .envrc was bound over it.
        machine.succeed("echo root > /etc/torq-race && chmod 644 /etc/torq-race")
        machine.succeed("su - alice -c 'mkdir -p ~/race/.git && echo mine > ~/race/.envrc && ln -s /etc/torq-race ~/race/.swap'")
        machine.succeed("su - alice -c 'sh -c \"while :; do ${pkgs.coreutils}/bin/mv --exchange ~/race/.envrc ~/race/.swap; done\" >/dev/null 2>&1 & echo $! > /tmp/race.pid'")
        started = 0
        for _ in range(40):
            status, _ = machine.execute("systemctl start torq-project-prepare-alice@race.service")
            started += status == 0
            machine.execute("systemctl stop torq-project-prepare-alice@race.service")
        machine.succeed("kill $(cat /tmp/race.pid)")
        machine.fail("findmnt /etc/torq-race")
        assert machine.succeed("cat /etc/torq-race").strip() == "root"
        assert started > 0, "no start got past the swaps"
  '';
}
