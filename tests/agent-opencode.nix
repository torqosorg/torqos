# NixOS VM test: opencode as the assistant (ADR-058) — the real opencode (upstream's release, pinned:
# opencode/package.nix) run by the agent's service and driven through the Agent Client Protocol, its model a
# stand-in reached through TorqOS's model proxy. The claims, each a subtest that fails if the claim breaks:
# - `torq agent assistant opencode`: a question asked with `torq ask` is answered with the model's words, through the
#   proxy, recorded as alice's agent's; the model's service is told alice's own API key (a TorqOS secret the proxy
#   puts in place of the placeholder opencode is given, ADR-059) and nothing of a sign-in;
#   a second question, after the service is started again, is asked in the same conversation (opencode is given
#   it back, and the model is sent the first question with the second);
# - TorqOS's settings for it are in its environment (its config, its switches, a password for its own server),
#   never in /etc/opencode, and the password is on no command line and readable by no other account;
# - opencode's own HTTP server is on alice's agent's own port, and no other account reaches it — bob, carol, root,
#   and a program alice runs as her agent at a terminal — nor does anything of her agent's reach another account's
#   program listening on that port in its place;
# - nothing leaves the machine but the model's requests: the stand-in internet sees no other, and each other site
#   opencode asks for is refused by the proxy and recorded;
# - with no API key (hers deleted), the proxy answers itself and the person reads what to do in plain words;
# - Forget deletes opencode's own record of the conversation (`opencode session delete`);
# - its conversations untouched for `torq agent history days` are deleted by the agent's service at its start, through
#   its own commands, never the one the service is in (ADR-060);
# - `torq agent run -- opencode` runs it as the agent, with TorqOS's settings.
{ pkgs, self }:

let
  hash = "$6$torqsocketsalt$Z7RLey3l5vKGfukhfuZYYM/EjWNo7QM8.65r88XmZ9z3/jBCY.NAnH7RwYpiLoE2fedxUd/I7UFcKDX1KEXDg/";
  # An authority for this test alone, and a certificate it signed for the model's service (tests/model-proxy.nix).
  pki = pkgs.runCommand "torq-opencode-test-pki" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir $out && cd $out
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout ca.key -out ca.pem -days 3650 \
      -subj "/CN=TorqOS test authority" -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign"
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout site.key -out site.csr -subj "/CN=the internet"
    printf 'subjectAltName=DNS:api.anthropic.com\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' > ext
    openssl x509 -req -in site.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out site.pem -days 3650 -extfile ext
  '';
  # The model's service, standing in: every request written down (its path, its host, the names of its headers and
  # the key it carried, its body); each answered with a short stream, as Anthropic's (the events opencode 1.15.10 was
  # seen to take).
  # Anything that is not a request for the model is written down too, and answered 404.
  model = pkgs.writeText "model.py" ''
    import http.server, json, ssl, socket

    class H(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        def log_message(self, *a):
            pass
        def note(self, body):
            with open("/tmp/model-requests", "a") as f:
                f.write(json.dumps({"method": self.command, "path": self.path, "host": self.headers.get("host"), "headers": sorted(k.lower() for k in self.headers.keys()), "key": self.headers.get("x-api-key"), "body": body}) + "\n")
        def do_GET(self):
            self.note("")
            self.send_response(404)
            self.send_header("content-length", "0")
            self.end_headers()
        def do_POST(self):
            body = self.rfile.read(int(self.headers.get("content-length", 0))).decode()
            self.note(body)
            if not self.path.startswith("/v1/messages"):
                self.send_response(404)
                self.send_header("content-length", "0")
                self.end_headers()
                return
            events = [
                ("message_start", {"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant", "model": "claude-test", "content": [], "stop_reason": None, "stop_sequence": None, "usage": {"input_tokens": 10, "output_tokens": 1}}}),
                ("content_block_start", {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                ("content_block_delta", {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "hello from the stand-in model"}}),
                ("content_block_stop", {"type": "content_block_stop", "index": 0}),
                ("message_delta", {"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": None}, "usage": {"output_tokens": 6}}),
                ("message_stop", {"type": "message_stop"}),
            ]
            self.send_response(200)
            self.send_header("content-type", "text/event-stream")
            self.send_header("transfer-encoding", "chunked")
            self.end_headers()
            for name, e in events:
                data = ("event: %s\ndata: %s\n\n" % (name, json.dumps(e))).encode()
                self.wfile.write(b"%x\r\n%s\r\n" % (len(data), data))
                self.wfile.flush()
            self.wfile.write(b"0\r\n\r\n")

    class V6(http.server.ThreadingHTTPServer):
        address_family = socket.AF_INET6

    srv = V6(("::", 443), H)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain("${pki}/site.pem", "${pki}/site.key")
    srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
    srv.serve_forever()
  '';
  # A program that listens on a port and writes down whatever reaches it (`listen <port> <file>`).
  listen = pkgs.writeText "listen.py" ''
    import socket, sys
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind(("127.0.0.1", int(sys.argv[1])))
    s.listen()
    print("listening", flush=True)
    while True:
        c, _ = s.accept()
        c.settimeout(3)
        try:
            data = c.recv(4096)
        except OSError:
            data = b""
        with open(sys.argv[2], "ab") as f:
            f.write(b"reached: " + data[:40] + b"\n")
        c.close()
  '';
