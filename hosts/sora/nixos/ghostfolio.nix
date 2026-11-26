{
  config,
  lib,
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
      {
        name = "rakki";
      }
    ];
  };

  systemd.services.postgresql-setup.script = lib.mkAfter ''
    psql -d ghostfolio -v ON_ERROR_STOP=1 <<'SQL'
      GRANT CONNECT ON DATABASE ghostfolio TO rakki;
      GRANT USAGE ON SCHEMA public TO rakki;
      GRANT SELECT ON ALL TABLES IN SCHEMA public TO rakki;
      GRANT SELECT ON ALL SEQUENCES IN SCHEMA public TO rakki;
      ALTER DEFAULT PRIVILEGES FOR ROLE ghostfolio IN SCHEMA public
        GRANT SELECT ON TABLES TO rakki;
      ALTER DEFAULT PRIVILEGES FOR ROLE ghostfolio IN SCHEMA public
        GRANT SELECT ON SEQUENCES TO rakki;
    SQL
  '';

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
      TZ = "UTC";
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
    after = ["postgresql-setup.service"];
    requires = ["postgresql-setup.service"];
    path = with pkgs; [config.services.postgresql.package gzip coreutils findutils];
    script = ''
      set -euo pipefail
      OUTDIR="/home/rakki/sync/geral/GhostfolioBKP"
      install -d -m 0700 "$OUTDIR"

      FILENAME="$OUTDIR/ghostfolio-$(date +%Y%m%d-%H%M%S).sql.gz"
      TMPFILE="$(mktemp "$OUTDIR/.ghostfolio.XXXXXX.tmp")"
      trap 'rm -f -- "$TMPFILE"' EXIT

      pg_dump -h /run/postgresql ghostfolio | gzip -c > "$TMPFILE"
      gzip -t "$TMPFILE"
      chmod 0600 "$TMPFILE"
      mv -- "$TMPFILE" "$FILENAME"
      trap - EXIT

      find "$OUTDIR" -maxdepth 1 -type f -name 'ghostfolio-*.sql.gz' -printf '%T@ %p\0' \
        | sort -zrn \
        | tail -z -n +31 \
        | cut -z -d ' ' -f 2- \
        | xargs -0 -r rm -f --
    '';
    serviceConfig = {
      Type = "oneshot";
      User = "rakki";
      Group = "users";
      UMask = "0077";
      NoNewPrivileges = true;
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
