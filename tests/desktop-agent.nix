# NixOS VM test: the person's agent on the desktop (ADR-051 4, steps 3 and 4). After alice logs in to COSMIC, the
# agent's applet, `torq-agent-applet`, runs in her panel without anyone adding it — org.torqos.Agent is in
# the panel's default right after TorqOS's own applet; the agent's window, "TorqOS Agent", is in the menu;
# the applet's looking never starts her agent's service (only asking does); the client every UI shares
# reaches her own service from her session (`torq-agent-ui --check`) and says what it remembers; someone
# with no agent is told so; and the window is one a person — started again, the one open stays the only one.
# Step 4's entry points: `ask` in the login shell, the launcher's plugin where pop-launcher looks, a crash offered
# with nothing sent until the person asks, Super+Shift+A opening the window (Super+A still the App Library's). The
# agent is TorqOS's own (ADR-064), asking a stand-in model (tests/stand-in-model.nix) through the model proxy.
{ pkgs, self }:

let
  # The owner's password, `torq-desktop`, as the broker keeps it (modules/accounts.nix).
  hash = "$6$torqtestsalt$wXsKSX3z/kTvGvAzmdrks4iI95ZmWWtQgfYUMV/OEbQ7h7HZxSpMJYh0hvWPma/izeabeQYfkEhhQhWA52xbE1";
  model = import ./stand-in-model.nix { inherit pkgs; };
