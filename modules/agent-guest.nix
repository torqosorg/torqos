# The system each project's micro-VM runs (ADR-062 2): one for every project and person, so that adding a project
# builds nothing; what differs between projects is given to the VM when it starts (agent/src/project): the folder
# it is shared, and the path the guest mounts it at, which is the folder's own path on the host.
#
# What it is:
# - microvm.nix's guest module (its kernel, its initrd, the store overlay), run by cloud-hypervisor, which TorqOS's
#   launcher starts as the account of that person's projects (torq-project-vm, agent/src/project; the account: below);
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
    # any folder's name passes); the share is the launcher's virtiofsd, as the account of the person's projects.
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

    # Its one way out (ADR-062 4): the model proxy, at the address the agents know (127.0.0.1:7801), carried over
    # vsock to the host, where the proxy names the project by this VM's unit (never by what is said here).
    systemd.services.torq-proxy-forward = {
      description = "The model proxy, at 127.0.0.1:7801, over vsock to the host";
      wantedBy = [ "multi-user.target" ];
      serviceConfig = {
        ExecStart = "${pkgs.socat}/bin/socat TCP-LISTEN:7801,bind=127.0.0.1,fork,reuseaddr VSOCK-CONNECT:2:7801";
        Restart = "always";
      };
    };
    networking.proxy = { default = "http://127.0.0.1:7801"; noProxy = "127.0.0.1,localhost"; };

    # A session's terminal (ADR-062 10): SSH on vsock port 22 (systemd's ssh generator makes sshd's socket there, in a
    # VM: microvm.nix's `vsock.ssh`), which the host reaches only through the launcher's bridge, root by a key made
    # at each start (the credential `torq.ssh`, its public half): no password, no other way in.
    microvm.vsock.ssh.enable = true;
    services.openssh.settings = { PasswordAuthentication = false; KbdInteractiveAuthentication = false; PermitRootLogin = "prohibit-password"; };
    systemd.services.torq-session-key = {
      description = "The key of this start's sessions";
      wantedBy = [ "multi-user.target" ];
      before = [ "sshd-vsock.socket" "sshd.service" ];
      unitConfig.DefaultDependencies = false;
      serviceConfig = { Type = "oneshot"; RemainAfterExit = true; ImportCredential = "torq.ssh"; };
      script = ''
        install -d -m 700 /root/.ssh
        install -m 600 "$CREDENTIALS_DIRECTORY/torq.ssh" /root/.ssh/authorized_keys
      '';
    };

    # Prebuilt programs run (npm's native modules, wheels, rustup, Playwright's browsers).
    programs.nix-ld.enable = true;
    environment.systemPackages = with pkgs; [ git coreutils bashInteractive socat ];
    documentation.enable = false;
  };
  # The guest's own NixOS, from the evaluator the flake hands over (its nixpkgs, the host's), so that this module
  # reaches no nixpkgs of its own: what the `free` check would miss (ADR-039).
  guest = cfg.nixosSystem { modules = [ guestModule ] ++ cfg.guestModules; };
  g = guest.config;
  # Where a harness is enabled: each person's projects can be started, each in its VM.
  served = lib.any (h: h.enable) (lib.attrValues cfg.projects.harness);
  # The account a person's projects' VMs run as (ADR-062, amended 2026-12-18): `torq-project-<person>`, never the
  # person's agent's (`torq-agent-<person>`). The person's agent answers to whatever its model was last told; were
  # the VMs its own account's, it would read their disks, use each start's key and be root in them: the project's
  # folder without its person's yes, and the web, which projects have and it has not (the audit of 2026-12-18, M1).
  # An account's name is at most 31 characters on NixOS: `torq-project-` and a name of at most 18.
  projectOf = person: "torq-project-${person}";
  nameLimit = 18;
  fits = p: lib.stringLength (projectOf p) <= 31;
  accounts = lib.listToAttrs (map (p: lib.nameValuePair (projectOf p) p) (lib.filter fits cfg.people));
  noShell = "${pkgs.shadow}/bin/nologin";
