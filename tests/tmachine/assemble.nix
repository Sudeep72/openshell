# SPDX-License-Identifier: Apache-2.0

# Package the ordered changes alongside links to the distro disk.
{
  pkgs,
}:

let
  lib = pkgs.lib;

  # Combine only the changes, never the distro. GNU tar in the guest reads
  # SCHILY xattrs. A tar stream is already aligned to QEMU's 512-byte sectors.
  archive =
    layers:
    "bsdtar --format=pax --options xattrheader=SCHILY -cf layers.tar ${
      lib.concatMapStringsSep " " (layer: "@${layer}") layers
    }";

in
{
  mkEnvironment =
    {
      name,
      image,
      layers,
      inputs ? null,
    }:
    pkgs.runCommand name
      {
        preferLocalBuild = true;
        allowSubstitutes = false;
        nativeBuildInputs = [ pkgs.libarchive ];
        LC_ALL = "C.UTF-8";
      }
      ''
        mkdir "$out"
        cd "$out"
        for file in rootfs.qcow2 vmlinuz initrd root-args; do
          ln -s "${image}/$file" "$file"
        done
        ${archive layers}
        ${lib.optionalString (inputs != null) "ln -s ${inputs} inputs.ext4"}
        cat ${image}/identity > identity
        sha256sum layers.tar ${lib.optionalString (inputs != null) "inputs.ext4"} >> identity
      '';
}
