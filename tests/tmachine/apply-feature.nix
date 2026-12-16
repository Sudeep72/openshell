# SPDX-License-Identifier: Apache-2.0

{
  pkgs,
  mkLayer,
  fixtures,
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
  containerRuntimes = builtins.attrNames fixtures;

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

  containerSpec =
    if container == null then
      { }
    else
      fixtures.${target.runtime} {
        inherit container;
        inherit (target) rootless;
        archive = "${name}.tar";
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
