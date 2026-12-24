# CLAUDE.md — TorqOS

> **TorqOS** in prose, `torq` in code, commands and paths. Renamed from the placeholder "Kestrel"
> on 2026-10-30; GitHub: `torqosorg/torqos`.

## What this project is

TorqOS is a **thin operating system** built on **NixOS**, where **the configuration is the
device** (ADR-019), with **one base and two faces** (ADR-034): the sysadmin's server as code in
git, and a person's desktop or laptop that an AI can drive safely. Its goals:

1. **One configuration defines the machine.** Like a network device's config: `torqcli` edits one
   tree, every NixOS setting plus plain Nix config files, kept in the machine's config git repo
   (`docs/CONFIG-IS-THE-DEVICE.md`). torq is the small, tightly controlled configuration part of
   the OS; everything else is plain NixOS. With a remote, the machine is a URL (ADR-036).
2. **Every change is controlled, auditable and reversible.** A small privileged **broker** is the
   only writer of the config repo: each change is a git commit that becomes a bootable NixOS
   generation, recorded in a tamper-evident ledger, undoable in one command.
3. **The AI fenced, people free — and next, not later.** The agent is an account the kernel
   vouches for (ADR-035), unprivileged; it only *proposes* configuration changes; people stay free
   (anything in their own home, any change they approve). The desktop is a *configuration*
   (`torqos-desktop`) loaded on the same base, not a product (ADR-034). torqcli is the agent's
   interface first, the administrator's second.

Not goals: laptop-*specific* or touch-first design, reference hardware, a smoothness target;
building a sync service (ADR-038); running a service of our own for the binary cache (it is Cachix's, ADR-068); preventing root (the agent
cannot get it; the owner can, not silently — ADR-035). Owner-rooted boot security is later
(`docs/ROADMAP.md`).

Read `docs/VISION.md` first, then `docs/ARCHITECTURE.md`. The owner's procedure for steering
sessions — what to build next, where a fresh session validates — is `docs/DRIVING.md`.

## The one rule that shapes everything

**The AI never changes the running system directly.** It edits the system *configuration*
(the local git repo at `/var/lib/torq/config`), and the broker builds the system from it.
That is what makes auditing and reversal automatic. Do not add code paths that bypass this.

## Repository layout

```
flake.nix              entry point: images, VMs, checks, packages, the dev shell
modules/               the distribution, as NixOS modules (torq.* options)
  base.nix             nix settings, users, locale, core packages
  security.nix         hardening (boot chain and TPM: later)
  desktop.nix          a desktop (COSMIC, ADR-045), off in the base; the torqos-desktop configuration's (ADR-034, M4)
  broker.nix           the privileged change broker service + config repo; the account torq-check and the check of an agent's proposal (ADR-056)
  shell.nix            the login shell: zsh + oh-my-zsh and the TorqOS prompt (shell/torq.zsh-theme)
  setup.nix            first-boot setup, at the console of a machine made from the image
  installer.nix        the ISO installer's console: the image onto a chosen disk (ADR-031)
  releases.nix         where a machine takes TorqOS from, signatures checked (ADR-028)
  settings-fence.nix   what the configuration tree may never change
  dev.nix              development mode (ADR-009) — and the assertion that guards a path: source
  secrets.nix          torq-secrets: a program uses a secret and never reads it (ADR-052)
  model-proxy.nix      torq-model-proxy and the fence around the agents' network: what an agent asks its model, recorded; the sites it may reach, `torq.agent.network` (ADR-057)
  local-model.nix      a local model for the agents: torq-llm, llama.cpp with no network on a socket only the model proxy reaches, `torq.agent.local` (ADR-061)
  agent.nix            each person's agent account torq-agent-<person>, what it may propose, `torq agent run`, `torq agent provider`/`model`/`endpoint` and torq-agent@<person>, TorqOS's own agent, `torq agent journal` (ADR-041, ADR-051 3, ADR-064)
  agent-dock.nix       the TorqOS AI dock at the screen's edge, off by default: a layer-shell pill that opens into the agent's conversation, `torq.agent.dock` (ADR-065; built as an experiment, parked by the owner)
  agent-home.nix       what an agent keeps, bounded: `torq agent history days`, `torq.agent.sessions.max` (several conversations, ADR-067), `torq agent home limit` (each agent's home a btrfs subvolume with a quota, made at boot; ADR-060)
  agent-projects.nix   a person's projects, their folders for their agent (ADR-062): `users/<name>/projects.json`, the harnesses enabled for the projects' VMs (`torq agent projects harness …`), `torq.agent.projects.web`
  agent-guest.nix      the projects' micro-VM guest (microvm.nix) and the host's units around it (ADR-062): one template per person, `torq-project-<person>@<project>.service`, run as the locked account `torq-project-<person>`, never the person's agent's (amended 2026-12-18)
hosts/
  image/               the release image's own system (`.#image`, `.#image-vmdk`)
  installer/           the ISO installer's system and the image it carries (`.#iso`)
  dev-vm/              throwaway VM (`.#nixosConfigurations.dev-vm-x86_64`; an aarch64 one is defined but nothing builds it)
