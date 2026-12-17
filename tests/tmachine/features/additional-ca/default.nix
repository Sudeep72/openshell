# SPDX-License-Identifier: Apache-2.0

# A gateway trusting an additional destination CA whose key the tests read,
# for the additional-ca suites and the Docker driver suite in
# ai-openshell/desktop.
{ pkgs, tmachineLib, ... }:
let
  configMap = "openshell-test-additional-ca";
  local = {
    nativeBuildInputs = [ pkgs.openssl ];
    extraBuild = builtins.readFile ./generate-ca.sh;
    files = [
      {
        path = "etc/openshell-test/additional-ca/ca.pem";
        src = "ca.pem";
      }
      {
        path = "etc/openshell-test/additional-ca/ca-key.pem";
        src = "ca-key.pem";
        mode = "0600";
        uid = 1000;
        gid = 1000;
      }
      (tmachineLib.gatewayOverrideFile "additional-ca" ''
        [openshell.supervisor.network]
        additional_ca_bundle = "/etc/openshell-test/additional-ca/ca.pem"
      '')
      (tmachineLib.testEnvFile "additional-ca" {
        OPENSHELL_TEST_ADDITIONAL_CA_CERT = "/etc/openshell-test/additional-ca/ca.pem";
        OPENSHELL_TEST_ADDITIONAL_CA_KEY = "/etc/openshell-test/additional-ca/ca-key.pem";
      })
    ];
  };
in
{
  name = "additional-ca";
  docker = local;
  podman = local;
  # Supervisors get the CA from a ConfigMap, and the gateway trusts it too,
  # for token endpoints tests serve on the node (provider-refresh).
  k3s = {
    inherit (local) nativeBuildInputs extraBuild;
    files = [
      (builtins.elemAt local.files 0)
      (builtins.elemAt local.files 1)
      # The gateway runs in a pod: it reaches servers on the node by the
      # name sandboxes use. The cni0 bridge address reaches the node from
      # pods by another address (provider-rotation's wrong-host checks).
      (tmachineLib.testEnvFile "additional-ca" {
        OPENSHELL_TEST_ADDITIONAL_CA_CERT = "/etc/openshell-test/additional-ca/ca.pem";
        OPENSHELL_TEST_ADDITIONAL_CA_KEY = "/etc/openshell-test/additional-ca/ca-key.pem";
        OPENSHELL_TEST_GATEWAY_REMOTE = "1";
        OPENSHELL_TEST_SECOND_HOST_ADDRESS = "10.42.0.1";
      })
    ];
    kubernetes = {
      setup = ./k3s-setup.sh;
      values = {
        supervisor.network.additionalCaConfigMapName = configMap;
        # The gateway trusts only this CA for its own outbound TLS.
        server = {
          extraEnv = [
            {
              name = "SSL_CERT_FILE";
              value = "/etc/openshell-test-additional-ca/ca.crt";
            }
          ];
          extraVolumes = [
            {
              name = "openshell-test-additional-ca";
              configMap.name = configMap;
            }
          ];
          extraVolumeMounts = [
            {
              name = "openshell-test-additional-ca";
              mountPath = "/etc/openshell-test-additional-ca";
              readOnly = true;
            }
          ];
        };
      };
    };
  };
}
