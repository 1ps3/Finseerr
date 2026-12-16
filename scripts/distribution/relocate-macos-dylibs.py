#!/usr/bin/env python3
"""Bundle and relocate libmpv.2.dylib and its non-system transitive dylibs into FinSeerr.app.

app/src/player.rs loads libmpv from current_exe().with_file_name("libmpv.2.dylib"),
which inside FinSeerr.app resolves to FinSeerr.app/Contents/MacOS/libmpv.2.dylib.
Transitive non-system dylibs are copied as regular files (no symlinks) into
FinSeerr.app/Contents/Frameworks/ and rewritten with install_name_tool to use
@loader_path so zero Homebrew or build-host paths remain.
"""

from __future__ import annotations

import argparse
from collections import deque
import os
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys

SYSTEM_PREFIXES = ("/System/Library/", "/usr/lib/")
LOAD_CMDS = {
    "LC_LOAD_DYLIB",
    "LC_LOAD_WEAK_DYLIB",
    "LC_REEXPORT_DYLIB",
    "LC_LAZY_LOAD_DYLIB",
}
GPL_INDICATOR_PREFIXES = (
    "libx264",
    "libx265",
    "libxvidcore",
    "libpostproc",
    "libsmbclient",
    "libdvdcss",
)


def run(*args: str) -> str:
    proc = sp.run(args, stdin=sp.DEVNULL, capture_output=True, text=True)
    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout).strip()
        raise RuntimeError(f"Command failed ({' '.join(args)}): {detail}")
    return proc.stdout


def get_archs(path: Path) -> set[str]:
    out = run("/usr/bin/lipo", "-archs", str(path)).strip()
    return set(out.split())


def assert_archs(path: Path, expected: set[str]) -> None:
    actual = get_archs(path)
    missing = expected - actual
    if missing:
        raise RuntimeError(
            f"Architecture mismatch in {path}: expected {sorted(expected)}, found {sorted(actual)}"
        )


def inspect_macho(path: Path) -> tuple[list[str], list[str]]:
    """Return deduplicated (non-self dependency install names, LC_RPATH entries)."""
    out = run("/usr/bin/otool", "-l", str(path))
    deps: list[str] = []
    deps_seen: set[str] = set()
    rpaths: list[str] = []
    rpaths_seen: set[str] = set()

    current_cmd: str | None = None
    for raw_line in out.splitlines():
        line = raw_line.strip()
        if line.startswith("cmd "):
            current_cmd = line.split()[1]
            continue
        if current_cmd in LOAD_CMDS and line.startswith("name "):
            match = re.match(r"^name\s+(.+?)\s+\(offset\s+\d+\)$", line)
            if match:
                dep = match.group(1)
                if dep not in deps_seen:
                    deps_seen.add(dep)
                    deps.append(dep)
        elif current_cmd == "LC_RPATH" and line.startswith("path "):
            match = re.match(r"^path\s+(.+?)\s+\(offset\s+\d+\)$", line)
            if match:
                rpath = match.group(1)
                if rpath not in rpaths_seen:
                    rpaths_seen.add(rpath)
                    rpaths.append(rpath)

    return deps, rpaths


def is_system_lib(ref: str) -> bool:
    return ref.startswith(SYSTEM_PREFIXES)


