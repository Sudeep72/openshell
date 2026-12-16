#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Build a canonical, deterministic PAX .tar.zst layer without root."""

import argparse
import io
import json
import posixpath
import subprocess
import sys
import tarfile
from pathlib import Path


def norm_path(raw: str) -> str:
    p = raw.lstrip("/")
    while p.startswith("./"):
        p = p[2:]
    p = p.rstrip("/")
    return "" if p in ("", ".") else p


def parse_mode(val, default: int) -> int:
    if val is None:
        return default
    if isinstance(val, int):
        return val
    return int(str(val), 8)


def ensure_parent_dirs(entries: dict, path: str, existing: set[str]) -> None:
    """Add missing parents as root-owned 0755 directories.

    Directories that need another mode or owner belong in `spec.dirs`, which
    is applied before any file so its entries are already present here.
    """
    parent = posixpath.dirname(path)
    while parent and parent not in existing and parent not in entries:
        ti = tarfile.TarInfo(name=parent)
        ti.type = tarfile.DIRTYPE
        ti.mode = 0o755
        ti.mtime = 0
        entries[parent] = (ti, b"")
        parent = posixpath.dirname(parent)


def metadata(item: dict, kind: bytes, mode: int) -> tarfile.TarInfo:
    ti = tarfile.TarInfo(norm_path(item["path"]))
    ti.type = kind
    ti.mode = parse_mode(item.get("mode"), mode) if kind != tarfile.SYMTYPE else mode
    ti.uid = int(item.get("uid", 0))
    ti.gid = int(item.get("gid", 0))
    if kind != tarfile.SYMTYPE:
        ti.pax_headers = {f"SCHILY.xattr.{k}": v for k, v in item.get("xattrs", {}).items()}
    return ti


def escape_tmpfiles_path(path: str) -> str:
    # Escape systemd specifier '%' and backslash/whitespace for tmpfiles.d(5).
    out = []
    for ch in path:
        if ch == "%":
            out.append("%%")
        elif ch == "\\":
            out.append("\\\\")
        elif ch.isspace():
            out.append(f"\\x{ord(ch):02x}")
        else:
            out.append(ch)
    return "".join(out)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--name", required=True)
    ap.add_argument("--spec", required=True)
    ap.add_argument("--output", required=True)
    ap.add_argument("--existing-dirs", nargs="+", type=Path, required=True)
    args = ap.parse_args()

    # Re-emitting a lower directory resets its mode and owner in mkfs.ext4 -d
    # (Fedora usr/bin is 0555). Protect lower symlinks too.
    existing = {line for path in args.existing_dirs for line in path.read_text().splitlines()}
    spec = json.loads(Path(args.spec).read_text())
    entries: dict[str, tuple[tarfile.TarInfo, bytes]] = {}

    # Explicit entries take precedence over automatically created parents.
    for d in spec.get("dirs", []):
        ti = metadata(d, tarfile.DIRTYPE, 0o755)
        entries[ti.name] = (ti, b"")

    for f in spec.get("files", []):
        ti = metadata(f, tarfile.REGTYPE, 0o644)
        data = Path(f["src"]).read_bytes() if "src" in f else f.get("content", "").encode("utf-8")
        ti.size = len(data)
        entries[ti.name] = (ti, data)

    for link in spec.get("symlinks", []):
        ti = metadata(link, tarfile.SYMTYPE, 0o777)
        ti.linkname = link["target"]
        entries[ti.name] = (ti, b"")

    for name in list(entries):
        ensure_parent_dirs(entries, name, existing)

    # Emit systemd-tmpfiles.d(5) relabel rules so SELinux-enforcing guests
    # (Fedora) restore real policy contexts on every path introduced by this
    # layer during early boot (no-op on non-SELinux guests).
    if entries:
        conf_path = f"etc/tmpfiles.d/90-tmachine-{args.name}.conf"
        relabel_paths = [
            name
            for name, (ti, _) in entries.items()
            if not (ti.pax_headers and "SCHILY.xattr.security.selinux" in ti.pax_headers)
        ]
        relabel_paths.append(conf_path)
        conf_lines = [
            f"z /{escape_tmpfiles_path(p)} - - - -\n" for p in sorted(set(relabel_paths))
        ]
        conf_bytes = "".join(conf_lines).encode("utf-8")
        ti = tarfile.TarInfo(name=conf_path)
        ti.type = tarfile.REGTYPE
        ti.mode = 0o644
        ti.uid = 0
        ti.gid = 0
        ti.mtime = 0
        ti.size = len(conf_bytes)
        entries[conf_path] = (ti, conf_bytes)

    # Stream canonical sorted PAX tar directly into zstd
    zstd = subprocess.Popen(
        ["zstd", "-T0", "-3", "-q", "-f", "-o", args.output],
        stdin=subprocess.PIPE,
    )
    assert zstd.stdin is not None
    with tarfile.open(fileobj=zstd.stdin, mode="w|", format=tarfile.PAX_FORMAT) as out_tf:
        for name in sorted(entries.keys()):
            ti, data = entries[name]
            if ti.isfile():
                out_tf.addfile(ti, io.BytesIO(data))
            else:
                out_tf.addfile(ti)
    zstd.stdin.close()
    rc = zstd.wait()
    if rc != 0:
        sys.exit(rc)


if __name__ == "__main__":
    main()
