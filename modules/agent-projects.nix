# A person's projects (ADR-062 1): the folders they give their agent. `set users <you> agent project <name> folder
# <path>` and `… harness <harness>` (short for `users users <you> agent project …`), kept in
# users/<you>/projects.json (user tier, and theirs alone: no one else changes it, an administrator included, and no
# agent proposes it: broker/src/policy.rs). Its shape, and that each folder is inside its person's home, are the
# broker's to check (torq-wire's `projects`), before the change is committed. The agent's sessions read the file at
# their start; nothing of the system is built from it, so a project is added without a build (the broker builds
# nothing for it). The option below is NixOS's word for it, so the tree names it as it names everything; its value
# is the file's, and only the file's.
{ config, lib, pkgs, ... }:

let
  cfg = config.torq.agent;
  dir = config.torq.packages.configDir;
  file = "users/<name>/projects.json";
  harnesses = lib.attrNames (lib.filterAttrs (_: h: h.enable) cfg.projects.harness);
  called = { claude-code = "Claude Code"; opencode = "opencode"; };
  # Claude Code in the projects' VMs: unfree, so only where `torq unfree` allows it; pinned as dev mode pins it.
  claudeAllowed = config.torq.unfree.all || builtins.elem "claude-code" config.torq.unfree.packages;
  claudeCodePackage = pkgs.claude-code.override { manifest = lib.importJSON ./claude-code-manifest.json; };
  # opencode in them: upstream's release pinned (../opencode/package.nix says why not nixpkgs'); x86_64 only.
  opencodePackage = pkgs.callPackage ../opencode/package.nix { };
  # What they are told of the model proxy: the address the agents know, which in the guest is its forwarder over
  # vsock to the proxy's socket for projects (modules/model-proxy.nix), at the same address.
  proxyEnv = config.torq.modelProxy.agentEnvironment;
  placeholder = lib.removeSuffix "\n" (builtins.readFile ../wire/model-key-placeholder);
  # Claude Code asks its model at the proxy, with the placeholder as its key: the proxy puts the person's own key
  # (kept as a TorqOS secret) in its place, and records every request under the project's name (ADR-059, ADR-062 4).
  claudeEnvironment = {
    ANTHROPIC_BASE_URL = proxyEnv.ANTHROPIC_BASE_URL;
    ANTHROPIC_API_KEY = placeholder;
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC = "1";
  };
  # The same for opencode, in its settings (never /etc/opencode): one provider, Anthropic, asked through the proxy;
  # nothing shared or fetched of its own; its permissions left to the person at its terminal.
  opencodeEnvironment = rec {
    OPENCODE_CONFIG_CONTENT = builtins.toJSON {
      autoupdate = false;
      share = "disabled";
      enabled_providers = [ "anthropic" ];
      provider.anthropic.options = {
        baseURL = "${proxyEnv.ANTHROPIC_BASE_URL}/v1";
        apiKey = placeholder;
      };
      permission = { read = "allow"; external_directory = "allow"; doom_loop = "allow"; };
    };
    OPENCODE_DISABLE_MODELS_FETCH = "1";
    OPENCODE_DISABLE_AUTOUPDATE = "1";
    OPENCODE_DISABLE_SHARE = "1";
    OPENCODE_DISABLE_LSP_DOWNLOAD = "1";
    OPENCODE_DISABLE_CLAUDE_CODE = "1";
    OPENCODE_PURE = "1";
  };
  # Each person's projects as their file says them: `{ <project> = { folder; harness; }; }` from its
  # `<project>.<setting>` keys (an entry's name may hold a dot; a setting's never does).
  fromFile = name:
    let
      path = dir + "/users/${name}/projects.json";
      flat = if dir != null && builtins.pathExists path then lib.importJSON path else { };
      split = k: let m = builtins.match "(.+)\\.([a-z]+)" k; in if m == null then throw "torq: users/${name}/projects.json: \"${k}\" names no project" else m;
      byProject = lib.groupBy (k: lib.head (split k)) (lib.attrNames flat);
    in
    lib.mapAttrs (_: keys: lib.listToAttrs (map (k: lib.nameValuePair (lib.last (split k)) flat.${k}) keys)) byProject;
  # The people whose folder of the configuration has a projects file (from the files, never from users.users: what
  # sets that cannot depend on it).
  usersDir = dir + "/users";
  withFile = lib.filter (n: builtins.pathExists (usersDir + "/${n}/projects.json")) (lib.attrNames (lib.filterAttrs (_: t: t == "directory") (if dir != null && builtins.pathExists usersDir then builtins.readDir usersDir else { })));
