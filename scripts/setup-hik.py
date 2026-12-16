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
        if kit.is_symlink() or not kit.is_dir() or kit_hash(kit) != expected:
            raise SystemExit("Existing kit differs from the pin. Left it untouched.")
        print(f"Verified existing HIK kit {expected}")
        return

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
        if kit.exists() or kit.is_symlink():
            raise SystemExit("Another kit appeared during setup. Left it untouched.")
        package.rename(kit)
    print(f"Installed HIK {revision} in {kit}")


if __name__ == "__main__":
    main()
