{
  pkgs,
  osConfig,
  ...
}: {
  systemd.user.services = {
    rclone-gdrive-mount = {
      Unit = {
        Description = "RClone Google Drive Mount";
        After = ["sops-nix.service"];
      };

      Service = {
        Type = "simple";

        ExecStartPre = "${pkgs.coreutils}/bin/mkdir -p %h/GoogleDrive";
        ExecStart = ''
          ${pkgs.rclone}/bin/rclone mount gdrive: %h/GoogleDrive \
            --config=${osConfig.sops.templates."rclone.conf".path} \
            --vfs-cache-mode full \
            --vfs-cache-max-age 24h \
            --vfs-cache-max-size 32G
        '';

        # Proper unmount on stop
        ExecStop = "${pkgs.fuse}/bin/fusermount -u %h/GoogleDrive";
        Restart = "on-failure";
        RestartSec = "10s";
      };
      Install = {
        WantedBy = ["graphical-session.target"];
      };
    };
  };
}
