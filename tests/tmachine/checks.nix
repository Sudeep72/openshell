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
      # The problems applying a feature (or a list of them) reports; with
      # none, its layers and images are forced too.
      problemsOf =
        feature: target:
        let
          applied = map (f: layers.applyFeature f target) (lib.flatten [ feature ]);
          problems = lib.concatMap (a: a.problems) applied;
        in
        if problems != [ ] then
          problems
        else
          builtins.deepSeq (map (a: [
            (map (d: d.drvPath) a.layers)
            (map (i: toString i.src) a.images)
          ]) applied) [ ];
      fixtureImage = features.keycloak.container.image;
      # Each case: a feature, a runtime, and `null` if it runs there or a
      # substring of the first problem it must report.
      cases = [
        [
          features.keycloak
          "docker"
          null
        ]
        [
          features.keycloak
          "podman"
          null
        ]
        [
          features.keycloak
          "k3s"
          null
        ]
        [
          features.otlp
          "podman"
          null
        ]
        [
          features.otlp
          "k3s"
          null
        ]
        [
          features.otlp
          "docker"
          "runs on podman or k3s"
        ]
        [
          features.ipv6
          "k3s"
          null
        ]
        [
          features.ipv6
          "podman"
          "runs on k3s"
        ]
        [
          features.additional-ca
          "none"
          null
        ]
        [
          features.additional-ca
          "k3s"
          null
        ]
        [
          features.oidc
          "docker"
          null
        ]
        [
          features.oidc
          "k3s"
          null
        ]
        [
          features.oidc
          "podman"
          "runs on docker or k3s"
        ]
        [
          features.podman-userns.auto
          "podman"
          null
        ]
        [
          features.podman-userns.auto
          "docker"
          "runs on podman"
        ]
        [
          features.cdi
          "none"
          "not a base without a container runtime"
        ]
        [
          features.cdi
          "k3s"
          "driverSettings are for Docker and Podman"
        ]
        [
          features.driver-config
          "podman"
          null
        ]
        [
          {
            name = "typo";
            contianer = { };
          }
          "docker"
          "unknown field contianer"
        ]
        [
          {
            name = "typo";
            runtime.dokcer = { };
          }
          "docker"
          "unknown runtime dokcer"
        ]
        [
          {
            name = "container-only";
            container = {
              name = "c";
              image = fixtureImage;
              ready = "true";
            };
          }
          "k3s"
          "no kubernetes block"
        ]
        [
          {
            name = "typo";
            kubernetes.manfests = [ ];
          }
          "k3s"
          "unknown kubernetes field manfests"
        ]
        [
          {
            name = "both";
            kubernetes = {
              namespace = "x";
              manifests = [ (pkgs.writeText "m.yaml" "") ];
              chart.src = pkgs.writeText "c.tgz" "";
            };
          }
          "k3s"
          "both manifests and a chart"
        ]
        [
          {
            name = "no-namespace";
            kubernetes.ready = [ "deployment/x" ];
          }
          "k3s"
          "namespace is needed"
        ]
        [
          {
            name = "chart";
            kubernetes = {
              namespace = "x";
              chart = {
                src = pkgs.writeText "c.tgz" "";
                values.replicas = 1;
              };
              ready = [ "deployment/x" ];
              setup = pkgs.writeText "setup.sh" "";
              values.server.extraEnv = [ ];
            };
            gateway.openshell.gateway.otlp.endpoint = "http://x";
          }
          "k3s"
          null
        ]
      ];
      failures = lib.concatMap (
        case:
        let
          feature = builtins.elemAt case 0;
          runtime = builtins.elemAt case 1;
          expected = builtins.elemAt case 2;
          problems = problemsOf feature targets.${runtime};
          names = lib.concatMapStringsSep "+" (f: f.name) (lib.flatten [ feature ]);
        in
        if expected == null then
          lib.optional (problems != [ ]) "${names} on ${runtime}: ${builtins.head problems}"
        else
          lib.optional (
            problems == [ ] || !lib.hasInfix expected (builtins.head problems)
          ) "${names} on ${runtime}: expected \"${expected}\", got ${builtins.toJSON problems}"
      ) cases;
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
    assert lib.assertMsg (failures == [ ]) "tmachine-layers:\n${lib.concatStringsSep "\n" failures}";
    # k3s imports the container image of a fixture that runs there.
    assert lib.assertMsg (
      map (image: image.path) (layers.applyFeature features.keycloak targets.k3s).images == [
        "k3s-airgap-images/${fixtureImage.name}.zst"
      ]
    ) "tmachine-layers: keycloak's image isn't staged for k3s";
    assert lib.assertMsg (
      layers.helmGatewayConfig {
        openshell.gateway.otlp = {
          endpoint = "e";
          agent.enabled = true;
        };
      } == {
        "openshell.gateway.otlp".endpoint = "e";
        "openshell.gateway.otlp.agent".enabled = true;
      }
    ) "tmachine-layers: gateway tables don't render as the chart's gatewayConfig";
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
