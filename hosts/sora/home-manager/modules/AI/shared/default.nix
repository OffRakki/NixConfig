{
  pkgs,
  inputs,
  osConfig,
  ...
}: let
  ollamaContextLength =
    osConfig.virtualisation.oci-containers.containers.ollama.environment.OLLAMA_CONTEXT_LENGTH or null;
  tools = import ./tools.nix {
    inherit pkgs inputs ollamaContextLength;
  };
in {
  imports = [
    ./tg-bridge.nix
  ];

  services.tg-bridge = {
    enable = true;
    dotsReleaseRepo = "hyprwm/Hyprland";
  };

  home.packages = [
    tools.rea
    tools.piWebAccessMcp
    tools.piIntercom
    tools.piIntercomMcp
    tools.bili
    tools.ollamaCheck
    pkgs.agent-browser
    pkgs.chromium
  ];
}
