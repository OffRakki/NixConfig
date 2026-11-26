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

  systemd.services.ghostfolio-redis-secret = {
    description = "Generate ephemeral runtime password for Ghostfolio Redis";
    before = [
      "redis-ghostfolio.service"
      "ghostfolio.service"
    ];
    path = with pkgs; [coreutils openssl];
    script = ''
      set -euo pipefail
      DIR="/run/ghostfolio-redis"
      install -d -m 0750 -o redis-ghostfolio -g ghostfolio "$DIR"
      if [ ! -s "$DIR/pass" ] || [ ! -s "$DIR/env" ]; then
        PASS="$(openssl rand -hex 32)"
        install -m 0600 -o redis-ghostfolio -g redis-ghostfolio /dev/null "$DIR/pass"
        printf '%s\n' "$PASS" > "$DIR/pass"
        chmod 0400 "$DIR/pass"
        install -m 0600 -o ghostfolio -g ghostfolio /dev/null "$DIR/env"
        printf 'REDIS_PASSWORD=%s\n' "$PASS" > "$DIR/env"
        chmod 0400 "$DIR/env"
      fi
    '';
    serviceConfig = {
      Type = "oneshot";
      RemainAfterExit = true;
      UMask = "0077";
    };
  };

  services.redis.servers.ghostfolio = {
    enable = true;
    bind = "127.0.0.1";
    port = 6380;
    requirePassFile = "/run/ghostfolio-redis/pass";
  };

  systemd.services.redis-ghostfolio = {
    after = ["ghostfolio-redis-secret.service"];
    requires = ["ghostfolio-redis-secret.service"];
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
      "ghostfolio-redis-secret.service"
      "redis-ghostfolio.service"
    ];
    requires = [
      "postgresql.service"
      "ghostfolio-redis-secret.service"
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
      EnvironmentFile = [
        config.sops.templates."ghostfolio.env".path
        "/run/ghostfolio-redis/env"
      ];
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
