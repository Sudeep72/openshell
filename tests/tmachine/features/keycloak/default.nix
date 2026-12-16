# SPDX-License-Identifier: Apache-2.0

# Keycloak, for the keycloak-provider-refresh suite and, with the oidc
# feature, the oidc-auth suite. On Docker and Podman it serves plain HTTP on
# the VM's loopback. On k3s it runs in the cluster over HTTPS, with a CA the
# VM and the gateway trust.
{ pkgs, tmachineLib, ... }:
let
  realm = "/etc/openshell-test/keycloak/realm.json";
  # The Service's ClusterIP, in the range Kubernetes keeps for static
  # addresses.
  address = "10.43.15.80";
  withAddress =
    file:
    pkgs.runCommand (baseNameOf file) { } ''
      sed 's|@address@|${address}|g' ${file} > "$out"
      chmod --reference=${file} "$out"
    '';
  tls = pkgs.runCommand "openshell-test-keycloak-tls" {
    nativeBuildInputs = [ pkgs.openssl ];
  } (builtins.readFile ./generate-tls.sh);
in
{
  name = "keycloak";
  container = {
    name = "openshell-keycloak";
    image = tmachineLib.image {
      name = "quay.io/keycloak/keycloak";
      tag = "24.0";
      digest = "sha256:f8ade94c1d0ad2f2fa7734a455fee5392764f402c43ca35e9af6bf63a2541dc9";
      hash = {
        aarch64 = "sha256-Fmkj/HYrubOTvavja3zoUWx1qkNO/XPJhK6Rcy74b5Q=";
        x86_64 = "sha256-dUWtdXUREfz3Jf88TplNH8hvoxJ4eJbxjhcJ9yJhg/A=";
      };
    };
    ports = [ "127.0.0.1:8180:8080" ];
    env = {
      KEYCLOAK_ADMIN = "admin";
      KEYCLOAK_ADMIN_PASSWORD = "admin";
    };
    volumes = [ "${realm}:/opt/keycloak/data/import/realm.json:ro" ];
    args = [
      "start-dev"
      "--import-realm"
    ];
    # Succeeds once Keycloak has imported the realm.
    ready = "curl -fsS -o /dev/null --retry 120 --retry-delay 1 --retry-all-errors http://127.0.0.1:8180/realms/openshell/.well-known/openid-configuration";
  };
  kubernetes = {
    namespace = "keycloak";
    manifests = [ (withAddress ./k3s.yaml) ];
    ready = [ "deployment/keycloak" ];
    setup = withAddress ./k3s-setup.sh;
    # The gateway trusts only the Keycloak CA for its own outbound TLS, which
    # covers OIDC discovery and the provider refresh token endpoint.
    values.server = {
      extraEnv = [
        {
          name = "SSL_CERT_FILE";
          value = "/etc/openshell-test-keycloak/ca.crt";
        }
      ];
      extraVolumes = [
        {
          name = "openshell-test-keycloak-ca";
          hostPath = {
            path = "/etc/openshell-test/keycloak/ca";
            type = "Directory";
          };
        }
      ];
      extraVolumeMounts = [
        {
          name = "openshell-test-keycloak-ca";
          mountPath = "/etc/openshell-test-keycloak";
          readOnly = true;
        }
      ];
    };
  };
  files = [
    (
      {
        path = "etc/openshell-test/keycloak/realm.json";
        src = "${../../../../scripts/keycloak-realm.json}";
      }
      // tmachineLib.containerFile
    )
  ];
  testEnv = {
    OPENSHELL_TEST_KEYCLOAK_ISSUER = "http://127.0.0.1:8180/realms/openshell";
    OPENSHELL_TEST_KEYCLOAK_CLIENT_ID = "openshell-cli";
    OPENSHELL_TEST_KEYCLOAK_USERNAME = "admin@test";
    OPENSHELL_TEST_KEYCLOAK_PASSWORD = "admin";
  };
  runtime.k3s = {
    testEnv.OPENSHELL_TEST_KEYCLOAK_ISSUER = "https://keycloak.keycloak.svc.cluster.local/realms/openshell";
    files = [
      {
        path = "etc/openshell-test/keycloak/tls/tls.crt";
        src = "${tls}/tls.crt";
        mode = "0644";
      }
      # Keycloak runs as uid 1000.
      {
        path = "etc/openshell-test/keycloak/tls/tls.key";
        src = "${tls}/tls.key";
        mode = "0600";
        uid = 1000;
        gid = 1000;
      }
      {
        path = "etc/openshell-test/keycloak/ca/ca.crt";
        src = "${tls}/ca.pem";
        mode = "0644";
      }
      # k3s-setup.sh adds it to the node's trust store.
      {
        path = "usr/local/share/ca-certificates/openshell-test-keycloak.crt";
        src = "${tls}/ca.pem";
        mode = "0644";
      }
    ];
  };
}
