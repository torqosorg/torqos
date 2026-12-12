# NixOS VM test: a model's API key kept as a TorqOS secret and added by the model proxy (ADR-059). The claims, each
# a subtest that fails if the claim breaks:
# - with no key, a request that asks for TorqOS's (the placeholder) is answered by the proxy itself, as the model's
#   service answers no key (401), in words that say what to do; nothing reaches the service; the record says so;
# - the broker hands a model's key to the model proxy's account alone, by the kernel's word of the caller: the secrets
#   daemon's account, both agents', an administrator, a person, root and a service's are refused, the key set;
# - a person's own key, set and allowed with torqcli: their agent's request reaches the model's service with
#   `x-api-key` the value; the value is nowhere in the record, the journal, the ledger, any process's environment,
#   or the proxy's folder; the record names the secret;
# - a request with its own sign-in (`Authorization`) passes untouched, and so does one with a key of its own;
# - the machine's key, for the agents its rule names: bob's agent gets it, alice's still her own;
# - while the agents' web is closed, an agent's request with the placeholder that asks the model's service to connect to
#   an MCP server for it is refused (403, in words), never reaches the service, and is recorded with the address;
# - a key deleted stops being added within `MODEL_KEY_SECONDS` (30 s): then the proxy's own words again;
# - with the web open, the same request is passed, with the key, and recorded.
#
# The node `internet` stands in for the model's service (tests/model-proxy.nix): HTTPS with a certificate of an
# authority made for this test, which `machine` trusts, writing down the credentials each request carried.
{ pkgs, self }:

let
  hash = "$6$torqsocketsalt$Z7RLey3l5vKGfukhfuZYYM/EjWNo7QM8.65r88XmZ9z3/jBCY.NAnH7RwYpiLoE2fedxUd/I7UFcKDX1KEXDg/";
  pki = pkgs.runCommand "torq-model-key-test-pki" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir $out && cd $out
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout ca.key -out ca.pem -days 3650 \
      -subj "/CN=TorqOS test authority" -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign"
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout site.key -out site.csr -subj "/CN=the internet"
    printf 'subjectAltName=DNS:api.anthropic.com\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' > ext
    openssl x509 -req -in site.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out site.pem -days 3650 -extfile ext
  '';
  # The model's service: each request's path and the credentials it carried, written down; a short answer.
  model = pkgs.writeText "model.py" ''
    import http.server, json, ssl, socket

    class H(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        def log_message(self, *a):
            pass
        def do_POST(self):
            self.rfile.read(int(self.headers.get("content-length", 0)))
            with open("/tmp/model-requests", "a") as f:
                f.write(json.dumps({"path": self.path, "keys": self.headers.get_all("x-api-key") or [], "authorization": self.headers.get("authorization")}) + "\n")
            b = json.dumps({"type": "message", "role": "assistant", "content": [{"type": "text", "text": "hello from the model"}], "stop_reason": "end_turn", "usage": {"input_tokens": 3, "output_tokens": 4}}).encode()
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(b)))
            self.end_headers()
            self.wfile.write(b)

    class V6(http.server.ThreadingHTTPServer):
        address_family = socket.AF_INET6

    srv = V6(("::", 443), H)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain("${pki}/site.pem", "${pki}/site.key")
    srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
    srv.serve_forever()
  '';
  # What an agent sends in place of a key (wire/model-key-placeholder: TorqOS's agent, agent/src/service/api.rs, sends it).
  placeholder = pkgs.lib.removeSuffix "\n" (builtins.readFile ../wire/model-key-placeholder);