def resolve_dependency(
    ref: str,
    owner_src: Path,
    owner_rpaths: list[str],
    root_src_dir: Path,
    search_dirs: list[Path],
) -> Path:
    candidates: list[Path] = []

    if ref.startswith("@loader_path/"):
        rel = ref[len("@loader_path/"):]
        candidates.append(owner_src.parent / rel)
    elif ref.startswith("@executable_path/"):
        rel = ref[len("@executable_path/"):]
        candidates.append(root_src_dir / rel)
        for d in search_dirs:
            candidates.append(d / rel)
    elif ref.startswith("@rpath/"):
        rel = ref[len("@rpath/"):]
        for rpath in owner_rpaths:
            if rpath.startswith("@loader_path"):
                tail = rpath[len("@loader_path"):].lstrip("/")
                base = owner_src.parent / tail if tail else owner_src.parent
                candidates.append(base / rel)
            elif rpath.startswith("@executable_path"):
                tail = rpath[len("@executable_path"):].lstrip("/")
                base = root_src_dir / tail if tail else root_src_dir
                candidates.append(base / rel)
            elif rpath.startswith("/"):
                candidates.append(Path(rpath) / rel)
        candidates.append(owner_src.parent / rel)
        candidates.append(root_src_dir / rel)
        for d in search_dirs:
            candidates.append(d / rel)
        candidates.append(Path("/opt/homebrew/lib") / rel)
        candidates.append(Path("/usr/local/lib") / rel)
    elif ref.startswith("/"):
        candidates.append(Path(ref))
    else:
        candidates.append(owner_src.parent / ref)
        for d in search_dirs:
            candidates.append(d / ref)

    for candidate in candidates:
        if candidate.is_file():
            return candidate.resolve(strict=True)

    raise RuntimeError(
        f"Could not locate non-system dylib '{ref}' referenced by '{owner_src}'. "
        f"Pass --libmpv-search-dir if the dependency lives in a custom prefix."
    )


def delete_non_relative_rpaths(binary: Path, rpaths: list[str]) -> None:
    for rpath in rpaths:
        if rpath.startswith(("@loader_path", "@executable_path")):
            continue
        proc = sp.run(
            ["/usr/bin/install_name_tool", "-delete_rpath", rpath, str(binary)],
            stdin=sp.DEVNULL,
            capture_output=True,
            text=True,
        )
        if proc.returncode != 0:
            raise RuntimeError(
                f"Failed to remove LC_RPATH '{rpath}' from {binary}: {(proc.stderr or proc.stdout).strip()}"
            )


