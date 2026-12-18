# TorqOS harness as a system

**The plan, and where it stands.** Decided by the owner on 2026-11-15 (ADR-055). This file is the one
place that says what is being built, in which order, and what is done. A session that picks the work up
reads this first and does the next unchecked step; it does not start something that is not here. A
change of plan is written here first, with its date and the owner's word.

## What it is

TorqOS does not write an AI agent. The person chooses one that already exists (Claude Code first, then
opencode) and it becomes **the machine's agent**: every place in TorqOS that offers AI (the agent's
window and panel applet, the launcher's `ask`, Super+Shift+A, a crash's offer, "Ask the agent" in TorqOS
Settings, `torq ask` at a terminal) reaches that one agent.

TorqOS is the system around it. Four parts:

1. **The fence** (exists). The agent runs as an account of its own, `torq-agent-<person>`, in a sandbox:
   it sees its own home and the folders the person shares, not the person's home. It cannot change the
   system; it can propose a change, which the person approves, and which is ledgered and reversible.
2. **TorqOS as tools** (exists: `torq-mcp`). The agent reads the configuration, the journal, the
   hardware and the ledger, and proposes changes, through tools TorqOS gives it.
3. **The bridge** (new). A small service that hands a question from the desktop to the engine and
   brings the answer back as it is written. It decides nothing.
4. **The model proxy** (new). Every request the engine makes to its model goes through a TorqOS
   service on the machine, which records it: who, when, which model, how much, what was asked and what
   the agent had read. This is the audit of AI on the machine, whatever the engine is.

What is removed (done, phase 2): TorqOS's own agent loop (`torq-doctor`, its prompts, its model client), the
one-shot `torq doctor`, the model settings under `torq agent doctor`, and the second account
`torq-resident-<person>`. Breaking changes are accepted: TorqOS has no users yet.

## Why (the owner, 2026-11-15)

"I wanted Claude Code to be the agent … anywhere in the system if I use AI it is defaulting to that
Torq Agent, which IS Claude Code or Codex or Kimi Code, whatever the user sets up." And of TorqOS's own
loop: "it damn well better be the best in the world to justify losing Claude Code." It is not, and it
should not try to be: Claude Code, opencode and the others will keep getting better without us. What
no engine can give itself is a machine where it can be given real work safely. That is TorqOS's part.

## Facts checked before the plan was written (2026-11-15)

Tried on the check host with Claude Code 2.1.316:

- Claude Code on a **subscription login works through a plain local proxy** named by
  `ANTHROPIC_BASE_URL=http://127.0.0.1:<port>`. The proxy saw `POST /v1/messages?beta=true` with the
  login's token passing through, the answer streamed back (`text/event-stream`), and each request
  carried `x-claude-code-session-id`.
- **One long-lived headless session works**: `claude -p --input-format stream-json --output-format
  stream-json --verbose`, one question per line on its input. It kept the conversation between
  questions, ran a tool, and reported each step as a line of JSON (`system`/`init`, `assistant`,
  `user` with the tool's result, a final `result` with usage and cost).

From Anthropic's documentation (read 2026-11-15; pages under `code.claude.com/docs/en/`):

- A gateway must pass `anthropic-version`, `anthropic-beta` and `Authorization` through unchanged and
  must not buffer the stream or rewrite the body (`llm-gateway-protocol`). So the proxy is a
  byte-for-byte relay that also writes a record; it never edits a request.
- With an **API key** the proxy may hold the key and add it, so the agent's account never has it
  (`llm-gateway`). Not tried here: there is no API key on the check host.
- Settings in `/etc/claude-code/managed-settings.json` cannot be overridden by the account
  (`managed-settings`). They apply to every account on the machine that runs Claude Code.
- WebFetch runs on the machine and needs the open web; WebSearch runs at Anthropic (`tools-reference`).
- Login and token refresh go to `platform.claude.com`, not through the base URL (`network-config`).
- There is no Rust SDK; the documented way from another language is to run the CLI (`agent-sdk`).
  Claude Code does not speak the Agent Client Protocol itself; the adapter needs Node.

opencode (from its documentation and source, read 2026-11-15; nothing run):

- A provider's `baseURL` can be a local address; an API key or a local model (Ollama, llama.cpp) is
  configured there. It cannot use a Claude subscription.
- `opencode acp` speaks the Agent Client Protocol on its standard input and output, with permission
  requests sent to the client. `/etc/opencode` holds configuration and (version 2) policies the
  account cannot override.
- Two generations exist: version 1 in NixOS 26.05, version 2 (2026-10-27, not compatible) in
  nixos-unstable. The NixOS 26.05 build does not start on the check host (no AVX2).

## Anthropic's terms: what the design must respect

This is a reading of Anthropic's published pages, not legal advice. `legal-and-compliance` says a
product may not offer Claude.ai login of its own, may not route requests through a person's plan on
their behalf, and may not "collect, store, or intermediate Claude.ai credentials"; it also says nothing
there prevents "an end user from signing in to the unmodified Claude Code binary with their own Claude
subscription, including where a platform hosts Claude Code". The support article "Use the Claude Agent
SDK with your Claude plan" (updates of 2026-06-15 and 2026-10-07) says `claude -p` still draws from the
subscription's limits. From that, four rules:

1. TorqOS never ships Claude Code. The person installs it (`torq agent tools`), unmodified, and signs
   in themselves, in the agent's account.
2. The proxy passes a subscription's token through and never stores it. No record holds an
   `Authorization` or `x-api-key` value.
3. TorqOS does not remove or restrict a way of signing in.
4. The agent answers the person when the person asks. Work nobody asked for, run in the background on
   a subscription, is not built.

## The phases

Each phase is one chunk: built in small commits on its branch, every diff read by the controller, read
again by an independent reader **as a person using the system would** (nothing hidden, every command
and message understandable to someone who is not a programmer), unit tests seen failing first, and
**one** full check on the check host at the end of the phase, not before. No `unsafe`, no dead code.

### Phase 1: the engine answers
The person sets the engine, and the desktop's AI is Claude Code.

- [x] `torq agent engine claude-code` in the configuration tree (one engine per machine to begin with).
- [x] The agent's service becomes the bridge: it runs the engine as `torq-agent-<person>` in the same
      sandbox `torq agent run` uses, as one long-lived session, and speaks the same socket protocol to
      the window, the applet and `torq ask` as today (ask, stop, status, forget).
- [x] What the person sees for each step: the answer as it is written (a message at a time), each tool
      by a plain name ("ran a command", "read a file", "looked at the configuration"), a proposal with
      **Review**. (Built and unit-tested; the window and the applet are type-checked, not looked at.)
- [x] Not signed in, or Claude Code not installed: the window says so and says what to do.
- [x] Forget starts a new conversation. Stop interrupts the answer.
- [x] `claude`, typed plainly in a terminal, is the fenced one: Claude Code as your agent with the folder
      you are in shared, every word after it passed on (`torq agent plainCommand`, on by default where
      Claude Code is installed for the agents; added by the owner, 2026-11-15).
- [x] Instructions for your agent: a text of the person's own that the engine is always given, in the
      desktop's agent and at a terminal (added by the owner, 2026-11-15). Built 2026-11-15: the person's file
      `~/.config/torq/agent-instructions.md`, `torq agent instructions [edit | clear]`, the Agent page's
      section, sent with every question and given by `claude` typed plainly. (Unit-tested; the VM test
      `agent-service` checks it with the stand-in; the Agent page is type-checked, not looked at.)
- [x] The desktop's defaults reach a person who already has their own shortcuts or panel (the bug
      seen on the laptop: Super+Shift+A did nothing and the applet was missing). Done 2026-11-15: the key is in
      COSMIC's `defaults`; the applets by `torq-desktop-defaults` (KNOWN-GAPS 6zzt). Unit tests ran; VM test
      `tests/desktop-defaults.nix` written, not yet run.
- [x] Tests: a stand-in engine that speaks the same JSON, in unit tests and the VM tests; the real
      Claude Code driven once by hand on the check host, and what was seen written down here. (The VM
      tests `agent-service` and `desktop-agent` were run; the others that changed only evaluate so far.)
- [x] One full check: passed on the check host on 2026-11-16 at bf07824 (`nix flake check`, every VM test). Then the laptop, and the owner looks (not yet).

### Phase 2: TorqOS's own loop is removed
One consistent deletion, so nothing dead is left behind.

- [x] `torq-doctor`, its loop, prompts and model client; `torq doctor`, `torq agent propose`. (Removed
      2026-11-16; the crates' unit tests ran.)
- [x] The settings under `torq agent doctor` and the local model's unit (local models return with
      opencode in phase 4). (Removed with `modules/ai.nix`; `torq agent model` too. A configuration that
      still sets one is refused in words that say what to delete: `tests/agent-assertions.nix`, evaluated.
      The journal's setting is `torq agent journal`.)
- [x] The account `torq-resident-<person>`, the broker's "resident rule", and session trust, which
      only the old loop could earn. Every proposal from an agent is asked, one by one. (Removed; the
      broker's unit tests ran, and a ledger written by the old broker still verifies.)
- [x] The tests and documents that describe them (ADR-041, 042, 051 amended; AI-LAYER.md rewritten).
      (`tests/doctor.nix` deleted; `agent-proposals`, `agent-mcp`, `agents-per-person`, `agent-assertions`,
      `agent-units` rewritten or edited: which of them ran is below.)
- [x] **Found on the laptop (2026-11-16, the real Claude Code): no agent could propose anything on a real
      machine.** A proposal was torqcli's commit as the agent, which evaluates the change (`nix eval`), and the
      Nix daemon refuses an agent's account, by design. No test saw it: no VM evaluated a real
      configuration. Added (ADR-056, KNOWN-GAPS 6zzv): the agent's torqcli evaluates nothing; the broker has
      the change checked by `torq --check-tree` as the locked account `torq-check`, in a unit of its own,
      and records it as valid, refuses it as not valid, or records it as not checked and tells the agent and
      the person. The agent stays refused at the daemon. (Built; the crates' unit tests and the VM test
      `agent-check`, with a real evaluation, ran: below. Not seen on the laptop yet.)
- [x] One full check: passed on the check host on 2026-11-16 at f82d281, on its third run (the first two, and why they failed, are under "As built"). Then the laptop, and the owner looks (not yet).

### Phase 3: the model proxy and the audit
- [x] `torq-model-proxy`: a small Rust service, an account of its own, listening on this machine only.
      A byte-for-byte relay that streams; it knows the calling account from the kernel, not from what
      the caller says. (Built 2026-11-16 on `work/harness-p3`, ADR-057: unit tests, the VM test
      `model-proxy`, and the real Claude Code through it by hand, outside a unit. Below.)
- [x] The record: for each request, the person's agent, the time, the engine's session, the model,
      the tokens in and out, and what was new in the conversation (the question, each tool's name and
      what it returned), kept where only root and the person read it, bounded in size. (Built with it;
      also the answer, the engine's helper ids, and each site asked for. Not tamper-evident: KNOWN-GAPS 6zzx.)
- [x] `show system agent activity` in torqcli, and the same in TorqOS Settings: what the agent did,
      asked and read, by day and by conversation. (Built 2026-11-17, ADR-057 amended (4): unit tests and the
      VM test `model-proxy` for the command; the Settings page type-checked only, not seen on a desktop.)
- [x] Claude Code is told to use the proxy by settings its account cannot change, seen only by the
      agent's account (a person's own Claude Code is not touched: later). (Built: the VM test has a
      stand-in read them in each of the three ways the engine starts; the real Claude Code was seen to
      follow such a file over its environment, by hand.)
- [x] The agent account's network is closed except to the proxy, sign-in, and a list the owner sets;
      the web (WebFetch) is a setting, said plainly, with what it costs the audit. (Built: `torq agent
      network hosts`, `torq agent network web`. Whether a first sign-in completes inside the fence has not
      been tried: KNOWN-GAPS 6zzx.)
- [x] One full check (2026-11-17, at ac18d2b; what it failed for first is below, "Phase 3's full checks").

### Phase 4: opencode, API keys and local models
- [x] `torq agent engine opencode`, driven through the Agent Client Protocol on its standard streams. (Built
      2026-11-17 on `work/harness-p4`, ADR-058, KNOWN-GAPS 6zzy: unit tests and the VM test `agent-opencode` with
      the real opencode and a stand-in model. Below.)
- [x] The model's API key is a TorqOS secret (ADR-052): set on the Secrets page, added by the proxy,
      never in the agent's account. (Built 2026-11-18 on `work/harness-p4b`, ADR-059, KNOWN-GAPS 6zzz: unit tests and
      the VM test `model-key`; below.)
- [x] What an agent keeps, bounded (the owner, 2026-11-18: "how is the agent history not going to grow huge"):
      `torq agent history days` and `torq agent home limit`. (Built 2026-11-18 on `work/harness-p4h`, ADR-060,
      KNOWN-GAPS 6zzza. Below.)
- [x] A local model as opencode's provider. (Built 2026-11-24 on `work/harness-p4c`, ADR-061, KNOWN-GAPS 6zzzb: llama.cpp as
      TorqOS's own unit `torq-llm` with no network, a catalogue of two models fetched by hash, the proxy's
      `/local/v1/chat/completions` recorded; unit tests and the VM test `local-model` with a tiny model and the real
      opencode. Below.)
