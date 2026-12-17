# SPDX-License-Identifier: Apache-2.0

{
  pkgs,
  layers,
  library,
  bases,
  features,
}:
{
  flake-parts,
  system,
  tmachineModule,
}:
let
  consumerFile = {
    name = "consumer-file";
    files = [
      {
        path = "etc/consumer";
        content = "ok\n";
      }
    ];
  };
in
{
  # Evaluation-only checks of the layer model (flake check tmachine-layers):
  # features run where they say and throw elsewhere, and an environment
  # composed only through the exported library evaluates.
  tmachine-layers =
    let
      lib = pkgs.lib;
      targets = {
        docker = {
          distro = "ubuntu";
          runtime = "docker";
          rootless = false;
        };
        podman = {
          distro = "fedora";
          runtime = "podman";
          rootless = true;
        };
        k3s = {
          distro = "ubuntu";
          runtime = "k3s";
          rootless = false;
        };
        none = {
          distro = "fedora";
          runtime = null;
          rootless = false;
        };
      };
      # Applies a feature (or a list of them) and forces its layers.
      applies =
        feature: target:
        (builtins.tryEval (
          builtins.deepSeq (map (f: map (d: d.drvPath) (layers.applyFeature f target).layers) (
            lib.flatten [ feature ]
          )) true
        )).success;
      expect =
        feature: runtime: supported:
        lib.assertMsg (
          applies feature targets.${runtime} == supported
        ) "tmachine-layers: expected ${runtime} ${if supported then "to run" else "to reject"} the layer";
      # Distinct hooks and images must come from exactly one implementation.
      split = {
        name = "split";
        docker.install.vars.mode = "local";
        k3s.images = [
          {
            path = "cluster";
            src = ./checks.nix;
          }
        ];
      };
      local = layers.applyFeature split targets.docker;
      cluster = layers.applyFeature split targets.k3s;
      # The library alone, as another repository uses it.
      consumer = library.mkEnvironment {
        name = "consumer";
        base = bases.ubuntu-docker-rootful;
        features = [
          features.keycloak
          consumerFile
        ];
      };
      duplicateImage =
        zstd:
        library.mkEnvironment {
          name = "duplicate-image";
          base = bases.ubuntu // {
            images = [
              {
                path = "fixture";
                src = ./checks.nix;
              }
              {
                path = "fixture";
                src = ./checks.nix;
                inherit zstd;
              }
            ];
          };
        };
    in
    assert (builtins.tryEval (duplicateImage false).disk.drvPath).success;
    assert !(builtins.tryEval (duplicateImage true).disk.drvPath).success;
    assert local.install.vars.mode == "local" && local.images == [ ];
    assert cluster.install == null && cluster.images == split.k3s.images;
    assert expect split "none" false;
    assert expect (split // { files = [ ]; }) "docker" false;
    assert expect (split // { podman.fiels = [ ]; }) "docker" false;
    assert expect (consumerFile // { runtimes = [ "docker" ]; }) "docker" false;
    assert expect (consumerFile // { driverSettings = { }; }) "docker" false;
    assert expect {
      name = "wrong-engine";
      k3s.container = { };
    } "k3s" false;
    assert expect features.keycloak "docker" true;
    assert expect features.keycloak "podman" true;
    assert expect features.keycloak "k3s" false;
    assert expect features.otlp "podman" true;
    assert expect features.otlp "docker" false;
    assert expect features.ipv6 "k3s" true;
    assert expect features.ipv6 "podman" false;
    assert expect features.additional-ca "none" true;
    assert expect features.additional-ca "k3s" true;
    assert expect features.oidc "docker" true;
    assert expect features.oidc "podman" false;
    assert expect features.podman-userns.auto "podman" true;
    assert expect features.podman-userns.auto "docker" false;
    assert expect features.cdi "none" false;
    assert expect features.cdi "k3s" false;
    assert expect features.driver-config "podman" true;
    assert expect {
      name = "typo";
      contianer = { };
    } "docker" false;
    pkgs.writeText "tmachine-layers-check" ''
      consumer environment: ${builtins.unsafeDiscardStringContext consumer.disk.drvPath}
    '';

  # Evaluates a flake-parts consumer of flakeModules.tmachine: core's
  # base and features by name, its own feature, and the outputs the
  # module sets.
  tmachine-flake-module =
    let
      consumerWith =
        environments:
        flake-parts.lib.mkFlake { inputs.self = { }; } {
          systems = [ system ];
          imports = [ tmachineModule ];
          perSystem.tmachine = {
            inherit environments;
            installers = [ "binaries" ];
          };
        };
      consumer = consumerWith {
        docker = {
          base = "ubuntu-docker-rootful";
          features = [
            "additional-ca"
            consumerFile
          ];
        };
        podman = {
          base = "fedora-podman-rootless";
          features = [ "podman-userns.auto" ];
        };
      };
      envs = consumer.legacyPackages.${system}.tmachine-envs;
      # A feature on a runtime it doesn't run on fails evaluation.
      rejected =
        (builtins.tryEval
          (consumerWith {
            wrong = {
              base = "ubuntu-docker-rootful";
              features = [ "otlp" ];
            };
          }).legacyPackages.${system}.tmachine-envs.wrong.drvPath
        ).success;
    in
    assert pkgs.lib.assertMsg (!rejected) "tmachine-flake-module: otlp on Docker should fail";
    pkgs.writeText "tmachine-flake-module-check" ''
      docker: ${builtins.unsafeDiscardStringContext envs.docker.drvPath}
      podman: ${builtins.unsafeDiscardStringContext envs.podman.drvPath}
      tmachine: ${builtins.unsafeDiscardStringContext consumer.packages.${system}.tmachine.drvPath}
      matrix: ${
        builtins.unsafeDiscardStringContext consumer.packages.${system}.openshell-test-matrix.drvPath
      }
    '';
}
