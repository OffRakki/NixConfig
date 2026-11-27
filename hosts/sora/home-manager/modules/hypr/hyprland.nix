{
  config,
  lib,
  pkgs,
  ...
}: let
  swayosd = {
    output-volume = "swayosd-client --output-volume +0";
    input-volume = "swayosd-client --input-volume +0";
    caps-lock = "sleep 0.2 && swayosd-client --caps-lock";
  };
  mod = "SUPER";
  terminal = "${lib.getExe pkgs.kitty}";
  files = "${lib.getExe pkgs.yazi}";
  filesGUI = "${lib.getExe pkgs.nemo-with-extensions}";
  qalc = "${lib.getExe pkgs.qalculate-gtk}";
  slurp = "${lib.getExe pkgs.slurp}";
  hyprshot = lib.getExe (pkgs.hyprshot.overrideAttrs (old: {
    # Workspace IDs are numbers (or null for special workspaces), not containers.
    postPatch = (old.postPatch or "") + ''
      substituteInPlace hyprshot --replace-fail 'contains(' 'IN('
    '';
  }));
  lock = lib.getExe pkgs.hyprlock;
  appLauncher = pkgs.callPackage ../../../../../Projects/appLauncher {};
  autoclicker = pkgs.callPackage ../../../macros/autoclicker/package.nix {};
