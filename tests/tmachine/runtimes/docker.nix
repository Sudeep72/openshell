# SPDX-License-Identifier: Apache-2.0

{
  mkLayer,
  runtimeFact,
  testEnvFile,
}:
# Docker's configuration for tests. Its packages come from
# packages.nix (ubuntuDocker), whose scripts create the docker group and enable
# containerd, docker.socket and docker.service.
mkLayer {
  name = "base-docker";
  distro = "ubuntu";
  spec = {
    files = [
      {
        path = "usr/lib/sysusers.d/tmachine-docker.conf";
        content = "m tmachine docker\n";
      }
      {
        # docker.service is Type=notify and Requires=docker.socket, so
        # ordering tmachine-ready.target after it is sufficient.
        path = "etc/systemd/system/tmachine-ready.target.d/docker.conf";
        content = "[Unit]\nRequires=docker.service\nAfter=docker.service\n";
      }
      (runtimeFact {
        name = "docker";
        rootless = false;
        socket = "/var/run/docker.sock";
      })
      (testEnvFile "container-engine" {
        OPENSHELL_TEST_CONTAINER_ENGINE = "docker";
      })
    ];
  };
}
