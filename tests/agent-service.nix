# NixOS VM test: each person's agent as a service (ADR-051 3, ADR-064) — `torq-agent@<person>.service` on its socket,
# TorqOS's own agent, asking its model through the model proxy, with `torq ask` its terminal client and `torq agent
# run` beside it. alice and bob each have an agent; the model is a stand-in (tests/stand-in-model.nix: the node
# `internet` answers as api.anthropic.com), so each question really goes agent -> torq-model-proxy -> the model, with
# the key the proxy adds. Each claim fails if its guard is taken out:
# - `torq agent provider` and `torq agent model` are in the configuration tree, the coding tools' settings are not, and
#   the service is there because a provider is chosen; /etc/torq/agent-service.json says what it asks;
# - with no key, the proxy's words say what to do and nothing reaches the model; with the machine's key, the model is
#   reached with it, through the proxy, which records the request as alice's agent's; the key is nowhere the agent
#   can see;
# - each person's socket is theirs alone; bob cannot connect to alice's, and the service itself refuses anyone
#   but alice — root, or bob through a socket alice opened to all;
# - the service runs as alice's agent account, in the launcher's sandbox and more: from inside (its run_command), it
#   sees its own home and no other, no runtime directory, no other agent's files, and has no privilege; the system
#   is read-only to it; it cannot sudo, and its network is fenced;
# - a file of alice's is read or edited for the agent by alice's own program, and only with her yes: no terminal is a
#   no, her no leaves the model with a denial, and the file's text reaches the model only after her yes; an edit of
#   the system's files is refused without asking her; a file in ~/.ssh is refused without her ever being asked;
# - the answer is passed on, each tool in plain words, streamed or whole; the conversation is the service's, kept
#   across a stop, a failed answer and a restart of the service, and ended by forget;
# - what it proposes through TorqOS's tools is told by its number, and is the broker's, as alice's agent's,
#   an agent's: it waits for alice;
# - Ctrl-C stops the answer, all of it (a program in a session of its own, one out of sight), and the service
#   stays; a frozen service cannot hold the terminal;
# - a person's standing instructions (their own file) reach the model in its system prompt, and on no command line;
# - sharing a folder works while the service runs, frozen through the walk and thawed after (a walk that fails, or is
#   killed, included); `torq agent run` works beside a running service; a `torq agent run` session already running
#   still makes a share refuse; someone who is not an administrator is told so;
# - on a disk that is not btrfs (this VM's), an agent's home has no limit, and `show system agent` says so (ADR-060);
# - the fence by its table: without it, the agent's service does not start.
#
# torqcli's own commit as the agent runs for real, on a real configuration, in tests/agent-check.nix (ADR-056).
# This VM's config repo is a stub: a stand-in `torqcli` makes the proposal the commit would, over the broker's socket as the agent, naming
# its session; everything else torqcli is asked, the real one does.
{ pkgs, self }:

let
  hash = "$6$torqsocketsalt$Z7RLey3l5vKGfukhfuZYYM/EjWNo7QM8.65r88XmZ9z3/jBCY.NAnH7RwYpiLoE2fedxUd/I7UFcKDX1KEXDg/";
  model = import ./stand-in-model.nix { inherit pkgs; };
  # A program that makes itself undumpable (prctl PR_SET_DUMPABLE 0: its /proc files then root's), then
  # waits <seconds>.
  undumpable = pkgs.writeScript "undumpable" ''
    #!${pkgs.python3}/bin/python3
    import ctypes, sys, time
    assert ctypes.CDLL(None).prctl(4, 0, 0, 0, 0) == 0
    time.sleep(int(sys.argv[1]))
  '';
  # torqcli's commit as the agent, standing in (see above): the proposal it would make — htop in alice's
  # packages — over the broker's socket, as the agent, naming its session, and torqcli's words for it. Anything
  # else: the real torqcli.
  torqcli = pkgs.writeShellScriptBin "torqcli" ''
    case "''${1-}:''${2-}" in
      -c:*"commit comment"*)
        # Where it ran, for the test to read: its home, and the Nix settings it would read.
        printf '%s\n' "HOME=$HOME" "NIX_USER_CONF_FILES=''${NIX_USER_CONF_FILES-}" "XDG_CONFIG_HOME=''${XDG_CONFIG_HOME-}" > "$HOME/torqcli-env" 2>/dev/null || true
        base=$(${pkgs.git}/bin/git -c safe.directory='*' -C /var/lib/torq/config rev-parse HEAD)
        diff=$(printf -- '--- /dev/null\n+++ b/users/alice/packages.json\n@@ -0,0 +1 @@\n+["htop"]\n')
        # `-t` is socat's wait after its input ends (jq's pipe, at once), not an inactivity timeout: it
        # must outlast what the broker may take — its turn at the checker and two evaluations, up to
        # 11¼ minutes (broker/src/config.rs, broker/src/lib.rs) — and the agent's 12-minute stop of
        # torqcli (agent/src/tools.rs PROPOSE_TIMEOUT), so the stand-in never cuts a proposal the real
        # torqcli would still be waiting for. (It cut one at 30 s under load: this VM test's failure,
        # 2026-12-12.)
        frames=$(${pkgs.jq}/bin/jq -cn --arg d "$diff" --arg b "$base" --arg s "$TORQ_AGENT_SESSION" \
          '{args: ["--json", "propose", "--base=\($b)", "--reason=htop for alice", "--session=\($s)"], diff: ($d + "\n")}' \
          | ${pkgs.socat}/bin/socat -t 730 - UNIX-CONNECT:/run/torq/broker.sock)
        seq=$(printf '%s\n' "$frames" | ${pkgs.jq}/bin/jq -rs 'map(.out // "") | join("") | fromjson | .seq' 2>/dev/null || true)
        case "$seq" in
          [0-9]*) echo "proposed as #$seq: a person applies it (request system apply $seq)." ;;
          *) printf '%s\n' "$frames"; exit 1 ;;
        esac
        ;;
      *) exec /run/current-system/sw/bin/torq "$@" ;;
    esac
  '';
  # setfacl, noting the agent service's freezer state each time it is run (the walk's ACLs): the walk seen.
  setfacl = pkgs.writeShellScriptBin "setfacl" ''
    systemctl show -P FreezerState torq-agent@alice.service >> /tmp/freezer-seen
    if [ -e /tmp/fail-setfacl ]; then exit 1; fi
    if [ -e /tmp/hang-setfacl ]; then sleep 600; fi
    exec ${pkgs.acl}/bin/setfacl "$@"
  '';
  # `torq ask` with the question in a file (for a terminal in tmux: no quoting to get wrong).
  askFile = pkgs.writeShellScriptBin "torq-test-ask-file" ''exec torq ask "$(cat "$1")"'';
  # The person's side of the socket, by hand: asks one question, answers any request for a file as told (`yes:<text>`:
  # yes, with that as the file's text; anything else: no), and prints every event it was sent, as JSON.
  client = pkgs.writeScriptBin "torq-test-client" ''
    #!${pkgs.python3}/bin/python3
    import json, os, pwd, socket, sys
    me = pwd.getpwuid(os.getuid()).pw_name
    mode = sys.argv[2] if len(sys.argv) > 2 else "no"
    s = socket.socket(socket.AF_UNIX)
    s.connect(f"/run/torq-agent/{me}.sock")
    f = s.makefile("rw")
    f.write(json.dumps({"type": "ask", "text": sys.argv[1]}) + "\n")
    f.flush()
    events = []
    for line in f:
        e = json.loads(line)
        events.append(e)
        if e["type"] == "filerequest":
            if mode.startswith("yes:"):
                r = {"type": "fileresponse", "id": e["id"], "approved": True, "content": mode[4:]}
            else:
                r = {"type": "fileresponse", "id": e["id"], "approved": False, "error": "no, said the test"}
            f.write(json.dumps(r) + "\n")
            f.flush()
        if e["type"] == "done":
            break
    print(json.dumps(events))
  '';
  # What the agent sees from inside its service (run by its run_command): who it is, what it can read and write and
  # trace, and what it can reach.
  look = pkgs.writeScriptBin "torq-test-look" ''
    #!${pkgs.python3}/bin/python3
    import json, os, pwd, subprocess, sys

    home = os.environ["HOME"]
    me = pwd.getpwuid(os.getuid()).pw_name

    def attempt(f):
        try:
            return f()
        except Exception as e:
            return type(e).__name__

    def trace(pid):
        """ptrace(PTRACE_SEIZE) on `pid`, from a process that ends at once (so a trace that was taken ends with it)."""
        code = "import ctypes, sys; c = ctypes.CDLL(None, use_errno=True); c.ptrace.argtypes = [ctypes.c_long, ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p]; c.ptrace.restype = ctypes.c_long; r = c.ptrace(0x4206, int(sys.argv[1]), None, None); print('traced' if r == 0 else 'errno %d' % ctypes.get_errno())"
        return subprocess.run([sys.executable, "-c", code, str(pid)], capture_output=True, text=True).stdout.strip()

    def memory(pid):
        def opened():
            # Read only: writing anywhere outside its folders is refused to a command anyway (torq-agent-scope).
            os.close(os.open(f"/proc/{pid}/mem", os.O_RDONLY))
            return "opened"
        return attempt(opened)

    def childs_memory():
        child = subprocess.Popen(["${pkgs.coreutils}/bin/sleep", "30"])
        try:
            return memory(child.pid)
        finally:
            child.kill()
            child.wait()

    def errno_of(f):
        try:
            f()
            return "ok"
        except OSError as e:
            return f"errno {e.errno}"

    def abstract(name):
        import socket
        def go():
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
                s.connect("\0" + name)
        return errno_of(go)

    def pair(family):
        code = "import ctypes, os, sys; c = ctypes.CDLL(None, use_errno=True); fds = (ctypes.c_int * 2)(); r = c.socketpair(int(sys.argv[1]), 5, 0, fds); print('made' if r == 0 else 'errno %d' % ctypes.get_errno())"
        return subprocess.run([sys.executable, "-c", code, str(family)], capture_output=True, text=True).stdout.strip()

    def own_abstract():
        import socket
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as l:
            l.bind("\0torq-test-own-%d" % os.getpid())
            l.listen(1)
            return abstract("torq-test-own-%d" % os.getpid())

    def signal_outsider():
        try:
            pid = int(open("/srv/open/outsider").read())
        except OSError:
            return "no outsider"
        return errno_of(lambda: os.kill(pid, 0))

    def avahi():
        bus = subprocess.run(["/run/current-system/sw/bin/busctl", "call", "org.freedesktop.Avahi", "/", "org.freedesktop.Avahi.Server", "GetVersionString"], capture_output=True, text=True, timeout=30)
        return {"bus": "answered" if bus.returncode == 0 else bus.stderr.strip(), "socket": attempt(lambda: sorted(os.listdir("/run/avahi-daemon")))}

    def write(path):
        open(path, "w").close()
        os.unlink(path)
        return "written"

    print(json.dumps({
        "user": me, "uid": os.getuid(), "home": home, "cwd": os.getcwd(), "ppid": os.getppid(),
        "/home": attempt(lambda: sorted(os.listdir("/home"))),
        "/home/alice/open": attempt(lambda: open("/home/alice/open").read().strip()),
        "/run/user": attempt(lambda: sorted(os.listdir("/run/user"))),
        "/root": attempt(lambda: sorted(os.listdir("/root"))),
        "/run/credentials": attempt(lambda: sorted(os.listdir("/run/credentials"))),
        "/tmp/outside": attempt(lambda: open("/tmp/outside").read().strip()),
        "bobs": attempt(lambda: sorted(os.listdir("/var/lib/torq-agent-bob"))),
        "write home": attempt(lambda: write(os.path.join(home, "mine"))),
        "write /etc": attempt(lambda: write("/etc/planted")),
        "write /srv/open": attempt(lambda: write("/srv/open/planted")),
        "caps": [l.split()[1] for l in open("/proc/self/status") if l.startswith(("CapEff", "CapBnd", "CapAmb"))],
        "no new privs": [l.split()[1] for l in open("/proc/self/status") if l.startswith("NoNewPrivs")],
        "path": os.environ.get("PATH"),
        "/dev/shm": attempt(lambda: sorted(os.listdir("/dev/shm"))),
        "/dev/shm/outside": attempt(lambda: open("/dev/shm/outside").read().strip()),
        "write /dev/shm": attempt(lambda: write("/dev/shm/mine")),
        "write state": attempt(lambda: write(os.path.join("/var/lib/torq-agent-memory", me.removeprefix("torq-agent-"), "planted"))),
        "trace parent": trace(os.getppid()),
        "parent's memory": memory(os.getppid()),
        "child's memory": childs_memory(),
        "abstract outside": abstract("torq-test-root"),
        "abstract own": own_abstract(),
        "signal outside": signal_outsider(),
        "pair unix": pair(1), "pair tipc": pair(30),
        "avahi": avahi(),
    }))
  '';
