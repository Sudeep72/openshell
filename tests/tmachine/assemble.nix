# SPDX-License-Identifier: Apache-2.0

# Normalize each distro once. Environments deliver only the ordered changes.
{
  pkgs,
  qemu,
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

  # Normalize the cloud filesystem once, while the extraction VM's tar is
  # still local to the build. mkfs drops xattrs other than capabilities.
  normalize = size: ''
    export LC_ALL=C.UTF-8 E2FSPROGS_FAKE_TIME=315532800
    python3 ${./scripts/collect-xattrs.py} < rootfs.tar > xattrs.debugfs &
    collector=$!
    mkfs.ext4 -q -F -I 256 -L tmachine-root \
      -U 6f0a3c58-5e1e-4b8a-9a9e-1b7f2f6d0c11 -E hash_seed=6f0a3c58-5e1e-4b8a-9a9e-1b7f2f6d0c11 \
      -d - rootfs.ext4 ${size} < rootfs.tar
    wait "$collector"
    debugfs -w -f xattrs.debugfs rootfs.ext4 > /dev/null 2> debugfs.log
    if grep -v '^debugfs [0-9]' debugfs.log; then
      echo "debugfs failed to apply xattrs" >&2
      exit 1
    fi
    mkdir -p "$out"
    qemu-img convert -O qcow2 -c -o compression_type=zstd rootfs.ext4 "$out/rootfs.qcow2"
  '';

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
        for file in rootfs.qcow2 vmlinuz initrd; do
          ln -s "${image}/$file" "$file"
        done
        ${archive layers}
        ${lib.optionalString (inputs != null) "ln -s ${inputs} inputs.ext4"}
        cat ${image}/identity > identity
        sha256sum layers.tar ${lib.optionalString (inputs != null) "inputs.ext4"} >> identity
      '';

  # Two small layers covering what assembly must get right: last-wins file
  # contents, numeric owners, security.capability (applied by mkfs.ext4),
  # security.selinux and a binary POSIX ACL (applied by debugfs), directories
  # merging xattrs, and an overwritten file dropping its earlier label.
  testLayers = pkgs.runCommand "tmachine-assemble-test-layers" {
    nativeBuildInputs = [ pkgs.python3 ];
  } "python3 ${./scripts/assemble-test-layers.py} \"$out\"";

  testDisk =
    pkgs.runCommand "tmachine-assemble-test-disk"
      {
        nativeBuildInputs = [
          qemu
          pkgs.e2fsprogs
          pkgs.libarchive
          pkgs.python3
        ];
        allowSubstitutes = false;
      }
      ''
        ${archive [
          "${testLayers}/base.tar"
          "${testLayers}/upper.tar"
        ]}
        mv layers.tar rootfs.tar
        ${normalize "16M"}
      '';

  check =
    pkgs.runCommand "tmachine-assemble-check"
      {
        # CI rebuilds this with `nix build --rebuild` to check assembly is
        # reproducible.
        passthru.disk = testDisk;
        nativeBuildInputs = [
          qemu
          pkgs.e2fsprogs
        ];
      }
      ''
        qemu-img convert -O raw ${testDisk}/rootfs.qcow2 disk.ext4
        run() { debugfs -R "$1" disk.ext4 2>/dev/null; }
        expect() {
          if ! run "$1" | grep -q -- "$2"; then
            echo "debugfs '$1' does not show '$2':" >&2
            run "$1" >&2
            exit 1
          fi
        }
        expect "cat /etc/hosts" "^new$"
        expect "cat /etc/newdir/secret" "^ok$"
        expect "stat /etc/newdir/secret" "User:  1000   Group:  1000"
        expect "ea_get /etc security.selinux" "etc_t"
        expect "ea_get /etc security.selinux" "system_u"
        expect "ea_get /etc user.marker" "upper"
        expect "ea_get /etc/ping security.selinux" "ping_exec_t"
        expect "ea_list /etc/ping" "security.capability"
        expect "ea_get /etc/newdir security.selinux" "container_file_t"
        expect "ea_list /var/acl" "system.posix_acl_access"
        expect 'ea_get "/etc/a\x2db.slice" security.selinux' "systemd_unit_file_t"
        expect 'ea_get "/etc/q""t" security.selinux' "etc_t"
        if run "ea_list /etc/hosts" | grep -q security.selinux; then
          echo "the overwritten /etc/hosts kept the base layer's label" >&2
          exit 1
        fi
        touch "$out"
      '';
in
{
  inherit mkEnvironment normalize check;
}
