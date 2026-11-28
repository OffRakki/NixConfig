{
  config,
  lib,
  pkgs,
  osConfig,
  ...
}: let
  cfg = config.services.tg-bridge;

  tgBridge = pkgs.rustPlatform.buildRustPackage {
    pname = "tg-bridge";
    version = "0.1.0";
    src = lib.fileset.toSource {
      root = ./tg-bridge;
      fileset = lib.fileset.unions [
        ./tg-bridge/Cargo.toml
        ./tg-bridge/Cargo.lock
        ./tg-bridge/src
      ];
    };
    cargoLock.lockFile = ./tg-bridge/Cargo.lock;
    doCheck = true;

    meta = {
      description = "Long-polling Telegram bridge and notifier for agy and pi";
      mainProgram = "tg-bridge";
      platforms = lib.platforms.linux;
    };
  };

  tgSend = pkgs.writeShellScriptBin "tg-send" ''
    exec ${lib.getExe tgBridge} \
      --token-file ${lib.escapeShellArg cfg.tokenFile} \
      --chat-id-file ${lib.escapeShellArg cfg.chatIdFile} \
      send "$@"
  '';

  blockedBins = pkgs.runCommand "tg-bridge-blocked-bins" {} ''
    mkdir -p "$out/bin"
    for cmd in sudo su doas pkexec rm rmdir shred unlink dd wipefs mkfs fdisk parted sops reboot poweroff shutdown; do
      cat > "$out/bin/$cmd" <<EOF
    #!/bin/sh
    echo "Blocked: '$cmd' is disabled under tg-bridge." >&2
    exit 126
    EOF
      chmod +x "$out/bin/$cmd"
    done
  '';
in {
  options.services.tg-bridge = {
    enable = lib.mkEnableOption "the long-polling Telegram bridge for agy and pi";

    tokenFile = lib.mkOption {
      type = lib.types.str;
      default = osConfig.sops.secrets.telegramBotToken.path;
      description = "Path to the file containing the Telegram bot token.";
    };

    dotsReleaseRepo = lib.mkOption {
      type = lib.types.nullOr (lib.types.strMatching "[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+");
      default = null;
      description = "Public GitHub owner/repo for Ciel Dots to watch for new releases.";
    };

    chatIdFile = lib.mkOption {
      type = lib.types.str;
      default = osConfig.sops.secrets.telegramChatId.path;
      description = "Path to the file containing the allowlisted numeric Telegram user/chat ID.";
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [
      tgBridge
      tgSend
    ];

    home.persistence."/persist".directories = [
      {
        directory = ".local/state/tg-bridge";
        mode = "0700";
      }
    ];

    systemd.user.services.tg-bridge = {
      Unit = {
        Description = "Long-polling Telegram bridge for agy and pi";
        After = ["network-online.target"];
      };
      Service = {
        ExecStart = "${lib.getExe tgBridge} --token-file ${cfg.tokenFile} --chat-id-file ${cfg.chatIdFile} serve";
        Environment = [
          "PATH=${blockedBins}/bin:${pkgs.sqlite}/bin:${config.home.profileDirectory}/bin:/run/current-system/sw/bin"
          "TG_BRIDGE=1"
        ] ++ lib.optional (cfg.dotsReleaseRepo != null) "TG_DOTS_RELEASE_REPO=${cfg.dotsReleaseRepo}";
        NoNewPrivileges = true;
        Restart = "on-failure";
        RestartSec = "5s";
        TimeoutStopSec = "30s";
        UMask = "0077";
      };
      Install.WantedBy = ["default.target"];
    };
  };
}
