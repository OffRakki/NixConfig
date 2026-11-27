{
  home.persistence."/persist".directories = [
    "sync"
    "Games"
    ".nv"
    ".factorio"
    ".runelite"
    ".local/share/osu"
    ".local/share/BeamNG"
    ".local/share/waydroid"
    ".local/share/flatpak"
    ".local/share/containers"
    ".local/share/TelegramDesktop"
    ".local/share/PrismLauncher"
    ".local/share/Polyfrost"
    ".local/share/applications"
    ".local/share/keyrings"
    ".local/state/quickshell"
    ".local/state/wireplumber"
    ".local/share/icons"
    ".var/app/com.bambulab.BambuStudio"
    ".var/app/org.vinegarhq.Sober"
    ".config/ds4u"
    ".config/sunshine"
    ".config/shiru"
    ".config/jj"
    ".config/vesktop"
    ".config/dconf"
    ".config/OpenRGB"
    ".cache/nix-index"
    {
      directory = ".config/gh";
      mode = "0700";
    }
    {
      directory = ".ssh";
      mode = "0700";
    }
  ];
}
