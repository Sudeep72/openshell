// SPDX-FileCopyrightText: Copyright (c) 2025-2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result, bail, ensure};
use blake3::Hasher;

use super::layer::hash_file;

/// The environment variable naming a program that prints an environment's
/// directory, given its name (see [`EnvironmentDisk::resolve`]).
pub const RESOLVE_ENVIRONMENT: &str = "TMACHINE_RESOLVE_ENVIRONMENT";

/// An environment's boot files, prepared by the caller (the Nix wrappers
/// build `tmachine-envs.<environment>`): the distro disk, kernel and initrd,
/// the first-boot layers, and an optional read-only image inputs disk.
#[derive(Clone, Debug)]
pub struct EnvironmentDisk {
    dir: PathBuf,
    pub(super) root_args: String,
    pub(super) layers: Option<String>,
}

impl EnvironmentDisk {
    /// Use the environment directory `dir`, which must hold `rootfs.qcow2`,
    /// `vmlinuz`, `initrd` and `root-args`. Layered environments also have `layers.tar` and
    /// its digest in `identity`. Either layout may include `inputs.ext4`.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        let dir = dir
            .canonicalize()
            .with_context(|| format!("environment directory {}", dir.display()))?;
        for file in ["rootfs.qcow2", "vmlinuz", "initrd"] {
            ensure!(
                dir.join(file).is_file(),
                "environment directory {} has no {file}",
                dir.display()
            );
        }
        let archive = dir.join("layers.tar");
        let identity = dir.join("identity");
        let layers = if identity.exists() {
            std::fs::read_to_string(&identity)?
                .lines()
                .find_map(|line| line.strip_suffix("  layers.tar").map(str::to_owned))
        } else {
            None
        };
        if let Some(hash) = &layers {
            ensure!(
                hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid layers.tar digest"
            );
            let size = archive.metadata().context("missing layers.tar")?.len();
            ensure!(size > 0 && size % 512 == 0, "invalid layers.tar size");
        } else {
            ensure!(!archive.exists(), "missing layers.tar digest in identity");
        }
        let root_args = std::fs::read_to_string(dir.join("root-args")).context("read root-args")?;
        Ok(Self {
            dir,
            layers,
            root_args,
        })
    }

    /// Use `dir` if given; otherwise run the program named by
    /// [`RESOLVE_ENVIRONMENT`] with the environment's name as its only
    /// argument and use the directory it prints. The Nix wrappers set it to
    /// a script that builds `tmachine-envs.<environment>`.
    pub async fn resolve(environment: &str, dir: Option<&Path>) -> Result<Self> {
        if let Some(dir) = dir {
            return Self::open(dir);
        }
        let resolver = std::env::var_os(RESOLVE_ENVIRONMENT).with_context(|| {
            format!(
                "no environment directory: pass --environment-dir, or set {RESOLVE_ENVIRONMENT} \
                 to a program that prints it (`nix run .#tmachine` and \
                 `.#openshell-test-runner` do)"
            )
        })?;
        Self::resolve_with(Path::new(&resolver), environment).await
    }

    async fn resolve_with(resolver: &Path, environment: &str) -> Result<Self> {
        let output = tokio::process::Command::new(resolver)
            .kill_on_drop(true)
            .arg(environment)
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .stdout(Stdio::piped())
            .spawn()
            .with_context(|| format!("run {}", resolver.display()))?
            .wait_with_output()
            .await
            .with_context(|| format!("wait for {}", resolver.display()))?;
        ensure!(
            output.status.success(),
            "{} {environment} failed ({})",
            resolver.display(),
            output.status
        );
        let stdout = String::from_utf8(output.stdout).context("resolver output is not UTF-8")?;
        let mut lines = stdout.lines().filter(|line| !line.trim().is_empty());
        let (Some(dir), None) = (lines.next(), lines.next()) else {
            bail!(
                "{} {environment} must print one directory, printed {stdout:?}",
                resolver.display()
            );
        };
        Self::open(dir.trim())
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Identifies the environment's files, for the install cache, whose
    /// overlays name the distro disk by its canonical path: that path, and the
    /// digest the Nix assembly writes to `identity`, or else a hash of the
    /// files. Not the store path: the bases and package-manager layers aren't
    /// reproducible, so a rebuilt environment can hold different bytes at the
    /// same path.
    pub(super) fn identity(&self) -> Result<Vec<u8>> {
        let rootfs = self.rootfs();
        let backing = rootfs
            .canonicalize()
            .with_context(|| format!("canonicalize {}", rootfs.display()))?;
        let mut hasher = Hasher::new();
        let backing = backing.as_os_str().as_encoded_bytes();
        hasher.update(&(backing.len() as u64).to_le_bytes());
        hasher.update(backing);
        let identity = self.dir.join("identity");
        if identity.is_file() {
            hash_file(&mut hasher, &identity)
                .with_context(|| format!("hash {}", identity.display()))?;
            return Ok(hasher.finalize().as_bytes().to_vec());
        }
        let files = [
            Some(self.rootfs()),
            Some(self.kernel()),
            Some(self.initrd()),
            Some(self.dir.join("root-args")),
            self.inputs(),
        ];
        for file in files.into_iter().flatten() {
            hash_file(&mut hasher, &file).with_context(|| format!("hash {}", file.display()))?;
        }
        Ok(hasher.finalize().as_bytes().to_vec())
    }

    pub fn rootfs(&self) -> PathBuf {
        self.dir.join("rootfs.qcow2")
    }

    pub(super) fn kernel(&self) -> PathBuf {
        self.dir.join("vmlinuz")
    }

    pub(super) fn initrd(&self) -> PathBuf {
        self.dir.join("initrd")
    }

    pub(super) fn inputs(&self) -> Option<PathBuf> {
        let inputs = self.dir.join("inputs.ext4");
        inputs.exists().then_some(inputs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_requires_the_boot_files() {
        let dir = tempfile::tempdir().unwrap();
        assert!(EnvironmentDisk::open(dir.path()).is_err());
        boot_files(dir.path());
        let disk = EnvironmentDisk::open(dir.path()).unwrap();
        assert!(disk.inputs().is_none());
    }

    fn boot_files(dir: &Path) {
        for file in ["rootfs.qcow2", "vmlinuz", "initrd", "root-args"] {
            std::fs::write(dir.join(file), file).unwrap();
        }
    }

    fn resolver(dir: &Path, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("resolve");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[tokio::test]
    async fn resolve_runs_the_resolver_with_the_name() {
        let env = tempfile::tempdir().unwrap();
        boot_files(env.path());
        let bin = tempfile::tempdir().unwrap();
        // Prints the directory only for the expected name, passed as one
        // argument even with shell metacharacters in it.
        let script = format!(
            "[ \"$#\" = 1 ] && [ \"$1\" = 'a b;$(x)' ] && echo {}",
            env.path().display()
        );
        let disk = EnvironmentDisk::resolve_with(&resolver(bin.path(), &script), "a b;$(x)")
            .await
            .unwrap();
        assert_eq!(disk.path(), env.path().canonicalize().unwrap());
    }

    #[tokio::test]
    async fn resolve_fails_on_a_failing_or_ambiguous_resolver() {
        let bin = tempfile::tempdir().unwrap();
        let failing = resolver(bin.path(), "exit 3");
        assert!(
            EnvironmentDisk::resolve_with(&failing, "env")
                .await
                .is_err()
        );
        let two = tempfile::tempdir().unwrap();
        let ambiguous = resolver(two.path(), "echo /a; echo /b");
        assert!(
            EnvironmentDisk::resolve_with(&ambiguous, "env")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_slow_resolver_can_be_cancelled() {
        let bin = tempfile::tempdir().unwrap();
        let slow = resolver(bin.path(), "exec sleep 2");
        let result = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            EnvironmentDisk::resolve_with(&slow, "env"),
        )
        .await;
        assert!(result.is_err(), "resolver blocked the runtime until exit");
    }

    #[tokio::test]
    async fn resolve_prefers_the_given_directory() {
        let env = tempfile::tempdir().unwrap();
        boot_files(env.path());
        let disk = EnvironmentDisk::resolve("any", Some(env.path()))
            .await
            .unwrap();
        assert_eq!(disk.path(), env.path().canonicalize().unwrap());
    }

    #[test]
    fn layers_require_a_digest_and_a_complete_block_device() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        boot_files(root);
        let archive = root.join("layers.tar");
        std::fs::write(&archive, [0; 512]).unwrap();
        assert!(EnvironmentDisk::open(root).is_err());
        let manifest = |hash: &str| {
            std::fs::write(root.join("identity"), format!("{hash}  layers.tar\n")).unwrap();
        };
        manifest("invalid");
        assert!(EnvironmentDisk::open(root).is_err());
        manifest(&"a".repeat(64));
        let first = EnvironmentDisk::open(root).unwrap().identity().unwrap();
        manifest(&"b".repeat(64));
        assert_ne!(
            first,
            EnvironmentDisk::open(root).unwrap().identity().unwrap()
        );
        std::fs::write(&archive, [0; 511]).unwrap();
        assert!(EnvironmentDisk::open(root).is_err());
        std::fs::remove_file(&archive).unwrap();
        assert!(EnvironmentDisk::open(root).is_err());
    }

    #[test]
    fn identity_outside_the_store_changes_with_the_files() {
        let dir = tempfile::tempdir().unwrap();
        boot_files(dir.path());
        let disk = EnvironmentDisk::open(dir.path()).unwrap();
        let before = disk.identity().unwrap();
        std::fs::write(dir.path().join("rootfs.qcow2"), "changed").unwrap();
        assert_ne!(before, disk.identity().unwrap());
    }

    #[test]
    fn identity_uses_the_assembly_digest() {
        // A rebuilt environment at the same path gets a new digest.
        let dir = tempfile::tempdir().unwrap();
        boot_files(dir.path());
        std::fs::write(dir.path().join("identity"), "first").unwrap();
        let disk = EnvironmentDisk::open(dir.path()).unwrap();
        let before = disk.identity().unwrap();
        std::fs::write(dir.path().join("identity"), "rebuilt").unwrap();
        assert_ne!(before, disk.identity().unwrap());
    }

    #[test]
    fn identity_changes_when_the_files_move() {
        // An install overlay names its backing disk by path, so the same
        // bytes in another directory must not reuse it.
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        boot_files(a.path());
        boot_files(b.path());
        let from_a = EnvironmentDisk::open(a.path()).unwrap().identity().unwrap();
        let from_b = EnvironmentDisk::open(b.path()).unwrap().identity().unwrap();
        assert_ne!(from_a, from_b);
    }
}
