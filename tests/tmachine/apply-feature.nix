# SPDX-License-Identifier: Apache-2.0

{
  pkgs,
  mkLayer,
  unit,
  podmanFixture,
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
    "driverSettings"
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
  containerRuntimes = [
    "docker"
    "podman"
  ];

in
feature: target:
let
  name = feature.name or (throw "tmachine: a feature has no name");
  fail = msg: throw "tmachine: feature ${name}: ${msg}";
  unknown = lib.subtractLists featureFields (builtins.attrNames feature);
  unknownContainer = lib.subtractLists containerFields (
    builtins.attrNames (feature.container or { })
  );
  runtimeName =
    if target.runtime == null then "a base without a container runtime" else target.runtime;
  runtimes = feature.runtimes or null;
  container = feature.container or null;
  driverSettings = feature.driverSettings or null;
  needsEngine = container != null || driverSettings != null;
  runtimeSpecific = needsEngine || runtimes != null;

  podman = podmanFixture {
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
  # Docker has no Quadlet: load the image and start the container once.
  docker = unit {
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
  };
  containerSpec =
    if container == null then
      { }
    else if target.runtime == "podman" then
      {
        inherit (podman) dirs files units;
      }
    else
      {
        units = [ docker ];
      };

  driverFile = lib.optional (driverSettings != null) {
    path = "etc/openshell-test/gateway-overrides.d/${name}.toml";
    src = "${(pkgs.formats.toml { }).generate "${name}-gateway.toml" {
      openshell = {
        version = 2;
        drivers.${target.runtime} = driverSettings;
      };
    }}";
    mode = "0644";
  };

  files = feature.files or [ ] ++ containerSpec.files or [ ] ++ driverFile;
  dirs = feature.dirs or [ ] ++ containerSpec.dirs or [ ];
  symlinks = feature.symlinks or [ ];
  units = feature.units or [ ] ++ containerSpec.units or [ ];
  empty = files == [ ] && dirs == [ ] && symlinks == [ ] && units == [ ];
in
if unknown != [ ] then
  fail "unknown field ${lib.concatStringsSep ", " unknown} (known: ${lib.concatStringsSep ", " featureFields})"
else if unknownContainer != [ ] then
  fail "unknown container field ${lib.concatStringsSep ", " unknownContainer}"
else if runtimes != null && !builtins.elem target.runtime runtimes then
  fail "runs on ${lib.concatStringsSep " or " runtimes}, not ${runtimeName}"
else if needsEngine && !builtins.elem target.runtime containerRuntimes then
  fail "needs Docker or Podman, not ${runtimeName}"
else
  {
    layers = lib.optional (!empty) (mkLayer {
      name =
        "feature-${name}"
        + lib.optionalString runtimeSpecific "-${target.runtime}${lib.optionalString target.rootless "-rootless"}";
      inherit
        files
        dirs
        symlinks
        units
        ;
      distro = target.distro;
      nativeBuildInputs = feature.nativeBuildInputs or [ ];
      extraBuild = feature.extraBuild or "";
    });
    images =
      feature.images or [ ]
      ++ lib.optional (container != null) {
        path = "${name}.tar";
        src = container.image;
      };
    install = feature.install or null;
  }
