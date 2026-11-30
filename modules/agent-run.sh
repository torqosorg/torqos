# torq-agent-run [--share-fd <n> <dir>] [--] [<command> …] | torq-agent-run --hold-frozen — started by `torq agent run`, through
# sudo, as root: it does one thing as root, then is the caller's own agent for good (ADR-051 3).
#
# As root, in a mount namespace of its own: every home hidden, and the one directory shared with the
# agent — the directory torqcli opened, as the person, handed over as descriptor <n> — bound where it
# is — by its name, then checked against that descriptor, device and inode (its name could have been
# pointed elsewhere; then nothing runs). Then it drops to
# the caller's own agent, torq-agent-<person> (setpriv: its uid and group, no capabilities, no new privileges) and runs the program in
# bubblewrap, in a process namespace of its own (nothing it starts outlives it): the people's runtime
# directories (their sockets: ssh-agent, D-Bus) hidden, /tmp, /var/tmp and /dev/shm its own (memory: nothing it writes there is on the disk, ADR-060),
# its home the agent's, what the agent services keep hidden, the agent's own profile (its
# harnesses, `torq agent harness`) on its PATH, TorqOS linked into those harnesses first, as the agent. Nothing the person asked for runs as root; the agent
# has no way into the home. `--hold-frozen` holds the agent still while torqcli shares a directory (below).
set -euo pipefail
if [ "$(id -u)" != 0 ]; then
  echo "torq-agent-run: is started by torq agent run (through sudo)" >&2
  exit 2
fi
# Whose agent (ADR-051 3): the caller's own, torq-agent-<the person who ran sudo>, and no other — never
# one the caller names. Who ran sudo is SUDO_UID, which sudo sets: the caller can set it only where
# its sudo rule allows SETENV (sudo then takes `sudo SUDO_UID=… cmd` as given — tried, 2026-11-10), and
# modules/agent.nix asserts the launcher's rule never does (and resets the environment). /proc/self/loginuid
# is not used: it is unset when a person is reached by su or runuser from a root shell, and stays the
# first person's after `su - <another>`. The person's name is the account of that uid, as the machine
# says; their agent must be the account the broker's map (/etc/torq/broker.json, written by
# modules/agent.nix) names as theirs, and a system account, not a person's.
case "${SUDO_UID-}" in
  '' | *[!0-9]*) echo "torq-agent-run: is started by a person, through sudo (no SUDO_UID)" >&2; exit 2 ;;
esac
if [ "$SUDO_UID" -lt 1000 ] || ! person=$(getent passwd -- "$SUDO_UID" | cut -d: -f1) || [ -z "$person" ]; then
  echo "torq-agent-run: uid $SUDO_UID, who ran sudo, is not a person of this machine" >&2
  exit 2
fi
case "$person" in
  [!a-z_]* | *[!a-z0-9_-]*) echo "torq-agent-run: $person is not a person's name TorqOS acts for" >&2; exit 2 ;;
esac
agent=torq-agent-$person
if ! jq -e --arg a "$agent" --arg p "$person" '.agent.agents[$a] == $p' /etc/torq/broker.json >/dev/null 2>&1; then
  echo "torq agent run: $person has no agent account on this machine (torq agent people names who has one; adding you is a system change, an administrator's)" >&2
  exit 2
fi
if ! entry=$(getent passwd -- "$agent"); then
  echo "torq agent run: $agent is not an account on this machine yet" >&2
  exit 2
fi
uid=$(printf '%s\n' "$entry" | cut -d: -f3)
home=$(printf '%s\n' "$entry" | cut -d: -f6)
# A system account (NixOS gives people 1000 and up; never root): an agent is never a person.
if [ -z "$uid" ] || [ "$uid" -eq 0 ] || [ "$uid" -ge 1000 ] || [ "$home" != "/var/lib/$agent" ]; then
  echo "torq agent run: $agent is not an agent account (uid $uid, home $home)" >&2
  exit 2