in
{
  options.torq.agent.projectAccounts = lib.mkOption {
    type = lib.types.attrsOf lib.types.str;
    internal = true;
    readOnly = true;
    default = lib.optionalAttrs served accounts;
    description = "Each account a person's projects' VMs run as (`torq-project-<person>`) and that person, where a harness is enabled: whom the model proxy serves on its socket for projects, and whom the fence, polkit and the system bus refuse.";
  };

  options.torq.agent.microvmModule = lib.mkOption {
    type = lib.types.deferredModule;
    internal = true;
    description = "microvm.nix's guest module (set by the TorqOS flake).";
  };

  options.torq.agent.nixosSystem = lib.mkOption {
    type = lib.types.functionTo lib.types.raw;
    internal = true;
    description = "How a project VM's guest system is evaluated (set by the TorqOS flake): the host's nixpkgs, not a second one (ADR-039).";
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
    default = {
      inherit (g.system.build) toplevel;
      kernel = "${g.microvm.kernel.dev}/vmlinux";
      initrd = "${g.system.build.initialRamdisk}/${g.system.boot.loader.initrdFile}";
      # As microvm.nix's own runner says it (lib/runners/cloud-hypervisor.nix), the console on the serial line.
      cmdline = "earlyprintk=ttyS0 console=ttyS0 reboot=t panic=-1 ${toString g.microvm.kernelParams}";
      volumes = map (v: { inherit (v) image label size; }) g.microvm.volumes;
    };
    description = "The project VMs' system: what the launcher starts (/etc/torq/agent-guest.json; a VM test's stand-in).";
  };

  options.torq.agent.projectPrograms = lib.mkOption {
    type = lib.types.attrsOf lib.types.str;
    internal = true;
    description = "The programs a project's VM runs, by their store paths (a VM test puts a stand-in for cloud-hypervisor here).";
  };

  # Where a harness is enabled: each person's projects can be started, each in its VM, as the account of their projects.
  config = lib.mkIf served {
    assertions = map (p: {
      assertion = fits p;
      message = "torq.agent.projects.harness: ${projectOf p} (the account ${p}'s projects' VMs run as) is longer than an account's and its group's name may be (31 characters on NixOS): ${p} is too long a name to have projects (at most ${toString nameLimit} characters). Take ${p} out of `torq agent people`, or leave the harnesses off.";
    }) cfg.people
    # root's unit before alice's VMs is torq-project-prepare-alice@; the VMs of a person named prepare-alice would be
    # torq-project-prepare-alice@ too, and one would replace the other (the audit of 2026-12-18, its note 2).
    ++ map (p: {
      assertion = !(lib.hasPrefix "prepare-" p);
      message = "torq.agent.projects.harness: ${p} begins `prepare-`, and the unit of ${p}'s projects' VMs (torq-project-${p}@) would have the name of the unit that prepares another person's (torq-project-prepare-<person>@): ${p} cannot have projects. Take ${p} out of `torq agent people`, or leave the harnesses off.";
    }) cfg.people
    # Each such account is what it is said to be, whatever else the configuration says of it, as the checker's and
    # the proxy's are (modules/broker.nix, modules/model-proxy.nix): each line is one way it could become more
    # (tests/agent-assertions.nix). Its unit is given `kvm` for the hypervisor's one device; the account has no group.
    ++ lib.mapAttrsToList (account: person: {
      assertion = let u = config.users.users.${account}; nix = config.nix.settings; in
        u.isSystemUser && !u.isNormalUser && u.group == account && u.extraGroups == [ ]
        && lib.all (g: !(builtins.elem account g.members)) (lib.attrValues config.users.groups)
        # No one else is in its group: by the group's members, by another account's groups, or as that account's own.
        && config.users.groups.${account}.members == [ ]
        && lib.all (n: !(builtins.elem account config.users.users.${n}.extraGroups)) (lib.attrNames config.users.users)
        && lib.all (n: n == account || config.users.users.${n}.group != account) (lib.attrNames config.users.users)
        # Never one the Nix daemon serves: by its name, by its group, or as everyone.
        && lib.all (t: !(builtins.elem t (nix.trusted-users or [ ])) && !(builtins.elem t (nix.allowed-users or [ ]))) [ account "@${account}" "*" ]
        && u.hashedPassword == "!" && u.password == null && u.hashedPasswordFile == null
        && u.initialPassword == null && u.initialHashedPassword == null
        && u.shell == noShell && u.home == "/var/empty" && !u.createHome && u.linger == false
        && u.openssh.authorizedKeys.keys == [ ] && u.openssh.authorizedKeys.keyFiles == [ ];
      message = "users.users.${account}: the account ${person}'s projects' VMs run as (ADR-062) is a system account in its own group and no other, alone in that group, with no password, no shell, no home, no SSH key and no user manager, and never one the Nix daemon serves (nix.settings.trusted-users and allowed-users name neither it, nor its group, nor `*`): what runs in a project's VM is the project's code.";
    }) cfg.projectAccounts;

    # Static system users (the proxy names a project's VM by its uid, from /etc/passwd): no password, no shell, no
    # home, no group but its own. Never the person's agent's account, and nothing of the agent's is this account's.
    users.users = lib.mapAttrs (account: person: {
      isSystemUser = true;
      group = account;
      description = "${person}'s projects' VMs (ADR-062)";
      hashedPassword = "!";
      shell = noShell;
      home = "/var/empty";
      createHome = false;
      linger = false;
    }) cfg.projectAccounts;
    users.groups = lib.mapAttrs (_: _: { }) cfg.projectAccounts;

    # What the VMs keep (each project's disks, its hypervisor's and shares' sockets): /var/lib/torq-project-<person>,
    # that account's alone, 0700, outside the agent's home: no other account lists it, the person's agent included.
    systemd.tmpfiles.settings."10-torq-project" = lib.mapAttrs' (account: _: lib.nameValuePair "/var/lib/${account}" {
      d = { mode = "0700"; user = account; group = account; };
    }) cfg.projectAccounts;

    environment.etc."torq/agent-guest.json".text = builtins.toJSON cfg.guest;
    # Each its own default, so that a test may stand one in and keep the others.
    torq.agent.projectPrograms = lib.mapAttrs (_: lib.mkDefault) {
      TORQ_VIRTIOFSD = lib.getExe pkgs.virtiofsd;
      TORQ_CLOUD_HYPERVISOR = "${pkgs.cloud-hypervisor}/bin/cloud-hypervisor";
      TORQ_MKFS_EXT4 = "${pkgs.e2fsprogs}/bin/mkfs.ext4";
      TORQ_MOUNT = "${pkgs.util-linux}/bin/mount";
      TORQ_UMOUNT = "${pkgs.util-linux}/bin/umount";
      TORQ_SSH_KEYGEN = "${pkgs.openssh}/bin/ssh-keygen";
      TORQ_SETFACL = "${pkgs.acl}/bin/setfacl";
    };

    # Each person starts, stops and restarts their own projects' VMs, and no one else's, without an administrator
    # (ADR-062 1: a project is the person's decision): `torq-project-<their name>@…`, to its `@`, so that alice is
    # never bob's prefix. What runs is the unit as this module wrote it, as the account of their projects; root's part
    # is its own. (The person's agent, and that account itself, are refused everything by polkit: modules/agent.nix.)
    security.polkit.enable = true;
    security.polkit.extraConfig = ''
      polkit.addRule(function(action, subject) {
        if (action.id == "org.freedesktop.systemd1.manage-units") {
          var unit = action.lookup("unit"), verb = action.lookup("verb");
          if (unit && (verb == "start" || verb == "stop" || verb == "restart")
              && unit.indexOf("torq-project-" + subject.user + "@") == 0 && /^[A-Za-z0-9_.-]+\.service$/.test(unit.slice(("torq-project-" + subject.user + "@").length))) {
            return polkit.Result.YES;
          }
        }
      });
    '';

    # One template for each person with an agent: `torq-project-<person>@<project>.service`, the VM itself, its disks
    # and its shares, run as the account of the person's projects (`torq-project-<person>`, above; not their agent's),
    # sandboxed, seeing the folder root bound at /run/torq-project-vm and nothing of any home.
    # Root's part, a unit of its own with no namespace (so that its bind is the machine's, which the VM's unit then
    # carries into its own: run inside the VM's unit, even with `+`, it was made in that unit's namespace and seen by
    # nothing else; found in tests/agent-projects.nix). Started with the VM's unit, stopped with it.
    systemd.services = lib.listToAttrs (map (person: lib.nameValuePair "torq-project-prepare-${person}@" {
      description = "${person}'s project %i: its folder, checked and bound for its VM (ADR-062)";
      environment = cfg.projectPrograms;
      unitConfig.StopWhenUnneeded = true;
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        ExecStart = "${cfg.package}/bin/torq-project-prepare start ${person} %i";
        ExecStop = "${cfg.package}/bin/torq-project-prepare stop ${person} %i";
      };
    }) (lib.attrValues cfg.projectAccounts)) // lib.listToAttrs (map (person: let account = projectOf person; in lib.nameValuePair "torq-project-${person}@" {
      description = "${person}'s project %i, in its VM (ADR-062)";
      requires = [ "torq-project-prepare-${person}@%i.service" ];
      after = [ "torq-project-prepare-${person}@%i.service" ];
      environment = cfg.projectPrograms;
      serviceConfig = {
        Type = "simple";
        # The account of this person's projects: not their agent's, which so reaches nothing of a VM (its disks, its
        # sockets, its processes, the session's key) and nothing of the project's folder.
        User = account;
        Group = account;
        SupplementaryGroups = [ "kvm" ];
        ExecStart = "${cfg.package}/bin/torq-project-vm --guest /etc/torq/agent-guest.json --project /run/torq-project-vm --state /var/lib/${account}/%i --proxy /run/torq-model-proxy/projects.sock --session /run/torq-session/${person}/%i";
        # What it makes is its own alone (its disks, its sockets): no group's, no one else's.
        UMask = "0077";
        # The folder root bound, and its path, at a place of the unit's own: nothing else of the person's.
        BindPaths = [ "/run/torq-project/${person}/%i:/run/torq-project-vm" ];
        ProtectHome = true;
        ProtectSystem = "strict";
        # What its VMs keep (the VM's disks and sockets) and the session folder root made it, nothing else, written.
        ReadWritePaths = [ "/var/lib/${account}" "/run/torq-session/${person}/%i" ];
        PrivateTmp = true;
        NoNewPrivileges = true;
        # The hypervisor's one device.
        DevicePolicy = "closed";
        DeviceAllow = [ "/dev/kvm rw" ];
        ProtectKernelModules = true;
        # Not ProtectKernelTunables, ProtectKernelLogs nor ProtectHostname: each covers part of /proc (the last its
        # /proc/sys/kernel/hostname), and the kernel then refuses the
        # new /proc virtiofsd's sandbox mounts in its namespace (each tried alone, 2026-11-30). /proc/sys is written
        # by root alone, and nothing here is root.
        ProtectControlGroups = true;
        ProtectClock = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        # Its sockets are files (the shares', the VM's vsock and API): no network of its own.
        RestrictAddressFamilies = [ "AF_UNIX" ];
        # virtiofsd's own sandbox: each share in a user and mount namespace of its own (its pid one too).
        RestrictNamespaces = "user mnt pid net ipc uts";
        KillMode = "control-group";
      };
    }) (lib.attrValues cfg.projectAccounts));
  };
}
