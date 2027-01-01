"""Prepare the external HIK dependency using its own pinned packaging tool."""
import argparse
import base64
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib
import uuid

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "app/Cargo.toml"


def fetch(source, repository, revision, token):
    if (not isinstance(repository, str) or not repository or repository.startswith("-")
            or repository != repository.strip() or any(ord(c) < 32 for c in repository)):
        raise SystemExit("Invalid HIK repository in [package.metadata.hik].")
    if repository.lower().startswith(("http:", "https:")) and not re.fullmatch(
            r"https?://[a-zA-Z0-9.-]+(?::[0-9]+)?/[^@?#\\\s]+", repository, re.IGNORECASE):
        raise SystemExit("Use a plain HIK repository URL without credentials, query or fragment.")

    env = None
    if token and re.fullmatch(r"https://github\.com/1ps3/HIK(?:\.git)?/?", repository):
        # Keep the header out of URLs, arguments and config files. Ignore inherited
        # rewrites, credential helpers and tracing for this authenticated fetch.
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        encoded = base64.b64encode(f"x-access-token:{token}".encode()).decode("ascii")
        env.update(
            GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_TERMINAL_PROMPT="0",
            GIT_CONFIG_COUNT="3",
            GIT_CONFIG_KEY_0="credential.helper", GIT_CONFIG_VALUE_0="",
            GIT_CONFIG_KEY_1="http.followRedirects", GIT_CONFIG_VALUE_1="false",
            GIT_CONFIG_KEY_2=f"http.{repository.rstrip('/')}.extraHeader",
            GIT_CONFIG_VALUE_2=f"Authorization: Basic {encoded}",
        )
    try:
        subprocess.run(["git", "fetch", "--no-tags", "--depth=1", "--", repository, revision],
                       cwd=source, check=True, env=env,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except (OSError, subprocess.CalledProcessError):
        raise SystemExit("HIK fetch failed. Check the repository, pinned revision and read access.") from None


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
    token = os.environ.pop("HIK_REPO_TOKEN", "")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="Skip Cargo fetch. Git access is still needed.")
    args = parser.parse_args()
    with MANIFEST.open("rb") as stream:
        pin = tomllib.load(stream)["package"]["metadata"]["hik"]
    revision, expected = pin["rev"], pin["kit-sha256"]
    if not re.fullmatch("[a-f0-9]{40}", revision) or not re.fullmatch("[a-f0-9]{64}", expected):
        raise SystemExit("Invalid HIK pin in [package.metadata.hik].")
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
        fetch(source, pin["repository"], revision, token)
        run("git", "-c", "core.autocrlf=false", "-c", "core.eol=lf",
            "checkout", "--quiet", "--detach", revision)
        if not args.offline:
            run("cargo", "fetch", "--locked")
        stage = source / "target" / ("package-check-" + uuid.uuid4().hex)
        run(sys.executable, "-B", "scripts/hik/package_kit.py", str(stage))
        (package,) = stage.glob("hik-gpui-*")
        if kit_hash(package) != expected:
            raise SystemExit("Prepared HIK package differs from the pinned checksum.")
        if kit.exists() or kit.is_symlink():
            raise SystemExit("Another kit appeared during setup. Left it untouched.")
        package.rename(kit)
    print(f"Installed HIK {revision} in {kit}")


if __name__ == "__main__":
    main()
