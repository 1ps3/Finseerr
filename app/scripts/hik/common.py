"""Shared local source and reservation checks for the HIK consumer tools."""

from datetime import UTC, datetime, timedelta
import hashlib
import json
import os
from pathlib import Path, PureWindowsPath
import re
import stat


# Keep aligned with identity/setup.rs. Older kits can lack example IDs
# (NR-086 and NR-117). Check the complete list even with those pins.
RESERVED = frozenset({
    "org.hik.gpuishowcase", "org.hik.gpui.disposable", "org.hik.gpui.demo.import",
    "org.hik.example.preferences", "org.hik.example.commands", "org.hik.example.reading",
    "org.hik.example.window-frame",
    "org.hik.example.edge-to-edge",
    "org.hik.example.workbench",
    "org.hik.example.media-cards", "org.hik.example.tally", "org.hik.example.grid",
    "org.hik.example.journal", "org.hik.example.panels", "org.hik.example.exposure",
    "org.hik.example.filters", "org.hik.example.jogwheel", "org.hik.example.rows",
    "org.hik.example.split", "org.hik.example.table", "org.hik.example.chart",
    "org.hik.example.tree",
    "org.example.hik.resize-preview", "org.example.hik.import-preview",
    "org.example.file-preview",
})


def check_component(name: str) -> None:
    if (not name or name.endswith((" ", ".")) or PureWindowsPath(name).is_reserved()
            or re.search(r'[\x00-\x1f<>:"/\\|?*]', name)):
        raise ValueError(f"Ambiguous path component {name!r}")


def plain_stat(path: Path) -> os.stat_result:
    info = path.lstat()
    if (stat.S_ISLNK(info.st_mode)
            or getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT):
        raise ValueError(f"Links and reparse points are unsupported at {path}")
    if not (stat.S_ISDIR(info.st_mode) or stat.S_ISREG(info.st_mode)):
        raise ValueError(f"Expected a regular file or directory at {path}")
    return info


def plain_path(path: Path) -> Path:
    """Check each existing component without resolving through a link first."""
    if (path.drive and not path.is_absolute()) or path.drive.startswith("\\\\"):
        raise ValueError(f"Expected a local path with no drive-relative components at {path}")
    path = path.absolute()
    for part in path.parts[1:]:
        check_component(part)
    for node in (*reversed(path.parents), path):
        plain_stat(node)
    if path.resolve(strict=True) != path:
        raise ValueError(f"Use the full canonical path for {path}")
    return path


def kit_sha256(kit: Path) -> str:
    """Hash every regular file, retaining byte-level checkout differences."""
    kit = plain_path(kit)
    pending = [kit]
    hashes = {}
    while pending:
        for path in pending.pop().iterdir():
            check_component(path.name)
            if stat.S_ISDIR(plain_stat(path).st_mode):
                pending.append(path)
            else:
                with path.open("rb") as stream:
                    digest = hashlib.file_digest(stream, "sha256").hexdigest()
                hashes[path.relative_to(kit).as_posix()] = digest
    if not hashes:
        raise ValueError("Empty kit directory")
    rows = "".join(f"{hashes[name]}  {name}\n" for name in sorted(hashes))
    return hashlib.sha256(rows.encode("utf-8")).hexdigest()


def _unique_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("Duplicate registry key")
    return obj


def _timestamp(value) -> datetime:
    if not isinstance(value, str) or not re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ", value):
        raise ValueError("Registry requires issued_at and expires_at in UTC YYYY-MM-DDTHH:MM:SSZ")
    return datetime.fromisoformat(value)


RUST_TOKEN = re.compile(
    r'//[^\n]*|/\*|\b[bc]?r(?P<q>#*)".*?"(?P=q)|[bc]?"(?:\\.|[^"\\])*"'
    r"|b?'(?:\\.|[^'\\\n])'", re.S)
BLOCK_MARK = re.compile(r"/\*|\*/")


def rust_code(text, label="Rust source"):
    """Mask literals and nested comments while preserving offsets and Rust lifetimes."""
    parts = []
    pos = 0
    while token := RUST_TOKEN.search(text, pos):
        parts.append(text[pos:token.start()])
        pos = token.end()
        if token[0] == "/*":
            depth = 1
            for mark in BLOCK_MARK.finditer(text, pos):
                depth += 1 if mark[0] == "/*" else -1
                if not depth:
                    pos = mark.end()
                    break
            else:
                line = 1 + text.count("\n", 0, token.start())
                raise ValueError(f"{label}:{line}: close the Rust block comment before checking")
        parts.append(re.sub(r"[^\n]", " ", text[token.start():pos]))
    return "".join(parts) + text[pos:]


def validate_title(title: str) -> None:
    """A product name can appear in the app, YAML, shell scripts and bundle paths."""
    if (title != title.strip() or title.endswith(".") or "__APP_" in title
            or not any(c.isalnum() for c in title)
            or any(not c.isalnum() and c not in " ._+-'&()" for c in title)):
        raise ValueError("Use a display name containing letters or numbers and safe punctuation")


def validate_identifier(identifier: str) -> None:
    """Check the portable ID format and HIK's built-in reservations."""
    if (not isinstance(identifier, str) or len(identifier) > 128 or "." not in identifier
            or any(not re.fullmatch(r"[a-z0-9](?:[a-z0-9-]*[a-z0-9])?", part)
                   for part in identifier.split("."))):
        raise ValueError("Use a lowercase dotted product identifier of at most 128 characters")
    if identifier in RESERVED:
        raise ValueError(f"Reserved product identifier {identifier}")


def validate_identity(identifier: str, registry: Path | None = None, registry_sha256: str | None = None) -> None:
    """Optionally check an externally reviewed snapshot. Never reserve an ID."""
    validate_identifier(identifier)
    if registry is None and registry_sha256 is None:
        return
    if registry is None or not registry_sha256:
        raise ValueError("Supply --registry and --registry-sha256 together")
    raw = plain_path(registry).read_bytes()
    if hashlib.sha256(raw).hexdigest() != registry_sha256:
        raise ValueError("Registry SHA-256 mismatch. Obtain the current approved snapshot and pin")
    data = json.loads(raw.decode("utf-8"), object_pairs_hook=_unique_object)
    if (not isinstance(data, dict) or type(data.get("schema")) is not int or data["schema"] != 1
            or not isinstance(data.get("apps"), dict) or not data["apps"]):
        raise ValueError("Select a schema-1 registry with a nonempty apps object")
    issued = _timestamp(data.get("issued_at"))
    expires = _timestamp(data.get("expires_at"))
    if not issued <= datetime.now(UTC) < expires or expires - issued > timedelta(days=7):
        raise ValueError("Use a current registry snapshot valid for at most seven days")
    reservations = {key.lower() for key in data["apps"]}
    if (len(reservations) != len(data["apps"])
            or any(not key or key.strip() != key for key in reservations)):
        raise ValueError("Ambiguous registry keys. Review whitespace and case-insensitive duplicates")
    if identifier in reservations:
        raise ValueError(f"Reserved product identifier {identifier}")
