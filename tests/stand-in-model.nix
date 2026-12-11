# The model's service, standing in for the VM tests of TorqOS's own agent (ADR-064): a node `internet` that answers
# as api.anthropic.com over HTTPS, with a certificate of an authority made for the test, which the machine trusts
# (as tests/model-proxy.nix and tests/model-key.nix do). So a question really goes agent -> torq-model-proxy (which
# adds the key and records it) -> this; nothing in the agent is told where the model is but the proxy.
#
# It speaks Anthropic's Messages API (`POST /v1/messages`), answering whole JSON, or a stream of events where the
# question is `stream`. Each request is written down whole in /tmp/model-requests on `internet`: its path, the key and
# version it came with, TorqOS's conversation header, and its body (the system prompt, the messages, the tools).
#
# What it answers is scripted by the last line of the person's question (the turn's tool results are counted, so a
# question with tools is a few requests: one tool call each, then the answer):
#   hello             "Hello <person>." (the person read from the system prompt)
#   stream            "Streamed hello.", as a stream of events
#   remember?         whether `hello` was asked earlier in this conversation
#   instructions?     the person's standing instructions as the system prompt carries them, or "No instructions."
#   attached?         what the person attached, or "Nothing attached."
#   run: <command>    run_command, then the command's output as the answer
#   read: <path>      read_file, then "Read: <what the tool said>"
#   edit: <path> | <old> | <new>   edit_file, then "Edit: <what the tool said>"
#   alarms            show_alarms, then "Alarms: <its first line>"
#   install htop      propose_change (htop in the person's packages), then "Proposed: <what the tool said>"
#   everything        run_command, read_file of ~/notes.txt, propose_change, then the three results as a JSON list
#   fail              an error of the model's service (HTTP 500)
{ pkgs }:

