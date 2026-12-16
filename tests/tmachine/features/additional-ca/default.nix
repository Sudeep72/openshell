# SPDX-License-Identifier: Apache-2.0

# An additional destination CA that supervisors trust and whose key the tests
# read, for the additional-ca suites and the Docker driver suite in
# ai-openshell/desktop. On k3s it reaches the supervisors in a ConfigMap, and
# the gateway trusts it too, for token endpoints tests serve on the node
# (provider-refresh).
{ pkgs, ... }:
let
  ca = pkgs.runCommand "openshell-test-additional-ca" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir -p "$out"
    cd "$out"
    ${builtins.readFile ./generate-ca.sh}
  '';
  configMap = "openshell-test-additional-ca";
  manifest = pkgs.runCommand "openshell-test-additional-ca.yaml" { } ''
    {
      printf 'apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: ${configMap}\n  namespace: openshell\ndata:\n  ca.crt: |\n'
      sed 's/^/    /' ${ca}/ca.pem
    } > "$out"
  '';
  containerGateway.gateway.openshell.supervisor.network.additional_ca_bundle =
    "/etc/openshell-test/additional-ca/ca.pem";
in
{
  name = "additional-ca";
  files = [
    {
      path = "etc/openshell-test/additional-ca/ca.pem";
      src = "${ca}/ca.pem";
    }
    {
      path = "etc/openshell-test/additional-ca/ca-key.pem";
      src = "${ca}/ca-key.pem";
      mode = "0600";
      uid = 1000;
      gid = 1000;
    }
  ];
  testEnv = {
    OPENSHELL_TEST_ADDITIONAL_CA_CERT = "/etc/openshell-test/additional-ca/ca.pem";
    OPENSHELL_TEST_ADDITIONAL_CA_KEY = "/etc/openshell-test/additional-ca/ca-key.pem";
  };
  kubernetes = {
    namespace = "openshell";
    manifests = [ manifest ];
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
  runtime = {
    docker = containerGateway;
    podman = containerGateway;
    # The gateway runs in a pod and reaches the node as sandboxes do, as
    # host.openshell.internal. The cni0 bridge address reaches the node from
    # pods by another address (provider-rotation's wrong-host checks).
    k3s.testEnv = {
      OPENSHELL_TEST_GATEWAY_REMOTE = "1";
      OPENSHELL_TEST_SECOND_HOST_ADDRESS = "10.42.0.1";
    };
  };
}