templates/config/      the per-machine config repo the broker manages
                       (`nix flake new -t .#config /var/lib/torq/config`)
broker/                Rust crate: torq-broker (ledger, policy, git, rebuild, rollback)
cli/                   Rust crate: torqcli — the grammar, the candidate, the tree (ADR-025)
agent/                 Rust crate: torq-agent-service — each person's agent on its socket: TorqOS's API-only harness, its tools, file requests to the person (ADR-064);
                       torq-mcp — TorqOS's tools for a coding tool, an MCP server (ADR-051 7)
proxy/                 Rust crate: torq-model-proxy — the relay to the model, its record, the sites an agent may reach (ADR-057; modules/model-proxy.nix)
local-model/           the local models TorqOS knows (catalogue.nix: each file by commit and sha256) and its llama.cpp build (ADR-061)
opencode/              opencode, upstream's baseline release, pinned (ADR-058); since ADR-064 run in the projects' VMs alone (ADR-062 9), not as anyone's agent
wire/                  Rust crate: torq-wire — the socket's types and the ledger's words, shared by the three (ADR-044); the record's words (`activity`, ADR-057)
tests/                 NixOS VM tests
release/               allowed_signers: the keys a machine trusts a release from
.github/workflows/     test (pull requests, by hand, each release), image (by hand, each release), weekly nixpkgs bump, release on a v* tag
branding/              the TorqOS logo, icons, terminal logos and palette (modules/branding.nix)
secrets/               Rust crate: torq-secrets, the secrets daemon (ADR-052; modules/secrets.nix)
scripts/               bump-version (the release)
settings/              Rust crate: torq-settings (TorqOS Settings, ADR-045 2; its Agent and Secrets pages), torq-applet (the panel, ADR-049), torq-tunnel(s) (SSH tunnels, ADR-050),
                       torq-agent-applet, torq-agent-ui and torq-crash-watch (the person's agent: panel, window, crashes offered, ADR-051 4),
                       torq-agent-dock (the AI dock at the screen's edge, ADR-065; off by default),
                       torq-markdown (Markdown documents: the viewer, Quick Look, `--check`, ADR-066),
                       on torqcli's library (torq::agent); cli/ also builds torq-agent-launcher (the launcher's `ask`)
docs/                  design docs and decision log
```

Two repos, on purpose:
- **This repo** = the distribution (modules, broker source, docs). Developed normally, on GitHub.
- **`/var/lib/torq/config`** on each machine = that machine's config, a small flake that imports
  this repo via `torq.lib.mkSystem`. Local by default (an optional remote, ADR-036). Written only by the broker.

## Commands

The Rust toolchain is not installed in the system: it comes from the flake's dev shell, so the
machine stays thin. `nix develop` for a shell, or `nix develop --command …` for one command.

```bash
# The Rust crates
nix develop --command bash -c 'cd broker && cargo test'   # incl. ledger tamper detection
nix develop --command bash -c 'cd cli    && cargo test'   # the grammar, candidate, tree
nix develop --command bash -c 'cd agent  && cargo test'   # the agent's service against a stand-in engine; torq-mcp
nix develop --command bash -c 'cd wire   && cargo test'   # torq-wire: the socket's bytes (ledger fixtures: the broker's)
nix develop --command bash -c 'cd secrets && cargo test'  # torq-secrets
nix develop --command bash -c 'cd proxy  && cargo test'   # torq-model-proxy, against a stand-in for the model's service
nix develop .#torq-settings -c bash -c 'cd settings && cargo test'  # the dock's surface geometry

# Nix — x86_64 only: aarch64 is neither built nor tested during development (ADR-030, amended)
nix flake check                                   # eval + tree checks + VM tests
nix build .#checks.x86_64-linux.trust-loop        # one VM test
nix build .#checks.x86_64-linux.image             # boot, setup, a commit, a signed update
nix build .#image                                 # the qcow2 (.#image-vmdk for ESXi)
nix build .#iso                                   # the ISO installer, for real hardware (ADR-031)
nix build .#checks.x86_64-linux.installer         # USB stick → chosen disk → its first boot
nix build .#nixosConfigurations.dev-vm-x86_64.config.system.build.vm
./result/bin/run-torq-dev-vm                      # boot the throwaway VM (dev / torq)

# Against this machine's config repo (dev mode: sudo needs no password)
sudo torq-broker propose --diff change.diff --reason "..." --actor user
sudo torq-broker apply <seq> --approved-by $USER
sudo torq-broker revert <applied-seq> --approved-by $USER
sudo torq-broker log && sudo torq-broker verify && sudo torq-broker status
```

The VM tests need `/dev/kvm` to be quick; the check host has it (ESXi exposes nested
virtualisation). Without it QEMU falls back to TCG and they take minutes.

## Current milestone: after 0.5.0 (2026-12-19)

Released so far: `v0.1.0` to `v0.3.2` (v0.3.2 on 2026-11-09), `v0.4.0-rc1` as a pre-release (2026-11-11): the
**desktop** (the COSMIC line) and **secrets** (ADR-052 steps 1 to 3, command line only); `v0.5.0` (2026-12-19), the
first release after releases were parked (2026-11-12 to 2026-12-18): everything below that was on `main` then; and
`v0.5.1` (2026-12-19): the binary cache of TorqOS's own programs (ADR-068) and each release file named with its version;
`v0.5.2` (2026-12-20): one evaluation per commit (ADR-069: the password first, then the broker evaluates once and
torqcli shows what it found; ROADMAP "After 0.5.0", KNOWN-GAPS 6zzzg); `v0.5.3` (2026-12-22): an earlier ledgered system
running is said, not drift (ADR-070), and the audit of 2026-12-18's fixes; `v0.5.4` (2026-12-22): `torq adminsNeedPassword false`, an
administrator's change without a password, where the machine says so; asked by default (ADR-071); `v0.5.5` (2026-12-22): a
machine in dev mode can update again, Claude Code from nixpkgs (KNOWN-GAPS 6zzzk); `v0.5.6` (2026-12-23): several snapshots
deleted at once, with one password (KNOWN-GAPS 6zzzl); `v0.5.7` (2026-12-23): the projects bind fix (GHSA-wmjc-xpj2-h8ph, a
root escalation in 0.5.0 to 0.5.6), a failed rebuild says why, a non-administrator's waiting proposals limited. Nothing is released until its tag's
workflow has published it.

Released in 0.5.0 (on `main` before it, unreleased until then): the agents work (ADR-051 as amended by ADR-055: one agent account per person,
`torq-agent-<person>`, its service, applet and window, `torq-mcp`), secrets steps
1 to 5 including the approval flow (ADR-052 step 4: waiting uses, grants, `secret-grant --replace`, the
panel applet's dialog, and the Secrets page in TorqOS Settings), and several polish rounds
(2026-11-12 to 2026-11-14). The old branch `work/agents` and its tag `park/agents-known-good` are
only history now. Nothing may be said to be released that is only on `main`.

The agent's plan (ADR-055, 2026-11-15; `docs/HARNESS-AS-A-SYSTEM.md` is the plan and says what is done): the
machine's agent is the person's coding tool, Claude Code first; TorqOS writes no agent. Phase 1, on `main`, is
the bridge: `torq agent engine claude-code`, the agent's service running that engine as `torq-agent-<person>`,
`claude` typed in a terminal (`torq agent claude`), and a person's standing instructions for their agent (`torq
agent instructions`). Phase 2 (2026-11-16, on `main` since its full check passed at f82d281)
removed TorqOS's own loop: `torq-doctor`, `torq doctor`, `torq agent propose`,
the settings under `torq agent doctor` and `torq agent model` with the local model's unit, the
`torq-resident-<person>` accounts, the broker's resident rule and session trust. Every proposal of an agent's
waits for its person. Do not bring any of it back as a stub: a local model returns with opencode (phase 4).
Phase 3 (on `main` since its full check passed at ac18d2b, 2026-11-17) is the model proxy and its record (ADR-057):
`torq-model-proxy` on 127.0.0.1:7801 records each agent's conversations with its model, the agents' network is
closed by nft (`inet torq_agents`): an agent reaches the proxy, which passes on its requests to the model and to
the sites its person allowed, and nothing else on the network; a person reads the
record with `show system agent activity` or the Agent Activity page in TorqOS Settings. Phase 4's first part (on
`main` since its full check passed at 9625ac4, 2026-11-18) is opencode as the second engine (ADR-058:
`torq agent engine opencode`, upstream's pinned baseline build, driven over ACP, its own port fenced for its agent
alone). Phase 4's rest is on `main` since 2026-11-30 (its full check below): the model's API key as a TorqOS secret
(ADR-059); what an agent keeps, bounded (ADR-060): `torq agent history days` (Claude Code's `cleanupPeriodDays`;
opencode's old conversations deleted by the bridge, before its first question) and `torq agent home limit` (each
agent's home a btrfs subvolume with a simple-quota limit, `show system agent` says how full); and a local model
(ADR-061: `torq agent local model <name>`, `torq-llm`, the proxy's `/local/v1/chat/completions`).
**Next (decided by the owner 2026-12-10; ADR-064, ADR-062 amended, ADR-063 dropped):**
1. **ADR-064 (Internal API-only agent), on `main` since 2026-12-11 (8dbd127; full check below):** TorqOS becomes its own small Rust API-only harness for the internal OS
   assistant (`torq-agent@<person>`), talking via `torq-model-proxy` to Anthropic, OpenAI-compatible APIs (key in
   TorqOS Secrets) or local `torq-llm`, with OS tools, bounded sandbox shell, and person-asked file view/edit over
   the agent socket (keeping `ProtectHome=true`). Removes Claude Code/opencode subprocess bridges, opencode port
   fencing, and plain `claude` PATH hijacking so normal NixOS tools (`claude`, `opencode`, Paseo) run freely outside
   TorqOS.
2. **ADR-062 MVP (Projects, on `main` since 2026-12-11, 356b293; checked with the rest on 2026-12-18,
   below):** explicit opt-in isolated micro-VMs (`torq ai <harness> [project]`) with read-only host-exec fence and
   project-tagged proxy, no PATH hijacking, ADR-063 dropped (recommend Projects instead of blocking user space);
   heavier bridges deferred until after UX & Desktop.
3. **UX & Desktop (Phase 5 + M4 gaps)**, then a focused bug sweep.
4. **ADR-067 (several conversations), on `main` since 2026-12-13 (35bbfe3; checked with the rest on 2026-12-18):** each
   conversation one file in the agent state folder, ids `torq-<unix>-<n>`, the cap `torq.agent.sessions.max` (50),
   one current conversation for `torq ask`, the applet and the window, `show/request system agent sessions`, and a
   title the model writes once after the first answer (the first question when it cannot). See the ADR.

Milestones as built (`docs/ROADMAP.md`'s checkboxes are the most current record): M1, M1.5, M2 and M3
are done. M3.5 (the install on real hardware) is partly done: the offline first build, network-first
setup and the laptop install are built; the console UI, the answers file, recipes and the
installer's other ways are not. M4 (the desktop) is largely built. M5 (the agent): v0.3.x released the old
loop's non-GUI half (doctor mode, proposals, session trust), of which doctor mode and session trust are
removed since phase 2; the agent as it is now (ADR-055) is unreleased.

## Engineering principles

- **Privileged code is Rust**, small, and boring. The broker must stay auditable line by line.
- **No `unsafe`, no dead code — the compiler forbids them** (ADR-020): `#![forbid(unsafe_code)]` and
  `#![forbid(dead_code)]` at every crate root. Never add `#[allow(dead_code)]`, `#[allow(unsafe_code)]`
  or an `unsafe` block: use a safe API (rustix, std), delete the dead code, or redesign. A derive
  macro that writes an `allow` (clap's) is not used.
- **The base is CLI only.** The one graphical piece, `settings/` (TorqOS Settings and the panel applets, desktop only), is a client of the broker's socket and has no privilege of its own. The agent runs unprivileged and sandboxed.
- **Everything declarative.** If it isn't in the config repo, it doesn't exist after a rebuild.
- **Test the trust properties, not just features.** Every security or reversibility claim
  should have a NixOS VM test (`tests/`) that would fail if the claim broke.
- **Thin.** What the system does not need is not installed; torq stays small.
- **Prefer existing, maintained components** (NixOS, nixpkgs, the real Linux tools, the person's coding
  tool, MCP). Original work goes into the broker, ledger, torqcli and the agent tools.

## Guardrails for Claude Code working in this repo

- Never weaken a security default to make something work. Add an explicit, documented option
  instead, defaulting to the secure value.
- Never give the agent a code path to: modify its own permissions, disable/edit the ledger,
  touch Secure Boot keys, or run arbitrary root commands. Those are user-only, done by a person at a terminal.
- Record significant design choices in `docs/DECISIONS.md` (short ADR entries).
- Keep `docs/` in sync when behaviour changes.

## Current status (read this first), 2026-11-14

- **What is released:** `v0.1.0` to `v0.3.2`, `v0.4.0-rc1` as a pre-release (2026-11-11), `v0.5.0` and `v0.5.1` (2026-12-19), `v0.5.2` (2026-12-20), `v0.5.3`, `v0.5.4` and `v0.5.5` (2026-12-22), `v0.5.6` and `v0.5.7` (2026-12-23), x86_64
  only (images: qcow2, VMDK; the ISO installer since v0.2.0). No aarch64 downloads exist for 0.3.x,
  and nothing builds or tests aarch64. Releases: see the milestone above.
- **What `main` holds beyond rc1:** the agents work, secrets steps 4 and 5 and several polish rounds
  (above), none of it released. The desktop (in rc1): COSMIC through NixOS's modules, TorqOS Settings,
  a panel applet, an SSH-tunnels applet, approval through a polkit dialog (`modules/desktop.nix`,
  `settings/`, off by default). Setup has a network/Wi-Fi step and a "new machine or from a
  repository" question. The desktop has run on exactly one physical machine, the owner's ASUS
  Zenbook S 16; the agent's applet, window and Agent page, the approval dialog and the Secrets page
  have not been seen on any real desktop (`docs/HANDOFF-agents.md`).
- **Secrets:** `torq-secrets` (`secrets/`, `modules/secrets.nix`). ADR-052 steps 1 to 3 are in rc1.
  Step 4 (an agent's use that asks waits for its person, who approves or denies it at a terminal or in
  the panel applet's dialog; a grant of one secret for minutes, `allow <name> for <minutes>`; `secret-grant --replace`) and
  step 5 (the Secrets page in TorqOS Settings) are on `main`.
- **The agent is experimental.** The `torq-agent-<person>` accounts, `torq agent run`, the agent's service
  (`torq-agent@<person>`, TorqOS's own API-only harness since ADR-064: `torq agent provider`, `model`, `endpoint`),
  `torq ask`, proposals and `torq-mcp` exist. The agent asks its model only through the model proxy, with the
  person's API key as a TorqOS secret (or the local model); its tools are TorqOS's own, a bounded shell in its
  sandbox, and files of the person's read or edited by the person's own program on their yes. Claude Code and
  opencode are not run as the agent (no `torq agent engine`, `tools` or plain `claude` any more): people run them
  in their own accounts, or in projects (ADR-062). Nothing may be written as if `torq doctor`, a resident agent or
  session trust existed. Every proposal of an agent's waits for its person; the ledger's field for that is still
  called `tainted`, and a person is shown plain words instead. Stand-in models have answered the agent
  (unit tests, VM tests), and the real Anthropic once, by hand, outside a unit (2026-12-10, KNOWN-GAPS 6zzzc). The default allow-list is the owner's own packages. An agent's
  account is refused at the Nix daemon, so its
  torqcli evaluates nothing: the broker has each proposal checked first by `torq --check-tree`, as the locked
  account `torq-check` in a unit of its own (ADR-056, KNOWN-GAPS 6zzv; found on the laptop on 2026-11-16,
  where no agent could propose; `tests/agent-check.nix` evaluates a real configuration in a VM; not yet seen
  on the laptop). A person who is no administrator is refused at the daemon too, yet commits their own settings, since the
  broker evaluates a commit (ADR-069; `tests/agent-check.nix` (e)); their `commit check` and `commit at`, which
  evaluate as them, are refused (read from the code, not tested): open.
  Each use of a secret by an agent asks its
  person, unless the secret's rule says `without-asking` or a grant of that one secret covers it (ADR-052,
  amended 2026-11-16: two words, one kind of grant; a person reads no word about taint or sessions for it).
- **Tests.** Unit tests are `#[test]` functions: torqcli 539, wire 45, agent 56 (lib 26, service 25, prepare 4,
  scope 1), torq-model-proxy 80 (+1 ignored, by hand) and broker
  342 (across its test binaries) (run 2026-12-18), secrets 15 (2026-11-30, on `work/phase4`). The
  `settings/` crate's own unit tests are 13 (the dock's pill and drawer geometry and its sizes, and the agent window's
  conversation state; run 2026-12-12); it is checked with `nix develop .#torq-settings`.
  VM tests are `checks` in `flake.nix`, one file each in `tests/`. CI's `test` workflow runs on pull
  requests, by hand and inside each release, **not on pushes to `main`**, and GitHub does not run the
  full `nix flake check` for development: it runs on the check host; since 2026-12-18 the `test` workflow is one job for each check (all 43 in one
  `nix flake check` need about 25 GB to evaluate, more than GitHub's runner has: its runs died from mid-November).
  The last full check ran on 2026-12-18 on rogertorq: `main` at d726846, 41 of 43 (`local-model` cannot be built on
  that CPU; `desktop` failed on two faults of its own, a test that sent one SIGSEGV to a Rust program, which lives
  through the first, and `torq-markdown --check` panicking on a closed pipe); with those fixed, nixpkgs at
  nixos-unstable of 2026-12-16 and four cores for the desktop VMs, 2599ac9 passed 42 of 43 there (`local-model`
  again) and 44 of 45 jobs on GitHub (`snapshots` failed on a race in its test, fixed after). The one before ran on 2026-12-11 at cf97e1a
  (ADR-064; each of the 42 checks alone: 40 passed, `agent-run` failed on a stale expectation and passed after bf3f290,
  `desktop-defaults` failed as it did on `main` at 4131f6b, the agent's applet in the panel, a 90 s timeout, and passed
  alone on merged `main`: a flake under load, open).
  The one before, on 2026-11-30
  at 421ec70 plus the test fixture's fence (phase 4's rest; each of the 43 checks built alone, `--max-jobs 1`, because
  one `nix flake check` outgrows the host's 15 GB: 42 passed, `tree` failed on the fixture and passed after it; what
  was found is in `docs/HARNESS-AS-A-SYSTEM.md`); the Secrets page and the agent's UIs
  are type-checked only. The real Claude Code 2.1.316 was put through the proxy by hand on the check host, outside
  any unit (2026-11-16); never on the laptop. No test presses a button in the approval dialog (a VM test has the applet see a waiting use and send its yes). Say what was actually run; do not write that
  something is tested when it only exists.
- **The dev host** is rogertorq, "the check host" (user `cwdavis`, repo `~/torqos`), since 2026-12-17: an x86_64 VM with KVM
  (32 vCPU, 58 GB; a Xeon E5-2690, Sandy Bridge: AVX but no AVX2, FMA or BMI2, so `local-model` cannot be built there
  and is checked by GitHub alone), running TorqOS in dev mode. Development and every heavy build (the full check, VM
  tests, the images) run there. Its system disk is a 239 GB SSD to be kept light; bulk goes on `/data` (a 700 GB
  rotational disk, ext4, mounted by hand since 2026-12-17 and not yet in the machine's configuration): worktrees in
  `/data/work/<name>`, a full check's logs in `/data/checks/<date>-<rev>/`, run by `/data/checks/run-full-check.sh
  <rev> <outdir> [parallel] [check…]` (each check built alone; two at a time is the most that host runs without the
  graphical VMs timing out). It replaces peterTorq (from 2026-12-06) and before it torq5 (user `viper`,
  repo `~/torq`, 2026-11-15 to 2026-12-05, deleted; its never-pushed branches are under `refs/torq5/` in `~/torqos`).
  "The check host" in older entries of the docs means whichever it was then. The owner's laptop (hostname
  `torqlaptop`, user `cwdavis`) is a TorqOS machine, the only one the desktop runs on, and is the try-it-out machine:
  nothing is developed on it (it followed peterTorq's main on 2026-12-12; where it follows now is the owner's to say).
  Do not edit in another session's worktree.
- **Known limits** are in `docs/KNOWN-GAPS.md` (the desktop and launcher items 6zx and 6zy, and 6zz,
  `torq agent run`'s set-id sweep, are fixed; the agents' own are 6zzk to 6zzo, the approval flow's 6zzs, the bridge's 6zzt,
  the old loop's removal 6zzu, the check of an agent's proposal 6zzv, what that check does not bound 6zzw, the model proxy and the agents' network 6zzx, opencode 6zzy, the model's key 6zzz, what an agent keeps 6zzza, the local model 6zzzb, TorqOS as the agent's harness 6zzzc).

## Working here

- `commit check` evaluates the candidate; it does not build (`cli/src/grammar.rs`).
- **Way of working:** small steps; every diff is read by the controlling session before it merges, with
  independent readers for bulk or for a security boundary; one full `nix flake check` on the check host
  for each merged chunk;
  mutation-check new guards (break them, see a test fail); prove claims in the Nix sandbox and a VM test.
- **NixOS's own tools for changing a machine are gone** (ADR-032): the broker builds and switches with
  `nix` itself. Never build `/etc/nixos` or any configuration other than the broker's.
- **A `path:` input copies the working tree, uncommitted changes included**; it does not read git. A
  dirty `~/torq` becomes part of the system the broker ledgers: recorded and reversible, not
  reproducible. `git status` before shipping anything. Dev mode (`torq dev enable true`, ADR-009) and a
  `path:` source are two ledgered commits on top of a normal install (`docs/DEV-SETUP.md`).
- **Ship a distribution change to the running machine through the broker**, so it is ledgered. Commit
  first, then use a private candidate (`-c`), never the interactive one, which every interactive
  session of the user shares:
  ```bash
  torqcli -c "request system update; configure; show | compare; commit comment \"…\""   # asks y/N
  ```
  Read the prompt before answering: it must show only `[edit system software]`, not `[edit system
  software torq]`, which would change where TorqOS comes from. A system commit asks the owner's
  password at the terminal; it is never written into the repo or memory.
- Dev mode is a temporary exception for *building* TorqOS. Do not design the TorqOS agent around
  having root; the agent itself stays unprivileged and broker-only.