in {
  imports = [];

  home.packages = [appLauncher autoclicker];

  xdg.configFile."app-launcher/config.json".text = builtins.toJSON {
    pinned = [
      "agy"
      "agy-voice"
      "pi-coding-agent"
      "firefox"
      "aerc"
    ];
  };

  # Deliberately not enabled at login: only the shortcut starts clicking.
  systemd.user.services.autoclicker = {
    Unit = {
      Description = "Toggleable left-button autoclicker";
      PartOf = ["graphical-session.target"];
      After = ["graphical-session.target"];
    };
    Service = {
      Type = "exec";
      ExecStart = "${lib.getExe autoclicker} run";
      ExecStopPost = "-${lib.getExe autoclicker} release";
      Restart = "no";
      TimeoutStopSec = 2;
      NoNewPrivileges = true;
      RestrictAddressFamilies = ["AF_UNIX"];
    };
  };

  wayland.windowManager.hyprland = {
    enable = true;
    configType = "lua";
    xwayland.enable = true;
    systemd = {
      enable = true;
      variables = ["--all"];
    };
    settings = {};
    extraConfig =
      /*
      lua
      */
      ''
        ------------------------------- GENERAL -------------------------------
        hl.config({
          ecosystem = {
            no_update_news = true,
            no_donation_nag = true,
          },

          general = {
            resize_on_border = true,
            allow_tearing = false,
            layout = "master",
            border_size = 2,
            gaps_in = 8, gaps_out = 12,
            col = { active_border = "rgba(BFA16Eff)", inactive_border = "rgba(BFA16E44)" },
          },

          input = {
            kb_layout = "us,us",
            kb_variant = "alt-intl,",
            kb_model = "",
            kb_options = "grp:alt_space_toggle",
            kb_rules = "",
            repeat_rate = 50,
            repeat_delay = 300,
            sensitivity = -0.9,
            numlock_by_default = true,
            left_handed = false,
            follow_mouse = 2,
            mouse_refocus = false,
            float_switch_override_focus = false,
            tablet = {
              transform = 0,
              left_handed = 0,
            },
          },

          misc = {
            disable_hyprland_logo = true,
            disable_splash_rendering = true,
            vrr = 0,
            mouse_move_enables_dpms = false,
            key_press_enables_dpms = true,
            enable_swallow = false,
            swallow_regex = "^(kitty)$",
            focus_on_activate = false,
            initial_workspace_tracking = 1,
            middle_click_paste = false,
          },

          binds = {
            workspace_back_and_forth = true,
            allow_workspace_cycles = false,
            pass_mouse_when_bound = false
          },

          cursor = {
            default_monitor = "DP-1",
            no_hardware_cursors = false,
            enable_hyprcursor = true,
            warp_on_change_workspace = 1,
            no_warps = true,
          },

          decoration = {
            rounding = 0,
            rounding_power = 1,
            active_opacity = 1,
            inactive_opacity = 0.8,
            fullscreen_opacity = 1.0,
            dim_inactive = false,
            dim_strength = 0.1,
            dim_special = 0.8,

            shadow = {
              enabled = true,
              range = 4,
              render_power = 3,
              -- offset = "2.5 5",
              -- scale = 1,
              color = "rgba(1a1a1aee)",
              -- color_inactive = "rgba(00000022)",
            },
            blur = {
              enabled = true,
              size = 3,
              passes = 2,
              vibrancy = 0.1696;
              ignore_opacity = true,
              new_optimizations = true,
              special = true,
              popups = true,
            },
          },
        })
        -----------------------------------------------------------------------

        -- Keep the fallback borders until Noctalia first generates its palette.
        local borderTheme = "${config.xdg.stateHome}/noctalia/hyprland-borders.lua"
        local borderThemeFile = io.open(borderTheme, "r")
        if borderThemeFile then
          borderThemeFile:close()
          dofile(borderTheme)
        end

        ------------------------------- ANIMATIONS ----------------------------
        hl.config({ animations = { enabled = true } })

        hl.curve("easeout", { type = "bezier", points = { {0.5, 1}, {0.9, 1} } })
        hl.curve("gentlespring", { type = "spring", mass = 1, stiffness = 250, dampening = 26 })

        hl.animation({ leaf = "fadeIn", enabled = true, speed = 3, bezier = "easeout" })
        hl.animation({ leaf = "fadeLayersIn", enabled = true, speed = 3, bezier = "easeout" })
        hl.animation({ leaf = "fadeOut", enabled = true, speed = 3, bezier = "easeout" })
        hl.animation({ leaf = "fadeLayersOut", enabled = true, speed = 3, bezier = "easeout" })
        hl.animation({ leaf = "fadeSwitch", enabled = true, speed = 2, bezier = "easeout" })
        hl.animation({ leaf = "fadeDim", enabled = true, speed = 3, bezier = "easeout" })
        hl.animation({ leaf = "fadeShadow", enabled = true, speed = 2, bezier = "easeout" })
        hl.animation({ leaf = "border", enabled = true, speed = 2, bezier = "easeout" })
        hl.animation({ leaf = "windowsMove", enabled = true, speed = 3, bezier = "easeout" })
        hl.animation({ leaf = "windowsIn", enabled = true, speed = 3, spring = "gentlespring", style = "popin 90%" })
        hl.animation({ leaf = "windowsOut", enabled = true, speed = 3, bezier = "easeout", style = "popin 90%" })
        hl.animation({ leaf = "layersIn", enabled = true, speed = 3, spring = "gentlespring", style = "slide" })
        hl.animation({ leaf = "layersOut", enabled = true, speed = 3, bezier = "easeout", style = "slide" })
        hl.animation({ leaf = "workspaces", enabled = true, speed = 1.5, bezier = "easeout", style = "slidefade 15%" })
        -----------------------------------------------------------------------

        ------------------------------- MONITORS -------------------------------
        hl.monitor({ output = "DP-1", mode = "3440x1440@165.00", position = "0x0", scale= 1 })
        -- hl.monitor({ output = "DP-2", mode = "1920x1080@120", position = "3440x0", scale = 1, transform = 1 })
        hl.monitor({ output = "HDMI-A-1", mode = "highres", position = "3440x0", scale= 1 })
        ------------------------------------------------------------------------

        ------------------------------- WORKSPACE RULES -------------------------------
        hl.workspace_rule({ workspace = "1", monitor = "DP-1", persistent = true, default = true })
        hl.workspace_rule({ workspace = "2", monitor = "DP-1", persistent = true,})
        hl.workspace_rule({ workspace = "3", monitor = "DP-1", persistent = true,})
        hl.workspace_rule({ workspace = "4", monitor = "DP-1", persistent = true,})
        -------------------------------------------------------------------------------

        ------------------------------- WINDOW/LAYER RULES -------------------------------
        hl.layer_rule({ match = {namespace = "wofi"}, blur = true })
        hl.layer_rule({ match = {namespace = "swayosd"}, above_lock = 2 })
        hl.layer_rule({ match = {namespace = "waybar"}, blur = true, ignore_alpha = 1 })
        hl.layer_rule({ match = {namespace = "notifications"}, blur = true, ignore_alpha = 1 })
        hl.layer_rule({ match = {namespace = "hyprpicker"}, animation = "fade" })
        hl.layer_rule({ match = {namespace = "selection"}, animation = "fade" })
        hl.layer_rule({ match = {namespace = "hyprpaper"}, animation = "fade" })
        hl.layer_rule({ match = {namespace = "^noctalia-(bar-.*|panel|attached-panel)$"}, ignore_alpha = 0.5, blur = true, blur_popups = true })
        hl.layer_rule({ match = {namespace = "app-launcher"}, animation = "fade", blur = true, ignore_alpha = 0.25 })
        hl.layer_rule({ match = {namespace = "agy-voice"}, animation = "fade", blur = true, ignore_alpha = 0.25 })

        local suppressMaximizeRule = hl.window_rule({
            -- Ignore maximize requests from all apps.
            name  = "suppress-maximize-events",
            match = { class = ".*" },

            suppress_event = "maximize",
        })
        suppressMaximizeRule:set_enabled(false)

        -- Bitwarden extension window float
        local function floatBitwarden(w)
          if w.class == "firefox" and w.title:match("Bitwarden Password Manager") and not w.floating then
            hl.dispatch(hl.dsp.window.float({ action = "set", window = w }))
            hl.dispatch(hl.dsp.window.center(w))
          end
        end
        -- Handles initial open via shortcut
        hl.on("window.open", function(w)
          if w.class == "firefox" then
            hl.timer(function()
              floatBitwarden(w) -- w.title should be populated by now
            end, { timeout = 150, type = "oneshot" })
          end
        end)

        hl.window_rule ({
          name = "floating-screen-select",
          match = {initial_title = "Select what to share"},
          float = true,
          size = "monitor_w/4 monitor_h/4",
        })

        hl.window_rule ({
          name = "Write-Email",
          match = {initial_title = "Write.*"},
          float = true,
          size = "monitor_w/2 monitor_h/2",
        })

        hl.window_rule({
          name = "inhibit-idle-fullscreen",
          match = { fullscreen = true },
          idle_inhibit = "fullscreen",
        })

        hl.window_rule({
          name = "middleFloatClass",
          match = { class = "middleFloat" },
          float = true,
          size = "monitor_w/2 monitor_h/2",
        })

        hl.window_rule({
          name = "waypaper",
          match = { initial_class = "waypaper" },
          float = true,
          size = "monitor_w/2 monitor_h/2",
        })

        hl.window_rule({
          name = "prismLauncher",
          match = { initial_class = "org.prismlauncher.PrismLauncher" },
          no_initial_focus = true,
          workspace = "4",
          -- monitor = "DP-1",
        })

        hl.window_rule({
          name = "steamClient",
          match = { initial_class = "steam" },
          no_initial_focus = true,
          -- tile = true, -- Popups become glitchy with this on
          workspace = "4",
          -- monitor = "DP-1",
        })

        hl.window_rule({
          name = "steamSettings",
          match = { initial_title = "Steam Settings" },
          float = true,
          workspace = "4",
          -- monitor = "DP-1",
        })

        hl.window_rule({
          name = "steamGames",
          match = { initial_class = "steam_app.*" },
          opacity = "2 2 2",
          no_blur = true,
          no_initial_focus = true,
          -- tile = true,
          workspace = "3",
          -- monitor = "DP-1",
        })

        hl.window_rule({
          name = "minceraft",
          match = { initial_title = "Minecraft.*" },
          no_blur = true,
          no_initial_focus = true,
          tile = true,
          workspace = "3",
          -- monitor = "DP-1",
        })

        hl.window_rule({
          name = "telegram",
          match = { initial_class = "org.telegram.desktop" },
          no_initial_focus = true,
          workspace = "2",
          -- -- monitor = "DP-2",
        })

        hl.window_rule({
          name = "goofcord",
          match = { initial_class = "goofcord" },
          no_initial_focus = true,
          workspace = "2",
          -- monitor = "DP-2",
        })

        hl.window_rule({
          name = "vesktop",
          match = { initial_class = "vesktop" },
          no_initial_focus = true,
          workspace = "2",
          -- monitor = "DP-2",
        })

        hl.window_rule({
          name = "firefoxBrowser",
          match = { class = "firefox" },
          opaque = true,
          workspace = "1",
          -- monitor = "DP-1",
        })

        hl.window_rule({
          name = "folderSelector",
          match = { initial_title = "Open Folder" },
          float = true,
          size = "window_w/4 window_h/2",
        })

        hl.window_rule({
          name = "bluetooth",
          match = { initial_title = "Bluetooth Devices" },
          float = true,
          size = "window_w/4 window_h/2",
        })

        hl.window_rule({
          name = "sshColorTmpst",
          match = { title = ".*tempest.*" },
          border_size = 2,
          border_color = "rgba(7287fdff) rgba(7287fdaa)",
        })

        -- Keep Pyprland's off-screen repositioning instant, even after config reloads.
        hl.window_rule({
          name = "pypr-offscreen-noanim",
          match = { tag = "pypr_noanim" },
          no_anim = true,
        })

        -----------------------------------------------------------------------

        ------------------------------- ENV VARS -------------------------------
        hl.env( "GTK_THEME", "catppuccin-mocha-lavender-standard+normal" )
        hl.env( "HYPRCURSOR_THEME", "catppuccin-mocha-peach-cursors" )
        hl.env( "HYPRCURSOR_SIZE", "24" )
        hl.env( "XCURSOR_THEME", "catppuccin-mocha-peach-cursors" )
        hl.env( "XCURSOR_SIZE", "24" )
        hl.env( "QT_QPA_PLATFORM", "wayland;xcb" )
        hl.env( "QT_QPA_PLATFORMTHEME", "gtk3" )
        hl.env( "QT_STYLE_OVERRIDE", "gtk3" )
        hl.env( "XDG_CURRENT_DESKTOP", "Hyprland" )
        hl.env( "XDG_SESSION_DESKTOP", "Hyprland" )
        ----------------------------------------------------------------

        ------------------------------- LAYOUTS -------------------------------
        hl.config({ master = { new_status = "slave", new_on_top = true, orientation = "right", mfact = 0.5 } })
        hl.config({ scrolling = {
          follow_focus = true,
          focus_fit_method = 1,
          fullscreen_on_one_column = true,
          column_width = 0.5,
        } })
        -----------------------------------------------------------------------

        ------------------------------- EXEC ON START -------------------------------
        hl.on("hyprland.start", function ()
          hl.dispatch(hl.dsp.focus({ workspace = 1 }))
          local desktop_env = "WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_DESKTOP XDG_DATA_DIRS GTK_THEME HYPRCURSOR_THEME HYPRCURSOR_SIZE XCURSOR_THEME XCURSOR_SIZE QT_QPA_PLATFORM QT_QPA_PLATFORMTHEME QT_STYLE_OVERRIDE"
          hl.exec_cmd("sleep 2 && systemctl --user import-environment " .. desktop_env)
          hl.exec_cmd("sleep 2 && dbus-update-activation-environment --systemd " .. desktop_env)
          hl.exec_cmd("sleep 4 && systemctl --user restart xsettingsd")
          hl.exec_cmd("${lib.getExe appLauncher} --hidden")
          hl.exec_cmd("clipse -listen")
          hl.exec_cmd("openrgb --startminimized")
          -- Finish initializing greetd's login daemon before Hyprlock's PAM unlock.
          -- Keep keyring consumers behind the unlock, including Noctalia's encrypted history.
          hl.exec_cmd([[${pkgs.gnome-keyring}/bin/gnome-keyring-daemon --start --components=secrets && ${lock} && hyprctl eval 'hl.exec_cmd("noctalia"); hl.exec_cmd("nm-applet --indicator"); hl.exec_cmd("steam"); hl.exec_cmd("vesktop")']])
          hl.exec_cmd("blueman-applet")
          hl.exec_cmd("pypr")
          hl.exec_cmd("awww-daemon")
          hl.exec_cmd("wl-paste --type text --watch cliphist store")
          hl.exec_cmd("wl-paste --type image --watch cliphist store")
          hl.exec_cmd("sleep 3 && systemctl --user restart clip-notify")
          -- hl.exec_cmd("Telegram")
          hl.exec_cmd("sleep 5 && openrgb --profile blackout")
        end)
        ----------------------------------------------------------------

        ------------------------------- BINDS -------------------------------
        -- ydotool emits plain-US keycodes; do not change the physical keyboards.
        hl.device({
          name = "ydotoold-virtual-device",
          kb_layout = "us",
          kb_variant = "",
          kb_options = "",
        })
        -- Natural scroll for rapoo mouse
        hl.device({
          name = "rapoo-rapoo-gaming-device",
          natural_scroll = false,
        })
        ---------------------------------------------------------------
        ------------------------------- TOUCHPAD -------------------------------
        hl.config({
          input = {
            touchpad = {
              -- True physical movement direction (content follows finger)
              natural_scroll = true,

              -- Tap the pad surface to left-click
              tap_to_click = true,

              -- Multi-finger taps (e.g., 2 fingers = right click)
              clickfinger_behavior = true,

              -- Disables trackpad momentarily while keys are pressed
              disable_while_typing = true,

              -- Emulate middle click by clicking left + right simultaneously
              middle_button_emulation = false,

              -- Scroll speed modifier
              scroll_factor = 1.0,
            },
          },
        })
        -- Switch workspaces left/right
        hl.gesture({
            fingers = 3,
            direction = "horizontal",
            action = "workspace"
        })

        -- Down fullscreen
        hl.gesture({
          fingers = 3,
          direction = "down",
          mods = "SUPER",
          action = "fullscreen"
        })

        -- Swipe up to open your terminal (lambda execution example)
        hl.gesture({
          fingers = 4,
          direction = "up",
          action = function()
            hl.exec_cmd("kitty")
          end
        })

        -- Tracks your fingers smoothly. Spreading zooms in, squeezing zooms out.
        hl.gesture({
          fingers = 2,
          direction = "pinch", -- Catch-all direction handles both in and out
          action = "cursorZoom",
          mode = "live",
          zoom_level = 1.0 -- Ignored by live mode, but kept as a valid placeholder
        })
        ---------------------------------------------------------------
        ------------------------------ KEYBINDS ---------------------------------
        -- Cycle all built-in layouts, starting from the configured master layout.
        local layouts = { "scrolling", "dwindle", "master", "monocle" }
        local layoutIndex = 3
        hl.bind("${mod} + F1", function()
          layoutIndex = layoutIndex % #layouts + 1
          hl.config({ general = { layout = layouts[layoutIndex] } })
        end)

        hl.bind("${mod} + CTRL + ALT + O", hl.dsp.dpms({ action = "enable" }), { locked = true }) -- DPMS on, including while locked
        -- Wait for the rest of the chord to be released before powering off.
        hl.bind("${mod} + CTRL + ALT + P", function()
          hl.timer(function()
            hl.dispatch(hl.dsp.dpms({ action = "disable" }))
          end, { timeout = 750, type = "oneshot" })
        end, { release = true }) -- DPMS off
        hl.bind("${mod} + mouse:272",           hl.dsp.window.drag(), { mouse = true }) -- mouse:272 = left click
        hl.bind("${mod} + mouse:273",           hl.dsp.window.resize(), { mouse = true }) -- mouse:273 = right click
        hl.bind("CTRL + SHIFT + ALT + C",       hl.dsp.exec_cmd("${lib.getExe autoclicker} toggle"))
        hl.bind("${mod} + SHIFT + Q",           hl.dsp.window.close())
        hl.bind("${mod} + SHIFT + CTRL + Q",    hl.dsp.window.kill())
        hl.bind("XF86AudioPlay", hl.dsp.exec_cmd("playerctl play-pause"), { locked = true })
        hl.bind("XF86AudioNext", hl.dsp.exec_cmd([[playerctl next && sleep 0.5 && notify-send -t 2000 "Now playing" "$(playerctl metadata --format '{{ artist }} - {{ title }}')"]]), { locked = true })
        hl.bind("XF86AudioPrev", hl.dsp.exec_cmd([[playerctl previous && sleep 0.5 && notify-send -t 2000 "Now playing" "$(playerctl metadata --format '{{ artist }} - {{ title }}')"]]), { locked = true })
        hl.bind("XF86AudioMute",                hl.dsp.exec_cmd("wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle"), { locked = true }) -- ; ${swayosd.output-volume}
        hl.bind("XF86AudioRaiseVolume",         hl.dsp.exec_cmd("wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%+"), { locked = true, repeating = true }) -- ; ${swayosd.output-volume}
        hl.bind("XF86AudioLowerVolume",         hl.dsp.exec_cmd("wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-"), { locked = true, repeating = true }) -- ; ${swayosd.output-volume}
        hl.bind("SHIFT + XF86AudioMute",        hl.dsp.exec_cmd("wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle"), { locked = true }) -- ; ${swayosd.input-volume}
        hl.bind("SHIFT + XF86AudioRaiseVolume", hl.dsp.exec_cmd("wpctl set-volume @DEFAULT_AUDIO_SOURCE@ 5%+"), { locked = true, repeating = true }) -- ; ${swayosd.input-volume}"
        hl.bind("SHIFT + XF86AudioLowerVolume", hl.dsp.exec_cmd("wpctl set-volume @DEFAULT_AUDIO_SOURCE@ 5%-"), { locked = true, repeating = true }) -- ; ${swayosd.input-volume}"
        -- hl.bind("Caps_Lock",                 hl.dsp.exec_cmd(${swayosd.caps-lock}))
        hl.bind("${mod} + SHIFT + Return",      hl.dsp.exec_cmd("pypr toggle term")) -- Dropdown terminal
        hl.bind("${mod} + SHIFT + V",           hl.dsp.exec_cmd("pypr toggle volume")) -- Pavucontrol
        hl.bind("${mod} + SHIFT + S",           hl.dsp.exec_cmd("pypr toggle spotify")) -- Spotify
        hl.bind("${mod} + M",                   hl.dsp.exec_cmd("noctalia msg panel-toggle session"))
        hl.bind("${mod} + N",                   hl.dsp.exec_cmd("noctalia msg panel-toggle control-center notifications"))
        hl.bind("${mod} + SHIFT + W",           hl.dsp.exec_cmd("noctalia msg panel-toggle local/motionwall:picker"))
        hl.bind("CTRL + ALT + N",               hl.dsp.exec_cmd("${terminal} --class middleFloat -e hx"))
        hl.bind("${mod} + I",                   hl.dsp.window.pin({ action = "toggle" }))
        hl.bind("Print",                        hl.dsp.exec_cmd("${hyprshot} -z --silent --clipboard-only -m region --freeze"))
        hl.bind("CTRL + Print",                 hl.dsp.exec_cmd("${hyprshot} -z --silent --clipboard-only -m output --freeze"))
        hl.bind("CTRL + SHIFT + Print",         hl.dsp.exec_cmd("${hyprshot} -z --silent --clipboard-only -m window --freeze"))
        hl.bind("${mod} + ALT + L",             hl.dsp.exec_cmd("${lock}"))
        -- "${mod} + SHIFT + D",                hl.dsp.exec_cmd("pkill wofi || wofi --show drun -G --insensitive" -- Main Menu))
        hl.bind("${mod} + D",                   hl.dsp.exec_cmd("${lib.getExe appLauncher}"))
        hl.bind("${mod} + SHIFT + P",           hl.dsp.exec_cmd("${lib.getExe appLauncher} --passwords"))
        hl.bind("${mod} + A",                   hl.dsp.exec_cmd("agy-voice --cwd /home/rakki/Projects/NixConfig --duplex"))
        hl.bind("${mod} + SHIFT + A",           hl.dsp.exec_cmd("agy-voice --cwd /home/rakki/Projects/NixConfig --duplex --ptt-press"))
        hl.bind("${mod} + SHIFT + A",           hl.dsp.exec_cmd("agy-voice --ptt-release"), { release = true })
        hl.bind("${mod} + ALT + D",             hl.dsp.exec_cmd("pkill wofi || wofi --show run -G --insensitive")) -- Main Menu
        hl.bind("${mod} + V",                   hl.dsp.exec_cmd("pkill clipse & ${terminal} --class middleFloat -e clipse"))
        hl.bind("${mod} + RETURN",              hl.dsp.exec_cmd("${terminal}")) -- terminal
        hl.bind("${mod} + ALT + C",             hl.dsp.exec_cmd("pkill qalc & ${terminal} --class middleFloat -e qalc")) -- calculator (qalculate)
        hl.bind("${mod} + Z",                   hl.dsp.exec_cmd("pypr zoom")) -- Toggle Desktop Zoom
        hl.bind("${mod} + E",                   hl.dsp.exec_cmd("${filesGUI}"))
        hl.bind("${mod} + SHIFT + E",           hl.dsp.exec_cmd("${terminal} -e ${files}"))
        hl.bind("${mod} + SHIFT + F",           hl.dsp.window.fullscreen({ mode = "fullscreen" }))

        -- Cycle scrolling column widths; toggle maximized mode in other layouts.
        local columnWidths = { "fit active", "colresize 0.5", "colresize 0.333" }
        local columnWidthIndex = {}
        hl.bind("${mod} + F", function()
          local window = hl.get_active_window()
          if window == nil then return end

          if hl.get_config("general:layout") ~= "scrolling" then
            hl.dispatch(hl.dsp.window.fullscreen({ mode = "maximized" }))
            return
          end

          local index = (columnWidthIndex[window.address] or 0) % #columnWidths + 1
          hl.dispatch(hl.dsp.layout(columnWidths[index]))
          columnWidthIndex[window.address] = index
        end)
        hl.on("window.close", function(window)
          columnWidthIndex[window.address] = nil
        end)

        -- Dont float kitty-dropterm and pwvycontrol
        hl.bind("${mod} + SPACE", function()
          local w = hl.get_active_window()
          -- Don't float pyprland scratchpads — they manage their own float state
          if w ~= nil and (w.class == "kitty-dropterm" or w.class == "com.saivert.pwvucontrol") then
            return
          end
          hl.dispatch(hl.dsp.window.float({ action = "toggle" }))
        end)
        -----------------------------------------------------------------------

        ------------------------------- Workspace/Window keys -------------------------------
        -- Map keys 1 through 9, and 0 (for workspace 10)
        for i = 1, 10 do
          local key = i % 10  -- Maps index 10 to key "0"

          -- Focus workspace
          hl.bind("${mod} + "         .. key, hl.dsp.focus({ workspace = i }))

          -- Move active window to workspace and follow
          hl.bind("${mod} + SHIFT + " .. key, hl.dsp.window.move({ workspace = i, follow = true }))

          -- Move active window to workspace and DON'T follow
          hl.bind("${mod} + CTRL + "  .. key, hl.dsp.window.move({ workspace = i, follow = false }))
        end
        -- Cycle tiled windows, including hidden windows in monocle.
        hl.bind("${mod} + Tab",         hl.dsp.window.cycle_next({ next = true, tiled = true }))
        hl.bind("${mod} + SHIFT + Tab", hl.dsp.window.cycle_next({ next = false, tiled = true }))

        -- Move focus with Vim keys or arrow keys in any layout.
        hl.bind("${mod} + H",     hl.dsp.focus({ direction = "l" }))
        hl.bind("${mod} + L",     hl.dsp.focus({ direction = "r" }))
        hl.bind("${mod} + K",     hl.dsp.focus({ direction = "u" }))
        hl.bind("${mod} + J",     hl.dsp.focus({ direction = "d" }))
        hl.bind("${mod} + left",  hl.dsp.focus({ direction = "l" }))
        hl.bind("${mod} + right", hl.dsp.focus({ direction = "r" }))
        hl.bind("${mod} + up",    hl.dsp.focus({ direction = "u" }))
        hl.bind("${mod} + down",  hl.dsp.focus({ direction = "d" }))

        -- Move windows with Vim keys or arrow keys
        hl.bind("${mod} + SHIFT + H",     hl.dsp.window.move({ direction = "l"}))
        hl.bind("${mod} + SHIFT + L",     hl.dsp.window.move({ direction = "r"}))
        hl.bind("${mod} + SHIFT + K",     hl.dsp.window.move({ direction = "u"}))
        hl.bind("${mod} + SHIFT + J",     hl.dsp.window.move({ direction = "d"}))
        hl.bind("${mod} + SHIFT + left",  hl.dsp.window.move({ direction = "l"}))
        hl.bind("${mod} + SHIFT + right", hl.dsp.window.move({ direction = "r"}))
        hl.bind("${mod} + SHIFT + up",    hl.dsp.window.move({ direction = "u"}))
        hl.bind("${mod} + SHIFT + down",  hl.dsp.window.move({ direction = "d"}))

        -- Resize scrolling columns incrementally
        hl.bind("${mod} + CTRL + H", hl.dsp.layout("colresize -0.05"), { repeating = true })
        hl.bind("${mod} + CTRL + L", hl.dsp.layout("colresize +0.05"), { repeating = true })

        -- Intake/expel windows from/to right column (scrolling layout)
        hl.bind("${mod} + bracketleft", function()
          hl.dispatch(hl.dsp.layout("focus r"))
          hl.dispatch(hl.dsp.window.move({ direction = "l" }))
        end)
        hl.bind("${mod} + bracketright", function()
          hl.dispatch(hl.dsp.window.move({ direction = "r" }))
          hl.dispatch(hl.dsp.layout("focus l"))
        end)
        -----------------------------------------------------------------------
      '';
  };
}
