# Known gaps

Open issues found while bringing up M1 (2026-10-30). Fix with a failing test first.

## Broker / trust model
1. ~~**Crash between commit and ledger append.**~~ Fixed (ADR-010): reconciled on the next
   operation. Still manual: leftover git locks other than `index.lock` (`refs/heads/main.lock`,
   `HEAD.lock`, `packed-refs.lock`) after power loss, and HEAD not descending from the recorded
   commit — both refuse loudly; inspect `/var/lib/torq/config`, fix, rerun `reconcile`. A
   process that inherits the broker lock and never exits blocks the broker until it is killed
   (the error names it). Reconciled at boot too (corrected 2026-11-15; this said "not yet" long after
   it was so): `torq-confirm-boot` runs `expire-confirm --reboot`, which reconciles first, so an apply
   cut by power is reset, rebuilt and ledgered `interrupted` (`reconciled_by: broker`) at the next
   start with nobody there (ADR-010, amended; `tests/nix-cache.nix`). Not yet: recording who triggered a reconcile beyond
   `reconciled_by`; edits made in the repo *during* a rebuild are still reset by a failed
   apply's restore (only reconcile snapshots them). The broker's git runs no hook and no fsmonitor of
   the repo (`core.hooksPath=/dev/null`, `core.fsmonitor=false`; second audit, M1: fixed).
2. **With a remote, a cut or rewritten ledger is an alarm (ADR-036, 2026-11-05, `tests/remote.nix`):**
   the remote holds every ledger pushed, and this one must extend the newest (`status`). Without a
   remote — the default — what follows still holds. **`verify` cannot detect truncation of the newest entries, and the chain is unkeyed** (second
   audit, H2): it is sha256 over each entry and the one before, so a writer of the file (root)
   can rewrite the history and recompute the chain; `status` checks each change against its commit (who approved it, which
   proposal; by the entry's `commit`, as the `Ledger-Entry` trailer can be one short, an entry from
   break-glass or a restore landing during an apply), so one rewritten alone is seen. Both rewritten
   together are not, and commits are not signed (L1). A person who has looked into a disagreement says
   so (`request system ledger acknowledge`), on the record. What it
   does catch: an edited,
   added or removed field or entry (an added field passed before the audit of 2026-10-31).
   Planned (M3): sign the entries and commits with a broker key, anchor the head hash.
3. **Path-based tiers cannot see semantic escalation inside system-tier files** — e.g.
   `torq.broker.enable = false`, a new `torq.broker.stateDir` (fresh empty ledger),
   `torq.security.lockdown = "none"`, or swapping `torq.url` in `flake.nix`. Today only
   human review of the diff catches these. Needs a design (evaluate the old and new config and
   diff protected options?).
