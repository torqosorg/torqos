# NixOS VM test: a local model for the agents (ADR-061) — llama.cpp's server as TorqOS's own unit, `torq-llm`, asked
# by the agents only through TorqOS's model proxy, which records it. Its model is a tiny one, stories260K (llama.cpp's
# own test model, MIT, 1.2 MB), fetched by Nix by its hash and added to the catalogue for this test alone (the
# catalogue is `torq.localModel.catalogue`, which no machine's configuration tree can set: modules/settings-fence.nix).
# The claims, each a subtest that fails if the claim breaks:
# - the setting is a closed set: the tree's schema offers TorqOS's names and nothing else, and torqcli refuses another;
# - an agent's request through the proxy (`POST /local/v1/chat/completions`) is answered by the local model, streamed
#   or whole, and recorded as alice's agent's, the model marked as the local one;
# - every other path under /local, and every other method, is refused in words, and recorded;
# - no agent connects to the model's socket itself: not as its account, not under `torq agent run` (hidden there),
#   not from its service (hidden there too); nor does another person; the model proxy's account does;
# - `torq-llm` has no network: its namespace has nothing but its loopback, and it reaches nothing a process outside
#   reaches; its unit allows unix sockets only, and its environment is empty;
# - TorqOS's own agent (ADR-064, `torq agent provider local`) asks it through the proxy and is answered (`torq ask`);
# - no agent proposes its model: a change to `torq agent local model` from alice's agent is refused by the broker.
# (No local model set, nothing of it exists: tests/model-proxy.nix and tests/agent-assertions.nix.)
{ pkgs, self }:

let
  hash = "$6$torqsocketsalt$Z7RLey3l5vKGfukhfuZYYM/EjWNo7QM8.65r88XmZ9z3/jBCY.NAnH7RwYpiLoE2fedxUd/I7UFcKDX1KEXDg/";
  stories = {
    title = "stories260K (a test's tiny model)";
    url = "https://huggingface.co/ggml-org/models-moved/resolve/499bc8821c6b12b4e53c5bffcb21ec206f212d81/tinyllamas/stories260K.gguf";
    sha256 = "270cba1bd5109f42d03350f60406024560464db173c0e387d91f0426d3bd256d";
    bytes = 1185376;
    licence = "MIT";
    # The agent's first question (its instructions and its tools) is a few thousand tokens; its file says 2048.
    context = 16384;
    contextKey = "llama.context_length";
    output = 64;
    memory = "1G";
    # Its file carries no chat template.
    template = "chatml";
  };
