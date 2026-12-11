# torq-agent-homes <home limit in bytes, or off> <memory limit in bytes> <agent account>:<person> …
# (modules/agent-home.nix, ADR-060). Run as root by torq-agent-homes.service, at each start of the machine and
# again when the configuration changes. For each person's agent, two places: its home, /var/lib/<agent account>,
# with `torq agent home limit`; and what its service keeps, /var/lib/torq-agent-memory/<person>, with a small
# limit of its own (the engine runs as the same account there, and can write it). Each is made a btrfs subvolume
# with that limit as its quota, or said why not, in /run/torq-agent-home/<person>.json (torq-wire's home.rs reads
# it). The agent's service and `torq agent run` do not start the agent until that file says the limit is in
# place, or that there is none to be had (`off`, or a file system that is not btrfs): fail closed.
#
# What it touches: only those two places, and its staging folder /var/lib/.torq-agent-homes (root's, 0700). Nothing
# of a person's.
#
# A place that is missing is made, a subvolume from the start (so it never needs to be converted). One that is an
# ordinary folder (a home made before this TorqOS) is converted, and only while the machine starts
# (`systemctl is-system-running`: starting) with nothing running as that agent, since nothing may run as an agent
# before this unit is done:
#   1. it is moved, in one step on the same disk, into the staging folder, where nothing of the agent's reaches it;
#   2. if the disk has no room for a second copy of it, it is moved back, and the agent does not run (said);
#   3. it is copied into a new subvolume (its own copy, never sharing the old one's blocks, so all of it is
#      counted), then `sync -f`, and a mark that the copy is whole is written and synced;
#   4. the subvolume is put in its place, and `sync -f /var/lib`;
#   5. the old tree is deleted, a subvolume inside it included.
# Stopped at any point, the next run (any run, not only at a start) finishes or undoes it, from what is in the
# staging folder: with the mark, the copy is whole (it is put in place if it is not yet, and the old tree is
# deleted); without it, the old tree is the one to keep (it is put back, and the part-made copy deleted).
#
# The limit is btrfs's own: the disk's quota groups, in their simple mode where no mode is on yet (Linux 6.7 and
# later), and the limit on each place's group. Writes past it fail (EDQUOT); deleting always works. With the limit
# `off`, no quota is turned on and nothing is made a subvolume.
home_limit=$1
memory_limit=$2
shift 2
dir=/run/torq-agent-home
staging=/var/lib/.torq-agent-homes

# While the machine starts (the agents' service and `torq agent run` wait for this unit, so nothing runs as an
# agent yet), a folder may be converted; at any other time it is said, and done at the next start.
booting=no
case "$(systemctl is-system-running 2>/dev/null || true)" in
  initializing | starting) booting=yes ;;
esac

log() { echo "torq-agent-homes: $*"; }

# say <person> <state> <why> [<where the kernel counts the home's use>]: what was made of the agent's places, for the
# person's programs and the agent's service. Every word here is this script's own (no quote, no backslash).
say() {
  local tmp="$dir/.$1.json" limit=0
  [ "$home_limit" = off ] || limit=$home_limit
  printf '{"state":"%s","limit":%s,"why":"%s","usage":"%s"}\n' "$2" "$limit" "$3" "${4-}" >"$tmp"
  chmod 0444 "$tmp"
  mv -f "$tmp" "$dir/$1.json"
  log "$1's agent: $2${3:+: $3}"
}

# Whether $1 is a btrfs subvolume's own folder (its first inode, 256: no other folder has it).
subvolume() {
  [ -d "$1" ] && [ ! -L "$1" ] && [ "$(stat -f -c %T "$1")" = btrfs ] && [ "$(stat -c %i "$1")" = 256 ]
}

# remove_tree <path>: a tree in the staging folder, deleted whole: every subvolume inside it first, deepest first,
# then itself (a subvolume, or a folder).
remove_tree() {
  local s
  if [ -L "$1" ] || { [ -e "$1" ] && [ ! -d "$1" ]; }; then
    rm -f -- "$1"
    return
  fi
  [ -d "$1" ] || return 0
  while IFS= read -r -d '' s; do
    btrfs -q subvolume delete "$s" || return 1
  done < <(find "$1" -mindepth 1 -depth -type d -inum 256 -print0)
  if subvolume "$1"; then
    btrfs -q subvolume delete "$1"
  else
    rm -rf -- "$1"
  fi
}

# empty <path>: whether it is a folder with nothing in it (as the service's own StateDirectory makes one).
empty() {
  [ -d "$1" ] && [ ! -L "$1" ] && [ -z "$(find "$1" -mindepth 1 -maxdepth 1 -print -quit)" ]
}

