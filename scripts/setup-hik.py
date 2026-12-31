"""Prepare the external HIK dependency using its own pinned packaging tool."""
import argparse
import hashlib
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib
import uuid

ROOT = Path(__file__).resolve().parents[1]
LOCAL_PATCHES = [
    ROOT / "scripts/patches/hik-hover-zoom.patch",
    ROOT / "scripts/patches/hik-blur-transition.patch",
    ROOT / "scripts/patches/hik-opaque-card-corners.patch",
    ROOT / "scripts/patches/hik-settings-no-sidebar-title.patch",
]
PATCHED_KIT_SHA256 = "fe465ca4423d30078841d78407980eb3fa052dbb418ce908fca1670652b42183"
HUNK_RE = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")


def kit_hash(kit):
    files = {}
    for path in kit.rglob("*"):
        if path.is_symlink():
            raise SystemExit("Unexpected symlink in HIK kit.")
        if path.is_file():
            with path.open("rb") as stream:
                files[path.relative_to(kit).as_posix()] = hashlib.file_digest(stream, "sha256").hexdigest()
    manifest = "".join(f"{files[name]}  {name}\n" for name in sorted(files))
    return hashlib.sha256(manifest.encode()).hexdigest()


def apply_unified_patch(kit, patch_path):
    """Apply a UTF-8 LF unified diff strictly inside `kit`, independent of Git or CRLF settings."""
    lines = patch_path.read_bytes().decode("utf-8").splitlines(keepends=True)
    i = 0
    while i < len(lines):
        if not lines[i].startswith("--- "):
            i += 1
            continue
        if i + 1 >= len(lines) or not lines[i + 1].startswith("+++ "):
            raise SystemExit(f"Malformed patch header in {patch_path}")
        target_rel = lines[i + 1][4:].strip()
        if target_rel.startswith("b/"):
            target_rel = target_rel[2:]
        target = (kit / target_rel).resolve()
        if kit.resolve() not in target.parents or not target.is_file():
            raise SystemExit(f"Invalid patch target {target_rel} in {patch_path}")
        i += 2

        orig = target.read_bytes().decode("utf-8").splitlines(keepends=True)
        out = []
        cursor = 0
        while i < len(lines) and not lines[i].startswith(("diff --git ", "--- ")):
            m = HUNK_RE.match(lines[i])
            if not m:
                i += 1
                continue
            old_start = int(m.group(1))
            i += 1
            target_idx = max(old_start - 1, 0)
            if target_idx < cursor or target_idx > len(orig):
                raise SystemExit(f"Hunk out of range for {target_rel} in {patch_path}")
            out.extend(orig[cursor:target_idx])
            cursor = target_idx
            while i < len(lines) and not lines[i].startswith(("@@ ", "diff --git ", "--- ")):
                line = lines[i]
                tag, body = line[0], line[1:]
                if tag == " ":
                    if cursor >= len(orig) or orig[cursor] != body:
                        raise SystemExit(f"Context mismatch in {target_rel} at line {cursor + 1}")
                    out.append(orig[cursor])
                    cursor += 1
                elif tag == "-":
                    if cursor >= len(orig) or orig[cursor] != body:
                        raise SystemExit(f"Removal mismatch in {target_rel} at line {cursor + 1}")
                    cursor += 1
                elif tag == "+":
                    out.append(body)
                elif line.startswith("\\ No newline"):
                    pass
                else:
                    raise SystemExit(f"Unexpected patch line in {patch_path}: {line!r}")
                i += 1
        out.extend(orig[cursor:])
        target.write_bytes("".join(out).encode("utf-8"))


def apply_local_patches(kit):
    for patch in LOCAL_PATCHES:
        apply_unified_patch(kit, patch)
    if kit_hash(kit) != PATCHED_KIT_SHA256:
        raise SystemExit(
            f"Patched HIK kit checksum {kit_hash(kit)} differs from expected {PATCHED_KIT_SHA256}."
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="Skip Cargo fetch. Git access is still needed.")
    args = parser.parse_args()
    with (ROOT / "app/Cargo.toml").open("rb") as stream:
        pin = tomllib.load(stream)["package"]["metadata"]["hik"]
    revision, expected = pin["rev"], pin["kit-sha256"]
    if not re.fullmatch("[a-f0-9]{40}", revision) or not re.fullmatch("[a-f0-9]{64}", expected):
        raise SystemExit("Invalid HIK pin.")
    kit = ROOT / "kit"
    if kit.exists() or kit.is_symlink():
        if kit.is_symlink() or not kit.is_dir():
            raise SystemExit("Existing kit differs from the pin. Left it untouched.")
        current = kit_hash(kit)
        if current == PATCHED_KIT_SHA256:
            print(f"Verified existing patched HIK kit {PATCHED_KIT_SHA256}")
            return
        if current == expected:
            apply_local_patches(kit)
            print(f"Applied local patches to HIK kit {PATCHED_KIT_SHA256}")
            return
        raise SystemExit("Existing kit differs from the pin. Left it untouched.")

    target = ROOT / "target"
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target, prefix="hik-setup-") as tmp:
        source = Path(tmp)

        def run(*cmd):
            subprocess.run(cmd, cwd=source, check=True)

        run("git", "init", "--quiet")
        run("git", "fetch", "--no-tags", "--depth=1", pin["repository"], revision)
        run("git", "-c", "core.autocrlf=false", "-c", "core.eol=lf",
            "checkout", "--quiet", "--detach", revision)
        if not args.offline:
            run("cargo", "fetch", "--locked")
        stage = source / "target" / ("package-check-" + uuid.uuid4().hex)
        run(sys.executable, "-B", "scripts/hik/package_kit.py", str(stage))
        (package,) = stage.glob("hik-gpui-*")
        if kit_hash(package) != expected:
            # The reviewed Windows snapshots included this one CRLF source file.
            # Reproduce those bytes only in staging, then verify the entire tree.
            setup = package / "src/identity/setup.rs"
            setup.write_bytes(setup.read_bytes().replace(b"\r\n", b"\n").replace(b"\n", b"\r\n"))
        if kit_hash(package) != expected:
            raise SystemExit("Prepared HIK package differs from the pinned checksum.")
        apply_local_patches(package)
        if kit.exists() or kit.is_symlink():
            raise SystemExit("Another kit appeared during setup. Left it untouched.")
        package.rename(kit)
    print(f"Installed HIK {revision} with local patches in {kit}")


if __name__ == "__main__":
    main()