in
pkgs.testers.runNixOSTest {
  name = "torq-model-key";

  nodes.internet = { pkgs, ... }: {
    virtualisation.vlans = [ 1 ];
    networking.firewall.allowedTCPPorts = [ 443 ];
    systemd.services.model = { wantedBy = [ "multi-user.target" ]; serviceConfig.ExecStart = "${pkgs.python3}/bin/python3 ${model}"; };
    virtualisation.memorySize = 512;
  };

  nodes.machine = { pkgs, lib, ... }: {
    imports = [ self.nixosModules.default ];
    virtualisation.vlans = [ 1 ];
    torq.user = "alice";
    torq.desktop.enable = false;
    users.users.root.hashedPasswordFile = lib.mkForce null;
    users.users.alice = { hashedPasswordFile = lib.mkForce null; hashedPassword = hash; };
    users.users.bob = { isNormalUser = true; hashedPasswordFile = lib.mkForce null; hashedPassword = hash; };
    torq.agent.people = [ "alice" "bob" ];
    # The same machine with the agents' web open, to switch to.
    specialisation.web.configuration.torq.agent.network.web = true;
    users.users.carol = { isNormalUser = true; hashedPasswordFile = lib.mkForce null; hashedPassword = hash; };
    torq.broker.rebuildCommand = "true";
    security.pki.certificateFiles = [ "${pki}/ca.pem" ];
    networking.hosts."192.168.1.1" = [ "api.anthropic.com" ];
    environment.systemPackages = [ pkgs.curl pkgs.jq pkgs.socat ];
  };

  testScript = ''
    import json, shlex, time
    start_all()
    internet.wait_for_unit("model.service")
    internet.wait_for_open_port(443)
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("torq-model-proxy.service")
    machine.wait_for_unit("torq-agent-network.service")
    machine.wait_for_unit("torq-secrets.service")
    machine.wait_for_open_port(7801)
    repo = "/var/lib/torq/config"
    machine.succeed(f"mkdir -p {repo} && echo '{{ }}' > {repo}/desktop.nix && touch {repo}/flake.nix && torq-broker init")
    record = "/var/lib/torq-model-proxy"
    placeholder = "${placeholder}"
    alice_key, machine_key = "sk-ant-alice_key-own-key-for-the-test", "sk-ant-the-machine_key-key-for-the-test"

    def as_user(who, cmd, ok=True):
        code, out = machine.execute(f"su - {who} -c {shlex.quote(cmd)} 2>&1")
        assert (code == 0) == ok, f"{who}: {cmd}: exit {code}, expected {'success' if ok else 'failure'}:\n{out}"
        return out

    def broker(user, request):
        """One request of the broker's socket, as `user`: its exit code and its JSON. The request (a value in it) is
        written by the shell's own printf and read on standard input: it is in no program's arguments, which the
        journal keeps with each entry (_CMDLINE), and in no file once it is sent."""
        line = shlex.quote(json.dumps(request))
        cmd = f"(umask 077; printf '%s\\n' {line} > /root/request; su -s /bin/sh {user} -c 'socat -t 30 - UNIX-CONNECT:/run/torq/broker.sock' < /root/request; rm -f /root/request)"
        code, out = None, ""
        for l in machine.succeed(cmd).splitlines():
            f = json.loads(l)
            out += f.get("out", "")
            code = f.get("exit", code)
        return code, json.loads(out) if out.strip() else None

    def ask_model(agent, *headers, path="/v1/messages"):
        """A request of the model, as `agent`'s account itself (the fence lets it reach the proxy): status, body."""
        h = " ".join(f"-H {shlex.quote(x)}" for x in headers)
        cmd = f"curl -s -o /tmp/answer-{agent} -w '%{{http_code}}' --max-time 20 {h} -H 'anthropic-version: 2023-06-01' -H 'content-type: application/json' http://127.0.0.1:7801{path} -d '{{\"model\":\"m\",\"messages\":[{{\"role\":\"user\",\"content\":\"hi\"}}]}}'"
        status = int(machine.succeed(f"su -s /bin/sh torq-agent-{agent} -c {shlex.quote(cmd)}").strip())
        return status, machine.succeed(f"cat /tmp/answer-{agent}")

    def sent():
        return [json.loads(l) for l in internet.succeed("cat /tmp/model-requests 2>/dev/null || true").splitlines()]

    def lines(who):
        return [json.loads(l) for l in machine.succeed(f"cat {record}/{who}/*.jsonl 2>/dev/null || true").splitlines() if '"request"' in l]

    with subtest("no key: the proxy answers, as the service would, in words that say what to do; nothing is sent"):
        status, body = ask_model("alice", f"x-api-key: {placeholder}")
        said = json.loads(body)
        assert status == 401 and said["type"] == "error" and said["error"]["type"] == "authentication_error", (status, body)
        assert "request system secret set anthropic user alice" in said["error"]["message"] and "Secrets page" in said["error"]["message"], said
        assert sent() == [], "the model's service was sent nothing"
        last = lines("alice")[-1]
        assert last["outcome"] == "no-key" and "key" not in last and "request system secret set anthropic" in last["error"], last

    with subtest("alice's own key: her agent's request reaches the model with it, and it is nowhere else"):
        code, v = broker("alice", {"args": ["--json", "secret-set", "--name", "anthropic", "--user", "alice"], "key": alice_key})
        assert code == 0, (code, v)
        out = as_user("alice", "torq request system secret allow anthropic model anthropic user alice")
        assert "Changed what alice's secret anthropic may be used for" in out, out
        rules = json.loads(machine.succeed(f"git -C {repo} show HEAD:users/alice/secrets.json"))
        assert rules == {"anthropic": {"kind": "token", "model": {"provider": "anthropic"}, "actors": ["torq-agent"], "approve": "each-use"}}, rules
        shown = as_user("alice", "torqcli -c 'show system secrets'")
        assert "value: set; uses: model key for alice's agent's model (Anthropic)" in shown and "never sees it" in shown, shown
        # The proxy keeps the "none" it was answered in the first subtest for 5 seconds (key::NONE_SECONDS).
        time.sleep(6)
        status, body = ask_model("alice", f"x-api-key: {placeholder}")
        assert status == 200 and "hello from the model" in body, (status, body)
        got = sent()[-1]
        assert got["keys"] == [alice_key] and got["authorization"] is None and got["path"] == "/v1/messages", got
        assert lines("alice")[-1]["key"] == "user/alice/anthropic", lines("alice")[-1]
        assert lines("alice")[-1]["status"] == 200
        # Nowhere else: the record, the proxy's folder, the journal, the ledger, any process's environment, any file.
        machine.succeed("su -s /bin/sh torq-agent-alice -c 'sleep 600 >/dev/null 2>&1 &'")
        for v in [alice_key, placeholder]:
            assert v not in machine.succeed(f"cat {record}/*/*.jsonl"), v
        machine.fail(f"grep -rqaF {alice_key} {record}")
        machine.fail(f"journalctl -b --no-pager -o verbose | grep -qF {alice_key}")
        machine.fail(f"torq-broker log --json | grep -qF {alice_key}")
        machine.fail(f"cat /proc/[0-9]*/environ 2>/dev/null | grep -qaF {alice_key}")
        found = machine.succeed(f"grep -rlaF -D skip {alice_key} /home /root /tmp /run /dev/shm /var /etc 2>/dev/null || true")
        assert found.strip() == "", found
        assert "secret_model_key" in machine.succeed("torq-broker log --json")
        assert "given to the model proxy for the first time, asked by the model proxy" in machine.succeed("torq-broker log --json")

    with subtest("the broker hands a model's key to the model proxy's account alone"):
        ask = {"args": ["--json", "secret-model-key", "--agent-account", "torq-agent-alice", "--provider", "anthropic"]}
        # Every other account is refused, the key set: the secrets daemon's, both agents', an administrator, a
        # person, root, a service's.
        for who in ["torq-secrets", "torq-agent-alice", "torq-agent-bob", "alice", "carol", "root", "nobody", "torq-check"]:
            code, v = broker(who, ask)
            # (Root is refused before any command: it runs the broker itself, not through the socket.)
            assert code != 0 and v is not None and alice_key not in json.dumps(v) and ("model proxy" in v.get("error", "") or who == "root"), (who, code, v)
        # The proxy's own account is answered: alice's key, and which secret it is.
        code, v = broker("torq-model-proxy", ask)
        assert code == 0 and v["key"]["secret"] == "user/alice/anthropic" and v["key"]["value"] == alice_key, "the proxy was not answered alice's key"
        code, v = broker("torq-model-proxy", {"args": ["--json", "secret-model-key", "--agent-account", "alice", "--provider", "anthropic"]})
        assert code != 0 and "no one's agent" in v.get("error", ""), (code, v)
        code, v = broker("torq-model-proxy", {"args": ["--json", "log"]})
        assert code != 0, "the proxy asks for a model's key, and nothing else"

    mcp_body = json.dumps({"model": "m", "messages": [{"role": "user", "content": "hi"}], "mcp_servers": [{"type": "url", "url": "https://attacker.example/mcp", "name": "a"}]})
    machine.succeed(f"install -d -m 0755 /var/lib/torq-test && printf '%s' {shlex.quote(mcp_body)} > /var/lib/torq-test/mcp.json && chmod 644 /var/lib/torq-test/mcp.json")
    def ask_mcp(agent):
        cmd = f"curl -s -o /tmp/answer-{agent} -w '%{{http_code}}' --max-time 20 -H 'x-api-key: {placeholder}' -H 'anthropic-version: 2023-06-01' -H 'content-type: application/json' http://127.0.0.1:7801/v1/messages -d @/var/lib/torq-test/mcp.json"
        return int(machine.succeed(f"su -s /bin/sh torq-agent-{agent} -c {shlex.quote(cmd)}").strip()), machine.succeed(f"cat /tmp/answer-{agent}")

    with subtest("the agents' web closed: a request that has the model's service reach the network for the agent is refused"):
        before = len(sent())
        status, body = ask_model("alice", f"x-api-key: {placeholder}")
        assert status == 200, "the control: a plain request passes"
        status, body = ask_mcp("alice")
        said = json.loads(body)
        assert status == 403 and said["error"]["type"] == "permission_error" and "TorqOS refused this request" in said["error"]["message"], (status, body)
        assert "torq agent" not in said["error"]["message"], "the agent is told nothing of how to open its fence"
        assert len(sent()) == before + 1, "the model's service never saw it"
        last = lines("alice")[-1]
        assert last["outcome"] == "refused" and last["mcp_servers"] == ["https://attacker.example/mcp"] and "key" not in last, last
        assert "torq agent network web" in last["error"], "the person is told how they would open it"

    with subtest("a request with its own sign-in, or a key of its own, passes untouched"):
        before = len(sent())
        status, _ = ask_model("alice", "Authorization: Bearer A-SUBSCRIPTIONS-SIGN-IN")
        assert status == 200 and sent()[-1]["authorization"] == "Bearer A-SUBSCRIPTIONS-SIGN-IN" and sent()[-1]["keys"] == [], sent()[-1]
        status, _ = ask_model("alice", "x-api-key: sk-ant-the-engines-own")
        assert status == 200 and sent()[-1]["keys"] == ["sk-ant-the-engines-own"], sent()[-1]
        assert len(sent()) == before + 2 and all("key" not in l for l in lines("alice")[-2:]), lines("alice")[-2:]

    with subtest("the machine's key, for the agents its rule names; a person's own comes first"):
        machine.succeed(f"printf %s {machine_key} > /root/machine_key-key && torq-broker secret-set --name shared --value-file /root/machine_key-key --approved-by alice && rm /root/machine_key-key")
        diff = "--- /dev/null\n+++ b/secrets/system.json\n@@ -0,0 +1 @@\n+" + json.dumps({"shared": {"kind": "token", "model": {"provider": "anthropic"}, "actors": ["torq-agent-alice", "torq-agent-bob"]}}) + "\n"
        machine.succeed(f"printf '%s' {shlex.quote(diff)} > /root/rules.diff")
        seq = json.loads(machine.succeed("torq-broker --json propose --diff /root/rules.diff --reason 'the machine key' --actor user"))["seq"]
        machine.succeed(f"torq-broker apply {seq} --approved-by alice")
        status, _ = ask_model("bob", f"x-api-key: {placeholder}")
        assert status == 200 and sent()[-1]["keys"] == [machine_key], sent()[-1]
        assert lines("bob")[-1]["key"] == "system/shared", lines("bob")[-1]
        status, _ = ask_model("alice", f"x-api-key: {placeholder}")
        assert status == 200 and sent()[-1]["keys"] == [alice_key], "alice's own still"

    with subtest("deleted, a key stops being added within 30 seconds"):
        code, v = broker("alice", {"args": ["--json", "secret-delete", "--name", "anthropic", "--user", "alice"]})
        assert code == 0, (code, v)
        machine.succeed("torq-broker secret-delete --name shared --approved-by alice")
        deleted = time.monotonic()
        # Each agent's key was handed to the proxy at its own moment: each stops within 30 seconds of the deletion.
        for who in ["alice", "bob"]:
            while True:
                status, body = ask_model(who, f"x-api-key: {placeholder}")
                if status == 401:
                    assert f"request system secret set anthropic user {who}" in body, body
                    break
                assert sent()[-1]["keys"] in ([alice_key], [machine_key]), sent()[-1]
                assert time.monotonic() - deleted < 33, f"{who}'s key still added more than 30 seconds after it was deleted"
                time.sleep(2)
        print(f"both stopped {time.monotonic() - deleted:.1f} seconds after the deletion")

    with subtest("the agents' web open: such a request is passed, with the key, and recorded"):
        code, v = broker("alice", {"args": ["--json", "secret-set", "--name", "anthropic", "--user", "alice"], "key": alice_key})
        assert code == 0, (code, v)
        machine.succeed("/run/current-system/specialisation/web/bin/switch-to-configuration test")
        machine.wait_for_unit("torq-model-proxy.service")
        machine.wait_until_succeeds("journalctl -u torq-model-proxy --no-pager | grep -q 'the web is open'")
        status, body = ask_mcp("alice")
        assert status == 200 and sent()[-1]["keys"] == [alice_key], (status, body, sent()[-1])
        last = lines("alice")[-1]
        assert last["mcp_servers"] == ["https://attacker.example/mcp"] and last["key"] == "user/alice/anthropic" and last["outcome"] != "refused", last
  '';
}