# recover <name> <path>: a conversion an earlier run did not finish, finished or undone. 0: nothing left.
recover() {
  local old=$staging/$1 new=$staging/$1.new copied=$staging/$1.copied
  if [ -e "$copied" ]; then
    # The copy is whole (synced before the mark was written): it is the one to keep.
    if [ -d "$new" ]; then
      if empty "$2"; then remove_tree "$2" || return 1; fi
      if [ -e "$2" ] || [ -L "$2" ]; then
        log "$2 and the whole copy of it ($new) are both there: left as they are"
        return 1
      fi
      if ! { mv -T -- "$new" "$2" && sync -f "$(dirname -- "$2")"; }; then return 1; fi
      log "$2: the copy an earlier start made put in its place"
    fi
    if ! { remove_tree "$old" && rm -f -- "$copied" && sync -f "$staging"; }; then return 1; fi
  else
    # The copy is not whole: the old tree is the one to keep.
    remove_tree "$new" || return 1
    if [ -e "$old" ] || [ -L "$old" ]; then
      if empty "$2"; then remove_tree "$2" || return 1; fi
      if [ -e "$2" ] || [ -L "$2" ]; then
        log "$2 and the folder an earlier start moved aside ($old) are both there: left as they are"
        return 1
      fi
      if ! { mv -T -- "$old" "$2" && sync -f "$(dirname -- "$2")"; }; then return 1; fi
      log "$2: put back as it was, from where an earlier start had moved it"
    fi
  fi
}

# convert <name> <path>: the folder at <path> made a subvolume of its own with all it holds (above). 0: done;
# 2: no room on the disk; 1: anything else. Either way but 0, the folder is back where it was.
convert() {
  local old=$staging/$1 new=$staging/$1.new copied=$staging/$1.copied need free
  mv -T -- "$2" "$old" || return 1
  # Room for the copy: what it holds (each file at its whole length, so never less than the copy takes), and a
  # margin of a tenth and 256 MiB.
  need=$(du -s -B1 --apparent-size -- "$old" | cut -f1) || need=""
  free=$(df -B1 --output=avail -- "$staging" | tail -n 1 | tr -d ' ') || free=""
  if [ -z "$need" ] || [ -z "$free" ] || [ $((need + need / 10 + 268435456)) -gt "$free" ]; then
    log "$2: holds ${need:-?} bytes, the disk has ${free:-?} free: no room to copy it"
    mv -T -- "$old" "$2"
    return 2
  fi
  if ! { btrfs -q subvolume create "$new" && chown --reference="$old" -- "$new" && chmod --reference="$old" -- "$new" && cp -a --reflink=never -- "$old/." "$new/" && sync -f "$new"; }; then
    log "$2: could not be copied into a subvolume of its own (above: why); put back as it was"
    remove_tree "$new"
    mv -T -- "$old" "$2"
    return 1
  fi
  if ! { touch -- "$copied" && sync -f "$staging"; }; then return 1; fi
  if ! { mv -T -- "$new" "$2" && sync -f "$(dirname -- "$2")"; }; then return 1; fi
  if ! { remove_tree "$old" && rm -f -- "$copied" && sync -f "$staging"; }; then log "$old (the old folder of $2) could not be deleted; the next run deletes it"; fi
  log "$2: made a subvolume of its own, with all it held"
}