def verify_bundle_dylibs(libmpv_dst: Path, frameworks_dir: Path) -> None:
    targets = [libmpv_dst]
    if frameworks_dir.is_dir():
        targets.extend(sorted(frameworks_dir.iterdir()))

    for target in targets:
        if target.is_symlink():
            raise RuntimeError(f"Unexpected symlink inside bundle: {target}")
        deps, rpaths = inspect_macho(target)
        for rpath in rpaths:
            if not rpath.startswith(("@loader_path", "@executable_path")):
                raise RuntimeError(f"External LC_RPATH '{rpath}' remains in {target}")
        for dep in deps:
            if is_system_lib(dep):
                continue
            if dep.startswith("@loader_path/"):
                rel = dep[len("@loader_path/"):]
                resolved = (target.parent / rel).resolve()
                if not resolved.is_file():
                    raise RuntimeError(f"Broken @loader_path reference '{dep}' in {target}")
            elif dep.startswith("@executable_path/"):
                rel = dep[len("@executable_path/"):]
                resolved = (libmpv_dst.parent / rel).resolve()
                if not resolved.is_file():
                    raise RuntimeError(f"Broken @executable_path reference '{dep}' in {target}")
            else:
                raise RuntimeError(f"Unrelocated external dylib '{dep}' remains in {target}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", required=True, help="Path to FinSeerr.app bundle")
    parser.add_argument("--libmpv", required=True, help="Path to source libmpv.2.dylib")
    parser.add_argument(
        "--expected-archs",
        required=True,
        help="Comma-separated required Mach-O architectures (e.g. arm64 or arm64,x86_64)",
    )
    parser.add_argument(
        "--search-dir",
        action="append",
        default=[],
        help="Additional directory to search when resolving @rpath dylibs",
    )
    args = parser.parse_args()

    app = Path(args.app).resolve(strict=True)
    macos_dir = app / "Contents" / "MacOS"
    frameworks_dir = app / "Contents" / "Frameworks"
    if not macos_dir.is_dir():
        raise RuntimeError(f"Missing Contents/MacOS directory in {app}")

    libmpv_src = Path(args.libmpv).resolve(strict=True)
    if not libmpv_src.is_file():
        raise RuntimeError(f"libmpv source is not a file: {args.libmpv}")

    expected_archs = {a.strip() for a in args.expected_archs.split(",") if a.strip()}
    if not expected_archs:
        raise RuntimeError("At least one expected architecture is required")

    search_dirs = [Path(d).resolve() for d in args.search_dir]

    assert_archs(libmpv_src, expected_archs)
    libmpv_dst = macos_dir / "libmpv.2.dylib"
    shutil.copyfile(libmpv_src, libmpv_dst)
    os.chmod(libmpv_dst, 0o755)

    # Map real source path -> destination path inside the bundle.
    bundled: dict[Path, Path] = {libmpv_src: libmpv_dst}
    framework_names: dict[str, Path] = {}
    queue: deque[Path] = deque([libmpv_src])
    rewrites: dict[Path, list[tuple[str, Path]]] = {}
    rpaths_by_src: dict[Path, list[str]] = {}

    while queue:
        src = queue.popleft()
        deps, rpaths = inspect_macho(src)
        rpaths_by_src[src] = rpaths
        changes: list[tuple[str, Path]] = []

        for dep in deps:
            if is_system_lib(dep):
                continue
            dep_real = resolve_dependency(dep, src, rpaths, libmpv_src.parent, search_dirs)
            if dep_real not in bundled:
                assert_archs(dep_real, expected_archs)
                frameworks_dir.mkdir(parents=True, exist_ok=True)
                dest_name = dep_real.name
                prior = framework_names.get(dest_name)
                if prior is not None and prior != dep_real:
                    raise RuntimeError(
                        f"Filename collision in Contents/Frameworks for '{dest_name}': {prior} vs {dep_real}"
                    )
                framework_names[dest_name] = dep_real
                dep_dst = frameworks_dir / dest_name
                shutil.copyfile(dep_real, dep_dst)
                os.chmod(dep_dst, 0o755)
                bundled[dep_real] = dep_dst
                queue.append(dep_real)
            changes.append((dep, dep_real))

        rewrites[src] = changes

    # Rewrite install names and remove non-relative rpaths.
    for src, dst in bundled.items():
        if dst == libmpv_dst:
            new_id = "@executable_path/libmpv.2.dylib"
        else:
            new_id = f"@loader_path/{dst.name}"

        cmd = ["/usr/bin/install_name_tool", "-id", new_id]
        for old_ref, dep_real in rewrites[src]:
            dep_dst = bundled[dep_real]
            if dep_dst == libmpv_dst:
                new_ref = "@executable_path/libmpv.2.dylib"
            elif dst == libmpv_dst:
                new_ref = f"@loader_path/../Frameworks/{dep_dst.name}"
            else:
                new_ref = f"@loader_path/{dep_dst.name}"
            if old_ref != new_ref:
                cmd.extend(["-change", old_ref, new_ref])
        cmd.append(str(dst))
        run(*cmd)
        delete_non_relative_rpaths(dst, rpaths_by_src[src])

    verify_bundle_dylibs(libmpv_dst, frameworks_dir)

    gpl_hits = sorted(
        dst.name
        for dst in bundled.values()
        if any(dst.name.startswith(prefix) for prefix in GPL_INDICATOR_PREFIXES)
    )
    if gpl_hits:
        print(
            "WARNING: Bundled dylibs include components commonly built under GPL "
            f"({', '.join(gpl_hits)}). Verify LGPL/GPL license compliance before distributing.",
            file=sys.stderr,
        )

    relocated_count = len(bundled) - 1
    print(
        f"Bundled Contents/MacOS/libmpv.2.dylib and relocated {relocated_count} "
        "transitive dylib(s) into Contents/Frameworks/."
    )
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        raise SystemExit(1)