in
pkgs.testers.runNixOSTest {
  name = "torq-local-model";

  nodes.machine = { pkgs, lib, ... }: {
    imports = [ self.nixosModules.default ];
    virtualisation.memorySize = 3072;
    virtualisation.cores = 4;
    torq.user = "alice";
    torq.desktop.enable = false;
    users.users.root.hashedPasswordFile = lib.mkForce null;
    users.users.alice = { hashedPasswordFile = lib.mkForce null; hashedPassword = hash; };
    users.users.bob = { isNormalUser = true; hashedPasswordFile = lib.mkForce null; hashedPassword = hash; };
    torq.broker.rebuildCommand = "true";
    nix.settings.min-free = 0;
    # TorqOS's own agent asks the local model (ADR-064).
    torq.agent.provider = "local";
    # The catalogue's own two, and the test's tiny one.
    torq.localModel.catalogue.stories260k = stories;
    torq.agent.local.model = "stories260k";
    torq.agent.local.threads = 2;
    environment.systemPackages = [ pkgs.curl pkgs.jq pkgs.python3 pkgs.util-linux pkgs.iproute2 ];
  };

  testScript = ''
    import json, shlex
    start_all()
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("torq-broker.socket")
    machine.wait_for_unit("torq-model-proxy.service")
    machine.wait_for_unit("torq-agent-network.service")
    machine.wait_for_unit("torq-llm.service")
    machine.wait_until_succeeds("test -S /run/torq-llm/llm.sock", timeout=60)
    repo = "/var/lib/torq/config"
    machine.succeed(f"mkdir -p {repo} && echo '{{}}' > {repo}/desktop.json && touch {repo}/flake.nix && torq-broker init")
    record = "/var/lib/torq-model-proxy/alice"
    chat = "http://127.0.0.1:7801/local/v1/chat/completions"

    def as_user(user, cmd, ok=True):
        code, out = machine.execute(f"su - {user} -c {shlex.quote(cmd)} 2>&1")
        assert (code == 0) == ok, f"{user}: {cmd}: exit {code}, expected {'success' if ok else 'failure'}:\n{out}"
        return out

    def as_agent(cmd, ok=True):
        return as_user("alice", f"torq agent run -- sh -c {shlex.quote(cmd)}", ok)

    def lines():
        return [json.loads(l) for l in machine.succeed(f"cat {record}/*.jsonl 2>/dev/null || true").splitlines()]

    def local_lines():
        return [l for l in lines() if l["kind"] == "request" and l.get("local")]

    def ask(body, extra=""):
        return f"curl -s --max-time 120 {extra} -H 'content-type: application/json' -d {shlex.quote(json.dumps(body))} {chat}"

    with subtest("the setting is a closed set of TorqOS's names: the tree's schema, and torqcli at `set`"):
        values = json.loads(machine.succeed("jq -c '[.settings[] | select(.loc == [\"torq\", \"agent\", \"local\", \"model\"]) | .type.elem.values]' /etc/torq/nixos-schema.json"))
        assert values == [["qwen2.5-coder-1.5b-instruct-q4km", "qwen3-4b-instruct-2507-q4km", "stories260k"]], values
        out = as_user("alice", "torqcli -c 'configure; set torq agent local model https://example.org/m.gguf'", ok=False)
        assert "is not one of: qwen2.5-coder-1.5b-instruct-q4km, qwen3-4b-instruct-2507-q4km, stories260k" in out, out
        # What runs: the file from the store, with no way to fetch anything; its environment empty.
        pid = machine.succeed("systemctl show -P MainPID torq-llm").strip()
        cmdline = machine.succeed(f"tr '\\0' ' ' < /proc/{pid}/cmdline")
        assert "-m /nix/store/" in cmdline and "stories260k.gguf" in cmdline and "--offline" in cmdline and "--no-ui" in cmdline and "--no-slots" in cmdline and "--host /run/torq-llm/llm.sock" in cmdline, cmdline
        for never in ["-hf", "--hf-repo", "--model-url", "-mu ", "--tools", "--ui-mcp-proxy", "--props", "--slot-save-path", "--metrics"]:
            assert never not in cmdline, f"{never}: {cmdline}"
        assert machine.succeed(f"cat /proc/{pid}/environ | wc -c").strip() == "0", "its environment is empty (no LLAMA_ARG_*)"
        assert machine.succeed(f"stat -c '%U %G' /proc/{pid}").split() == ["torq-llm", "torq-llm"]

    with subtest("an agent's request through the proxy is answered by the local model and recorded, streamed or whole"):
        out = as_agent(ask({"model": "stories260k", "messages": [{"role": "system", "content": "Tell a story."}, {"role": "user", "content": "Once upon a time"}], "max_tokens": 16}, "-H 'x-session-affinity: ses_test1'"))
        whole = json.loads(out.strip().splitlines()[-1])
        said = whole["choices"][0]["message"]["content"]
        assert said and whole["usage"]["completion_tokens"] > 0, whole
        out = as_agent(ask({"model": "stories260k", "stream": True, "stream_options": {"include_usage": True}, "messages": [{"role": "user", "content": "The cat"}], "max_tokens": 16}, "-N"))
        assert "data: [DONE]" in out and '"delta"' in out, out
        mine = local_lines()
        assert len(mine) == 2, mine
        for l in mine:
            assert (l["agent"], l["person"], l["method"], l["path"], l["outcome"], l["status"], l["model"]) == ("torq-agent-alice", "alice", "POST", "/local/v1/chat/completions", "complete", 200, "stories260k"), l
            assert l["answer"] and l["answer"][0]["kind"] == "text" and l["answer"][0]["text"], l
            assert l.get("tokens", {}).get("output", 0) > 0, l
        assert mine[0]["new"][-1] == {"kind": "text", "text": "Once upon a time"} and mine[0]["system"]["text"] == "Tell a story.", mine[0]
        assert mine[0]["answer"][0]["text"] == said, "what was answered, as it was answered"
        assert mine[1]["new"] == [{"kind": "text", "text": "The cat"}], mine[1]
        # And alice reads it as hers, the model named as the one on this machine.
        shown = as_user("alice", "torqcli show system agent activity conversation ses_test1")
        assert "stories260k (the local model, on this machine)" in shown and "| Once upon a time" in shown, shown

    with subtest("every other path under /local, and every other method, is refused in words and recorded"):
        before = len(local_lines())
        for method, path in [("GET", "/local/v1/chat/completions"), ("GET", "/local/v1/models"), ("GET", "/local/health"), ("POST", "/local/completion"), ("POST", "/local/v1/completions"), ("POST", "/local/v1/messages"), ("POST", "/local/slots/0?action=save"), ("POST", "/local/props"), ("POST", "/local/lora-adapters"), ("POST", "/local/v1/responses"), ("POST", "/local/../v1/chat/completions")]:
            out = as_agent(f"curl -s --path-as-is -X {method} -w ' %{{http_code}}' -d '{{}}' http://127.0.0.1:7801{path}")
            assert out.strip().endswith(" 404") and "asked one way only, POST /local/v1/chat/completions" in out, f"{method} {path}: {out}"
        refused = local_lines()[before:]
        assert len(refused) == 11 and all(l["outcome"] == "refused" for l in refused), refused

    with subtest("no agent connects to the model's socket itself; another person neither; the model proxy does"):
        health = "curl -s --max-time 5 --unix-socket /run/torq-llm/llm.sock http://localhost/health"
        assert machine.succeed("stat -c '%a %U %G' /run/torq-llm").split() == ["2750", "torq-llm", "torq-model-proxy"]
        assert machine.succeed("stat -c '%a %U %G' /run/torq-llm/llm.sock").split() == ["770", "torq-llm", "torq-model-proxy"]
        # As alice's agent's account itself, outside every sandbox: the directory refuses it.
        code, out = machine.execute(f"su -s /bin/sh torq-agent-alice -c {shlex.quote(health)} 2>&1")
        assert code != 0 and "ok" not in out, f"alice's agent reached the model directly: {code} {out}"
        # Under `torq agent run`: not even there to see.
        as_agent("test -e /run/torq-llm/llm.sock", ok=False)
        as_agent(health, ok=False)
        # In the agent's service: hidden.
        assert "/run/torq-llm" in machine.succeed("systemctl show -P InaccessiblePaths torq-agent@alice.service")
        # Another person, and root's other services' accounts: no.
        as_user("bob", health, ok=False)
        code, out = machine.execute(f"setpriv --reuid nobody --regid nogroup --clear-groups {health} 2>&1")
        assert code != 0, out
        # The control: the model proxy's account reaches it (and root).
        out = machine.succeed(f"setpriv --reuid torq-model-proxy --regid torq-model-proxy --clear-groups {health}")
        assert "ok" in out, out

    with subtest("torq-llm has no network: nothing but its own loopback, and nothing outside reached"):
        pid = machine.succeed("systemctl show -P MainPID torq-llm").strip()
        links = machine.succeed(f"nsenter -t {pid} -n ip -o link").splitlines()
        assert len(links) == 1 and ": lo:" in links[0], links
        assert machine.succeed(f"readlink /proc/{pid}/ns/net") != machine.succeed("readlink /proc/1/ns/net")
        assert machine.succeed("systemctl show -P RestrictAddressFamilies torq-llm").strip() == "AF_UNIX"
        assert machine.succeed("systemctl show -P PrivateNetwork torq-llm").strip() == "yes"
        # A server of the machine's, on its own address: the control reaches it, the model's namespace does not.
        machine.succeed("(python3 -m http.server 8099 --bind 0.0.0.0 >/dev/null 2>&1 &)")
        machine.wait_for_open_port(8099)
        address = machine.succeed("ip -4 -o addr show dev eth1 | awk '{print $4}' | cut -d/ -f1").strip()
        machine.succeed(f"curl -s --max-time 5 -o /dev/null http://{address}:8099/")
        machine.fail(f"nsenter -t {pid} -n curl -s --max-time 5 -o /dev/null http://{address}:8099/")
        machine.fail(f"nsenter -t {pid} -n curl -s --max-time 5 -o /dev/null http://127.0.0.1:8099/")

    with subtest("TorqOS's own agent asks the local model through the proxy, and is answered"):
        assert json.loads(machine.succeed("cat /etc/torq/agent-service.json")) == {"provider": "local", "model": "stories260k", "endpoint": None, "journal": False, "historyDays": 30, "sessionsMax": 50, "proxyPort": 7801}
        before = len(local_lines())
        out = as_user("alice", "timeout 900 torq ask 'say hello'")
        theirs = [l for l in local_lines()[before:] if l["path"] == "/local/v1/chat/completions"]
        assert theirs and all(l["outcome"] == "complete" and l["status"] == 200 and l["model"] == "stories260k" for l in theirs), theirs
        assert all(l.get("session", "").startswith("torq-") for l in theirs), "TorqOS's conversation named: %s" % theirs
        assert any(any(i["kind"] == "text" and "say hello" in i["text"] for i in l["new"]) for l in theirs), theirs
        assert any(l["answer"] for l in theirs), theirs
        assert not [l for l in lines() if l["kind"] == "request" and not l.get("local")], "nothing asked of another model's service"
        print("the agent's requests to the local model:", [(l["ms"], l["tokens"], l["sent"]) for l in theirs])

    with subtest("no agent proposes its model: the broker refuses a change to torq agent local model from alice's agent"):
        out = as_user("alice", "torq agent run -- torqcli -c " + shlex.quote('configure; set torq agent local model qwen3-4b-instruct-2507-q4km; commit comment "a bigger model"'), ok=False)
        print(out)
        assert "torq.agent.local.model" in out and "may not change" in out, out
  '';
}
