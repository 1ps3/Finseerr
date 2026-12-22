"""Stage the generated app in a fresh CI directory with the exact reviewed HIK kit."""
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tomllib
import uuid

from common import kit_sha256, plain_path


def relocate(original, expected):
    """Change exactly the direct HIK path, accepting table or inline dependencies."""
    dependency = expected["dependencies"]["hik-gpui"]
    if dependency["path"] == "../kit":
        return original
    dependency["path"] = "../kit"
    # A comment, example string or another dependency can contain the same text.
    # Keep only a substitution which yields exactly the expected TOML structure.
    for match in re.finditer(r'''(?<![\w-])(?:path|"path"|'path')\s*=\s*("(?:\\.|[^"\\\n])*"|'[^'\n]*')''',
                             original):
        candidate = original[:match.start(1)] + '"../kit"' + original[match.end(1):]
        try:
            if tomllib.loads(candidate) == expected:
                return candidate
        except tomllib.TOMLDecodeError:
            continue
    raise ValueError("Review the custom HIK dependency path for CI.")


def prepare(source, app, stage):
    # CI checks out the app and dependency separately. Do not write to a path
    # supplied by the product manifest or rely on a developer's local layout.
    if os.environ.get("PREPARED_KIT"):
        kit = source
    else:
        out = source / "target" / f"package-check-{uuid.uuid4().hex}"
        subprocess.run(["cargo", "fetch", "--locked"], cwd=source, check=True)
        subprocess.run([sys.executable, "-B", "scripts/hik/package_kit.py", str(out)], cwd=source, check=True)
        kit, = out.glob("hik-gpui-*")

    stage.mkdir()
    shutil.copytree(kit, stage / "kit", symlinks=True, ignore=shutil.ignore_patterns(".git"))
    original = plain_path(app / "Cargo.toml").read_text("utf-8")
    expected = tomllib.loads(original)
    if kit_sha256(stage / "kit") != expected["package"]["metadata"]["hik"]["kit-sha256"]:
        raise ValueError("The CI kit differs from the product pin. Review the source and prepared tree.")

    # Remap only the generated path dependency in this disposable test copy.
    # Compare the parsed manifests to catch any accidental changes to other inputs.
    relative = Path(expected["dependencies"]["hik-gpui"]["path"])
    embedded = (app / relative if not relative.is_absolute() and ".." not in relative.parts else None)
    if embedded and embedded.is_dir() and kit_sha256(embedded) != expected["package"]["metadata"]["hik"]["kit-sha256"]:
        raise ValueError("Review the embedded kit before staging this product.")
    updated = relocate(original, expected)

    def skip(folder, names):
        ignored = {".git", "target"} if Path(folder) == app else set()
        if embedded and embedded.parent == Path(folder):
            ignored.add(embedded.name)
        return ignored

    shutil.copytree(app, stage / "app", symlinks=True, ignore=skip)
    (stage / "app/Cargo.toml").write_text(updated, "utf-8")


if __name__ == "__main__":
    prepare(plain_path(Path(sys.argv[1])), Path(__file__).resolve().parents[2], Path.cwd() / "test")