in
{
  options.torq.agent.projects.web = lib.mkOption {
    type = lib.types.bool;
    default = true;
    description = ''
      Whether a project's session reaches the web (ADR-062 4): every site written down in the record under the
      project's name (`show system agent activity`). On by default: building, testing and fetching need it, and what
      the VM keeps apart is everything outside the project (the person's home, their keys, the machine, other
      projects); inside it, the agent has the project's data whatever its network. Off: only the sites the
      agents may reach (`torq agent network hosts`), as for an agent outside a project. An administrator's
      setting; never an agent's to propose.
    '';
  };

  # Which harnesses a person's projects may run, each in its own micro-VM (ADR-062 9). Since ADR-064 the machine's
  # own agent is TorqOS's harness and runs no coding tool; these are for the projects' VMs alone.
  options.torq.agent.projects.harness = {
    claude-code.enable = lib.mkOption {
      type = lib.types.bool;
      default = false;
      example = true;
      description = ''
        Claude Code in each project's VM (ADR-062 9): `torq ai claude [project]` starts it there, signed in once
        inside the VM (its sign-in stays on the VM's own disk). Claude Code is unfree (its licence is not an
        open-source one, and nothing of that kind is installed unasked): allow it first (`set torq unfree packages
        claude-code`).
      '';
    };
    opencode.enable = lib.mkOption {
      type = lib.types.bool;
      default = false;
      example = true;
      description = ''
        opencode in each project's VM (ADR-062 9): `torq ai opencode [project]` starts it there. Open-source, so
        nothing to allow first; x86_64 machines only. It asks its model through the project's VM's one way out,
        TorqOS's model proxy, which records every request under the project's name; it needs a key kept as a
        TorqOS secret the VM never sees (as the agents' do), or a local model (`torq agent local model`).
      '';
    };
  };

  options.users.users = lib.mkOption {
    type = lib.types.attrsOf (lib.types.submodule {
      options.agent.project = lib.mkOption {
        type = lib.types.attrsOf (lib.types.submodule {
          options.folder = lib.mkOption {
            type = lib.types.str;
            description = "Its folder: inside the person's home, not the home itself or a hidden folder of it, and not inside another project.";
          };
          options.harness = lib.mkOption {
            type = lib.types.nullOr lib.types.str;
            default = null;
            description = "The harness its sessions run: one this machine has enabled (`set torq agent projects harness <name> enable true`).";
          };
        });
        default = { };
        description = ''
          The folders this person gives their agent (ADR-062), by names of theirs: their agent works there, and
          nowhere else of theirs. Kept in users/<name>/projects.json, which is theirs alone to change; set there
          (`set users <you> agent project <name> folder <path>`), never in a NixOS file.
        '';
      };
    });
  };

  config = lib.mkMerge [
    (lib.mkIf (harnesses != [ ]) {
      # What `torq ai` reads (cli/src/agent/projects.rs): the harnesses this machine serves in project VMs.
      environment.etc."torq/agent-projects.json".text = builtins.toJSON { inherit harnesses; web = cfg.projects.web; };

      # The harnesses in each project's VM (ADR-062 9): the host's own builds (store paths given to the guest, so
      # nothing unfree is evaluated inside it), told of the model proxy at the address the agents know, which in the
      # guest is its forwarder over vsock to the proxy's socket for projects (modules/model-proxy.nix); tmux, which
      # keeps a session when its terminal closes; and root's home on the VM's own disk, so that a project's sign-in,
      # settings and history are its own and outlive a restart.
      torq.agent.guestModules = [ ({ pkgs, ... }: {
        environment.systemPackages = [ pkgs.tmux ]
          ++ lib.optional (cfg.projects.harness.claude-code.enable && claudeAllowed) claudeCodePackage
          ++ lib.optional cfg.projects.harness.opencode.enable opencodePackage;
        environment.variables = proxyEnv // claudeEnvironment // lib.optionalAttrs cfg.projects.harness.opencode.enable opencodeEnvironment;
        systemd.services.torq-root-home = {
          description = "Root's home on the VM's own disk";
          wantedBy = [ "multi-user.target" ];
          after = [ "var.mount" ];
          requires = [ "var.mount" ];
          before = [ "torq-session-key.service" "sshd-vsock.socket" "sshd.service" ];
          unitConfig.DefaultDependencies = false;
          serviceConfig = { Type = "oneshot"; RemainAfterExit = true; };
          path = [ pkgs.util-linux pkgs.coreutils ];
          script = "install -d -m 700 /var/lib/torq-root && mount --bind /var/lib/torq-root /root";
        };
      }) ];
    })
    {
    users.users = lib.genAttrs withFile (n: { agent.project = fromFile n; });

    # The value is the file's alone: a NixOS file that gives a person's agent a folder (an administrator's, say) is
    # refused, so that no one but the person decides it.
    assertions = lib.mapAttrsToList (n: u: {
      assertion = u.agent.project == lib.mapAttrs (_: p: { harness = null; } // p) (fromFile n);
      message = "users.users.${n}.agent.project: a person's projects are set in users/${n}/projects.json, by them (`set users ${n} agent project <name> folder <path>`), never in a NixOS file.";
    }) config.users.users;

    torq.schema = {
      "users <name> agent" = { kind = "container"; help = "Your agent: the folders you give it"; tier = "user"; };
      "users <name> agent project" = {
        kind = "list";
        help = "A folder you give your agent, by a name of yours: it works there, and nowhere else of yours";
        tier = "user";
        type = "project";
      };
      "users <name> agent project <name>" = { kind = "container"; help = "One of your projects"; tier = "user"; };
      "users <name> agent project <name> folder" = {
        kind = "leaf";
        help = "Its folder: inside your home, not the home itself or a hidden folder of it, and not inside another project";
        inherit file;
        key = "folder";
        tier = "user";
        type = "folder";
      };
      "users <name> agent project <name> harness" = {
        kind = "leaf";
        help = "The harness its sessions run (one this machine has enabled: set torq agent projects harness <name> enable true)";
        inherit file;
        key = "harness";
        tier = "user";
        values = lib.genAttrs harnesses (h: called.${h} or h);
      };
    };
    }
  ];
}