in
pkgs.testers.runNixOSTest {
  name = "torq-desktop-agent";
  # The desktop sets nixpkgs.overlays (COSMIC from its own nixpkgs), so the nodes build their own package set.
  node.pkgsReadOnly = false;

  nodes.internet = model.internet;

  nodes.machine = { lib, ... }: {
    imports = [ self.nixosModules.default model.machine ];
    torq.user = "alice";
    torq.desktop.enable = true;
    torq.desktop.dimInsteadOfSuspend = true;
    nixpkgs.hostPlatform = pkgs.stdenv.hostPlatform.system;
    users.users.root.hashedPasswordFile = lib.mkForce null;
    virtualisation.memorySize = 4096;
    # COSMIC drawn in software on one core is slower than this test's waits (the check host, 2026-12-18: it timed
    # out there, as tests/desktop.nix and tests/desktop-defaults.nix did); a desktop has more than one.
    virtualisation.cores = 4;
    torq.broker.rebuildCommand = "true";
    # alice's agent: TorqOS's own, asking Anthropic's model (the stand-in).
    torq.agent.people = [ "alice" ];
    torq.agent.provider = "anthropic";
    torq.agent.model = "stand-in-model";
  };

  testScript = ''
    import json, shlex
    start_all()
    machine.wait_for_unit("multi-user.target")
    machine.succeed("install -d -m 700 /var/lib/torq/secrets/passwords"
                    " && echo '${hash}' > /var/lib/torq/secrets/passwords/alice"
                    " && /run/current-system/activate")
    repo = "/var/lib/torq/config"
    machine.succeed(f"mkdir -p {repo} && echo '{{}}' > {repo}/desktop.json && touch {repo}/flake.nix && torq-broker init")
    unit = "torq-agent@alice.service"

    def in_session(cmd, ok=True):
        # A program of alice's desktop session, as an application is: in her user manager.
        code, out = machine.execute(f"systemd-run --user --machine=alice@ --pipe --wait --quiet /bin/sh -c {shlex.quote(cmd)}")
        assert (code == 0) == ok, f"{cmd}: exit {code}:\n{out}"
        return out

    with subtest("the owner logs in to COSMIC"):
        machine.wait_for_unit("graphical.target", timeout=180)
        machine.wait_until_succeeds("pgrep -u cosmic-greeter -f cosmic-greeter", timeout=60)
        # greetd draws the password field some seconds after the greeter starts: typed again if it was early.
        for attempt in range(4):
            machine.sleep(15)
            machine.send_chars("torq-desktop\n", delay=0.2)
            if machine.execute("timeout 60 sh -c 'until pgrep -u alice -fx cosmic-panel; do sleep 2; done'")[0] == 0:
                break
        machine.wait_until_succeeds("pgrep -u alice -fx cosmic-panel", timeout=30)

    with subtest("the agent's applet is in the default panel, right after TorqOS's, running without anyone adding it"):
        wings = machine.succeed("cat /run/current-system/sw/share/cosmic/com.system76.CosmicPanel.Panel/v1/plugins_wings")
        assert '"org.torqos.Applet", "org.torqos.Agent", "com.system76.CosmicAppletInputSources"' in wings, wings
        machine.succeed("grep -qx X-CosmicApplet=true /run/current-system/sw/share/applications/org.torqos.Agent.desktop")
        machine.wait_until_succeeds("pgrep -u alice -fx torq-applet", timeout=60)
        machine.wait_until_succeeds("pgrep -u alice -fx torq-agent-applet", timeout=60)
        machine.sleep(10)
        machine.screenshot("panel")

    with subtest("the agent's window is in the menu"):
        entry = machine.succeed("cat /run/current-system/sw/share/applications/org.torqos.AgentWindow.desktop")
        assert "Name=TorqOS Agent" in entry and "Exec=torq-agent-ui" in entry and "NoDisplay" not in entry, entry
        machine.succeed("test -x /run/current-system/sw/bin/torq-agent-ui")
        # The desktop's text editor, which the Agent page opens a person's instructions for their agent in.
        machine.succeed("test -x /run/current-system/sw/bin/cosmic-edit")

    with subtest("the applet's looking does not start the agent: only asking does"):
        # It has looked (every 10 s) for well over a minute of the session by now: it runs, so it has had its looks
        # (that it ran is the evidence; the look itself leaves no trace by design, so none can be shown).
        machine.sleep(25)
        machine.succeed("pgrep -u alice -f torq-agent-applet")
        assert machine.succeed(f"systemctl show -P ActiveState {unit}").strip() == "inactive"

    with subtest("from her session, the client the UIs share reaches her own agent"):
        out = in_session("torq-agent-ui --check")
        assert out.splitlines()[0] == "Idle · no conversation yet", out
        # What answers is said: the model, and that what it reads leaves the machine.
        assert "stand-in-model via Anthropic" in out, out
        assert machine.succeed(f"ps -o user= -p $(systemctl show -P MainPID {unit})").strip() == "torq-agent-alice"
        # No key yet: the same client says so, with what to do; the machine's key is set (as an administrator would).
        code, out = machine.execute("su - alice -c 'torq ask hello' 2>&1")
        assert code != 0 and "request system secret set anthropic user alice" in out, out
        machine.succeed("printf %s sk-ant-desktop-test-key > /root/key && torq-broker secret-set --name shared --value-file /root/key --approved-by alice && rm /root/key")
        diff = "--- /dev/null\n+++ b/secrets/system.json\n@@ -0,0 +1 @@\n+" + json.dumps({"shared": {"kind": "token", "model": {"provider": "anthropic"}, "actors": ["torq-agent-alice"]}}) + "\n"
        machine.succeed(f"printf '%s' {shlex.quote(diff)} > /root/rules.diff")
        seq = json.loads(machine.succeed("torq-broker --json propose --diff /root/rules.diff --reason 'the machine key' --actor user"))["seq"]
        machine.succeed(f"torq-broker apply {seq} --approved-by alice")
        # (The proxy keeps the "none" it was answered for 5 seconds.)
        machine.sleep(6)
        assert in_session("torq ask hello").strip() == "Hello alice."
        assert in_session("torq-agent-ui --check").splitlines()[0] == "Idle · a conversation of 1 question"
        # The Agent page's Forget is a torqcli line: through her own socket, and the count says so.
        assert "The conversation is deleted." in in_session("torqcli request system agent forget")
        assert in_session("torq-agent-ui --check").splitlines()[0] == "Idle · no conversation yet"

    with subtest("conversations: torqcli lists, names and deletes them; the window draws the sidebar; the applet opens the window"):
        mem = "/var/lib/torq-agent-memory/alice"
        listed = in_session("torqcli show system agent sessions")
        assert "at most 50 conversations (the setting `torq.agent.sessions.max`)" in listed, listed
        first = machine.succeed(f"cat {mem}/current").strip()
        assert f"* {first}" in listed, listed
        assert "A new conversation." in in_session("torqcli request system agent new")
        second = machine.succeed(f"cat {mem}/current").strip()
        assert second != first
        assert in_session("torq ask hello").strip() == "Hello alice."
        assert in_session("torq-agent-ui --check").splitlines()[0] == "Idle · a conversation of 1 question"
        in_session(f"torqcli request system agent rename {second} 'A desktop test'")
        listed = in_session("torqcli show system agent sessions")
        assert f"* {second}" in listed and "A desktop test" in listed and "1 question" in listed, listed
        # The proxy's record groups what was asked by conversation: the asked-in one is in it, its naming call
        # too; the empty one it replaced was never asked in.
        seen = set()
        for line in machine.succeed("cat /var/lib/torq-model-proxy/alice/*.jsonl 2>/dev/null || true").splitlines():
            r = json.loads(line)
            if r.get("kind") == "request" and r.get("session"):
                seen.add(r["session"])
        assert second in seen, seen
        assert "deleted" in in_session(f"torqcli request system agent delete {first}")
        listed = in_session("torqcli show system agent sessions")
        assert first not in listed and second in listed, listed
        # The window, with its sidebar: the current conversation's name, and the one kept besides it.
        display = machine.succeed("ls /run/user/$(id -u alice) | grep -x 'wayland-[0-9]*' | head -1").strip()
        machine.succeed(f"systemd-run --user --machine=alice@ --quiet --unit=agent-sessions --setenv=WAYLAND_DISPLAY={display} /run/current-system/sw/bin/torq-agent-ui")
        machine.sleep(12)
        machine.succeed("pgrep -u alice -f 'bin/torq-agent-ui$'")
        machine.screenshot("window-sessions")
        machine.succeed("pkill -u alice -f 'bin/torq-agent-ui$'")

    with subtest("someone with no agent is told so, and reaches no one's"):
        # (Not a second person: COSMIC's greeter would no longer open on alice.)
        code, out = machine.execute("su -s /bin/sh nobody -c 'torq-agent-ui --check' 2>&1")
        assert code != 0 and "The agent is not set up for you" in out, out

    with subtest("step 4: the terminal's ask, in the login shell"):
        out = machine.succeed("su - alice -c \"zsh -i -c 'alias ask'\" 2>/dev/null")
        assert "noglob torq ask" in out, out
        # Alone, it reads one line as the question: nothing in it is the shell's.
        out = machine.succeed("echo 'why is $HOME * here?' | su - alice -c 'torq ask'")
        assert out.strip() == "Hello alice.", out

    with subtest("step 4: the launcher's plugin is where pop-launcher looks, and offers the question"):
        ron = machine.succeed("cat /etc/pop-launcher/plugins/torq-agent/plugin.ron")
        assert 'bin: (path: "/run/current-system/sw/bin/torq-agent-launcher")' in ron and 'regex: "^(ask )"' in ron, ron
        machine.succeed("test -x /run/current-system/sw/bin/torq-agent-launcher")
        said = machine.succeed("printf '%s\\n' '{\"Search\":\"ask why is it slow?\"}' '\"Exit\"' | su - alice -c torq-agent-launcher")
        assert "Ask your agent: why is it slow?" in said, said

    with subtest("step 4: a crash is offered, and nothing reaches the agent until the person asks"):
        machine.wait_until_succeeds("systemctl --user --machine=alice@ is-active torq-crash-watch.service", timeout=60)
        before = in_session("torq-agent-ui --check").splitlines()[0]
        # A crash anyone can write to the journal (its COREDUMP_ fields are the sender's words): never offered.
        # (echo, not printf: systemd would read a % in a unit's command line as its own.)
        fields = ["MESSAGE_ID=fc2e22bc6ee647b6b90729ab34a250b1", "COREDUMP_UID=1000", "COREDUMP_PID=1", "COREDUMP_EXE=/forged/exe", "COREDUMP_SIGNAL_NAME=SIGSEGV", "MESSAGE=forged"]
        forge = "{ " + "; ".join(f"echo {f}" for f in fields) + "; } | logger --journald"
        in_session(forge)
        # (grep -c reads to the end: a grep -q that leaves early breaks the pipe, and the test's shell has pipefail.)
        # Waited for, not slept on: on the check host on 2026-12-18 it was not in the journal five seconds after.
        machine.wait_until_succeeds("journalctl --no-pager COREDUMP_EXE=/forged/exe | grep -c forged > /dev/null", timeout=60)
        # ($$$$: systemd makes $$ of it, the shell's own pid. Its exit status is not what is checked: the watcher's word is.)
        machine.execute("systemd-run --user --machine=alice@ --pipe --wait --quiet /bin/sh -c 'ulimit -c unlimited; kill -SEGV $$$$'")
        # By the name it logs under (its unit runs bin/torq-crash-watch and names no other), not by its unit: journald
        # looks a line's unit up when it reads the line, and may find none (tests/desktop-defaults.nix, 2026-12-18).
        machine.wait_until_succeeds("journalctl --no-pager -t torq-crash-watch | grep -c 'torq-crash-watch: offered: ' > /dev/null", timeout=90)
        machine.sleep(5)
        watched = machine.succeed("journalctl --no-pager -t torq-crash-watch")
        assert "asked about pid" not in watched, watched
        assert "/forged/exe" not in watched, watched
        # Nothing handed to the window, and the agent asked nothing.
        machine.fail("ls /run/user/$(id -u alice)/torq-agent/ask-* 2>/dev/null")
        assert in_session("torq-agent-ui --check").splitlines()[0] == before

    with subtest("step 4: Super+Shift+A opens the agent's window, a default of COSMIC's shortcuts; Super+A stays the App Library's"):
        # In COSMIC's `defaults` key, which cosmic-comp merges under a person's own `custom` (tests/desktop-defaults.nix
        # has a person with one); not in the system's `custom`, which a person's own file replaces whole.
        machine.fail("test -e /run/current-system/sw/share/cosmic/com.system76.CosmicSettings.Shortcuts/v1/custom")
        defaults = machine.succeed("cat /run/current-system/sw/share/cosmic/com.system76.CosmicSettings.Shortcuts/v1/defaults")
        assert '(modifiers: [Super, Shift], key: "a"): Spawn("/run/current-system/sw/bin/torq-agent-ui")' in defaults, defaults
        assert '(modifiers: [Super], key: "a"): System(AppLibrary)' in defaults
        assert defaults.count('[Super, Shift], key: "a"') == 1, "Super+Shift+A was free in COSMIC's own defaults: ours is the only one"
        machine.send_key("meta_l-shift-a")
        machine.wait_until_succeeds("pgrep -u alice -f 'bin/torq-agent-ui$'", timeout=60)
        machine.sleep(5)
        machine.screenshot("agent-key")
        machine.succeed("pkill -u alice -f 'bin/torq-agent-ui$'")
        machine.wait_until_fails("pgrep -u alice -f 'bin/torq-agent-ui$'", timeout=30)

    with subtest("the agent's window: one a person"):
        display = machine.succeed("ls /run/user/$(id -u alice) | grep -x 'wayland-[0-9]*' | head -1").strip()
        def window(name):
            machine.succeed(f"systemd-run --user --machine=alice@ --quiet --unit={name} --setenv=WAYLAND_DISPLAY={display} /run/current-system/sw/bin/torq-agent-ui")
        def state(name):
            return machine.succeed(f"systemctl --user --machine=alice@ show -P ActiveState {name}.service").strip()
        def log(name):
            return machine.execute(f"journalctl --no-pager _SYSTEMD_USER_UNIT={name}.service | tail -20")[1]
        window("agent-window")
        machine.sleep(10)
        assert state("agent-window") == "active", log("agent-window")
        machine.screenshot("window")
        # Started again (as the applet's Open does): it hands over to the one open and ends.
        window("agent-window-again")
        machine.wait_until_succeeds("test \"$(systemctl --user --machine=alice@ show -P ActiveState agent-window-again.service)\" != active", timeout=30)
        # It handed over (the first was activated), and ended well: not merely ended.
        machine.wait_until_succeeds("journalctl --no-pager _SYSTEMD_USER_UNIT=agent-window.service | grep -c 'started again: this window raised' > /dev/null", timeout=30)
        # (A transient unit that ended well is gone, inactive; one that failed stays, failed.)
        assert state("agent-window-again") == "inactive", log("agent-window-again")
        assert state("agent-window") == "active", log("agent-window")
        print(log("agent-window-again"))
  '';
}
