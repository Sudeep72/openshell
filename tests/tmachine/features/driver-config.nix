# SPDX-License-Identifier: Apache-2.0

# Caller driver config with volume and bind mounts, for the driver-config
# suite.
_: {
  name = "driver-config";
  driverSettings = {
    allow_driver_config = true;
    enable_bind_mounts = true;
    resource_admission.enabled = false;
  };
}
