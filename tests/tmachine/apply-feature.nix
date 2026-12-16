# SPDX-License-Identifier: Apache-2.0

# applyFeature: validates a feature and turns it into layers and images for
# a base's target ({ distro; runtime = "docker" | "podman" | "k3s" | null;
# rootless; }). The fields are documented in README.md ("Adding a
# feature"). What a feature shares across runtimes is handled here; each
# runtime's realizer adds what is specific to it (its fixture, how gateway
# settings reach the gateway, where images go).
{
  pkgs,
  mkLayer,
  unit,
  testEnvFile,
  podmanFixture,
  k3sFixture,
}:
let
  lib = pkgs.lib;
  featureFields = [
    "name"
    "files"
    "dirs"
    "symlinks"
    "units"
    "nativeBuildInputs"
    "extraBuild"
    "images"
    "container"
    "kubernetes"
    "gateway"
    "driverSettings"
    "testEnv"
    "runtime"
    "runtimes"
    "install"
  ];
  containerFields = [
    "name"
    "image"
    "ready"
    "ports"
    "env"
    "volumes"
    "args"
  ];
  kubernetesFields = [
    "namespace"
    "manifests"
    "chart"
    "ready"
    "setup"
    "images"
    "values"
  ];
  knownRuntimes = [
    "docker"
    "podman"
    "k3s"
  ];
  # Fields a runtime section may set.
  sectionFields = lib.subtractLists [
    "name"
    "runtime"
    "runtimes"
  ] featureFields;
  unknownIn = known: attrs: lib.subtractLists known (builtins.attrNames attrs);
  list = lib.concatStringsSep ", ";

  # A gateway.toml drop-in, for runtimes whose gateway the binaries
  # installer runs.
  gatewayToml =
    name: gateway: driver: driverSettings:
    lib.optional (gateway != { } || driverSettings != null) {
      path = "etc/openshell-test/gateway-overrides.d/${name}.toml";
      src = "${(pkgs.formats.toml { }).generate "${name}-gateway.toml" (
        lib.recursiveUpdate gateway {
          openshell = {
            version = 2;
          }
          // lib.optionalAttrs (driverSettings != null) {
            drivers.${driver} = driverSettings;
          };
        }
      )}";
      mode = "0644";
    };

  # What each runtime adds: { problems; files; dirs; units; images; }.
  realizers = {
    docker =
      { name, feature, ... }:
      let
        container = feature.container or null;
      in
      {
        files = gatewayToml name (feature.gateway or { }) "docker" (feature.driverSettings or null);
        units = lib.optional (container != null) (unit {
          # Docker has no Quadlet: load the image and start the container
          # once.
          name = "tmachine-${container.name}.service";
          requiredBy = [ "tmachine-ready.target" ];
          text = ''
            [Unit]
            Description=OpenShell test ${container.name} fixture
            Requires=tmachine-inputs.service docker.service
            After=tmachine-inputs.service docker.service
            Before=tmachine-ready.target

            [Service]
            Type=oneshot
            RemainAfterExit=yes
            TimeoutStartSec=300
            ExecStart=docker load -i /mnt/tmachine-inputs/${name}.tar
            # The container persists from an earlier boot (the install step
            # boots once before the test session).
            ExecStart=-docker rm --force --volumes ${container.name}
            ExecStart=docker run --detach --name ${container.name} ${
              lib.concatStringsSep " " (
                map (p: "--publish ${p}") (container.ports or [ ])
                ++ lib.mapAttrsToList (k: v: "--env ${k}=${v}") (container.env or { })
                ++ map (v: "--volume ${v}") (container.volumes or [ ])
                ++ [ container.image.ref ]
                ++ container.args or [ ]
              )
            }
            ExecStart=${container.ready}
          '';
        });
        images = lib.optional (container != null) {
          path = "${name}.tar";
          src = container.image;
        };
      };

    podman =
      {
        name,
        feature,
        target,
      }:
      let
        container = feature.container or null;
        fixture = podmanFixture {
          inherit (target) rootless;
          name = container.name;
          image = container.image.ref;
          archive = "${name}.tar";
          inherit (container) ready;
          container = lib.concatStrings (
            map (p: "PublishPort=${p}\n") (container.ports or [ ])
            ++ lib.mapAttrsToList (k: v: "Environment=${k}=${v}\n") (container.env or { })
            ++ map (v: "Volume=${v}\n") (container.volumes or [ ])
            ++ lib.optional ((container.args or [ ]) != [ ]) "Exec=${lib.concatStringsSep " " container.args}\n"
          );
        };
      in
      if container == null then
        { files = gatewayToml name (feature.gateway or { }) "podman" (feature.driverSettings or null); }
      else
        {
          inherit (fixture) dirs units;
          files =
            fixture.files
            ++ gatewayToml name (feature.gateway or { }) "podman" (feature.driverSettings or null);
          images = [
            {
              path = "${name}.tar";
              src = container.image;
            }
          ];
        };

    k3s =
      { name, feature, ... }:
      let
        kubernetes = feature.kubernetes or { };
        fixture = k3sFixture {
          inherit name kubernetes;
          gateway = feature.gateway or { };
          containerImage = feature.container.image or null;
        };
      in
      fixture
      // {
        problems =
          lib.optional (
            feature ? container && !(feature ? kubernetes)
          ) "has a container but no kubernetes block, so it can't run on k3s"
          ++ lib.optional (feature ? driverSettings) "driverSettings are for Docker and Podman, not k3s"
          ++ fixture.problems;
      };

    # A base without a container runtime (plain ubuntu or fedora).
    none =
      { name, feature, ... }:
      {
        problems = lib.optional (
          feature ? container || feature ? driverSettings
        ) "needs Docker or Podman, not a base without a container runtime";
        files = gatewayToml name (feature.gateway or { }) null null;
      };
  };
