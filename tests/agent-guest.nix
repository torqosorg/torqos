# A project's micro-VM (ADR-062 2), as torq-project-vm starts it: the guest TorqOS builds (modules/agent-guest.nix),
# run by cloud-hypervisor with the host's store and a project's folder each served by a virtiofsd of its own.
#
# Run from a build, not inside a VM test: on the check host (itself a VM) a VM inside a test's VM is a third level
# down, and too slow to start (tried, 2026-11-30); here it is the second, as a VM test's own machine is. What the
# host does around it (who starts it, as whom, for which folder) is tests/agent-projects.nix's.
#
# The claims, each failing if its part is taken out:
# - the project's folder is mounted in the guest at its own path on the host, a space in it included (the path
#   reaches the guest as the credential `torq.folder`), and what the guest writes there is in the folder;
# - the VM's own disks are made at its first start and kept: what it put on its /var is there at its next start;
# - virtiofsd serves each share in its own namespace sandbox (`--sandbox=namespace`), here, unprivileged.
# - its one way out: a request through the guest's forwarder (127.0.0.1:7801) reaches, over vsock, what the host gives
#   as the model proxy (`--proxy`; here a stand-in that writes down what reaches it).
{ pkgs, self }:

let
  system = pkgs.stdenv.hostPlatform.system;
  # The guest, with what this test has it do once it has booted: say what it sees, then power off.
  testGuest = { pkgs, ... }: {
    systemd.services.torq-guest-test = {
      wantedBy = [ "multi-user.target" ];
      after = [ "torq-project-folder.service" "var.mount" "torq-proxy-forward.service" ];
      requires = [ "torq-project-folder.service" ];
      serviceConfig = { Type = "oneshot"; ImportCredential = "torq.folder"; };
      path = [ pkgs.coreutils pkgs.systemd pkgs.curl ];
      script = ''
        folder=$(cat "$CREDENTIALS_DIRECTORY/torq.folder")
        if [ -e /var/torq-guest-mark ]; then
          echo kept > "$folder/second-start"
        else
          echo first > /var/torq-guest-mark
          echo "seen at $folder" > "$folder/from-guest"
          # Its way out: through the forwarder, over vsock, to what the host gave as the proxy.
          curl -s -m 20 -x http://127.0.0.1:7801 https://example.org/ > /dev/null || true
        fi
        systemctl poweroff
      '';
    };
  };
  guest = (self.lib.mkSystem {
    inherit system;
    modules = [ { torq.user = "dev"; torq.agent.guestModules = [ testGuest ]; } ];
  }).config.torq.agent.guest;
  description = pkgs.writeText "agent-guest.json" (builtins.toJSON guest);
  agent = self.packages.${system}.torq-agent;
  # The guest's store, as one folder: a build's /nix/store is many mounts (one a path), which virtiofsd's sandbox
  # does not carry into its namespace; a machine's is one, and is given as it is.
  closure = pkgs.closureInfo { rootPaths = [ guest.toplevel guest.kernel guest.initrd ]; };
in
pkgs.runCommand "torq-agent-guest-test" {
  requiredSystemFeatures = [ "kvm" ];
  nativeBuildInputs = [ pkgs.coreutils pkgs.socat ];
  TORQ_VIRTIOFSD = pkgs.lib.getExe pkgs.virtiofsd;
  TORQ_CLOUD_HYPERVISOR = "${pkgs.cloud-hypervisor}/bin/cloud-hypervisor";
  TORQ_MKFS_EXT4 = "${pkgs.e2fsprogs}/bin/mkfs.ext4";
} ''
  folder="$TMPDIR/My Project"
  state="$TMPDIR/state"
  mkdir -p "$folder" "$state" "$TMPDIR/store"
  # The model proxy, standing in: what reaches it, written down, and a refusal answered.
  socat UNIX-LISTEN:"$TMPDIR/proxy.sock",fork SYSTEM:"head -n 1 >> $TMPDIR/proxy-got; printf 'HTTP/1.1 403 Forbidden\\r\\ncontent-length: 0\\r\\n\\r\\n'" &
  xargs -a ${closure}/store-paths cp -a -t "$TMPDIR/store"
  start() {
    timeout 900 ${agent}/bin/torq-project-vm --guest ${description} --folder "$folder" --state "$state" --memory 1024 --cpus 1 --store "$TMPDIR/store" --proxy "$TMPDIR/proxy.sock" \
      > "$TMPDIR/vm-$1.log" 2>&1 || { echo "start $1: the VM did not end well"; tr -d "\r" < "$TMPDIR/vm-$1.log" | grep -av "^[[:space:]]*$" | tail -60; exit 1; }
  }
  t=$(date +%s)
  start 1
  echo "first start: $(( $(date +%s) - t )) s"
  grep -qx "seen at $folder" "$folder/from-guest" || { echo "the folder was not at its own path in the guest"; cat "$folder/from-guest" || true; exit 1; }
  for img in store.img var.img; do test -s "$state/$img" || { echo "$img was not made"; exit 1; }; done
  grep -q "CONNECT example.org:443" "$TMPDIR/proxy-got" || { echo "the guest's way out did not reach the proxy"; cat "$TMPDIR/proxy-got" || true; exit 1; }
  t=$(date +%s)
  start 2
  echo "second start: $(( $(date +%s) - t )) s"
  grep -qx kept "$folder/second-start" || { echo "what the VM put on its own disk was not kept"; exit 1; }
  touch $out
''