- [x] A build of opencode that TorqOS can pin and that runs on the check host. (Upstream's baseline release,
      `opencode/package.nix`, ADR-058 1.)
- [x] One full check (2026-11-30, at 421ec70 + fixture fix; 43 checks built individually).

### Phase 4.5: TorqOS as the internal API-only harness + Projects MVP (ADR-064, ADR-062; owner decision 2026-12-10)
Simplifies the internal OS agent before building the desktop AI dock, and cleanly separates the internal assistant
from normal NixOS user space (`claude`, `opencode`, Paseo) and opt-in Project micro-VMs.
- [x] **Internal API-only agent (ADR-064):** (on `main` since 2026-12-11, 8dbd127: four independent security reads and fix rounds, the VM tests rewritten against a stand-in Anthropic behind the real proxy, one trial against the real Anthropic by hand; KNOWN-GAPS 6zzzc.) `torq-agent-service` runs TorqOS's own Rust API-only loop (Anthropic,
      OpenAI-compatible, local `torq-llm`) through `torq-model-proxy` using API keys in TorqOS Secrets (`torq agent
      provider`, `torq agent model`, optional `torq agent endpoint`). Removes Claude Code and opencode subprocess
      bridges, per-agent opencode TCP port fencing (`7810-7999`), and plain `claude` PATH hijacking (`torq agent
      plainCommand`). Keeps `torq-mcp`, `torq-model-proxy`, `torq-llm`, `torq-check`, btrfs home quotas, standing
      instructions, and `torq ask` / desktop UIs.
- [x] **Internal agent tools:** (built with it; `torq ask` prompts y/N, the window and applet show a dialog.) OS tools (`agent/src/tools.rs`) + bounded sandbox shell (`run_command`) + file
      view/edit (`read_file`, `edit_file`: direct in agent home/tmp; person-asked `FileRequest`/`FileResponse` over
      `/run/torq-agent/<person>.sock` for `/home/<person>` files, keeping `ProtectHome=true` intact).
