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
      k3sConsumer = library.mkEnvironment {
        name = "k3s-consumer";
        base = bases.ubuntu-k3s;
        features = [
          features.otlp
          features.oidc
        ];
      };
      k3sConflict = library.mkEnvironment {
        name = "k3s-conflict";
        base = bases.ubuntu-k3s;
        features = [
          features.keycloak
          features.additional-ca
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
    assert expect features.keycloak "k3s" true;
    assert expect features.otlp "podman" true;
    assert expect features.otlp "docker" false;
    assert expect features.otlp "k3s" true;
    assert expect features.ipv6 "k3s" true;
    assert expect features.ipv6 "podman" false;
    # A universal feature runs on a plain base.
    assert expect consumerFile "none" true;
    assert expect features.additional-ca "none" false;
    assert expect features.additional-ca "k3s" true;
    assert expect features.oidc "docker" true;
    assert expect features.oidc "podman" false;
    assert expect features.oidc "k3s" true;
    assert expect features.podman-userns.auto "podman" true;
    assert expect features.podman-userns.auto "docker" false;
    assert expect features.cdi "none" false;
    assert expect features.cdi "k3s" false;
    assert expect features.driver-config "podman" true;
    assert expect {
      name = "typo";
      contianer = { };
    } "docker" false;
    # k3s implementations: kubernetes fields are checked, and only k3s
    # takes them; a chart with a setup script evaluates.
    assert expect {
      name = "typo";
      k3s.kubernetes.manfests = [ ];
    } "k3s" false;
    assert expect {
      name = "wrong-runtime";
      docker.kubernetes = { };
    } "docker" false;
    assert expect {
      name = "both";
      k3s.kubernetes = {
        namespace = "x";
        manifests = [ (pkgs.writeText "m.yaml" "") ];
        chart.src = pkgs.writeText "c.tgz" "";
      };
    } "k3s" false;
    assert expect {
      name = "no-namespace";
      k3s.kubernetes.ready = [ "deployment/x" ];
    } "k3s" false;
    assert expect {
      name = "chart";
      k3s.kubernetes = {
        namespace = "x";
        chart = {
          src = pkgs.writeText "c.tgz" "";
          values.replicas = 1;
        };
        ready = [ "deployment/x" ];
        setup = pkgs.writeText "setup.sh" "";
        values.gatewayConfig."openshell.gateway.otlp".endpoint = "http://x";
      };
    } "k3s" true;
    # k3s imports a k3s implementation's images.
    assert lib.assertMsg (
      map (image: image.path) (layers.applyFeature features.otlp targets.k3s).images == [
        "k3s-airgap-images/${(builtins.head features.otlp.k3s.kubernetes.images).name}.zst"
      ]
    ) "tmachine-layers: otlp's image isn't staged for k3s";
    # Two features setting the same chart value fail instead of one silently
    # winning: keycloak and additional-ca each set the gateway's trust.
    assert lib.assertMsg (
      !(builtins.tryEval k3sConflict.disk.drvPath).success
    ) "tmachine-layers: keycloak and additional-ca on k3s should conflict";
    pkgs.writeText "tmachine-layers-check" ''
      consumer environment: ${builtins.unsafeDiscardStringContext consumer.disk.drvPath}
      k3s consumer environment: ${builtins.unsafeDiscardStringContext k3sConsumer.disk.drvPath}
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
