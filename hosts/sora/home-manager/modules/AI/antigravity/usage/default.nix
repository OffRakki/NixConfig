{
  pkgs,
  nodejs,
  agyPackage,
}: let
  collector = pkgs.writeShellScript "antigravity-usage" ''
    # Skip polling while the login keyring is locked; otherwise agy hits a 5s
    # keyring timeout and writes a 1h circuit-breaker file that forces re-login.
    locked=$(${pkgs.systemd}/bin/busctl --user get-property \
      org.freedesktop.secrets \
      /org/freedesktop/secrets/aliases/default \
      org.freedesktop.Secret.Collection Locked 2>/dev/null || true)
    [ "$locked" = "b false" ] || exit 0
    exec ${nodejs}/bin/node ${./collect.mjs} ${agyPackage}/bin/agy
  '';
in {
  systemd.user.services.antigravity-usage = {
    Unit.Description = "Refresh Google Antigravity quota usage for Noctalia";
    Service = {
      Type = "oneshot";
      ExecStart = collector;
      TimeoutStartSec = 120;
      UMask = "0077";
    };
  };
  systemd.user.timers.antigravity-usage = {
    Unit.Description = "Poll Google Antigravity quota usage independently of CLI sessions";
    Timer = {
      OnStartupSec = "20s";
      OnUnitActiveSec = "5min";
    };
    Install.WantedBy = ["timers.target"];
  };
}
