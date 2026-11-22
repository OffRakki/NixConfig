{
  config,
  pkgs,
  lib,
  inputs,
  ...
}: let
  motionwall = import ../../../../Projects/motionwall {
    inherit pkgs;
    gslapper = inputs.gslapper.packages.${pkgs.stdenv.hostPlatform.system}.default;
  };
  localPlugins = pkgs.symlinkJoin {
    name = "noctalia-local-plugins";
    paths = [./noctalia-plugins "${motionwall}/share/noctalia-plugins"];
  };
  communityPlugins = pkgs.fetchFromGitHub {
    owner = "noctalia-dev";
    repo = "community-plugins";
    rev = "98ee5154f1b0b6b92d9f41c2ba207b5da9bc9b83";
    hash = "sha256-rpjrOikOR6HYra2XsQFWnOROA92Nap1sci/Li/+GL8I=";
  };
  sysmon = stat: {
    type = "sysmon";
    inherit stat;
    visualization = "none";
    actions.left = "exec ${lib.getExe pkgs.resources}";
  };
  sessionAction = action: shortcut: {
    inherit action shortcut;
    countdown_seconds = 10;
  };
in {
  home.packages = [
    pkgs.ddcutil
    pkgs.gst_all_1.gstreamer
    pkgs.socat
    motionwall.renderer
    motionwall
  ];

  # Stable paths: Noctalia copies plugin sources into its GUI-owned settings.toml,
  # so raw store paths there would pin stale plugin versions across rebuilds.
  xdg.configFile = {
    "noctalia/plugin-sources/community".source = communityPlugins;
    "noctalia/plugin-sources/local".source = localPlugins;
    "noctalia/templates/app-launcher.json".source = ../../../../Projects/appLauncher/theme.json.in;
    "noctalia/templates/hyprland-borders.lua".text = ''
      hl.config({ general = { col = {
        active_border = "rgba({{colors.primary.default.hex_stripped}}ff)",
        inactive_border = "rgba({{colors.primary.default.hex_stripped}}44)",
        nogroup_border_active = "rgba({{colors.primary.default.hex_stripped}}ff)",
        nogroup_border = "rgba({{colors.primary.default.hex_stripped}}44)",
      } } })
    '';
  };

  home.persistence."/persist".directories = [
    ".config/noctalia"
    ".cache/noctalia"
    ".cache/noctalia-qs"
    ".local/state/noctalia"
    ".local/share/noctalia"
  ];

  # Calendar day right-click uses the text/calendar default application.
  xdg.desktopEntries.khal-calendar = {
    name = "Calendar";
    exec = "${lib.getExe pkgs.kitty} -e ${pkgs.khal}/bin/khal interactive";
    terminal = false;
    categories = ["Office" "Calendar"];
    mimeType = ["text/calendar"];
  };
  xdg.mimeApps.defaultApplications."text/calendar" = ["khal-calendar.desktop"];

  programs.noctalia = {
    enable = true;
    package = inputs.noctalia.packages.${pkgs.stdenv.hostPlatform.system}.default.overrideAttrs (old: {
      patches = (old.patches or []) ++ [./patches/noctalia-exclusive-focus.patch];
    });
    settings = {
      shell = {
        font_family = "Noto Sans";
        corner_radius_scale = 0;
        screen_corners.enabled = false;
        avatar_path = "${../../../../assets/svgs/pelucio.jpg}";
        time_format = "{:%H:%M}";
        date_format = "%d/%m/%Y";
        polkit_agent = false;
        telemetry_enabled = false;
        settings_window_translucent = true;
        shadow.direction = "down_right";
        panel = {
          transparency_mode = "soft";
          control_center_placement = "floating";
          launcher_position = "top_left";
          session_placement = "floating";
          open_near_click_control_center = true;
          open_near_click_wallpaper = true;
        };
        launcher = {
          app_grid = true;
          pinned = ["agy" "agy-voice" "pi-coding-agent" "firefox" "thunderbird"];
          providers.session.global = true;
          providers.windows.global = true;
        };
        session = {
          grid = true;
          actions = [
            ((sessionAction "command" "1")
              // {
                label = "Lock";
                glyph = "lock";
                command = lib.getExe pkgs.hyprlock;
              })
            (sessionAction "suspend" "2")
            (sessionAction "reboot" "3")
            (sessionAction "logout" "4")
            (sessionAction "shutdown" "5")
            ((sessionAction "command" "6")
              // {
                label = "Reboot to UEFI";
                glyph = "restart";
                command = "${pkgs.systemd}/bin/systemctl reboot --firmware-setup";
              })
          ];
        };
      };
      # Hyprlock and Hypridle remain the session lock/idle owners.
      lockscreen = {
        enabled = false;
        lock_before_suspend = false;
      };
      idle.behavior = {
        lock.enabled = false;
        screen-off.enabled = false;
      };
      theme = {
        # Darkman owns application color-scheme; Noctalia themes its shell and Hyprland borders.
        sync_color_scheme = false;
        mode = "dark";
        source = "wallpaper";
        wallpaper_scheme = "vibrant";
        templates = {
          enable_builtin_templates = false;
          enable_community_templates = false;
          user.app-launcher = {
            input_path = "${config.xdg.configHome}/noctalia/templates/app-launcher.json";
            output_path = "${config.xdg.stateHome}/noctalia/app-launcher.json";
          };
          user.hyprland-borders = {
            input_path = "${config.xdg.configHome}/noctalia/templates/hyprland-borders.lua";
            output_path = "${config.xdg.stateHome}/noctalia/hyprland-borders.lua";
            post_hook = "${config.wayland.windowManager.hyprland.package}/bin/hyprctl dispatch 'function() dofile(\"${config.xdg.stateHome}/noctalia/hyprland-borders.lua\") end'";
          };
        };
      };
      wallpaper = {
        directory = "${config.home.homeDirectory}/Pictures/Wallpapers";
        default.path = "${config.home.homeDirectory}/Pictures/Wallpapers/6eaZOze.jpeg";
        fill_mode = "crop";
        edge_smoothness = 0.05;
      };
      dock = {
        enabled = false;
        background_opacity = 0.75;
        radius = 0;
        radius_top_left = 0;
        radius_top_right = 0;
        radius_bottom_left = 0;
        radius_bottom_right = 0;
      };
      backdrop.enabled = false;
      bar.main = {
        position = "top";
        thickness = 30;
        background_opacity = 0.75;
        capsule_opacity = 0.75;
        margin_ends = 3;
        margin_edge = 3;
        padding = 2;
        widget_spacing = 6;
        font_scale = 1.3;
        capsule = true;
        radius = 0;
        radius_top_left = 0;
        radius_top_right = 0;
        radius_bottom_left = 0;
        radius_bottom_right = 0;
        capsule_radius = 0;
        start = ["control-center" "group:system-metrics" "media"];
        center = ["group:center-widgets"];
        capsule_group = [
          {
            id = "system-metrics";
            members = ["cpu" "temp" "ram" "swap" "rx" "tx"];
          }
          {
            id = "center-widgets";
            members = ["taskbar" "active_window"];
          }
          {
            id = "hardware-controls";
            members = ["volume" "brightness"];
          }
          {
            id = "status-tools";
            members = ["notifications" "todos" "davemhammer/tailscale:status" "battery"];
          }
        ];
        end = ["local/pi-usage:bar" "local/motionwall:wallpaper" "tray" "privacy" "group:hardware-controls" "group:status-tools" "clock"];
        monitor.dp2 = {
          match = "DP-2";
          position = "bottom";
        };
        dead_zone.actions = {
          right = "panel-toggle control-center";
          middle = "none";
          scroll_up = "none";
          scroll_down = "none";
        };
      };
      widget = {
        control-center = {
          custom_image = "${../../../../assets/svgs/nix-snowflake-white.svg}";
          custom_image_colorize = true;
        };
        cpu = sysmon "cpu_usage";
        temp = sysmon "cpu_temp";
        ram = sysmon "ram_used";
        swap = sysmon "swap_pct";
        rx = sysmon "net_rx";
        tx = sysmon "net_tx";
        media = {
          artist_first = true;
          max_length = 150;
          title_scroll = "on_hover";
        };
        active_window.max_length = 200;
        tray.drawer = true;
        taskbar = {
          group_by_workspace = true;
          workspace_group_content = "count";
          show_workspace_label = true;
          hide_empty_workspaces = true;
          empty_color = "tertiary";
          actions = {
            scroll_up = "none";
            scroll_down = "none";
          };
        };
        battery = {
          device = "hid-24ae:185a-battery-0";
          display_mode = "graphic";
          show_label = false;
        };
        todos = {
          type = "custom_button";
          glyph = "list-check";
          tooltip = "Tasks";
          actions.left = "exec ${lib.getExe pkgs.kitty} -e ${lib.getExe config.programs.todoman.package} repl";
        };
      };
      control_center = {
        circular_avatar = false;
        shortcuts = map (type: {inherit type;}) ["bluetooth" "wallpaper" "system" "notification" "caffeine" "nightlight"];
      };
      notification = {
        position = "top_center";
        monitors = ["DP-1"];
        layer = "overlay";
        background_opacity = 0.75;
      };
      osd = {
        position = "top_right";
        monitors = ["DP-1"];
        background_opacity = 0.75;
        kinds = {
          caffeine = false;
          privacy = false;
        };
      };
      audio = {
        enable_overdrive = true;
        enable_sounds = false;
        enable_volume_sounds = false;
      };
      brightness = {
        enable_ddcutil = true;
        minimum_brightness = 0.01;
      };
      nightlight.enabled = false;
      location.address = "Piracicaba, Brazil";
      weather = {
        enabled = true;
        unit = "celsius";
      };
      system.monitor = {
        cpu_usage_activity_threshold = 80;
        cpu_usage_critical_threshold = 90;
        cpu_temp_activity_threshold = 80;
        cpu_temp_critical_threshold = 90;
        ram_pct_activity_threshold = 80;
        ram_pct_critical_threshold = 90;
        swap_pct_activity_threshold = 80;
        swap_pct_critical_threshold = 90;
      };
      calendar = {
        enabled = true;
        event_date_format = "%d/%m/%Y";
        event_time_format = "%H:%M";
        account = {
          events = {
            type = "vdir";
            name = "Events";
            path = "${config.home.homeDirectory}/Calendars/events";
            color = "#87CEEB";
          };
          feriados = {
            type = "vdir";
            name = "Feriados";
            path = "${config.home.homeDirectory}/Calendars/feriados";
            color = "#006400";
          };
        };
      };
      plugins = {
        enabled = ["davemhammer/tailscale" "dotnetrob/cat" "local/pi-usage" "local/motionwall"];
        auto_update = "none";
        source = [
          {
            name = "community";
            kind = "path";
            location = "${config.xdg.configHome}/noctalia/plugin-sources/community";
            enabled = true;
          }
          {
            name = "local";
            kind = "path";
            location = "${config.xdg.configHome}/noctalia/plugin-sources/local";
            enabled = true;
          }
        ];
      };
    };
  };
}