fi
# `--hold-frozen` (torq agent run --share, ADR-051 3 step 2): the agent held still while torqcli, as the
# person, walks the directory being shared and sets its ACLs — a program of the agent's running then could
# swap a file for a link between the walk's look and its ACL. The person's agent service is frozen
# (systemd's freezer: each of its processes stopped where it is, the engine it runs and whatever that
# started included; they run as the agent, in the service's own control group, which is how they are told
# from a session at a terminal), and any other process of the agent's — another `torq agent run` — refuses
# the share, as one session at a time always did. A service that starts during the walk runs with every
# home hidden (modules/agent.nix): it cannot reach the directory. `frozen` said, it waits for its input to
# end (torqcli done with the walk, or gone however it went), then thaws — on every way out.
if [ "${1-}" = --hold-frozen ]; then
  unit="torq-agent@$person.service"
  frozen="" cgroup="" other="" claude=""
  # Thawed on every way out: tried three times; failing that, stopped — it is started by its socket,
  # so it comes back at the person's next ask, never left frozen for good. The exit code stays the
  # first thing that went wrong. (Run by the trap below.)
  # shellcheck disable=SC2329
  thaw() {
    rc=$?
    # From here no signal ends this: a second one arriving while the agent is being thawed (the terminal
    # hanging up just after torqcli was killed, most of all) would run `exit` again, inside this very trap,
    # and leave the agent frozen. Ignored, and so by `systemctl` and `sleep` below too. (Found by
    # tests/agent-service.nix failing one run in three, 2026-11-15.)
    trap '' INT TERM HUP PIPE
    [ -n "$frozen" ] || exit "$rc"
    for _ in 1 2 3; do
      if systemctl thaw -- "$unit"; then
        exit "$rc"
      fi
      sleep 1
    done
    echo "torq agent run: could not thaw $unit: stopping it (it starts again when next asked)" >&2
    systemctl stop -- "$unit" || echo "torq agent run: could not stop $unit either: systemctl stop $unit" >&2
    [ "$rc" -ne 0 ] || rc=1
    exit "$rc"
  }
  trap thaw EXIT
  trap 'exit 130' INT TERM HUP PIPE
  case "$(systemctl show -P ActiveState -- "$unit" 2>/dev/null || true)" in
    '' | inactive | failed) ;;
    *)
      frozen=1
      if ! systemctl freeze -- "$unit" || [ "$(systemctl show -P FreezerState -- "$unit")" != frozen ]; then
        echo "torq agent run: could not hold your agent ($unit) still: nothing shared" >&2
        exit 2
      fi
      cgroup=$(systemctl show -P ControlGroup -- "$unit")
      ;;
  esac
  # A process is the agent's if any of its uids (real, effective, saved, filesystem: the `Uid:` line of
  # its status) is the agent's — not by who owns its /proc entries: a process that makes itself
  # undumpable has them shown as root's.
  for p in /proc/[0-9]*; do
    uids=$(sed -n 's/^Uid:[[:space:]]*//p' -- "$p/status" 2>/dev/null) || continue
    mine=""
    for u in $uids; do
      [ "$u" != "$uid" ] || mine=1
    done
    [ -n "$mine" ] || continue
    cg=$(sed -n 's/^0:://p' -- "$p/cgroup" 2>/dev/null) || continue
    [ -n "$cg" ] || continue
    if [ -n "$cgroup" ] && { [ "$cg" = "$cgroup" ] || [ "${cg#"$cgroup"/}" != "$cg" ]; }; then
      continue
    fi
    # One of the agent's, outside its service: noted (the first found), and whether any of them is Claude Code
    # (told by a word of its command line: `claude`, or a path that ends so).
    [ -n "$other" ] || other=${p#/proc/}
    if [ -n "$({ tr '\0' '\n' < "$p/cmdline"; } 2>/dev/null | sed -n -e '/^claude$/p' -e '/\/claude$/p')" ]; then
      claude=1
    fi
  done
  if [ -n "$other" ]; then
    # Said for the person first (the usual one is Claude Code left open in another terminal); the detail after.
    detail="(Its process is $other, as $agent. One program at a time runs as your agent while a folder is shared with it.)"
    if [ -n "$claude" ]; then
      echo "Claude Code is already open as your agent in another terminal: close that one first. $detail" >&2
    else
      echo "A program is already running as your agent, in another terminal or left from earlier: close or end that one first. $detail" >&2
    fi
    exit 2
  fi
  echo frozen
  cat >/dev/null || true
  exit 0
fi
# Nothing runs as an agent while the fence that closes its network is not up (ADR-057,
# modules/model-proxy.nix): the account would reach the whole network, unrecorded.
if ! systemctl is-active --quiet torq-agent-network.service; then
  echo "torq agent run: the fence that closes your agent's network is not up, and nothing is run as your agent without it. An administrator can look: systemctl status torq-agent-network" >&2
  exit 2
fi
# And by the kernel's word, not only its unit's: the table loaded, its rule naming this account (a `nft flush
# ruleset` leaves the unit up and the account open).
if ! why=$(torq-agent-fence-check "$agent" 2>&1); then
  echo "torq agent run: $why" >&2
  exit 2
fi
# And never before the agent's home has its limit (ADR-060, modules/agent-home.nix): while torq-agent-homes runs
# (at a start it may be moving the home into a subvolume of its own), nothing runs as the agent; where a limit is
# set on btrfs and is not in place, nothing runs either, and the person is told why. Fail closed: nothing said
# yet is the same as not in place.
if [ "$(systemctl show -P ActiveState torq-agent-homes.service 2>/dev/null)" != active ]; then
  echo "torq agent run: your agent's home is being given its limit (torq-agent-homes has not finished), or that failed: nothing run. Try again in a moment; if it stays so, an administrator can read why: journalctl -u torq-agent-homes" >&2
  exit 2
fi
state=$(jq -r '.state // empty' "/run/torq-agent-home/$person.json" 2>/dev/null || true)
case "$state" in
  limited | unlimited) ;;
  *)
    why=$(jq -r '.why // empty' "/run/torq-agent-home/$person.json" 2>/dev/null | tr -cd '[:print:]' | head -c 600 || true)
    echo "torq agent run: your agent does not run: ${why:-TorqOS has not said whether its home has its limit (an administrator can read why: journalctl -u torq-agent-homes)}" >&2
    exit 2
    ;;
