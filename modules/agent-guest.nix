# The system each project's micro-VM runs (ADR-062 2): one for every project and person, so that adding a project
# builds nothing; what differs between projects is given to the VM when it starts (agent/src/project): the folder
# it is shared, and the path the guest mounts it at, which is the folder's own path on the host.
#
# What it is:
# - microvm.nix's guest module (its kernel, its initrd, the store overlay), run by cloud-hypervisor, which TorqOS's
#   launcher starts as the person's agent account (torq-project-vm, agent/src/project);
# - the host's /nix/store read-only (virtiofs, tag `ro-store`) under a writable overlay on a disk of the VM's own
#   (label `torq-store`), and /var on another (label `torq-var`): what the agent installs there stays the VM's,
#   between its starts, and never reaches the host; `/` is memory;
# - the project's folder (virtiofs, tag `project`) mounted at the path the host gives it, as the systemd
#   credential `torq.folder` (from SMBIOS: cloud-hypervisor's `oem_strings`), so that paths in the project, in its
#   build outputs and in what the harness says, are the same inside and out;
# - no network device: what it reaches, it reaches through the host's model proxy, over vsock (ADR-062 4, next);
# - root inside: the agent installs what it needs there (nix-ld, so prebuilt programs run).
{ config, lib, pkgs, ... }:

let
  cfg = config.torq.agent;
  system = pkgs.stdenv.hostPlatform.system;
  guestModule = { pkgs, lib, ... }: {
    imports = [ cfg.microvmModule ];
    nixpkgs.hostPlatform = system;
    system.stateVersion = lib.trivial.release;
    networking.hostName = "project";
    networking.useDHCP = false;

    microvm.hypervisor = "cloud-hypervisor";
    # The guest's vsock address: the host is 2 (the launcher listens there for its readiness, and later serves
    # the model proxy and a session's terminal).
    microvm.vsock.cid = 3;
    microvm.shares = [ { proto = "virtiofs"; tag = "ro-store"; source = "/nix/store"; mountPoint = "/nix/.ro-store"; } ];
    microvm.writableStoreOverlay = "/nix/.rw-store";
    # Made, sparse and formatted, by the launcher at the VM's first start; their size is the most each may hold.
    microvm.volumes = [
      { image = "store.img"; label = "torq-store"; mountPoint = "/nix/.rw-store"; size = 65536; autoCreate = false; }
      { image = "var.img"; label = "torq-var"; mountPoint = "/var"; size = 65536; autoCreate = false; }
    ];

    # The project's folder, at its own path: the path is the launcher's credential `torq.folder` (base64, so that
    # any folder's name passes); the share is the launcher's virtiofsd, as the person's agent.
    systemd.services.torq-project-folder = {
      description = "The project's folder, at its own path";
      wantedBy = [ "multi-user.target" ];
      after = [ "systemd-modules-load.service" ];
      unitConfig.DefaultDependencies = false;
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        ImportCredential = "torq.folder";
      };
      path = [ pkgs.util-linux pkgs.coreutils ];
      script = ''
        folder=$(cat "$CREDENTIALS_DIRECTORY/torq.folder")
        mkdir -p "$folder"
        mount -t virtiofs project "$folder"
      '';
    };

    # Prebuilt programs run (npm's native modules, wheels, rustup, Playwright's browsers).
    programs.nix-ld.enable = true;
    environment.systemPackages = with pkgs; [ git coreutils bashInteractive socat ];
    documentation.enable = false;
  };
  guest = import (pkgs.path + "/nixos/lib/eval-config.nix") { system = null; modules = [ guestModule ] ++ cfg.guestModules; };
  g = guest.config;
in
{
  options.torq.agent.microvmModule = lib.mkOption {
    type = lib.types.deferredModule;
    internal = true;
    description = "microvm.nix's guest module (set by the TorqOS flake).";
  };

  options.torq.agent.guestModules = lib.mkOption {
    type = lib.types.listOf lib.types.deferredModule;
    internal = true;
    default = [ ];
    description = "More of the project VMs' system (a test's stand-ins; later, the harnesses').";
  };

  options.torq.agent.guest = lib.mkOption {
    type = lib.types.attrs;
    internal = true;
    readOnly = true;
    default = {
      inherit (g.system.build) toplevel;
      kernel = "${g.microvm.kernel.dev}/vmlinux";
      initrd = "${g.system.build.initialRamdisk}/${g.system.boot.loader.initrdFile}";
      # As microvm.nix's own runner says it (lib/runners/cloud-hypervisor.nix), the console on the serial line.
      cmdline = "earlyprintk=ttyS0 console=ttyS0 reboot=t panic=-1 ${toString g.microvm.kernelParams}";
      volumes = map (v: { inherit (v) image label size; }) g.microvm.volumes;
    };
    description = "The project VMs' system: what the launcher starts (/etc/torq/agent-guest.json).";
  };
}