in
rawFeature: target:
let
  name = rawFeature.name or (throw "tmachine: a feature has no name");
  runtimeKey = if target.runtime == null then "none" else target.runtime;
  runtimeName =
    if target.runtime == null then "a base without a container runtime" else target.runtime;
  sections = rawFeature.runtime or { };
  section = if target.runtime == null then { } else sections.${target.runtime} or { };
  # The runtime's section over the shared fields: lists appended, attrsets
  # merged (the section's values win).
  feature =
    rawFeature
    // lib.mapAttrs (
      key: value:
      if !(rawFeature ? ${key}) then
        value
      else if builtins.isList value then
        rawFeature.${key} ++ value
      else if builtins.isAttrs value && !lib.isDerivation value then
        lib.recursiveUpdate rawFeature.${key} value
      else
        throw "tmachine: feature ${name}: runtime.${target.runtime}.${key} can't be merged with its ${key}"
    ) section;
  runtimes = rawFeature.runtimes or null;
  realized = realizers.${runtimeKey} { inherit name feature target; };

  problems =
    lib.optional (
      unknownIn featureFields rawFeature != [ ]
    ) "unknown field ${list (unknownIn featureFields rawFeature)} (known: ${list featureFields})"
    ++ lib.optional (
      unknownIn knownRuntimes sections != [ ]
    ) "unknown runtime ${list (unknownIn knownRuntimes sections)} (known: ${list knownRuntimes})"
    ++ lib.concatMap (
      rt:
      lib.optional (unknownIn sectionFields sections.${rt} != [ ])
        "unknown runtime.${rt} field ${list (unknownIn sectionFields sections.${rt})}"
    ) (lib.intersectLists knownRuntimes (builtins.attrNames sections))
    ++ lib.optional (
      unknownIn containerFields (feature.container or { }) != [ ]
    ) "unknown container field ${list (unknownIn containerFields feature.container)}"
    ++
      lib.optional (unknownIn kubernetesFields (feature.kubernetes or { }) != [ ])
        "unknown kubernetes field ${list (unknownIn kubernetesFields feature.kubernetes)} (known: ${list kubernetesFields})"
    ++ lib.optional (
      runtimes != null && !builtins.elem target.runtime runtimes
    ) "runs on ${lib.concatStringsSep " or " runtimes}, not ${runtimeName}"
    ++ realized.problems or [ ];

  runtimeSpecific =
    runtimes != null
    || sections != { }
    || builtins.any (field: rawFeature ? ${field}) [
      "container"
      "kubernetes"
      "gateway"
      "driverSettings"
    ];
  files =
    feature.files or [ ]
    ++ lib.optional (feature.testEnv or { } != { }) (testEnvFile name feature.testEnv)
    ++ realized.files or [ ];
  dirs = feature.dirs or [ ] ++ realized.dirs or [ ];
  symlinks = feature.symlinks or [ ];
  units = feature.units or [ ] ++ realized.units or [ ];
  empty = files == [ ] && dirs == [ ] && symlinks == [ ] && units == [ ];
  guard =
    value:
    if problems == [ ] then value else throw "tmachine: feature ${name}: ${builtins.head problems}";
in
{
  # Checks read `problems` without forcing the rest.
  inherit problems;
  layers = guard (
    lib.optional (!empty) (mkLayer {
      name =
        "feature-${name}"
        + lib.optionalString runtimeSpecific "-${toString target.runtime}${lib.optionalString target.rootless "-rootless"}";
      spec = { inherit files dirs symlinks; };
      inherit units;
      distro = target.distro;
      nativeBuildInputs = feature.nativeBuildInputs or [ ];
      extraBuild = feature.extraBuild or "";
    })
  );
  images = guard (feature.images or [ ] ++ realized.images or [ ]);
  install = guard (feature.install or null);
}
