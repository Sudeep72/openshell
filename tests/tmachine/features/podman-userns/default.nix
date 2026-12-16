# SPDX-License-Identifier: Apache-2.0

# The Podman gateway's user-namespace mode, for the Podman driver suite in
# ai-openshell/desktop: one feature per mode (`features.podman-userns.auto`,
# ...), published to tests as OPENSHELL_TEST_PODMAN_USERNS.
{ tmachineLib, ... }:
builtins.mapAttrs
  (
    mode: settings:
    {
      name = "podman-userns";
      runtimes = [ "podman" ];
      files = [
        (tmachineLib.testEnvFile "podman-userns" {
          OPENSHELL_TEST_PODMAN_USERNS = mode;
        })
      ];
    }
    // (if settings == null then { } else { driverSettings = settings; })
  )
  {
    default = null;
    auto.userns = "auto";
    keep-id.userns = "keep-id";
    private = {
      userns = "private";
      uidmap = [
        "0:0:1"
        "1:1:65535"
      ];
      gidmap = [
        "0:0:1"
        "1:1:65535"
      ];
    };
  }
