# torq-agent-homes <limit in bytes> <agent account>:<person> … (modules/agent-home.nix, ADR-060): each agent's
# home a btrfs subvolume of its own with that limit, and what was made of each said in
# /run/torq-agent-home/<person>.json (torq-wire's home.rs reads it). Run as root by torq-agent-homes.service, at
# each start of the machine (before anyone can log in) and again when the configuration changes.
#
# What it touches: only /var/lib/<agent account> (the agent's home) and, while a home is made a subvolume, the
# copy beside it, /var/lib/.<agent account>.new. Nothing of a person's. A home is made a subvolume only while the
# machine starts and nothing runs as that agent; any other time it is said, and done at the next start.
#
# The limit is btrfs's own: the disk's quota groups, in their simple mode where no mode is on yet (Linux 6.7 and
# later: each subvolume's use counted as it is written, at little cost), and the limit on the home's group.
# Writes past it fail (EDQUOT); deleting always works. Nothing else on the disk has a limit: only the agents'
# homes do.
limit=$1
shift
dir=/run/torq-agent-home

# While the machine starts, before anyone logs in (this unit runs before systemd-user-sessions.service).
booting=no
systemctl is-active --quiet systemd-user-sessions.service || booting=yes

# say <person> <state> <why> [<where the kernel counts its use>]: what was made of the home, for the person's
# programs and the agent's service. Every word here is this script's own.
say() {
  local tmp="$dir/.$1.json"
  printf '{"state":"%s","limit":%s,"why":"%s","usage":"%s"}\n' "$2" "$limit" "$3" "${4-}" >"$tmp"
  chmod 0444 "$tmp"
  mv -f "$tmp" "$dir/$1.json"
  echo "torq-agent-homes: $1's agent: $2${3:+: $3}"
}

# Whether $1 is a btrfs subvolume's own folder (its first inode, 256: no other folder has it).
subvolume() {
  [ "$(stat -f -c %T "$1")" = btrfs ] && [ "$(stat -c %i "$1")" = 256 ]
}

# remove <path>: the copy beside a home, left by a start that ended part way: a subvolume deleted whole, a
# folder removed without leaving its file system (a subvolume inside it is another).
remove() {
  if subvolume "$1"; then
    btrfs -q subvolume delete "$1"
  else
    rm -rf --one-file-system -- "$1"
  fi
}

# convert <agent> <home>: the home made a subvolume of its own, with all it holds. A new subvolume beside it,
# the same owner and mode; everything copied into it (its own copy, never sharing the old one's blocks, so all
# of it is counted against the limit); the two swapped in one step (renameat2's exchange); the old one deleted.
# Stopped at any point, the next start finds the copy beside the home and deletes it: before the swap it is the
# part-made copy, after it the old folder, whose all is in the home.
convert() {
  local new=/var/lib/.$1.new
  if [ -e "$new" ] || [ -L "$new" ]; then
    remove "$new" || return 1
  fi
  btrfs -q subvolume create "$new" || return 1
  if ! { chown --reference="$2" "$new" && chmod --reference="$2" "$new" && cp -a --reflink=never -- "$2/." "$new/"; }; then
    btrfs -q subvolume delete "$new"
    return 1
  fi
  mv -T --exchange -- "$new" "$2" || { btrfs -q subvolume delete "$new"; return 1; }
  remove "$new" || echo "torq-agent-homes: $new (the old folder of $1's home) could not be deleted; it is deleted at the next start" >&2
}

for pair in "$@"; do
  agent=${pair%%:*}
  person=${pair#*:}
  home=/var/lib/$agent
  if [ -L "$home" ] || [ ! -d "$home" ]; then
    say "$person" unlimited "its home, $home, is not a folder"
    continue
  fi
  fs=$(stat -f -c %T "$home") || fs="unknown"
  if [ "$fs" != btrfs ]; then
    say "$person" unlimited "the disk it is on is $fs, and TorqOS can limit an agent's home only on btrfs, the file system TorqOS installs"
    continue
  fi
  # The disk's quota groups: in simple mode, where none are on (a mode already on, the owner's, is kept).
  if ! btrfs qgroup show "$home" >/dev/null 2>&1; then
    if ! btrfs quota enable --simple "$home"; then
      say "$person" unlimited "the disk's quotas could not be turned on (an administrator can read why: journalctl -u torq-agent-homes)"
      continue
    fi
  fi
  if ! subvolume "$home"; then
    if [ "$booting" = yes ] && ! pgrep -u "$agent" >/dev/null; then
      if ! convert "$agent" "$home"; then
        say "$person" unlimited "its home could not be made a subvolume of its own (an administrator can read why: journalctl -u torq-agent-homes)"
        continue
      fi
    else
      say "$person" later "its home becomes a subvolume of its own, with its limit, when the machine next starts"
      continue
    fi
  fi
  if ! btrfs qgroup limit "$limit" "$home"; then
    say "$person" unlimited "the limit could not be set (an administrator can read why: journalctl -u torq-agent-homes)"
    continue
  fi
  # Where the kernel counts what the home holds, for everyone to read (none found: the limit holds all the same,
  # and the person is told its use could not be read).
  id=$(btrfs inspect-internal rootid "$home") || id=""
  disk=$(findmnt -n -o UUID -T "$home") || disk=""
  usage=/sys/fs/btrfs/$disk/qgroups/0_$id
  [ -n "$id" ] && [ -n "$disk" ] && [ -r "$usage/referenced" ] || usage=""
  say "$person" limited "" "$usage"
done