let
  pki = pkgs.runCommand "torq-stand-in-model-pki" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir $out && cd $out
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout ca.key -out ca.pem -days 3650 \
      -subj "/CN=TorqOS test authority" -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign"
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout site.key -out site.csr -subj "/CN=the internet"
    printf 'subjectAltName=DNS:api.anthropic.com\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' > ext
    openssl x509 -req -in site.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out site.pem -days 3650 -extfile ext
  '';
  server = pkgs.writeText "stand-in-model.py" ''
    import http.server, json, re, socket, ssl

    HEAD = "[Standing instructions from the person this agent works for]"
    ATTACHED = "[Attached context]"

    def script(question, system):
        m = re.search(r"internal system agent for ([a-z_][a-z0-9_-]*)", system)
        person = m.group(1) if m else "?"
        ask = question.strip().split("\n")[-1]
        if ask.startswith("run: "):
            return [("run_command", {"command": ask[5:]})], lambda r: r[0]
        if ask.startswith("read: "):
            return [("read_file", {"path": ask[6:], "reason": "the test asks"})], lambda r: "Read: " + r[0]
        if ask.startswith("edit: "):
            path, old, new = ask[6:].split(" | ")
            return [("edit_file", {"path": path, "old_text": old, "new_text": new, "reason": "the test asks"})], lambda r: "Edit: " + r[0]
        if ask == "alarms":
            return [("show_alarms", {})], lambda r: "Alarms: " + (r[0].splitlines() or [""])[0]
        propose = ("propose_change", {"reason": "htop for " + person, "set": [{"path": "users " + person + " packages", "value": "htop"}]})
        if ask == "install htop":
            return [propose], lambda r: "Proposed: " + r[0]
        if ask == "everything":
            return [("run_command", {"command": "id -un"}), ("read_file", {"path": "~/notes.txt", "reason": "to see your notes"}), propose], lambda r: json.dumps(r)
        return [], lambda r: None

    def answer(body):
        msgs = body["messages"]
        system = body.get("system", "")
        # The question: the last message of the person's own words (a tool's result is a list of blocks).
        at = max(i for i, m in enumerate(msgs) if m["role"] == "user" and isinstance(m["content"], str))
        question = msgs[at]["content"]
        results = []
        for m in msgs[at + 1:]:
            if m["role"] == "user" and isinstance(m["content"], list):
                results += [b["content"] if isinstance(b["content"], str) else json.dumps(b["content"]) for b in m["content"] if b.get("type") == "tool_result"]
        earlier = [m["content"].strip().split("\n")[-1] for m in msgs[:at] if m["role"] == "user" and isinstance(m["content"], str)]
        ask = question.strip().split("\n")[-1]
        steps, final = script(question, system)
        if len(results) < len(steps):
            name, args = steps[len(results)]
            return [{"type": "tool_use", "id": "toolu_%d" % len(results), "name": name, "input": args}]
        text = final(results)
        if text is None:
            if ask == "remember?":
                text = "You said hello." if "hello" in earlier else "I remember nothing."
            elif ask == "instructions?":
                text = "Told: " + system.split(HEAD + "\n", 1)[1] if HEAD in system else "No instructions."
            elif ask == "attached?":
                text = "Attached: " + question.split(ATTACHED + "\n", 1)[1].rsplit("\n\n", 1)[0] if question.startswith(ATTACHED) else "Nothing attached."
            elif ask == "stream":
                text = "Streamed hello."
            else:
                m = re.search(r"internal system agent for ([a-z_][a-z0-9_-]*)", system)
                text = "Hello %s." % (m.group(1) if m else "?")
        return [{"type": "text", "text": text}]

    class H(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        def log_message(self, *a):
            pass
        def send(self, status, kind, data):
            self.send_response(status)
            self.send_header("content-type", kind)
            self.send_header("content-length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        def do_POST(self):
            raw = self.rfile.read(int(self.headers.get("content-length", 0)))
            try:
                body = json.loads(raw)
            except ValueError:
                body = None
            with open("/tmp/model-requests", "a") as f:
                f.write(json.dumps({"path": self.path, "keys": self.headers.get_all("x-api-key") or [], "authorization": self.headers.get("authorization"),
                                    "version": self.headers.get("anthropic-version"), "session": self.headers.get("x-torq-session"), "body": body}) + "\n")
            if self.path != "/v1/messages" or not isinstance(body, dict) or not body.get("messages"):
                return self.send(404, "application/json", json.dumps({"type": "error", "error": {"type": "not_found_error", "message": "not here"}}).encode())
            question = [m for m in body["messages"] if m["role"] == "user" and isinstance(m["content"], str)][-1]["content"]
            if question.strip().split("\n")[-1] == "fail":
                return self.send(500, "application/json", json.dumps({"type": "error", "error": {"type": "api_error", "message": "the stand-in model failed on purpose"}}).encode())
            content = answer(body)
            stop = "tool_use" if content[0]["type"] == "tool_use" else "end_turn"
            if content[0]["type"] == "text" and content[0]["text"] == "Streamed hello.":
                events = [
                    {"type": "message_start", "message": {"usage": {"input_tokens": 7, "output_tokens": 1}}},
                    {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}},
                    {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Streamed "}},
                    {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "hello."}},
                    {"type": "content_block_stop", "index": 0},
                    {"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 3}},
                    {"type": "message_stop"},
                ]
                self.send_response(200)
                self.send_header("content-type", "text/event-stream")
                self.send_header("transfer-encoding", "chunked")
                self.end_headers()
                for e in events:
                    data = ("event: %s\ndata: %s\n\n" % (e["type"], json.dumps(e))).encode()
                    self.wfile.write(b"%x\r\n%s\r\n" % (len(data), data))
                    self.wfile.flush()
                self.wfile.write(b"0\r\n\r\n")
                return
            self.send(200, "application/json", json.dumps({"id": "msg_test", "type": "message", "role": "assistant", "model": body.get("model"), "content": content,
                                                           "stop_reason": stop, "usage": {"input_tokens": 3, "output_tokens": 4}}).encode())

    class V6(http.server.ThreadingHTTPServer):
        address_family = socket.AF_INET6

    srv = V6(("::", 443), H)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain("${pki}/site.pem", "${pki}/site.key")
    srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
    srv.serve_forever()
  '';
in
{
  inherit pki server;
  # The node: name it `internet` (the first node by name, so 192.168.1.1 on the test's network).
  internet = { pkgs, ... }: {
    virtualisation.vlans = [ 1 ];
    networking.firewall.allowedTCPPorts = [ 443 ];
    systemd.services.model = { wantedBy = [ "multi-user.target" ]; serviceConfig.ExecStart = "${pkgs.python3}/bin/python3 ${server}"; };
    virtualisation.memorySize = 512;
  };
  # What the machine needs to reach it: the network, the test's authority trusted, the model's name at `internet`.
  machine = {
    virtualisation.vlans = [ 1 ];
    security.pki.certificateFiles = [ "${pki}/ca.pem" ];
    networking.hosts."192.168.1.1" = [ "api.anthropic.com" ];
  };
}