4. **Caller-supplied identity — closed on the socket (ADR-040, 2026-11-04, `tests/socket.nix`).**
   The broker's socket takes the caller from `SO_PEERCRED` and refuses `--actor`, `--approved-by`
   and any file path; torqcli uses it, without sudo; a system change asks the caller's password
   (PAM). What stays: `sudo torq-broker` (dev mode and recovery) is root, and still trusts the
   flags it is given — its entries are marked `via: sudo`; `--tainted` can still only be set by the
   caller (it only raises). The history of this item, as it stood before:
   `--actor`, `--tainted` and `--approved-by` are trusted as given.
   (Configuration no longer is: a root broker takes its repo, state directory, rebuild command and
   PATH/HOME only from `/etc/torq/broker.json`, refuses a flag or `TORQ_*` variable that differs,
   and clears its caller's environment — ADR-016, piece 1e.) Fine under sudo in M1; the M3 socket
   must take identity from `SO_PEERCRED`. `torqcli` inherits this: it passes `--actor user
   --approved-by $(id -un)` itself, so anything running as the user (a script, an AI tool in their
   terminal) can commit a change to their own folder (`torqcli -c`) or revert one; it needs `sudo`
   for the broker, so only wheel users can use it until the socket exists. A system-tier commit
   (or revert) needs a terminal,
   which stops background jobs but not anything started from the user's terminal. The per-user
   candidate is user-writable, so its integrity between `show | compare` and `commit` rests on the
   user's account; the agent must never write a user's candidate (it proposes as `actor=agent`).
   The second audit (H1, H5) is this item: the approver and the actor are whoever the caller says,
   so ledger attribution, and the agent's restrictions (which key on `--actor agent`), hold only
   for callers that do not lie. Not fixed by patches: the M3 socket takes identity from the kernel.
   The broker under sudo is not sandboxed either (L3), and neither is its socket service yet (ADR-040: it runs as under sudo, a development source in a home included) — see 6zf.
5. **`torq.url = "path:…"`** in the config template ignores `.gitignore`, so `broker/target/`
   is copied into the store on every evaluation. Prefer `git+file://`. (Fixed for the config repo
   itself: the broker builds the exact commit, `git+file://<repo>?rev=<commit>` (`{flake}`), never
   its working tree, so "running system = ledgered commit" holds by construction; second audit,
   H4.) A `path:` source (the dev VM's)
   is allowed only with `torq dev enable true` (second audit, M3).
   Since each system keeps its sources (`lib.mkSystem`, so a configuration can always be evaluated
   again), the dev VM's generations each keep a copy of the checkout with its `target/` folders
   (~770 MB). The fix is the one above: the dev source as `git+file:///home/<you>/torq` (committed
   files only, `.gitignore` respected).

6a. **User tier is not bound to a user — closed on the socket (ADR-040):** a person applies their
   own folder (`users/<them>/`) without a password; anyone else's needs an administrator and their
   password. Before: `users/alice/packages.json` was user tier whoever proposed
   it, so an agent session acting for viper could change alice's apps. A user's packages also act in that user's *session*: autostart entries,
   D-Bus session services and systemd user units from their profile (never system-wide).

6b. **Drift detection has blind spots** (ADR-012): a lock that never frees (a leaked holder) makes
   every check "busy" and silent; drift is reported but not written into the ledger, so an outside
   switch followed by a broker apply leaves no trace in the audit trail (`repair` does ledger the
   drift it fixes); the warning reaches interactive shells (and `show system alarms`) only. `repair` checks after its switch that the running system and next boot agree and
   that no other switch is running, but an outside switch that both starts and finishes between
   its own switch and that check would set both alike and pass; comparing against the exact path it
   built would close that.
6e. **OPEN (high): an outside commit made while a change is interrupted is discarded untraced.**
   If HEAD has moved past the interrupted operation's own commit (someone committed on top of it),
   `show system alarms` shows only "a change was interrupted" (the CLI hides head findings while
   interrupted) and `request system repair` → `reconcile_locked` keeps and ledgers only `pending.commit`, then
   resets: the outside commit survives only in the reflog. Fix: broker `keep(head)` and ledger it
   (`discarded_head`) when `head != pending.commit`, with a test; expose `interrupted.commit` in
   `status --json`; the CLI hides the head finding only when HEAD is `before` or that commit.
   Also low: `history::asked_by` credits a failed/interrupted *undo* to the original change's
   actor; undo is user-only, so rollbacks should show "user". (Found by review of f2da8b7.)
6f. **The template's flake.nix is not evaluated.** tests/tree.nix evaluates the template as a whole
   machine (its data, its hardware file attached, an owner set, as setup does: S4a), but through
   `torq.lib.mkSystem`, not the template's own flake.nix, so a flake.nix that stopped exposing
   `nixosConfigurations.torq` would only show at the next install. A config
   repo made from an older template (output `torq-utm`) must be renamed to `torq` before its broker
   is updated; only the dev VM ever had one. Such a repo also sets `networking.hostName` in
   `machine.nix`: adding `system/host.json` with a host name to it is a conflict until that line
   goes (the template now keeps the host name only in `system/host.json`).
6g. **`propose --base` is optional for a person.** Without it a diff applies wherever it applies,
   so a stale change can still mix with a newer commit. `torqcli` always passes it; the broker
   requires it for `--actor agent` (second audit, M2), and nothing builds on a commit that is not
   the last ledgered one (audit of 2026-10-31). The base must be a 40-hex SHA-1 id: a config repo created with git's SHA-256 object
   format could not use it. With a base, a proposal applied after HEAD moved on is re-checked there and
   applied only if its effect is byte for byte the one shown (ADR-053); any commit to a file it touches, even
   far from its lines, makes it refused (the `index` line names the file's blob), as can git writing a longer
   abbreviation of blob ids in a much larger repository: refusals the safe way, the change prepared again.
6j. **torqcli and a malformed tree file.** torqcli refuses to load a tree file it cannot show
   faithfully (wrong shape, unknown key, a value with spaces), so one bad file blocks `configure`
   and `commit` for everyone until it is fixed — by a raw diff through `torq-broker propose`.
   Evaluation normally keeps such files out of HEAD (a change that does not evaluate is undone), so
   it takes a hand-made system-tier change. (Tested in the VM: an ordinary user reads the root-owned
   repo, and a hostile `GIT_*` environment is ignored.) Not yet tested end to end: a `torqcli`
   commit through the real broker — the test VM's config repo does not evaluate; the cutover's
   config repo will.
6k. **torqcli's line editor drops keys typed ahead.** rustyline reads input in chunks and starts each
   prompt with a fresh buffer: keys typed (not pasted) before the next prompt appears are lost. A
   bracketed paste is kept whole and run line by line. Two interactive sessions of the same user
   share one saved candidate, the last save wins.
6i. **User tier: whose folder?** The broker accepts `users/<name>/<leaf>` for any well-formed name;
   that `<name>` is a normal user of the machine is checked only at evaluation (modules/packages.nix),
   so `users/root/packages.json` is refused late — by the failed rebuild, which is undone — not at
   propose. And a user-tier change may write *any* user's folder: `approved_by` is not tied to
   `<name>`. Today that only lets one user change another's package list; before a
   leaf that matters more joins the user tier, tie user-tier approval to the folder's owner (with
   the socket's `SO_PEERCRED`, #4) and check the name against the machine's users at propose.
6h. **`commit confirmed` limits.** The timer's broker still takes its repo and state directory
   from the *new* system's `/etc/torq/broker.json` (read leniently); its restore commands and PATH
   are the anchor's own. A change that moves `torq.broker.configRepo` or `stateDir` would leave the
   timed rollback looking in the wrong place (taking them from the anchor's file would mean trusting
   a settings path from the caller); a reboot still rolls it back (the boot default is never
   changed before `confirm`). `--confirm` builds the config again even if `commit check` just built
   it (cached by nix, but evaluated twice). "Boot default" is the system profile, not the boot
   loader's entry: a profile set while the boot-loader install failed counts as restored. The
   activation is not run under `systemd-run` as the broker's plain switch is (`torq-switch`): a change that kills the
   user's session kills the broker mid-switch (recovered by reconcile, but noisy).
6c. **Fixed: `request system update` trusted the user's fetch.** `nix flake update` runs as the user, so their
   environment (proxy, CA, `NIX_CONFIG`) shapes the narHash written to the lock. The broker, before it builds a
   commit that changes the lock, fetches each changed input again as root by its rev and compares the hash
   (`check_inputs`, `broker/src/lib.rs`; `tests/release-path.nix`), so the ledgered rev identifies what was
   built. (Marked fixed after the audit of 2026-12-18, N3, found this entry still reading as open.)

6d. **Service limits** (ADR-013; services are NixOS's own since ADR-025): the SSH key check and the
   key listing run in the CLI only (at commit and revert); an agent proposing
   `services.openssh.enable` skips them (the broker cannot see home directories) — keep
   `~/.ssh` out of any future user-tier dotfiles, or "plant a key, then enable ssh" becomes
   possible. Tailscale keeps its own settings (Tailscale SSH, exit node) in `/var/lib/tailscale`,
   outside the ledger, and re-enabling it rejoins with the old identity. Firmware updates (fwupd)
   are not offered until they can go through the broker (SECURITY-MODEL.md). The terminal-safe
   printing is duplicated in the broker and the CLI (`printable` / `history::clean`). The SSH key
   listing shows authorized_keys files and declared keys only, not other ways sshd can admit
   someone (`AuthorizedKeysCommand`, `TrustedUserCAKeys`, `AuthorizedPrincipalsFile`), which TorqOS
   does not pin either (modules/services.nix sets only defaults, root's login excepted).
   The old catalog (`services.json`, `torq ssh passwords`) still works with a warning; it goes
   once no machine has it.

6n. **A mistake in how the machine starts shows only at the next restart** (review of S4a). The
   tree sets `fileSystems`, `boot` (loader, initrd modules) and `swapDevices` like any setting, and
   the attached hardware-configuration.nix is plain Nix: a wrong but well-formed value (`fileSystems
   /boot fsType ext4`) builds, switches, and fails at the next boot, into an emergency shell.
   `commit confirmed` cannot help (its timer runs on the new system, which never comes up). torqcli
   says so in the commit question; the way back is an earlier configuration in the boot menu (20
   kept), which needs the machine's console, and `boot loader timeout 0` hides the menu: `set` refuses
   it, `load` with it (`cli/src/settings.rs`, 2026-11-12), and so does the evaluation, for every route
   (an assertion in `modules/base.nix`, checked by `boot-menu` in flake.nix): a config file or a hand-made
   proposal that sets it does not build. A configuration that already holds it stops building until
   it is removed. To do: make the new boot entry
   one-shot until a confirmed commit is confirmed. **Not built: a plan (2026-11-14), waiting for the
   owner's decisions below.** It is not a contained change: it reverses a guarantee that is written
   down and tested.

   *Today, as the code is* (`broker/src/lib.rs` `apply_locked`, `confirm`, `expire_locked`;
   `torq-confirm-boot` in `modules/broker.nix`; NixOS's `systemd-boot-builder.py`):
   - **During the window the new system is not a boot entry at all.** `commit confirmed` builds it and
     runs `switch-to-configuration test`: no profile generation, nothing written to the EFI partition.
     The kernel, the initrd and the boot loader's settings of the change are therefore never tried in
     the window, whatever its length; only what activation changes is.
   - **A restart inside the window** starts the old system (the only default), and `torq-confirm-boot`
     (`expire-confirm --reboot`) resets the repo and ledgers `rolled_back` with `by_reboot` (the boot ID
     differs). `tests/trust-loop.nix` "commit confirmed: a restart before confirming rolls back";
     `tests/boot.nix` asserts "not a boot entry, until it is confirmed".
   - **Power loss in the window**: the same, by itself, with nobody there (`tests/boot.nix`, the power cut).
   - **A confirm after a restart** is refused ("the machine has restarted since it was applied"), and
     the rollback above has usually run already.
   - **A rollback by the timer** activates the anchor's store path with the anchor's own commands and
     resets the repo; the boot default never moved. A changed kernel never ran, so nothing is left over.
   - **A new system that cannot start**: nobody finds out in the window. `confirm` (or a plain `commit`)
     sets the profile and runs the new system's `switch-to-configuration boot`: the new entry, and
     the default, in one step, untried. The next restart, perhaps weeks later, stops in the initrd's
     emergency shell, and stays there: the way back is a person at the console choosing an older entry.

   *The one boot loader* is systemd-boot, written by NixOS's installer (`hosts/image`, `hosts/dev-vm`,
   every `first-build` configuration; `canTouchEfiVariables` true on installed machines); no GRUB, no
   BIOS start (the ISO's own loader is NixOS's and the broker never commits there). Two facts of that
   writer shape any design: it writes an entry for each of the last `configurationLimit` generations
   *of the system profile*, and the default it writes is the generation whose system is the one
   whose `switch-to-configuration` was run, not the profile's link. Its entries are
   `nixos-generation-<N>.conf` (and `…-specialisation-<name>.conf`). The pinned nixpkgs has no
   boot counting (`boot.loader.systemd-boot.bootCounting`), which would be the other mechanism.

   *The design, if it is wanted* (all the broker's, as root, which it is: no new privilege; `bootctl`
   is in its fixed PATH with systemd):
   1. **Only for a change that changes how the machine starts**: a pure function over the two systems'
      `kernel`, `initrd`, `kernel-params` (and the loader's settings) links, anchor against new. Any other
      commit confirmed stays exactly as today.
   2. **Arming.** `nix-env -p <profile> --set <new>` (generation N+1), `--switch-generation <N>` back, then
      the *anchor's* `switch-to-configuration boot`: entries N and N+1, the default N. Then `bootctl
      set-oneshot nixos-generation-<N+1>.conf`, read back (`LoaderEntryOneShot`). Any step failing: the
      generation is deleted, the anchor's boot command run again, and the commit confirmed goes on as
      today, saying so. Never the new system's installer before the confirm: it would replace
      systemd-boot itself and `loader.conf` with the untried ones.
   3. **A restart in the window starts the new system once.** At that boot the broker finds the
      waiting change with another boot ID and the booted system equal to `system`: it does not roll
      back; it arms the timer again and `confirm` is accepted. Booted on the anchor instead (the new
      one did not start, and the firmware used its one try): `rolled_back`, `by_reboot`, as today,
      and generation N+1 and its entry are removed.
   4. **Confirm** as today (the profile, the new system's boot command), and clears the one-shot.
      **Rollback** (timer, person, reboot): the one-shot cleared, N+1 deleted, the anchor's boot command;
      "restored" also means the one-shot is gone. After a trial boot the old kernel is back only at
      the next restart, and the ledger says so.
   5. **The ledger**: in the `applied` entry's `confirm` record, `trial: { generation, entry }` or the
      reason there is none; `rolled_back` gains `booted` (the trial, or the anchor); `confirmed` gains
      whether the system had been started. No new kind.
   6. **Without EFI variables** (a test VM started from its kernel, `canTouchEfiVariables` false, a
      firmware that refuses the write): no trial, today's behaviour, said at the commit. QEMU with
      `useEFIBoot` keeps its variables across a restart: `tests/boot.nix` already uses `bootctl
      set-oneshot` so.
   7. **`configurationLimit`** below 2 would keep only N+1 and leave the default naming an entry that
      is gone: no trial then (or an assertion). The trial also needs room for one more kernel and
      initrd on the EFI partition before the confirm, not at it (the machines with 249 MiB).

   *How it could leave a machine not starting, or on the old system, and what prevents each:*
   - The default moved to the untried system: never, the anchor's installer writes it (2), and the
     broker reads `loader.conf` and the variable back before it ledgers the trial.
   - The new system hangs instead of restarting (the emergency shell, root locked): **not prevented.**
     One-shot gives "the next start after that is the old one", so a power cycle with no menu and
     no console; "by itself" needs a watchdog or a restart on a failed boot, a separate decision.
   - **Power returns in the window with nobody there: the machine starts the untried system, where
     today it starts the confirmed one.** This is the guarantee that changes (ADR-016, CLI-DESIGN,
     the two subtests above), for these commits only. The timer armed again at that boot bounds it
     when the new system starts; it does not when it hangs.
   - The one-shot left set after a rollback or lost before the restart: cleared and read back in (4);
     lost, the machine starts the anchor and it is ledgered as a rollback by restart, the true
     outcome though not the wanted one.
   - The deadline passed while the machine was restarting: a rollback the moment it comes up, before
     anyone can confirm, unless the window is counted from the trial boot (a decision).
   - The timer's broker, after a trial boot, is the new system's: the anchor's commands are still
     used (`restore_commands`), as 6h describes.
   - Stuck unconfirmed for ever: the pending change still blocks every other change, the push of
     `main` and backups, now across a restart; the timer armed at boot and `MAX_ROLLBACK_ATTEMPTS` end it.
   - A plain `commit` and a `confirm` without a restart in the window are untouched, so the gap stays
     for them; torqcli's warning must keep saying so.

   *Decisions for the owner:* (a) may a restart or a power cut inside the window start the unconfirmed
   system once, for a boot-changing commit confirmed, instead of always rolling back; (b) or should
   the trial be asked for explicitly, which needs a new command word (torqcli has no restart command)
   and keeps the power-cut guarantee whole; (c) the window after a trial boot: the rest of the old
   one, or a new one; (d) a hung start: a watchdog or restart-on-failure during a trial, or the power
   button; (e) a plain `commit` that changes how the machine starts: left as it is, or made to ask
   for `commit confirmed`. Size, as estimated: 400 to 600 lines of broker code and a boot-time unit
   changed, beside the tests.

6o. **A flake.lock that does not match flake.nix is fetched before it is refused** (review of S4b).
   The broker builds with `--no-update-lock-file`, so such a commit never builds, but to find out
   that the lock needs changing Nix first fetches the new source, as root (its `inputs` are read,
   nothing is built). torqcli never commits a mismatch (a lock belongs to the flake.nix it is
   committed with); a hand-made proposal still could.

6p. **"TorqOS's fixed flake.nix" is recognised by its one `torq.url` line** (audit of 2026-10-31).
   torqcli does not check the rest of it (outputs, `configDir`, no extra modules or inputs): a
   flake.nix changed by hand beyond that line is still shown as TorqOS's own. It is changed only
   through the broker, as a system-tier change a person reads.
6q. **`| display set` loads back.** A value that is exactly `|` (a list's, or a single setting's) is
   written inside brackets, where it is a value: `set … [ "|" ]` (`cli/src/tree.rs`
   `display_set_entries`; a non-list setting reads `[ "|" ]` as its one value, in `tree.rs` and
   `nixos.rs` `value`). A list value that is exactly `[` or `]` is written the same way.
   `session::pipe_at` reads, in a `set` or `delete` line, a `|` inside a list's brackets as a value, and a `|` there that
   is not quoted is refused. A bare `|` after a value is a pipe. Tested: session (both cases) and
   shell (the completer, driven as the editor drives it).
   `save` / `load override` keep them all. `load set` saves the candidate as it goes:
   all or nothing for errors, not for a crash or a full disk midway.
6r. **The config repo is readable by every user** (0755/0644; second audit, L4), and so is the Nix
   store it is built into: a secret must never be in it. M2's first-boot setup must keep passwords
   (even hashes, which can be cracked offline) out of the repo, and its images need checksums
   or signatures of their own (a signed binary cache covers store paths, not a qcow2 or ISO).
   Proposed answer: SECURITY-MODEL.md, "Accounts and passwords".
6s. **An owner can hand root to any program** (`sudo bash`, then an AI tool in it): no software can
   stop that. What TorqOS does about it — visible, recoverable, unnecessary — and what is still
   open (the broker telling a person from a program, #4; a ledger root can rewrite, #2; snapshots
   of data; strict mode): SECURITY-MODEL.md, "Root, the owner, and an AI the owner runs".
6t. **A power cut mid-build can damage Nix's caches** (`/root/.cache/nix`, the broker's HOME): Nix
   writes them without waiting for the disk, and then every later build fails with "database disk
   image is malformed". Found by cutting the power during first-boot setup, which now clears them
   when it starts over (nothing else uses them before change #1). On a set-up machine the broker now
   does it itself (2026-11-12): the two commands that evaluate and build (a commit's `rebuild`, whose default
   builds, then sets the profile and switches, each only after the one before succeeded; and `commit
   confirmed`'s `build`), when one fails with Nix saying one of those databases is damaged ("database disk
   image is malformed" or "file is not a database", in a file under that folder, not "error (ignored)"),
   have the folder removed and run once more, said in the broker's log (tests
   `a_build_failing_on_a_damaged_nix_cache_clears_it_and_builds_again`,
   `a_build_that_leaves_a_process_holding_its_output_does_not_hold_the_broker`; Nix 2.34's own message checked
   by hand against a damaged copy of a fetcher cache). Their stderr is passed on as it comes and read for
   that message, and waited for 2 seconds after the command ends, no longer, so a process it left behind
   cannot hold the broker. The same message about any other file, the store's database included, is left
   alone and the change fails as before; no other command (activation, boot, snapshots, timers) is run
   again. Since 2026-11-14 a third message counts, "malformed database schema" (what SQLite says of a damaged
   schema when the file is opened; all three strings are in the libsqlite3 Nix 2.34 links, and Nix's own
   format `<what>: <message> (in '<file>')` is in libnixstore; test `the_messages_of_a_damaged_cache`), and
   a `rebuild` set by hand that switches before it builds is not run a second time: the links to the running
   system and the system profile are compared before and after, and if either moved the cache is removed
   but the command is not run again, so the change fails as any failed rebuild does (`may_run_again`, tests
   `a_command_that_switched_is_not_run_again`, `a_rebuild_that_already_switched_is_not_run_again_on_a_damaged_cache`).
   Closed 2026-11-14: only two commands reach this path, the default build (one `nix build`, the same twice) and
   the default rebuild (build, then `nix-env --set`, then the switch, each only after the one before, test
   `the_default_rebuild_builds_then_sets_the_profile_then_switches`), so nothing but the store is touched before
   the profile link moves, and a switch that leaves both links as they were is to the system already there, which
   runs the same again; the argument is at `may_run_again`. A command of the owner's own that acts before it
   builds is told apart only by the links, and the module option says it must be safe to run twice. Not covered: a cache damaged so that Nix fails with none of those messages (a message not
   in Nix's or SQLite's text on hand is not guessed); damage in a person's own `~/.cache/nix` (their
   `nix`, not the broker's). (The store itself is safe from this since ADR-024: `fsync-store-paths`.)
   On a machine (`tests/nix-cache.nix`, 2026-11-15): an apply that finds the cache damaged removes it and
   builds again; and power cut after the removal, before the second build: the next start reconciles the
   cut apply by itself (item 1), its rebuild running with the folder gone, and the same change, proposed
   again, applies. The test's rebuild is `nix flake metadata` of the config repo, not a system build.
6u. **Packages cannot be found by the command they install** (`rg` → ripgrep, `nvim` → neovim).
   `show packages <words>` searches names and descriptions (`nix search` on this machine's
   nixpkgs); which package holds a command needs an index that is not on the machine (nixpkgs'
   `programs.sqlite` comes with channels, not flakes; nix-index downloads one). Offline it is not
   possible today.
6v. **Package names are checked only as far as the schema has them.** The schema holds nixpkgs'
   top-level names (`builtins.attrNames pkgs`, nothing evaluated): a name in a set is checked by
   the set only (`python3Packages.nosuch` passes `set` and fails at `commit check`), and a top-level
   name that is not a package (a function such as `fetchurl`) passes too. The names are the running
   system's nixpkgs, not the candidate's after `request system update`.
6w. **Entries of a list without names renumber on delete.** `delete networking interfaces eth0 ipv4
   addresses 1` makes 2 the new 1: a pasted script that deletes one and then sets another by its old
   number changes the wrong entry. `delete` now says what moved (`! networking interfaces eth0 ipv4
   addresses: entry 2 is now 1`, `cli/src/settings.rs` `renumbered`, 2026-11-12), and `show | compare`
   shows what each number holds before commit; a script that does not read the answer is as before.

6x. **What a setting's default is, when nothing sets it** — fixed for plain values (2026-11-14): `set` says
   "services openssh ports replaces NixOS's default [ 22 ]" once, when nothing sets the setting yet, and
   `show services openssh | display defaults` lists the known defaults below a place (`(set)` marks one the
   configuration sets). Empty defaults (`[ ]`, `""`) are not worth a line in `set`; the whole configuration
   is not listed (a place is asked for). Formerly: `show` said "Nothing is set at …" and nothing gave 22.
   - **How:** modules/nixos-schema.nix gives an entry a `default` (read by cli/src/nixos.rs `Entry`) from
     the option's own `default`, kept only if it is a bool, number, text without a store path, or a list of
     those. A cheaper source than the manual's options document works: the NixOS manual reads `default` just
     as directly, and the schema already walks the same options. On this system: 14,297 of the settings have
     one (5,788 bool, 4,760 text, 1,542 number, 2,207 list); the schema grew from 5,115,201 to 5,386,647
     bytes (944,635 from 893,932 gzipped), and building it from about 2.5 s to 3.4 s; the image, dev VM and
     installer systems all build it.
   - **What fails, exactly:** forcing an option's `default` when it also has a `defaultText` aborts the
     evaluation with an error `builtins.tryEval` does not catch (measured: `expected a set but found null`
     over all such options). Such a default depends on the configuration (that is why the text exists), so
     it is no fixed value: an option with a `defaultText` has no default here, and its `default` is never
     touched. Every other plain default evaluated (all three systems), so the earlier fear of failures
     "NixOS's documented defaults included" is this case only. `tryEval` still guards a `throw` or an
     `assert`; a default that fails in another way would stop the schema's build (the build fails, it is
     not quietly wrong).
   - **What has none:** null, packages, attribute sets, paths, `mkIf` and similar wrappers, text carrying a
     store path, lists with any of those, and every option with a `defaultText`.
   - **Honesty limits:** the default is the option's declared one, not what TorqOS's own modules or a
     NixOS profile set on this machine (a setting a TorqOS module turns on still shows NixOS's `false` as its
     default); a default that depends on other settings without saying so in a `defaultText` would be
     shown as it is on this system. `set` on a setting TorqOS keeps in its own files (the hand schema) says
     nothing. Not run: a comparison of every default against the rendered manual.
6y. **Reading the history** was the owner's alone, with a password, out of dev mode; since the socket
   broker (ADR-040) it is anyone's on the machine to read, and only the broker writes it. Formerly: the history is
   privileged (ADR-026).
6z. **A group that does not exist is quietly ignored** (found 2026-11-02, on torq5) — fixed: warned.
   - **What happens:** `set users users viper extraGroups docker`, with Docker off, commits without
     a word and changes nothing. NixOS fills each group's members from the people who name it
     (`users.groups.<g>.members`), so a group nothing declares has no member list, and the name is
     dropped. Installing `docker` as a package does not make the group either: only
     `virtualisation docker enable true` does.
   - **What there is now:** `show users` shows the groups each person is really in, and says where
     groups are set and that `docker` needs Docker on.
   - **Fixed (2026-11-02):** a warning (decided: not a refusal, which would also stop a commit that
     turns Docker off while someone is still in `docker`). modules/accounts.nix makes each such group
     a NixOS warning saying what brings it (Docker's) or how to declare it; `commit check` and
     `commit` now show the configuration's warnings (all of NixOS's, which were dropped before),
     `commit` with the comparison before it asks. Tested: tests/tree.nix (`groups-missing`,
     `groups-docker`, the template), the session's tests.
6za. **Password guessing over SSH was never blocked** (found 2026-11-02, by tests/ssh.nix) — fixed.
   - **What happened:** with passwords allowed (setup's "password" or "either"), sshguard ran and saw
     nothing: NixOS has it read the journal's `sshd` lines, and OpenSSH (9.8 on) logs logins as
     `sshd-session`. Only OpenSSH's own few seconds' penalty slowed a guesser.
   - **Fixed:** modules/services.nix has sshguard read both. tests/ssh.nix checks every SSH
     protection: keys only by default, the owner only, never root, and a guesser's address in the
     firewall's block set, a right key refused after.
6zb. **Setup's first question could be lost from the screen** (found 2026-11-02, by tests/image.nix on
   x86_64) — fixed.
   - **What happened:** a graphics driver loading after setup started (bochs-drm on QEMU's
     standard VGA, as on Proxmox; a GPU's on real hardware) took the console over, and what was on
     it was gone: a screen asking nothing while setup waited. Ordering setup after
     systemd-udev-settle (20e1b3d, in v0.1.1) did nothing: NixOS has no such unit. Waiting for
     udev's queue does not help either: the driver loaded after it was empty.
   - **Fixed:** while it waits for an answer, setup shows its question again (with the welcome)
     when the console changes size, as a takeover does. tests/image.nix makes one on purpose.
     A takeover that keeps the size would still lose the screen; Enter then answers with the
     default shown in brackets, and the next question appears.

## Audit findings to fix (2026-11-01)

Two audits of 2026-11-01, kept as their authors wrote them: `docs/AUDIT-2026-11-01.md` (H, M, L)
and `docs/FABLE_AUDIT.md` (N, plus its check of the first). Each is fixed when the work it belongs to
comes up, not all at once; this list is where they are tracked. Already elsewhere here: M1 is 6e, M7
is 6p, N18 is 6 (below).

| # | What | Status |
|---|---|---|
| H1 | First-boot setup not crash-resumable | fixed (dfae2d3): setup.json, finished at the next start |
| H2 | SSH lockout check only when SSH turns on | fixed (f44bd94): `session::ssh_review` on every change |
| M5 | `path:` source guard reads JSON, not the evaluated configuration | fixed: an assertion in modules/dev.nix (the configuration's own lock) |
| M6 | Setup accepts a key that only looks like one | fixed: `ssh-keygen -l` decides (`pkg::key_id`) |
| N1 | **high:** a `_`-named `nixos/*.json` file (`_type`, `contents`) gets past the fence | fixed: a file there is named after a top-level NixOS option, never `_` (modules/nixos-settings.nix; tree: nixos-fence-underscore-file) |
| N2 | **high:** `users extraUsers` (NixOS's alias) gets past the password rule; root can get a password | fixed: the aliases are fenced (settings-fence.nix `aliases`); an assertion keeps root without a password, a config file included (tree: nixos-fence-alias-users, config-root-password) |
| M2 / N12 | A missing boot profile is not a problem to `status`; `repair` counts it as fine | open (apply/restore half fixed) |
| M3 | A password change can take effect without its ledger entry; no fsync of the folder | fixed: the entry first, `password_failed` after it if the change fails, saying whether the running system has it; the folder synced. Stopped between the two, the ledger says too much, never too little. A crash after the running system has it and before it is kept leaves no `password_failed`, and the next start or build brings the old one back |
| M4 / N13 | Outside-switch checks are a moment's; `confirm` has none (nor the unledgered-HEAD check) | open |
| L1 | Proposal file names printed unescaped | fixed: escaped as everything the broker shows |
| L2 | `XDG_STATE_HOME` taken without an owner check | open |
| L3 | A save file may hold a file and its deletion marker | open |
| L4 | Nested `top` without limit | fixed: a command is never inside itself (`top top` refused; the grammar's `Walked::next`, for `?` too) |
| N3 | A torn ledger append (power cut, full disk) stops every broker command, recovery too | fixed: a last line with no end is read past and said by `status`, and goes at the next entry or push, atomically, its bytes in the entry that says so (`ledger_mended`). One the hash vouches for gets its newline back. A whole line that does not verify is an edit: nothing touches the ledger then |
| N4 | `propose --reason` may hold newlines: forged git trailers | fixed: a reason is one line, no control characters (refused at propose; torqcli sends one clean line) |
| N5 | Only torq-broker-init is sandboxed; SECURITY-MODEL says all are | open — sandbox the root units, fix the sentence |
| N6 | `systemd tmpfiles` and `environment.etc."nixos/*"` reach the broker's inputs and the /etc/nixos guard | open — fence them |
| N7 | Setup offers password SSH by default; no test of the image's invariants | fixed: none by default (Enter turns nothing on); tests/image.nix checks the image, tests/ssh.nix SSH's protections |
| N8 | "A person at a terminal" is a tty check: `script`/`expect` pass it | open — say so (KNOWN-GAPS 4); absolute `id` |
| N9 | Signing the ledger on the machine cannot keep root out | open — restate: signed by the build, anchored off the machine |
| N10 | `save <file>` writes anywhere (`.ssh/authorized_keys`) | open — confine save/load |
| N11 | The broker takes `$6$` alone as a hash | fixed: crypt's whole form (`policy::password_hash_ok`) |
| N14 | `TORQ_NIXOS_SCHEMA` honoured in release builds | not so: only a test reads it; torqcli reads /etc/torq/nixos-schema.json, fixed |
| N15 | Helpers found through PATH (`nix`, `git`, `id`, `ssh-keygen`, …) | open — absolute paths |
| N16 | The broker reads `--diff`/`--hash-file` without an owner check or O_NOFOLLOW | closed on the socket (ADR-040): a diff or hash comes in the request, written by the broker to its own 0700 directory; `sudo torq-broker` is root reading root's choice |
| N17 | The /etc/nixos guard stops the default path only; CLAUDE.md says more | CLAUDE.md reworded; the guard is as SECURITY-MODEL says |
| N19 | Every proposal's diff is in the ledger; each call parses it all | open — diffs by hash beside it |

The audit of 2026-11-04 (end of M2, `docs/AUDIT-2026-11-04.md`), kept as written:

| # | What | Status |
|---|---|---|
| A1 | The release check accepted an OpenPGP- or X.509-signed commit (git handed it to gpg and the caller's keyring) | fixed: only an SSH signature, checked before git verifies; gpg's and X.509's programs `false`, no caller's home (cli/src/release.rs, a test with a PGP-signed commit; at the broker, `release_signed`'s unit test `a_release_signed_with_openpgp_is_refused` since 2026-12-20, the audit of 2026-12-18's N4: a local repository's commit fetched and refused, not a whole lock through `nix`) |
| A2 | A lock's content hash, not its signed `rev`, decides what is built: a lock someone else wrote can pair the newest signed rev with older source in the store | fixed: the broker re-fetches each changed input as root and checks its hash, and TorqOS's own releases' signatures (`broker/src/inputs.rs`, `tests/release-path.nix`); two ways round it were closed after the audit of 2026-11-08 (6zs) |
| A3 | `stable` could move to an older release; `show \| compare` shows dates, not versions | mostly fixed: CI refuses a release not newer than `stable`'s version (release.yml); torqcli names TorqOS by version in `show \| compare` and at `commit` (`torq 0.2.1 (2026-11-05) -> 0.2.2 (2026-11-07)`: the running one from /etc/os-release, the release's from the commit fetched to check its signature, no second fetch: its number from `cli/Cargo.toml`, its tag, a pre-release included, from the signed message) and says an older number is a downgrade, whatever the dates (a pre-release and its release: by date, as the running side never says a pre-release) (cli/src/release.rs, session.rs `software_is_shown_as_versions`); a source other than the releases, or one without a version, still by date. Open: refusing an older version or a pre-release on `stable` unless the person confirms |
| A4 | First-boot setup ledgered change #1 when the switch failed before the new system took, leaving the image with no account | fixed: ledgered only if the new system runs or is the boot default; otherwise nothing set up, setup asks again (broker/src/lib.rs `set_up`, its test) |
| A5 | Release authority wider than the key: the releases token in the bump job's environment, any `v*` tag published | open — a protected environment for release, the token in the step that needs it (GitHub settings) |
| A6 | The release check says nothing for a source other than the releases repo; `github:` accepted for it | open |
| A7 | `systemd.suppressedSystemUnits`, a `systemd.mask=` parameter and `torq.setup.enable` switch off the drift check | open — fence them, or assert the units |
| A8 | The installer's disk is bootable without its hardware file for as long as the write takes | open (6zc's window, wider than it says) |
| A9 | An interrupted setup leaves a password file under the first name typed | open |
| A10 | Ctrl-C at a setup question ends setup until the next boot | open — `Restart=always`, or the console's signal keys off as the installer has them |
| A11 | Release hygiene: a tag moved mid-run signed untested; loose pre-release pattern; no revocation; the fingerprint in one place | partly: the tested commit is what is signed (a moved tag fails), tags are `vX.Y.Z` or `vX.Y.Z-word` only. Open: revocation, the fingerprint elsewhere |
| A12 | Claims stronger than the code (verify, signed updates, signed modules, sandboxing, rebuilds, compare) | fixed: README, SECURITY-MODEL and ADR-028 say what is true |

Its design notes (§4) are for the AI layer and M3: `SO_PEERCRED` names an account, not a person;
approve-once for user tier; taint set by the tool layer; what strict mode can mean; where an update
credential lives; the broker checking the `path:` rule itself; the threat table's "later" items.
Its §5 lists claims without a test.

## Security defaults that are not real yet
6. **`lockdown=integrity` now enforces module signatures; its other restrictions are not measured.**
   With nixpkgs of 2026-12 (`CONFIG_MODULE_SIG`, modules signed, a keyring trusting them) and the
   certificate-carrying boot image (`modules/security.nix`), an unsigned module is refused: seen in a VM
   (`checks.strict`, `checks.boot` failed on an initrd that could load no signed module, then passed).
   `/sys/kernel/security/lsm` still does not list lockdown — it is not an LSM — and what lockdown's
   other restrictions (kexec, `/dev/mem`, debugfs, …) do on this kernel has not been gone through.
   "Signed modules only" (SECURITY-MODEL.md) is true for the initrd's and the system's modules; an
   out-of-tree module TorqOS does not ship is not.
6a. **With lockdown on, TorqOS forces the boot kernel to nixpkgs' default, rebuilt** (`dfb2495`,
   2026-12-12). `modules/security.nix` sets `boot.kernelPackages` with `lib.mkForce` to
   `pkgs.linuxPackages`' kernel rebuilt as the image that trusts its signed module certificates, for
   nixpkgs of 2026-12 (`CONFIG_MODULE_SIG`; without that image the initrd could load no module, see 6).
   A configuration that chooses another kernel (`boot.kernelPackages = pkgs.linuxPackages_latest`, a
   vendor kernel) is **overridden silently** while `torq.security.lockdown` is anything but `none`:
   its definition has a lower priority and nothing warns. Today the ways to get another kernel are
   `torq.security.lockdown = "none"` (which gives up the signed-module enforcement this image exists
   for), or waiting for the rebuild to be made per kernel (not built: the image would have to be
   made from the chosen build's module tree, as `dfb2495` does for the default). No warning is raised
   for a lower-priority definition because the module system does not expose one cleanly:
   `definitionsWithLocations` gives a definition's file and value but not its priority, and
   `highestPrio` is the force's own (50). The open proof is the first boot on real hardware (the
   owner's laptop); the VM tests (`strict`, `boot`, `image`) boot the image and load its modules.

## Upstreams (ADR-039)
6zv. **`cache.nixos.org` and `github.com/NixOS/nixpkgs` are a bet, not a right.** Every machine
   fetches from the Foundation's cache (ADR-023) and `flake.lock` points at GitHub; neither has an
   SLA, and the cache's cost is a recurring Foundation concern. The *code* cannot be withdrawn (MIT,
   pinned, and the nixpkgs tree is inside every image); the services can change for everyone. If
   the cache went away, Nix builds from source — slowly. Answer when there are users: a nixpkgs
   mirror under `torqosorg`, a caching proxy, a source mirror. Not yet: the release's source
   statement and CI's unfree check (ROADMAP M2).
6zzd. **A pre-release image's first update offers a downgrade** (the v0.4.0-rc1 release-path check,
   2026-11-12). An image made from a pre-release (v0.4.0-rc1) takes TorqOS from its own copy until its first
   `request system update`, which moves it to the releases' `stable`, the last release (0.3.2), and marks it
   "## TorqOS 0.3.2 is older than 0.4.0, which runs now: a downgrade". Answer no, and take the pre-release by its
   tag instead: `set system software torq source "git+https://github.com/torqosorg/torqos-releases?ref=refs/tags/v0.4.0-rc1"`,
   still checked against the release key (docs/INSTALL.md).
6zze. **The release key protects these addresses, in these spellings, as git** (by design, ADR-028, amended
   2026-11-12). The releases are exactly `torq.releases.url` and `torq.releases.former` (today
   `torqosorg/torqos-releases` and `netstacks/torqos-releases` on GitHub), compared without scheme, user
   information, default port, `www.`, `.git`, a final `/` or case, percent-escapes decoded. A git lock there must
   be a commit the release key signed; a tarball of them is refused, exactly as ADR-028's amendment lists (`github:`,
   `gitlab:`, `sourcehut:` naming them; an archive under their address or `.git/`; GitHub's `codeload` and `api` tarball
   hosts for a GitHub address). A tarball of them from any other host is another address. Anything else is
   not the releases: any other source a person sets, the development repository at the same tag included, or the
   releases under some other spelling, is taken as that person's choice, with no signature asked. The compare shows
   it under `[edit system software torq]`, and committing it needs a person at a terminal like any system change.
6zzf. ~~**An image shows no version number on its TorqOS line until its first update.**~~ Fixed (2026-11-12,
   test `show_version_names_the_running_number`). `show version`'s TorqOS line was only the lock's inputs and
   their dates ("torq <date>"), on any machine: not only an image, whose TorqOS is its own copy (a `path:` in the
   store), but after an update too (the earlier wording, that the first update brings the number, was wrong).
   It now leads with the running system's number, from its `/etc/os-release` (`VERSION_ID`, TorqOS's version
   file): "0.4.0-rc1 (torq <date>, nixpkgs <date>)". That is the system running now; the dates are the
   configuration's, which differ from it only until a change that waits for a restart is started.
6zzg. **On 0.3.2: update as usual; do NOT set `torqosorg/torqos-releases` by hand.** 0.3.2 counts only its own
   address, `netstacks/torqos-releases`, as the releases, and 0.3.2 cannot be changed. Its default path,
   `request system update` on that address (GitHub redirects it), is checked, and 0.4.0 then keeps that address
   as the releases and moves the source to `torqosorg` at its next update. A person who sets the new address by
   hand while still on 0.3.2 gets no signature check for that update.
6zzh. **On 0.4.0-rc1 with a `netstacks/torqos-releases` source: DO set `torqosorg/torqos-releases` by hand
   first** — the opposite of 6zzg. A machine that went from 0.3.2 to rc1 through its own address keeps that
   source, and rc1 (before this fix) does not count it as the releases: an update there, the one to 0.4.0
   included, is taken unchecked. rc1 does check `torqosorg`, so on rc1:
   `set system software torq source "git+https://github.com/torqosorg/torqos-releases?ref=refs/tags/v0.4.0-rc1"`
   (or `?ref=stable` once 0.4.0 is out), commit, then update. A machine set up from the rc1 image is not affected:
   its first update takes `torqosorg`. A lock taken unchecked that way stays as it is until the machine's next change
   to its lock: from 0.4.0 on, the broker judges the `torq` node at every lock change, not at a change of anything
   else.
6zzi. **An undo does not check the inputs it brings back** (the review of work/release-alias, 2026-11-12, open).
   `request system revert` restores an earlier `flake.lock` without the broker's input check (the rev fetched
   again and its hash compared; the release key's signature). What it restores was checked when it was first
   applied, by the TorqOS of that time: on a machine that took an update unchecked (6zzh), an undo can bring that
   lock back unchecked again. Checking on revert as on apply is the fix, for later.
6zzj. **A lock-only change can replace the nixpkgs TorqOS builds with, unsigned** (the second review of
   work/release-alias, 2026-11-12; open, and as old as the releases: 0.3.2 and 0.4.0-rc1 have it too). What the
   release key signs is TorqOS's own tree. The machine's lock also pins the inputs TorqOS takes (`nixpkgs`, which the
   machine follows as `nixpkgs.follows = "torq/nixpkgs"`), and a change to those nodes, or to
   the `torq` node's `inputs`, is checked only for its hash (the rev fetched again), never for where it comes from.
   Shown with Nix on 2026-11-12: with `torq` at its locked commit and `flake.nix` as it was, a lock whose `nixpkgs`
   node's `locked` alone is rewritten builds the other nixpkgs. So the source reads as the releases and TorqOS's
   commit is signed, while almost all of the system comes from a nixpkgs nobody chose. It needs a person's approval at
   a terminal. torqcli's compare shows such a change as `[edit system software] - nixpkgs <date>; + nixpkgs <date>`
   (dates, no address); a change proposed to the socket shows its diff, the URL in it. The fix proposed, not built:
   the broker reads the signed TorqOS commit's own `flake.lock` and requires the nodes the machine takes through
   `torq` (its `inputs`, and what the machine follows from it) to be what that lock pins. A change to them is allowed
   only as the declared `request system update all`, and only from the same `original` (the same nixpkgs branch on
   GitHub), the address checked as the releases' is.
6zzze. **Following nixos-unstable: a breakage arrives at a bump, not at a release** (the owner's decision,
   2026-12-12; ADR-045's last amendment). TorqOS takes the newest nixpkgs every week, so what a release's six months
   of testing used to catch is now between two weekly bumps. The gates catch what a check covers: every check
   evaluates, the packages build, the VM tests boot (the kernel, systemd, btrfs and quotas included), and each Rust
   crate's tests pass under the new rustc. What no check covers can still break on a machine that takes the bump:
   a desktop's look or COSMIC's settings keys (the VM boots a session but cannot judge smoothness), a program's
   behaviour that a test does not run, a pinned upstream source whose hash a new nixpkgs makes stale, a package
   renamed in nixpkgs that a person's own `packages.json` names. A machine takes a bump only through its
   configuration, ledgered and reversible, and a bump is a pull request a person merges after its tests; the cost of
   following unstable is the next bump's work, not a lost machine. The pins that stay put: `system.stateVersion`
   (26.05), the local-model catalogue, opencode, and Claude Code's manifest — a bump that changes what they build
   against is fixed then, not silently. Unstable is also not a stable channel's guarantee: the branch can carry a
   regression for a day or two (nixpkgs reverts what is caught), so a bump's tests passing says what TorqOS checks,
   not that nothing upstream is broken.

## Desktop (off in the base; the torqos-desktop configuration's, ADR-034, M4)
7. ~~niri runs its stock config.~~ Moot: the desktop is COSMIC (ADR-045); `modules/desktop.nix`
   still carries niri until M4 rewrites it.
8. ~~Template hard-codes user `casey`.~~ Fixed: `torq user` (nixos/torq.json) is the one place
   (asserted set and well-formed); per-user apps are `users/<name>/packages.json`.
9. **An applet a signal ends is started again by the panel, through a wrapper — and, since COSMIC 1.12, the
   wrapper itself too** (2026-11-10; rewritten 2026-11-13, built; the VM subtest in `tests/desktop.nix` passed in
   the full check of 2026-11-14; the wrapper's own death is a start again since 2026-12-12). COSMIC 1.11's panel starts an applet again only after an exit with a
   code, never one a signal ended (an abort, a segfault, a kill). Read in the source (cosmic-panel 1.11.0
   `space/wrapper_space.rs`, launch-pad `5b516ee`): launch-pad gives the panel's `on_exit` the exit code, None for a
   death by a signal, and the panel restarts only `is_restarting && err_code.is_some()`, else stops the process; no
   panel setting changes it. So the panel starts each TorqOS applet (TorqOS's, the agent's, the tunnels') as
   `torq-applet-run <applet>` (the desktop item's Exec; `torq::app::run_applet`, `wrapper_exit`), which runs the real
   applet as its child and exits with the child's own code, or 128 + the signal when a signal ended it. Its command
   line is `torq-applet-run torq-applet`; the applet's own stays `torq-applet`. Descriptors (the panel's Wayland socket
   among them) and the environment pass to the child untouched; a Wayland socket is new at each start, which is why
   the panel, not the wrapper, must start it again. What this does not cover:
   - **The wrapper itself killed by a signal: no longer a gap.** COSMIC 1.11's panel did not start a process a
     signal ended again, so the wrapper's death took TorqOS (and the approval dialog's restart after polkit) out of
     the panel until it restarted or the person logged in. COSMIC 1.12's panel starts it again (seen in
     `tests/desktop.nix` on 2026-12-12: the applet comes back after the wrapper's SIGKILL, and the test now asserts
     that). The applet still goes with the wrapper (it asks the kernel for a signal when its parent dies,
     `app::with_wrapper`).
   - **A stop by the panel** (an applet taken out of it) is a SIGTERM to the wrapper alone, then a SIGKILL if it takes
     longer than the panel's timeout; the wrapper has no handler, so it ends at once, and the applet by the signal it
     asked for. launch-pad passes `is_restarting = false` on that path, so nothing is started again (read, not run).
   - **A person's own `kill` of the applet** (a SIGTERM, say) is a restart too.
   - **A crash loop** is slowed by launch-pad: the wait before the n-th restart is 2^n ms times 0 or 1 ms, so about a
     second at the tenth, about a minute at the sixteenth, and the count is not reset within a login. Enough against a
     busy loop; it also means an applet that crashes about twenty times in one login stays gone. No backoff of the
     wrapper's own.
   - A panic on the applet's main thread exits with code 101, which the panel restarts without the wrapper. A panic in
     one of its own calls (each on a thread of its own, `off`) is answered as that call's error ("the call stopped
     before it answered"; a notification's own thread: a failure or panic is said in the journal and the notification
     tried once more after 5 s, `app::twice`; a second failure is only in the journal, and the popup still says what it
     was about); one in a library task (tokio's, zbus's executor, iced's SVG drawing) is caught by that library, which
     carries on, as it means to: ending the whole applet on any panic was tried and dropped for that reason.
   - **Not run on a real machine, or for the panel's stop path:** the wrapper has been tested as functions and as a child of the test (`app::wrapper_tests`: the exit
     mapping, a descriptor passing, the allow-list), and, in `tests/desktop.nix` (passed in the full check of 2026-11-14; with COSMIC 1.12 the wrapper's own death is a start again, 2026-12-12), started by COSMIC's panel as the applet's Exec, restarted after KILL, SEGV and TERM of the applet and after the wrapper's SIGKILL. The parent-death
     signal is seen only as the applet going when the wrapper is killed; the stop path is reasoned from the sources. torqcli's own retry (cli/src/run.rs, `NO_APPROVAL_AGENT`)
     still starts the dialog again for a terminal's command.
10. **Desktop VM tests on .52 (nested ESXi, software rendering).** COSMIC's launcher, app library and portal panic
   on wgpu validation errors there, and the desktop is slow enough that the first approval after login can come
   before COSMIC's dialog has registered with polkit (answered in 3 s, no dialog): once in three runs, the others
   finding the dialog in under 4 s; the laptop always does. The dialog's restart after polkit took 52 s there (5 s
   on the laptop), so the test waits up to 120 s.

6zx. ~~**The desktop's automatic save can commit every 15 minutes for good.**~~ Fixed (2026-11-11, for
   0.4.0-rc1), as far as it was seen. Found by the review of that day: a third-party weather applet rewrote its
   `last_updated` at each refresh, so every sync differed, and the machine committed `users/<name>/desktop.json`
   every 15 minutes (two ledger entries and a git commit each; 68 such on the owner's laptop). Now a save is
   made only when a setting the person can choose has changed (`cli/src/desktop.rs`, test
   `a_sync_with_nothing_the_person_changed_saves_nothing`): other programs' settings are not kept at all (6zy),
   and what a COSMIC program writes of its own accord is left out, `desktop::programs_own`. That list is **by
   observation**, of the owner's laptop over three days on 2026-11-11: only the screenshot tool's last area and
   display (`com.system76.CosmicPortal/v1/screenshot`) was found. Candidates to watch, not seen changing by
   themselves there: `CosmicTheme.Mode/v1/is_dark` when the theme switches with the time of day,
   `CosmicFiles/v1/tab`, `CosmicAudio`. A COSMIC release that starts rewriting another of its settings by
   itself no longer commits every 15 minutes for good (the backstop, 2026-11-12, `desktop::RESTLESS`, test
   `a_setting_that_changes_by_itself_at_every_sync_stops_being_saved_by_itself`): saving by itself, a setting
   that changed at three syncs in a row waits, and is saved at the first sync it has held still since (or at
   Save now). Such a setting still costs two saves each time it starts changing again, and a person's own
   setting changed at three syncs in a row (an hour of rearranging the panel) waits too, until it settles. What
   waits is counted in `~/.local/state/torq/desktop-restless.json`, over automatic syncs only (a sync with saving
   manual removes it; a Save now keeps it), and `show system desktop` and TorqOS Settings show it as waiting, with
   why. The history's label names what
   changed and what was taken out ("Desktop: panel; other programs' settings taken out …"), never "Desktop:
   com". Old entries are not pruned: the ledger and the repository only grow, by design.
6zy. ~~**The desktop save copied third-party applets' settings into the configuration repository.**~~ Fixed
   (2026-11-11, for 0.4.0-rc1), except for what was already saved and three writers not checked (below). Only COSMIC's own components
   (`com.system76.*`) are saved now. torqcli leaves the others out, and the broker refuses a `desktop.json`
   holding any other name, by one rule shared by both (`torq_wire::desktop::key_ok`), so the two cannot drift.
   The broker refuses it whoever proposes it, by a proposal, its apply (a trusted one, a scheduled one, a
   pull's, all through the one apply), and an undo, whose result is checked as a change's would be (an undo of
   a person's own change needs no approval; tests `a_persons_desktop_is_cosmics_settings_and_nothing_else`,
   `a_saved_desktop_with_another_programs_settings_is_refused`, `an_undo_cannot_put_another_programs_settings_back`,
   mutation-checked). An undo is refused in two cases, each said with what to do: the undo would put other
   programs' settings back (the save that took them out), or the person's file already holds them, not yet
   saved again (`request system desktop save` first, then undo). The undo check judges every person's file the
   undo touches (`packages.json` and `secrets.json` too), so an undo can be refused for a rule its result fails
   that the undo itself did not cause. **Three writers are not checked:** adopt, which takes a repository's
   history whole (ADR-036), a `desktop.json` saved by an earlier TorqOS included (refusing it would make the
   person's own older repository impossible to adopt, and its history holds the same values anyway); the first
   commit of a new machine's configuration (`Repo::init`, empty ledger only); and a return to an earlier
   ledgered commit (`restore_anchor`, as when a confirmed commit expires), which can bring back a `desktop.json`
   saved before. The next save takes such settings out. A `desktop.json` saved before keeps other programs'
   settings until its next save, which takes them out ("… other programs' settings taken out"; `show system
   desktop` and TorqOS Settings say they will be): by itself with saving automatic, with `request system
   desktop save` (or Save now) once with saving manual. Switching between automatic and manual saving takes
   them out too, and its history entry says so.
   **What was saved before stays in the history:** each earlier commit of `desktop.json` still holds the values
   (seen: a latitude, a longitude, a location name, a field for a token), in the machine's configuration
   repository, which every account can read (6r), and on a remote that received them (ADR-036). TorqOS does not
   rewrite the repository or the ledger to remove them: the ledger names each commit, and a rewritten history
   would no longer verify. What a person can do: change what can be changed (a new token; a location cannot be).
   Deleting a remote repository at its host removes the copy there, but any new remote the machine is given
   receives the whole history again, since the history is the machine's; only a machine set up again from
   scratch, not from its repository, starts without it. A way to start a person's desktop history afresh is not
   built.
6zza. **`com.system76` is a name, not an identity** (the review of work/autosave, 2026-11-11; open, recorded
   during the freeze). Any program running as the person can write `~/.config/cosmic/com.system76.Foo/v1/…`:
   it would be saved as COSMIC's, bringing back the 15-minute saves (6zx) or putting its data in the repository.
   It can also propose a `desktop.json` to the broker itself: the person's own folder, so no password, and no
   limit on how often. Only the names and sizes are checked, not who wrote the files. 2000 files planted
   under a component that sorts first (`com.system76.Aaa`) filled `MAX_KEYS` ahead of the real settings, so every
   sync failed: one component now has at most 200 settings kept (`cli/src/desktop.rs` `MAX_COMPONENT_KEYS`,
   2026-11-12, its test `one_component_cannot_fill_the_limit`), and the rest of it is left alone. Still open,
   the name being no identity: the 200 kept are saved as COSMIC's. Components also take turns now
   (2026-11-13, `local`, test `components_take_turns_at_the_limits`): the settings are kept one from each
   component in turn, the smaller first within a turn, so ten such components, each with 200 settings or with
   files as large as one may be, no longer fill `MAX_KEYS` or `MAX_TOTAL` ahead of COSMIC's own. As many
   components as the limit also no longer do (2026-11-14, `cli/src/desktop.rs` `KNOWN_COMPONENTS`, test
   `known_components_are_kept_before_planted_ones`): the components COSMIC is known to have (an exact list of
   the names a COSMIC session writes) are kept first, each taking turns with the others, and any other
   component only takes what is left; 2000 planted one-file components, 16 files of `MAX_VALUE` (exactly
   `MAX_TOTAL`) and a flood under every known name all leave each known component's settings kept. Still
   open: a program writing under a known name is saved as COSMIC's (up to an equal turn); a COSMIC component
   missing from the list is kept only while room is left. The list can be checked against the `share/cosmic`
   directories of the pinned packages by setting `TORQ_COSMIC_SHARE` and running the test
   `the_known_components_cover_those_cosmic_ships_defaults_for` (as `scripts/bump-cosmic` did while there was a
   separate COSMIC nixpkgs; since 2026-12-12 the bump is a person's to run it after), but only the few components
   that ship defaults appear there; the rest are found from a running session and added by hand
   (2026-11-14).
6zzb. **COSMIC's own settings can be personal, and the saved desktop is readable by every account** (6r; the
   review of work/autosave). Kept on purpose, as the person's desktop, but not harmless: the wallpaper's path
   (`CosmicBackground/v1/all`, a folder in the home), custom shortcuts (`CosmicSettings.Shortcuts/v1/custom`,
   command lines the person typed), the panel's applets and the dock's favourites (`AppList`, what is
   installed), and when they are set: Files' favourites (network places), the terminal's profiles (commands,
   hosts), wallpaper folders, window rules. A remote keeps them too. The user guide's desktop page says so.
6zzc. ~~**An applet started before an update keeps the old torqcli**~~ Only from 0.3.2 (corrected 2026-11-12).
   Since `c6342be` (0.4.0-rc1), a switch that changes `torq-applet` or `torq-tunnels` ends the panel, and COSMIC's
   session starts it again with its applets, new from the system's path (`app::LIVE_PARTS`); an applet of 0.3.2
   does not, and keeps its old torqcli until the person logs in again. A save that fails or is refused is no longer
   silent (2026-11-12), nor are settings it could not put on the desktop or apps it could not bring back (an install that failed, told once for each set of apps, 2026-11-13; before that, only a reconcile that could not run was told): the
   applet says why in a notification, once for each reason (again after a try worked),
   and in its popup until a try works.
6zzp. **A value typed on the Secrets page is not wiped from the window's memory** (ADR-052 step 5, 2026-11-12;
   open). The page empties both fields when Keep is pressed and drops its two strings when the broker has
   answered, and the window is non-dumpable from the first thing a person does on the page (no core, no reading
   by another program of the same account). But nothing is overwritten: each keystroke makes a new string and
   frees the old one, COSMIC's text field keeps its own copy of what it shows until it is next drawn empty, and
   the value passes through a private file in memory (the runtime directory, which can be swapped out where
   there is swap) and the request's line, as torqcli's does. There is no zeroing string type in the code, and
   none was added. Root, and a debugger root runs, can read all of it, as ADR-035 says of root.
6zzq. **A value pasted into the Secrets page stays in the clipboard** (2026-11-12; open, said on the page and
   in the user guide). Every program of the person's session can read the clipboard, a clipboard manager
   keeps its history, and the page does not clear it (it would clear whatever else the person copied since).
   Nothing can be copied or cut out of the masked fields.
6zzr. **The Secrets page itself has no test, and has not been tried on a desktop** (2026-11-12; open). What it
   calls is tested in torqcli (`app::secret_tests`, `app::approval_tests` for the grants it lists and ends since 2026-11-13, `secrets::tests`, the session's list test); the page's own
   wiring is not: that the fields are masked, that both empty at Keep, that the window is non-dumpable by then,
   that a row chosen is the secret acted on, that Delete waits for its second press. Nothing drives the window
   in `tests/desktop.nix`. The page has no file chooser (`set <name> file <path>` stays a terminal's).
   **The non-dumpable window and the approval dialog**, as read and measured on 2026-11-12, not yet seen end
   to end. Once the page is used the window is non-dumpable until it is closed, so every later approval it
   asks is about such a process.
   - *The broker* (`broker/src/serve.rs`) takes the caller's pid and uid from the socket (`SO_PEERCRED`), no
     pidfd. `desktop_caller` checks that `/proc/<pid>` is owned by that uid and reads `/proc/<pid>/cgroup`;
     `approve_in_dialog` reads the start time from `/proc/<pid>/stat` and runs `pkcheck --process
     <pid>,<start>,<uid>`. It reads as root.
   - *The kernel* (measured on the laptop, Linux 6.18, with `ssh-agent`, which is non-dumpable, beside a `sleep`):
     the folder `/proc/<pid>` stays the person's, so the broker's owner check holds; `stat`, `status`, `cgroup`
     and `cmdline` become root's and stay readable by everyone (444), with the same contents; `environ` and the
     `exe` link can no longer be read by the person's other programs, which is the point.
   - *polkit 127*: its library names `/proc/<pid>/stat`, `status` and `cgroup`, and polkitd `/proc/<pid>/cmdline`
     (the paths in the binaries; its source was not on the machine). Asked without interaction about the
     non-dumpable process and about the ordinary one (`pkcheck --action-id org.torqos.approve --process …`), it
     answered the same for both: the action needs the person's authentication.
   - *COSMIC's agent* (cosmic-osd 1.11.0): its binary names no path in `/proc` but its own (`/proc/self/…`). It
     is given the action, the message and who may answer by polkit, and reads nothing of the subject.
   So nothing read on the way to the dialog is closed by non-dumpable. What was not done is the dialog itself
   for such a process: `tests/desktop.nix` now has that check (the page's own call, from a program of the
   session that is non-dumpable when the broker asks, setting a system secret, approved in the dialog),
   **ran and passed in the full check of 2026-11-14**, as did the `tests/secrets.nix` subtest for the same call. Not looked at: what
   else in a desktop session reads another program's `/proc` files that non-dumpable closes (`exe`, `root`,
   `environ`, `fd`), a portal identifying the window for one.

## Dev host quirks (not TorqOS bugs)
- **ESXi must expose nested virtualisation** or there is no `/dev/kvm`, and every NixOS VM test
  falls back to QEMU's TCG emulation (the trust loop goes from seconds to minutes). VM → Edit →
  CPU → "Expose hardware assisted virtualization to the guest OS", with the VM powered off.
  Check with `ls /dev/kvm` and `grep -o vmx /proc/cpuinfo`.
- **No aarch64 machine of its own** since the Mac VM was retired (ADR-030): an arm64-only failure
  cannot be reproduced by hand, only through CI's arm64 runners. If one appears and resists
  iterating through pushes, borrow an arm64 machine rather than guessing.
- **The check host's processor has no AVX2, FMA or BMI2** (peterTorq: a Xeon E5-2690, Sandy Bridge, 2012), so
  a prebuilt binary made for a newer x86_64 stops with SIGILL there. `local-model` cannot build on it since
  nixos-unstable (2026-12): llama.cpp's web UI is built with vite 8, whose bundler rolldown (1.2.18, the npm
  prebuilt `@rolldown/binding-linux-x64-gnu`) runs BMI2's `shlx` in plain code (the kernel's trap: invalid
  opcode in `rolldown-binding.linux-x64-gnu.node`). The owner's decision (2026-12-13): accepted, `local-model`
  is not checked on peterTorq; it builds on any newer machine (the laptop). Its red in a peterTorq full check is
  this, nothing else. The same cause stopped nixpkgs' opencode build earlier (bun, ADR-058's notes).
- **peterTorq's second disk (`/data`, sdb, 1000 GB)** is slow (2026-12-13: 3.4 MB/s, 246 ms per synced write;
  the root disk 121 MB/s, 7 ms) and a VM test on it got SCSI aborts: builds and VM tests stay on the root disk,
  `/data` holds logs and screenshots only. Large discards (`mkfs` without `-E nodiscard`, a wide `fstrim`) froze
  both disks once: avoid them.

### UTM on a Mac (historical: that VM was the dev host until 2026-11-03, ADR-030)
- niri needs 3D: UTM display card must be `virtio-gpu-gl-pci` with GPU acceleration on
  (renderer ANGLE/Metal). Without it: black screen, "software EGL renderers are skipped".
- Firefox's GPU WebRender drops most text on virgl. Workaround: `LIBGL_ALWAYS_SOFTWARE=1 firefox`.
- On a Mac keyboard, niri's Mod is ⌘: ⌘⇧Q logs out of macOS and ⌘Q quits UTM. Use UTM's
  "Capture input" before using niri shortcuts.

## Dev mode (`torq.dev.enable`)
- **Claude Code's own installer and `claude update` do not work on NixOS.** The native binary is
  a plain dynamically-linked ELF (dies with the `stub-ld` error) and the installer edits
  `~/.bashrc` to put it first on `PATH`, which breaks `claude` in every new terminal. Dev mode
  installs nixpkgs' own build instead, kept current by the weekly nixpkgs bump (TorqOS's own pin
  is gone since 6zzzk). Running sessions keep their old code until relaunched.
- **A `path:` TorqOS source builds the working tree, not a commit.** `nix` copies the directory
  as it is on disk for a `path:` flake input; it does not read git. So on a dev machine with
  `system software torq source path:/home/viper/torq`, uncommitted edits in the checkout are built
  and ledgered like any other change: recorded, attributable and reversible, but not reproducible
  from the repository — the ledger names a store path nobody else can rebuild. `git status` before
  shipping. (Found on torq5, 2026-11-03, while writing ADR-030's setup.)
6l. **`show system alarms` has no exit code of its own.** `torq status` exited 1 when the machine was
   not as its ledger says and 75 while a change was being made; `torqcli show system alarms` says it
   in words and exits 0. Scripts and monitoring use `sudo torq-broker --json status` (its `ok`,
   `busy`, exit codes), which is what `torq status` read. Pending-change detail (`torq log <n>`) has
   no torqcli view yet beyond `show system ledger`. (Found by review of 4g.)
6m. **The fence is not the AI's boundary — the agent's list is (ADR-041, 2026-11-05, `tests/agent.nix`):** the broker
   refuses every proposal of the agent's account that changes a setting outside `torq.agent.mayPropose`
   (none by default), or anything that is no setting, and ledgers the refusal. What stays as below
   is the fence for people's own changes. Before: modules/settings-fence.nix keeps the broker's own inputs
   out of the configuration tree's data and refuses module directives (`_type`) in it, but settings
   that run code as root — a service's script, sudo rules, wrappers, tmpfiles, activation scripts,
   binary caches and their keys, extra groups — stay settable: ordinary system-tier power when a
   person approves the change, and a list of forbidden paths can never be complete. What an agent
   may propose has to be a default-deny allow-list at the broker, by top-level and subtree, keyed on
   the agent's identity (#4, M3). (Found by review of S3a, which also showed the bypasses now
   tested in tests/tree.nix.)
   Config files (`file edit`, `set <place> config <file>`, S3e) are plain Nix and are not fenced at
   all: like system.nix always was, they can set anything, the broker's settings included. A person
   approves each one as its raw diff; an agent proposing one is for the same M3 allow-list (a
   config file is a whole module, so the allow-list will have to refuse them to agents outright).
6zc. **The ISO installer refuses a machine with another NixOS disk.** The image finds its file
   systems by label (`nixos`, `ESP`), the same on every TorqOS disk and NixOS's defaults, so a
   second disk carrying either could be what the installed machine starts from or grows. `torq
   install` refuses until that disk is disconnected or cleared (ADR-031). Unique labels or
   partition UUIDs per install would lift this. Also: hardware NixOS detects as needing an unfree
   driver (a Broadcom wifi card's `broadcom_sta`) gets it named in the detected hardware file,
   which TorqOS, allowing no unfree packages, then fails to evaluate at first-boot setup; untested
   on such hardware. (Found by review of the installer, 2026-11-03.)
   Smaller, from the second review (2026-11-03), not fixed: a stick blkid cannot probe (copied to
   RAM, a read error) is offered, since only its label says it is the installer's; a cciss disk's
   `cciss!c0d0` name is not mapped to its `/dev/cciss/c0d0`. (Two more of that review are fixed,
   2026-11-12: the hardware is detected before the write, so a detection that fails writes nothing
   — `tests/installer.nix`, a subtest, passed in the full check of 2026-11-14; what the first build is carried (its store
   paths, each checked to be in the installer's store, and the registration) is read before the write
   too, 2026-11-13, `install.rs` `what_is_carried_is_checked_before_the_write`. What can still fail
   after the write is what needs the new disk: reading its partitions, mounting it, writing the files,
   copying the store paths (a full disk). The tools those steps run and a place to mount are now checked
   before the write too (2026-11-14, `install.rs` `ready_for_after`, tests
   `the_tools_after_the_write_are_checked_before_it`). The disk is then cleared again, and the message
   says plainly whether it was cleared (it holds no system) or may hold part of TorqOS (do not start
   from it), and that the installer starts over and choosing the disk again is safe, as a new install
   erases the whole disk (`after_failure`, test `a_failure_after_the_write_says_what_state_the_disk_is_in`).
   Not checkable before: whether the new root file system has room for the carried paths, and whether
   the kernel can mount ext4 and btrfs (a module not loaded yet shows in no list). And a disk's model is shown without
   control characters or direction overrides, so an escape sequence in a USB disk's INQUIRY string
   cannot redraw the list: `install.rs` `a_model_cannot_redraw_the_console`.) And the installer does not ignore SIGINT, SIGQUIT
   or SIGTERM itself (Rust has no safe way without a new crate): with the console's signal keys
   off and logind ignoring the power, reboot, suspend and hibernate keys and the lid (since
   2026-11-03: before, the power key was a poweroff that stopped the installer between the write
   and the hardware file, leaving a system without one), only root sends one — nobody logs in to
   the installer — and a write stopped by one leaves no partition table (ADR-031 step 4).
   One window remains (review of 5f99d05): on a disk exactly the image's size, the image's own
   backup partition table lands at the disk's last sector near the end of the stream, so a power
   cut in the seconds before the first MiB is written leaves a disk a firmware could restore the
   table from — holding everything the image has, but not yet read back. Holding back the image's
   last MiB too, written with its first, would close it.

6zd. **The skeleton's loose ends** (review of `slim`, ADR-032, 2026-11-03; none a defect) —
   closed the same day: a broker test fakes an active `torq-switch.service` as one fakes
   nixos-rebuild's unit (`apply_and_revert_wait_for_the_brokers_own_switch_unit`); the switch's
   `-E LOCALE_ARCHIVE` is gone (the broker's environment never had one to pass); the boot menu's
   editor lock is checked on the disk the installer writes (`editor 0` in its `loader.conf`,
   tests/installer.nix) until the EFI-partition test (ADR-033); the image test checks htop and
   man are not there (curl is one of NixOS's core packages, and stays: ADR-032); the wording naming `nixos-rebuild` as what the broker runs is gone from
   `user-docs/`, modules/broker.nix and broker/src/lib.rs; modules/base.nix says man pages need
   `documentation man enable true` as well; and trust-loop starts a real `torq-switch` unit by
   hand and checks the broker applies nothing until it stops. Still open: no test would notice
   `-E LOCALE_ARCHIVE` put back (harmless: it passes nothing).

6ze. **The fence's loose ends** (reviews of 2026-11-03). torqcli's own check (cli/src/nixos.rs
   `fenced`) knows the fence's patterns but not where an /etc file lands, a `..`, or that
   `specialisation` is refused: such a setting is refused at the commit, when the system is
   evaluated, with the module's message, not when it is typed. An /etc entry whose `source` is a
   glob is linked under its files' own names, not its target, and is not checked for where those
   land (no way to make one land in /etc/torq from the tree was found). The unit fence covers
   `torq-*` services, timers and units, not sockets or paths (the broker has none yet).

6zf. **The socket broker's open ends** (ADR-040; its adversarial review, 2026-11-04). Fixed from
   that review: faillock's counts in a root-only directory (`/run/torq/faillock`), so the person
   cannot reset their own; password checks one at a time per account (not yet exercised by a test); `apply --confirm` an
   administrator's (it holds everyone else's changes back); services' accounts propose nothing;
   the whole request within 10 s; the reply through a bounded queue, so a caller that stops reading,
   or reads too slowly, is dropped and the broker never waits on it (the second review); four connections per
   account; every entry records the kernel-given `caller`; Nix's build users (uid 30001 on) are not
   people; and sudo, su and passwd lock as the broker does (the owner's decision, 2026-11-04:
   `torq.security.passwordLockout`, the same count in the same root-only directory). Open:
   - **The agent as a DynamicUser** (ai.nix's plan) would not be in /etc/passwd, which the broker
     reads to name its caller: the agent's account (M3's next item) is a static system user.
   - **Proposals were not limited** (a person, or the agent, could propose as often and as large, 8 MiB a request,
     as they liked, each kept in the ledger for good). Limited since: an agent leaves at most 20 waiting and has at
     most 30 refusals an hour on the record (`AGENT_WAITING_MAX`, `AGENT_REFUSALS_AN_HOUR`, ADR-051 3); a person who is
     no administrator at most 20 waiting (`PERSON_WAITING_MAX`, 2026-12-23, released in v0.5.7: the socket adds `--waiting-limited`, and
     `a_persons_waiting_proposals_are_limited`). An administrator's are not limited: their own machine. Not limited
     still: how often anyone proposes and has it applied at once (a person's own commits), each a commit too.
   - **`status` held the broker lock** while it checked the whole ledger: anyone looping it could
     make others' changes wait and fail as busy (3 s). Fixed 2026-12-23, released in v0.5.7: it checks first, outside the
     lock, then takes it only to see that nothing moved meanwhile (the ledger's length, an operation's
     `pending.json`, HEAD, the running and next-boot systems); if something did, it checks again, under it.
   - **An own-folder `apply` first ran `reconcile`**, which can finish an interrupted setup or
     roll back an interrupted commit confirmed — ledgered as approved by that person, though
     `reconcile` itself is an administrator's. Fixed 2026-12-23, released in v0.5.7: an `apply` or `revert` the socket lets
     through without a password, as a person's own, carries `--own-settings`, and an operation cut short is
     then refused ("finishing it is an administrator's", `request system repair`), nothing changed
     (`an_own_settings_apply_leaves_an_interruption_to_an_administrator`). A setup cut short after its switch
     is still finished, ledgered as no one's. Not covered: a `commit at` of a person's own runs later as the
     broker, and reconciles then, in their name.
   - **`via` is what the broker was told.** A wheel member may `sudo TORQ_VIA=socket …`, and `su -`
     sets no SUDO_UID: `via` and `caller` are evidence only for entries a non-root caller made over
     the socket; root can write anything.
   - **Reading is everyone's:** every account — the agent's and services' included — sees every
     proposal (unapplied too), each person's package list, the reasons. Nothing secret is in the
     ledger (password hashes are kept outside it), but it is wider than root-only was.
   - **Not sandboxed**: `torq-broker@` runs as the broker under sudo does (a development source is
     built from a home). N5's sandboxing comes with the root units' own.
   - A caller that reads too slowly (the reply queue) is not yet exercised by a test; nor is
     a switch that changes `torq-broker.socket` while an instance runs.

6zg. **The agent's account, first step (ADR-041).** Fixed from its adversarial review (2026-11-05): a
   person is shown what a proposal *does* — the diff git writes of its result, recorded by the broker
   when it is proposed — never the proposer's text, which git can apply differently (lines past a
   hunk's count); every refusal of the agent's is ledgered, the forbidden ones and the diffs that do
   not apply included, at most 30 an hour; its reasons at most 200 characters, at most 20 of its
   proposals waiting; its list checked again at apply; paths given to git literally; a bare `system`
   refused. From the second review: no refusal is ledgered before the ledger has begun (it would
   have stopped setup); only proposals that can still land count toward the twenty; the shown
   diff is forced to text, and git's own files (`.gitattributes`, `.gitignore`, …) are refused for
   everyone. Open ends:
   - **`torq agent run` (ADR-041, 5) has a root first step**: `torq-agent-run`, a shell script, runs
     as root to bind the shared directory, then drops to the agent. It is small and checked (the
     descriptor's device and inode, the owner, setpriv), but it is root code a person's arguments
     reach — the kind the broker's rule says should be Rust. And the sandbox is bubblewrap's with
     the network on: a tool run as the agent can reach anything the machine can.
   - **A share runs as the person later.** What the agent writes in a shared project — a git hook,
     `.envrc`, a Makefile, a package's scripts, `.claude/settings.json` hooks — runs as the person
     the next time they use it there, and the person is an administrator. Not blocked (it is what a
     shared project is); a review of what changed there (`git status`, `.git/hooks`) after a session
     is the defence, for now. The agent can also make its own files there unreadable to the person
     (it owns them); the person can still remove them.
   - ~~**The agent as a service** (M5) runs as the same account: `torq agent run --share` refuses while
     any agent process runs, so a running agent service will block sharing until that is designed.~~
     Fixed (ADR-051 3, step 2, 2026-11-10, `tests/agent-service.nix`): the launcher, as root
     (`--hold-frozen`), freezes the person's `torq-agent@<person>.service` with systemd's freezer for the
     walk and thaws it after, however the walk ends; any other process of the agent's (another `torq agent
     run`) still refuses the share. A service that starts during the walk has every home hidden. What is
     left is 6zzl's.
   - **The agent's own `commit`** (it proposes and stops) is tested in torqcli's unit tests, not in a
     VM: the VM tests' configurations are stubs torqcli cannot evaluate.
   - **Stale proposals stay listed.** A proposal prepared against an older configuration that would now do
     something different from what was shown (ADR-053; one that still does exactly that is applied) is refused
     at `request system apply` (the configuration has moved on), but `show system proposals` still
     lists it; there is no way to withdraw or expire one.
   - **The list is by setting, not by what a setting does.** `services.openssh` allows every option
     under it — `services.openssh.extraConfig` included. Listing a subtree is trusting the agent
     with all of it; the narrower the list, the safer.
   - **`tainted` is the proposer's word.** The agent marks its own proposals as having read untrusted
     content; a proposal without the mark proves nothing. It should come from the session that runs
     the agent (M5), not from the agent.
   - **Past 30 refusals an hour, the rest leave no entry** (a cap, so that refusals cannot fill the
     ledger): an agent can spend the 30 and then probe unrecorded for the hour. One summary entry
     ("N more not recorded") would close it.
   - **A refusal's hash is of the request's file as the broker re-reads it**: over the socket that is
     the broker's own copy (root's 0700 directory); under sudo, root's word.

6zz. ~~**`torq agent run` clears set-id bits as root over a folder the person owns.**~~ Fixed (2026-11-11, for
   0.4.0-rc1). Found by the review of that day: after the sandbox ended, `modules/agent-run.sh` ran, as root,
   `find "$share" -xdev -user torq-agent -perm /6000 -type f -exec chmod ug-s {} +` over the shared directory,
   which the person owns. `find` tests a file and `chmod` acts later on its name, following links, so a person
   swapping a folder in it for a link between the two made root clear the set-id bits of whatever the link led
   to, such as sudo's wrapper in `/run/wrappers` (a denial of service, not a gain of privilege). Now the sweep
   runs as `torq-agent` (setpriv: its uid and group, no capabilities, no new privileges), inside the launcher's
   own mount namespace, where the shared directory is mounted and reachable. The files it is for are the
   agent's own, and their owner may clear their bits. Whatever link the person or the agent puts in the way, the
   sweep can change only what the agent could change anyway, so no descriptor-by-descriptor walk is needed, and
   no check for other processes of the agent's either (they could do nothing to it the agent cannot do itself).
   `tests/agent-run.nix` races it: a folder with many files, swapped for a link to `/run/wrappers/bin` the moment
   the sweep starts, leaves sudo's wrapper as it was (the old root sweep fails the test). **What remains:** a
   person who swaps a folder during the sweep can make it miss a set-id file the agent left in that folder,
   which keeps its bits, in the person's own directory; that is the person working against their own sweep.

6zh. **The remote's open ends (ADR-036, the push and the anchor; its review, 2026-11-05).** Fixed
   from it: a merge in the remote's ledger history is refused (a rewrite set beside it passed a
   first-parent walk); the history is checked from the last commit verified, one ledger at a time;
   every git call to the remote stopped after a minute (a remote that answered but never finished
   held the broker's lock); `main` not pushed while a commit confirmed waits (its rollback would
   have forked it); the ledger commit made on the remote's newest; the alarm sticky until a person
   clears it, ledgered, and raised too for a ledger gone from the remote or a changed host key;
   a day without a push an alarm; the wording blames neither side; paths quoted. From the second
   review: `main` never pushed while an operation is unfinished, and pushed apart from the ledger
   (a `main` the remote refuses — another history there — is a problem of its own, and no longer
   keeps the ledger from it); a ledger the remote holds but that cannot be read is a disagreement;
   each URL has its own record (a new one starts afresh); a day after pushes began to fail, an
   alarm. Open:
   - **What the anchor needs from the remote:** on `torq-ledger`, for the deploy key, no
     non-fast-forward update and no deletion. Without them root can replace the remote's history.
     torq5's remote (`netstacks/torq5-config`) is private and **unprotected** for now: GitHub keeps
     branch protection on private repositories for paid plans (the owner's choice, 2026-11-05).
     Protection, when added: `deletion`, `non_fast_forward` on every branch.
   - **A check from elsewhere must walk every step.** Root may still append any fast-forward commit;
     a verifier off the machine must check each push extends the one before, not only the tip.
   - **A remote, or a man in the middle on first contact, can latch the alarm** (a "host key
     changed", a history it rewrote): pushes stop until an administrator clears it — a denial of
     service on the owner, never a way in.
   - **The machine's alarm is root's.** Root can delete `alarm.json` or `verified`, as it can rewrite
     the ledger. The record root cannot reach is the remote's protected `torq-ledger` branch; a check
     of it from elsewhere (another machine, a CI job) is what makes the anchor root-proof.
   - **First contact is trusted.** The host key is pinned when first seen (`accept-new`); a host key
     given with the URL would close it. A changed key is an alarm; the fix, when it is a rotation,
     is to remove `remote/known_hosts` as root and clear the alarm.
   - **Not yet tested in a VM:** a commit confirmed rolled back with a remote (unit reasoning only).
   - **The key's creation is not ledgered** (`remote-key`); only the URL, a setting, is.
   - **Pull (`request system pull`)** takes the remote's `incoming` branch, settings and config files
     only. `incoming` is not cleared after: a second pull of it loads nothing new (the candidate is
     the configuration in effect). `show system remote` does not yet say whether `incoming` has
     something this machine has not taken.
   - **A pull's fetch has no size cap** (only a time limit): a remote, or whoever writes its
     `incoming`, can put large objects into the config repo; they stay until git collects them.
   - **The pulled configuration is evaluated before the commit question** — as on any commit, by
     the person's torqcli (`nix eval`, pure): its Nix may build what it imports (import from
     derivation) before anyone says yes. It cannot reach root.

6zi. **Adopt at setup (ADR-036).** Open:
   - **First contact is trusted, and SSH proves nothing about the deploy key.** Anyone answering as the
     host on first contact is pinned, and can accept any key and serve a forged repository: the
     console shows the host key's fingerprint and the commits to compare, and only that person's
     comparing stops it. Pinned host keys for common hosts, or the old ledger's hash typed in, would.
     Each retry trusts first contact again (a changed key shows once as an error, then is re-pinned).
   - **The summary reports the tree's SSH settings, not everything.** Other settings and attached
     files can turn SSH on or do anything else: the console says so. Only an evaluation of the whole
     configuration, shown before the question, would be complete.
   - **The staging fetch has a time limit, no size limit**, and the checks after it none of time.
   - **The trust is the deploy key.** Whoever can add a key to the repository decides what a new
     machine becomes; commits are not signed yet, so nothing on the machine can tell a repository
     rewritten by its host from the owner's. The ledger's checks show it is consistent, not whose.
   - **Only the owner's password is asked.** Other people in the configuration have none on the new
     machine until `request system password`.
   - **A broker that dies mid-adopt** after the switch and before the ledger goes in leaves the new
     system running with no ledger (setup's own record of a cut-short setup does not cover adopt).
   - **`torq.dev.enable` and every other setting travel** with the configuration: adopting a dev
     machine makes a dev machine. The summary calls out `torq.dev.enable` set in the tree
     (`nixos/torq.json`; 2026-11-12, `tests/adopt.nix`, passed in the full check of 2026-11-14). A Nix file is code, so
     what an attached one sets cannot be read reliably without evaluating it: when the configuration
     attaches any, the summary says they were not read for development mode (2026-11-13,
     `setup::dev_notes`, unit-tested). No other setting is called out.

6zj. **Strict mode and break-glass (ADR-035).** Open:
   - **No ledger, no shell, by the owner's decision (2026-11-05: "I prefer secure over back doors").**
     If the entry cannot be written (a ledger edited or damaged; a power cut's torn line is mended, N3;
     a full disk is not one any more, since the record has a file system of its own, the audit of M3, M2)
     break-glass refuses, and with strict mode on sudo offers nothing else.
     Mending a torn line needs room for a copy of the ledger, on the record's own file system.
     This is a limit accepted, not a gap to close: do not add a fallback shell. The way back is the
     console: an older generation from before strict mode, if one is left (they are limited and
     collected, and an adopted machine may have none), and otherwise external media.
   - **An older generation is also a way round.** A person at the console who boots a generation from
     before strict mode has its sudo, and root with no entry. `status` reports the drift afterwards;
     nothing is ledgered. Physical access is outside what strict mode claims; measured boot is its answer.
   - **"Yes" at the question leaves the entry on this machine alone.** A person who cuts the network,
     answers yes and edits the ledger as root leaves the remote no trace of that shell. The remote's
     check sees a rewritten ledger only if it has already seen the entry.
   - **What the shell does is not recorded,** only that it opened, who opened it and why.
   - **It keeps root rare, not absent.** A person with the password can still commit a configuration
     that runs anything as root: that is a change, ledgered, and it is meant to work.

6zk. **Snapshots of the data (ADR-038).** Open:
   - **Root can delete them, and so can an administrator,** with a password and on the record. They keep
     what a person or a program deletes; a root shell can remove
     them too, as it can anything on the machine. The backup (6zm) is what lives elsewhere.
   - **What is deleted stays on the disk** until its snapshot goes, ten system changes later (`torq snapshots
     keep`), or an administrator deletes it (`request system snapshot delete`): a person
     who deletes a secret on purpose has not removed it from the machine, and it counts against the disk.
   - **Only system changes take one.** A person's own settings do not, or anyone could push everyone's
     restore points out without a password. So data lost between system changes may have no snapshot,
     and an administrator's ten changes in a row do move the oldest on, whoever's data they held.
   - **Folders of root's are not restored** (`/var/lib/systemd`, `/var/lib/private`, a service that runs
     as root): that takes break-glass. A folder holding several owners' files comes back as far as its
     owner can write it, all of it theirs.
   - **A restore is a copy.** Set-id bits are dropped on purpose; extended attributes and ACLs are not
     carried; it takes the space of what it brings back, and a person's `.restoring-` name beside the
     target while it runs. If a machine stops mid-copy that name stays, and nothing is ledgered.
   - **An owner can stall their own restore for as long as they like.** It blocks no one: the lock is
     not held. The administrator's command waits; there is no time limit, since a large copy takes hours.
   - **A device node in a folder fails the whole restore:** an owner cannot make one. What is live stays.
   - **Nothing holds a change off during a copy.** A commit confirmed may begin, or a rollback run, while
     data comes back; a prune may delete the snapshot being read, and the restore then fails, what is
     live untouched. The check for a waiting commit is at the start only.
   - **Parents a restore has to make are the owner's alone (700),** whatever they were in the snapshot, and
     stay after a failed copy: private, and to be opened up by hand. Restore the folder to get its modes.
   - **In a folder a person can write and does not own** (a 777 folder of a service's), they can swap
     in a link and the owner's copy follows it, as that owner. An administrator chooses that path.
   - **A service is not stopped for its data.** A person stops it first; the command says to restart it.
   - **A subvolume a person makes in their own home** is not in a snapshot of `/home`: its contents
     are not kept, and nothing says so.
   - **Machines on ext4 have none,** torq5 among them, so this is tested in VMs and not lived with.
   - **The image is not reproducible:** its btrfs and partition ids are random at build, and every
     copy of one image shares them. Two disks from one image on one machine are the case `not_elsewhere`
     already refuses to install into; booted, the first found wins.
   - **CI's disk room is unproved.** The image now takes a further stage to build; the first release
     build after this will say whether the runner has the space.
   - **A deleted snapshot is not wiped:** its blocks are free, not overwritten, so a secret in one is out of
     reach of the file system, not of someone reading the raw disk.
   - **Not built:** offering data at `rollback`. The declared backup and `request system restore`: 6zm.

6zl. **The audit of M3 (2026-11-06, `docs/AUDIT-2026-11-06.md`).** Fixed from it:
   - **H1:** a proposal's gate read the tier it was proposed with, while `apply` used what the diff did
     at HEAD. The socket refuses a proposal with no `--base`; `apply` refuses one that no longer does
     what was judged, ledgered as `apply_refused`.
   - **M1:** the push held the broker's lock across the network, and every request pushed: any account
     could keep every check busy, and so silent. The push has a lock of its own; a command that wrote
     nothing pushes nothing; `status` waits as an operation does, and says what the record says of
     itself while busy.
   - **M2:** any account could fill the one btrfs, and the ledger then had no room: `/var/lib/torq` is a
     file system of its own (1 GiB, root's). Machines installed from images before 0.2.2 never had btrfs.
   - **M3:** five wrong `su` attempts by anyone locked the owner out: `su` is root's alone.
   - **M4 and N19:** the agent could pad the ledger past what adopt takes: diffs and effects are kept
     beside it by hash, padding is refused, the agent's diffs are at most 1 MiB.
   - **M5:** a store path changed in place passed every check: a daily check, `repair` puts it back. The
     claim "cannot outlive a rebuild" is corrected (ADR-035).
   - **L1:** `show system alarms` names the remote's alarm. **L3:** the fence covers the socket and the PAM
     stacks. **M6:** tests for the rarest guards (see the commit log for each).
   Open from it:
   - **The store's own record of hashes** is root's to rewrite, and then the daily check agrees with it.
   - **What root leaves outside the configuration** survives a rebuild; only a reinstall clears it.
   - **unix_chkpwd**, setuid, checks a person's own password with no count: a program running as them can
     guess it there, slowly. The audit did not raise it; found while fixing M3.

6zm. **The declared backup (ADR-038, amended 2026-11-07).** Open:
   - **A repository's credentials have no protected place yet.** Only the passphrase is kept (`request system
     backup key`); the tree refuses rclone's keys and the key by another way, but an SFTP key or S3's keys in an
     `environmentFile` are placed by hand, root's, outside what TorqOS keeps, ledgers or backs up.
   - **Tested against a repository on the machine's own disk only** (`tests/backup.nix`).
   - **The key here is not the repository's.** Giving a new one changes what the machine reads, not the
     repository's own key (`restic key passwd`, by hand). A wrong one shows at the next run, and in
     `show system backups`.
   - **A backup that runs as another account is refused** (`user`): its key is root's alone.
   - **The room shares its disk with everything** (`/var/cache` is on the root file system): restic's own list
     of the path is summed first, and a restore that would not fit with a twentieth of the disk (4 GiB at
     most) to spare is refused. The sum is restic's word: a repository that lies about sizes can still fill
     the disk, as far as the restore's writes go, until it fails and the room is removed.
   - **A restore takes the room twice over while it runs:** restic writes the path whole into
     `/var/cache/torq/restoring`, and the owner's copy writes it again beside the target. A disk too full
     fails it, what is live untouched. A machine stopped mid-restore leaves that copy, root's, until the
     next restore clears it, and nothing ledgered.
   - **Everything 6zk says of a snapshot's restore holds** (it is the same copy): set-id bits dropped,
     extended attributes and ACLs not carried, root's folders not restored, a device node fails it, an
     owner can stall their half, nothing holds a change off during the copy.
   - **A path with `*`, `?`, `[`, `]` or `\` in it is not restored by itself:** restic would read it as a
     pattern. Restore the folder it is in.
   - **`latest` is the repository's newest,** from whichever machine: where several share one, name the
     snapshot.
   - **`show system backups` is anyone's,** and runs restic as root against the repository, a minute at
     most each: any account can make the machine reach a remote target. Its last run is systemd's, since
     boot; why it failed, the journal's, shown only to whoever may read the journal.
   - **Not built:** the restore step in setup's from-a-repository path (ADR-036), and a VM test against a
     remote target.
   - **Root's restic still writes as the repository says** (owners, modes, set-id bits) inside the room,
     confined to it (no device, no new privilege, the rest of the machine read only). The owner check
     before the copy and the copy as the owner are what keep that out of a person's folder.
   - **`extraOptions` reach root's shell as NixOS writes them,** unquoted (the review's L3, not taken):
     NixOS's own unit and wrapper write them so, and its example (`sftp.command='ssh …'`) relies on it;
     quoted in TorqOS's wrapper only, an option would mean one thing in the backup and another in the
     restore. Setting one is a system change, an administrator's.

6zn. **Doctor mode (ADR-042, built on `work/w3` 2026-11-07).** *Removed on 2026-11-16 with TorqOS's own agent
   loop (ADR-055 phase 2; 6zzu): `torq doctor`, `torq-doctor`, its model client and the local model's service are
   gone, and what follows is history. What lives on is its closed set of tools, in torq-mcp, with the bounds
   said here (bytes, time, cleaning), and the journal's setting, now `torq agent journal`.* Fixed from its review (2026-11-07): the
   session's record is written before the first model call and after every tool result (a failed
   call left none); its id is random and made new (inside the launcher every pid is 2); the journal is
   off by default with any model; a tainted answer is headed so on standard output; plain http's host
   and port are compared whole and no endpoint has a user, query, fragment or backslash; llama-server
   has no network, its fixed flags last and the dangerous ones refused, a memory bound; each tool's
   program is bounded in bytes and time, at most 8 calls a round, curl's answer at most 4 MiB; the
   configuration taints too; invisible characters are cleaned. Open:
   - ~~**The taint record is the agent's own.**~~ Fixed on `work/w5` (2026-11-07, ADR-042 amended): the
     broker holds each session's taint in its own state directory (root's, 0600), sticky, ledgered; the
     doctor reports each tainting read there before the model sees it, and a proposal is judged by the
     broker's record. The record in the agent's home stays, as its account of itself only. What is
     left of it is 6zq's first item.
   - **The journal, once on, is the whole account's**: every program run as the agent reads every log,
     Claude Code included (which sends what it reads to its own service). A reader only the doctor has
     is later.
   - **With a remote endpoint the configuration leaves the machine**, a wifi network's key in it
     included, as well as anything else a tool returns.
   - **`tests/doctor.nix` ran green in CI** (the v0.3.2 release run, 2026-11-09; amended on `work/w5` for the broker's sessions), but no real model has ever been tried: the unit tests and
     the VM test use a scripted endpoint. Whether a given local model calls tools well is untested.
   - **Anyone on the machine can use the local model** (its socket is 0666); restricting it to the
     agent's group needs the service off DynamicUser.
   - **llama-server runs from boot** once the local model is on, holding the model in memory; it does
     not start on demand.
   - **Only an administrator** can run `torq doctor` (it goes through `torq agent run`).
6zo. **`commit at` (broker/src/at.rs, ADR-043, 2026-11-07).** Fixed from its review: a run more than 15
   minutes late is refused (a machine asleep at its time, a clock stepped after boot, a broker busy
   all along), and the boot unit waits for `time-sync.target`; the approver is read again at the run (an
   account still, a person's, an administrator unless it is wholly their own folder); one bad schedule at
   boot no longer stops the others; one long past its time is settled by the next `commit at`; its
   approver may cancel their own; apply's own refusal of a proposal is not hidden by a schedule's.
   Open:
   - **`tests/commit-at.nix` ran green in CI** (the v0.3.2 release run); it was written on a branch whose worker could not build
     VM tests. The broker's unit tests stub the timer.
   - **A scheduled proposal is still listed** by `show system proposals`, and `request system apply` of
     it before its time applies it; the schedule is then refused at its time (already applied).
   - **Local times are read by `date`** when the commit is made (`HH:MM`, `"YYYY-MM-DD HH:MM"`): the
     broker holds UTC from then on, so a later change of the machine's time zone does not move it.
   - **Daylight saving.** A local time the clock skips (02:30 on the night it springs forward) is
     refused as no such time, if `date` refuses it — GNU `date` does. One the clock passes twice (01:30
     on the night it falls back) is whichever of the two `date` picks, and the person is shown the
     resolved time with the question only as a local stamp, not which of the two it is. `HH:MM` is
     today's or tomorrow's date at that wall time, so across a change it is still that wall time (not 24
     hours on). The time shown in `show system commit` uses the offset at that moment, read by `date`.
   - **The grace is fixed** at 15 minutes (broker/src/at.rs `LATE_MINUTES`), not a setting.
   - **A timer armed and never recorded** (the broker killed between the two) waits for its time, finds
     no schedule by its id and does nothing; it is not removed before then.
   - **A run that fails before it can record anything** (the ledger or accounts unreadable) retries for
     25 minutes and then stops; the schedule is settled on the record by the next `commit at`, or seen
     waiting, marked past its time, in `show system commit`.
   - **Adopted with one waiting:** a machine adopting a repository whose ledger holds a schedule arms it
     at its first boot; adopt's own commit moves HEAD, so it is refused at its time, not applied.
6zp. **The socket's and the ledger's words are written twice (code review, 2026-11-07; ADR-044, after
   0.3.0).** `cli/src/run.rs` re-declares `Request`, `Frame`, `SOCKET`, `NEED_PASSWORD` from
   `broker/src/socket.rs`, and reads exit codes 1, 2, 75 as bare numbers; `cli/src/shell.rs`'s
   `ledgered_commit` and `waiting_proposals` repeat the broker's kind lists (`broker/src/lib.rs`); entry
   kinds, tiers and actors are strings matched across broker/, cli/ and agent/; a commit id, a store path and
   a snapshot label are checked ad hoc (`repo::revision`, `lib.rs` `shapes_ok`, `snapshot::label_ok`).
   No drift today: the two kind lists match, and `tests/socket.nix` exercises both ends of the protocol. A
   kind added on one side only would go unnoticed by the compiler. ADR-044's crate `torq-wire` closes it,
   fixtures first so the ledger's bytes are proven unchanged; not in 0.3.0 (it changes all three Nix
   packages' sources and touches `lib.rs` while the release's branches do).
   **Steps 0 and 1 done (2026-11-09):** the fixtures, and the socket's types and exit codes in `torq-wire`, shared
   by the broker and torqcli. Open: the kinds, tiers and actors (step 2) and the newtypes (step 3). Before step 2,
   the fixtures need lines no `cargo test` writes (review, 2026-11-09): `adopted`, `data_restored`,
   `disagreement_acknowledged`, `remote_cleared`, `backup_key_failed`, and an entry with `data.via` and
   `data.caller` as every entry since ADR-040 has; else a misspelt `Kind` for one of them round-trips as
   `Unknown` and no test sees it.

6zr. **Python out of a new machine (ADR-032/033, amended 2026-11-07, `work/w6`).** The root is grown by
   systemd-repart in the initrd, not growpart; the SSH greeting runs fastfetch's program without its
   Python completions. Open:
   - **Python stays for the boot writer** (systemd-boot's installer, ~135 MB): ADR-032's amendment says
     what replacing it would take. The size budget stays 1280 MB until then (1252 MB now).
   - **Run in a VM (passed in the full check of 2026-11-14):** `tests/installer.nix` (repart's definitions compared instead of
     `boot.growPartition`, and the layout check; repart's "Growing existing partition 2." in the journal,
     its numbering from 0, and nothing of partitions 0 or 1; the ESP's and the record's entries as the
     image left them, the record's of TorqOS's type; no growpart unit) and `tests/image.nix` (which boots the
     image, grown, and was not changed). What only they show: that repart in the initrd finds the
     disk behind a btrfs root, and that btrfs then grows on `subvol=@`.
   - **Machines installed before this** keep `boot.growPartition` in their own hardware file, and with
     it cloud-utils and Python. Their disks are not the image's layout now (no partition names, the
     record of Linux's generic type), so the new hardware file's repart would not run on them: its
     layout check skips it. Theirs stay grown by growpart, which does nothing once grown.
   - **Only the image's layout grows.** Any other (an install by hand, a partition added) is left as it
     is, and its root is not grown: by design, never repartitioned rather than guessed at.
6zq. **Proposals and session trust (ADR-042 6 and 7, amended; built on `work/w5` 2026-11-07).** *Session trust
   and the resident agent's untainted sessions were removed on 2026-11-16 (ADR-055 phase 2; 6zzu): every proposal
   of an agent's is marked and waits for a person, whatever session it names, so what follows about trust, about
   whose session is believed and about `torq agent propose` is history. What still holds: the broker cannot see
   what a program reads (it now assumes the worst of every agent session), a session's record is bounded, and
   what could cut the machine off is applied only as a commit confirmed.* Open (as written then):
   - **A session's taint is what was reported — now only the resident agent's is believed** (closed for the
     case it named by ADR-051 step 5, 2026-11-10; what is left is 6zzo's). The broker cannot see what a program
     of the agent's reads; it holds what it is told. Any program run as an agent account (Claude Code under
     `torq agent run`) could start a session over the socket and never report, so its proposals looked
     untainted and, under a person's trust, applied. Now a session starts untainted, and a proposal is judged
     by its session, only when the caller is in the control group of `torq-agent@<person>.service` (read from
     the peer's pidfd); everything else from an agent account is tainted from its start
     (`not-the-resident-agent`) — `tests/agent-mcp.nix`, `tests/agent-proposals.nix`, broker units. The
     resident agent's own reports are still only what it reported: it is TorqOS's harness, which reports every
     tainting read before the model sees it.
   - **Expiry is ledgered late.** A grant is over at its time whatever the ledger says; its
     `trust_expired` is written by the next operation that may apply under trust (a proposal, a grant,
     a revoke), not at the time itself.
   - **What counts as cutting the machine off** is a fixed list (broker/src/agent.rs `CUTS_OFF`, widened
     by the review of w5): the network and the ways in over it (networking, systemd.network, ssh and
     its alias `services.sshd`, sshguard, resolved, tailscale, a person's `openssh` keys under
     `users.users` and `users.extraUsers`), what runs (`systemd.services`, `environment.etc`),
     hardware and boot, the screen and the console (console, getty, kmscon, the display's services,
     niri). Not a setting, and only for the agent's proposals: a person's own commit is theirs to
     confirm or not. A setting not on it that a network or a login still depends on (another VPN's,
     a `systemd.sockets` or `systemd.user` unit, `security.pam`) is not caught; NixOS's other aliases
     of a listed option are caught only where listed.
   - **`tests/agent-proposals.nix` ran green in CI** (the v0.3.2 release run). No VM test runs the
     doctor's own propose step (torqcli's commit as the agent evaluates the configuration, which the
     test VM cannot): it is covered by the agent crate's tests, with torqcli stubbed. *(2026-11-16: this gap
     hid a real fault. On a real machine an agent's account is refused at the Nix daemon, so that commit
     never worked: ADR-056, item 6zzv. One VM test now evaluates a real configuration, `tests/agent-check.nix`.)*
   - **Sessions share one budget.** At most 600 are started an hour and 2000 records kept (the oldest
     go; a proposal naming a gone one is refused). The doctor's and any other agent program's are one
     account's, so no separate budget by uid: a program run as the agent can keep the doctor from
     starting a session for the rest of an hour — it is refused then, never less careful. The ledger
     holds a session only in the proposals that cite it.
   - **A trusted apply already started finishes** after a revoke: the revoke is on the record at once
     (the sessions' own lock), and every later trusted apply reads it, but one in its build goes on.
   - **The doctor's values are words**: `propose_change` sets one word, number or boolean per setting;
     a value with spaces or quotes (a description, a list at once) cannot be proposed.

6zs. **The audit of 0.3.0 (2026-11-08).** Its report was cut short; its tests were kept
   (broker/tests/audit_030.rs), and each failed against the candidate. Fixed from it:
   - **A2 went around twice:** a flake.lock padded past 1 MiB was read as no lock, so nothing in it was
     checked; and an input given the type `path` was skipped, whatever store path it named. A lock too
     large is refused, and a folder is hashed again like any input.
   - **One session's record could stop every session:** a thousand sources reported grew it past what
     the broker reads. A session names at most 32; past them it is tainted all the same.
   - **A grant lasted as long as its `until` said:** it lasts its minutes from its own entry, at most 60.
   - **Adopt took a ledger with a trust grant standing or a commit at waiting:** refused.
   - **The doctor's limits** are tested as numbers.
6zt. **One check per commit, the install question, `| display detail` (torqcli, `work/w8`,
   2026-11-08).** A commit evaluates the configuration once (docs/CLI-DESIGN.md, "The commit
   model"); `commit check` then `commit` once in all; `request system update` asks to install. Open:
   - **Kept results are the person's own files:** SSH before a change (`~/.cache/torq`) and a
     check's result (in the candidate) are trusted as the candidate itself is — whoever can write
     them can already change what that person commits. A tampered or stale one can make the review
     show less: SSH off after the change (a reused check's) makes the SSH review return early, so
     the refusal of a change that locks everyone out (keys only, none) is skipped, and so is the
     refusal of tree files the configuration does not read (`reads_tree`); a key list or the
     passwords notice can be left out. The same-user trust model holds — it is that person's own
     approval of their own candidate — and the broker builds the commit itself. Kept results are
     named by a hash of the Nix that read them, so another torqcli's are not reused.
   - **The cache folder** is held open and checked (this user's, 0700, not a link) before each
     entry is read or written by name in it; `~/.cache` above it is the person's own and is not
     checked (a link there points into their own files, or nowhere they could not already write).
   - **Not yet seen at a real terminal or in a VM test:** the live output of `| display detail`
     (Nix's and the broker's lines, the password asked between them) and the install question are
     tested through the fake machine only; the one `nix eval` was run against this repository's
     dev-vm configuration by hand. tests/trust-loop.nix could run `commit | display detail` and an
     update answered at a terminal.
   - **What the broker streams** during its build is what it sends as frames: if it sends its build
     output only at the end, detail shows it then.

6zu. **A first boot with no network (ADR-048 5, built 2026-11-09, `tests/installer.nix`).** Open:
   - **x86_64 only.** The first configurations are x86 machines (an AMD and an Intel CPU, their
     microcode); an arm64 installer carries nothing for its first build, which fetches.
   - **Evaluating the x86 installer needs an x86 builder:** the carried set is read from the .drv files
     at build time and imported (`hosts/installer/first-build.nix`). CI and the dev host are x86_64; an
     arm64 machine evaluating `nixosConfigurations.installer-x86_64-linux` would need a remote builder.
   - **Covered by its samples, proved by probes:** three kinds of machine give every answer setup offers (CPU, Wi-Fi, SSH
     not at all, by key, by password); `checks.first-build-offline` proves machines none of them is (the owner's Zenbook
     as setup made it, other mixes, a VM) need nothing downloaded. The first real install found password SSH uncovered
     (sshguard): that is why. Still:
     a machine whose hardware
     brings what none of them has (an out-of-tree driver, `boot.extraModulePackages`) needs the
     network at its first build. Setup says so before a new machine's build starts, naming the driver
     (`cli/src/setup.rs` `own_drivers`, 2026-11-12; the sentence's reading of the hardware file is
     unit-tested, and since 2026-11-14 the sentence adopt and setup print from the files they write (`notice_before_build`) too; no such hardware has been tried). For Broadcom's
     `broadcom_sta` the sentence says another thing: that driver is unfree, which TorqOS refuses unless
     told otherwise (`modules/unfree.nix`), so the first build fails with a network or without one
     (2026-11-13, `setup::driver_notice`, unit-tested). Still open of ADR-048
     5's message: only a driver is recognised, not everything not carried. Adopting says it too (2026-11-13,
     the same function; its call in `adopt` is not unit-tested).
     The VM test builds change #1 for a machine none of the samples is (a VM, no firmware): 23
     derivations, from the disk alone. Real hardware (firmware, iwd) is proved on the Zenbook.
     A build that fails with no network starts setup over and offers Wi-Fi again (2026-11-13,
     `setup::network_again`, unit-tested; the console step itself is not).
   - **Setup's own path is not what the test runs:** the test loads the registration as setup does
     (`register_carried`) and builds as the broker would; tests/image.nix's setup still switches to a
     prebuilt specialisation.

6zw. **Approval on the desktop is the dialog, not a trusted path (ADR-045 5, 2026-11-09).** A password sent to the
   broker from the desktop is refused, so one a lookalike window took cannot be replayed there. It can still be used
   from a text console, or by `ssh localhost` where SSH accepts passwords: a program of the person's that has their
   password can reach a session the broker treats as a terminal. And a lookalike of the dialog is still possible: no
   dialog is a trusted path. The dialog leads with the broker's facts; the reason in it is the proposer's words (the
   agent's, if it proposed), shown as such. One person can still spend another's tries at the helper (its socket is open
   to `users`), and be locked out of the dialog, sudo and `torq-approve` for ten minutes; a service or the agent cannot.

6zzk. **One agent account per person (ADR-051 3, step 1, built 2026-11-10, `tests/agents-per-person.nix`).** Open:
   - **The old `torq-agent`'s home is left behind.** On a machine that had the single account, the update
     removes `torq-agent` from /etc/passwd (users.mutableUsers is off) but not `/var/lib/torq-agent`: it stays,
     owned by a uid that no account is named for now, with whatever a tool kept there (Claude Code's
     `~/.claude` and its credentials, the doctor's session notes). Nothing runs as that uid, and the broker
     refuses a restore into it (by its name, and as a folder no account owns); but were that uid ever given to
     another account, the folder would be its. What to do: look at what
     is in it (`sudo ls -la /var/lib/torq-agent`), move anything still wanted (a tool's sign-in is simplest
     made again as the new account) into the person's new agent's home — `sudo cp -a … /var/lib/torq-agent-<you>/`
     then `sudo chown -R torq-agent-<you>: /var/lib/torq-agent-<you>` — and then remove the old one,
     `sudo rm -rf /var/lib/torq-agent`. TorqOS does not delete it itself: it may hold the only copy of
     something. The old account's shares (ACLs `u:<uid>` in a person's folders, shown by `getfacl` as a
     number) stay too: `setfacl -R -P -x u:<uid>,d:u:<uid> -- <dir>` takes them off.
   - **A proposal the old account left waiting can no longer be applied:** it names no agent the broker's
     map does (`refused: the agent's limits no longer allow this`). Ask the new agent again.
   - **`torq agent run` is still an administrator's** (its sudo rule is `wheel`'s, as before). A person
     in `torq.agent.people` who is not an administrator has an agent account the broker answers for, but
     cannot start a program as it; widening the rule is a decision of its own (the launcher's root step
     taking a non-administrator's input).
   - **One model key for every agent.** `torq.agent.doctor.apiKeyFile` is one path (a file only root reads, since
     step 5's review: each resident service gets it as its credential); a key per person is ADR-051's Agent page.
   - **A configuration that sets `torq agent mayPropose users` no longer evaluates** after the update: the
     option is removed (not renamed, its meaning changed), and NixOS says so ("no longer has any effect;
     please remove it") at `commit check` and at the update's build, so the update is not applied. Take the
     setting out first, on the TorqOS the machine runs now, then update:
     `torqcli -c "configure; delete torq agent mayPropose users; commit comment \"before ADR-051\""`, then
     `request system update` as usual. Whoever was listed there and should have an agent of their own goes
     in `torq agent people` (the owner is there by default).
   - **An administrator can still act as an agent, now only as root does.** Trust applies only a proposal the
     person's resident agent's own account sent itself, over the socket, from inside its unit's control group
     (ADR-051 3 amended 2026-11-11) — not root's `torq-broker propose --actor agent --agent …`, and no longer
     `sudo -u torq-agent-bob torqcli …` (the agent account is never resident: tainted, waits for bob). What is
     left: outside strict mode an administrator is root, and root can put a process in the unit's control group
     as `torq-resident-bob` (as the VM tests do). That is root acting, not the agent, and root is not what TorqOS
     prevents (ADR-035); strict mode (`torq security strict enable true`) closes it: an administrator's sudo is
     then break-glass and the launcher alone, and the launcher runs only the caller's own agent account.
   - **Whose agent `torq agent run` runs is sudo's word** (its `SUDO_UID`), not the kernel's: sudo takes a
     caller's `SUDO_UID=…` as given wherever their rule has SETENV (tried in a VM, 2026-11-10). The module
     asserts no rule for the launcher has it, and tests/agents-per-person.nix checks sudo refuses bob's
     `sudo SUDO_UID=<alice's> torq-agent-run`. NixOS's own `%wheel … SETENV: ALL` rule covers the launcher
     too, but asks the administrator's password — who is then root (above). `/proc/self/loginuid` is no
     better: unset for a person reached by su or runuser from a root shell, and the first person's after
     `su - <another>`.
   - **Any account can read a session's record** (`torq-broker session <id>`, an OBSERVE command, as the ledger
     is): whether it is tainted and by what, and which proposals cited it. Nothing secret is in it, and its id is
     in the ledger already; kept so on purpose (the review of the rebased branch, 2026-11-12). A session is
     reported into and cited only by its own agent account, and only by its own kind of caller (6zzs).

6zzt. **The agent's service as the bridge to the engine (ADR-055, phase 1, built 2026-11-15 on `work/harness`,
   `tests/agent-service.nix`).** The service no longer runs TorqOS's own loop: it runs the person's engine
   (Claude Code) as their agent account. What 6zzl and 6zzo say of the service as the *resident agent* (its
   own account `torq-resident-<person>`, its memory, the model's key as its credential, the word of a missing
   key, an untainted session from its unit) is the old loop's, which phase 2 removed on 2026-11-16 (6zzu): it
   is history there; what they say of the socket, the freeze through a share's walk, the unit's files
   and nothing delegated still holds. Open:
   - **The real Claude Code has not run inside the unit.** It was driven through the service by hand, outside
     systemd (`docs/HARNESS-AS-A-SYSTEM.md`, "Where it stands"); the VM tests use a stand-in that speaks the
     same lines. Whether Claude Code runs under the unit's limits (its system-call filter, a read-only system,
     no new namespaces, no user manager, a /dev/shm of its own) is not known until it is tried on a machine.
     `MemoryDenyWriteExecute` is off on purpose: Claude Code 2.1.316 itself runs with it (the controller,
     2026-11-15), Node 24 crashes with it, and the engine runs a developer's programs (node and the like) as
     `torq agent run` does. `RemoveIPC` is off (it would take away the IPC objects of a `torq agent run`
     session of the same account). Both decisions are held by `tests/agent-assertions.nix`.
   - **The bridge and the engine are one account, in one unit** (the fix round of 2026-11-15, S6). What
     follows from that, said plainly:
     - *A program the engine runs can write lines the bridge takes for the engine's.* The bridge reads the
       engine's output, and whatever the engine starts (a command, a tool) writes to the same output unless
       the engine keeps it apart. So an answer, a step ("ran a command") or a proposal's number can be a
       program's invention. What a person acts on is not taken on that word: a proposal's number is looked
       up in the ledger before it is shown as one to apply, by the agent's window and (since this round) by
       `torq ask`, and only a waiting proposal of the person's own agent is. The proposal itself, and what
       Review shows, are the broker's. The answer's text is the agent's word, as it always was.
     - *The engine can stop the bridge.* It has the bridge's uid and can send it SIGSTOP (or SIGKILL). A
       stopped bridge answers nothing: Stop and Forget get no answer (the person's programs give up after
       15 s and say so) until an administrator restarts the unit (`systemctl restart torq-agent@<person>`).
       A killed one is started again by the socket at the next question. A watchdog was considered and not
       added: the whole unit is frozen on purpose while a folder share is walked, and a watchdog would take
       that for a hang.
     - *The engine writes to the unit's journal under the bridge's identity.* Its standard error is the
       unit's, so a line in `journalctl -u torq-agent@<person>` that reads as the bridge's
       (`torq-agent-service: …`) may be the engine's. The journal there is for finding out why something
       failed, not evidence of what the bridge did.
     - *The engine can write where the bridge keeps the conversation's name* (the state directory: the same
       uid; `tests/agent-service.nix` records it). The bridge trusts nothing it finds there: no link is
       followed, nothing is waited for, a regular file of at most 4 KiB only, a session's name only if it is
       shaped like one. A directory put in a file's place makes Forget fail, said (the engine can also
       simply stop the bridge, above). It can also change the mark of the instructions a conversation began
       with, which decides only whether its own prompt is made anew.
     - *Its process group is never signalled once it is reaped* (S3): what is left of it then is ended
       through the unit's control group, which only root can move a process out of.
   - **A person who is not an administrator cannot start a program as their agent**, so cannot sign their
     agent in or run `claude`: the launcher's sudo rule is the administrators' group's. They are told so in
     one sentence, before sudo would ask for a password, and the sign-in message says it is an
     administrator's command. An administrator can do it for them only as root. Their agent still answers
     them (`torq ask`, the window) once it is signed in. Not changed in this round: who may run the launcher.
   - **Forget deletes the engine's record, and only that** (fixed 2026-11-15; before, the record stayed in
     the agent's home and the person was told "forgotten"). Deleted: Claude Code's file of the conversation
     (`~/.claude/projects/*/<session>.jsonl`), its folder beside it (helpers' conversations, tools' long
     results), and its `file-history` and `session-env` folders, as laid out by 2.1.316. Not deleted: what
     the agent did (files it wrote, proposals it made), what Claude Code keeps that is not one conversation's
     (its settings, its notes in `memory/`, the typed-line history of terminal sessions), earlier
     conversations whose names the bridge never kept (those begun with `claude` at a terminal), and anything
     at Anthropic. If the record cannot be deleted, Forget says so instead of "deleted". A later Claude Code
     that keeps conversations elsewhere would leave them: `engine.rs` (`erase`) is where that is known.
   - **Stop ends the engine's process**, and what it had started. The conversation is continued at the next
     question (`--resume`), with whatever of the stopped answer the engine had written down. The engine's
     process otherwise stays between questions (its memory with it) until a stop, a forget or a restart.
     Closing the window or the terminal that asked stops the answer too.
   - **The answer comes a message at a time**, not a word at a time: each part the engine finishes.
   - **A line of the engine's over 8 MiB is left out** (said in the unit's journal). Were it the line that
     ends a question, the question would not end by itself: the person stops it, or their program gives up
     after its silence (11 minutes).
   - **An engine that goes on by itself** (a task it left in the background finishing between questions) is
     heard by no one, and an end it writes just as a new question is asked could end that question early.
   - **The service and a `torq agent run` session are the same account**, side by side. The engine in the
     service sees that session's processes (the same uid) and could signal them; it cannot trace them (Yama),
     nor the bridge (`tests/agent-service.nix`: from inside the unit, the stand-in tries its parent).
     6zzl's note on `/proc/<pid>/root` stands. One session at a terminal at a time while a folder is shared,
     as before: a second `claude` in another terminal is told "Claude Code is already open as your agent in
     another terminal: close that one first." (told by a word of the other's command line; any other program
     is "A program is already running as your agent…"). The unit's /dev/shm is its own; a `torq agent run`
     session's is the machine's, as before.
   - **`claude` typed plainly shares the folder each time** (its walk of the folder, and the ACLs, stay) and
     says so the first time only. Where the folder is never shared (the home itself, outside it, a hidden
     folder of it) it shares nothing and says that in one line. A hidden folder is told by its first name
     under the home beginning with a dot: a folder of keys under another name is not known to be one. A
     Claude Code in the person's own profile is found first and is not fenced (`tests/agent-service.nix`).
   - **Instructions for your agent** (2026-11-15). What is not so:
     - *They are advice to the engine, not a rule it is held to.* The engine is told; nothing checks that it
       does.
     - *A conversation continued at a terminal keeps the instructions it began with.* Claude Code records
       its prompt at a conversation's first question. The bridge works round that for the desktop's agent
       (`--system-prompt-snapshot off` when the text is another than the conversation began with); `claude
       --continue` or `--resume` typed by the person does not.
     - *A change costs the running engine.* The first question after the text changed ends the engine and
       starts it again in the same conversation (a few seconds), and from then on that conversation's prompt
       is made anew at every question, which may cost more of the person's plan than a conversation left as
       it began. Forget starts one that is recorded again.
     - *`--system-prompt-snapshot` is an option of Claude Code 2.1.316* described there as "for iterating on
       prompt text". A later version without it would make a changed text fail the engine's start, said to
       the person as an engine that ended early; the VM tests' stand-in would not notice.
     - *`torq agent run -- claude` gives no instructions*; `claude` does.
     - *The Agent page shows the text as it was when the page was opened*, and its **Edit…** opens COSMIC's
       text editor (`cosmic-edit`); neither was looked at on a desktop.
     - *The file is read by the person's programs*, so a program run as the person can change it; the agent
       cannot (`tests/agent-service.nix`).
   - **Left of the old loop, unused on a machine:** `torq.agent.doctor.apiKeyFile` (nothing can use a key any
     more), the `torq-resident-<person>` accounts (made where doctor mode is on, for the broker's rule; nothing
     runs as them; a person's name may be 20 characters without doctor mode, 17 with it), the taint words of
     the apply prompt and the Proposals page ("tainted", "not TorqOS's resident agent"), and
     `modules/agent-units-check.nix`'s rule for a unit named `torq-agent-key@…` (nothing writes one; the name
     stays refused, and `tests/agent-units.nix` is still written around it).
   - **Not run:** `tests/agent-units.nix`'s build, and the VM tests `agent-mcp`, `agents-per-person`,
     `agent-proposals`, `doctor` and `secrets` after their edits (they evaluate); the Agent page, the window
     and the applet are type-checked only.

6zzu. **TorqOS's own agent loop is removed (ADR-055, phase 2, 2026-11-16, on `work/harness-p2`; what was run is in
   `docs/HARNESS-AS-A-SYSTEM.md`).** Gone: `torq-doctor` and its loop, prompts and model client; `torq doctor` and
   `torq agent propose`; the settings under `torq agent doctor` and `torq agent model`, and the local model's
   service (llama.cpp); the account `torq-resident-<person>`, the broker's resident rule, and session trust
   (`request system agent trust`, the broker's `trust-grant`, `trust-revoke` and `trust`). Every proposal of an
   agent's waits for a person. What remains open, or is left behind:
   - **A configuration that still sets a removed setting does not build, and says what to delete.** Any setting
     under `torq agent doctor` or `torq agent model` is refused at `commit check` and at the build, not as an
     unknown option but in words of `modules/agent.nix` that begin with what is set, the file it is in and what
     to type ("`torq agent doctor` is still set, in `nixos/torq.json', and TorqOS no longer has it. In torqcli:
     `configure`, `delete torq agent doctor`, `commit` …"): torqcli shows a refusal's first 300 characters, so
     the command comes first. Only what is set is named. Seen by a real evaluation of a small configuration on
     the check host (2026-11-16); the file is named because each `nixos/<name>.json` is now a module of its own
     (`modules/nixos-settings.nix`; before, NixOS named a file of nixpkgs). A machine that has one deletes it in
     the commit that updates TorqOS: `request system update`, `configure`, `delete torq agent doctor`, `commit`.
     The torqcli of the running (older) system still knows the settings, so the delete works there. On a machine
     that already runs the new TorqOS (a configuration that came from a repository, say) torqcli no longer knows
     them, and `delete` takes out what the files hold all the same: words the system's settings do not know are
     deleted where the configuration's files hold exactly them, whole, and nothing is set that way
     (`cli/src/settings.rs`, `holds`; unit-tested, fence included). Not tried on a machine that has the old
     settings: the assertions are held by `tests/agent-assertions.nix` (evaluation).
   - **The journal's setting moved.** `torq agent doctor journal` is `torq agent journal`. It is not carried over,
     and it cannot be set in the commit that updates TorqOS: the torqcli of the system being updated does not
     know it. It is a second commit, after the update is installed (the refusal says so, only where the journal
     was on); between the two the agents do not read the journal, which is the safe way to fail.
   - **What a machine that had doctor mode on keeps on its disk.** The accounts `torq-resident-<person>` go from
     /etc/passwd at the switch (users are not mutable); they had no home (`/var/empty`). Left, and cleaned up by
     nothing: `/var/lib/torq-agent-<person>/.local/state/torq-agent/sessions/` (the old loop's own notes of its
     questions, the agent's files, 0600); a model file the configuration named by `path` (one fetched by `url` is
     in the store and goes with its generations); the store's llama.cpp until the old generations are collected;
     and the broker's own records of old sessions in `/var/lib/torq/state/sessions/`, which are read as before
     (each is now tainted whatever it said) and go as new sessions push them out (2000 kept for each agent).
     A uid a removed account had can be given to a later account, as 6zzk says of the old single `torq-agent`.
   - **The ledger keeps the old words, and verifies.** `trust_granted` covering proposals, `applied` entries with
     `data.trust`, `data.resident`, callers named `torq-resident-<person>`, and `not-the-resident-agent`,
     `coding-tool` or a model's word in a session's `tainted_by`. The chain is all `verify` checks, and each line
     is read and written back as it was (`wire/tests/fixtures/before-phase-2.jsonl`, written by the old broker;
     `broker/tests/ledger_fixtures.rs`, `broker/tests/sessions.rs`). A trust grant left standing is honoured by
     nothing, and is never written off as expired either: it stays the last word on the record about itself.
     `show system ledger` shows it with the reason it was written with ("…apply without asking, for 60 minutes"),
     and adds that it no longer holds ("an earlier TorqOS; it no longer holds: every change your agent proposes
     waits for you"). A repository whose ledger has such a grant still standing is adopted by a new machine: the
     grant is no grant (ADR-055, as built 7b).
   - **An agent's proposal that an older broker left unmarked and waiting** (from the old loop's resident agent:
     `tainted: false`) is an agent's all the same, by who proposed it: applied only with the person's word that
     they read it, never by a `commit at`, and shown with where it comes from (`read_first` in the broker,
     the same rule in torqcli; `broker/tests/sessions.rs`, the old broker's own entry among them).
   - **Secrets: every use of an agent's is one that follows untrusted text (closed 2026-11-16; ADR-052's
     amendment of that day).** ADR-052 4's rules were written in terms of a clean and a tainted session, and
     only the old loop's resident agent ever had a clean one. So `first-use` and `never` asked at every use,
     as `each-use` did; `allow all for <minutes>` and `allow <name> session` were accepted, ledgered and
     listed, and covered no use; only `allow <name> for <minutes> tainted-too` and a secret's own
     `never-even-tainted` let a use through unasked. The owner decided that secrets say only what they do, and
     it is built: what happens is what happened the day before, with only the words that do something. Two
     words for when a person is asked, `each-use` and `without-asking`; a rule stored with an old word reads
     as what it did (`first-use`, `never`: `each-use`; `never-even-tainted`: `without-asking`), never looser.
     One kind of grant, one named secret for minutes (`allow <name> for <minutes>`), with no `tainted-too` to
     type; the grant of all one's secrets, the grant for "this session" and the grant that did not hold after
     untrusted text are gone from the broker, the wire crate, torqcli, the panel's dialog and the Secrets
     page, and an old ledger's grants of those kinds read as none. The broker's code for the clean case and
     the tests that reached it only as pure functions are deleted. What is left of this, and known:
       - a rules file keeps its old word until torqcli next changes that file, when the whole file is written
         in today's words: that change's diff shows the old words replaced beside what the person asked for,
         and they are not told so first. Nothing changes in what is asked;
       - a person who typed `allow all for 30` before now names a secret called all: refused by the broker
         unless they have one and their agent may use it. `allow all` alone, `allow all revoke`, `allow <name>
         session` and `tainted-too` are refused by torqcli as no command;
       - a repository whose ledger has a grant of a removed kind still standing was refused by a new machine
         adopting it, and is adopted now (nothing honours the grant);
       - a use approved while it waited is no longer refused because its session read something meanwhile
         (that check told a clean session from one that no longer was);
       - "Deny, and don't ask again this session" keeps its word: the broker still refuses that secret's
         later uses in that session of the agent's. A person is not told what a session of their agent's is
         beyond "a new session asks again" (the help of `deny <n> session`);
       - the Secrets page now offers the allowance for 60 or 480 minutes as torqcli's line, which it did not
         before. It is type-checked only, as the rest of the page is;
       - taint may come back with meaning from what the model proxy sees (phase 3; "Later" in the plan): its
         own decision then, and nothing is kept in the tree for it.
   - **The ledger's word for it is still `tainted`**, and the broker's `--confirm-tainted`, `session-taint` and
     `torqcli agent session taint`: the ledger's bytes never change. A person no longer reads the word for a
     proposal (torqcli and TorqOS Settings say "your agent proposed this", "proposed by an agent", "made from
     untrusted text"), nor for a secret since 2026-11-16: why they are asked is one sentence, and `tainted-too`
     and `never-even-tainted` are no commands any more (above). A grant's entry in the ledger still carries
     `tainted_too: true`, read by the broker and shown to no one.
   - **`torq-agent-key@…` is no longer a reserved unit name** (it was the old loop's key unit's, refused by the
     check on the agent's units since phase 1 though nothing wrote it). A unit so named is now another unit:
     systemd applies none of its files or drop-ins to `torq-agent@<person>` (`tests/agent-units.nix`,
     `a-unit-named-past-the-dash`; the check was built on 2026-11-16).
   - **Not looked at, not run.** TorqOS Settings' Agent and Proposals pages, the agent's window and the applets
     are type-checked only, as before. Of the VM tests only three were run for this phase (the plan says which).

6zzl. **The agent service (ADR-051 3, step 2, built 2026-11-10, `tests/agent-service.nix`).** *As the old loop's
   resident agent (its own account, its memory, the model's key) this is history since phase 1 and phase 2 of
   ADR-055 (6zzt, 6zzu); what is said of the socket and of a client that stops reading still holds.* Open:
   - **A client that stops reading is given up** after 10 s on one event (the review of the rebased branch, B2):
     nothing more is written to it and its connection's writing side is closed, so the client, reading again, says it
     ended before it answered; its task runs on to its end (or `stop`, or the client going), its answer kept as any other.
   - **The freeze is held for the walk only.** A service the person's socket starts during the walk is not
     frozen; it has every home hidden (ProtectHome), so it cannot reach the directory. After the thaw, the
     service and the `torq agent run` session run side by side as the same account, and the service could
     reach the shared directory through the session's `/proc/<pid>/root` (same uid): the share is that
     account's, so this is the share, not a way around it.
   - **A frozen task's clock runs on.** A tool's 30 s, the propose step's 30 minutes and the model's 600 s
     count the time the service was frozen; a task in the middle of one while a large directory is shared
     may be stopped as timed out after the thaw (failing the task, never doing more).
   - **The memory keeps the person's questions** (the last 8, each at most 2 000 characters) and only
     untainted answers, in `/var/lib/torq-agent-memory/<person>` — the agent's, hidden from `torq agent run`'s
     programs; root reads it. Each task also leaves its own record there (`home/.local/state/torq-agent/sessions/`:
     its whole question and every call), the last 32 kept. `torq ask --forget` erases the memory and those records
     (before the review of the rebased branch, B1, it left the records); showing them is the Agent page's (ADR-051 9).
     **Not written by the service alone:** the harness and its tools run as the same uid in the same unit,
     so they could write it too. None of them runs code a model or another program chose (the harness, its
     closed set of fixed read-only tools, torqcli), so in effect only TorqOS's own programs do; making it the
     service's alone needs a mount namespace per task or another uid, neither small (the unit has no
     capabilities and RestrictNamespaces).
   - **Started outside the unit during the walk:** `--hold-frozen` refuses an agent process it sees outside
     the unit, once, before it says `frozen`. Something that starts one as the agent afterwards, during the
     walk — not the person's agent itself (nothing of the agent's runs but in the frozen unit), but e.g. an
     `at` job of the agent's account if atd were ever on, or a timer — is neither frozen nor refused. TorqOS
     turns on no such thing for agent accounts.
   - **The thaw:** torqcli killed in the middle of the walk leaves the agent thawed (tested: agent-service).
     A thaw that fails is tried three times and then the unit is stopped (it starts again at the next ask);
     that path is not tested (no way to make `systemctl thaw` fail in a VM test short of breaking systemd).
   - **An agent process is told by its uids** (its status' `Uid:` line), not by the owner of its /proc entry.
     On the kernel tested (6.18) an undumpable process's `/proc/<pid>` directory still shows its owner (its
     files show root), so the old check also caught it there; the new one does not depend on that.
   - **`torq ask` is every listed person's, administrator or not**: it reaches the service over its socket,
     no sudo involved. What the agent can do is propose; a person in `torq.agent.people` has had an agent
     account since step 1 — this is the first way a non-administrator reaches it.
   - **Netlink is allowed** (`RestrictAddressFamilies` has `AF_NETLINK` beside `AF_UNIX`, `AF_INET`,
     `AF_INET6`): the doctor's `ip` and `iw` read the interfaces through it. `PrivateDevices` is off (rfkill,
     lsblk), and `PrivateUsers` must stay off (SO_PEERCRED would name every caller nobody). systemd-analyze
     security: 1.8.
   - **Resident once started**: it does not exit when idle (it holds no model; the doctor's process is per
     task). It ends with the machine or `systemctl stop`.
   - **The service needs doctor mode on** (its harness and model are the doctor's): without it there is no
     socket, and `torq ask` says so.
   - **The VM test's proposal is made by a stand-in torqcli** (its commit evaluates the configuration, which
     a VM test cannot: 6zn's); the doctor, its session, the broker and the ledger are the real ones. *(Since
     ADR-056 an agent's torqcli evaluates nothing, and `tests/agent-check.nix` runs the real one on a real
     configuration; these tests' repos are still stubs, so their stand-in stays: 6zzv.)*

6zzm. **The agent's applet, window and Agent page (ADR-051 4, step 3, built 2026-11-10, `tests/desktop-agent.nix`).** Open:
   - **The window's single-instance name is first come, first served.** `torq-agent-ui` holds
     `org.torqos.AgentWindow` on the person's session bus; another program of the person's that took the name
     first would be the one "raised" (and the window would not open). It is the person's own session bus, so
     only their own programs could; not the agent's (no agent account reaches the session bus, ADR-051 6).
   - **A panel the person already configured gets TorqOS's applets once, at login (fixed 2026-11-15, 6zzt).** The
     panel's `plugins_wings` is replaced whole by a person's own file, so `org.torqos.Agent` (in the default) did not
     reach the owner's laptop. `torq-desktop-defaults`, a user service of the person's own session, adds it (6zzt).
   - **Who you are is the uid's name in /etc/passwd** (torqcli's `me()`, the agent client): an account only an
     NSS module knows (systemd-homed, LDAP) is not found. TorqOS declares every account in its configuration,
     so none is.
   - **Not driven in the VM:** the applet's popup and the window's buttons (the test starts both, checks the
     client, the hand-over of a second window, and `request system agent forget`; its screenshots show no
     applet drawn in the panel of the test's software-rendered COSMIC). The Agent page is not opened in a VM.
   - **The memory is shown as a count**, not its turns: the service says how many; showing them is later.
   - **A Forget is told by the conversation's number** (the status's `conversation`, a counter in a file beside the
     agent's memory that changes at every Forget and says nothing of what was said): an open window or the applet
     resets its view of an older conversation at its next look, but not while its own task runs (it is seen
     after). An agent that names none (older) is told by its memory shrinking, which misses a Forget followed by
     as many turns before the next look. `torq ask` holds no view, so there is nothing for it to reset.
   - **While a proposal waits, the ledger is read whole at each look** (about every few seconds, only while the
     conversation names a proposal not yet final). An incremental read needs a broker change: `log` takes only
     `--brief`, so it would need a range (`--after <seq>`) that also answers the hash of the entry before it
     and the chain's tip, so a reader can check what it adds on to what it already holds. torqcli takes the
     broker's answer as it is today (`verify` is the broker's); no weaker read is offered instead. Applied and
     declined proposals are already not looked up again (`fates_to_look_up`).

6zzn. **The agent's entry points and Decline buttons (ADR-051 4, step 4, built 2026-11-10, `tests/desktop-agent.nix`).** Open:
   - **The key is Super+Shift+A** (the owner): Super+A stays COSMIC's App Library. Super+Shift+A is bound to
     nothing in cosmic-comp 1.11.0's defaults; it is a line added to the `defaults` key (the system's,
     modules/desktop.nix `shortcutDefaults`), where cosmic-comp puts a person's `custom` over it. A later COSMIC
     that takes the same key in its defaults makes the build stop (the line is refused if the key is there already).
   - **A person who already has custom shortcuts** gets Super+Shift+A too: it is in the `defaults` key, which COSMIC
     Settings never writes. Their own binding of that key, if they have one, wins (fixed 2026-11-15, 6zzt).
   - **Not driven in a VM**: each Ask the agent and Decline button (the test checks what they hand over in
     torqcli's units and the window's handoff path end to end through the key and the launcher's program), a crash
     notification's click (the notification daemon's own signal; a test cannot click it, nor fake it from another
     sender), and the launcher plugin through pop-launcher itself (the test runs the plugin's program with
     pop-launcher's words).
   - **A crash's backtrace can hold anything the program had** (arguments, paths, a line of a file): it is
     attached only after the person's click, shown before it is sent, removable, and tainting; with a remote
     model it then leaves the machine, as anything the person asks does (ADR-051 2).
   - **A crash is read back by matches, not by its journal cursor**: `coredumpctl info` takes none. The pid, its
     owner, the systemd-coredump unit and the boot name one entry together: the unit is an instance of a socket-activated
     service, named by that socket's count of connections since boot, so its name is not reused within a boot; the boot id (journald's own field)
     tells two boots apart.
   - **Before cosmic-notifications owns its name**, another program of the person's could take
     `org.freedesktop.Notifications` on their session bus and so receive the crash offers and "click" them:
     only the person's own programs (the agent has no way to their session bus), and a click only fills the
     window's box — the person still reads what is attached and asks.
   - **A plugin of the person's own named `torq-agent`** in `~/.local/share/pop-launcher/plugins` replaces
     TorqOS's (pop-launcher prefers the person's): the same uid, so nothing it could not do already.
   - **Decline is offered only on the person's own agent's proposals.** Someone else's change waiting for the
     person (another person's, a pull) is declined in torqcli (`request system decline <n>`), which asks an
     administrator's password where the broker says so. The buttons are narrower than the broker on purpose: it
     would also let the person decline, without a password, a proposal wholly in their own folder (a pull's, say),
     and an administrator anyone's; those are torqcli's too (the second review of step 5).
   - **A crash notification** is waited for until it is clicked, closed or expires (10 minutes, said to the
     daemon), and given up 30 seconds after that whatever the daemon says: taken down, its slot freed (at most 3
     open at once). The thread reading the daemon's signals for it ends at the daemon's next signal about any
     notification. A daemon that never sends another keeps that one idle thread, holding nothing of the crash.
     **On screen, much less than that** (read in cosmic-notifications 1.11.0, `src/app.rs`, 2026-11-13, not seen
     running): no urgency hint means normal, whose popup the daemon cuts to 5 s by its default setting
     (`max_timeout_normal`); then the notification moves to the daemon's list, which the notifications applet shows, and
     stays there until the 10 minutes are over (the daemon sends no close for that move; that its button works from the list is not seen). The popup's
     layer surface asks for no keyboard (`KeyboardInteractivity::None`), so it cannot take the keyboard from the
     approval dialog. Not known: whether a person's own setting (`max_timeout_normal` unset) keeps it up longer, and
     whether the daemon places a popup over the dialog.
   - **The agent's window is raised only from a crash notification.** Its click carries the compositor's
     activation token (the notification daemon's `ActivationToken` signal), which is set in the window's unit.
     The Ask the agent buttons of the panel applet, the tunnels applet and TorqOS Settings pass none yet (each
     would ask the compositor for one first), and pop-launcher gives its plugins none. Without a token the window
     can open behind the one in front. A window that cannot be started at all is said in a notification or on
     the page; from the launcher it is only in the plugin's log.

6zzo. **torq-mcp, Claude Code as a tool, and the broker's resident rule (ADR-051 5 and 7, step 5, built 2026-11-10,
   `tests/agent-mcp.nix`).** *The resident rule was removed on 2026-11-16 (ADR-055 phase 2; 6zzu): no session of an
   agent's is untainted, so nothing rests on who the resident is, and what follows about that rule, the resident
   account and the model is history. What still holds, and is still checked: the agent's unit files are only what
   TorqOS's module writes, word for word, and delegate nothing (the bridge's sandbox rests on it), and torq-mcp's
   tools.* Open (as written then):
   - **What the resident rule rests on** (amended 2026-11-11: the resident agent's own account, ADR-051 3). A
     session is untainted only from `torq-resident-<person>` — the broker's map's word for the uid — *and* from
     inside `torq-agent@<person>.service`'s own control group (read through the peer's pidfd; a second guard). That the unit delegates nothing is checked in what this configuration writes, an instance or the template (`tests/agent-assertions.nix`), at evaluation. A unit file or drop-in a package brings (`systemd.packages`) cannot be seen there: it is a file inside a built package, which evaluation reads only by building the package first. Since 2026-11-14 those are read in the units as built (`modules/agent-units-check.nix`, a build the system's build depends on through `system.checks`): the directory `/etc/systemd/system` is made from, where the packages' files and the configuration's are together. It refuses a `Delegate…` line in any `torq-agent@` unit file or drop-in directory, in `torq-.service.d` and in `service.d`, and a file there that is not in the store. This found one case the evaluation check missed: a package that brings `torq-agent@<person>.service` itself stays the unit, and NixOS turns this configuration's unit into its `overrides.conf`. `checks.agent-units` (small builds, no VM, run 2026-11-14: fake unit directories and a real configuration's with stand-in programs). Left: `commit check` only evaluates, so such a package is refused at the build, with the check's words in the build's log, not at the check; unit files systemd reads from elsewhere are not in that directory, so not read: `/run/systemd/system` and `/etc/systemd/system.control` (written at run time: `systemctl edit --runtime`, `systemctl set-property`), and root's Nix profile (`/nix/var/nix/profiles/default/lib/systemd/system`). Each takes root on the running machine, which is root acting (6zzk), and `tests/agent-service.nix` reads `Delegate=no` from the running unit.
     **Whose the agent's unit files are (2026-11-14, the same check; `checks.agent-units` run that day).** That check looked only for `Delegate`: a package's drop-in that set `User=`, `ExecStart=`, `LoadCredential=`, `Environment=`, a `Protect…` key or the socket's `SocketUser=` was let by. No list of keys ends, so none is kept. The check is now told the agent's units as the module writes them, each with the one file in the store NixOS makes of it (`systemd.units.<name>.unit`): `torq-agent@<person>.service`, `torq-agent@<person>.socket` and, where a key is named, `torq-agent-key@<person>.service`. In the units as built: each of those is a link to exactly that file (NixOS links the configuration's unit to its own derivation and a package's to the package, so the link's text says whose it is); nothing else is named `torq-agent@…` or `torq-agent-key@…` (the template, another instance, a timer) unless it ends at `/dev/null` (a mask, which can only keep a unit from starting); none of them has a drop-in directory, the templates' included; and `service.d`, `socket.d`, `torq-.service.d`, `torq-agent-.service.d` and the sockets' (which systemd applies to them too) are not there at all. So a package that brings the unit itself (it stays the unit, the configuration's becoming `overrides.conf`), an alias over it (`aliases`), and the configuration's own unit asked for as a drop-in (`overrideStrategy`) are refused as well. The `Delegate` reading stays beside it. The flake's hosts (the dev VM, the image, the installer; the first two with the desktop on too), each given a resident agent and stand-in programs, pass it, and the laptop's own `/etc/systemd/system` (the desktop, no resident agent yet) has none of those directories. Since then (the next paragraph) the configuration's own text is held too, and the list of directories is corrected.
     **What the agent's unit files say, and three more ways round (2026-11-14, later; `checks.agent-units` and `checks.agent-assertions` run that day on the laptop).** Closed since the paragraph above was written:
     - *the configuration's own text.* `systemd.services."torq-agent@<person>".serviceConfig.User = lib.mkForce "root"` in any module changed the one file the check expects, and passed. Now each of the agent's units must say, byte for byte, the text TorqOS's module means: the module's own values put through nixpkgs' own types and unit writer and nothing else (`modules/agent.nix`, `intendedText`). The whole text is compared, not chosen settings, so who it runs as, `ExecStart`, `ExecStartPre`, the credentials, every sandbox line, `Delegate`, the dependencies, the environment and the socket's path, mode and owner are all held, and so is anything not thought of. It is checked twice: an assertion (so `commit check` says it, with the unit and the setting), and the units as built (which also catches `systemd.units.<name>.text` or `.unit` forced directly). A setting added to every service by extending the option's type is seen too. The configuration's own `wantedBy` on one of these units is refused with the rest, since NixOS writes it into the text;
     - *an alias of one of the agent's units* (`systemd.services."torq-agent@<person>".aliases`, or any link in the directory whose target is named as the agent's units are). systemd applies the alias's own drop-in directory to the unit, so an alias was a way round the rule on drop-ins. Refused;
     - *two drop-in directories the list lacked.* The list was taken from systemd.unit(5). Read against the source of the systemd this flake builds (260.5, `src/shared/dropin.c`, `unit_file_find_dirs`), systemd also cuts the name at a dash with the instance kept: `torq-@<person>.service.d` and `torq-@.service.d` apply to `torq-agent@<person>.service` (and `torq-agent-@<person>.service.d`, `torq-agent-@.service.d` to the key's unit; the same for the socket). They are refused now. A dash in the person's name cuts nothing (only the part before the `@` is cut). Read in the source, not tried on a running systemd by placing a file in each;
     - *a refusal that did not say which file.* Each file in a refused drop-in directory is now named with the store path (the package) it comes from, and for `service.d` and the like the log says why TorqOS refuses it and what the package can do instead (a drop-in for its own unit).
     Left:
     - **what every service gets from the rest of the configuration is not the agent's own, so not held**: `systemd.globalEnvironment` (NixOS puts `LOCALE_ARCHIVE` and `TZDIR` there; a name added there reaches the agent's unit as it reaches every root service), the packages on NixOS's default `PATH` for services, and the manager's own defaults (`systemd.settings.Manager`'s `DefaultEnvironment`), which are no unit file. Each is a change to the configuration: a commit a person approves, in the ledger (the agent cannot propose it: `systemd.*` is not in its list unless an administrator put it there);
     - **a package that needs one of those directories is still refused, with no way round**, on purpose: a way round would be a way round the guarantee. A package bringing `service.d/…` (a default for every service) stops the build of any machine with a resident agent. Nothing in the hosts above brings one. A narrower rule (let a `service.d` file by when it sets none of a list of settings) was considered and not built: it would bring back the list of settings that has no end, and reading a drop-in as systemd does (continued lines, sections, a setting emptied and set again) in a build script;
     - **`.wants`, `.requires` and `.upholds` directories are not read, and need not be.** systemd takes from them only the names of the links in them (`src/core/load-dropin.c`, `process_deps`: the name becomes a dependency, the link's target is not loaded). They set nothing in the agent's unit. They can start another unit beside the agent (a unit of its own, with its own settings, that whoever put it there could as well add to any target), start the agent before its socket would, or with `.requires` keep it from starting when the other unit fails, which is no more than a mask does;
     - **only this directory.** What root writes on the running machine (`/run/systemd/system`, `/run/systemd/transient`, `/etc/systemd/system.control`, the generators' directories under `/run/systemd`, root's Nix profile) is root's own doing and out of this check's reach, as above (6zzk);
     - **the resident and agent accounts' user units are not read** (`/etc/systemd/user`): neither account has a user manager (asserted), so nothing runs them.
     The resident account owns the unit's state directory (its memory and its programs' home) and its
     credential (the model's key); the agent account — under `torq agent run`, as itself through `su`, or an
     administrator's `sudo -u` — can write neither, read neither, nor signal, trace or reach the service's
     processes through /proc beyond what every account sees of every process (another uid's: `tests/agent-service.nix`).
     What every account sees stays seen, as no `hidepid` is set: each of the resident's processes' `cmdline` and
     `status` (its program, its flags, its state), never a task's text, which goes on standard input (the second
     review of step 5). That closes what this said before:
     that an agent-uid process outside the sandbox could reach the harness's `/proc/<pid>/root` (Yama's
     `ptrace_scope` 1 does not hide it from the same uid — only another uid or the sandbox's process namespace
     does), write the state directory, and read the credential. Still resting on: the unit delegates nothing
     and the resident account has no user manager (asserted, `checks.agent-assertions`; a package's unit files, `checks.agent-units`); no account but root's
     can become `torq-resident-<person>` (no password, no login shell, no home, no sudo rule names it); and the
     resident's programs read nothing the agent or a person can write (its home is its own; /etc and the store
     are root's; the model is judged as below). Root can be the resident; that is root acting (6zzk).
   - **A model any account here could stand in for taints the resident agent** (fixed from step 5's review,
     2026-11-10). This said, wrongly, that a TCP model could be stood in for only while its server was down:
     any account may listen on another of the machine's addresses (`[::1]` beside a server on `127.0.0.1`), and
     curl tries that first, so an impostor answers while the real server runs. Now the broker judges the model
     from broker.json's `model` (agent.json's endpoint, the module's) at each resident session's start: `https`
     is believed; `unix:` only if every directory above the socket is root's and writable by no one else (its
     own directory may be its service's, never a person's or an agent's: llama-server's default is); anything
     else — plain `http`, which is only ever to this machine — taints the session from its start
     (`local-tcp-model`, `model-socket-open`, `model-unknown`), and the harness takes that taint before the
     model is asked (its answer headed, not remembered). `tests/agent-mcp.nix` (a resident proposal with
     `http://127.0.0.1:…` tainted and not applied; with a root-held socket, applied), broker units. Left: a
     person who wants their local Ollama trusted gives it a unix socket in a root-owned directory; an `https`
     endpoint on this machine is believed (TLS: only who holds its key answers — if that key is readable by an
     agent or a person, it is not).
   - **The resident agent's own account** (2026-11-11). `torq-resident-<person>`: the person sees one agent, and
     the broker counts both accounts as it (one cap of sessions an hour, waiting proposals and refusals; one
     `data.agent`). So a coding tool run as the agent account can still use up the shared session budget for an
     hour (6zq), keeping the resident from starting — refused, never less careful. A machine that ran step 5
     before this keeps the state directory's contents (systemd gives it to the resident account at the unit's
     next start); step 5 was never released, and `torq ask --forget` erases the memory. People's names are now
     at most 17 characters (the module refuses longer, saying so).
   - **A kernel before 6.5** has no SO_PEERPIDFD: every agent session is tainted and trust applies nothing.
   - **`torq doctor` and `torq agent propose` no longer get session trust**: they run through `torq agent run`,
     so their proposals are tainted from the start (the guide says so). `torq ask` is the untainted path.
   - **The model's key is the resident service's credential** (fixed from step 5's review; its owner the resident
     account since 2026-11-11): `apiKeyFile` is a file only root reads (the module refuses the store, the config
     repo, an agent's or a person's home, /tmp), given to `torq-agent@<person>.service` by LoadCredential, so
     the resident account alone reads it — not the agent account in or out of its sandbox (`tests/agent-service.nix`,
     su and sudo -u included); `torq agent run` hides `/run/credentials` besides. So `torq doctor` and `torq agent
     propose` cannot use a keyed model: they say so and send the person to `torq ask`.
   - **A missing model key is said after the failure, not before the start** (2026-11-14; the VM subtest is
     written and has not run). When nothing is at `apiKeyFile`, systemd refuses the agent's unit before any of
     its commands runs: it loads the credential for every command of the unit, `ExecCondition` and
     `ExecStartPre` included (tried on systemd 260.5 with a transient unit), so no check inside the unit can
     speak first. The unit still does not start. A unit of its own, `torq-agent-key@<person>.service`, started
     by the agent unit's failure (`OnFailure`), then looks only at whether anything is at the path and writes
     TorqOS's line ("the model's key, <path>, is missing …") as a journal entry about the agent's unit, so
     `journalctl -u torq-agent@<person>.service` and `systemctl status` show it. It is root's, as the check at
     the start is, with one capability (`CAP_DAC_READ_SEARCH`), a read-only system and no credential; it never
     opens the key. Left: systemd's own lines ("Failed to set up credentials") come first, and each failed
     start says the line again. A key file that is there and cannot be loaded for another reason (larger than systemd
     takes) gets only systemd's words.
   - **The socket outlives failed starts (2026-11-14, later; the VM subtest is written and has not run).**
     Reasoned from the units and systemd 260.5's source (`src/core/socket.c`), not seen on a machine: with the
     key missing, the question that asked for the start stayed waiting on the socket when the service failed;
     systemd, listening again, started the service for it again at once, and at the sixth start in 10 s
     (systemd's limit on a unit's starts) stopped the socket for good ("service-start-limit-hit", the socket's
     file removed). One `torq ask` was enough. With the key back, the agent still did not answer until an
     administrator restarted `torq-agent@<person>.socket`. Now the socket has `FlushPending=yes` (what waits is
     turned away each time the service ends, so one question is one start) and the unit has
     `StartLimitIntervalSec=0` (no limit of starts that would stop the socket; nothing restarts the unit by
     itself, only a connection of its own person's starts it). The key put back, the next `torq ask` is
     answered and nothing is restarted by hand. Left: a question that arrives in the instant the service ends
     (stopped, or crashed) is turned away and must be asked again; a person who connects more than 15 times in
     2 s is slowed by systemd (the socket's poll limit), and its trigger limit (20 in 2 s) stays behind that
     and would still stop the socket; one failed start is now one line in the journal for each question, with
     no limit over time but those two.
   - **A person who is no administrator is told the key is missing, by root's word (2026-11-14; torqcli's units
     ran, the VM subtests are written and have not run).** `torq ask` and the applet said only that the agent
     did not answer, and named a journal that person cannot read. Now `torq-agent-key@<person>.service`, after
     its journal line, leaves an empty file `/run/torq/agent-key-missing/<person>` (root's, 0644, in a
     directory root's alone to write, made by tmpfiles; it is the one place that unit may write). torqcli's
     client (`cli/src/agent/client.rs`, which `torq ask`, the applet and the window share), when the agent is
     silent, gone or broken, looks whether that file is there and then says "your agent cannot start: the
     model's key is missing (it was when your agent last tried to start, N minutes ago); an administrator must
     install it", with the journal's command. Nothing is widened: the file holds nothing (not the key, not its
     path), the client reads only whose it is and its age, the key's directory stays root's, and the unit still
     never opens the key. Considered:
     - *a planted or linked word*: believed only as a plain file of root's in a directory of root's that no
       group or other can write, the path itself looked at (a link is not followed). Someone who could forge
       one is root. The worst a wrong word does is a wrong sentence: nothing is started, read or allowed by it;
     - *a word that outlives the key's return*: taken away by the agent unit's own first command at its next
       start (it runs only once systemd has loaded the key), before the key is judged, so a key that is there
       and wrong is never called missing; and by the explaining unit when it finds the key there. The client
       never says it against an agent that answers (what the service itself says is passed on as it is). What
       is left: the key put back and no start tried since leaves the word until the next question (which is
       itself a start, now that the socket outlives failed starts, above), which is why the sentence says
       when it was so, not that it is so now. A removal that fails at the start now stops the start, with a
       line in the journal that names the word and how to take it away (2026-11-14, later; the script tried by
       hand, the VM subtest written and not run): an agent that started has no word left, so none is said
       against an agent that later goes silent for another reason. Until an administrator takes the word
       away, the person is still told "the key is missing" for an agent that in truth was stopped by the
       word; the journal the sentence names has the true line. It is root's file in root's directory in
       /run, so this happens only where something else is wrong (a directory at that name, /run read-only).
       /run is emptied at each boot;
     - *what a person learns*: that the key was missing, for themselves or another person. Not a secret: the
       key's path is in the configuration everyone here can read, and the key is the machine's, not a person's.
     Also left: the client waits up to a second for the word after a failure (the explaining unit starts only
     once the agent's has failed), so the first failed ask may still say only "did not answer"; a key that is
     there and not root's alone is still said only in the journal; the applet's line ("Cannot start: the
     model's key is missing…") comes from the same client and has not been seen on a desktop, and `settings/`
     was not compiled for this change.
   - **A session is cited only by its own kind of caller** (fixed from step 5's review): a program of the agent's
     citing the resident agent's session id (the ledger shows it) is refused, so its proposal is never put in
     that session's record and told to the resident agent as its own; the resident agent cites only sessions
     it started (`tests/sessions.rs`, `tests/agent-proposals.nix`).
   - **`torq-mcp --link` runs in the launcher's sandbox** (fixed from step 5's review), with the services' memory
     and the credentials hidden. Its own checks (a link, not a directory) and its writes are separate steps: a
     Claude Code already running as the same agent can swap `~/.claude` for a link in between, which leads the
     write only where that agent can write in that sandbox — nothing the agent could not change itself.
   - **The doctor's and torq-mcp's calls to the broker about their session end within 30 s**
     (`machine::SESSION_TIMEOUT`, fixed from step 5's review); one that does not is a failed report.
   - **The applet's window list of proposals marks taint, not its kind**: the Proposals page, the conversation's
     taint line and torqcli's apply prompt say it plainly (`app::taint_line`: not the resident agent; a model
     another program could stand in for; what it read); the window's short proposal rows say only "(tainted)".
   - **torq-mcp answers one request at a time**: a `propose_change` (up to 30 minutes, torqcli's evaluation)
     holds a `ping` behind it; `notifications/cancelled` is ignored; no resources, prompts or pagination; the
     MCP versions 2024-11-05 to 2025-06-18. Only the doctor's tools (`show_configuration` is the only part of
     torqcli's `show` tree it has; the operational `show` commands are phase 2's); no screen tools (step 6).
   - **The link rewrites `~/.claude.json`** when its `torqos` entry is not as it should be: as pretty-printed
     JSON, its keys in sorted order (serde_json's), everything else kept. A Claude Code already running as the
     same agent and writing the file at that moment could lose its write. The `torqos` entry is put back at
     every start, so removing it does not stick (it is advice; the limits are the broker's).
   - **Only a stand-in Claude Code is tested.** The VM test's `claude` is a scripted MCP client: whether the real
     Claude Code takes a user-scope server from `~/.claude.json` and a symlinked skill directory as it does, its
     sign-in in the agent's home and a subscription's login there, are not checked in a VM (unfree and large);
     nor is the Agent page's new section drawn (not opened in a VM).
   - **The service's home moved**: session records the harness kept under `/var/lib/torq-agent-<person>` before
     stay there, unused; new ones go under `/var/lib/torq-agent-memory/<person>/home`.
   - **Not in this step**: "Start Claude Code" from the agent's window (a folder to choose and a terminal to
     open), Codex and opencode, removing the link when the tool is no longer chosen.

6zzs. **An agent's use of a secret waits for its person, who answers at a terminal or in the panel's dialog; the
  dialog has not run on a desktop (ADR-051 and ADR-052 4, both amended 2026-11-13; the VM subtests passed in the full check of 2026-11-14).**
  *Since 2026-11-16 (6zzu; ADR-052's amendment of that day) every use of an agent's asks unless the secret's rule
  says `without-asking` or a grant of that one secret covers it: where this item speaks of a clean session or
  the resident agent, there is none any more.*
  `torq-agent` in a person's rules is their own agent, and a system rule names each agent's account. A use that
  asks (every use of an agent's, unless the rule says `without-asking` or a grant covers it) waits for up to two minutes for the
  person the agent serves. They answer with `request system secret approve <n>` or `deny <n> [session]`
  (`show system secrets waiting`), or in the popup of TorqOS's panel applet. No request and no connection waits
  at the broker: the use is given a number, and the secrets daemon asks the broker about it again once a second.
  A grant (`request system secret allow <name> for <minutes>`; their password) or the rule's `without-asking`
  lets uses through unasked (`broker/src/ask.rs`,
  `broker/src/session.rs`; `broker/tests/secrets.rs`). What is not there, and what a person should know:
   - **the dialog has been type-checked and nothing more.** It has not been drawn or pressed on any machine, and
     no test clicks in the panel. What decides its content, what its buttons send, which note is shown and when
     a press is taken is tested in torqcli (`app::approval_tests`); the applet's own wiring is not: that the
     rows are laid out as given and do not move, that a button is drawn dead while `torq::app` says no press
     is taken, that the popup shows the dialog or the note before anything else, that the notification is
     taken down. `tests/desktop.nix` (passed in the full check of 2026-11-14) goes as far as the applet seeing a waiting use and
     raising its notification, and then sends the dialog's own request itself;
   - **a popup the applet opens by itself is untried.** A clicked notification opens the popup with no press on
     the panel, so it is opened without taking the pointer, and is closed with the panel's button. Whether
     COSMIC shows it, and where, has not been seen. If it does not, the panel's mark has the warning badge
     while a use waits, and a press on it opens the same dialog;
   - **"Allow for…" offers the one kind of grant there is**: this one secret, for 60 or 480 minutes, in the
     destructive style, with what it gives up said under it (since 2026-11-16);
   - **"Allow for…" replaces a grant of that secret the person already gave.** The broker gives no second grant of a
     secret while one holds, so the dialog says that one holds and, on the press, asks the password and sends the grant
     with `--replace`, which ends the old one in the same step that makes the new one (changed 2026-11-14: it first
     ended the old one, and a cancelled password left the person with neither). If the new one is refused or the
     password cancelled, the old one stands and the note says so. Which grant holds is
     as the applet last asked (every 2 seconds while a use is shown); one given or ended since at a terminal
     is found at the broker, and the note says what was and was not done;
   - **the password for "Allow for…" is asked while the use's two minutes run.** If they are over when the
     grant is given, the grant holds and the agent's next use goes through unasked. The dialog says so as a
     failure (the grant given, this use not approved by it), which stays until its OK is pressed;
   - **a waiting use is seen up to 10 seconds late**, the applet's beat, and its end up to 2 seconds late. Each
     beat is one request to the broker, so one broker process, for every logged-in person who has an agent:
     six a minute while nothing waits, and two requests every 2 seconds while a use is shown (what waits, and
     the grants in force). What that costs (the processor, and the lines systemd writes for each
     request's unit) has not been measured. A look that fails is said once, in a notification and in the popup;
   - **no notification says that a use ran out of time.** The note of how a use ended is shown the next time
     the popup is open. One that is no failure is gone once the popup closes, and gives way after four seconds
     to another use that waits behind it; a failure stays until its OK. The notification of a use is taken
     down when the applet next finds that use is no longer the one in front, so up to about 3 seconds after.
     A notification the daemon never reports closed keeps one idle thread of the applet's, as its other
     notifications do;
   - **no button takes a press for one second after what the popup draws changed** (another use coming or
     going, the choices of "Allow for…" opening, a note read). A person who is quick waits that second, and
     with uses coming and going one after another, each change makes them wait it again. The second is
     counted from when the applet learned of the change, not from when the screen drew it;
   - **the agent's words are drawn in lines of 30 columns**, a character outside ASCII counted as two. A font
     wider than that reckoning would have a line cut at the box's edge (it is never wrapped). Each line begins
     with a left-to-right mark so that its visible mark leads even before Hebrew or Arabic letters: that
     cosmic-text lays such a line out from the left is read from its source (it takes a line's direction from
     its first strong character), not seen drawn;
   - **the Secrets page lists the grants as they stood when it last read them**: after each thing done on it,
     not by the clock. A grant that has since ended stays listed until then. Another person's grant is shown
     under the secret it covers, with no button. A grant of a secret whose name is a word of the command
     (`all`, `agent`, `https`, `ssh`) cannot be ended by name: its button ends everything the person allowed,
     and says so. The page has not been opened on a desktop (6zzr);
   - **`request system secret allow revoke <name>` with no `user` is the system's secret**, as every command of
     a secret reads a name (changed 2026-11-13: it used to end the person's own of that name too). Where the
     system has no secret of that name and the person has one, torqcli refuses and says the line with
     `user <you>`; where both exist, it ends the system's grant and says nothing of the other;
   - **that the applet's lines reach the journal is seen only in part.** `tests/desktop.nix` looks in the
     journal for a line the applet writes to its standard error. On the laptop, cosmic-panel writes what
     another applet prints to the journal under that applet's name, and its source does the same for every
     applet; no line of `torq-applet`'s own has been seen there (it had printed none);
   - every program run as `torq-agent-<person>` (a coding tool, `torq agent run`) has each of its uses asked,
     unless a grant of that one secret or the rule's `without-asking` covers it;
   - the limit of three waiting uses is one agent's, whatever programs of it ask ("3 uses are waiting for you
     already");
   - a denial "for the rest of the session" (`deny <n> session`, or the dialog's second Deny) ends with the
     session: the agent can start a new one, which may ask about that secret again. What bounds the asking is
     the hour, not the session: a person is asked about one agent's uses at most 30 times in an hour of the
     clock (10 of them for uses that name no session), so up to 60 either side of an hour's turn. While such a
     denial holds, a grant given after it does not let that session's uses through either: the no was said for
     that session;
   - an SSH login that waits for its person waits inside the login: a server that gives a login less than two
     minutes (OpenSSH's `LoginGraceTime` is 120 s by default) may hang up first, and the use, if then approved, is
     on the record as approved though nothing came of it. So is any approved use whose program went away
     before the daemon asked again;
   - at most 24 uses wait at the daemon at once (three each for eight agents); one more is turned away, and its
     ask at the broker runs out unanswerable in effect: a yes to it lets nothing through;
   - where an answer was given (`dialog`, `terminal`) is the word of the program that sent it, run as the person;
     the broker does not check it. Who answered is the kernel's word;
   - the agent's own words for a use reach the person only for HTTPS (`X-Torq-Reason`), not for SSH;
   - "this session", for a grant, is every session of the person's agent already running when it was given (a
     terminal names no one session, and neither does the dialog's offer); the broker knows no end of a session
     but the eight hours a grant may last.
  `tests/secrets.nix` states the waiting, the answers, the time-out, four uses waiting at once beside a
  person's own, a grant given at a terminal, used under, and ended by whose secret it is, and (since
  2026-11-16) a rule stored in a word from before asking each time, the commands that went refused, and
  `without-asking` set with the person's password and then used under; `tests/desktop.nix` the applet seeing a
  use. Their edits of 2026-11-13 passed in the full check of 2026-11-14; those of 2026-11-16 are in
  `docs/HARNESS-AS-A-SYSTEM.md`. Not in either: "Allow for…" replacing a grant (torqcli's units have what it
  sends, against a stand-in broker).

6zzt. **TorqOS's defaults reach a person who already has their own shortcuts or panel (2026-11-15; the VM test
  `tests/desktop-defaults.nix` is written, not yet run).** COSMIC reads a person's own `~/.config/cosmic/<component>/v1/<key>`
  instead of the system's, whole (cosmic-config `Config::get`), so a default added after a person first changed a
  shortcut or the panel never reached them (the owner's laptop: Super+Shift+A did nothing, the agent's applet was
  missing). Shortcuts: TorqOS's key is in the `defaults` key, which cosmic-comp merges under the person's `custom`
  and COSMIC Settings never writes. The panel has no such layer: `torq-desktop-defaults` (`cli/src/cosmic_defaults.rs`),
  run by the person's own session at login, adds each `org.torqos.*` applet of the default list to their own
  `plugins_wings` once, beside its neighbour in the default, and remembers it in
  `~/.local/state/torq/desktop-defaults`, so an applet they take out stays out. Nothing privileged writes in a home.
  What remains:
   - **Only these two keys.** Other defaults TorqOS ships through `share/cosmic` have the same weakness: none are known
     beyond the panel's `plugins_wings` and the shortcuts, because the package carries nothing else of COSMIC's
     configuration (`settings/package.nix` copies the panel's default schema whole: the panel's other keys, and the
     dock's, are COSMIC's own and are not touched). A new TorqOS default in another key needs its own handling.
   - **Only applets named `org.torqos.*`.** An applet of someone else that TorqOS adds to the default is not offered.
   - **The memory is in the home's state, not the configuration.** A machine rebuilt from the person's repository has
     their saved `plugins_wings` (desktop sync) but no memory: an applet they had removed is offered once more.
   - **A file it does not understand** (not the shape COSMIC writes, a link, over 64 KiB, or one changing while it is
     read) is left as it was and the journal says so (`journalctl --user -u torq-desktop-defaults`); it is tried again at
     the next login. A person whose panel file holds `None` gets nothing. No window says anything: the applet appears.
   - **The file is rewritten in COSMIC's own style** (`ron` pretty print): comments in a hand-edited file would be lost.
   - **The panel takes the change at once** (cosmic-panel watches its configuration and restarts applets when
     `plugins_wings` changes: `cosmic-panel-bin/src/space_container/space_container.rs`), in the running session; cosmic-comp
     likewise watches the shortcut keys. Not seen on a desktop; the VM test is to show it.

6zzv. **An agent's proposal is checked by the broker's checker (ADR-056, built 2026-11-16 on `work/harness-p2`;
  what was run is in `docs/HARNESS-AS-A-SYSTEM.md`).** Before it, no agent could propose anything on a real
  machine: torqcli's commit as the agent ran `nix eval`, and the Nix daemon refuses an agent's account (seen on
  the owner's laptop with the real Claude Code). No test saw it because no VM evaluated a real configuration
  (6zn). Now the agent's torqcli evaluates nothing; the broker has the change evaluated as the locked account
  `torq-check`, in a unit of its own, on the git tree its vetting made, and records the proposal as valid,
  refuses it as not valid, or records it as not checked and says so to the agent and the person.
  `tests/agent-check.nix` evaluates a real configuration in a VM, offline. What remains:
   - **A person who is not an administrator cannot commit on a real machine.** Their own torqcli evaluates
     their change, and the daemon admits only root, the administrators and `torq-check`: "cannot open
     connection to remote store". The VM test records it (`nix store info` as a non-administrator fails). Not
     changed here: it needs its own decision (their commit checked by the broker's checker too, or the people
     the configuration declares admitted to the daemon). **Resolved by ADR-069 (v0.5.2):** a commit is evaluated
     once, by the broker, as root, so such a person commits their own settings; `tests/agent-check.nix` (e), where
     bob, refused at the daemon, commits his own packages (2026-12-23, PR #39). Still theirs to run as themselves,
     and so refused: `commit check` and `commit at`, which evaluate in their own torqcli (`commit check`: (e) too).
     What they are told says so since 2026-12-23 (it said "ask an administrator to commit it", no longer needed): that
     `commit` checks it for them. Open: those two checked by the broker too (a check that ledgers nothing, bounded
     as `torq-check`'s, ADR-056), its own decision.
   - **`torq-check` may talk to the Nix daemon.** Allowed, not trusted; what that gives, what bounds it and
     what does not is ADR-056 5 and item 6zzw.
   - **A `path:` source under a home** (a development machine) is hidden from the checker (`ProtectHome`): the
     evaluation works while the store holds that source under the lock's hash, and otherwise every proposal
     there is "not checked". Not seen on such a machine.
   - **The checker's errors are kept nowhere.** A proposal "not checked" says why in the broker's words (no
     checker, not started, not in time, no answer, or "the check could not be made on this machine right
     now": the change and the configuration as it is both failed), not Nix's: to see Nix's, an administrator
     runs `torq --check-tree <tree>` themselves (the tree is in the proposal's entry).
   - **What tells a failure that is not the configuration's is Nix's words** (`cli/src/nixerr.rs` `outside`):
     Nix exits 1 for a daemon it cannot reach or a full disk as for a wrong configuration. The checker reads
     only how Nix's last error begins or how the system's own words end it, in English (the unit sets
     `LANG=C.UTF-8`); a Nix that words these otherwise is not recognised, and then the broker's second
     evaluation (the configuration as it is, every time: nothing is kept between checks) is what keeps a
     change from being refused for it. A change whose own error happens to end in those words ("… No space
     left on device") would be recorded "not checked" instead of refused: it then fails when applied.
   - **One check at a time for the whole machine**: see 6zzw.
   - **A proposal applied on a moved configuration (ADR-053) was checked on the one it was prepared on.**
   - **Each check leaves a copy of the config repo and the system's derivations in the store**, as a person's
     commit does, until a garbage collection.
   - **An agent's `request system update`** still runs `nix flake update` as the agent and says Nix's own
     error (it is not one of torq-mcp's tools, and an update is not an agent's to propose).
   - **torqcli's own word for a name that is no package** (`set … packages nosuch`: "is not a package in
     this machine's nixpkgs (`show packages <word>` searches them)") is the same for an agent; its search
     answers by name only (the names torqcli has, no descriptions).
   - **The other agent VM tests still use stub repos** (an empty `flake.nix`): the real checker runs there on
     every agent's proposal and finds the stub not valid changed and as it is, so each is recorded "not
     checked" ("the check could not be made on this machine right now"), which each of them now asserts
     once: `agent`, `agent-run`, `agents-per-person`, `socket`, `agent-proposals`, `agent-mcp`,
     `agent-service`.
   - **Where the store has less free room than `min-free`** (1 GiB by default) Nix collects garbage before it
     adds anything, a check's copy of the config repo included. Measured in a test VM (2026-11-16): the
     same evaluation of a stub repo took 40 seconds with TorqOS's settings, 0.4 with `min-free = 0`, and
     37.5 with only `fsync-store-paths` off, so it is the collection, not the syncing. A test VM has under
     half a gigabyte to write its store in (a tmpfs over the host's store), so it is always below
     `min-free` and no collection can get it above: every check there collects again, and the client (30
     seconds in these tests) gave up first. The first round set `min-free = 0` in three of the agent tests
     and missed four that also have an agent propose (`agent`, `agent-run`, `agents-per-person`, `socket`):
     the full check of c866781 failed in those four; all seven set it now. **On a real machine** this is
     Nix doing what `min-free` asks: one collection when the store first drops under 1 GiB free, which
     frees up to `max-free` (5 GiB) and is then not repeated; a check that meets it is slow once and, past
     320 seconds, ends as "not checked". Only a machine whose store cannot be brought above 1 GiB free at
     all would collect at every check, and at every person's commit and every other use of Nix too. Note
     that the collection is started by the checker's copy, as it would be by any allowed account's.
   - **In a VM the evaluation is slow**: 78 seconds for the first check in `tests/agent-check.nix` (29 of
     CPU; the store is read over 9p), against about 16 on the check host. With `fsync-store-paths` on, as
     TorqOS sets it, it took 4 minutes 10 there, near the unit's 300 seconds, so the test turns it off for
     its VM. On a slow disk a real machine's first check after an update could come near the limit too: it
     would be recorded "not checked", not refused.
   - **Not seen on the laptop** with the real Claude Code, where the fault was found.

6zzw. **What the check of an agent's proposal does not bound (ADR-056 5, corrected 2026-11-16 after an
  independent review; nothing here changed behaviour).**
   - **An owner who widens `torq.agent.mayPropose.settings` widens what is evaluated unseen.** The checker
     evaluates an agent's change before any person has read it. With the default list (a person's packages
     only, names from the machine's own nixpkgs, which `modules/packages.nix` restricts) the agent's data
     names no derivation of its choosing. That is the list's doing, not a property of data: a setting whose
     type is a package takes a name and resolves it anywhere in nixpkgs (`modules/nixos-settings.nix`
     `package`, `attrByPath` at any depth), so a listed setting of that type lets the agent name any nixpkgs
     attribute to be evaluated; a listed subtree whose values become a script (`systemd.services`) puts the
     agent's text into a derivation written to the store. Import-from-derivation stays on (TorqOS's own
     `modules/host.nix` reads tzdata while it evaluates), so an evaluation that reads a derivation's output
     has the daemon build it, and **a build the daemon starts is outside the checker's unit**: not its 300
     seconds, not its 3 GB, not its lack of network. Not reachable with the default list. Not tested with a
     widened one.
   - **One agent can keep the single checker busy.** There is one checker for the machine, and a proposal
     waits 30 seconds for its turn before it is told "another proposal is being checked: try again shortly".
     An agent whose changes are slow to evaluate holds it for up to 300 seconds a run (two runs for a change
     found not valid), for as many proposals as it may have waiting (20) and refusals it may collect in an
     hour (30): meanwhile another person's agent is told to try again. Nothing is ledgered against the one
     that waited. No fairness between agents is built.
   - **A grant from before 2026-11-16 ends without a word in the ledger.** A ledger that holds an old
     `all-secrets` grant, or a session's grant from before phase 2 (ADR-055), reads it as nothing (it covers
     no secret now): it stops counting at once, and no `trust_expired` entry is written for it, so the ledger
     shows such a grant given and never ended. Someone who types the old `request system secret allow all
     for <minutes>` is told that allowing every secret at once is gone, and to name the secret.

6zzx. **The model proxy and the agents' closed network: what they do not do (ADR-057, 2026-11-16).**
   - **The record is not tamper-evident.** It is not in the broker's ledger (it is far too large), nothing
     chains its lines, and root and the proxy's own account (`torq-model-proxy`) can change or remove any of
     it. A person can only read theirs. What it proves is what happened if no one with root altered it.
   - **What shows the record** (`show system agent activity`, TorqOS Settings' Agent Activity; 2026-11-17)
     **ties a site to a day, not to a conversation**: a site's line in the record names no session, and the
     time would mislead where two conversations run at once. Times are shown in UTC, as kept, not in the
     machine's own zone. The page in Settings lists the newest 14 days and draws the first 256 KiB of a
     conversation; the command shows all of it. Neither has been seen on a real desktop or with the real
     Claude Code's record (only the VM test's stand-in model's, and unit tests' fixtures).
   - **Whether a first sign-in completes inside the fence is not known.** `platform.claude.com`, where the
     sign-in is exchanged and renewed, was always allowed (since 2026-12-20 only to projects' VMs with Claude Code as
     a harness, or where the owner lists it: audit L2). Claude Code 2.1.316 also names addresses at
     `api.anthropic.com` that it asks after signing in, and a direct connection there is refused. A Claude
     Code already signed in answers with them refused (measured, 2026-11-16); signing in from nothing could
     not be tried without the owner's own account. If it fails, the way through today is to list
     `api.anthropic.com` for the sign-in (`set torq agent network hosts api.anthropic.com`) and take it
     off again, which for that time opens a way to the model past the record.
   - **Claude Code's claude.ai connectors are off for the agents** unless the owner lists both
     `api.anthropic.com` (where Claude Code learns which connectors the account has) and
     `mcp-proxy.anthropic.com` (where it uses them). Listing the first also lets any program run as an
     agent ask the model directly, unrecorded. There is no setting that allows the connectors alone.
   - **The proxy passes any credential through**, as the terms require of a sign-in. So a program run as an
     agent can ask the model's service with a key that is not the person's (one it was given in a web page,
     say), for any of the service's addresses, a file upload included. Each such request is a line of the
     record (what, when, how many bytes; for a request for messages, what was asked), but the record does
     not say whose key it was.
   - **The model's service reaching the network for an agent is refused where the proxy can read the request**
     (ADR-059, amended 2026-11-18): while the web is closed, a request for messages that names MCP servers, turns on
     the MCP connector or carries the service's own tools is refused, whatever its credential. A request with its own
     credential whose body the proxy cannot read (compressed, longer than 16 MiB, or the record's budget spent) is
     passed unread, as before, so such a request can still have the service reach any host; one that would get the
     person's key is refused. Anything else the service does for any key at its other addresses (files, batches'
     results, its admin API with an admin key of the agent's own) is outside this check.
   - **What goes to an allowed site is not seen.** The record has the site's name and the time. An agent
     can send anything it can read to a listed site, and to any site where the web is on.
   - **A name is judged, then the address it turns out to be.** A listed name that an attacker's DNS points
     at a private address is reached (the owner listed it); under the web setting a private address is
     refused. An address in numbers is allowed under the web setting if it is a public one.
   - **An agent cannot reach a server it started itself on this machine** (a development server it then
     wants to test): every loopback port but the proxy's and the secrets daemon's is closed to it, since
     the packet filter cannot tell whose program listens there. Nothing reaches a program an agent leaves
     listening either. Not built: a way to allow an agent its own.
   - **Only HTTPS on port 443, and only through a program that honours `HTTPS_PROXY`.** git over SSH, plain
     HTTP and anything that connects by itself do not work as an agent, the web on or off.
   - **The name services are closed where an agent runs, not for the bare account.** nscd and
     systemd-resolved's own sockets are hidden inside the agent's service and under `torq agent run`, the
     only two ways anything is started as an agent; the system bus refuses the account itself. A process of
     an agent's started some other way (root running `su` to it) could still have nscd look a name up.
     Other services of the machine that fetch for whoever asks are not surveyed.
   - **An owner who lets the agents propose networking settings lets them propose the fence's end.** With
     `networking` in `torq.agent.mayPropose.settings`, an agent could propose a packet filter that empties
     every table (`networking.nftables.flushRuleset`; the assertion refuses that one) or one that changes
     the rules another way. A person would have to approve it. Not reachable with the default list.
   - **The fence stopped ends what runs as an agent; the fence is judged by its table** (fixed 2026-11-17).
     `torq agent run` puts its program in a scope of its own in `torq-agents.slice`, which the fence's unit
     binds: an administrator stopping the fence, or a reload of it that fails (which now stops it), ends
     every such program as it stops the agents' services. Before anything starts as an agent, the agent's
     service and `torq agent run` check the table itself (`torq-agent-fence-check`): loaded, its rule naming
     the account, its chain refusing. What is not checked: a table changed by hand while an agent runs (a
     rule added to it, the chain emptied after the check): root can do that, and is not fenced.
   - **Fixed from the security reader's review (2026-11-17)** (ADR-057, amended): polkit refuses every
     agent account everything, and `torq agent run` runs outside the person's login session (an agent could
     turn on lingering for itself, power off, use NetworkManager); no agent account lingers; the proxy reads
     nothing from a caller that is not an agent, gives a request's head 30 seconds, and bounds connections
     (128 an agent, 2048 in all); the record's parts go on past 999 in a day, in order; `torq agent run`
     allows the socket families the agent's service allows (unix, IPv4, IPv6, netlink), and neither allows
     io_uring (its own operation makes a socket of any family past both filters; found in the controller's
     review of the fix round); under the web
     setting the machine's own addresses and networks, NAT64, 6to4 and IPv4-compatible forms, 198.18/15,
     fec0::/10 and 240/4 are refused; the `web` setting says the model can be reached by its address past the
     record, and the model's refusal does not tell the agent how it would be opened.
   - **With the web on, a program run as an agent can reach the model's service by its address**, past the
     record: the proxy refuses the model's name, not every address it has (said in the `web` setting).
   - **An agent can flood its own record to push older lines out.** The bound is the person's (256 MiB):
     an agent that makes many requests (refused sites cost one line each) has the oldest files removed, each
     removal a line of its own. What it did before is then gone from the record, though the record says that
     files were removed and when.
   - **A caller is named by one question of the kernel** (fixed 2026-11-17, the security reader's second round):
     the proxy and the broker ask the kernel's socket diagnostics (`NETLINK_SOCK_DIAG`) for the one socket with
     exactly a connection's two ends, at a constant cost (`torq_wire::peer`). Before, each connection read the
     whole table of TCP connections, up to three times, on the proxy's one thread: an account that opened many
     connections stalled every caller; and the lookup went by the ports, so someone on 127.0.0.2 with an agent's
     client port made that agent's request no one's. Neither is so now.
   - **Other services that act for whoever asks are not all surveyed.** Checked: the name services (closed,
     above), polkit (refuses the agents), avahi (its bus name refused to the agents and its socket hidden where
     they run, since 2026-11-17; a desktop turns it on), the abstract unix sockets (closed since 2026-11-17: below).
     Not checked: CUPS (cupsd can be asked to add a printer at a host the caller names, and then connects there),
     the Flatpak system helper, geoclue2 on COSMIC (it asks a location service on the network for whoever the
     bus lets ask), NetworkManager's methods that only read (an agent is refused everything at polkit, but what
     NetworkManager answers without asking polkit, the networks around, is not listed). Each, where it runs, may
     make a connection for an agent past the fence, or tell it something of the network around.
   - **Abstract unix sockets and signals are closed by Landlock** (2026-11-17, the security reader's second
     round). An agent shares the machine's network namespace, and every unix socket with an abstract name
     (Xwayland's `@/tmp/.X11-unix/X0` on a desktop) was in its reach. Now everything run as an agent, in its
     service and under `torq agent run`, starts through `torq-agent-scope`, which asks the kernel for Landlock's
     scopes: it reaches only abstract sockets that it or what it started made, and signals only those. **This
     needs Linux 6.12 or later** (Landlock's sixth version): on an older kernel nothing runs as an agent, and it
     says so; TorqOS's kernel is newer. Not closed by it: a unix socket with a path in the file system (those are
     guarded by their files' permissions, as for any account).
   - **A pair of sockets** (`socketpair`) of any family but unix is refused in both ways an agent runs, by the
     same filter (2026-11-17): systemd's `RestrictAddressFamilies` judges `socket` and not `socketpair` (its
     source, `seccomp_restrict_address_families`; and in the `agent-service` test, with the filter's `socketpair`
     rule taken out, the service made a TIPC pair under `RestrictAddressFamilies` alone).
   - **No descriptor the person's terminal left open reaches the agent** (2026-11-17): sudo keeps every
     descriptor below the highest `torq agent run` hands it (`-C`), so the launcher closes every one but those it
     names before anything runs as the agent.
   - **The secrets daemon's port (127.0.0.1:7800) can be taken by any account while the daemon is down**
     (ADR-052, from before; found with the model proxy's, 2026-11-17). The fence lets an agent's packets
     through to it, so whoever listens there is sent an agent's requests for a secret's use: never a secret
     (the broker gives a value only to the daemon's own account, read from the kernel), but what the agent
     meant to send to the host, and the answer is theirs to make. Not fixed with the model proxy's: the
     same fix (systemd holding the port) makes the daemon's end of each connection root's, and the broker
     names the daemon by that end (`broker/src/main.rs`, `connected`), so it needs a change at the broker
     of its own.
   - **The proxy's memory has one budget for what the record holds** (2026-11-17): every request's body and every
     answer's unfinished part kept to be read, all agents together, within 512 MiB (a quarter of the unit's
     2 GiB). Past it, what comes is passed on unread and its line says so in plain words. What is not counted:
     the moment a request's held body is read at its end (one message at a time), and what hyper and rustls hold
     for each connection (bounded by the number of connections).
   - **Lines can be lost when the record cannot be written.** The proxy refuses everything for a person
     whose record it cannot write, but the requests under way at that moment have passed: they are counted
     in a line when writing works again, not recovered. A proxy that is killed loses the lines of the
     requests under way.
   - **The record shows what the engine sent, not what the person typed or what the engine was told.** The
     engine (Claude Code, or any program run as the agent) writes every request, so it chooses what is in it. Since
     2026-11-17 (the security reader's second round) the record keeps, against an engine that would hide a part:
     the engine's instructions to its model (the request's `system` field and the engine's own messages: their
     length and SHA-256 on every request, their words where first sent and wherever they change, cut to 8 KiB),
     a document's words where it is text, a message that does not read (said, and the reading goes on past it),
     and a mark on a request that changed what came before in its conversation. That mark compares fingerprints
     of each request's messages before the model's last one with the last 32 requests of the same conversation
     and helper (the service's cache marks left out, which move each time); it is kept in the proxy's memory
     only, so the first request after the proxy starts again, and the next after one too large to read (it is
     marked, since it cannot be told from a rewrite; the line before says why), are judged without it. An engine
     that shortens old tool output on its own, as Claude Code may, is marked too: the mark says it happened, not
     that it was harm. Requests that name no conversation are not compared, and their instructions' words are
     kept each time.
   - **A conversation's id, its helpers' ids, and the question on a day's line are the engine's own labels**
     (`x-claude-code-session-id`, `x-claude-code-agent-id`, the first words of its first request), as it sent
     them: an engine could give a conversation any id, reuse another's, or begin it with any words. The record
     names the agent's account by the kernel's word; everything inside a request is the engine's.
   - **A refusal tells the agent only that it was refused, and that its person decides** (2026-11-17): before,
     it named the torqcli commands that would open the site or the web, an invitation to ask for them or to
     write them into a proposal. How to allow a site is in the person's view of the record and the guide.
   - **NAT64 with a prefix of the operator's own.** Under the web setting, an IPv6 address that carries an IPv4
     one is judged by the IPv4 address where the prefix is a well-known one (64:ff9b::/96, 64:ff9b:1::/48 is
     refused whole, 6to4's 2002::/16, `::a.b.c.d`). A network that runs NAT64 under a prefix of its own (RFC 6052
     lets an operator choose any) is not known to the proxy: an address under it that carries a private IPv4
     address (the network's own router, say) is judged as the public IPv6 address it looks like, and reached. Not
     built: reading the network's prefix (RFC 7050's `ipv4only.arpa`, or the router's PREF64 option).
   - **`torq agent run` says when the fence ended it** (2026-11-17): the launcher waits outside the program's
     scope, and when the program ended while the fence is down, prints that this is why.
   - **What the record leaves out by design:** the conversation before the new part (it is in earlier lines, and
     a request that changed it is marked), the tools the engine offers its model (their names and descriptions,
     which are words the model reads too: not recorded, nor fingerprinted), the model's private reasoning,
     pictures and documents that are not text, anything past the bounds (each said in the line), and the content
     of anything asked of the service that is not a request for messages.
   - **Noise.** Claude Code makes about a dozen direct connections to `api.anthropic.com` and one to its
     usage reports' host for each question; each is refused and is a line. A setting of Claude Code's
     (`CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`) cut them to two when tried, and also stopped it loading
     a plugin's tools: not set by TorqOS.
   - **Not run:** the real Claude Code inside the unit or under `torq agent run` with the fence (the proxy
     was driven by the real Claude Code on the check host, in a network of its own with nothing but the
     proxy, as the machine's user); opencode; an IPv6-only network; many agents at once; a full disk for
     real.

6zzy. **opencode as the engine: what is open (ADR-058, 2026-11-17).** *Moot since ADR-064 (2026-12-10): opencode is no longer
   run as the agent; kept for the record.*
   - **It answers only with an API key** (since 2026-11-18, ADR-059: the person's own or the machine's, a TorqOS
     secret the proxy adds; 6zzz). Without one the proxy answers 401 itself, and the bridge says what to do, but only
     by inference: opencode 1.15.10 ends a refused question over ACP as answered, with nothing said and no word used,
     so any refusal by the model (a limit, an outage, a key Anthropic refuses) reads as "no key".
   - **No plain `opencode` command.** `torq agent run --share <folder> -- opencode` is the way at a terminal; the
     person's standing instructions are given to it in the agent's service only, not at a terminal.
   - **Its own server's port is fenced by the service's control group, held in a set the fence's reload empties.**
     The reload puts back each running agent service's group (`torq-agent-own-port restore`); if that fails, that
     agent's opencode cannot reach its own server until its service starts again (it fails closed: nothing else
     gets through). `opencode acp` run at a terminal (`torq agent run -- opencode acp`) cannot reach its own server
     at all (its scope is not in the set), and is not supported.
   - **The ports are kept from people's programs and from `torq agent run`, not from system services.** Binds of
     7810–7999 are refused under `user.slice` and `torq-agents.slice`, and each agent's service binds only its own; a
     system service an administrator installs (in `system.slice`) can still take one, and that person's opencode does
     not start (the bridge says the port is taken, and how to see by what). What any program reaches on the port is
     the fence's: only connections that began at a socket of the agent's own service, marked by conntrack.
   - **Its plugin library is asked of npm at every start**, which the proxy refuses and records (opencode has no
     switch for it, and goes on without).
   - **Its permissions are allowed by settings, not forced.** If opencode asks anyway, the bridge says no, and a
     tool does not run; which of its tools then fail has not been seen with a real model (no real key has been used).
   - **Not seen with a real model**: tool use, a proposal through torq-mcp, a long answer, the title request it makes
     with its small model (the stand-in answers both). Each of those is unit-tested with lines in opencode's shape.
   - **Not seen on the laptop or a desktop**; not with more than one person's opencode running at once.

6zzz. **A model's API key as a TorqOS secret, added by the model proxy: what is open (ADR-059, 2026-11-18).**
   - **The key is as wide as the provider makes it.** The proxy adds it only to `POST /v1/messages` and
     `/v1/messages/count_tokens`, to `api.anthropic.com`, for the agent its rule names; within that, the agent can
     ask the model as much as it likes on the person's account. Spend is watched at the provider (its limits) and in
     the record's tokens, not bounded by TorqOS.
   - **A key held is used for up to 30 seconds after it is deleted, replaced or disallowed** (the proxy's memory,
     `MODEL_KEY_SECONDS`). A key just set is used within 5 seconds (a "none" is kept that long).
   - **The broker takes the agent's name from the model proxy** for a model key (the proxy has it from the kernel);
     for an HTTPS use it reads the kernel itself. A compromised proxy could ask for any agent's model key; it
     already holds every key it adds, and sees every request the agents make of their model.
   - **Copies of the value that safe code cannot reach**: the broker's answer in the socket's buffers, serde's and
     hyper's own copies (the header made for each request) are freed, not overwritten.
   - **Only Anthropic, only for an engine TorqOS gives the placeholder (opencode).** A Claude Code with no sign-in of
     its own is not given the placeholder, so is not given the key (it is signed in with `/login`). Another provider
     is a new `Provider` (its host and header) and a word in the tree.
   - **The service's rate-limit headers pass back** on answers to requests that got the key (the engine paces itself
     by them): what is left of the person's limits is the agent's to read. `anthropic-organization-id` is dropped.
   - **The service's own tools and MCP servers are refused while the web is closed**, and so is any tool type TorqOS
     does not know as a client tool's (none, `custom`, Anthropic's `bash_…`, `text_editor_…`, `computer_…`,
     `memory_…`): a new client tool of Anthropic's is refused until it is added. A body with a key named twice where
     the proxy reads is refused whole. With the web open, all pass, and are recorded; 6zzx says what is not read.
   - **A key looked up is shared out fairly but not bounded per agent**: one ask at a time for each agent, three of
     the broker at once, a "none" kept 5 seconds; an agent asking for a key it does not have is answered from that.
   - **No log of each hand-out but the record and the ledger**: each request names its key in the person's record,
     and the ledger has each secret's first hand-out to each agent; a "none" is in the record (`no-key`) only.
   - **Not seen with a real key or a real Anthropic**: the VM tests use a stand-in service (`tests/model-key.nix`,
     `tests/agent-opencode.nix`). Not seen on the laptop or a desktop; the Secrets page's model rows are type-checked
     only.
6zzza. **What an agent keeps, bounded: what is not (ADR-060, 2026-11-18; amended 2026-11-22).**
   - **Only on btrfs, and only where it is on.** The limit is a btrfs quota. On any other file system (the dev VM's
     and most VM tests' ext4) there is none, and `show system agent` and the Agent page say so; an install from
     TorqOS's image or ISO is btrfs. With `torq agent home limit off` there is none either.
   - **Simple quotas cannot be taken back by TorqOS.** Turning them on sets a btrfs feature (an incompatible one)
     that kernels before 6.7 cannot mount; nothing TorqOS does turns it off again, `off` included (it only stops
     TorqOS turning quotas on). An administrator who wants it gone runs `btrfs quota disable /` by hand (not tried
     here, nor whether that clears the feature).
   - **What is still writable under `torq agent run`** (bubblewrap binds the whole root, as the agent): `/tmp`,
     `/var/tmp`, `/dev/shm` and `/run/user` are its own tmpfs (memory, as big as the kernel allows a tmpfs: half
     the memory, no cap of TorqOS's); the home (limited) and a folder the person shares (the person's, not under
     the limit); and any folder on the disk an administrator has made writable by every account (none in TorqOS's
     own configuration but `/var/tmp`, hidden). A clone into the home from any of them is refused (the agents'
     seccomp filter); a write there is not counted against the home. In the agent's service: its home, what the
     service keeps (256 MiB), and its own `/tmp`, `/var/tmp` and `/dev/shm` (1G each, memory).
   - **A home that is a folder is converted only during a start of the machine**, and until then the agent does
     not run (fail closed, said). A conversion needs room for a second copy of the home, and at most an hour
     (`TimeoutStartSec`); past it, it is undone at the next run and tried again at the next start. Something found
     in a place beside a staged tree that is not an empty folder is left as it is, and the agent does not run until
     an administrator looks (journalctl -u torq-agent-homes; the staging folder `/var/lib/.torq-agent-homes`).
   - **opencode's old conversations are deleted only where opencode is the engine**, by the agent's service at its
     start; one begun with `torq agent run -- opencode` inside a git repository is that repository's (opencode keeps
     a list of conversations per project) and is not listed from the agent's home, so it is never deleted. Its
     database does not shrink when conversations go (SQLite, no `VACUUM`): the room is reused.
   - **Claude Code's sweep is Claude Code's**: at most once a day, a few seconds after it starts, and only in a
     process that lives that long (the bridge's does; a quick `claude -p` at a terminal does not). Not seen deleting
     inside the agent's unit; seen by hand on the check host, outside any unit (the decision says how).
   - **An agent's home is not in the broker's snapshots** of `/var/lib` (a subvolume of its own): an agent's
     sign-in and conversations are not restored from them.
   - **Not seen on the laptop**, nor on a disk that already had full (not simple) quotas on: the script keeps the
     mode it finds, and the limit is the same command in both. The VM test's disk has the install's layout
     (`/var/lib` the subvolume `@var-lib`), made by `mkfs.btrfs`, not by the image's own build.

6zzzb. **A local model for the agents: what is open (ADR-061, 2026-11-24).** (6zzza is another branch's.)
   - **Slow on a processor alone, and not seen fast.** On the check host (AVX, no AVX2) the 4B model reads about 13
     tokens a second and writes about 6 with 4 threads: opencode's first question (its instructions and every tool,
     about 7,000 tokens) is some eight minutes before the first word. The build picks AVX2 or AVX-512 where the
     processor has them; no such machine has run it yet. No GPU is used (the unit has no devices).
   - **The real models were not run under the unit or with opencode.** The VM test uses a tiny story model (stories260K,
     1.2 MB, which cannot call a tool) for the route, the record, the fence and the real opencode's request; the 4B
     model's tool call was seen by the brief, by hand, outside a unit. Whether opencode's tools work well with either
     model, and how often a small model's tool call fails to parse, is not known.
   - **One model for every person's agent, one question at a time.** A question waits behind another person's
     agent's; llama.cpp keeps up to 1 GiB of earlier prompts of every agent in memory and reuses a prompt's beginning
     where another's is the same, so the time an answer takes could tell one agent that another asked the same
     beginning. No bound per agent but the proxy's (64 under way).
   - **The model's account owns its directory**: a llama.cpp made to run code by what an agent sends could change the
     directory's mode. It still has no network, and every program run as an agent has the directory hidden (both
     sandboxes); the agent's account outside them never runs a program.
   - **The file is in the system's closure** (2.5 GB or 1.1 GB): each machine that sets it downloads it from Hugging
     Face when it builds, and a garbage collection keeps it while a system that names it is kept. Hugging Face down,
     the build fails.
   - **Two models in the list**, both Apache-2.0 and from the Qwen family; adding one is a change to TorqOS. The memory
     limits are from one measurement of the 4B model (5.0 GB at 16384 tokens) and the smaller one's size, not measured.
   - **The record reads the OpenAI shape as opencode and llama.cpp write it**, unit-tested with lines in that shape and
     seen in the VM with llama.cpp's own answers; other fields of the shape (a refusal, audio, logprobs) are not read.
   - **Not seen on the laptop or a desktop**; the Activity page's "local" words are type-checked only.

6zzzc. **TorqOS as the internal agent's harness: what is open (ADR-064, 2026-12-10).**
   - **Run against one real service, once, outside a unit.** On 2026-12-10 the harness and the real proxy code (web
     closed, the model pinned, a key from a file in place of the broker's) were put before the real Anthropic on the
     check host, with claude-sonnet-5-5: a TorqOS tool, a command through `torq-agent-scope`, a file read the person
     allowed, and a proposal (TorqOS's own tools a stand-in) each worked and streamed back; another model, a server
     tool, an image by address, a credential of its own to `/v1/files` and a batch were refused and recorded; the key
     was in neither the record nor the log. Anthropic itself refused `container` (no code tool) and
     `context_management` (no beta). Not yet in a VM or on the laptop; OpenAI, OpenRouter and a custom service not at
     all.
   - **`run_command` runs in the agent's sandbox, not a VM.** It is the unit's own sandbox (read-only system, no
     homes, no privilege, the fence); what the agent can do there is what any program run as the agent could. Bounded
     to 30 s and 1 MiB of output per command, through `torq-agent-scope` (writes only in the agent's home and temporary
     folders, no signal to the service); what it leaves running is ended after it, pass after pass. The unit is bounded
     (40% of the machine's memory, 256 tasks; the kernel ending a command for memory ends the command, not the service); one command is not
     bounded below that.
   - **File requests need a person at a program.** With no window or terminal answering, a request waits 270 seconds
     and is denied; `torq ask` without a terminal denies at once. The sensitive-folder list
     (`torq_wire::agent::sensitive_home_path`) is a fixed list, checked on both sides; a secret kept elsewhere in the
     home is readable with the person's yes.
   - **The record reads the OpenAI shape as it does the local model's** for `/openai`, `/openrouter` and `/custom`;
     fields those services add beyond llama.cpp's are not read.
   - **The custom endpoint is any HTTPS host the administrator names**; its certificate is checked against the
     machine's authorities, and the agents reach it only through the proxy. Listing a model's host in `torq agent
     network hosts` lets a program run as the agent reach it directly, past the record, as for Anthropic's (6zzx).
   - **Old settings refused by name**: `torq agent engine`, `tools`, `plainCommand` and `opencodeModel`. The internal
     ones (`claudeCode`, `opencode`) are simply gone.
   - The leftovers of the plain `claude` path (`--instructions-fd`, `Run.instructions`, the launcher's copy) are
     removed (2026-12-11, after the merge): the standing instructions go into the internal agent's system prompt.
   - **Not seen on the laptop or a desktop**: the window's and applet's file dialogs are type-checked only.
   - **After the security reader's round (2026-12-10, ad42dd4), still open:**
     - (Closed in the third round: a file request is carried out by handle beneath the home along the path the check
       judged, `openat2` with no link followed, so a folder swapped for a link between the question and the yes, which
       an agent with a shared folder, `torq agent run --share`, could do, makes it fail.)
     - The custom endpoint is judged by its address only where it is written in numbers; a name that resolves to
       this machine or the LAN is not refused (an administrator's setting).
     - On the Anthropic route a request carrying a credential of its own (not TorqOS's placeholder: a person's sign-in
       under `torq agent run -- claude`) still passes to the model's messages, read and judged; anything else asked
       with it is refused while the web is closed (second round). The headers are not narrowed on that route as they
       are on the OpenAI-compatible ones, where such a request is refused. The old coding tools' sign-ins are deleted
       from the agents' homes at each run of torq-agent-homes (a switch runs it); `torq agent run -- claude` can sign
       in there again.
     - Reading a hidden, non-sensitive file (`~/.bashrc`) is the person's to allow; editing one never is. Code that is
       not hidden is editable with a yes (`Makefile`, `build.rs`, `package.json`'s scripts, a `flake.nix`'s shellHook, a
       script the person sources): the person is shown every line, but "never code as the person" is only what runs
       by itself (hidden files, `~/bin`, executables).
     - The closed web's checks are TorqOS's reading of OpenAI's, OpenRouter's and Anthropic's public behaviour, not
       tried against the services: content parts are an allow-list (text, tool use and results, images and files given
       inline as `data:` or base64); a kind added later is refused until TorqOS knows it.
   - **After the second reader's round (2026-12-10), still open:**
     - A file the person's program changes is put in place by a rename: its owner and group are the person's (not a
       setgid folder's group), and ACLs, extended attributes and hard links to it are not kept.
     - Landlock does not judge a change of mode or time: a command can `chmod` what it can see. The service puts its
       own folder back to 0700 at each load and save; the agent's account owns nothing else of note.
     - TorqOS's own tools (torqcli, its Nix) run with a home in the service's state, out of every command's reach, and
       read no Nix user settings; anything else read from the agent's home by a program the service runs is not
       guarded this way. Their caches count against what the service keeps (`torq agent home limit`'s small one);
       full, the conversation is not saved.
   - **After the third reader's round (2026-12-10), still open:**
     - While the web is closed, a credential of the agent's own reaches only `POST /v1/messages` and its token count;
       Anthropic's batches with one are refused. With TorqOS's placeholder, a batch passes as it came and the service
       refuses the placeholder.
     - The sweep after a command kills by process number, read from the unit's control group just before: a number
       reused in between could be another process of the same account. Not ended after 200 passes, the service ends
       itself and systemd's stop takes the control group.
     - A custom endpoint named `localhost` or a name that resolves to this machine is not refused (a name is judged
       by what it is). An IPv6 address is refused: the service is named by its host.
     - While the web is closed, the Anthropic route refuses an agent's own credential (`x-api-key`, `Authorization`)
       away from the model's messages; a request with no credential, or the placeholder alone, to another path
       (a batch, which TorqOS does not judge inside) passes as it came, unkeyed, to Anthropic alone.
     - Mount points inside the home are crossed by a file request, at the check and the doing alike.
     - A file request whose path leads through a folder whose name is not UTF-8 is refused.

6zzzd. **Projects (ADR-062 MVP): what is open (built 2026-12-11 on `work/agent-projects-mvp`).**
   - **Never run end to end on a real machine.** Each part was tried on its own when it was built (the guest system
     from a build, 2026-11-30 and after; the host's units in `checks.agent-projects` with a stand-in hypervisor);
     `torq ai claude` against a running VM, with Claude Code signing in inside it, has not been tried (a VM inside a
     test's VM is too slow on the check host). The laptop is next, as for ADR-064.
   - **The harnesses' settings are TorqOS's reading, not tried against the tools:** opencode's `OPENCODE_CONFIG_CONTENT`
     (one provider through the proxy with the placeholder key) follows opencode 1.15.x's documented settings; Claude
     Code in the VM is given `ANTHROPIC_BASE_URL` and the placeholder as its key, and is expected to ask through the
     forwarder like an agent's Claude Code did — but since ADR-064 no engine bridge ran one, so neither shape has met
     the real tool. Signing in inside the VM (`/login`) is the way Claude Code is meant to work there.
   - **No key of the person's is proven to reach a project:** the proxy takes a caller for a project by SO_PEERCRED's uid
     (the account the person's projects' VMs run as, since 2026-12-18) and its unit (its cgroup), and adds the key of
     that person's agent, each unit-tested; a request from inside a real VM carrying the
     placeholder has not been seen answered through the whole chain (VM → vsock → cloud-hypervisor → proxy socket).
   - **Memory and processors:** a quarter of the machine's memory and all its processors, fixed at the start (no
     virtio-mem balancing yet, ADR-062 8, deferred). One project's VM at a time per person is not enforced.
   - **Nothing bounds what a person's projects' VMs keep on the disk** (since 2026-12-18, when the VMs were given an
     account of their own, `torq-project-<person>`: ADR-062, amended). Their disks were in the agent's home and counted
     against its limit (ADR-060, 10G by default on btrfs); they are now in `/var/lib/torq-project-<person>`, an ordinary
     folder with no quota. Each project has two sparse disks of 64 GiB (`store.img`, `var.img`), which is the most one
     project can take, and a person may have any number of projects: the code in a VM can fill the machine's disk.
     And an ordinary folder of `/var/lib` is in the broker's snapshots of it, which an agent's home (a subvolume of its
     own, where its limit is on) is not: a snapshot now holds the VMs' disks as they were, a sign-in on them included,
     and keeps their blocks.
     Not done with the fix, on purpose: the limit is `torq-agent-homes`' (a subvolume for each place, a start that
     fails closed, what the person is told), and a third place there needs its own setting, its own refusal to start
     a VM and its own test, not a line added to that script.
   - **What a machine kept under `/var/lib/torq-agent-<person>/projects` is left there** (Projects were never
     released, so nothing moves it): the VMs start afresh in `/var/lib/torq-project-<person>`, a sign-in made inside
     an old VM is to be made again, and the old disks stay in the agent's home, the agent's own to read as they
     always were, until an administrator deletes them (`rm -rf /var/lib/torq-agent-<person>/projects`). No
     `torq ai` gave a project's folder to the agent's account: until this fix it stopped before that step (it read
     the wrong file, below). Only where a person set that ACL entry by hand to try a project is it there, and it
     stays (`setfacl -R -x u:torq-agent-<you>,d:u:torq-agent-<you> <folder>` takes it away); `torq ai` gives the
     folder to the projects' account and does not look for the old entry.
   - **With `torq agent journal true` the agent reads the VMs' units' journal,** as it reads every unit's (the
     setting puts its account in `systemd-journal`; off by default): what a project's VM writes to its serial console
     (the guest's boot, its services' lines) is there. So it was before the VMs had their own account; the fix does
     not change it, and "the agent reaches nothing of a project's VM" holds with the setting off. Open.
   - **A person's name of 19 or 20 characters cannot have projects:** `torq-project-<name>` must fit NixOS's 31
     characters, so where a harness is enabled such a name in `torq agent people` is refused when the system is
     evaluated (an agent's account allows 20).
   - **One account for all of a person's projects**, as it was one agent account before: a project's VM's host
     processes (the hypervisor, its shares) could read another project's disks, were they made to. The guest's code
     is kept from them by the hypervisor, and each folder by its own bind and virtiofsd's sandbox; an account for
     each project is not built.
   - **A project's requests to the model carry the person's key under their agent's name** (the proxy asks the
     broker for `torq-agent-<person>`'s key, as before the VMs had an account of their own): a secret's rule cannot
     yet allow a model's key to the agent and not to a project, or the other way.
   - **`torq ai` read the wrong file** until 2026-12-18 (`/etc/torq/agent-harness.json`, which nothing writes; the
     module writes `agent-projects.json`), so it said every harness was not enabled: it cannot have started a VM on
     any machine. Fixed with the VMs' account; `tests/agent-projects.nix` now runs `torq ai opencode web` as far as
     the VM's start (its SSH meets the test's stand-in and fails).
   - **Deferred, by decision (ADR-062 6):** the git push gateway, desktop bridges (dev-server ports, link
     notifications, clipboard, host-to-guest file watcher), custom harness guest modules. A project's session reaching
     the web is recorded per line, but `show system agent activity` groups sites without naming the project (the raw
     record does).
   - **Claude Code is nixpkgs' own build** (as dev mode's, since 6zzzk): a new upstream build reaches the VMs
     with the weekly nixpkgs bump, not before.

6zzze. **Several conversations (ADR-067): what is open (built 2026-12-12 on `work/agent-sessions`).**
   - **A conversation's id is printed whole** by `show system agent sessions`, not its first eight characters as the
     plan proposed: ids are `torq-<unix>-<n>`, and two made in the same second share their first eight, so a person
     could not pick one. The service still accepts the beginning of an id when exactly one matches.
   - **Rename and delete are behind the … beside a row**, opened as a small dialog, not a `widget::context_menu`: the
     context menu needs its own popup surface, routed through the window's messages, which is not built. `F2` names the
     shown conversation (`Ctrl+N` starts one); the Delete key on a focused sidebar row is not bound.
   - **The applet's caption and its three-row switch list are drawn but not seen in a VM:** the test screenshots the
     window's sidebar (`window-sessions`), and no test opens the panel popup (a click on the panel's mark at a guessed
     position).
   - **The sidebar is shown by default with a header toggle; it does not hide itself below 560 px** (the plan's narrow
     window): no window-resize subscription is wired.
   - **A title is the last assistant message's text**, cut to 1200 characters for the naming call: in a turn with tools,
     that is the final answer, not the first words it said on the way. A model that answers with a sentence rather
     than a name has that sentence cleaned and cut to 60 characters; the first question is the fallback only when the
     call fails or cleans to nothing.

6zzzf. **The audit before 0.4.0 (2026-12-18, `docs/AUDIT-2026-12-18.md`; by reading only, nothing in it was run).**
   No high finding. All open on the day it was written; M1 and L6 fixed since, on `work/project-account`, and L5 on `work/fence-aliases` (below):
   - **M1, medium, fixed 2026-12-18 on `work/project-account` (ADR-062, amended): the person's agent and their
     projects' VMs were one account** (`torq-agent-<person>`), and the agent's unit may write the whole of that
     account's home, where the VMs kept their disks, their hypervisor's sockets and (in the session folder) each
     start's root key: an agent whose model had been turned read a coding tool's sign-in from a VM's disk, and while
     a VM ran was root in it. The VMs now run as `torq-project-<person>`, an account of their own, which owns what
     they keep (`/var/lib/torq-project-<person>`, 0700), the session folder and the ACL on the project's folder; the
     proxy takes a caller on its socket for projects only by that account's uid; the broker, the Nix daemon, the
     packet filter and polkit refuse the account. **Shown** by `checks.agent-projects` (`tests/agent-projects.nix`,
     passed on rogertorq 2026-12-18, its hypervisor a stand-in): with a project's VM running, as
     `torq-agent-<person>`, the VMs' folder and disk are not listed, read or written, the hypervisor's API and vsock
     sockets and the shares' are not connected to, the session's key and bridge are not read or reached, the
     project's folder is not read or written where it is or where it is bound, and the VM's processes are not
     signalled or looked into; and the agent's account is turned away on the proxy's socket for projects. The guards
     were broken one at a time to see the test fail (the unit's `User=`, the ACL `torq ai` sets, the proxy's uid
     check, the broker's refusal). **Not shown:** the same against a real cloud-hypervisor (no test boots one inside
     a test's VM), or from inside the agent's own unit (the test acts as the agent's account outside any sandbox,
     which is more than the unit allows). polkit's rule and the system bus's refusal for the projects' account are
     shown there too, each against what another account is allowed (its own lingering; a property of the service
     that looks names up). Left open by the fix: with `torq agent journal true` the agent still reads the VM's
     unit's journal, the guest's serial console in it (6zzzd); the VMs' disks have no limit, old state is left in
     the agent's home, and one account serves all of a person's projects (6zzzd).
   - **L1, low, fixed 2026-12-20, released in 0.5.7 (ADR-062, amended):** the projects' fence on the way back
     covered what was in the folder when the VM started; a `.git`, `.envrc`, `.mcp.json` or `.claude/settings.json`
     that did not exist could be made by the VM. Found fixing it, and fixed with it: the VM's account may write every
     folder of the person's in the project (`torq ai`'s ACL), so it could move `.git` or `.claude` away with the
     read-only entries in it and put its own in their place, or move a folder of the person's into a missing `.git`.
     `torq-project-prepare` now makes each missing entry, the person's own and saying nothing (a missing `.git` empty
     and read-only whole), binds the folders they are in over themselves so they cannot be moved, and takes away at the
     stop what it made and nobody changed. Also found, by the VM test: the folder's bind was a peer of the home's
     mount (systemd makes / shared), so each read-only bind of the fence was mounted in the person's own folder too
     while the VM ran (their `.git/config` read-only to them); making the folder's bind private was not enough, as
     the binds of `.git` and `.claude` in it took the home's propagation from their source again: every bind of the
     folder's is now private, which the test checks (no peer group, nothing mounted at the person's folder). **Shown** by `checks.agent-projects` (the VM's programs as its stand-in runs
     them): the made entries refused, `.git` and `.claude` not moved, a `.git` made empty for a folder with none
     not written, all of it gone after the stop but what the person changed; a repository the VM makes below the
     top refused by the person's git ("dubious ownership"), its hook not run; and by the unit tests of
     `torq-project-prepare` (what is made, what is taken away, no link followed). Each guard taken out once: without
     the folders bound over themselves the VM moved `.git` and `.claude` away, and with the old
     `torq-project-prepare` the missing entries were not there to fence, and without the last `--make-rprivate` the
     test failed on the fence's peer group. **Open, found by reading and not
     tried:** git reads more of `.git` than its settings and hooks: a `commondir` file there names another folder whose
     `config` and `hooks` git then uses, and `.git/modules/<name>/` holds a submodule's own; both are writable to the
     VM in a repository it shares. Fencing them by name cannot be done as for the rest (a `commondir` that is there
     changes what git does), so the fix is a decision: `.git` read-only to the VM, and commits made elsewhere, or a
     check of `.git` at the stop. A repository below the top that the person made (`sub/.git`) is not fenced either.
   - **Found by the review of L1's fix, 2026-12-20, high (in 0.5.0 to 0.5.6), fixed in 0.5.7:** root
     bound the project's folder and its fence with mount(8), given `/proc/self/fd/<n>`, which it turns back into a
     path and looks up again, the place too, links followed: what was checked was not what was bound. A person, or
     anyone who may write their folder, could swap an entry and a link while a project started and have their file
     bound over a file of the system's: a way to root for a person who is no administrator. Now bound by the
     kernel's own calls on the descriptors (`open_tree`, `move_mount`; ADR-062 amended, 5). **Shown, 2026-12-20 on
     the check host:** `checks.agent-projects` has alice swap her `.envrc` and a link to a file of root's while the
     project is started 40 times, and checks root's file is never covered. With the fix it passed (all 40 starts
     ran); with the old `torq-project-prepare` and the same test it failed there, root's file found covered (most
     of its starts were cut by systemd's start limit, and the swap still got through). The mechanism was also
     shown by hand (util-linux 2.42, `LIBMOUNT_DEBUG`: `/proc/self/fd/3` looked up again as a path, a link at the
     place followed). Unit tests pass. Fixed with
     it, from the same review: a folder made for a missing entry is checked to be still root's before it is given to
     the person; what is made is written down as it is made; the stop opens what it takes away without blocking.
   - **L2, low, fixed 2026-12-20 on `work/sign-in` (ADR-057, amended):** `platform.claude.com` is allowed unlisted only
     to the projects' VMs where Claude Code is a harness, no longer to every agent; an agent reaches it where the
     owner lists it. A Claude Code run with `torq agent run` that renews its sign-in there now needs the host listed.
     Tested in the proxy's unit and socket tests, not in a VM. Before:
     the tunnel to `platform.claude.com` is open to every agent and not recorded, and since
     ADR-064 TorqOS's own agent signs in nowhere. Looked at with M1's fix and left: it is not only the internal
     agent's. Claude Code signs in inside a project's VM (`torq.agent.projects.harness.claude-code`), which with
     `torq agent projects web false` has no other way to that host, and a Claude Code run with `torq agent run`
     renews its sign-in there; taking it away is a decision about those two (a setting, or the host listed by
     whoever needs it), with the policy's tests and the option's text, not a removal.
   - **L3, low, changed 2026-12-18, not run:** `release.yml`'s guard against an older release passed when `stable`
     could not be fetched. It now stops the release when the releases repository cannot be asked, when `stable` is
     there and cannot be fetched, or when its version cannot be read. Nothing tests the workflow: the change is
     read and linted, and is first run by the next release.
   - **L4, low, fixed 2026-12-20 (PR #19), released in v0.5.7:** the broker fetched a changed lock's inputs again as root,
     whatever their kind (an administrator's approved change was needed first), so a lock naming `path:/root/…` or a
     `file:` address had root copy what it can read into the store, which everyone reads, before the hash was found
     not to match. Outside dev mode (`dev.enable` in the commit's own `nixos/torq.json`) a changed input that is a
     folder outside the Nix store (every link followed), an address of this machine's files (`file:`, `git+file:`, no
     scheme) or a kind Nix does not lock is now refused before anything is fetched (`broker/src/inputs.rs`,
     `refused`); in dev mode, where a `path:` source is the point, only the kind is checked. Tests: the unit test
     `a_folder_or_file_of_this_machines_is_refused_outside_dev_mode` and `trust_loop`'s
     `a_folder_or_file_of_this_machines_in_a_lock_is_refused_outside_dev_mode` (a real commit, both ways); the guard
     was turned off once and the second failed. Dev mode set some other way than `torq dev enable true` (an attached
     `.nix` file) is not seen, so such a machine is refused too: the safe side. The releases as git at an address the
     running machine's own setting names (`/etc/torq/releases.json`, `url` or `former`, fenced from the tree) pass
     this check and are checked against the release key as before; on a machine those are HTTPS only, in
     `tests/release-path.nix` folders, which the first version refused.
   - **L5, low, fixed 2026-12-20 on `work/fence-aliases`:** NixOS's old names for units went round the units' fence
     (an administrator's approval was needed). The fence (`modules/settings-fence.nix`) now refuses every rename in
     this nixpkgs whose new name is a place it fences: `jobs`, `boot.systemd.services`, `boot.systemd.sockets` and
     `boot.systemd.targets` (the last not in the audit), beside `users.extraUsers` and `users.extraGroups`; a unit
     named for a whole type (`systemd.units.service`, `socket`, … and the same under `systemd.user.units`: written
     as a drop-in, `service.d`, it applies to every unit of the type); the agents' slice (`systemd.slices.torq-*`)
     and its parent by name (`systemd.slices.torq`, `systemd.units.torq.*`); `systemd.user.units.torq-*`. Found on the
     way and not in the audit: NixOS's modular services (`system.services.<name>`) name the units they make by
     joining their nested names with `-`, so `system.services.torq` with a service `broker` inside it added to
     `torq-broker.service`; the tree's `system.services` is refused when any name it would give a unit starts
     with `torq-` (said when the system is evaluated, not early by torqcli, whose fence is the patterns). Tests:
     `checks.tree`, six cases (`nixos-fence-alias-jobs`, `-alias-boot`, `-dropin-all`, `-slice`, `-slice-parent`,
     `-modular`) and `nixos-modular-ok` (a modular service named `torque` is not refused); each guard was removed
     once and its case failed. Not done: the audit's better fix, every TorqOS unit checked as built the way the
     agent's are (`modules/agent-units-check.nix`); a unit file a package brings is still out of the fence's sight.
   - **L6, low, fixed 2026-12-18 on `work/project-account`:** each agent's account (`modules/agent.nix`), the
     projects' accounts (`modules/agent-guest.nix`) and `torq-secrets` (`modules/secrets.nix`) are asserted, as
     `torq-check`, the proxy and `torq-llm` are: a system account in no group but its own (an agent's in the
     journal's too, only by `torq agent journal`), by its own `extraGroups` or by any group's `members`, alone in
     its group (the group has no members, no account names it in `extraGroups` or as its own), no password, no SSH key, and named by neither `nix.settings.trusted-users` nor `allowed-users` (by
     name, by group, or as `*`). `checks.agent-assertions` has each case (an evaluation, passed 2026-12-18). Not
     done: fencing `users.users.torq-*` or `users.groups.*.members` in the tree (the assertion refuses the result,
     whoever set it), and the warning in `mayPropose.settings`' text about `users`, `nix` and `boot`.
   - The notes (N1 to N7) are in the audit. Done on `work/fence-internal` (2026-12-20): **N3**, 6c above now says
     it is fixed. **N6**, the internal settings a tree could still set are fenced (`modules/settings-fence.nix`):
     `torq.secrets.package`, `torq.desktop.settingsPackage`, and the projects' `torq.agent.guest`, `guestModules`,
     `microvmModule`, `nixosSystem` and `projectPrograms` (the programs root's `torq-project-prepare` runs). **N7**,
     the two look-alikes are refused by assertions, whoever wrote them (the tree or an attached .nix file): an
     /etc entry that polkit would read before `00-torq-agents.rules` (by its name or where it lands, `..` and all,
     or a folder of its own at `polkit-1` or `polkit-1/rules.d`; `modules/agent.nix`), and a NixOS nftables table
     named `torq_agents` (by its attribute or its `name`) or `networking.nftables.ruleset`/`extraDeletions` naming
     it (`modules/model-proxy.nix`). And the fence patterns N7 listed as untested got cases where a case was missing:
     `torq.cli.package`, `nixpkgs`, `systemd.timers.torq-*`, `security.pam.services.sudo`. Tests: `checks.tree`
     (eight new cases) and `checks.agent-assertions` (six refusals and two that are not refused). **Not covered:**
     a package whose `share/polkit-1/rules.d` holds a rules file named to sort first still answers first (polkit
     reads that folder too, and what a package holds is only known once it is built); `nft` run by some other
     unit of the administrator's can still change the table (6zzx, the fence check at each agent start sees a
     table deleted, not one rewritten to keep its lines). N1 is words in the audit; N2 was already handled in
     `modules/agent-guest.nix` (an assertion); N4, N5 are open as written.

6zzzg. **A machine builds TorqOS's own programs itself, and a commit evaluates twice: both after 0.5.0**
   (the owner, 2026-12-18, after the 0.4.0 ISO on a 2017 iMac 27" with a Fusion Drive: its first commit took 12
   minutes, the next more than 20). Seen only there; nothing measured on that machine yet.
   - **No binary cache for TorqOS's own packages.** Everything from nixpkgs comes built from `cache.nixos.org`
     (ADR-023), but torqcli, the broker, the agent's service, the proxy, TorqOS Settings and the applets come from
     no cache: a machine compiles each from Rust source whenever it needs one it does not have (turning the desktop
     on; any new TorqOS version). The ISO carries the base system's TorqOS programs built, not the desktop's. That
     this is where the iMac's minutes went is a reading, not yet confirmed there (`ps -eo etime,comm | grep rustc`
     during a commit would show it). ADR-039 deferred "TorqOS's own pieces prebuilt" until there are users, and
     CLAUDE.md lists "a cache of our own" as a not-goal: both need amending by the decision that makes one. Open:
     where it lives (Cachix, or hosted by the owner), the release workflow pushing what it built there, and
     machines trusting its key beside cache.nixos.org's.
   - **A plain `commit` evaluates the configuration twice:** torqcli evaluates it to show what the change does
     (SSH, warnings) before asking the password, then the broker evaluates it again to build. Only a `commit` of
     what `commit check` already checked skips torqcli's evaluation (since 2026-11-08). About 20 s each on
     rogertorq; slower on a hard disk, but minutes, not the bulk of 20. The fix moves the check into one place
     (the broker evaluates once and torqcli shows its result before the password): a change to the broker, so it
     gets an independent reader.
   **Deferred past 0.5.0** (the owner, 2026-12-18: first a hold, then released without waiting for them): 0.5.0 still has both.
   **The cache, 2026-12-19 (ADR-068):** `torqos.cachix.org`, filled by each release (`cache.yml`) and trusted by a
   machine from the first release that carries `torq.binaryCache.enable`; a 0.5.0 machine trusts it only after it
   updates to that release (compiling once more on the way). Not yet seen on a machine: that a commit then downloads
   instead of compiling is expected, not observed.
   **The double evaluation, fixed in v0.5.2 (2026-12-20; ADR-069, PR #13):**
   torqcli evaluates nothing for a plain `commit`. It asks the password first; the broker then evaluates the change
   once, as root under its lock, sends torqcli what it found (SSH before and after, warnings, a failure), torqcli
   shows it and asks "Commit?" (within 2 minutes; no answer is a no), and on a yes the broker builds the very
   derivation it evaluated. A no, a failed evaluation or a change made meanwhile leaves a "declined" entry in the
   ledger. What the person sees changes: a mistake in the configuration is now reported after the password, not
   before it (`commit check` still finds it without one). Checked: the unit tests (broker `tests/ask.rs`, 12) and
   the full check on rogertorq (every check passed there at 33685a8, alone or in the run, but `installer`, see
   6zzzi, and `local-model`, which that CPU cannot build), 46 of 46 on GitHub at 33685a8, and the release run of
   v0.5.2 (45 tests and the images). Not measured on the iMac: how long a commit takes there now is open.

6zzzh. **The v0.5.1 release needed two reruns' worth of help (2026-12-19).** (1) Its tag predates the fix that gives
   `cache.yml` user namespaces, so its `cache` job could not build torqcli (its filter tests run bubblewrap in the
   sandbox, which Ubuntu's AppArmor refuses); the cache was filled for v0.5.1 by the fixed workflow, checked out at
   the tag, and the release's own `cache` job then downloaded what it would have built. (2) In the release's test
   run, the broker's unit test `only_its_author_confirms_a_commit_confirmed` (`broker/tests/trust_loop.rs`)
   failed once inside the `local-model` job ("build command failed (exit status: 1)" from its stand-in build
   command), and passed in the other 44 jobs and on the rerun. **Explained and fixed 2026-12-20 (`work/fill-once`):**
   the test's own fault, not the broker's. Its log says `sh: /build/.tmp2/build/.tmp2DIRYnYn/log: No such file`: the
   fixture filled its words (CUR, PROFILE, LOG, SYS2, DIR) one after another, and the temporary folder's random name
   (`.tmp2DIRYn`) held `DIR`, which the last replacement then rewrote inside the path LOG had already put in. The fixtures of
   `trust_loop.rs` and `ask.rs` now fill their words in one pass (`broker/tests/common/mod.rs`, test
   `a_fixtures_word_in_a_folders_name_is_kept`). The broker's own `fill` (the commands' `{system}`, `{seq}`, …; not the rebuild
   command's `{repo}` and `{flake}`, filled apart) had the same shape; no value it is given can hold a placeholder today, but it now fills in one pass too and a value
   is never read again (test `a_template_is_filled_once`, which fails against the old code). Earlier on GitHub the
   broker's tests were said to have hit Nix's "malformed database schema" SQLite error (2026-12-18): a passing run
   prints exactly that line, from the stand-in for a damaged cache (`trust_loop.rs`, the test of a damaged Nix
   cache), so that sighting may have been the test's own output; the run it came from was not found again.

6zzzi. **The check host's disk got slower: `installer` no longer passes on rogertorq (2026-12-20).** The installer
   test's step that writes the image to the target disk and reads it back ("TorqOS is on vda.") has a 1200 s
   timeout. On rogertorq it took 943 s and 1002 s on 2026-12-18 and more than 1200 s twice on 2026-12-19/20 (the
   second alone on a quiet host; the image the same 7.1 GB), with the root SSD at 45–50% against 22–39% before.
   The same check passes on GitHub (36 min). After the failure its VM did not shut down, and the check hung until
   the VM was killed by hand. Other VM tests booted slowly there in the same full check ("Shell did not start in
   time": `agent-home`, `agent-mcp`, `model-key`, `tunnels`) and passed when run again alone. Open: why the disk is slower
   (fill, btrfs, the SSD itself), and whether the step's timeout should allow for a slow disk.
   **Measured 2026-12-20: not the disk, nor torq's code; the cost of running a VM inside this VM.** On rogertorq itself
   `zstd -dc` of the test's image (7.1 GB) piped to `sha256sum` takes 27 s, and the root SSD writes at 221 MB/s and
   reads at 1.6 GB/s (`dd`, 1 GiB, direct I/O; btrfs 47% full, 118 GiB unallocated, healthy). In the failed run
   (`/data/checks/2026-12-19-one-evaluation-33685a8-rerun`) the installer's `torq install` had used 26 min 51 s of
   CPU inside the test's VM for the same work (the check of its own copy, the write, the read back): the time goes
   in the guest, a KVM VM nested in ESXi, not in the host's disk. (`/data`, the 700 GB disk, writes at 32 MB/s, but
   the builds do not run there.) What made it slower than on 2026-12-18 is not known; the ESXi host's own load is
   not visible from here. Left open: raising that step's 1200 s, which would only make this host's check pass
   and tests nothing more; GitHub passes it.

6zzzj. **A warning that the machine is not as its ledger says outlived the fix by up to 15 minutes (found on the
   laptop, 2026-12-21; fixed in v0.5.3, 2026-12-22, PR #25).** `torq-status` (each new shell prints its finding,
   `/run/torq/drift`) runs on a 15-minute timer and during every switch. A commit or repair that puts the machine right
   runs it mid-switch, while the broker holds its lock: the check says "a broker operation is running", compares
   nothing and keeps the earlier finding, so new shells still said "not as its ledger says" until the timer's next run.
   Seen on the laptop: started from an older boot entry, a repair (#364) and an update (#366) at 19:12–19:13, and the
   19:08 finding printed until 19:28. Now a check that finds the broker busy looks again 30 s later, until it can
   compare (`modules/broker.nix`; `tests/trust-loop.nix` holds the lock while the check runs and waits for the finding
   to go without starting the check again). And the laptop's state itself is supported since ADR-070: started from an
   older boot entry, an earlier ledgered system runs; that is said, not reported as drift.

6zzzk. **A machine in dev mode could not update to any 0.5.x (found on rogertorq, 2026-12-22; fixed in v0.5.5, PR #31).**
   Dev mode pinned Claude Code by a release manifest of TorqOS's own (`modules/claude-code-manifest.json`, 2.1.316,
   the download a plain binary), and the projects' VMs used the same pin. nixpkgs of 2026-12-16 (in every 0.5.x)
   unpacks Claude Code's download with zstd and is itself newer (2.1.347), so the pinned build failed ("zstd:
   unsupported format"), the broker undid the commit, and the machine stayed where it was. Nothing built a dev-mode
   system or the projects' Claude Code, so no check saw it. Now both use nixpkgs' own Claude Code, the pin is gone,
   and the check `claude-code` builds it. Also seen there: the broker's refusal printed the rebuild command, cut
   short, and not the build's own error, and the error is not kept anywhere a person can read it: fixed in
   v0.5.7 (PR #38): a failed rebuild says why, to the person and in the history's `apply_failed` entry: the services
   that would not start in the new system, or Nix's first error with its reason and the failed build's last line,
   store paths by their names (`why_rebuild_failed`, broker/src/lib.rs; `a_failed_rebuild_says_which_service`).
   Seen again on 2026-12-23: the netstacks runner on rogertorq, whose token had expired, failed every switch.

6zzzl. **Snapshots were deleted one at a time (the owner, 2026-12-22; built the same day, PR #34; released in v0.5.6, 2026-12-23).** `request system snapshot delete <n>` takes
   one change number. Freeing the room several hold (rogertorq, 2026-12-22: five of the day's held 43 GB of deleted
   coverage files) means one command, and one password, for each; `set torq snapshots keep` only ever drops the
   oldest. Now `request system snapshot delete 13,15` or `13-22` (a span: the snapshots there are in it) deletes them
   with one password; the broker checks every one first (a snapshot still here, none named twice), so a typo deletes
   none, and each deletion is its own entry. No list of what a span takes is shown before the password: what was
   deleted is said after. (`broker/tests/trust_loop.rs`, torqcli's session tests, `tests/snapshots.nix`.)
