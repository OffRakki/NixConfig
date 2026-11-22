{
  config,
  pkgs,
  ...
}: {
  users.users.ghostfolio = {
    isSystemUser = true;
    group = "ghostfolio";
  };
  users.groups.ghostfolio = {};

  services.postgresql = {
    enable = true;
    ensureDatabases = ["ghostfolio"];
    ensureUsers = [
      {
        name = "ghostfolio";
        ensureDBOwnership = true;
      }
    ];
  };

  services.redis.servers.ghostfolio = {
    enable = true;
    bind = "127.0.0.1";
    port = 6380;
  };

  sops.secrets.ghostfolioAccessTokenSalt = {
    owner = "ghostfolio";
  };

  sops.secrets.ghostfolioJwtSecretKey = {
    owner = "ghostfolio";
  };

  sops.secrets.ghostfolioSecurityToken = {
    owner = "rakki";
  };

  sops.templates."ghostfolio.env" = {
    owner = "ghostfolio";
    group = "ghostfolio";
    mode = "0400";
    content = ''
      ACCESS_TOKEN_SALT=${config.sops.placeholder.ghostfolioAccessTokenSalt}
      JWT_SECRET_KEY=${config.sops.placeholder.ghostfolioJwtSecretKey}
    '';
  };

  systemd.services.ghostfolio = {
    description = "Ghostfolio Open Source Wealth Management";
    after = [
      "network.target"
      "postgresql.service"
      "redis-ghostfolio.service"
    ];
    requires = [
      "postgresql.service"
      "redis-ghostfolio.service"
    ];
    wantedBy = ["multi-user.target"];

    environment = {
      NODE_ENV = "production";
      HOST = "127.0.0.1";
      PORT = "3333";
      DATABASE_URL = "postgresql://ghostfolio@localhost/ghostfolio?host=/run/postgresql";
      REDIS_HOST = "127.0.0.1";
      REDIS_PORT = "6380";
      ENABLE_FEATURE_MCP = "true";
      ENABLE_FEATURE_STATISTICS = "true";
      TZ = "America/Sao_Paulo";
    };

    serviceConfig = {
      Type = "simple";
      User = "ghostfolio";
      Group = "ghostfolio";
      EnvironmentFile = config.sops.templates."ghostfolio.env".path;
      ExecStartPre = "${pkgs.ghostfolio}/bin/ghostfolio-migrate";
      ExecStart = "${pkgs.ghostfolio}/bin/ghostfolio";
      Restart = "on-failure";
      RestartSec = 5;
    };
  };

  environment.persistence."/persist".directories = ["/var/lib/postgresql"];

  systemd.services.ghostfolio-backup = {
    description = "Backup Ghostfolio PostgreSQL database to ~/sync/geral/GhostfolioBKP";
    path = with pkgs; [config.services.postgresql.package gzip util-linux];
    script = ''
      OUTDIR="/home/rakki/sync/geral/GhostfolioBKP"
      install -d -o rakki -g users -m 0700 "$OUTDIR"

      FILENAME="$OUTDIR/ghostfolio-$(date +%Y%m%d-%H%M%S).sql.gz"
      TMPFILE="$FILENAME.tmp"
      trap 'rm -f "$TMPFILE"' EXIT

      runuser -u ghostfolio -- pg_dump -h /run/postgresql ghostfolio | gzip -c > "$TMPFILE"
      gzip -t "$TMPFILE"
      chmod 0600 "$TMPFILE"
      chown rakki:users "$TMPFILE"
      mv "$TMPFILE" "$FILENAME"
      trap - EXIT

      ls -t "$OUTDIR"/ghostfolio-* \
        | tail -n +31 \
        | xargs -r rm
    '';
    serviceConfig = {
      Type = "oneshot";
      User = "root";
    };
  };

  systemd.timers.ghostfolio-backup = {
    description = "Daily Ghostfolio database backup";
    wantedBy = ["timers.target"];
    timerConfig = {
      OnCalendar = "daily";
      Persistent = true;
      RandomizedDelaySec = 1800;
    };
  };
}
