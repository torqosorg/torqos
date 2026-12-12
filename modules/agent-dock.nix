{ config, lib, ... }:

let
  cfg = config.torq.agent.dock;
in
{
  options.torq.agent.dock = {
    enable = lib.mkOption {
      type = lib.types.bool;
      # Off: the dock is an experiment the owner parked (ADR-065).
      default = false;
      description = ''
        The TorqOS AI dock (ADR-065): a rail on the screen's left edge that opens into the person's
        agent with the conversation in it. Off by default; only on a desktop. The owner parked it, an
        experiment that remains off (2026-12-12).
      '';
    };
    autoHide = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Hide the dock into a small handle at the screen's edge, showing it when the pointer comes near
        (ADR-065). Off, the rail stays on screen.
      '';
    };
  };

  config = lib.mkMerge [
    {
      assertions = [{
        assertion = !cfg.enable || config.torq.desktop.enable;
        message = "torq.agent.dock.enable: the dock is a desktop program; turn on torq.desktop.enable first (ADR-065).";
      }];
    }
    # No provider, no agent to show: no unit, as the agent's own service is only there with one.
    (lib.mkIf (cfg.enable && config.torq.desktop.enable && config.torq.agent.provider != null) {
      systemd.user.services.torq-agent-dock = {
        description = "The TorqOS AI dock: your agent at the screen's edge (TorqOS, ADR-065)";
        wantedBy = [ "graphical-session.target" ];
        partOf = [ "graphical-session.target" ];
        after = [ "graphical-session.target" ];
        serviceConfig = {
          ExecStart = "${config.torq.desktop.settingsPackage}/bin/torq-agent-dock${lib.optionalString (!cfg.autoHide) " --no-auto-hide"}";
          # The dock exits 0 where the person has no agent account, so this does not loop there.
          Restart = "on-failure";
          RestartSec = "5s";
        };
      };
    })
  ];
}
