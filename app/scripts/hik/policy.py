"""Check the managed part of a product's instructions against an external pin."""
from dataclasses import dataclass
import hashlib
import re


POLICY = 10
BODY = "0b04a77635eec313502b33b0a64de0ccdebe6c194e16e793f7dc5ae742dc2eb1"
_MARKER = re.compile(rb"<!--\s*(?:end\s+)?HIK\s+policy\b", re.I)
_BLOCK = re.compile(
    rb"^<!-- HIK policy ([1-9][0-9]*) sha256=([0-9a-f]{64}) -->(\r?\n)"
    rb"(.+?)^<!-- end HIK policy -->(?=\r?$)", re.M | re.S
)


@dataclass(frozen=True)
class Policy:
    prefix: bytes
    block: bytes
    suffix: bytes
    newline: bytes


def read_policy(raw: bytes, revision: int, digest: str) -> Policy:
    raw.decode("utf-8")
    match = _BLOCK.search(raw)
    if not match or len(_MARKER.findall(raw)) != 2:
        raise ValueError("Expected exactly one marked HIK policy block in AGENTS.md")
    version, claimed, newline, body = match.groups()
    body = body.replace(b"\r\n", b"\n")
    actual = hashlib.sha256(body).hexdigest()
    if (b"\r" in body or version.decode() != str(revision)
            or actual != claimed.decode() or actual != digest):
        raise ValueError(
            f"AGENTS.md policy {version.decode()} declares {claimed.decode()}, computed {actual}. "
            f"Review and restore policy {revision} ({digest}), preserving product instructions"
        )
    return Policy(raw[:match.start()], match[0], raw[match.end():], newline)


def verify_policy(raw: bytes) -> None:
    read_policy(raw, POLICY, BODY)