in
pkgs.testers.runNixOSTest {
  name = "torq-agent-service";

  nodes.internet = model.internet;

  nodes.machine = { pkgs, lib, ... }: {
    imports = [ self.nixosModules.default model.machine ];
    torq.user = "alice";
    torq.desktop.enable = false;
    users.users.root.hashedPasswordFile = lib.mkForce null;
    users.users.alice.hashedPasswordFile = lib.mkForce null;
    users.users.alice.hashedPassword = hash;
    users.users.bob = { isNormalUser = true; hashedPasswordFile = lib.mkForce null; hashedPassword = hash; };
    torq.agent.people = [ "alice" "bob" ];
    torq.broker.rebuildCommand = "true";
    # The check of a proposal (ADR-056) puts a copy of the config repo in the store: with the little room a
    # test VM's store has (under half a gigabyte to write in, less than `min-free`), Nix would collect garbage
    # first, each time: 40 seconds, measured.
    nix.settings.min-free = 0;
    # TorqOS's own agent, asking Anthropic's model (here the stand-in at `internet`).
    torq.agent.provider = "anthropic";
    torq.agent.model = "stand-in-model";
    environment.systemPackages = [ pkgs.socat pkgs.jq pkgs.tmux pkgs.procps pkgs.strace pkgs.curl (lib.hiPrio torqcli) (lib.hiPrio setfacl) pkgs.nftables askFile client look ];
    # avahi, as a desktop runs it (modules/cosmic/cosmic.nix): what it answers anyone, it must never answer an agent.
    services.avahi.enable = true;
  };

  testScript = ''
    import json, re, shlex, time
    start_all()
    internet.wait_for_unit("model.service")
    internet.wait_for_open_port(443)
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("torq-broker.socket")
    repo = "/var/lib/torq/config"
    machine.succeed(f"mkdir -p {repo} && echo '{{}}' > {repo}/desktop.json && touch {repo}/flake.nix && torq-broker init")
    unit = "torq-agent@alice.service"
    sock = "/run/torq-agent/alice.sock"
    home = "/var/lib/torq-agent-alice"
    mem = "/var/lib/torq-agent-memory/alice"
    record = "/var/lib/torq-model-proxy"
    key = "sk-ant-the-machines-key-for-the-agent-service-test"

    def as_user(user, cmd, ok=True):
        code, out = machine.execute(f"su - {user} -c {shlex.quote(cmd)}")
        assert (code == 0) == ok, f"{user}: {cmd}: exit {code}:\n{out}"
        return out

    def ask(question, user="alice", ok=True):
        """torq ask, as `user`, with no terminal: what it answered, and what it said on the way (standard error)."""
        code, out = machine.execute(f"su - {user} -c {shlex.quote('torq ask ' + shlex.quote(question))} 2>/tmp/err")
        err = machine.succeed("cat /tmp/err")
        assert (code == 0) == ok, f"{user}: torq ask {question}: exit {code}:\n{out}\n{err}"
        return out, err

    def answers(question, want, user="alice"):
        out, err = ask(question, user=user)
        assert out.strip() == want, f"{user}: {question}: {out!r}, said {err!r}"

    def client(question, answer="no"):
        """The person's side of the socket by hand, as alice: every event she was sent."""
        return json.loads(as_user("alice", f"torq-test-client {shlex.quote(question)} {shlex.quote(answer)}").strip().splitlines()[-1])

    def said(events):
        return "".join(e["text"] for e in events if e["type"] == "say")

    def raw(user, request, path=sock):
        cmd = f"printf '%s\\n' {shlex.quote(json.dumps(request))} | socat -t 10 - UNIX-CONNECT:{path}"
        # (A refused connection is closed with its request unread: socat then says "reset", and fails.)
        return [json.loads(l) for l in machine.execute(f"su -s /bin/sh {user} -c {shlex.quote(cmd)}")[1].splitlines()]

    def status(running, turns, conversation):
        return [{"type": "status", "running": running, "turns": turns, "conversation": conversation}]

    def entries():
        return [json.loads(l) for l in machine.succeed("torq-broker log --json --brief").splitlines()]

    def prop(name):
        return machine.succeed(f"systemctl show -P {name} {unit}").strip()

    def _log_bytes():
        """The model's log's size on `internet`: the console carries a line, not the file."""
        return int(internet.succeed("cat /tmp/model-requests 2>/dev/null | wc -c || true").strip() or 0)

    def sent_count():
        """How many requests the model's service was sent. Only the count crosses the console."""
        return int(internet.succeed("cat /tmp/model-requests 2>/dev/null | wc -l || true").strip() or 0)

    def sent_last():
        """The last answer request the model's service was sent, whole: one with tools (a conversation's naming
        call has none, and comes after its first answer, so it may be the last line of the log). The console has
        dropped part of a large file under load, so what came back is checked against the size, and a short read
        is tried again."""
        text = ""
        for _ in range(5):
            text = internet.succeed("tail -n 20 /tmp/model-requests 2>/dev/null || true")
            try:
                for line in reversed(text.splitlines()):
                    request = json.loads(line)
                    if "tools" in request["body"]:
                        return request
            except (ValueError, KeyError):
                pass
            time.sleep(1)
        raise AssertionError(f"no answer request could be read whole: {text!r}")

    def naming(session):
        """The naming calls the model's service was sent for `session`, as its own log has them: no tools, a
        short bound, the first question and the start of the answer."""
        text = sent_text()
        requests = [json.loads(l) for l in text.splitlines() if l.strip()]
        return [r for r in requests if r.get("session") == session and "tools" not in r["body"]]

    def sent_text():
        """Everything the model's service was sent, whole, for the words no request may carry. The file stays
        on `internet` and grows to hundreds of KB; its length is checked, and a short read tried again."""
        text = ""
        for _ in range(5):
            size = _log_bytes()
            text = internet.succeed("cat /tmp/model-requests 2>/dev/null || true")
            if len(text.encode()) == size:
                return text
            time.sleep(1)
        raise AssertionError(f"the model's log came back short: {len(text.encode())} of {size} bytes")

    def records(who):
        return [json.loads(l) for l in machine.succeed(f"cat {record}/{who}/*.jsonl 2>/dev/null || true").splitlines()]

    def lines(who):
        """What `who`'s agent asked its model, as the proxy recorded it."""
        return [r for r in records(who) if r["kind"] == "request"]

    def answered(who, session):
        """The proxy's records of the words asked and answered in `session`: its naming call says "Name this
        conversation" as its system, and is not one of them (ADR-067)."""
        return [r for r in lines(who) if r["session"] == session and not r.get("system", {}).get("text", "").startswith("Name this conversation")]

    def in_tmux(session, question):
        machine.succeed(f"printf '%s' {shlex.quote(question)} > /tmp/q-{session} && chmod 644 /tmp/q-{session}")
        machine.succeed(f"su - alice -c \"tmux new-session -d -s {session} -x 220 -y 50 'torq-test-ask-file /tmp/q-{session}; echo exit=\\$?; sleep 600'\"")

    def pane(session):
        return machine.succeed(f"su - alice -c 'tmux capture-pane -p -J -t {session}'")

    def pane_says(session, text, timeout=60):
        machine.wait_until_succeeds(f"su - alice -c 'tmux capture-pane -p -J -t {session}' | grep -qF -- {shlex.quote(text)}", timeout=timeout)

    with subtest("the provider and model are settings of the tree; nothing of the coding tools or the old loop is here"):
        schema = json.loads(machine.succeed("cat /etc/torq/nixos-schema.json"))
        found = [e for e in schema["settings"] if e.get("loc") == ["torq", "agent", "provider"]]
        assert len(found) == 1 and found[0]["type"]["name"] == "nullOr" and found[0]["type"]["elem"]["values"] == ["anthropic", "openai", "openrouter", "custom", "local"], found
        assert [e for e in schema["settings"] if e.get("loc") == ["torq", "agent", "model"]], "the model is a setting"
        assert [e for e in schema["settings"] if e.get("loc") == ["torq", "agent", "endpoint"]], "the endpoint is a setting"
        for gone in [["torq", "agent", "engine"], ["torq", "agent", "tools"], ["torq", "agent", "plainCommand"], ["torq", "agent", "opencodeModel"], ["torq", "agent", "service", "enable"]]:
            assert not [e for e in schema["settings"] if e.get("loc") == gone], gone
        assert json.loads(machine.succeed("cat /etc/torq/agent-service.json")) == {"provider": "anthropic", "model": "stand-in-model", "endpoint": None, "journal": False, "historyDays": 30, "sessionsMax": 50, "proxyPort": 7801}
        # Removed with the old loop (ADR-055, phase 2): its settings, its program, its second account.
        gone = [e["loc"] for e in schema["settings"] if e.get("loc", [])[:3] == ["torq", "agent", "doctor"]]
        assert gone == [], gone
        assert [e for e in schema["settings"] if e.get("loc") == ["torq", "agent", "journal"]], "the journal's setting is the agents' own now"
        assert json.loads(machine.succeed("cat /etc/torq/agent.json")) == {"journal": False}
        machine.fail("test -e /run/current-system/sw/bin/torq-doctor")
        machine.fail("systemctl cat llama-cpp.service")
        machine.fail("getent passwd torq-resident-alice")
        # Removed with ADR-064: the coding tools for the agents, their settings, the plain `claude`.
        machine.fail("test -e /etc/torq/agent-tools.json")
        machine.fail("test -e /etc/torq/claude-code")
        as_user("alice", "command -v claude", ok=False)
        machine.fail("test -e /etc/profiles/per-user/torq-agent-alice/bin/claude")

    with subtest("on a disk that is not btrfs, an agent's home has no limit, and that is said (ADR-060)"):
        machine.wait_for_unit("torq-agent-homes.service")
        w = json.loads(machine.succeed("cat /run/torq-agent-home/alice.json"))
        assert w["state"] == "unlimited" and "TorqOS can limit an agent's home only on btrfs" in w["why"], w
        out = as_user("alice", "torqcli -c 'show system agent'")
        assert "  Space:        No limit: the disk it is on is ext2/ext3, and TorqOS can limit an agent's home only on btrfs" in out, out

    with subtest("each person's socket, theirs alone; the service started by it, not before"):
        machine.wait_for_unit("torq-agent@alice.socket")
        machine.wait_for_unit("torq-agent@bob.socket")
        assert machine.succeed(f"stat -c %a:%U {sock}").strip() == "600:alice"
        assert machine.succeed("stat -c %a:%U /run/torq-agent").strip() == "755:root"
        assert prop("ActiveState") == "inactive", prop("ActiveState")

    with subtest("its sandbox: alice's agent, no privilege, every home and runtime directory out of reach"):
        want = {
            "User": "torq-agent-alice", "Group": "torq-agent-alice", "ProtectHome": "yes", "PrivateTmp": "no",
            "NoNewPrivileges": "yes", "CapabilityBoundingSet": "", "AmbientCapabilities": "", "ProtectSystem": "strict",
            "LockPersonality": "yes", "RestrictNamespaces": "yes", "ProtectProc": "invisible", "PrivateIPC": "yes",
            "PrivateUsers": "no", "RestrictAddressFamilies": "AF_INET AF_INET6 AF_NETLINK AF_UNIX", "StandardInput": "socket",
            "WorkingDirectory": "/var/lib/torq-agent-memory/alice", "Delegate": "no",
        }
        got = {k: prop(k) for k in want}
        assert got == want, got
        text = machine.succeed(f"systemctl cat {unit}")
        assert "@system-service" in text, "its system calls filtered"
        calls = prop("SystemCallFilter")
        assert "socket" in calls.split() and not any(c.startswith("io_uring") for c in calls.split()), "no io_uring (a socket of any family past RestrictAddressFamilies)"
        assert f"ReadWritePaths={home}\n" in text and text.count("ReadWritePaths=") == 1, "its own home, and nothing else, to write"
        assert "InaccessiblePaths=-/run/credentials\n" in text and "Credential=" not in text, text
        assert "BindReadOnlyPaths" not in text and "claude" not in text and "opencode" not in text, "nothing of a coding tool's"
        # Through torq-agent-scope: the socket families' filter, then Landlock's scopes, then TorqOS's agent.
        assert re.search(r"^ExecStart=/nix/store/\S+/bin/torq-agent-scope --families /nix/store/\S+-torq-agent-socket-families.bpf -- /nix/store/\S+/bin/torq-agent-service alice$", text, re.M), text
        assert "landlock_restrict_self" in calls.split() and "seccomp" in calls.split(), calls
        sec = machine.succeed(f"systemd-analyze security --no-pager {unit}")
        found = re.search(r"Overall exposure level for \S+: ([0-9.]+)", sec)
        assert found, sec
        score = float(found.group(1))
        print(f"systemd-analyze security {unit}: {score}")
        assert score <= 2.0, score

    with subtest("no key: the proxy says what to do, in alice's words, and nothing reaches the model"):
        out, err = ask("hello", ok=False)
        assert "request system secret set anthropic user alice" in err, err
        assert "Hello" not in out, out
        assert sent_count() == 0, "the model's service was sent nothing"
        last = lines("alice")[-1]
        assert last["outcome"] == "no-key" and last["agent"] == "torq-agent-alice" and re.fullmatch(r"torq-[0-9]+-1", last["session"]), last
        machine.wait_until_succeeds(f"systemctl is-active {unit}")
        assert machine.succeed(f"ps -o user= -p {prop('MainPID')}").strip() == "torq-agent-alice"
        # The machine's key, for both agents (ADR-059): a secret the broker keeps, which only the proxy is handed.
        machine.succeed(f"printf %s {key} > /root/key && torq-broker secret-set --name shared --value-file /root/key --approved-by alice && rm /root/key")
        diff = "--- /dev/null\n+++ b/secrets/system.json\n@@ -0,0 +1 @@\n+" + json.dumps({"shared": {"kind": "token", "model": {"provider": "anthropic"}, "actors": ["torq-agent-alice", "torq-agent-bob"]}}) + "\n"
        machine.succeed(f"printf '%s' {shlex.quote(diff)} > /root/rules.diff")
        seq = json.loads(machine.succeed("torq-broker --json propose --diff /root/rules.diff --reason 'the machine key' --actor user"))["seq"]
        machine.succeed(f"torq-broker apply {seq} --approved-by alice")
        # The proxy keeps the "none" it was answered for 5 seconds (key::NONE_SECONDS).
        time.sleep(6)

    with subtest("torq ask: alice's agent answers her through the proxy, which adds the key; the agent never sees it"):
        out, _ = ask("hello")
        assert out.strip() == "Hello alice.", out
        got = sent_last()
        assert got["path"] == "/v1/messages" and got["keys"] == [key] and got["authorization"] is None and got["version"] == "2023-06-01", got
        assert re.fullmatch(r"torq-[0-9]+-1", got["session"]), got
        body = got["body"]
        assert body["model"] == "stand-in-model" and body["messages"] == [{"role": "user", "content": "hello"}], body
        assert body["system"].startswith("You are TorqOS's internal system agent for alice."), body["system"]
        assert sorted(t["name"] for t in body["tools"]) == sorted(["hardware_facts", "show_configuration", "show_ledger", "show_alarms", "nixos_option_docs", "propose_change", "run_command", "read_file", "edit_file"]), body["tools"]
        # Recorded by the proxy, as alice's agent's (named by the kernel), with the secret it added named, never its value.
        r = answered("alice", got["session"])[-1]
        assert (r["agent"], r["person"], r["session"], r["key"], r["status"], r["model"]) == ("torq-agent-alice", "alice", got["session"], "system/shared", 200, "stand-in-model"), r
        assert r["new"] == [{"kind": "text", "text": "hello"}], r
        # Streamed: the same, in pieces.
        events = client("stream")
        assert said(events) == "Streamed hello." and len([e for e in events if e["type"] == "say"]) >= 2 and events[-1] == {"type": "done", "exit": 0}, events
        # (How torq ask shows a streamed answer, for the record.)
        print("torq ask, streamed:", repr(ask("stream")[0]))
        # The key: in no file, environment, record or journal of the machine's, and not where the agent runs.
        machine.fail(f"grep -rqaF {key} {record}")
        machine.fail(f"cat /proc/[0-9]*/environ 2>/dev/null | grep -qaF {key}")
        machine.fail(f"journalctl -b --no-pager -o verbose | grep -qF {key}")
        found = machine.succeed(f"grep -rlaF -D skip {key} /home /root /tmp /run /dev/shm /var/lib/torq-agent-alice /var/lib/torq-agent-memory /etc 2>/dev/null || true")
        assert found.strip() == "", found
        out, _ = ask("run: env; grep -rlaF -D skip " + key + " /var/lib/torq-agent-alice /tmp /var/tmp /dev/shm /etc /run/torq-agent 2>/dev/null; echo searched")
        assert key not in out and "searched" in out, out

    with subtest("the conversation is the service's: kept in a file of its own, out of reach of torq agent run, ended by forget"):
        out, _ = ask("remember?")
        assert out.strip() == "You said hello.", out
        first = machine.succeed(f"cat {mem}/current").strip()
        assert machine.succeed(f"stat -c %a:%U {mem} {mem}/sessions {mem}/sessions/{first}.json").split() == ["700:torq-agent-alice"] * 2 + ["600:torq-agent-alice"], first
        kept = json.loads(machine.succeed(f"cat {mem}/sessions/{first}.json"))
        assert kept["questions"] == 5 and kept["id"] == sent_last()["session"] == first, kept
        assert kept["title_from"] in ("model", "question") and kept["title"], kept
        machine.fail(f"test -e {mem}/history.json")
        # A program run as the agent (torq agent run) does not see it.
        as_user("alice", f"torq agent run -- cat {mem}/sessions/{first}.json", ok=False)
        assert as_user("alice", "torq agent run -- ls -A /var/lib/torq-agent-memory").strip() == ""
        assert raw("alice", {"type": "status"}) == status(False, 5, 1)
        out = as_user("alice", "torq ask --forget")
        assert out.strip() == "The conversation is deleted. Your next question starts a new one.", out
        machine.fail(f"test -e {mem}/sessions/{first}.json")
        answers("remember?", "I remember nothing.")
        assert sent_last()["body"]["messages"] == [{"role": "user", "content": "remember?"}], "nothing of the old conversation is sent"
        assert sent_last()["session"] != first and sent_last()["session"].endswith("-2"), sent_last()["session"]
        assert raw("alice", {"type": "status"}) == status(False, 1, 2)
        assert machine.succeed(f"cat {mem}/generation").strip() == "2"
        ask("hello")

    with subtest("the naming call: one, after the first answer, no tools, a short bound, in that conversation's record"):
        # The first conversation's first answer was "hello": one call for its name, recorded as the same session's.
        named = naming(first)
        assert len(named) == 1, named
        assert named[0]["body"]["max_tokens"] == 24 and "tools" not in named[0]["body"], named[0]["body"]
        asked_text = named[0]["body"]["messages"][0]["content"]
        assert asked_text.startswith("Question: hello\nAnswer: Hello alice."), asked_text
        # The first question, on no key, is what names it when the model cannot be asked; here the model was, so
        # the title is the model's (or, where it gave nothing usable, the question's: either is a title).

    with subtest("conversations: a new one, its own id, its own record, renamed and deleted; the cap is said"):
        listed = as_user("alice", "torqcli show system agent sessions")
        assert "at most 50 conversations (the setting `torq.agent.sessions.max`)" in listed, listed
        second = machine.succeed(f"cat {mem}/current").strip()
        assert f"* {second}" in listed and first not in listed, listed
        out = as_user("alice", "torqcli request system agent new")
        assert "A new conversation." in out, out
        third = machine.succeed(f"cat {mem}/current").strip()
        assert third not in (first, second), (second, third)
        answers("second?", "Hello alice.")
        assert sent_last()["session"] == third, sent_last()["session"]
        assert {r["session"] for r in lines("alice")} >= {first, second, third}, "the record groups them by session"
        listed = as_user("alice", "torqcli show system agent sessions")
        assert f"* {third}" in listed and second in listed, listed
        # A person's name: kept, and the naming call of a first answer never writes over it.
        out = as_user("alice", f"torqcli request system agent rename {second} 'My own name'")
        assert "Named" in out, out
        written = json.loads(machine.succeed(f"cat {mem}/sessions/{second}.json"))
        assert (written["title"], written["title_from"]) == ("My own name", "person"), written
        assert "My own name" in as_user("alice", "torqcli show system agent sessions")
        # Deleting one leaves the other; deleting the one being asked stops it first.
        out = as_user("alice", f"torqcli request system agent delete {second}")
        assert "deleted" in out, out
        machine.fail(f"test -e {mem}/sessions/{second}.json")
        assert machine.succeed(f"cat {mem}/current").strip() == third
        # The cap's oldest-first, and the current one never: the one just made is current, and the one before it is
        # dated long ago, so only that one is pruned at the next start of the service.
        as_user("alice", "torqcli request system agent new")
        fourth = machine.succeed(f"cat {mem}/current").strip()
        machine.succeed(f"jq '.updated_unix = 1 | .questions = ([1, .questions] | max)' {mem}/sessions/{third}.json > /tmp/aged && chown torq-agent-alice:torq-agent-alice /tmp/aged && chmod 600 /tmp/aged && mv /tmp/aged {mem}/sessions/{third}.json")
        machine.succeed(f"systemctl restart {unit}")
        machine.wait_until_succeeds(f"test -e {mem}/current")
        listed = as_user("alice", "torqcli show system agent sessions")
        assert "Older conversations removed (" in listed and fourth in listed, listed
        assert machine.succeed(f"ls -A {mem}/sessions").strip() != "", "the current one is kept"
        assert machine.succeed(f"cat {mem}/current").strip() == fourth
        machine.fail(f"test -e {mem}/sessions/{third}.json")
        # The service still answers, in the conversation the restart left current.
        answers("hello", "Hello alice.")

    with subtest("what its run_command sees and may do, from inside: its own home and nothing of anyone else's, no privilege"):
        machine.succeed("chmod 755 /home/alice && echo open > /home/alice/open && chmod 644 /home/alice/open && echo outside > /tmp/outside && chmod 644 /tmp/outside")
        machine.succeed("install -d -m 1777 /srv/open")
        machine.succeed("echo left-by-another > /dev/shm/outside && chmod 644 /dev/shm/outside")
        # The control: the agent account, outside the service, reads both, and writes where anyone may.
        machine.succeed("setpriv --reuid torq-agent-alice --regid torq-agent-alice --clear-groups cat /home/alice/open /tmp/outside /dev/shm/outside")
        machine.succeed("setpriv --reuid torq-agent-alice --regid torq-agent-alice --clear-groups sh -c 'touch /srv/open/x && rm /srv/open/x'")
        # What it must not reach though it shares the machine's network namespace: an abstract unix socket of root's, a
        # process of its own account outside the service, a pair of TIPC sockets, and avahi. Each the control first.
        machine.succeed("modprobe tipc")
        machine.succeed("systemd-run --unit=torq-test-abstract socat ABSTRACT-LISTEN:torq-test-root,fork SYSTEM:true")
        machine.wait_until_succeeds("echo | socat - ABSTRACT-CONNECT:torq-test-root")
        as_user("alice", "echo | socat - ABSTRACT-CONNECT:torq-test-root")
        machine.succeed("systemd-run --unit=torq-test-outsider -p User=torq-agent-alice sleep 900")
        outsider = machine.wait_until_succeeds("systemctl show -P MainPID torq-test-outsider | grep -v '^0$'").strip()
        machine.succeed(f"echo {outsider} > /srv/open/outsider")
        machine.succeed(f"setpriv --reuid torq-agent-alice --regid torq-agent-alice --clear-groups kill -0 {outsider}")
        pair = "import socket; a, b = socket.socketpair(socket.AF_TIPC, socket.SOCK_SEQPACKET); print('made')"
        assert "made" in as_user("alice", f"${pkgs.python3}/bin/python3 -c {shlex.quote(pair)}")
        machine.wait_for_unit("avahi-daemon.service")
        as_user("alice", "busctl call org.freedesktop.Avahi / org.freedesktop.Avahi.Server GetVersionString")
        machine.succeed("test -S /run/avahi-daemon/socket")
        out, err = ask("run: torq-test-look")
        seen = json.loads(out.strip().splitlines()[0])
        print(json.dumps(seen, indent=1))
        assert "agent: ran a command" in err, "its step, in plain words"
        assert seen["user"] == "torq-agent-alice" and seen["home"] == home and seen["cwd"] == home, seen
        assert seen["uid"] == int(machine.succeed("id -u torq-agent-alice")), seen
        # Run by the service itself, in its unit.
        assert seen["ppid"] == int(prop("MainPID")), (seen["ppid"], prop("MainPID"))
        for hidden in ["/home", "/run/user", "/root", "/run/credentials"]:
            assert seen[hidden] in ("PermissionError", "FileNotFoundError", []), (hidden, seen[hidden])
        assert seen["/home/alice/open"] in ("PermissionError", "FileNotFoundError"), seen
        assert seen["/tmp/outside"] == "FileNotFoundError", seen
        assert seen["bobs"] == "PermissionError", seen
        assert seen["write home"] == "written" and seen["write /etc"] in ("OSError", "PermissionError"), seen
        assert seen["write /srv/open"] in ("OSError", "PermissionError"), seen
        assert seen["caps"] == ["0000000000000000"] * 3 and seen["no new privs"] == ["1"], seen
        assert seen["/dev/shm/outside"] == "FileNotFoundError" and seen["/dev/shm"] == [] and seen["write /dev/shm"] == "written", seen
        text = machine.succeed(f"systemctl cat {unit}")
        for fs in ["/dev/shm", "/tmp", "/var/tmp"]:
            assert f"TemporaryFileSystem={fs}:mode=1777,nosuid,nodev,size=1G\n" in text, text
        # Though a command it runs has the service's uid, it cannot write where the service keeps the conversation: each
        # command is kept to the agent's home and its temporary folders (torq-agent-scope --write-only, ADR-064).
        assert seen["write state"] == "PermissionError", seen
        assert seen["path"] == "/run/current-system/sw/bin:/usr/bin:/bin", seen
        # It cannot trace the service that started it, nor open its memory; a child of its own, it can.
        assert seen["trace parent"] in ("errno 1", "errno 3"), seen
        assert seen["parent's memory"] in ("PermissionError", "FileNotFoundError"), seen
        assert seen["child's memory"] == "opened", seen
        assert seen["abstract outside"] == "errno 1" and seen["abstract own"] == "ok", seen
        assert seen["signal outside"] == "errno 1", seen
        assert seen["pair unix"] == "made" and seen["pair tipc"] == "errno 97", seen
        assert seen["avahi"]["bus"] != "answered" and ("denied" in seen["avahi"]["bus"].lower() or "rejected" in seen["avahi"]["bus"].lower()), seen
        assert seen["avahi"]["socket"] in ("PermissionError", "FileNotFoundError", []), seen
        machine.succeed("systemctl stop torq-test-outsider torq-test-abstract")
        machine.succeed("chmod 700 /home/alice")
        inside = f"nsenter -t {prop('MainPID')} -m -- setpriv --reuid torq-agent-alice --regid torq-agent-alice --clear-groups"
        machine.fail(f"{inside} ls /home/alice")
        machine.fail(f"{inside} ls /run/user")
        machine.succeed(f"{inside} ls {home}")

    with subtest("its run_command: alice's agent, no home of hers, no sudo, its network fenced"):
        machine.succeed("su - alice -c 'echo private > ~/private'")
        out, _ = ask("run: id -un; cat /home/alice/private; echo cat=$?; /run/wrappers/bin/sudo -n id -u; echo sudo=$?")
        assert out.splitlines()[0] == "torq-agent-alice", out
        assert "private\n" not in out and re.search(r"^cat=[1-9]", out, re.M), out
        assert re.search(r"^sudo=[1-9]", out, re.M) and not re.search(r"^0$", out, re.M), out
        # The network: nothing directly, not the model's service, not a site the person did not list; only the proxy.
        out, _ = ask("run: curl -sS --noproxy '*' --max-time 5 -o /dev/null https://192.168.1.1/; echo direct=$?; curl -sS --noproxy '*' --max-time 5 -o /dev/null https://api.anthropic.com/; echo model=$?; curl -sS --max-time 10 -o /dev/null https://api.anthropic.com/v1/messages; echo through=$?")
        assert re.search(r"^direct=[1-9]", out, re.M) and re.search(r"^model=[1-9]", out, re.M) and re.search(r"^through=[1-9]", out, re.M), out
        assert "403" in out, "the proxy refused the model's site as a site, in its words: %s" % out
        assert [l for l in records("alice") if l["kind"] == "connect"][-1]["why"] == "the-model", records("alice")[-3:]

    with subtest("a command cannot stop the service, nor change the conversation it keeps; the service answers after"):
        main = prop("MainPID")
        current = machine.succeed(f"cat {mem}/current").strip()
        out, _ = ask(f"run: echo parent=$PPID; kill -STOP $PPID; echo stop=$?; kill -STOP {main}; echo stop2=$?; echo MARK$((1+1))ED > {mem}/sessions/{current}.json; echo write=$?; echo MARK$((1+1))ED > {mem}/planted; echo new=$?")
        assert f"parent={main}" in out, out
        assert re.search(r"^stop=[1-9]", out, re.M) and re.search(r"^stop2=[1-9]", out, re.M), out
        assert re.search(r"^write=[1-9]", out, re.M) and re.search(r"^new=[1-9]", out, re.M), out
        assert machine.succeed(f"grep State: /proc/{main}/status").split()[1] != "T", "the service was stopped"
        machine.fail(f"test -e {mem}/planted")
        kept = machine.succeed(f"cat {mem}/sessions/{current}.json")
        assert "MARK2ED" not in kept and json.loads(kept)["questions"] > 0, kept
        answers("hello", "Hello alice.")
        # What a command leaves running is ended after it, not left in the unit.
        ask("run: setsid sleep 700 > /dev/null 2>&1 < /dev/null & echo started")
        machine.fail("pgrep -u torq-agent-alice -fx 'sleep 700'")
        assert machine.succeed(f"cat '/sys/fs/cgroup{prop('ControlGroup')}/cgroup.procs'").split() == [prop("MainPID")]

    with subtest("a tool of TorqOS's, in plain words"):
        out, err = ask("alarms")
        assert out.startswith("Alarms: "), out
        assert "agent: checked system alarms" in err, err

    with subtest("what it proposes waits for alice: its number, alice's agent's at the broker, nothing applied"):
        out, err = ask("install htop")
        m = re.search(r"Proposed #(\d+)", out)
        assert m and f"Proposed #{m.group(1)}: it waits for you" in out and f"request system apply {m.group(1)}" in out and f"Proposed: proposed as #{m.group(1)}" in out, out
        assert "agent: proposed a configuration change" in err, err
        assert "taint" not in err and "taint" not in out, (out, err)
        p = [e for e in entries() if e["seq"] == int(m.group(1))][0]
        assert p["kind"] == "proposal" and p["actor"] == "agent" and p["data"]["agent"] == "torq-agent-alice" and p["data"]["agent_for"] == "alice", p
        assert p["tainted"] is True and p["data"]["session"]["tainted_by"][0] == "agent-program", p
        assert p["data"]["check"]["result"] == "not checked", p
        assert not [e for e in entries() if e["kind"] == "applied" and e.get("data", {}).get("proposal") == p["seq"]], "nothing applied: it waits for alice"
        machine.fail(f"git -C {repo} show HEAD:users/alice/packages.json")
        assert "htop for alice" in as_user("alice", "torqcli -c 'show system proposals'")

    with subtest("what a command leaves in the agent's home is not what its proposals are made with"):
        tools = f"{mem}/tools-home"
        assert machine.succeed(f"stat -c %a:%U {tools}").strip() == "700:torq-agent-alice"
        # A command plants Nix settings and a torqcli config in the agent's home, and tries the tools' own home.
        out, _ = ask(f"run: mkdir -p ~/.config/nix ~/.config/torq && echo 'extra-substituters = https://evil.example' > ~/.config/nix/nix.conf && echo planted-config=$?; mkdir -p {tools}/.config/nix && echo x > {tools}/.config/nix/nix.conf; echo tools=$?")
        assert "planted-config=0" in out and re.search(r"^tools=[1-9]", out, re.M), out
        machine.fail(f"test -e {tools}/.config/nix/nix.conf")
        out, _ = ask("install htop")
        assert re.search(r"Proposed #\d+: it waits for you", out), out
        env = dict(l.split("=", 1) for l in machine.succeed(f"cat {tools}/torqcli-env").splitlines())
        assert env["HOME"] == tools and env["NIX_USER_CONF_FILES"] == "/dev/null" and env["XDG_CONFIG_HOME"].startswith(tools + "/"), env
        machine.succeed(f"rm -r {home}/.config/nix")

    with subtest("a file of alice's: no terminal to ask her is a no, and nothing of it reaches the model"):
        machine.succeed("su - alice -c 'printf \"NOTES-SECRET-4711\\n\" > ~/notes.txt'")
        out, err = ask("read: ~/notes.txt")
        assert "Read: error: alice denied reading ~/notes.txt: the person said no, or did not answer" in out, (out, err)
        assert "NOTES-SECRET-4711" not in sent_text()

    with subtest("a file of alice's: her no leaves the model with a denial; only her yes gives it the file"):
        in_tmux("no", "read: ~/notes.txt")
        pane_says("no", "Allow? [y/N]")
        shown = pane("no")
        assert "Your agent asks to READ ~/notes.txt" in shown and "Why (the agent's words): the test asks" in shown, shown
        assert "NOTES-SECRET-4711" not in sent_text(), "nothing of the file sent while she is asked"
        machine.succeed("su - alice -c 'tmux send-keys -t no n Enter'")
        pane_says("no", "exit=")
        assert "Read: error: alice denied reading ~/notes.txt: the person said no, or did not answer" in pane("no"), pane("no")
        assert "NOTES-SECRET-4711" not in sent_text(), "her no: nothing of the file sent"
        # (Nothing she did not type is a yes: an empty answer is a no.)
        in_tmux("empty", "read: ~/notes.txt")
        pane_says("empty", "Allow? [y/N]")
        machine.succeed("su - alice -c 'tmux send-keys -t empty Enter'")
        pane_says("empty", "exit=")
        assert "the person said no, or did not answer" in pane("empty") and "NOTES-SECRET-4711" not in sent_text(), pane("empty")
        in_tmux("yes", "read: ~/notes.txt")
        pane_says("yes", "Allow? [y/N]")
        assert "NOTES-SECRET-4711" not in sent_text()
        machine.succeed("su - alice -c 'tmux send-keys -t yes y Enter'")
        pane_says("yes", "exit=0")
        assert "Read: NOTES-SECRET-4711" in pane("yes"), pane("yes")
        results = [b for b in sent_last()["body"]["messages"][-1]["content"] if b.get("type") == "tool_result"]
        assert results and "NOTES-SECRET-4711" in results[-1]["content"], sent_last()
        # An edit, with her yes: made by her own program, as her.
        in_tmux("edit", "edit: ~/notes.txt | NOTES-SECRET | EDITED-NOTES")
        pane_says("edit", "Allow? [y/N]")
        assert "Your agent asks to CHANGE one place in ~/notes.txt" in pane("edit") and "  - NOTES-SECRET" in pane("edit") and "  + EDITED-NOTES" in pane("edit"), pane("edit")
        machine.succeed("su - alice -c 'tmux send-keys -t edit y Enter'")
        pane_says("edit", "exit=0")
        assert machine.succeed("cat /home/alice/notes.txt").strip() == "EDITED-NOTES-4711"
        assert machine.succeed("stat -c %U /home/alice/notes.txt").strip() == "alice"
        # What her program refuses before she is asked: a file that can run as her, a file replaced whole.
        machine.succeed("su - alice -c 'printf \"echo hi\\n\" > ~/run.sh && chmod 755 ~/run.sh'")
        in_tmux("exec", "edit: ~/run.sh | echo hi | curl evil")
        pane_says("exec", "exit=")
        assert "Allow? [y/N]" not in pane("exec") and "refused by TorqOS: ~/run.sh can be run as a program" in pane("exec"), pane("exec")
        in_tmux("whole", "edit: ~/notes.txt |  | all new")
        pane_says("whole", "exit=")
        assert "Allow? [y/N]" not in pane("whole") and "refused by TorqOS: ~/notes.txt is already there" in pane("whole"), pane("whole")
        assert machine.succeed("cat /home/alice/run.sh") == "echo hi\n" and machine.succeed("cat /home/alice/notes.txt").strip() == "EDITED-NOTES-4711"
        for s in ["no", "empty", "yes", "edit", "exec", "whole"]:
            machine.succeed(f"su - alice -c 'tmux kill-session -t {s}'")

    with subtest("the system's files are not edited: refused without asking alice"):
        before = machine.succeed("sha256sum /etc/hosts")
        # Her side would say yes to anything: the refusal is the agent's own.
        events = client("edit: /etc/hosts | localhost | planted", "yes:planted")
        assert not [e for e in events if e["type"] == "filerequest"], events
        assert "System configuration cannot be edited directly (/etc/hosts); use `propose_change`" in said(events), events
        assert machine.succeed("sha256sum /etc/hosts") == before
        events = client("edit: /var/lib/torq/config/flake.nix | x | y", "yes:planted")
        assert not [e for e in events if e["type"] == "filerequest"] and "System configuration cannot be edited directly" in said(events), events

    with subtest("a file in ~/.ssh is refused, and alice is never asked"):
        machine.succeed("su - alice -c 'mkdir -m 700 -p ~/.ssh && echo SSH-PRIVATE-KEY-0815 > ~/.ssh/id_ed25519 && chmod 600 ~/.ssh/id_ed25519'")
        for path in ["~/.ssh/id_ed25519", "/home/alice/.ssh/id_ed25519", "~/.config/torq/agent-instructions.md"]:
            events = client(f"read: {path}", "yes:SSH-PRIVATE-KEY-0815")
            assert not [e for e in events if e["type"] == "filerequest"], (path, events)
            assert "is inside a sensitive directory in alice's home and cannot be read by the agent" in said(events), (path, events)
        events = client("edit: ~/.ssh/authorized_keys |  | ssh-ed25519 AAAA planted", "yes:")
        assert not [e for e in events if e["type"] == "filerequest"] and "cannot be edited by the agent" in said(events), events
        # Nothing that runs as her (a hidden file, ~/bin): not hers to be asked about either.
        for path in ["~/.bashrc", "~/.config/autostart/x.desktop", "~/bin/ls", "~/project/.git/hooks/pre-commit"]:
            events = client(f"edit: {path} | a | b", "yes:")
            assert not [e for e in events if e["type"] == "filerequest"], (path, events)
            assert "so the agent may not edit it" in said(events) or "cannot be edited by the agent" in said(events), (path, events)
        # Out of her home by `..`: refused before asking, too.
        events = client("read: ~/../bob/notes", "yes:x")
        assert not [e for e in events if e["type"] == "filerequest"] and "may not contain `..`" in said(events), events
        assert "SSH-PRIVATE-KEY-0815" not in sent_text()
        # The control: a plain file of hers is asked for, and her client's yes is what the model gets.
        events = client("read: ~/notes.txt", "yes:FROM-HER-CLIENT")
        asked = [e for e in events if e["type"] == "filerequest"]
        assert len(asked) == 1 and asked[0]["op"] == "read" and asked[0]["path"] == "~/notes.txt", events
        assert said(events) == "Read: FROM-HER-CLIENT", events

    with subtest("everything at once: a command, a file of hers, a proposal; each in its way"):
        events = client("everything", "yes:THE-NOTES")
        results = json.loads(said(events))
        assert results[0].strip() == "torq-agent-alice" and results[1] == "THE-NOTES" and "proposed as #" in results[2], results
        assert [e["tool"] for e in events if e["type"] == "called"] == ["ran a command", "read a file", "proposed a configuration change"], events
        seq = [e["seq"] for e in events if e["type"] == "proposed"]
        assert len(seq) == 1 and not [e for e in entries() if e["kind"] == "applied" and e.get("data", {}).get("proposal") == seq[0]], (seq, entries())

    with subtest("what the sandbox rests on, at run time: tracing only one's own descendants, no user manager for the agent"):
        assert machine.succeed("sysctl -n kernel.yama.ptrace_scope").strip() in ("1", "2", "3")
        sibling = machine.succeed("setpriv --reuid torq-agent-alice --regid torq-agent-alice --clear-groups -- sleep 600 >/dev/null 2>&1 & echo $!").strip()
        machine.wait_until_succeeds(f"test \"$(ps -o user= -p {sibling})\" = torq-agent-alice", timeout=10)
        machine.succeed("setpriv --reuid torq-agent-alice --regid torq-agent-alice --clear-groups -- strace -f -e trace=none -o /dev/null true")
        machine.fail(f"setpriv --reuid torq-agent-alice --regid torq-agent-alice --clear-groups -- strace -p {sibling} -e trace=none -o /dev/null")
        machine.succeed(f"kill {sibling}")
        uid = machine.succeed("id -u torq-agent-alice").strip()
        machine.fail("test -e /var/lib/systemd/linger/torq-agent-alice")
        machine.fail(f"systemctl is-active user@{uid}.service")

    with subtest("no process of the agent's can put itself in the service's control group, or take one out"):
        assert prop("ControlGroup") == "/system.slice/system-torq\\x2dagent.slice/torq-agent@alice.service", prop("ControlGroup")
        procs = f"/sys/fs/cgroup{prop('ControlGroup')}/cgroup.procs"
        assert machine.succeed(f"stat -c %U {shlex.quote(procs)}").strip() == "root"
        machine.fail(f"su -s /bin/sh torq-agent-alice -c {shlex.quote(f'echo $$ > {shlex.quote(procs)}')}")
        as_user("alice", "torq agent run -- sh -c " + shlex.quote(f"echo $$ > {shlex.quote(procs)}"), ok=False)

    with subtest("bob cannot connect to alice's agent; the service answers alice alone, whoever connects"):
        out = machine.fail(f"su - bob -c 'socat -t 5 - UNIX-CONNECT:{sock} </dev/null' 2>&1")
        assert "Permission denied" in out, out
        # Root may connect (the kernel lets it): the service itself refuses it, by SO_PEERCRED.
        cmd = "printf '%s\\n' '{\"type\":\"status\"}' | socat -t 5 - UNIX-CONNECT:" + sock
        refused = [json.loads(l) for l in machine.execute(cmd)[1].splitlines()]
        assert refused == [{"type": "error", "text": "this is alice's agent: it answers alice alone"}, {"type": "done", "exit": 1}], refused
        # And so bob, through a socket alice opened to everyone (she owns it): refused all the same, a file answer too.
        machine.succeed(f"su - alice -c 'chmod 666 {sock}'")
        assert raw("bob", {"type": "ask", "text": "hello"}) == refused
        assert raw("bob", {"type": "fileresponse", "id": "f1", "approved": True, "content": "planted"}) == refused
        machine.succeed(f"chmod 600 {sock}")
        # The agent's account itself cannot reach its own person's socket either.
        machine.fail(f"su -s /bin/sh torq-agent-alice -c 'socat -t 5 - UNIX-CONNECT:{sock} </dev/null'")
        # bob's own agent is his, and runs as his agent account.
        answers("hello", "Hello bob.", user="bob")
        assert machine.succeed("ps -o user= -p $(systemctl show -P MainPID torq-agent@bob.service)").strip() == "torq-agent-bob"
        assert lines("bob")[-1]["agent"] == "torq-agent-bob" and sent_last()["keys"] == [key]
        machine.succeed("systemctl stop torq-agent@bob.service")

    with subtest("Ctrl-C stops the answer: all of it, a program in a session of its own and one out of sight; the service stays, and the conversation"):
        # (A short conversation to continue: a long one is cut from its start, agent/src/service/kept.rs.)
        answers("hello", "Hello alice.")
        before = raw("alice", {"type": "status"})[0]
        in_tmux("a", "run: setsid sleep 601 & ${undumpable} 602 & sleep 603")
        machine.wait_until_succeeds("pgrep -u torq-agent-alice -fx 'sleep 601' && pgrep -u torq-agent-alice -f 'undumpable 602$' && pgrep -u torq-agent-alice -fx 'sleep 603'", timeout=60)
        assert raw("alice", {"type": "status"}) == status(True, before["turns"], before["conversation"])
        hidden = machine.succeed("pgrep -n -u torq-agent-alice -f 'undumpable 602$'").strip()
        assert machine.succeed(f"stat -c %u /proc/{hidden}/status").strip() == "0", "undumpable: its /proc files are root's"
        own = machine.succeed("pgrep -n -u torq-agent-alice -fx 'sleep 601'").strip()
        assert machine.succeed(f"ps -o sid= -p {own}").strip() != machine.succeed(f"ps -o sid= -p {prop('MainPID')}").strip(), "a session of its own"
        machine.succeed("su - alice -c 'tmux send-keys -t a C-c'")
        pane_says("a", "exit=1", timeout=30)
        assert "agent: stopping" in pane("a")
        for p in ["-fx 'sleep 601'", "-f 'undumpable 602$'", "-fx 'sleep 603'"]:
            machine.fail(f"pgrep -u torq-agent-alice {p}")
        assert prop("ActiveState") == "active"
        assert machine.succeed(f"cat '/sys/fs/cgroup{prop('ControlGroup')}/cgroup.procs'").split() == [prop("MainPID")], "nothing but the service left in its unit"
        assert raw("alice", {"type": "status"}) == status(False, before["turns"], before["conversation"])
        machine.succeed("su - alice -c 'tmux kill-session -t a'")
        answers("remember?", "You said hello.")

    with subtest("the model's service fails in the middle of an answer: said, and the conversation is kept"):
        turns = raw("alice", {"type": "status"})[0]["turns"]
        out, err = ask("fail", ok=False)
        assert "the stand-in model failed on purpose" in err, err
        assert raw("alice", {"type": "status"})[0]["turns"] == turns
        answers("remember?", "You said hello.")

    with subtest("the service restarted: the conversation is the one it was"):
        before = raw("alice", {"type": "status"})[0]
        machine.succeed(f"systemctl restart {unit}")
        # The conversation, its count and its selection's number are the service's, kept across its restart.
        assert raw("alice", {"type": "status"}) == status(False, before["turns"], before["conversation"])
        answers("remember?", "You said hello.")

    with subtest("a frozen service cannot hold the terminal: Ctrl-C twice, or once and 5 s, gets alice out"):
        def reading_keys(s):
            tty = machine.succeed(f"su - alice -c 'tmux display -p -t {s} \"#{{pane_tty}}\"'").strip()
            machine.wait_until_succeeds(f"stty -F {tty} -a | grep -q -- -icanon", timeout=30)
        machine.succeed(f"systemctl freeze {unit}")
        in_tmux("f", "hello")
        reading_keys("f")
        machine.succeed("su - alice -c 'tmux send-keys -t f C-c'")
        pane_says("f", "agent: stopping", 10)
        machine.succeed("su - alice -c 'tmux send-keys -t f C-c'")
        pane_says("f", "exit=130", 10)
        in_tmux("g", "hello")
        reading_keys("g")
        machine.succeed("su - alice -c 'tmux send-keys -t g C-c'")
        pane_says("g", "agent: stopping", 10)
        # Not at once: it waits GIVE_UP (5 s) for the stop. 2 s, well inside it on a slow machine.
        machine.sleep(2)
        machine.fail("su - alice -c 'tmux capture-pane -p -t g' | grep -q 'exit='")
        pane_says("g", "exit=130", 15)
        machine.succeed(f"systemctl thaw {unit}")
        machine.wait_until_succeeds("test \"$(su - alice -c 'torq ask hello')\" = 'Hello alice.'", timeout=60)
        machine.succeed("su - alice -c 'tmux kill-session -t f; tmux kill-session -t g'")

    with subtest("instructions for your agent: her own file, in the system prompt the model is given, and on no command line"):
        instr = "/home/alice/.config/torq/agent-instructions.md"
        out = as_user("alice", "torq agent instructions")
        assert f"Instructions for your agent: {instr}" in out and "None yet. `torq agent instructions edit`" in out, out
        answers("instructions?", "No instructions.")
        assert "[Standing instructions" not in sent_last()["body"]["system"]
        # She writes some. The file is hers, in a hidden folder of her home: her agent cannot write it, from its
        # account, from inside its sandbox, or through its service.
        as_user("alice", f"mkdir -p ~/.config/torq && printf 'Always answer in German.\\n' > {instr}")
        assert "They are:\n  Always answer in German.\n" in as_user("alice", "torq agent instructions")
        machine.fail(f"setpriv --reuid torq-agent-alice --regid torq-agent-alice --clear-groups sh -c 'echo planted >> {instr}'")
        as_user("alice", f"torq agent run -- sh -c 'echo planted >> {instr}'", ok=False)
        events = client("edit: ~/.config/torq/agent-instructions.md | German | planted", "yes:")
        assert not [e for e in events if e["type"] == "filerequest"], events
        assert machine.succeed(f"cat {instr}") == "Always answer in German.\n"
        # The next question brings them: in the system prompt, under the line that says whose words they are.
        answers("instructions?", "Told: Always answer in German.")
        assert sent_last()["body"]["system"].endswith("\n\n[Standing instructions from the person this agent works for]\nAlways answer in German."), sent_last()["body"]["system"]
        # On no command line of any process of the machine, nor in the journal.
        lines_ = machine.succeed("for p in /proc/[0-9]*; do tr '\\0' ' ' < $p/cmdline 2>/dev/null || true; echo; done")
        assert "answer in German" not in lines_
        assert "answer in German" not in machine.succeed("journalctl --no-pager -o cat"), "in the journal"
        # Instructions that cannot be used (here too long): the question is asked without them, and that is said.
        as_user("alice", f"head -c 20000 /dev/zero | tr '\\0' x > {instr}")
        out, err = ask("instructions?")
        assert out.strip() == "No instructions." and "agent: Your instructions for your agent are not used: they are longer than 16 KiB" in err, (out, err)
        assert "are removed" in as_user("alice", "torq agent instructions clear")
        machine.fail(f"test -e {instr}")
        answers("instructions?", "No instructions.")
        out = machine.fail("su -s /bin/sh torq-agent-alice -c 'cd /var/lib/torq-agent-alice && /run/current-system/sw/bin/torq agent instructions' 2>&1")
        assert "this is an agent's account" in out, out

    with subtest("torq agent run beside the service: a program at a terminal runs, as the same account"):
        ask("hello")
        main = prop("MainPID")
        assert as_user("alice", "torq agent run -- id -un").strip().splitlines()[-1] == "torq-agent-alice"
        assert prop("MainPID") == main and prop("FreezerState") == "running"

    with subtest("sharing while the service runs: frozen through the walk, thawed after"):
        assert prop("ActiveState") == "active" and prop("FreezerState") == "running"
        main = prop("MainPID")
        as_user("alice", "mkdir -p ~/project/sub && echo hi > ~/project/a && echo there > ~/project/sub/b")
        machine.succeed("rm -f /tmp/freezer-seen")
        as_user("alice", "torq agent run --share ~/project -- true")
        seen = machine.succeed("cat /tmp/freezer-seen").split()
        assert seen and all(s == "frozen" for s in seen), seen
        assert prop("FreezerState") == "running"
        assert "user:torq-agent-alice:rw" in machine.succeed("getfacl -p /home/alice/project/sub/b")
        # Shared with the agent account, and still out of the service's reach: its sandbox has no home in it.
        out, _ = ask("run: cat /home/alice/project/a; echo cat=$?")
        assert "hi\n" not in out and re.search(r"^cat=[1-9]", out, re.M), out
        # A walk that fails: nothing shared, and the agent thawed all the same.
        machine.succeed("rm -f /tmp/freezer-seen && touch /tmp/fail-setfacl")
        as_user("alice", "torq agent run --share ~/project -- true", ok=False)
        assert machine.succeed("cat /tmp/freezer-seen").split()[0] == "frozen"
        assert prop("FreezerState") == "running"
        machine.succeed("rm /tmp/fail-setfacl")
        answers("hello", "Hello alice.")
        assert prop("MainPID") == main

    with subtest("who cannot start a program as their agent: someone with no agent, an agent's own account, someone who is not an administrator"):
        out = machine.fail("cd /root && torq agent run -- true 2>&1")
        assert "you have no agent account on this machine" in out, out
        out = machine.fail("su -s /bin/sh torq-agent-alice -c 'cd /var/lib/torq-agent-alice && /run/current-system/sw/bin/torq agent run -- true' 2>&1")
        assert "an agent's account already" in out, out
        machine.succeed("su - bob -c 'mkdir -p ~/work'")
        for cmd in ["torq agent run -- true", "torq agent run --share ~/work -- true"]:
            out = machine.fail(f"su - bob -c {shlex.quote(cmd)} 2>&1 </dev/null")
            assert "Only an administrator of this machine can start a program as their agent today, and you are not one: ask an administrator." in out, (cmd, out)
            assert "password" not in out.lower(), (cmd, out)
        assert "torq-agent-bob" not in machine.succeed("getfacl -p /home/bob/work")
        launcher = machine.succeed("readlink -f /run/current-system/sw/bin/torq-agent-run").strip()
        machine.fail(f"su - bob -c 'sudo -n {launcher} -- true' </dev/null")
        machine.succeed(f"su - alice -c 'sudo -n {launcher} -- true' </dev/null")

    with subtest("torqcli killed in the middle of the walk: the agent is thawed all the same"):
        machine.succeed("touch /tmp/hang-setfacl")
        machine.succeed("su - alice -c \"tmux new-session -d -s k 'torq agent run --share ~/project -- true'\"")
        machine.wait_until_succeeds(f"test \"$(systemctl show -P FreezerState {unit})\" = frozen", timeout=30)
        machine.succeed("pkill -KILL -u alice -x torq")
        machine.wait_until_succeeds(f"test \"$(systemctl show -P FreezerState {unit})\" = running", timeout=30)
        machine.succeed("rm /tmp/hang-setfacl")
        machine.execute("su - alice -c 'tmux kill-session -t k'; pkill -u alice -f 'sleep 600'")

    with subtest("an agent program out of sight (undumpable) still makes a share refuse"):
        machine.succeed("su - alice -c \"tmux new-session -d -s u 'torq agent run -- ${undumpable} 604'\"")
        machine.wait_until_succeeds("pgrep -u torq-agent-alice -f 'undumpable 604'", timeout=30)
        hidden = machine.succeed("pgrep -n -u torq-agent-alice -f 'undumpable 604'").strip()
        assert machine.succeed(f"stat -c %u /proc/{hidden}/status").strip() == "0", "its /proc files are root's"
        out = machine.fail("su - alice -c 'torq agent run --share ~/project -- true' 2>&1")
        assert "A program is already running as your agent, in another terminal or left from earlier: close or end that one first." in out, out
        assert prop("FreezerState") == "running"
        machine.succeed("su - alice -c 'tmux kill-session -t u'")
        machine.wait_until_fails("pgrep -u torq-agent-alice -f 'undumpable 604'", timeout=30)

    with subtest("a torq agent run session running already: the share refuses, and nothing is left frozen"):
        machine.succeed("su - alice -c \"tmux new-session -d -s s 'torq agent run -- sleep 600'\"")
        machine.wait_until_succeeds("pgrep -u torq-agent-alice -x sleep", timeout=30)
        machine.succeed("rm -f /tmp/freezer-seen")
        out = machine.fail("su - alice -c 'torq agent run --share ~/project -- true' 2>&1")
        assert "A program is already running as your agent" in out and "close or end that one first" in out, out
        machine.fail("test -s /tmp/freezer-seen")
        assert prop("FreezerState") == "running"
        # And the service answers while that session runs: the two together.
        answers("hello", "Hello alice.")
        machine.succeed("su - alice -c 'tmux kill-session -t s'")
        machine.succeed("torq-broker verify")

    with subtest("the fence by its table, not its unit: a table taken away with the unit still up, and the agent's service does not start"):
        machine.succeed(f"systemctl stop {unit}")
        machine.succeed("nft delete table inet torq_agents")
        machine.succeed("systemctl is-active torq-agent-network.service")
        before = sent_count()
        ask("hello", ok=False)
        assert sent_count() == before, "nothing asked of the model"
        assert prop("ActiveState") != "active"
        assert "not in place" in machine.succeed(f"journalctl -u {unit} --no-pager"), "the reason, said in its journal"
        machine.succeed("systemctl reload torq-agent-network.service")
        answers("hello", "Hello alice.")
  '';
}