# place <name> <path> <limit in bytes> <account>: the place made, or converted, with its limit. Its outcome in
# `state` (limited, unlimited, blocked) and `why`; where the kernel counts its use in `usage`.
place() {
  local name=$1 path=$2 limit=$3 account=$4 fs id disk rc
  state=blocked why="" usage=""
  if ! recover "$name" "$path"; then
    why="an earlier start left it half made, in $staging. An administrator can read why: journalctl -u torq-agent-homes"
    return
  fi
  [ -d "$(dirname -- "$path")" ] || mkdir -m 0755 -- "$(dirname -- "$path")" || { why="its folder could not be made. An administrator can read why: journalctl -u torq-agent-homes"; return; }
  if [ -L "$path" ] || { [ -e "$path" ] && [ ! -d "$path" ]; }; then
    why="$path is not a folder. An administrator can look at it"
    return
  fi
  fs=$(stat -f -c %T -- "$(dirname -- "$path")") || fs=unknown
  if [ "$home_limit" = off ] || [ "$fs" != btrfs ]; then
    if [ ! -d "$path" ]; then
      install -d -m 0700 -o "$account" -g "$account" -- "$path" || { why="it could not be made. An administrator can read why: journalctl -u torq-agent-homes"; return; }
    fi
    state=unlimited
    if [ "$home_limit" = off ]; then
      why="the limit is off (torq agent home limit off)"
    else
      why="the disk it is on is $fs, and TorqOS can limit an agent's home only on btrfs, the file system TorqOS installs"
    fi
    return
  fi
  # The disk's quota groups: in simple mode, where none are on (a mode already on, the owner's, is kept).
  if ! btrfs qgroup show "$(dirname -- "$path")" >/dev/null 2>&1; then
    if ! btrfs quota enable --simple "$(dirname -- "$path")"; then
      why="the disk's quotas could not be turned on. An administrator can read why: journalctl -u torq-agent-homes, or turn the limit off (torq agent home limit off)"
      return
    fi
  fi
  if [ ! -e "$path" ]; then
    btrfs -q subvolume create "$path" || { why="it could not be made a subvolume. An administrator can read why: journalctl -u torq-agent-homes"; return; }
    log "$path: made, a subvolume of its own"
  elif ! subvolume "$path"; then
    if [ "$booting" != yes ] || pgrep -u "$account" >/dev/null; then
      why="it becomes a subvolume of its own, with its limit, at the machine's next start, and until then your agent does not run. An administrator restarts the machine, or turns the limit off (torq agent home limit off)"
      return
    fi
    rc=0
    convert "$name" "$path" || rc=$?
    case "$rc" in
      0) ;;
      2)
        why="the disk has no room for a second copy of it while it is made a subvolume of its own, so it was left as it was, and your agent does not run. An administrator can make room on the disk (show system storage) and restart the machine, or turn the limit off (torq agent home limit off)"
        return
        ;;
      *)
        why="it could not be copied into a subvolume of its own (a path in it too long is one reason), so it was left as it was, and your agent does not run. An administrator can read why (journalctl -u torq-agent-homes), move what cannot be copied out of $path and restart the machine, or turn the limit off (torq agent home limit off)"
        return
        ;;
    esac
  fi
  if ! { chown -- "$account:$account" "$path" && chmod 0700 -- "$path"; }; then why="its owner could not be set. An administrator can read why: journalctl -u torq-agent-homes"; return; fi
  if ! btrfs qgroup limit "$limit" "$path"; then
    why="its limit could not be set. An administrator can read why: journalctl -u torq-agent-homes, or turn the limit off (torq agent home limit off)"
    return
  fi
  # Where the kernel counts what it holds, for everyone to read (none found: the limit holds all the same).
  id=$(btrfs inspect-internal rootid "$path") || id=""
  disk=$(findmnt -n -o UUID -T "$path") || disk=""
  usage=/sys/fs/btrfs/$disk/qgroups/0_$id
  if [ -z "$id" ] || [ -z "$disk" ] || [ ! -r "$usage/referenced" ]; then
    usage=""
  fi
  state=limited
}

install -d -m 0700 -o root -g root -- "$staging"
for pair in "$@"; do
  agent=${pair%%:*}
  person=${pair#*:}
  place "$agent" "/var/lib/$agent" "$home_limit" "$agent"
  home_state=$state home_why=$why home_usage=$usage
  place "$agent.memory" "/var/lib/torq-agent-memory/$person" "$memory_limit" "$agent"
  # Sign-ins a coding tool left in the agent's home when it was run as the agent (before ADR-064): the person's
  # Claude subscription, opencode's keys. Nothing runs them as the agent any more, and a command the agent runs could
  # read and use them (the security reader, 2026-12-10). Deleted as the agent, never as root, so that no link it made
  # leads the deletion anywhere but its own files.
  if [ -d "/var/lib/$agent" ]; then
    setpriv --reuid "$agent" --regid "$agent" --init-groups --no-new-privs --inh-caps=-all --bounding-set=-all -- \
      rm -f -- "/var/lib/$agent/.claude/.credentials.json" "/var/lib/$agent/.local/share/opencode/auth.json" "/var/lib/$agent/.config/opencode/auth.json" \
      || log "$agent: a coding tool's old sign-in in its home could not be deleted"
  fi
  if [ "$home_state" = blocked ]; then
    say "$person" blocked "your agent's home (/var/lib/$agent): $home_why"
  elif [ "$state" = blocked ]; then
    say "$person" blocked "what your agent's service keeps (/var/lib/torq-agent-memory/$person): $why"
  elif [ "$home_state" = limited ]; then
    say "$person" limited "" "$home_usage"
  else
    say "$person" unlimited "$home_why"
  fi
done
# Nothing else left in the staging folder by an earlier run (a person no longer here, say): said, not deleted.
for left in "$staging"/*; do
  [ -e "$left" ] || continue
  case "${left##*/}" in
    *.copied | *.new)
      name=${left##*/}
      name=${name%.*}
      ;;
    *) name=${left##*/} ;;
  esac
  name=${name%.memory}
  case " $* " in *" $name:"*) ;; *) log "$left is left from an earlier run, for an agent this machine no longer has; an administrator can delete it" ;; esac
done
