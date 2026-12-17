# SPDX-License-Identifier: Apache-2.0

# The tmachine Nix library: what another repository needs to define its own
# tmachine environments and wrappers. The flake exports it as
# `lib.<system>.tmachine`; core's own environments and wrappers
# (config.nix) are built with it too.
{
  pkgs,
  qemu,
  images,
  assemble,
  mkInputsDisk,
  applyFeature,
  tmachine,
  testRunnerUnwrapped,
}:

rec {
  # Core's Ansible tree. Installers and testsuites name playbooks in it as
  # "${ansible}/playbooks/<playbook>.yaml". Its ansible.cfg finds the
  # inventory and roles next to itself, in the store.
  ansible = ./ansible;

  # An environment: a base plus features.
  #
  # - base: one of `bases`, or the same shape: `machine` ("ubuntu" or
  #   "fedora"), `layers` (file layers), and optional `runtime` ("docker",
  #   "podman", "k3s"), `rootless` and `images` (for the inputs disk).
  # - features: feature attrsets (`features`, or your own; see
  #   README.md, Adding a feature, for the fields); nested lists are flattened.
  #   A feature that can't run on the base fails here, naming both.
  # - install: an optional hook ({ playbooks; inputs; vars; }) run when
  #   OpenShell is installed, merged with the features' hooks.
  #
  # `disk` is the environment's boot files (setup disk, kernel, initrd and an
  # inputs disk with the base's and features' images), assembled locally.
  mkEnvironment =
    {
      name,
      base,
      features ? [ ],
      install ? null,
    }:
    let
      lib = pkgs.lib;
      image = images.${base.machine};
      target = {
        distro = base.machine;
        runtime = base.runtime or null;
        rootless = base.rootless or false;
      };
      featureList = lib.flatten features;
      applied = map (feature: applyFeature feature target) featureList;
      # k3s implementations give OpenShell's chart values in their own files,
      # and Helm keeps only the last value at a path (a list is replaced
      # whole), so two features must not set the same path.
      helmPaths =
        let
          leaves =
            prefix: value:
            if builtins.isAttrs value && !lib.isDerivation value then
              lib.concatLists (lib.mapAttrsToList (key: v: leaves (prefix ++ [ key ]) v) value)
            else
              [ prefix ];
        in
        lib.concatLists (
          lib.zipListsWith (
            feature: a:
            map (path: {
              feature = feature.name;
              inherit path;
            }) (leaves [ ] (a.helmValues or { }))
          ) featureList applied
        );
      helmConflicts = lib.concatMap (
        a:
        map (b: "${a.feature} and ${b.feature} both set Helm value ${lib.concatStringsSep "." a.path}") (
          lib.filter (
            b:
            b.feature != a.feature
            && b.feature > a.feature
            && (lib.lists.hasPrefix a.path b.path || lib.lists.hasPrefix b.path a.path)
          ) helmPaths
        )
      ) helmPaths;
      # One entry per path; the same path from two layers must be the same
      # file.
      imageList = lib.foldl' (
        acc: entry:
        let
          seen = lib.findFirst (other: other.path == entry.path) null acc;
        in
        if seen == null then
          acc ++ [ entry ]
        else if
          toString seen.src == toString entry.src && (seen.zstd or false) == (entry.zstd or false)
        then
          acc
        else
          throw "environment ${name}: two features put different files at ${entry.path} on the inputs disk"
      ) [ ] (base.images or [ ] ++ lib.concatMap (a: a.images or [ ]) applied);
      inputs = if imageList == [ ] then null else mkInputsDisk imageList;
      hooks = lib.filter (hook: hook != null) ([ install ] ++ map (a: a.install or null) applied);
      mergedInstall = {
        playbooks = lib.concatMap (hook: hook.playbooks or [ ]) hooks;
        inputs = lib.foldl' (acc: hook: acc // hook.inputs or { }) { } hooks;
        vars = lib.foldl' (acc: hook: acc // hook.vars or { }) { } hooks;
      };
    in
    assert lib.assertMsg (helmConflicts == [ ]) "environment ${name}: ${builtins.head helmConflicts}";
    {
      inherit name;
      disk = assemble.mkDisk {
        name = "tmachine-env-${name}";
        layers = [
          "${image}/rootfs.tar.zst"
        ]
        ++ base.layers
        ++ lib.concatMap (a: a.layers or [ ]) applied;
        # `identity` is a digest of the boot files, which tmachine keys
        # install disks on. The store path isn't enough: assembly is
        # reproducible, but the distro bases and package-manager layers it
        # stacks are built in VMs and aren't, so after a local GC and rebuild
        # the same path can hold different bytes.
        extraCommands = ''
          ln -s ${image}/vmlinuz "$out/vmlinuz"
          ln -s ${image}/initrd "$out/initrd"
          ${lib.optionalString (inputs != null) ''ln -s ${inputs} "$out/inputs.ext4"''}
          (cd "$out" && sha256sum rootfs.qcow2 vmlinuz initrd ${
            lib.optionalString (inputs != null) "inputs.ext4"
          }) > "$out/identity"
        '';
      };
    }
    // lib.optionalAttrs (hooks != [ ]) { install = mergedInstall; };

  # A repository's tmachine: its config and the `tmachine` and
  # `openshell-test-runner` wrappers.
  #
  # - environments: a list of `mkEnvironment` results. The flake must also
  #   expose them as `legacyPackages.<system>.${envsAttr}` (`environments`
  #   below), which the wrappers build on demand, so a job fetches only the
  #   environment it runs.
  # - installers, testsuites: lists of { name; playbooks; inputs; vars; }
  #   (`vars` is optional; testsuites may set `interactive`). Playbooks are
  #   store paths. Both maps become Ansible extra-vars: `inputs` are files,
  #   store paths or paths relative to the artifacts directory
  #   (TMACHINE_ARTIFACTS, `<repository root>/artifacts` by default), and a
  #   missing one is an error; `vars` are literal values, passed as they are.
  #
  # The wrappers run from the repository's checkout (they use its root to
  # find the flake and the artifacts) and need `nix` on PATH, as under
  # `nix run`.
  mkTmachine =
    {
      environments,
      installers,
      testsuites,
      envsAttr ? "tmachine-envs",
      name ? "tmachine",
    }:
    let
      config = (pkgs.formats.yaml { }).generate "${name}-config.yaml" {
        # Only names and install hooks: each environment's files are built on
        # demand, not pulled in by the config.
        environments = map (env: removeAttrs env [ "disk" ]) environments;
        inherit installers testsuites;
      };

      # Prints an environment's boot files, for TMACHINE_RESOLVE_ENVIRONMENT:
      # it builds `${envsAttr}.<environment>` from the checkout's flake.
      # tmachine runs it when it isn't given --environment-dir; the binary
      # makes no git or Nix calls itself.
      resolveEnvironment = pkgs.writeShellApplication {
        name = "${name}-resolve-environment";
        runtimeInputs = [ pkgs.git ];
        text = ''
          root=$(git rev-parse --show-toplevel)
          # nix comes from PATH: the wrappers run under `nix run`.
          exec nix build --no-link --print-out-paths "$root#${envsAttr}.$1"
        '';
      };

      env = {
        ANSIBLE_CONFIG = "${ansible}/ansible.cfg";
        TMACHINE_CONFIG = "${config}";
        TMACHINE_RESOLVE_ENVIRONMENT = "${resolveEnvironment}/bin/${name}-resolve-environment";
      };
      # Inputs default to the checkout's artifacts directory.
      setArtifacts = ''
        : "''${TMACHINE_ARTIFACTS:=$(git rev-parse --show-toplevel)/artifacts}"
        export TMACHINE_ARTIFACTS
      '';
      vmTools = [
        qemu
        pkgs.ansible
        pkgs.git
        pkgs.sshpass
      ];

      # `runtimeInputs` and `runtimeEnv` add to the runner, e.g. toolchains
      # for building test bundles.
      mkTestRunner =
        {
          runtimeInputs ? [ ],
          runtimeEnv ? { },
        }:
        pkgs.writeShellApplication {
          name = "openshell-test-runner";
          runtimeInputs =
            vmTools
            ++ [
              pkgs.cargo-nextest
              pkgs.coreutils
            ]
            ++ runtimeInputs;
          runtimeEnv = env // runtimeEnv;
          text = setArtifacts + ''
            exec ${testRunnerUnwrapped}/bin/openshell-test-runner "$@"
          '';
        };
    in
    {
      inherit config mkTestRunner;
      tmachine = pkgs.writeShellApplication {
        inherit name;
        runtimeInputs = vmTools;
        runtimeEnv = env;
        text = setArtifacts + ''
          exec ${tmachine}/bin/tmachine --config ${config} "$@"
        '';
      };
      # Without toolchains: for runs given `--bundle` or `--program`.
      testRunner = mkTestRunner { };
      environments = pkgs.lib.listToAttrs (
        map (env: pkgs.lib.nameValuePair env.name env.disk) environments
      );
    };
}