- [x] **Projects MVP (ADR-062 amended, ADR-063 dropped):** built on `work/agent-projects-mvp` (off post-ADR-064
      `main`, 2026-12-11): isolated per-project micro-VMs (microvm.nix + cloud-hypervisor, guest system
      `modules/agent-guest.nix`, host units and launcher `torq-project-vm`), the project-tagged model proxy socket
      (the one way out; `proxy/src/project.rs` names a caller by its unit in the cgroup tree), the read-only fence
      on what host programs execute from the folder, and explicit `torq ai <harness> [project]`. No PATH hijacking:
      harnesses run in the projects' VMs only (`torq.agent.projects.harness`), enabled by an administrator; user
      space stays free (ADR-063 dropped). Heavy ADR-062 bridges (git push gateway, desktop port/paste/watcher
      bridges, virtio-mem) deferred until after Phase 5 (UX & Desktop). Not yet tried end to end on a real machine.
      Since 2026-12-18 (the audit's M1, ADR-062 amended) the VMs run as an account of their own, `torq-project-<person>`,
      not as the person's agent: what they keep is in `/var/lib/torq-project-<person>`, and the internal agent reaches
      nothing of a VM, its session or its folder (`tests/agent-projects.nix`).
- [x] One full check for ADR-064 (2026-12-11, cf97e1a): 40 of 42; `agent-run` passed after bf3f290; `desktop-defaults` failed as on `main` before (the bug sweep's).
- [x] One full check for the Projects MVP (2026-12-18, `main` at d726846 on rogertorq: 41 of 43; `local-model` cannot be built on that CPU and passed on GitHub; `desktop` failed on a fault of its test and one of `torq-markdown --check`, neither the Projects').

### Phase 5: the agent in the desktop (UX & Desktop track)
Its place is the **TorqOS AI dock** (the owner, 2026-11-15): a slim rail on the **left edge** of the
screen that opens into a drawer, beside COSMIC's own dock and panel and not part of them. It is a
program of TorqOS's own (the toolkit TorqOS Settings uses, a layer-shell surface, its own service), so
nothing of COSMIC is changed or rebuilt, and it does not depend on the panel's list of applets. **Built
as an experiment and parked by the owner (2026-12-12): off by default** (`torq.agent.dock.enable`), with
`torq.agent.dock.autoHide`; ADR-065 says what exists. The agent's panel applet still opens the window; the
approvals applet stays.
- [x] The dock: the rail and its drawer, with the conversation in it — built as an experiment, parked, off
  by default (ADR-065; OnOverlap, a surface VM test and the right edge are not built).
- [ ] "Ask the agent" on a file or folder in Files, sharing it for that conversation.
- [ ] A quick bar: a key, a box over whatever is open, the answer in place.
- [ ] The agent's notifications (done; needs you), with their buttons.
- [ ] The screen, by the person's grant (ADR-051 6).
- [ ] One full check.

### Phase 6: the agent's workbench (the end goal; the owner, 2026-11-15)
Many views of the AI at work, in the dock's drawer: the helpers an agent started (subagents) and what
each is doing, layouts to control them, pipelines of steps, a view into the agent's own desktop. Not
planned in detail yet. What the earlier phases must leave room for, so that this is an addition and
not a rewrite:
- The socket's protocol gets a version, and its events come to carry structure: which agent or helper
  said or did a thing (the engine's own ids), not only text.
- The proxy's record keeps the engine's `x-claude-code-agent-id` and `x-claude-code-parent-agent-id`
  with each request, so a view can draw who started whom.
- Nothing is built on "one conversation for each person, for ever": the service's state and the
  protocol name a conversation, so several can come later.

### Later, not planned yet
A desk of its own for the agent (its own hidden desktop session); a pull request for the computer (a
task's files and system changes as one diff to merge or throw away); rehearsal (the agent tries a
system change in a throwaway copy of the machine); an inbox of what agents want and did; budgets the
proxy enforces; taint decided from what the proxy saw, so that trust can return; other engines (Codex,
Kimi); a person's own Claude Code outside the fence; custom harnesses a person brings (oh-my-pi and the like: the
owner, 2026-11-18, "we do need to think about custom harnesses in the future but not right now").

## Where it stands

- 2026-11-15: research done, the plan and ADR-055 written. Phase 1 started on `work/harness`.
- 2026-11-15, phase 1, the bridge, built on `work/harness` (not merged, no full check yet). What is built:
  `torq agent engine`; the agent's unit as `torq-agent-<person>` running `torq-agent-service <person>
  claude-code`; the bridge (`agent/src/service/`: `engine.rs` is all that is Claude Code's own, so opencode
  is another arm there); `claude` typed plainly. The choices are under ADR-055 ("As built, phase 1"); what
  is open is KNOWN-GAPS 6zzt.
- **The real Claude Code, by hand** (2026-11-15, the check host, Claude Code 2.1.316, signed in as the
  machine's user with a subscription). Ten short questions in all.
  - *Before the bridge was written*, the binary alone, to choose how to stop and how to tell "not signed
    in". With an empty home, `claude -p --input-format stream-json --output-format stream-json --verbose
    --permission-mode bypassPermissions` and one question on its input wrote an `assistant` line carrying
    `"error":"authentication_failed"` with the text "Not logged in · Please run /login", then a `result`
    with `"is_error":true` (its subtype still `success`), and ended with status 1: nothing was asked of a
    model. Signed in: one question answered ("OK"), a second (a long list) killed with SIGKILL six seconds
    in, then a new process with `--resume <the session the first one named>` and a third question, "which
    word did I ask you to remember?", answered with that word: a conversation survives being killed in the
    middle of an answer. `--resume` with a session that does not exist wrote a `result` with subtype
    `error_during_execution` and `"errors":["No conversation found with session ID: …"]`, and ended.
  - *Through the bridge*: the service's own code run outside systemd as the machine's user (the unit test
    binary's `by_hand` entry, `TORQ_BY_HAND=<a scratch directory>` as the agent's home and working
    directory, `TORQ_BY_HAND_ENGINE=/run/current-system/sw/bin/claude`; the sign-in reached by a link from
    that directory's `.claude` to the user's own and a copy of `.claude.json`), asked over its socket with
    `socat`. In order:
    1. `{"type":"ask","text":"What is 17 times 3? Reply with only the number."}` → `say "51"`, `done 0`;
       status then `turns 1, conversation 1`, and the session's name was in the state file.
    2. "Add 4 to that. Reply with only the number." → `say "55"`, `done 0`: the same process, the
       conversation kept.
    3. "Run the shell command `echo torq-$((6*7))` and tell me exactly what it printed" → `called "ran a
       command"`, `say "torq-42"`, `done 0`.
    4. "Write the numbers from 1 to 800 in words…", and eight seconds later `status` (`running true`) and
       `stop` from another connection → the asker got `done 137`, status `running false`, no engine
       process left.
    5. "What was the result of the very first calculation I asked you for?" → `say "51"`, `done 0`; the
       engine's process now had `--resume <the same session>` on its command line.
    6. `forget` → `forgotten`, status `turns 0, conversation 2`, no engine process; then "Have I asked
       you anything before this message in this conversation?" → `say "no"`; a new session's name in the
       state file, no `--resume` on the command line.
    7. The service killed and started again → status `turns 1, conversation 2` before anything was asked;
       "What exactly did I ask you in my previous message? Quote it." → it quoted question 6; the engine
       had been started with `--resume <that session>`. (With the service killed, the engine it had left
       ended by itself, its input closed.)
  - *Not tried with the real one*: inside the unit and its sandbox, as an agent account; TorqOS's tools
    (`torq-mcp` is not installed on the check host, so its entry in the settings pointed at nothing) and a
    proposal; attached text; the window and the applet; `claude` typed plainly; signing in through `torq
    agent run`. A client that sends its question and closes its side at once (`socat` with no input left)
    is taken as gone, and its question stopped: that is the service's rule for an asker who leaves, seen
    here first.
- **What was run for phase 1** (2026-11-15, the check host). Unit tests: agent 80 (+2 ignored: the
  tests' helper, and the by-hand entry), torqcli 471, wire 22; the broker's and the secrets daemon's ran
  as part of building their packages for the VM test. TorqOS Settings: type-checked (`nix develop
  .#torq-settings`), not started. The VM test `agent-service`: passed, after one failure that found a
  real fault (a program the engine left in a session of its own held the engine's output open, so a stop
  never ended and the program stayed: fixed, with a unit test that fails the old way). The agent unit's
  exposure by `systemd-analyze security` there: 1.8. The VM test `desktop-agent`: passed, the first time
  (COSMIC, the applet, the window opened by its key; the engine a stand-in). `agent-assertions` and `agent-units` evaluate
  (`agent-units` was not built). Not run: `nix flake check`; the VM tests `agent-mcp`,
  `agents-per-person`, `agent-proposals`, `doctor`, `secrets` and `agent-run` (the first three were
  edited and evaluate).
- **The fix round and "instructions for your agent"** (2026-11-15, `work/harness`, after the independent
  reader's and the controller's review of phase 1; not merged, no full check). What changed is under ADR-055
  ("As built", 6 to 9) and KNOWN-GAPS 6zzt. In short: `torq ask` looks a proposal's number up before it shows
  it; what the bridge keeps is read without following, waiting or reading on; the engine's process group is
  never signalled once it is reaped; the unit has a /dev/shm of its own and no set-id wrappers on the engine's
  PATH; `claude` typed plainly is `torq agent claude` and runs with nothing shared where the folder is never
  shared; someone who is not an administrator is told so; Forget deletes the engine's record of the
  conversation; the words a person reads were gone through; and a person's standing instructions reach the
  engine.
  - **The real Claude Code, by hand, for the instructions** (the check host, 2.1.316, signed in as the
    machine's user; five short questions, in a scratch directory, not through the bridge):
    1. `claude -p --append-system-prompt 'Always end your answer with the word TORQ.' 'say hi'` → "Hi! How
       can I help you today?" and, on its own line, "TORQ". The option is honoured with `-p`.
    2. The bridge's own way (`-p --input-format stream-json --output-format stream-json --verbose
       --permission-mode bypassPermissions`), with the text as the bridge wraps it ("[Standing instructions
       from the person this agent works for]" and the same sentence) and "say hi" on its input → the same
       answer, ending "TORQ". Honoured there too.
    3. A new process with `--resume <that session>` and the instructions changed to "…the word OTHER", asked
       for its previous message and to say hi again → it quoted "say hi", and ended with **TORQ**, not OTHER.
       The session's name stayed the same.
    4. The same again, asked to quote the standing instructions it could see → "Always end your answer with
       the word TORQ". The conversation's file had the first text and nowhere the second. Claude Code's own
       help says why: `--system-prompt-snapshot on` (the default) records the prompt at a conversation's
       first request and "every later request and resume sends the record as-is, even when a later launch
       passes different text". So the design as it was written (end the engine, `--resume`, the new text)
       could not work by itself.
    5. The same with `--system-prompt-snapshot off` added → it quoted "Always end your answer with the word
       OTHER." and ended "OTHER", in the same session. That is what the bridge now does, exactly when the
       text is not the one the conversation began with.
    - *Not tried with the real one:* the bridge itself with instructions (only its unit tests and the VM
      test's stand-in); a conversation whose instructions were taken away (`--system-prompt-snapshot off`
      with no text); going back to a recorded conversation after a start with the snapshot off; the plain
      `claude` command giving the text at a terminal; anything inside the unit.
    - *Also seen there, for Forget:* the layout of a conversation in an account that has used Claude Code
      (`~/.claude/projects/<folder as a name>/<session>.jsonl`, for some a folder `<session>/` with
      `subagents/` and `tool-results/`, and `~/.claude/file-history/<session>/`,
      `~/.claude/session-env/<session>/`): what `engine.rs` deletes. The deleting itself was run only on
      made directories (unit tests) and on the stand-in's (the VM test).
  - **What was run for the fix round** (2026-11-15, the check host). Unit tests: agent 87 (+2 ignored),
    torqcli 498, wire 23; the broker's and the secrets daemon's as their packages were built. Each new guard
    was broken once and a test seen to fail (the commits say which). TorqOS Settings: type-checked, not
    started. `agent-assertions`: builds (it only evaluates), and fails with the unit's /dev/shm taken out, with
    `MemoryDenyWriteExecute` put in, and with the name's limit measured the old way. The VM test
    `agent-service`: passed, 27 subtests, on its second run (the first stopped at an expectation of the
    test's own: exactly two fields in what the service keeps, where there are now three). In it, with the
    stand-in: the unit's exposure by `systemd-analyze security` is still 1.8; from inside the unit the
    engine's PATH is its own profile and the system's, /dev/shm is empty and its own (a file another account
    left in the machine's is not there), the state directory is writable to it, tracing its parent is refused
    (errno 1) and so is opening its parent's memory, while its own child's opens; forget deletes the
    stand-in's record; `claude` in the home, in /etc, in ~/.ssh and in ~/.config/x runs with nothing shared
    and says the one line; a non-administrator is told so; a person's own `claude` is found first; a second
    `claude` is told to close the first; the instructions reach the engine and a changed text restarts it
    with `--resume` in the same conversation. The VM test `desktop-agent`: passed, 11 subtests, the first time, once the Settings package built (its dependency hash was out of date for its lock file, see the commit; COSMIC's text editor is on the machine). Evaluated only (their
    derivations instantiate): `agent-mcp`, `agent-units`, `agents-per-person`, `agent-proposals`, `agent-run`.
    Not run: `nix flake check`; every other VM test; `agent-units`' build; the VM-level guards were not broken
    to see the VM test fail (the unit tests and `agent-assertions` were).
- **Left for phase 2, still in the tree after phase 1** (all removed in phase 2, below)**:** `torq-doctor` and its commands (`torq doctor`,
  `torq agent propose`, and `torq-doctor --propose --task`, which nothing starts any more); the settings
  under `torq agent doctor` (`apiKeyFile` now has no use at all) and the local model's unit; the
  `torq-resident-<person>` accounts (made where doctor mode is on, nothing runs as them) with the broker's
  resident rule and session trust; `Task` and `Turn` in `wire/src/agent.rs`; the taint words in torqcli
  and the window ("coding-tool", "not-the-resident-agent"); the Agent page's lines for doctor mode.
- 2026-11-16, **phase 2, the old loop removed**, built on `work/harness-p2` (not merged, no full
  check yet). What went, what stayed and why is under ADR-055 ("As built, phase 2"); what is left open is
  KNOWN-GAPS 6zzu. In short:
  - *Gone:* `torq-doctor` and everything of it in the agent crate; `torq doctor`, `torq agent propose`,
    `request system agent trust`; `modules/ai.nix` (`torq agent doctor …`, `torq agent model …`, llama.cpp's
    unit); the accounts `torq-resident-<person>`; at the broker the resident rule, the model's judgement and
    session trust; `Task`, `Turn` and the `tainted` event on the agent's socket; the reserved unit name
    `torq-agent-key@`; `Brain` (now `Engine`: what answers, and whose service it asks).
  - *Every proposal waits.* A session of an agent's is marked from its start and a proposal of an agent's is
    marked whatever it names; nothing applies one without a person. A person reads "Your agent proposed
    this" and what it had read, in words, at the apply prompt and on the Proposals page; "proposed by an
    agent" in the ledger's view. The ledger's own field keeps its name (`tainted`): its bytes never change.
  - *Kept, to read what older machines hold:* the ledger's old words verify (a fixture written by the broker
    of 74339a1, `wire/tests/fixtures/before-phase-2.jsonl`); a session record from before is read, and is
    tainted; torqcli says the old session words as it says the new one.
  - *A machine that still sets a removed setting* is told what is set, in which file, and what to type
    (`delete torq agent doctor`, in the commit that updates TorqOS), not that an option is unknown; the
    journal's new setting is a second commit after the update.
  - *Secrets say only what they do* (decided by the owner and built the same day; ADR-052's amendment of
    2026-11-16, KNOWN-GAPS 6zzu). Their rules told a clean session from a tainted one, and no agent has a
    clean one now. So: two words for when a person is asked (`each-use`, `without-asking`; a stored
    `first-use` or `never` reads as `each-use`, `never-even-tainted` as `without-asking`), and one kind of
    grant (one named secret, for minutes). `allow all`, `allow <name> session` and `tainted-too` are gone
    from the broker, torqcli, the dialog and the Secrets page; a person reads why they are asked in one
    sentence, and no word about sessions or taint.
- **What was run for phase 2** (2026-11-16, the check host, on `work/harness-p2`). Unit tests, each
    crate's whole suite: agent 59 (+2 ignored: the tests' helper, and the by-hand entry), torqcli 495, wire 23,
    secrets 15, broker 319 (across its test binaries; they include every ledger fixture read and written back
    byte for byte, the new one among them). TorqOS Settings: type-checked (`nix develop .#torq-settings`), not
    started. Each new guard was broken once and a test seen to fail, then put back: in the broker, a record
    from before read as tainted, an agent's proposal marked with and without a session, a session marked at
    its start, an old grant of trust read as no grant, another agent's session refused; in torqcli, the old
    loop's words kept out of what a person reads; in the modules, the removed option's words and the
    journal's group (`agent-assertions` threw each time). Every check of the flake evaluates
    (`nix eval .#checks.x86_64-linux`, each one's derivation: 37 checks; `doctor` is gone). VM tests, three:
    `agent-proposals` passed, 7 subtests, on its second run (the first stopped at the test's own date for a
    `commit at`, further off than a schedule may be); `agent-service` passed, 27 subtests, the first time
    (the real torq-mcp through the bridge: the proposal is alice's agent's, marked, waiting; nothing of the
    old loop in the schema, on the disk or in /etc/passwd); `agent-mcp` passed, 6 subtests, on its second run
    (the first stopped at an expectation of the test's own). And `agent-units` (no VM: the check on the
    agent's units as built, every case and the flake's own hosts) built, on its second run (the first
    stopped at one case of the test's own, a link to nothing named as an agent's unit, which is refused under
    both rules). Not run: `nix flake check`; every other VM test (`agents-per-person`, `secrets`, `desktop`,
    `desktop-agent` and `agent-run` were edited or touch what changed, and only evaluate); nothing on a
    machine that has the old settings or an old ledger (the fixture stands in for the ledger; the removed
    settings' refusal is held at evaluation only); nothing on a desktop.
- **What was run for "secrets say only what they do"** (2026-11-16, the check host, on `work/harness-p2`,
    after the above). Unit tests, each crate's whole suite: torqcli 501, broker 317 (across its test
    binaries, `trust_loop` among them), wire 24, secrets 15, agent 59 (+2 ignored). TorqOS Settings:
    type-checked, not started; the Secrets page's new rows and the dialog's new line have been drawn nowhere.
    Each guard was broken once and a test seen to fail, then put back: in the wire crate, a stored `never`
    and a stored `first-use` read as `without-asking`; in the broker, a grant read without its
    `tainted_too`, and one read with a `scope`, the rule's word ignored (`asks` always no), and an old
    waiting-use file read with its `tainted` and `why` left in; in torqcli, an answer the dialog does not
    offer taken, an allowance offered where the agent may not use the secret, where the rule never asks and
    where one holds already, a grant in the broker's answer read without whose secret it is, an allowance
    taken to cover a secret by its name alone, and the dialog's "you already allow this" found by name
    alone. (One more was tried and no test failed: reading the old shape's name alone still lists nothing,
    because whose secret it is cannot be read from that shape either.) VM tests: `secrets` passed, 16
    subtests, on its third run (the first never started: the broker's package runs its tests when it is
    built, and two of `trust_loop`'s still said the old word, since rewritten; the second stopped at an
    expectation of the test's own, the exit code of an apply that needs a password). Four more whose
    expectations changed: `agent-proposals` (7 subtests), `agent-mcp` (6) and `agents-per-person` (7) passed
    the first time (a session's record no longer has `tainted` beside what it read); `desktop` (13 subtests) passed the first time (the applet sees a waiting use whose facts have no `tainted`).
    Every check of the flake evaluates. Not run: `nix flake check`; `desktop-agent` and every other VM test
    (not edited); anything on a machine with rules or a ledger from before (the wire crate's units and the
    broker's fixture stand in); anything on a desktop.
- 2026-11-16, **an agent's proposal is checked by the broker's checker** (ADR-056, KNOWN-GAPS 6zzv; built on
    `work/harness-p2`, not merged, no full check). Found on the owner's laptop with the real Claude Code: no
    agent could propose anything on a real machine (torqcli's commit as the agent ran `nix eval`, and the Nix
    daemon refuses an agent's account). Now the agent's torqcli evaluates nothing; the broker, after its own
    vetting, has the git tree the change leaves evaluated by `torq --check-tree` as the locked account
    `torq-check` in a unit of its own, and records the proposal as valid, refuses it as not valid, or records
    it as not checked and tells the agent and the person. The agent stays refused at the daemon; `torq-check`
    is the one account added to `allowed-users` (never trusted).
- **What was run for it** (2026-11-16, the check host, on `work/harness-p2`). Unit tests, each crate's
    whole suite: torqcli 505, broker 334 (across its test binaries, `trust_loop` among them; 10 of them the
    new `tests/check.rs`, with stand-in checkers), wire 24, secrets 15, agent 59 (+2 ignored). TorqOS
    Settings: type-checked, not started (the Proposals page's new line has been drawn nowhere). Every check
    of the flake evaluates (38: `agent-check` is new). VM tests, one at a time: `agent-check` (new) passed,
    4 subtests, on its third run (the first stopped at an expectation of the test's own, the list of trusted
    users written twice; the second at torqcli itself refusing, before anything is proposed, a name that is
    no package at all, so the test now names one only the evaluation knows is none); `agent-proposals`
    (7 subtests), `agent-mcp` (6) and `agent-service` (27) each passed on their second run (the first of
    each stopped where the first proposal's check took half a minute: with the little room a test VM's store
    has, Nix collected garbage before each check; they set `nix.settings.min-free = 0` now, as the image's
    test does). In `agent-check` the evaluation is real and offline: the first check took 78 seconds in the
    VM (29 of CPU, a gigabyte at its peak), and 4 minutes 10 in the run before, with `fsync-store-paths` on,
    which the test turns off for its VM. Each guard was broken once and a test seen to fail, then put back.
    In the VM test: the agent's account added to `allowed-users` ((a) fails at the list, and with that
    assertion out too, at the agent's `nix store info` succeeding); the checker's verdict thrown away
    ((b)'s refusal). In the broker's units: the check started before the policy's vetting, the broker's lock
    held through the check, the tree's comparison dropped, the refusals' gate dropped, `--check-cmd` taken
    from a caller, the configuration as it is not asked before "not valid", the checker's output read
    without a bound, and a "not valid" recorded instead of refused (that one fails the broker's own tests
    when its package is built, before any VM starts). In torqcli: the agent's commit evaluating first, and
    the checker answering "not valid" for what kept it from evaluating at all. On the check host itself the
    final unit's properties were run with the real `torq --check-tree` on this machine's own configuration
    (as the user `viper`: there is no `torq-check` here; the account's place at the daemon is the VM test's):
    `{"ok":true,"warnings":[…]}` in 15.7 seconds, a gigabyte at its peak, nothing dropped from the list; and
    on a tree with a package that does not exist, `{"ok":false,"why":"\"nosuch-package-xyz\" isn't a
    package."}` in 5 seconds. Not run: `nix flake check`; every other VM test; anything on the laptop, where
    the fault was found; two agents proposing at once; a machine whose TorqOS comes from a folder in a home.
- 2026-11-16, **the check's fix round, after an independent review and a failed full check** (ADR-056 as
    amended, KNOWN-GAPS 6zzv and 6zzw; on `work/harness-p2`, not merged). The review found that a failure
    that was not the change's was taken for "not valid" and, with the kept verdict on the configuration
    (`check-base`), turned into refusals counted against the agent; that the `torq-check` assertion held
    less than it said; four wordings; and that ADR-056 claimed too much of what an agent's data can do.
    The full check of c866781 failed in four VM tests (`agent`, `agent-run`, `agents-per-person`, `socket`)
    that the round before had not rerun: an agent's proposal there starts the real checker, Nix collected
    garbage before the checker's copy into the store (a test VM is always below `min-free`), and the
    test's client gave up after 30 seconds. Measured in a VM made for it: the same evaluation of a stub
    repo, 40.0 seconds with TorqOS's settings, 0.4 with `min-free = 0`, 37.5 with only `fsync-store-paths`
    off. All seven agent tests that propose now set `min-free = 0` and assert the check's outcome.
- **What was run for it** (2026-11-16, the check host, at cb9662a; this entry is the only change
    after it). Unit tests, each crate's whole suite, in the dev shell: torqcli 506, broker 339 (13 of them
    `tests/check.rs`), wire 24, secrets 15, agent 59 (+2 ignored). Every check of the flake evaluates
    (their `drvPath`s, 38). `checks.agent-assertions` built. VM tests, `--max-jobs 2`, each passed on its
    first run: `agent`, `agent-run`, `agents-per-person`, `socket`, `agent-check`, `agent-proposals`,
    `agent-mcp`, `agent-service`. Each new guard was broken once and a test seen to fail, then put back.
    In the broker: the verdict kept per commit again (two tests fail), one deadline shared by both runs,
    control characters only replaced in the checker's words, a busy check ledgered as a refusal, the
    check lock's own words taken out. In `modules/broker.nix`, each clause of the assertion taken out and
    its case evaluated: the three of `trusted-users`, `hashedPassword`, `password`, `hashedPasswordFile`,
    `initialHashedPassword`, the shell, the home, `createHome`, the SSH keys and key files, and the
    membership of another group each stop being refused. Two clauses are second guards that no case
    proves alone: `initialPassword` (NixOS makes it the `password` where users are not mutable, so that
    clause refuses it) and `extraGroups` (NixOS adds the account to the group's members, so that clause
    does). Not run: `nix flake check`; any other VM test; the checker meeting a full disk, a lost daemon
    or a signal for real (the unit tests give `nixerr::outside` Nix's words as Nix 2.34 writes them; the
    VM test has the daemon refuse the checker's account, and the checker says so); a widened
    `mayPropose.settings`; anything on the laptop.
- **Phase 2's full checks** (2026-11-16, the check host, `nix flake check --keep-going --max-jobs 2`). Three runs.
    At c866781: failed in four agent VM tests (above). At 04a87e0: failed in two. `installer` was cut off by its
    own one-hour limit in its last step, and again when run alone: the test takes 3530 to 3650 seconds there, so
    its limit is now ninety minutes (f82d281, the only change after 04a87e0). `desktop-defaults` waited 90
    seconds for the agent's applet after login and did not see it; run alone at the same commit it passed, the
    applet up in 14 seconds, and the cause was not found. At f82d281: every check passed (everything but
    `installer` was already built from the run before, `desktop-defaults` from its run alone). Merged to `main`
    after that. Not run on any machine yet: the proposal checker with a real configuration outside a VM.
- 2026-11-16, **phase 3, its first half: the model proxy, its record, and the agents' closed network**, built
    on `work/harness-p3` (ADR-057, KNOWN-GAPS 6zzx; not merged, no full check). The second half, showing the
    record (`show system agent activity`, the page in TorqOS Settings), is not built. In short:
  - *The proxy* (`proxy/`, `modules/model-proxy.nix`): `torq-model-proxy`, a locked account of its own,
    listening on 127.0.0.1 port 7801. A request for the model goes to `api.anthropic.com` as it came (hyper
    and rustls; certificates checked against the machine's authorities) and the answer streams back. The
    caller is named from the kernel's table of connections, as the broker names the secrets daemon's: one
    port for every agent, not one each (ADR-057 4 says why).
  - *The record* (`wire/src/activity.rs`): `/var/lib/torq-model-proxy/<person>/<UTC day>.<part>.jsonl`, a line
    for each request (whose agent, when, the engine's session and helper ids, model, tokens, how it ended,
    what was new, what was answered) and for each site asked for. Bounded, and it says where it cut. The
    person reads it by an access rule; no agent's account reads or writes it. Not in the ledger.
  - *The fence*: a table of the kernel's packet filter by the account a socket belongs to
    (`torq-agent-network.service`); nscd and systemd-resolved closed to the agents; nothing started as an
    agent while it is not up.
  - *Sites*: `torq agent network hosts` (a name, or `*.name`) and `torq agent network web` (off), through
    the proxy as HTTPS only; `platform.claude.com` always (signing in).
  - *Claude Code's settings for the agents*: `/etc/torq/claude-code/managed-settings.json`, shown as
    `/etc/claude-code` only inside an agent's sandbox, and the same values in the environment.
- **The real Claude Code, by hand, for phase 3** (2026-11-16, the check host, 2.1.316, signed in as the
    machine's user; eight short questions in all, each `claude -p --model haiku`, in a scratch folder, inside
    a network of its own (`unshare -rn`: nothing but a loopback) with one door to a proxy outside it).
    Nothing here printed or kept the sign-in: the measuring proxy wrote down hosts, paths and the names of
    headers only.
  - *What Claude Code contacts* (four questions through a measuring proxy written for it, which let every
    site through or refused them):
    1. Everything allowed, "Reply with only the word OK.": one `POST /v1/messages?beta=true` to the base
       address (the answer `text/event-stream`, `content-encoding: gzip`); and by `CONNECT`, past the base
       address: `api.anthropic.com:443` (16 connections), `mcp-proxy.anthropic.com:443` (4: the claude.ai
       connectors), `http-intake.logs.us5.datadoghq.com:443` (1: usage reports), and `mcp.zoom.us` and
       `mcp-us.zoom.us` (3: a plugin of this user's own, not Claude Code's).
    2. Every `CONNECT` refused: the question is still answered. Asked which MCP servers it had tools from,
       it said none.
    3. Only `mcp-proxy.anthropic.com` allowed: still none. So the connectors need `api.anthropic.com`
       directly as well (where it learns which the account has), and `mcp-proxy.anthropic.com` to use them.
    4. Every `CONNECT` refused and `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`: answered, and only two
       attempts at `api.anthropic.com` instead of thirteen, none at the usage reports' host or the plugin's.
    - *Not seen:* a sign-in or a renewal of one (none happened in these runs); an update check (this Claude
      Code is NixOS's package). From the program's own text, not from the network: the sign-in is exchanged
      and renewed at `https://platform.claude.com/v1/oauth/token`, a person signs in on a page at
      `claude.com/cai/oauth/authorize` or `platform.claude.com/oauth/authorize` (their own browser), and
      after a sign-in it asks `api.anthropic.com/api/oauth/…`; updates are named at `downloads.claude.ai`
      and `storage.googleapis.com`; usage reports also at `api.anthropic.com/api/event_logging/…`.
  - *Through TorqOS's own proxy* (the crate's by-hand entry, `cargo test --test proxy by_hand -- --ignored`:
    the real service, the machine's authorities, whoever runs it as alice's agent; four questions):
    5. "Run the shell command: echo torq-$((6*7)) and tell me exactly what it printed." → "The command
       printed exactly: `torq-42`". The record: two request lines (the model named, status 200, complete,
       tokens with the cache's counts, `stop` `tool_use` then `end_turn`; the first's answer the tool call
       `Bash` with its input, the second's new part the tool's result `torq-42` named `Bash` and its answer
       the text), and a line for each refused site (`api.anthropic.com` as `the-model`, the others
       `not-listed`). No credential in the file (searched for).
    6. and 7. The first request's new part was empty: Claude Code 2.1.316 ends a request with a message of
       its own (role `system`, some 30 KB) after the person's. Two more questions to see the shape (roles and
       lengths only); the record now takes everything after the model's last message.
    8. The settings an account cannot change: in a mount namespace with `/etc/claude-code/managed-settings.json`
       holding the proxy's address in its `env`, and the environment naming another address
       (`ANTHROPIC_BASE_URL=http://127.0.0.1:9`) and no proxy at all: the question was answered through the
       proxy, the refused sites were asked of it, and the record's new part held the question. So the
       managed file's values are the ones used.
  - *Not tried with the real one:* inside the agent's unit or under `torq agent run` with the fence (the VM
    test has a stand-in there); a sign-in from inside the fence; a claude.ai connector used; a long session;
    more than one conversation at once.
- **What was run for it** (2026-11-16 and the night after, the check host, on `work/harness-p3`; no full check).
    Unit tests in the dev shell, each crate's whole suite: wire 28, torq-model-proxy 38 (+1 ignored: the
    by-hand entry; against a stand-in for the model's service that speaks TLS with a test authority's
    certificate), agent 60 (+2 ignored). The broker's `agent::` tests by hand (7); its whole suite, torqcli's
    and the secrets daemon's ran as their packages were built for the VM tests (their only change is
    torq-wire, and one test in the broker). The proxy's package builds in the Nix sandbox with its tests.
    Every check of the flake evaluates (39: `model-proxy` is new). `agent-assertions` built (the proxy's
    account and unit among its cases). VM tests, `--max-jobs 2`:
  - `model-proxy` (new, two machines): passed, 11 subtests, on its eighth run. The runs before stopped at:
    the test's own node settings (once); a person's zsh reading an IPv6 address's brackets as a pattern;
    `rm` asking a question nobody answered; the test's expectation of how an access rule is printed; **the
    record's files readable by the proxy's own group through the rule new files inherit** (no one is in
    that group; the rule is now said whole); **the engine in the agent's service not told of the proxy**
    (the bridge makes its environment from nothing: fixed in `agent/`, with a unit test); and the test's
    own way of keeping the fence down. The proxy's unit: exposure 1.4 by `systemd-analyze security`.
  - `agent-service` (its unit changed): passed, 27 subtests, on its second run (the first stopped at the
    test's own list of the engine's environment, which now has the proxy's five names). `agent-run` (the
    launcher changed): passed, 9 subtests, the first time. `agent-units` and `first-build-offline` (no VM)
    built.
  - Each guard was broken once and a test seen to fail, then put back. In the crates (unit tests): a caller
    that is no agent taken for one; a credential put in the record; the query kept in the path; the
    connection's own headers passed on; the host not renamed; listening off this machine; the record not
    asked before passing; no line for an engine that goes away; the answer held to its end; the model
    allowed as a site; this machine's addresses reached; a private address under the web's rule; an IPv6
    address that maps an IPv4 one; any port; a loose `*.name`; the sign-in's name matched loosely; an
    account that is no system account; each bound (things, a request, an answer, a text, a file, a
    person); lost lines not counted; no limit at once; no authority taken for every authority; a tool's
    name not found by its call; only the last message read; an unknown word in the settings; the engine
    not told of the proxy, and told everything. In `modules/model-proxy.nix` (each clause of the account's
    assertion taken out and its case evaluated, and the packet filter emptied whole): all stop being
    refused but three that are second guards no case proves alone (`isSystemUser`, `extraGroups`,
    `initialPassword`). In the VM test (twelve runs, each failing in the subtest that holds the claim): the
    fence's rule; its refusals; nscd and systemd-resolved not hidden, under `torq agent run` and in the
    service; the system bus open at systemd-resolved; a person's record open to everyone; the person's
    access rule gone; the launcher and the service without the fence; Claude Code's settings not shown,
    under `torq agent run` and in the service; and those settings put where every account reads them.
  - *Tried and no test failed:* a check that a connection is from this machine's own address, beside the
    kernel's table (which already holds only such connections): taken out as a guard that proved nothing.
  - *Not broken to see a test fail:* rustls's checking of certificates itself (the tests show a stranger's
    certificate and a wrong name refused); the proxy's unit hardening line by line.
  - *Not run:* `nix flake check`; every other VM test (`secrets`, whose agent uses the secrets daemon's
    port, which the fence lets through, only evaluates; so do `agent`, `agent-mcp`, `agent-proposals`,
    `agents-per-person`, `desktop-agent`); the real Claude Code inside the fence; a sign-in; a machine with
    NixOS's nftables firewall turned on; an agent holding many large requests at once.
- **What was run for the security reader's round** (2026-11-17, the check host, on `work/harness-p3`; ADR-057,
  amended, 3; KNOWN-GAPS 6zzx; no full check).
  - *The reruns owed by the port and spoofing fixes:* `agent-service` and `agent-run` passed at 0167349. `secrets`
    failed: its agent signs in over SSH, and the fence refuses the agent's account every connection but the
    proxy's and the secrets daemon's. The test now has root make that connection for it (a unix socket only the
    test opens) and checks that the agent's own `ssh` is refused; it also holds its own daemon's refusal of a
    caller on 127.0.0.2. Passed.
  - *Built:* polkit's rule refusing the agents everything, linger off for every agent, `torq agent run` in a
    scope of its own in `torq-agents.slice` (which the fence binds), its seccomp filter for socket families,
    `torq-agent-fence-check` before the agent's service and `torq agent run`, a failed reload stopping the
    fence; in the proxy, a non-agent answered and closed at once, `HEAD_WAIT`, the connection bounds, the
    record's parts past 999, more private addresses and the machine's own networks, the model's refusal's
    words; the `web` setting's description. **Found on the way:** the kernel's table can show one socket twice
    while it changes, and since the spoofing fix that made an agent's request no one's (tests/proxy.rs failed
    about one run in forty with the new connection tests beside it; 0 in 150 after the fix); the same fix went
    into the broker's lookup for the secrets daemon. `systemd-run --scope` expands `${…}` in the command it
    is given unless told not to (`--expand-environment=no`): the first VM run of the launcher stopped there.
  - *Unit tests, each crate's whole suite, in the dev shell:* torq-model-proxy 49 (+1 ignored), broker 341,
    secrets 15, wire 28, agent 60 (+2 ignored). Each new proxy test was seen failing before its fix (the
    record past part 999, the addresses, the model's refusal's words, a non-agent closed at once, a slow head
    and an idle connection, the connection bounds, a socket shown twice); the escaped-size test passed before
    any change (the size was already counted as written) and is kept as a guard.
  - *VM tests, `--max-jobs 2`:* `agent-run` passed on its ninth run with the new subtests (socket families;
    polkit from a real console session, the agent and polkit's rule alone; the fence by its table; the fence
    stopped ending a session). The runs before stopped at: shellcheck's words on the fence check (twice);
    `systemd-run` expanding the launcher's variables; logind's JSON not naming a session's state or terminal (twice); a long line typed
    at the console losing keys (twice); the console's first prompt scrolled away by kernel messages. `agent-service`
    passed on its second run (the first: `nft` not in the test machine). `secrets` passed. `model-proxy`
    passed on its second run: the first stopped because the test's "internet" site was on the network the
    machine itself sits on, which the web setting now refuses; the site is now past a router, and the test
    checks that an address of the machine's own network is refused with the web on. `agent-assertions`
    built (linger, polkit's rule changed or taken away, the unit's fence check).
  - *Each guard broken once, a test seen to fail, then put back:* in the crates, a socket shown twice counted
    as two (proxy and broker), the connection bounds, the head's timeout, the machine's own networks, 6to4,
    NAT64, the record ordered by name, a line's size not counted. In VM tests, each in a worktree of its own
    from the commit: polkit's rule matching no agent (`agent-run`, the polkit subtest); no scope (the same, the
    agent's cgroup in the person's session); no seccomp filter (the socket families subtest); the launcher
    without the fence check (the fence subtest); the agent's service without it (`agent-service`, its fence
    subtest).
  - *Not broken to see a test fail:* the non-agent's closing at once (seen failing before the fix only); the
    failed reload stopping the fence (no test makes a reload fail); linger off (an assertion's case, not run
    on a machine); the slice ending a session at a terminal when the fence stops (its subtest passed, no
    mutation run).
  - *Not run:* `nix flake check`; every other VM test (`agent`, `agent-mcp`, `agent-proposals`,
    `agents-per-person`, `desktop-agent` only evaluate); a desktop's polkit and NetworkManager; a reload that
    fails for real; one memory budget for the proxy (not built).
- 2026-11-17, **phase 3, its second half**, built on `work/harness-p3` (ADR-057 amended (4); KNOWN-GAPS 6zzx;
  no full check): `show system agent activity` (by day, one day, one conversation), TorqOS Settings' Agent
  Activity page, a person's standing instructions handed to Claude Code as a file, and the claude.ai connectors
  said plainly on the Agent page and in the user guide.
- **What was run for it** (2026-11-17, the check host, on `work/harness-p3`; no full check).
  - *Claude Code 2.1.316, by hand, signed in to nothing:* `--help` names `--append-system-prompt[-file]`;
    `--append-system-prompt-file /nonexistent` says "Append system prompt file not found", an unknown option
    "unknown option". With `ANTHROPIC_BASE_URL` at a `socat` listener on 127.0.0.1 and a made-up key, the
    request it sent held the file's words in its system prompt; with a person's own `--append-system-prompt`
    after it, both, the file's first.
  - *Unit tests, each crate's whole suite, in the dev shell:* torqcli 517, agent 60 (+2 ignored), wire 29,
    torq-model-proxy 48 (+1 ignored; one test moved to wire with the names it tests). The broker's `secrets`
    test binary, twice, 29 of 29 each (see below). `settings/` type-checked (`nix develop .#torq-settings`,
    `cargo check`): no errors, no warnings; its first check found one (a widget's arguments).
  - *VM tests, `--max-jobs 2`, at a478f0e (built from the commit, not the working tree):* `model-proxy` passed
    on its first run, with its new subtest (the command as alice, bob, carol and alice's agent).
    `agent-service` passed on its second run at that commit; the first never started: the broker's own unit
    test `an_answer_in_the_last_moment_is_still_collected` failed inside its Nix build (rebuilt because
    torq-wire changed). Earlier, at 6d12639, `an_agent_asks_at_most_thirty_times_an_hour_across_its_sessions`
    failed the same way. Both are timed tests; the machine's load was about 7 then; neither failed in the dev
    shell. Before those, two runs of `agent-service` stopped at the test itself (its dicts compared whole;
    a new file not yet added to git).
  - *Each guard broken once, a test seen to fail, then put back:* in the crates, the record's files ordered by
    name (`parts_past_999_are_read_in_their_order`), the record's text not cleaned, and not under its `|`
    (`the_records_texts_cannot_pass_for_torqos_lines`), an agent's account not refused, the service's
    instructions file 0644, and the text on the engine's command line beside the file
    (`standing_instructions_start_the_engine…`). In a VM test, from a throwaway commit (3ffc163, reset): the
    launcher's copy made with umask 022 (`agent-service`, its instructions subtest, failed on the file's mode).
  - *Not run:* `nix flake check`; `agent-run`, `desktop-agent` and the other VM tests; the Settings page on a
    desktop; the command against the real Claude Code's record.
- 2026-11-17, **the security reader's second round** (of `0167349..be95753`), on `work/harness-p3` (ADR-057 amended
  (5); KNOWN-GAPS 6zzx; no full check): the record keeps the engine's instructions, marks a rewritten
  conversation, keeps a text document's words and says a message it cannot read; one 512 MiB budget for what it
  holds; a caller named by `NETLINK_SOCK_DIAG` (`torq_wire::peer`, shared by the proxy and the broker);
  `torq-agent-scope` (Landlock's abstract-socket and signal scopes, and the families' filter in the service);
  `socketpair` of unix only; avahi refused; the launcher's leaked descriptors closed; a refusal that no longer
  tells the agent the commands; `torq agent run` saying when the fence ended it; NAT64 under an operator's
  prefix written down.
- **What was run for it** (2026-11-17, the check host, on `work/harness-p3`; no full check).
  - *Unit tests, each crate's whole suite, in the dev shell:* torqcli 518, broker 338 (three tests of the old
    table lookup went with it), wire 33 (`peer`: crafted answers, and the real kernel: a connection, a listener
    asked as one, the same ports from 127.0.0.2), secrets 15, agent 60 (+2 ignored), torq-model-proxy 53 (+1
    ignored). `settings/` type-checked (`cargo check`): no errors, no warnings. The broker's timed tests did not
    flake this time.
  - *Each guard broken once, a test seen to fail, then put back:* in the crates, the rewrite mark set to never,
    the budget never refusing, the instructions not recorded, a message that does not read not said (proxy);
    the established-state check and the source address check in `peer::answer` (wire). In VM tests, each from a
    commit in a worktree of its own (removed after): the launcher without `torq-agent-scope` (`agent-run`, the
    abstract socket reached); the scope without the abstract-socket scope and the filter without its
    `socketpair` rule (`agent-run`: a TIPC pair made; `agent-service`: root's abstract socket reached and a TIPC
    pair made in the service, which shows systemd's `RestrictAddressFamilies` does not judge `socketpair`); the
    launcher without its loop that closes descriptors (`agent-run`: the person's two leaked descriptors of
    `/home/dev/secret` inside); avahi's bus name not denied (`agent-run`: answered); the fence's message taken
    out (`agent-run`: not said). One mutation proved nothing: the service without `--families` failed at the
    test's assertion on the unit's text, before it ran anything.
  - *VM tests, `--max-jobs 2`:* `agent-service` passed on its second run (302c4aa; the first was stopped when
    `agent-run` failed beside it, after its new subtest had passed). `agent-run` passed on its third run
    (b3bfe0b): the first stopped at the signal check (a process outside its process namespace, not there for
    it: the check is now to bubblewrap's first process, pid 1), the second at the descriptor check (a pipe of
    bubblewrap's on 3: the check is now that no descriptor is a file of the person's). `model-proxy` passed on
    its second run (b3bfe0b; the first: a later subtest counted alice's lines from the start of the test).
    `secrets`, `agent-units` and `agent-assertions` passed at 60685bf (`agent-assertions` first failed on its
    held text of the service's `ExecStart` and hidden paths, updated).
  - *Not run:* `nix flake check`; a kernel without Landlock's sixth version (the refusal there is written, not
    seen); `claude` typed plainly with a leaked descriptor (the same inner script as `torq agent run`, tested
    there); a desktop's Xwayland socket, geoclue2 and NetworkManager; the real Claude Code's requests through the
    rewrite mark (its own shortening of old tool output may mark requests: not measured); `desktop-agent` and the
    other VM tests.
- **Phase 3's full checks** (2026-11-17, the check host, `nix flake check --keep-going --max-jobs 2`). Two runs,
    and one test alone. At 8e63749: failed in `torq-settings` only, its vendored crates' hash out of date after
    `torq-wire` took `rustix` for the caller's lookup, and in the five checks that need it (`desktop`,
    `desktop-agent`, `desktop-defaults`, `tunnels`, `agent-units-its-own`); every other check passed, `installer`
    among them. The hash was set (ac18d2b, the only change after 8e63749). At ac18d2b: every check passed but
    `desktop-agent`, whose owner was still at the greeter after the password was typed twice (no panel within 30
    seconds; the greeter came up about four minutes after boot, under the run's load). Run alone at the same
    commit it passed (278 seconds). Merged to `main` after that.
- 2026-11-17, **phase 4, its first part: `torq agent engine opencode`**, built on `work/harness-p4` (ADR-058; KNOWN-GAPS
  6zzy; not merged, no full check). In short: upstream's baseline release of opencode 1.15.10, pinned
  (`opencode/package.nix`); `torq agent tools opencode` and `torq agent engine opencode`; its settings in the agent's
  environment (never `/etc/opencode`); the bridge's second arm, ACP (`agent/src/service/engine.rs`); its own HTTP
  server on a port of the agent's own, which the fence lets only that agent's service reach, and a new password at
  every start; "no API key yet" said in plain words. No plain `opencode` command.
  - *Found on the way:* `opencode acp` drives itself through its own server over TCP, which the fence of phase 3
    refuses: behind it, it could not even begin a conversation (`session/new` answered "No models available"), seen
    in a network namespace with the fence's rules; with the per-agent port rules, the same run began one, and its
    server answered 401 without the password and 200 with it. opencode ends a question its model refused (a 401) as
    answered, with nothing said: seen against a stand-in. `OPENCODE_DISABLE_EMBEDDED_WEB_UI` would make its server
    fetch its web interface from opencode's site (its source): not set. Claude Code 2.1.316 runs a slash command
    typed as a question itself (`/cost`, offline, answered by Claude Code): so does opencode's arm, as typed.
  - *What was run (2026-11-17 and the night after, the check host).* The package builds in the Nix sandbox and its
    check runs `--version`; `opencode acp` answered `initialize` from the built package, offline. Unit tests, whole
    suites, in the dev shell: agent 67 (+2 ignored; 7 new for opencode), torqcli 519. TorqOS Settings type-checked
    (`cargo check`), not started. Each new guard in the ACP arm was broken once and a test seen to fail, then put
    back: updates of another conversation taken, updates between questions taken, the replay while a conversation
    opens taken, the no-answer words not said, a session's name not checked. `free` (the free-software check) built.
    `agent-assertions` and `agent-units` built (a new opencode case: its unit's two lines, its port, its settings,
    nothing in /etc/opencode). VM tests, `--max-jobs 2`: `agent-opencode` (new) passed, 10 subtests, on its sixth
    run (the first three never started: the test's own Python, a name not interpolated and its lint; the fourth
    stopped at nft printing an account by its number where the test looked for its name; the fifth at the test's
    own order: its refused question stayed in the conversation, which the stand-in then refused). In it: the real
    opencode answered `torq ask` with the stand-in's words through the proxy, recorded as alice's agent's, with the
    placeholder key and no sign-in; its settings and a 64-hex-digit password in its environment, not on its command
    line, not readable by bob or carol; bob, carol, root, and programs run under `torq agent run` by alice and by bob
    did not reach its server; after the service was started again, the second question went with the first (the
    conversation loaded); only the model's requests reached the stand-in internet, and the one other site opencode
    asked for, `registry.npmjs.org`, was refused and recorded; with carol listening on 7810, nothing alice's agent
    sent reached her; Forget removed the session from opencode's database; `torq agent run -- opencode` ran as the
    agent with TorqOS's settings; a refused question (401) said "opencode got no answer from its model. It has no API
    key yet …". The fence's group check broken (its two accepts without the set): the VM test failed at bob, who got
    the server's 401 (so the password held there too). `agent-service` passed (its schema now lists two engines);
    `agent-run` and `model-proxy` passed, each the first time.
  - *Not run:* `nix flake check`; every other VM test; opencode with a real model (it has no key); a tool, a
    proposal or a permission request from the real opencode (unit tests only); a fence reload while opencode runs
    (the restore is written, not seen); anything on the laptop or a desktop.
- 2026-11-18, **the security reader's round on phase 4's first part** (ADR-058 amended; KNOWN-GAPS 6zzy; on
  `work/harness-p4`, no full check). TCP's simultaneous open closed by conntrack's mark (one byte, a value for each
  agent); opencode's ports kept from people's programs and `torq agent run` (`SocketBindDeny=` on `user.slice` and
  `torq-agents.slice`), each agent's service binding only its own; the bridge saying when its port is taken; ports
  moving when a person is added, and the password in opencode's children, written down.
  - *What was run (the check host).* Unit tests: agent 67 (+2 ignored; the taken-port words in an existing test).
    `agent-opencode` passed, 12 subtests, on its fifth run of the round (the first stopped at the test's own list of
    rule texts; the second at a bind of 7810, which alice's opencode held; the third because `su` from the test
    starts no session, so bob was not under `user.slice`: he binds through `systemd-run --slice=user.slice` now, and
    the test checks where he is; the fourth at the test's own exit codes). New in it: bob refused 7811, 7900 and 7999
    and allowed 7809 and 8000, alice's `torq agent run` the same; the simultaneous open (alice's agent, from a shell
    root moved into her service's control group, connecting from 40000 to 7810 while carol, outside the people's
    slice, bound to 7810 connects to 40000) joins nothing; with carol on 7810, alice's `torq ask` says "opencode cannot
    start: its own port on this machine, 7810, is taken by another program". Mutation, from the working tree (put
    back after): the mark no longer required (an `established` accept before the mark's drop, and the answers from
    the port taken without it) — the VM test failed at the simultaneous open, "carol reached alice's agent's service:
    carol-was-here". (A first try at the mutant took the fence check's use of the mark out too, and did not build:
    shellcheck.)
  - Then, from the commit, in one run: `agent-opencode`, `agent-run`, `agent-service`, `model-proxy` passed and
    `agent-assertions` and `agent-units` built (their first try in this round stopped at shellcheck: the fence
    check named a mark it did not set where no agent has a port, on machines without opencode). Unit tests: agent 67
    (+2 ignored). Not run: `nix flake check`; a real login session's slice (the test puts bob under `user.slice` with
    `systemd-run`); a reload of the fence with opencode running; ports moving when a person is added (a switch
    restarts the changed units: by NixOS's rule for a unit whose text changed, not seen here).
- 2026-11-18, **phase 4's first part's full check** (opencode, ADR-058, with the panel applet's quicker look from
  `main`, eae943e), at 9625ac4 on the check host: `nix flake check --keep-going --max-jobs 2` ended 1 with three
  VM tests failed, each passing run alone after (`nix build .#checks.x86_64-linux.<name>`, one after another):
  `agents-per-person` (its 14th waiting proposal answered in 30.21 s, past the test's `socat -t 30`: the check of
  each proposal is slow under load; 218 s alone), `desktop-agent` (the owner's login not at COSMIC's panel in 30 s,
  as in phase 3's full check; 537 s alone) and `desktop` (no approval dialog seen; 542 s alone). Every other check
  passed in the full run. Merged to `main`. Not run: opencode with a real model, on the laptop or on a desktop.
- 2026-11-18, **phase 4, its second part: the model's API key as a TorqOS secret, added by the proxy**, built on
  `work/harness-p4b` (ADR-059; KNOWN-GAPS 6zzz; not merged, no full check). A rule's `model` use (Anthropic); the
  broker's `secret-model-key` (the person's own key before the machine's); the secrets daemon's model socket, the
  proxy's account alone; the proxy putting the key in place of TorqOS's placeholder (one file), only for the model's
  messages, held 30 seconds; its own 401 with what to do where there is none; the record naming the secret;
  `allow <name> model anthropic` and the Secrets page's rows.
  - *Found on the way:* the broker's socket refuses `--agent` from every caller, so the daemon's first question
    (`--agent <account>`) was refused for every key: renamed `--agent-account`, and a test passes the daemon's exact
    words through that guard (found by the VM test). The broker's asking tests (a 400 ms wait for a person) failed in
    the Nix sandbox under the full check's load three times in four, at the commit before this work too: the wait is
    2 s in those tests now.
  - *What was run (the check host, beside a full check in another worktree).* Unit tests, whole suites, in the dev
    shell: torqcli 521, broker 339, wire 34, secrets 18, agent 67 (+2 ignored), torq-model-proxy 54 (+1 ignored).
    TorqOS Settings type-checked (`cargo check`), not started; no Cargo.lock changed. Mutation, put back after: the
    daemon's uid check answering any uid but root's, or root's too, failed `only_the_proxys_account_is_answered` and
    `a_caller_that_is_not_the_proxy_is_closed_unanswered` (the second also in the package's own build, before the
    VM); the placeholder match taking any one `x-api-key` failed `only_the_placeholder_alone_asks_for_ours` and five
    of the proxy's integration tests (one hung, killed). VM tests, `--max-jobs 1`: `model-key` (new, 6 subtests)
    passed on its seventh run (the first never started: the test's own Python named a variable as the driver's; the
    second found `--agent` above; the third to fifth stopped at the broker's flaky asking tests, then at the test's
    own background `sleep` holding its output, then at the key in su's arguments the journal keeps, the test's own
    doing; the sixth at the test's own count of bob's 30 seconds). In it: no key, a 401 in Anthropic's shape naming
    `request system secret set anthropic user alice`, nothing sent; the model socket refused to both agents, alice and
    carol at the folder ("Permission denied"), and root, who passes the folder, answered nothing and logged; alice's
    own key, set over the broker's socket and allowed with torqcli, reached the stand-in as `x-api-key` with nothing
    else, the record naming `user/alice/anthropic`; the value in no file under /home /root /tmp /run /dev/shm /var
    /etc, not in the journal read with every field, the ledger, any process's environment (an agent's process
    running), the proxy's folder; a request with its own `Authorization`, and one with a key of its own, untouched; the
    machine's key to bob's agent, alice's own still hers; after both were deleted, each agent's requests answered 401
    within 29.8 seconds. `agent-opencode` passed (12 subtests, first run): the real opencode's requests reached the
    stand-in with alice's key in place of the placeholder; after her key was deleted, the proxy's 401 and the bridge's
    words. `secrets`, `model-proxy` passed, and `agent-assertions` built (the model folder's line, only where there
    are agents).
  - *Not run:* `nix flake check`; every other VM test; a real Anthropic key or service; the Secrets page on a desktop;
    the laptop.
  - *Reworked the same day (the controller's decisions):* the model proxy now asks the broker itself
    (`secret-model-key`, which the broker's gate answers to the `torq-model-proxy` account alone, by its kernel-read
    uid, and the proxy may ask nothing else); the secrets daemon is out of it (`secrets/src/model.rs`, its socket
    folder and `MODEL_SOCKET` removed). The first hand-out's ledger entry says it was asked by the model proxy; the
    daemon's log of each hand-out is gone, the record and that entry standing in for it. The 2 s wait in the broker's
    asking tests is kept. Unit tests: broker 339, wire 34, secrets 15, torq-model-proxy 55 (+1 ignored). Mutation:
    the gate letting the secrets daemon's uid through as well failed `a_secret_is_its_owners` (at uid 989); with that
    test's list also left without 989, so that the package built, `model-key` failed where the daemon's account was
    answered alice's key. VM tests, from the commits, one at a time, `--max-jobs 1`: `model-key` passed (6 subtests) on
    its second run (the first stopped at the test's own words for root, which the socket refuses before any command):
    the secrets daemon's account, both agents', alice, carol, root, nobody and torq-check refused `secret-model-key` with
    alice's key set, the proxy's account answered it, refused an account that is no one's agent and refused `log`; each
    agent's key stopped 30.5 seconds after the deletion (polled every 2 s). `agent-opencode` (12), `secrets` (16) and
    `model-proxy` (14) passed, and `agent-assertions` built (its case now: the proxy's unit may open a unix socket).
- 2026-11-18, **the security reader's round on phase 4's second part** (ADR-059 amended; KNOWN-GAPS 6zzx, 6zzz; on
  `work/harness-p4b`, rebased onto `main` at 319edd3; no full check). M1: the model's service is no way round the
  fence: while the agents' web is closed the proxy reads every `POST /v1/messages…` it passes and refuses one that
  names MCP servers, turns the MCP connector on or carries a tool of a type that is not a client tool's, with the
  key or a credential of its own, and one that would get the key and cannot be read (`proxy/src/outside.rs`;
  `outcome: refused`, `server_tools`, `mcp_servers` in the record). L1: a "none" kept 5 s, one ask per agent and
  provider at a time, three of the broker at once, the rest waiting. L2: keys kept by agent and provider. L3: the
  ledger's first hand-out is of each value (its file's inode and time). L4: `anthropic-organization-id` dropped on
  answers to requests that got the key.
  - *What was run (the check host).* Unit tests: torq-model-proxy 59 (+1 ignored), broker BROKER, wire 34,
    torqcli 521. Mutation, put back after: a server tool whose type begins `web_` taken for a client tool failed
    both of `outside`'s tests and `the_model_is_not_a_way_round_the_fence`; the check skipped for requests that get
    the key failed the latter. On the way: a body's size hint that set its lower bound before its upper panicked
    in http-body, and hung one test (its task gone): the upper is set first now. TorqOS Settings type-checked. VM tests,
    one at a time, `--max-jobs 1`: `model-key` passed (8 subtests) on its third run (the first stopped at the test's own
    configuration, a line lost in an edit; the second where alice's key was first used within the 5 seconds a "none" is
    kept, the test now waits them out): with the web closed an agent's request with the placeholder naming an MCP server
    was answered 403 in words naming `torq agent network web`, never reached the stand-in, and was recorded `refused`
    with the address; after switching to the web open, the same request passed with alice's key and was recorded with
    the address; the keys stopped 29.7 s after the deletion. `model-proxy` (14) and `agent-opencode` (12) passed first
    time: opencode's own requests carry no server tool. Not run: `nix flake check`; a real Claude Code (whether its web
    search and fetching are server tools, and their refusal's words in its window), a real Anthropic.
  - *Then the controller's decisions:* the agent's 403 says only that TorqOS refused a request that asks the model's
    service to reach the network for it (ADR-057), the record's words also how the person opens it (`torq agent
    network web`); Anthropic's typed client tools (`bash_…`, `text_editor_…`, `computer_…`, `memory_…`) pass as client
    tools; a body naming a key twice where the proxy reads (the request's keys, its tools and MCP servers at any
    depth, a batch's requests and params) is refused (a parser differential). Unit tests: torq-model-proxy 61 (+1
    ignored). Mutation, put back after: the key-twice check answering "none twice" failed `a_key_named_twice_is_refused`
    and `the_model_is_not_a_way_round_the_fence`; `code_…` taken for a client type failed
    `anthropics_typed_client_tools_are_client_tools`. VM tests, one at a time, `--max-jobs 1`: `model-key` (8 subtests;
    the agent's 403 names no setting, the record's line names `torq agent network web`; the keys stopped 30.0 s after
    the deletion) and `model-proxy` (14) passed, each the first time.
- 2026-11-18, **what an agent keeps, bounded** (ADR-060; KNOWN-GAPS 6zzza; on `work/harness-p4h`, not merged, no full
  check). `torq agent history days` (30): Claude Code's `cleanupPeriodDays` in the agents' managed settings; opencode's
  old conversations deleted by the bridge at its start with opencode's own `session list` and `session delete`.
  `torq agent home limit` (10G): each agent's home a btrfs subvolume with a simple-quota limit, made at the machine's
  start (`torq-agent-homes.service`); no subvolume of the agent's own (seccomp); `show system agent` (new) and the
  Agent page say what the home holds; the bridge says, in words, when it is full.
  - *Found on the way:* Claude Code 2.1.316 sweeps its transcripts about 5 s after a process starts, at most once a
    day, in its long-lived stream-json mode too (by hand on the check host, offline, outside any unit: a 40-day-old
    transcript deleted at 30 days, a 10-day-old one at 5; a `-p` run that ends at once never sweeps). opencode 1.15.10
    has no retention setting (its source). On btrfs with simple quotas, a full home refuses even the opening of a new
    file (EDQUOT at `open`, not at `write`): the bridge's first look missed that and the VM test caught it.
  - *What was run (the check host).* Unit tests, whole suites: wire 39, agent 71 (+2 ignored), torqcli 520, the
    broker's test of what an agent may never propose (one case extended). TorqOS Settings type-checked (`cargo
    check`), not started. `agent-assertions` and `agent-units` built. VM tests, one at a time, `--max-jobs 1`:
    `agent-home` (new, /var/lib on a btrfs disk) passed, 6 subtests, on its fourth run (the first three stopped at the
    test's own reading of the whole schema, at the EDQUOT-at-open above, and at bob, who is no administrator, using
    `torq agent run`); `agent-opencode` passed, 13 subtests (the old conversation deleted, the kept one not);
    `agent-service` passed, 29 subtests (ext4: "No limit" said); `agent-mcp` passed, 6 subtests. Mutations, each alone, put
    back after: the seccomp rule for subvolumes taken out (`agent-home` failed: the agent's `btrfs subvolume create`
    succeeded); the qgroup limit not set (failed at the limit's subtest); the home converted while the machine runs
    (failed: "limited" where "later" was due); the open's EDQUOT not judged (the VM test's third run, above); the kept
    conversation not spared by the prune (the unit test failed).
  - *Not run:* `nix flake check`; Claude Code's sweep inside the agent's unit; the real Claude Code or opencode
    against a full home; a switch that changes the limit (by NixOS's rule the unit's changed command restarts it);
    anything on the laptop.
- 2026-11-22 to 24, **the security reader's round on ADR-060** (ADR-060 amended; KNOWN-GAPS 6zzza; on
  `work/harness-p4h`, no full check). No clone, dedupe or `copy_file_range` for anything run as an agent (a block
  cloned into the home cost it nothing under simple quotas); the service's `/tmp` and `/var/tmp` in memory, and
  `/var/tmp` and `/dev/shm` under `torq agent run`; what the service keeps a subvolume with 256 MiB of its own; new
  places made subvolumes, never converted; a folder converted out of the agent's reach (staging, a room check, sync,
  a mark, subvolumes inside it deleted), and any conversion cut short finished or undone at every run; fail closed
  (the engine not started, `torq agent run` refused, with words); `TimeoutStartSec`, no wait for logins; `off`, and
  the owner's choice of 10G on by default; opencode's listing read from its last `[` line, an unreadable one said.
  - *What was run (the check host, one VM test at a time, `--max-jobs 1`).* Unit tests: wire 39, agent 72 (+2
    ignored; new: a home without its limit starts no engine, an unreadable listing said), torqcli 520. `agent-home`
    passed, 10 subtests, the disk in the install's layout (`@var-lib`), on its sixth try (two stopped in the broker's
    own build at two secrets tests timing out under another builder's load, unchanged by this and passing on the
    next; one at the test's name `log`, the driver's; one at the format of `btrfs subvolume list`). In it the
    over-long path failed the copy ("File name too long") and the home was left as it was. `agent-service` passed
    (29 subtests) and `agent-opencode` (13). Mutations, each alone, put back after: the clone ioctls allowed (the VM
    test failed: `cp --reflink=always` succeeded as the agent); the put-back of a staged tree skipped (failed:
    "something left behind"); the bridge's fail-closed check skipped (its unit test failed first, so the package did
    not build); the launcher's taking `blocked` as ready (the VM test failed: `torq agent run -- true` ran).
  - *Not run:* `nix flake check`; a conversion of a large home or one stopped by the timeout; a reload of quotas
    already in full mode; anything on the laptop.
- 2026-11-24, phase 4, the local model, built on `work/harness-p4c` (from `work/harness-p4b` at 08c96bc; not merged, no
  full check). ADR-061 has the choices, KNOWN-GAPS 6zzzb what is open. `torq agent local model <name>` (two models in
  `local-model/catalogue.nix`), `torq-llm` with no network on `/run/torq-llm/llm.sock`, the proxy's `POST
  /local/v1/chat/completions` read and recorded in the OpenAI shape, opencode's provider `local` and `torq agent
  opencodeModel`.
- **What was run for it** (2026-11-23 and 24, the check host, while another builder ran VM tests).
  - *By hand, before the tests:* `nix-prefetch-url` of the smaller model (Qwen2.5 Coder 1.5B Instruct Q4_K_M at commit
    f86cb2c1…): 1,117,320,768 bytes, sha256 `cc324af0…b046`, matching Hugging Face's own record. TorqOS's llama.cpp
    (nixpkgs' b9190 with `GGML_CPU_ALL_VARIANTS`) built in 8 min 45 s with 8 cores; on the check host it loaded its
    `sandybridge` (AVX) variant and `llama-bench` of the 4B model with 4 threads read 13.0 tokens a second and wrote
    6.5 (the brief: nixpkgs' plain build 7.7 and 2.0, an AVX-only build 14.1 and 6.5; the 8-thread figures were
    spoiled by the other builder's load). The real opencode 1.15.10 against llama-server with stories260K, in a network
    namespace: its question was 6,226 tokens, past the file's 2,048, which llama.cpp refused ("exceeds the available
    context size"); with the context told otherwise (`--override-kv`, the catalogue's `contextKey`, for that test
    model only) it ended `end_turn`, 64 tokens written. Its default of up to 8 GiB of earlier prompts kept in memory
    was found there, and bounded (`--cache-ram 1024`).
  - *Unit tests*, each crate's whole suite: torq-model-proxy 70 (+1 ignored, by hand): the OpenAI shape's request and
    answer, streamed in pieces of every size and whole, its error, a conversation rewritten; the one route, every
    other path and method refused and not reaching the stand-in socket, no local model, a model not running; an answer
    of a known length now ends `complete` (it was recorded `interrupted`, Anthropic's too). torqcli 522 (the activity
    view's "local model" words; the schema refuses a name not in the list), agent 67 (+2 ignored), wire 34, broker:
    339, its test of `torq.*` naming the local model's settings. The settings crate type-checks.
    Mutation, put back after: the route's check loosened to anything under `/local/` failed
    `only_post_to_chat_completions_is_the_agents` and `anything_else_asked_of_the_local_model_is_refused`.
  - *Evaluation:* `agent-assertions` passed after two fixes of its own (the tmpfiles entry compared by its fields;
    opencode's settings merged as a module): nothing of a local model where none is set; the unit's network, account,
    socket directory and environment; opencode's settings; threads, context, memory; a name not in the list refused;
    each change to the account or to the unit's network refused by its assertion.
  - *VM tests*, one at a time, `--max-jobs 1`: `local-model` (7 subtests) passed on its fourth run. The first
    failed at evaluation (no password for the test's people), the second because the test's catalogue entry
    replaced TorqOS's two models instead of joining them (the catalogue is now a definition, not a default), the
    third because a streamed request of the test's own asked no usage. In it: alice's agent's request answered whole
    and streamed and recorded `local`; eleven other paths and methods answered 404 in words and recorded `refused`;
    her agent's account, outside every sandbox, refused at the directory, the socket absent under `torq agent run`,
    hidden in her service, bob and `nobody` refused, the proxy's account answered; `torq-llm`'s namespace holding its
    loopback alone, a server on the machine's own address reached from outside it and not from inside; its environment
    empty; the real opencode's two requests (its title, 2,449 bytes, 1.1 s; its question, 34,917 bytes, 6,104 tokens,
    11.0 s) answered through the proxy and recorded with its conversation, nothing asked of Anthropic; and alice's
    agent's `set torq agent local model …; commit` refused by the broker: "the agent may not change
    torq.agent.local.model". Mutation, each in a copy of the tree: the directory 2755 and the unit's umask 0000 failed
    "no agent connects to the model's socket itself" (alice's agent read `{"status":"ok"}`); `PrivateNetwork` taken
    away (and its assertion) failed "torq-llm has no network" (eth0 and eth1 in its namespace). `model-proxy` (15
    subtests, with a new one: no local model, nothing of it, and `/local` answered in words) and `agent-opencode` (12)
    passed first time.
  - *Not run:* `nix flake check`; either real model under the unit or with opencode; any machine with AVX2; the
    laptop.
- 2026-11-30, **phase 4's rest merged and checked** (`work/phase4`: ADR-059, ADR-060 and ADR-061 together; then
  `main`). The owner had tried the agents' pieces on the laptop. The merge's conflicts were each side's additions,
  kept both. Unit tests, each crate's whole suite: torqcli 523, broker 339, wire 40, secrets 15, agent 73 (+2
  ignored), torq-model-proxy 70 (+1 ignored). The full check, each of the 43 checks built alone (`--max-jobs 1`; one
  `nix flake check` outgrows the check host's 15 GB, as `agent-units`' evaluation alone held 12.9 GB): the first run
  stopped at `local-model`. **Found by it:** ADR-060's pruning at the service's start (`opencode session list`) and the
  first question's opencode made opencode's database at once on a fresh home, and the second failed ("Failed to run
  the query 'PRAGMA journal_mode = WAL'"); neither branch alone had both. Fixed at 421ec70: no engine starts before
  the pruning has ended (a gate it opens however it ends); a new unit test, which fails with the wait skipped. The
  second run, at 421ec70: 42 passed, `local-model` among them; `tree` failed because `cli/src/nixos-fixture.json`'s
  fence lacked `torq.modelProxy` (ADR-059's) and `torq.localModel` (ADR-061's), which no branch had had a full check
  to find; with them, `tree` and torqcli's tests in the build passed. The fixture is read only by tests, so the other
  42 were not run again. *Not run:* either real model under the unit; the real Claude Code inside the unit.