esac
share="" fd="" ifd=""
if [ "${1-}" = --share-fd ]; then
  fd=${2-} share=${3-}
  shift 3
fi
# `--instructions-fd <n>` (`claude` typed plainly): the person's standing instructions, as a file torqcli holds
# open, never as words of a command line (every account reads those, and sudo writes them to the journal). Copied
# below, as root, into a file the agent alone reads inside its sandbox (/run/torq-agent-instructions/standing.md),
# gone when the program ends.
if [ "${1-}" = --instructions-fd ]; then
  ifd=${2-}
  shift 2
  case "$ifd" in
    '' | *[!0-9]*) echo "torq-agent-run: --instructions-fd needs a descriptor number" >&2; exit 2 ;;
  esac
  # A file (not a pipe or a device, which could hold this forever), the person's own.
  if [ ! -f "/proc/self/fd/$ifd" ] || [ "$(stat -L -c %u "/proc/self/fd/$ifd")" != "$SUDO_UID" ]; then
    echo "torq-agent-run: descriptor $ifd is not a file of yours" >&2
    exit 2
  fi
fi
if [ "${1-}" = -- ]; then
  shift
fi
if [ $# -eq 0 ]; then
  set -- bash
fi
if [ -n "$share" ]; then
  person_uid=${SUDO_UID:?torq-agent-run: shares only for the person who ran sudo}
  case "$fd" in
    '' | *[!0-9]*) echo "torq-agent-run: --share-fd needs a descriptor number" >&2; exit 2 ;;
  esac
  link=/proc/self/fd/$fd
  # The open directory itself: a directory, the person's, and where it says it is.
  if [ ! -d "$link" ] || [ "$(stat -L -c %u "$link")" != "$person_uid" ] || [ "$(readlink "$link")" != "$share" ]; then
    echo "torq-agent-run: descriptor $fd is not $share, a directory of yours" >&2
    exit 2
  fi
  case "$share" in
    /home/*/*) ;;
    *) echo "torq-agent-run: shares a directory inside a home, not $share" >&2; exit 2 ;;
  esac
fi
rc=0
# (The inner script is single-quoted on purpose: its variables are its own arguments.)
# The shared directory bound, as root, and checked to be the one that was opened (a descriptor from
# another mount namespace cannot itself be bound); every home hidden around it; then the agent.
# All of it in a scope of its own (a transient unit of systemd's, a process of this one moved into it): out of the
# person's login session, so that nothing run as the agent is taken for the person at the machine by what
# decides by the session (polkit, logind; modules/agent.nix refuses the agents everything at polkit besides).
# In the agents' slice, which the fence binds: the fence stopped ends this too (modules/model-proxy.nix). This
# launcher waits outside it, to say so when that is why the program ended.
# (--expand-environment=no: systemd-run would otherwise read the inner script's ${…} as its own variables.)
# shellcheck disable=SC2016
systemd-run --scope --slice=torq-agents.slice --expand-environment=no --quiet --collect --description="$person's agent, run at a terminal (torq agent run)" -- \
  unshare --mount --propagation private -- bash -euo pipefail -c '
  share=$1 fd=$2 agent=$3 home=$4 ifd=$5
  shift 5
  # No descriptor reaches the agent but the ones named: sudo keeps every one below the highest
  # it is asked to keep (`-C`, which torqcli gives for the shared folder and the instructions), so whatever the
  # shell of the person left open below those would be here too (the security reader, 2026-11-17). Standard input,
  # output and error, the shared folder until it is bound and the instructions until they are copied stay; every
  # other is closed now, before anything is run as the agent. (Each run below opens 9 on its filter itself.)
  for open in /proc/self/fd/*; do
    n=${open##*/}
    case "$n" in
      0 | 1 | 2 | "$fd" | "$ifd") ;;
      *) eval "exec $n>&-" 2>/dev/null || true ;;
    esac
  done
  if [ -n "$share" ]; then
    # Bound by its name, on a staging point only root reaches; then checked to be the very directory
    # that was opened (device and inode): if a link on the way led elsewhere, nothing runs.
    stage=/run/torq-agent-stage
    mount --bind -- "$share" "$stage"
    # No set-id program runs from it, and no device node works, while the agent is in it. That holds in
    # the namespace of the agent only: the view the person has of the folder has no such mount, so what it
    # leaves set-id is made plain when it ends (below; the audit of M3, L2).
    mount -o remount,bind,nosuid,nodev -- "$stage"
    if [ "$(stat -c %d:%i "$stage")" != "$(stat -L -c %d:%i "/proc/self/fd/$fd")" ]; then
      echo "torq-agent-run: $share is not the directory that was opened (a link changed?): nothing run" >&2
      exit 2
    fi
    eval "exec $fd<&-"
  fi
  mount -t tmpfs -o mode=0755,nosuid,nodev torq-agent-homes /home
  if [ -n "$share" ]; then
    mkdir -p -- "$share"
    mount --move "$stage" "$share"
  fi
  # What the agent services keep (which conversation each person has, /var/lib/torq-agent-memory/<person>):
  # written by the service and, since it has the same uid, writable by the engine it runs (so the service trusts
  # nothing it finds there); hidden from every program run here (ADR-051 3, step 2) — made first, as
  # root, so that it is there to hide.
  mkdir -p -m 0755 /var/lib/torq-agent-memory
  # The credentials systemd gives units: hidden as well, made first so that it is there to hide.
  mkdir -p -m 0755 /run/credentials
  # The services that look a name up for anyone who asks (nscd, systemd-resolved): hidden too. A name
  # looked up is a message sent, and the network of the agent is closed, DNS included (ADR-057).
  mkdir -p -m 0755 /run/nscd /run/systemd/resolve
  # And avahi (mDNS, a name looked up on the local network for anyone who asks, where a desktop runs it): its own
  # socket hidden; its bus name is refused to the agents (modules/model-proxy.nix).
  mkdir -p -m 0755 /run/avahi-daemon
  # The standing instructions of the person (`claude` typed plainly): copied from the file torqcli holds open into
  # a place of this namespace alone (a tmpfs no other process of the machine sees, gone when this ends), as a file
  # of the agent, 0600. At most 32 KiB (torqcli sends at most 16 KiB and a line before them).
  if [ -n "$ifd" ]; then
    mkdir -p -m 0755 /run/torq-agent-instructions
    mount -t tmpfs -o mode=0755,size=1m,nosuid,nodev,noexec torq-agent-instructions /run/torq-agent-instructions
    given=/run/torq-agent-instructions/standing.md
    (umask 077 && head -c 32769 <&"$ifd" > "$given")
    eval "exec $ifd<&-"
    if [ "$(stat -c %s "$given")" -gt 32768 ]; then
      echo "torq agent run: your instructions for your agent are longer than 32 KiB: nothing run" >&2
      exit 2
    fi
    chown -- "$agent:$agent" "$given"
  fi
  # The sandbox, as the agent: every program the launcher runs as the agent runs in it (the link below too).
  # Its socket families too (unix, IPv4, IPv6, netlink, as the agent service allows): the filter is read from
  # descriptor 9, which each run below opens on it (/etc/torq/agent-socket-families.bpf, modules/agent.nix);
  # without it, bwrap runs nothing. And inside it, every program is started through torq-agent-scope (`$scope`
  # below, agent/src/scope), as the agent service is: Landlock scopes, no abstract unix socket and no signal but
  # its own (the sandbox shares the network namespace of the machine, where every abstract socket is). On a
  # kernel without those, it runs nothing, and says so.
  scope=$(command -v torq-agent-scope)
  sandbox=(setpriv --reuid "$agent" --regid "$agent" --init-groups --no-new-privs --inh-caps=-all --bounding-set=-all --
    bwrap --die-with-parent --unshare-pid --seccomp 9 --dev-bind / / --proc /proc
      --tmpfs /run/user --tmpfs /tmp --tmpfs /var/tmp --tmpfs /dev/shm --tmpfs /root --tmpfs /var/lib/torq-agent-memory --tmpfs /run/credentials
      --tmpfs /run/nscd --tmpfs /run/systemd/resolve --tmpfs /run/avahi-daemon
      --ro-bind /etc/torq/claude-code /etc/claude-code
      --clearenv
      --setenv HOME "$home" --setenv USER "$agent" --setenv LOGNAME "$agent"
      --setenv SHELL /run/current-system/sw/bin/bash
      --setenv PATH "/run/wrappers/bin:/etc/profiles/per-user/$agent/bin:/run/current-system/sw/bin"
      --setenv TERM "${TERM:-dumb}")
  # Where the model of the engine is and how a site is reached: the model proxy of TorqOS (ADR-057), told to
  # every program run here, one NAME=value a line. For Claude Code the settings bound above (/etc/claude-code)
  # say the same, and it cannot override those.
  while IFS="=" read -r name value; do
    sandbox+=(--setenv "$name" "$value")
  done < /etc/torq/agent-environment
  # The socket of the local model, where there is one (ADR-061): asked through the model proxy, which records it,
  # never directly. Its directory admits only its own account and the proxy, and is hidden here as well (it is there
  # from boot wherever a local model is set, modules/local-model.nix).
  if [ -d /run/torq-llm ]; then
    sandbox+=(--tmpfs /run/torq-llm)
  fi
  # TorqOS linked into the harnesses the owner enabled (torq agent harness; ADR-051 5 and 7): its MCP server and
  # skill in the settings of Claude Code, in the home of the agent — done as the agent in its sandbox (the
  # memory of the services and the credentials hidden), never as root, so nothing is written there with
  # privilege and no link there is followed but as the agent. Advice only: it failing leaves the tool without
  # the tools of TorqOS, and the tool runs all the same. (No apostrophe in this script: it is one
  # single-quoted word.)
  if jq -e ".harnesses | index(\"claude-code\")" /etc/torq/agent-harness.json >/dev/null 2>&1 && [ -x /run/current-system/sw/bin/torq-mcp ]; then
    "${sandbox[@]}" --chdir "$home" -- "$scope" -- /run/current-system/sw/bin/torq-mcp --link </dev/null 9</etc/torq/agent-socket-families.bpf \
      || echo "torq agent run: TorqOS is not linked into the settings of Claude Code this time (it runs without them)" >&2
  fi
  rc=0
  "${sandbox[@]}" --chdir "${share:-$home}" -- "$scope" -- "$@" 9</etc/torq/agent-socket-families.bpf || rc=$?
  # A set-id file the agent left in the folder would run as the agent outside the sandbox, later: its bits
  # are taken off. As the agent, not as root: the files are owned by the agent, and an owner may change
  # them. The folder belongs to the person, who could swap a folder in it for a link while this runs,
  # after find looks at a file and before chmod, which goes by the path again. As root, chmod would then
  # take the bits off whatever the link led to (the wrapper of sudo, say). As the agent, a link can lead
  # it only to what the agent could change anyway (the review of 2026-11-11, KNOWN-GAPS 6zz).
  if [ -n "$share" ]; then
    found=$(setpriv --reuid "$agent" --regid "$agent" --init-groups --no-new-privs \
      --inh-caps=-all --bounding-set=-all -- \
      find "$share" -xdev -user "$agent" -perm /6000 -type f -print -exec chmod ug-s {} + 2>/dev/null || true)
    [ -z "$found" ] || echo "torq agent run: set-id bits taken off what the agent left: $found" >&2
  fi
  exit "$rc"
' torq-agent-run "$share" "$fd" "$agent" "$home" "$ifd" "$@" || rc=$?
# Ended because the fence was stopped (the slice it binds ends every program in it): said, so that the person
# does not take it for the program failing by itself.
if [ "$rc" -ne 0 ] && ! systemctl is-active --quiet torq-agent-network.service; then
  echo "torq agent run: your agent's program was ended because the fence that closes its network was stopped (by an administrator, or because its rules could not be loaded). Nothing runs as your agent until it is back. An administrator can look: systemctl status torq-agent-network" >&2
fi
exit "$rc"