in
pkgs.testers.runNixOSTest {
  name = "torq-agent-opencode";
  # `torq unfree` sets nixpkgs.config (modules/unfree.nix), so the node builds its own package set.
  node.pkgsReadOnly = false;

  nodes.internet = { pkgs, ... }: {
    virtualisation.vlans = [ 1 ];
    networking.firewall.allowedTCPPorts = [ 443 ];
    systemd.services.model = { wantedBy = [ "multi-user.target" ]; serviceConfig.ExecStart = "${pkgs.python3}/bin/python3 ${model}"; };
  };

  nodes.machine = { pkgs, lib, ... }: {
    imports = [ self.nixosModules.default ];
    virtualisation.vlans = [ 1 ];
    virtualisation.memorySize = 2048;
    torq.user = "alice";
    torq.desktop.enable = false;
    users.users.root.hashedPasswordFile = lib.mkForce null;
    users.users.alice = { hashedPasswordFile = lib.mkForce null; hashedPassword = hash; };
    users.users.bob = { isNormalUser = true; hashedPasswordFile = lib.mkForce null; hashedPassword = hash; };
    users.users.carol = { isNormalUser = true; hashedPasswordFile = lib.mkForce null; hashedPassword = hash; };
    torq.agent.people = [ "alice" "bob" ];
    torq.broker.rebuildCommand = "true";
    nix.settings.min-free = 0;
    # The engine: opencode, the real one, installed for the agents.
    torq.agent.harness.opencode.enable = true;
    torq.agent.assistant = "opencode";
    # The model's service as this machine finds it: the test's authority trusted, its name by the hosts file.
    security.pki.certificateFiles = [ "${pki}/ca.pem" ];
    networking.hosts."192.168.1.1" = [ "api.anthropic.com" ];
    environment.systemPackages = [ pkgs.curl pkgs.jq pkgs.python3 pkgs.socat pkgs.procps pkgs.iproute2 pkgs.nftables pkgs.sqlite ];
  };

  testScript = ''
    import json, shlex, time
    start_all()
    internet.wait_for_unit("model.service")
    internet.wait_for_open_port(443)
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("torq-broker.socket")
    machine.wait_for_unit("torq-model-proxy.service")
    machine.wait_for_unit("torq-agent-network.service")
    repo = "/var/lib/torq/config"
    machine.succeed(f"mkdir -p {repo} && echo '{{}}' > {repo}/desktop.json && touch {repo}/flake.nix && torq-broker init")
    unit = "torq-agent@alice.service"
    home = "/var/lib/torq-agent-alice"
    record = "/var/lib/torq-model-proxy/alice"
    engine = "pgrep -u torq-agent-alice -f 'opencode acp'"

    def as_user(user, cmd, ok=True):
        code, out = machine.execute(f"su - {user} -c {shlex.quote(cmd)} 2>&1")
        assert (code == 0) == ok, f"{user}: {cmd}: exit {code}, expected {'success' if ok else 'failure'}:\n{out}"
        return out

    def requests():
        return [json.loads(l) for l in internet.succeed("cat /tmp/model-requests 2>/dev/null || true").splitlines()]

    def lines():
        return [json.loads(l) for l in machine.succeed(f"cat {record}/*.jsonl 2>/dev/null || true").splitlines()]

    # Alice's Anthropic key (ADR-059), kept as her own secret and allowed for her agent's model, as she would at a
    # terminal: the proxy puts it in place of the placeholder opencode is given.
    key = "sk-ant-alices-key-for-the-opencode-test"
    def broker(user, request):
        cmd = f"printf '%s\\n' {shlex.quote(json.dumps(request))} | socat -t 30 - UNIX-CONNECT:/run/torq/broker.sock"
        code = None
        for l in machine.succeed(f"su -s /bin/sh {user} -c {shlex.quote(cmd)}").splitlines():
            code = json.loads(l).get("exit", code)
        return code
    machine.wait_for_unit("torq-secrets.service")
    assert broker("alice", {"args": ["--json", "secret-set", "--name", "anthropic", "--user", "alice"], "key": key}) == 0
    as_user("alice", "torq request system secret allow anthropic model anthropic user alice")

    with subtest("opencode is a harness and the assistant in the tree, installed in the agent's own profile"):
        values = json.loads(machine.succeed("jq -c '[.settings[] | select(.loc == [\"torq\", \"agent\", \"assistant\"]) | .type.elem.values]' /etc/torq/nixos-schema.json"))
        assert values == [["claude-code", "opencode"]], values
        assert json.loads(machine.succeed("cat /etc/torq/agent-harness.json")) == {"harnesses": ["opencode"], "assistant": "opencode", "plainCommand": True, "historyDays": 30}
        assert machine.succeed("/etc/profiles/per-user/torq-agent-alice/bin/opencode --version").strip() == "1.15.10"
        machine.fail("test -e /etc/opencode")
        # What people have on their PATH is TorqOS's `opencode` (it starts it in a project), not opencode itself.
        assert machine.succeed("su - carol -c 'command -v opencode'").strip() == "/run/current-system/sw/bin/opencode"
        machine.succeed("grep -q 'bin/torq agent opencode' /run/current-system/sw/bin/opencode")
        # The fence's rules for opencode's own port: alice's agent's is 7810, bob's 7811.
        table = machine.succeed("nft list table inet torq_agents")
        for want in ['tcp dport 7810 ct mark & 0xff000000 != 0x01000000 drop', 'tcp dport 7811 ct mark & 0xff000000 != 0x02000000 drop', 'tcp sport 7811 drop', 'tcp dport 7810 accept', 'tcp sport 7810 ct direction reply accept']:
            assert want in table, table

    with subtest("torq ask: opencode answers, through the model proxy, recorded as alice's agent's"):
        out = as_user("alice", "torq ask 'say hello'")
        assert "hello from the stand-in model" in out, out
        asked = [r for r in requests() if r["path"].startswith("/v1/messages")]
        assert asked and all(r["host"] == "api.anthropic.com" and r["key"] == key for r in asked), "alice's key, in place of the placeholder"
        assert any("say hello" in r["body"] for r in asked), asked
        assert all("authorization" not in r["headers"] for r in asked), "no sign-in of any kind passed"
        mine = [l for l in lines() if l["kind"] == "request"]
        assert mine and all((l["agent"], l["person"], l["status"], l["key"]) == ("torq-agent-alice", "alice", 200, "user/alice/anthropic") for l in mine), mine
        assert "not-a-key" not in machine.succeed(f"cat {record}/*.jsonl") and key not in machine.succeed(f"cat {record}/*.jsonl"), "no key in the record, not even the placeholder"
        machine.fail(f"cat /proc/[0-9]*/environ 2>/dev/null | grep -qaF {key}")
        machine.succeed(engine)
        machine.succeed("ss -ltnH 'sport = :7810' | grep -q 127.0.0.1:7810")

    with subtest("its settings are in its environment, with a password for its own server no other account reads"):
        pid = machine.succeed(engine).split()[0]
        env = machine.succeed(f"tr '\\0' '\\n' < /proc/{pid}/environ")
        config = json.loads([l for l in env.splitlines() if l.startswith("OPENCODE_CONFIG_CONTENT=")][0].split("=", 1)[1])
        assert config["provider"]["anthropic"]["options"]["baseURL"] == "http://127.0.0.1:7801/v1", config
        assert config["mcp"]["torqos"]["command"] == ["/run/current-system/sw/bin/torq-mcp"] and config["share"] == "disabled", config
        for switch in ["OPENCODE_DISABLE_MODELS_FETCH=1", "OPENCODE_PURE=1", "OPENCODE_DISABLE_SHARE=1"]:
            assert switch in env.splitlines(), env
        password = [l for l in env.splitlines() if l.startswith("OPENCODE_SERVER_PASSWORD=")][0].split("=", 1)[1]
        assert len(password) == 64, password
        cmdline = machine.succeed(f"tr '\\0' ' ' < /proc/{pid}/cmdline")
        assert password not in cmdline and "--port 7810 --hostname 127.0.0.1" in cmdline, cmdline
        for who in ["bob", "carol"]:
            as_user(who, f"cat /proc/{pid}/environ", ok=False)
        machine.fail(f"grep -rqs {password} /etc /run /tmp /var/lib/torq-agent-memory")

    with subtest("opencode's own server: no other account reaches it, nor a program alice runs as her agent"):
        reach = "curl -s --noproxy '*' --max-time 5 -o /dev/null -w '%{http_code}' http://127.0.0.1:7810/session"
        for who in ["bob", "carol"]:
            out = as_user(who, reach, ok=False)
            assert "401" not in out and "200" not in out, f"{who} reached the server: {out}"
        code, out = machine.execute(reach)
        assert code != 0 and out.strip() in ("000", ""), f"root reached the server: {code} {out}"
        out = as_user("alice", f"torq agent run -- sh -c {shlex.quote(reach)}", ok=False)
        assert "200" not in out and "401" not in out, out
        out = as_user("bob", f"torq agent run -- sh -c {shlex.quote(reach)}", ok=False)
        assert "200" not in out and "401" not in out, out
        # (The control: the same server answers its own service, the question above; and with the password, which
        # only that service has, it is the server that would decide, not the network.)

    with subtest("a conversation continued after the service starts again: opencode is given it back"):
        machine.succeed(f"systemctl restart {unit} || systemctl stop {unit}")
        machine.wait_until_fails(engine)
        before = len(requests())
        out = as_user("alice", "torq ask 'and again'")
        assert "hello from the stand-in model" in out, out
        later = [r for r in requests()[before:] if "and again" in r["body"]]
        assert later and "say hello" in later[0]["body"], "the earlier question went with the later one: the same conversation"

    with subtest("nothing of its own leaves the machine: only the model's requests arrive, every other site refused"):
        assert all(r["path"].startswith("/v1/messages") for r in requests()), requests()
        sites = [l for l in lines() if l["kind"] == "connect"]
        assert all(l["allowed"] is False for l in sites), sites
        print("sites opencode asked for, refused:", sorted(set(l["host"] for l in sites)))

    with subtest("opencode's ports are kept: no person's program binds one, nor a program run as an agent at a terminal"):
        bind = "python3 -c 'import socket,sys; print(open(\"/proc/self/cgroup\").read().strip()); socket.socket().bind((\"127.0.0.1\", int(sys.argv[1])))'"
        # bob in the people's slice, as a login puts him (`su` from the test starts no session of its own, so
        # systemd-run puts the program where a session's are: under user.slice).
        def bob(port, ok):
            code, out = machine.execute(f"systemd-run --wait --pipe --quiet --uid=bob --gid=users --slice=user.slice {bind} {port} 2>&1")
            assert (code == 0) == ok and "/user.slice/" in out, f"bob binding {port}: exit {code}:\n{out}"
            return out
        # (Ports nothing holds now: alice's opencode holds 7810, and a bind there would fail as taken either way.)
        for port in ["7811", "7900", "7999"]:
            out = bob(port, False)
            assert "PermissionError" in out or "not permitted" in out, out
            as_user("alice", f"torq agent run -- {bind} {port}", ok=False)
        # (The control: the ports beside them are anyone's.)
        bob("7809", True)
        bob("8000", True)
        as_user("alice", f"torq agent run -- {bind} 7809")

    # A program of another account's that is not under the people's slice (as a system service an administrator
    # installs would be): started by root, as carol, from root's own control group.
    as_carol = "setpriv --reuid carol --regid users --clear-groups"
    # A program in alice's agent's service (as the engine's own children are), as her agent: root moves a shell into
    # the service's control group, which only root can, and it becomes the agent. Nothing of the machine's own does this.
    service_group = "/sys/fs/cgroup/system.slice/system-torq\\x2dagent.slice/torq-agent@alice.service"
    def in_service(cmd):
        inner = f"echo $$ > '{service_group}/cgroup.procs' && exec setpriv --reuid torq-agent-alice --regid torq-agent-alice --clear-groups {cmd}"
        return f"sh -c {shlex.quote(inner)}"

    with subtest("TCP's simultaneous open does not join another account's program to alice's agent's service on its port"):
        # The service runs, its opencode does not (Forget ends it): the port is free.
        as_user("alice", "torq ask 'say hello'")
        as_user("alice", "torq ask --forget")
        machine.wait_until_fails(engine)
        machine.succeed(f"systemctl is-active {unit}")
        machine.succeed("rm -f /tmp/agent-side /tmp/carol-side")
        # The agent's side connects to the port from 40000; carol's, bound to the port, connects to 40000, at the same moment.
        machine.execute(in_service("socat -T8 - TCP:127.0.0.1:7810,bind=127.0.0.1:40000,connect-timeout=12") + " </dev/null >/tmp/agent-side 2>&1 & " + "sleep 0.3; " + f"if echo carol-was-here | {as_carol} socat -T8 - TCP:127.0.0.1:40000,bind=127.0.0.1:7810,reuseaddr,connect-timeout=12 >/tmp/carol-side 2>&1; then echo carol-rc=0 >> /tmp/carol-side; else echo carol-rc=failed >> /tmp/carol-side; fi; wait")
        agent_side, carol_side = machine.succeed("cat /tmp/agent-side"), machine.succeed("cat /tmp/carol-side")
        assert "carol-was-here" not in agent_side, f"carol reached alice's agent's service: {agent_side}"
        assert "carol-rc=0" not in carol_side, f"carol's side was connected: {carol_side}"
        # (The control: the same shell in the service's group reaches the port when the service's opencode holds it.)

    with subtest("a program alice's agent runs cannot reach another account's program on opencode's port"):
        machine.succeed(f"systemctl stop {unit}")
        machine.wait_until_fails(engine)
        machine.succeed(f"{as_carol} python3 ${listen} 7810 /tmp/carol-heard >/tmp/carol-listen 2>&1 &")
        machine.wait_until_succeeds("grep -q listening /tmp/carol-listen")
        as_user("alice", "torq agent run -- sh -c 'echo SECRET | timeout 5 socat - TCP:127.0.0.1:7810'", ok=False)
        machine.succeed("su -s /bin/sh torq-agent-alice -c 'echo SECRET2 | timeout 5 socat - TCP:127.0.0.1:7810' || true")
        machine.fail("grep -q SECRET /tmp/carol-heard")
        # (The control: carol's program does listen there. No account's own connection is a control: the fence lets
        # nothing reach another account's program on the port, whoever sends.)
        machine.succeed("ss -ltnH 'sport = :7810' | grep -q 127.0.0.1:7810")
        # With it there, alice's agent's service says the port is taken, in words, and starts nothing.
        out = as_user("alice", "torq ask 'say hello'", ok=False)
        assert "opencode cannot start: its own port on this machine, 7810, is taken by another program" in out, out
        machine.succeed("pkill -u carol python3")

    with subtest("Forget deletes opencode's own record of the conversation"):
        out = as_user("alice", "torq ask 'say hello'")
        session = json.loads(machine.succeed("cat /var/lib/torq-agent-memory/alice/conversation.json"))["session"]
        assert session.startswith("ses_"), session
        db = f"{home}/.local/share/opencode/opencode.db"
        assert session in machine.succeed(f"sqlite3 -readonly {db} 'select id from session'"), "the control: opencode has it"
        out = as_user("alice", "torq ask --forget")
        assert "rror" not in out, out
        assert session not in machine.succeed(f"sqlite3 -readonly {db} 'select id from session'"), "forgotten, and opencode still has it"

    with subtest("opencode's conversations untouched for `torq agent history days` are deleted at the service's start, never the one it is in"):
        # Two conversations in opencode's record: one whose name the service no longer keeps, and the one it is in.
        as_user("alice", "torq ask 'say hello'")
        old = json.loads(machine.succeed("cat /var/lib/torq-agent-memory/alice/conversation.json"))["session"]
        machine.succeed(f"systemctl stop {unit}")
        machine.wait_until_fails(engine)
        machine.succeed("rm /var/lib/torq-agent-memory/alice/conversation.json")
        as_user("alice", "torq ask 'say hello'")
        kept = json.loads(machine.succeed("cat /var/lib/torq-agent-memory/alice/conversation.json"))["session"]
        assert kept != old and kept.startswith("ses_"), (old, kept)
        machine.succeed(f"systemctl stop {unit}")
        machine.wait_until_fails(engine)
        # Both untouched for 40 days, as opencode's record says (the test's own change to it; TorqOS never writes there).
        machine.succeed(f"sqlite3 {db} \"update session set time_updated = time_updated - 40 * 86400000 where id in ('{old}', '{kept}')\"")
        machine.succeed(f"systemctl start {unit}")
        machine.wait_until_succeeds(f"journalctl -u {unit} -o cat | grep -q 'deleted 1 of opencode.s conversations untouched for 30 days'", timeout=120)
        ids = machine.succeed(f"sqlite3 -readonly {db} 'select id from session'")
        assert old not in ids, "an old conversation is still in opencode's record"
        assert kept in ids, "the conversation the agent is in was deleted"
        # And it goes on in that one.
        assert "hello from the stand-in model" in as_user("alice", "torq ask 'say hello'")

    with subtest("torq agent run -- opencode: as the agent, with TorqOS's settings"):
        out = as_user("alice", "torq agent run -- sh -c 'id -un; opencode --version; echo \"$OPENCODE_CONFIG_CONTENT\" | jq -r .provider.anthropic.options.baseURL'")
        assert out.split()[-3:] == ["torq-agent-alice", "1.15.10", "http://127.0.0.1:7801/v1"], out

    # Last: with her key gone, every question after is refused.
    with subtest("no API key (alice's deleted): the proxy answers it, and she reads what to do in plain words"):
        assert broker("alice", {"args": ["--json", "secret-delete", "--name", "anthropic", "--user", "alice"]}) == 0
        # The proxy keeps a key it was handed for 30 seconds at most (MODEL_KEY_SECONDS).
        time.sleep(31)
        before = len(requests())
        out = as_user("alice", "torq ask 'say hello once more'", ok=False)
        assert "opencode got no answer from its model. Most often that is because TorqOS has no Anthropic API key" in out, out
        assert "request system secret set anthropic user <you>" in out, out
        assert len(requests()) == before, "nothing reached the model's service"
        assert any(l["kind"] == "request" and l["outcome"] == "no-key" and "request system secret set anthropic user alice" in l["error"] for l in lines()), lines()

  '';
}
