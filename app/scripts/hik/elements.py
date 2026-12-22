"""Check a HIK app's UI source and managed instructions without building or running it."""
import argparse
import datetime as dt
import hashlib
from pathlib import Path
import re
import sys
import tomllib

sys.dont_write_bytecode = True
from common import kit_sha256, plain_path, plain_stat, rust_code
from element_rules import appearance_reviews, appearance_value, element_reviews, rust_tokens
from policy import POLICY, verify_policy


PORTABLE = ("elements.py", "element_rules.py", "common.py", "policy.py")


def portable_files():
    """The same reviewed, dependency-free scanner travels with both kit and apps."""
    tools = Path(__file__).resolve().parent
    return {f"scripts/hik/{name}": plain_path(tools / name).read_text("utf-8") for name in PORTABLE}


def require(ok, location, detail):
    if not ok:
        raise ValueError(f"{location}: {detail}")


def verify_installed(app, metadata):
    if "element-checks" not in metadata:
        return
    require(metadata["element-checks"] is True, app / "Cargo.toml", "restore the generated HIK element checks")
    for name, body in portable_files().items():
        path = app / name
        require(path.is_file() and plain_path(path).read_text("utf-8") == body, path,
                "restore the matching HIK element scanner from the reviewed tools")


def files(root, kit=None):
    """Enumerate product files including untracked sources. Never follow directory links."""
    def walk(folder):
        for path in sorted(folder.iterdir()):
            if path == kit or (folder == root and path.name in {
                    ".git", "target", ".cache", "temp", "profile", "logs"}):
                continue
            plain_stat(path)
            if path.is_dir():
                yield from walk(path)
            else:
                yield path

    return list(walk(root))


RULES = {
    "color": (r"\b(?:rgba?|hsla?)\s*\(\s*(?:0x|\d)", "compare with semantic colors"),
    "font": (r"\b(?:font_family|add_fonts|font|text_size|line_height)\s*\(", "review shared TextRole typography"),
    "motion": (r"\b(?:(?:Animation|Tween|MotionSpec)::new|cubic_bezier|with_animation)\s*\(",
               "compare with shared motion, reduced effects, interruption and idle redraws"),
    "spacing": (r"\.(?:gap|p|px|py|pl|pr|pt|pb|m|mx|my|ml|mr|mt|mb)(?:_\d+|\(\s*px\()",
                "compare with page and row spacing"),
    "platform": (r"\b(?:windows|windows_sys|objc2\w*|winapi|cocoa)::|extern\s+[^;]*\{",
                 "review platform API use against HIK services"),
    "demo": (r"\b(?:SettingsStore|DISPOSABLE|SHOWCASE|LaunchOpts|showcase)\b",
             "verify product-owned preferences and launch paths"),
    "layout": (r"\b(?:OverlayHost::|WindowOptions\b|cx\s*\.\s*open_window\s*\()",
               "check shell and host ownership"),
    "include": (r"\b(?:include|include_bytes|include_str)!\s*\(", "trace the compiled input path"),
}


GLASS_ADVICE = {
    "glass-shape": "confirm a placement-specific capsule override, otherwise use control_size",
    "glass-badge": "use unboxed HikStatusPill metadata in every theme and reserve .prominent(true) for increased emphasis",
    "glass-role": "confirm navigation tabs or set SegmentedRole::ValueSelection for filters and form values",
    "glass-symbol": "supply sf_symbol on every normal title-bar item for native glass, except Compact SVGs",
    "glass-color": "use HikUiState::window_snapshot(window, cx) for control emphasis in each window",
    "glass-material": "check material placement and leave system tint to AppKit",
    "glass-motion": "reserve lens expansion and stretching for native Glass, check reduced motion",
}
WINDOW_COLORS = {
    "ctrl_bg_active", "ctrl_bg_active_hover", "ctrl_text_active", "cta_bg", "cta_bg_hover",
    "cta_text", "slider_accent", "slider_fill", "slider_fill_hover", "switch_on", "focus_ring_color",
}


def glass_reviews(code):
    """Review common HIK builder chains in masked Rust, without inferring types."""
    tokens, lines, end = rust_tokens(code)

    # Walk only the receiver's methods. A sibling item or a callback may supply
    # its own role or SF Symbol, which says nothing about this control.
    def methods(opening):
        while opening in end:
            after = end[opening] + 1
            if after + 2 not in end or tokens[after] != "." or tokens[after + 2] != "(":
                break
            opening = after + 2
            yield tokens[after + 1], opening

    findings = {}

    def flag(index, rule):
        findings.setdefault(lines[index], set()).add(rule)

    def argument(opening):
        return "".join(tokens[opening + 1:end[opening]]).removesuffix(",")

    def text_child(opening):
        # rust_code masks string literals, so .child("Ready") has an empty argument.
        value = argument(opening)
        return (not value or value.startswith(("format!(", "SharedString::", "hik_text("))
                or re.match(r"(?:\w+\.)*(?:\w+_)?(?:label|title|name|text|version|count|status|value)\b", value)
                or (value.startswith("div()") and ".text_" in value and ".child(" in value))

    def review_badge(name, opening):
        calls = list(methods(opening))
        chain = dict(calls)
        radius = chain.get("rounded_full")
        if radius is None:
            radius = chain.get("rounded")
            if radius is None:
                return
            value = argument(radius)
            if not any(re.fullmatch(r"px\((?:999|[1-9]\d{3,})(?:\.0*)?(?:f32)?\)",
                                    appearance_value(value, glass) or "") for glass in (True, False)):
                return
        if any(m.startswith("on_") or m in ("cursor_pointer", "track_focus", "hover", "active") for m in chain):
            return
        if "role" in chain and argument(chain["role"]).split("::")[-1] not in ("Label", "Status"):
            return
        if name == "hik_text" or any(m == "child" and text_child(arg) for m, arg in calls):
            flag(radius - 1, "glass-badge")

    def palette_access(index, after, kind, binding):
        if kind == "snapshot" and tokens[after:after + 2] == [".", "theme"]:
            kind = "theme"
            after += 2
        if kind == "theme" and after + 1 < len(tokens) and tokens[after] == ".":
            if tokens[after + 1] in WINDOW_COLORS:
                flag(index, "glass-color")
        elif binding and after < len(tokens) and tokens[after] == ";":
            bindings[binding] = (kind, index)

    def local_name(start):
        while start >= 2 and tokens[start - 1] == "::":
            start -= 2
        if start >= 3 and tokens[start - 1] == "=" and tokens[start - 3] in ("let", "mut"):
            return tokens[start - 2]
        return None

    # Track simple local bindings within braces. Compact controls use SVGs and
    # can be supplied directly or via a named item, as in the desktop template.
    scopes = [{}]
    compact_end = -1
    badge_skip_end = -1
    missing_symbols = set()
    for i, name in enumerate(tokens):
        if name == "{":
            scopes.append(scopes[-1].copy())
        elif name == "}" and len(scopes) > 1:
            scopes.pop()
        bindings = scopes[-1]
        if name == "let" and i + 2 < len(tokens):
            variable = i + 2 if tokens[i + 1] == "mut" else i + 1
            bindings.pop(tokens[variable], None)
        if name in ("compact_item", "compact_group") and i + 1 in end:
            compact_end = max(compact_end, end[i + 1])
        if name in ("top_left_badge", "top_right_badge", "toolbar_item", "toolbar_group") and i + 1 in end:
            badge_skip_end = max(badge_skip_end, end[i + 1])
        if name in ("div", "hik_text") and i + 1 in end and i > max(compact_end, badge_skip_end):
            review_badge(name, i + 1)
        if name in bindings:
            kind, source = bindings[name]
            if kind == "ToolbarItem" and i < compact_end:
                missing_symbols.discard(source)
            elif kind in ("theme", "snapshot"):
                palette_access(i, i + 1, kind, local_name(i))
            elif kind == "HikButton" and tokens[i + 1:i + 4] == [".", "capsule", "("]:
                flag(i + 2, "glass-shape")
        if re.fullmatch(r"NSGlassEffectView|NSGlassTintAmount|(?:liquid_)?glass_(?:tint|opacity|alpha)", name):
            flag(i, "glass-material")
        if re.fullmatch(r"(?:glass|lens|thumb)_(?:stretch|pull|squash|scale)|(?:stretch|pull|squash)_lens", name):
            flag(i, "glass-motion")

        start = i
        if name == "toolbar_item" and i and tokens[i - 1] == ".":
            name, opening, start = "ToolbarItem", i + 1, i - 2
        elif name in ("HikButton", "HikSegmentedControl", "ToolbarItem", "HikUiState"):
            method = "snapshot" if name == "HikUiState" else "new"
            if tokens[i + 1:i + 3] != ["::", method]:
                continue
            opening = i + 3
        else:
            continue
        if opening not in end:
            continue
        binding = local_name(start)
        if name == "HikUiState":
            palette_access(i, end[opening] + 1, "snapshot", binding)
            continue
        chain = dict(methods(opening))
        if name == "HikButton":
            if "capsule" in chain:
                flag(chain["capsule"] - 1, "glass-shape")
            if binding:
                bindings[binding] = (name, i)
        if name == "HikSegmentedControl" and "role" not in chain:
            if "toolbar" not in chain or tokens[chain["toolbar"] + 1] != "true":
                flag(i, "glass-role")
        if name == "ToolbarItem" and "sf_symbol" not in chain and i > compact_end:
            missing_symbols.add(i)
            if binding:
                bindings[binding] = (name, i)
    for index in missing_symbols:
        flag(index, "glass-symbol")
    return findings


def source_reviews(text, label):
    reviews = []
    code = rust_code(text, label)
    glass = glass_reviews(code)
    attributes = {1 + code.count("\n", 0, m.start())
                  for m in re.finditer(r"#\s*!?\s*\[\s*path\s*=", code)}
    by_line = {}
    fingerprint = None
    for line, rule, action, definite in (*element_reviews(code), *appearance_reviews(code)):
        item = {"scope": f"{label}:{line}", "rule": rule, "action": action}
        if definite:
            fingerprint = fingerprint or hashlib.sha256(text.encode()).hexdigest()
            item.update(blocking=True, source_sha256=fingerprint)
        by_line.setdefault(line, []).append(item)
    for number, row in enumerate(code.splitlines(), 1):
        reviews.extend(by_line.get(number, ()))
        for rule, (pattern, action) in RULES.items():
            if re.search(pattern, row) or (rule == "include" and number in attributes):
                reviews.append({"scope": f"{label}:{number}", "rule": rule, "action": action})
        for rule in sorted(glass.get(number, ())):
            reviews.append({"scope": f"{label}:{number}", "rule": rule, "action": GLASS_ADVICE[rule]})
    return reviews


def exceptions(design, reviews, *, source_only=False):
    """An approved departure covers one finding. Never waive integrity checks."""
    where = "DESIGN-SYSTEM.md"
    blocks = re.findall(r"^```hik-exceptions\n(.*?)^```$", design, re.M | re.S)
    require(len(blocks) == design.count("```hik-exceptions") <= 1, where,
            "use a single complete hik-exceptions fenced block")
    if not blocks:
        return []
    try:
        data = tomllib.loads(blocks[0])
    except tomllib.TOMLDecodeError as exc:
        raise ValueError(f"{where} hik-exceptions: {exc}") from exc
    entries = data.get("exception")
    require(set(data) == {"exception"} and isinstance(entries, list) and entries,
            where, "provide [[exception]] records or remove the block")
    live = {(r["scope"], r["rule"]): r for r in reviews}
    seen = set()
    fields = {"scope", "rule", "owner", "reason", "approval", "evidence", "test", "upstream", "removal"}
    for index, item in enumerate(entries, 1):
        at = f"{where} exception {index}"
        require(isinstance(item, dict), at, "expected an exception table")
        key = (item.get("scope"), item.get("rule"))
        require(all(isinstance(value, str) for value in key), at, "provide scope and rule")
        match = live.get(key)
        # Skill drift and source similarity require comparing with an independent
        # kit. Only the full consumer checker can bind these two kinds of record.
        deferred = source_only and key[1] in {"skill", "similar"}
        require(key not in seen and (match or deferred), at,
                f"stale, duplicate or overbroad {key}. Match one reported file:line and rule")
        seen.add(key)
        expected = fields | {"review_by"}
        if match and match.get("blocking"):
            expected.add("source_sha256")
            require(item.get("source_sha256") == match["source_sha256"], at,
                    f"source_sha256 missing or stale for {key}. Review the changed source and approval")
        require(set(item) == expected, at, f"record exactly {sorted(expected)}")
        for field in fields:
            require(isinstance(item[field], str) and item[field].strip().lower() not in {"", "todo", "tbd", "*"},
                    at, f"provide {field}")
        date = item["review_by"]
        require(type(date) is dt.date and date >= dt.datetime.now(dt.UTC).date(), at,
                f"expired or missing TOML review_by date {date}. Re-evaluate or remove this exception")
        item["review_by"] = date.isoformat()
        if match:
            match["exception"] = index
    return entries


def review_lines(reviews, *, verbose=False):
    """Condense repeated advice only at display time. Keep exact exception scopes."""
    groups = {}
    for item in reviews:
        scope = item["scope"]
        path, _, line = scope.rpartition(":")
        state = f"EXCEPTION {item['exception']}" if "exception" in item else "REVIEW"
        if item.get("blocking") and "exception" not in item:
            state = "BLOCK"
        if verbose or state != "REVIEW" or not line.isdecimal():
            path, line = scope, ""
        # Similarity hints can point at different kit files. Preserve each action.
        action = item["action"]
        if state == "BLOCK":
            action += f' (source_sha256 = "{item["source_sha256"]}")'
        groups.setdefault((state, path, item["rule"], action), []).append(line)
    for (state, path, rule, action), lines in groups.items():
        if len(lines) == 1:
            location = f"{path}:{lines[0]}" if lines[0] else path
            yield f"{state} {location} {rule} - {action}"
        else:
            yield f"{state} {path} {rule} ({len(lines)} lines) - {action} [{', '.join(lines)}]"



def enforce(reviews):
    blocked = [r for r in reviews if r.get("blocking") and "exception" not in r]
    if blocked:
        first = blocked[0]
        raise ValueError(f'{len(blocked)} unresolved HIK element violation(s), starting at '
                         f'{first["scope"]} {first["rule"]}. Fix the control or review a scoped departure.')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    args = parser.parse_args(argv)
    reviews = []
    try:
        app = plain_path(args.app)
        verify_policy(plain_path(app / "AGENTS.md").read_bytes())
        manifest = tomllib.loads(plain_path(app / "Cargo.toml").read_text("utf-8"))
        pin = manifest.get("package", {}).get("metadata", {}).get("hik")
        kit = None
        if pin is not None:
            require(isinstance(pin, dict) and type(pin.get("policy")) is int and pin["policy"] == POLICY,
                    "Cargo.toml", f"review package.metadata.hik.policy against policy {POLICY}")
            verify_installed(app, pin)
            dep = manifest.get("dependencies", {}).get("hik-gpui")
            if isinstance(dep, dict) and isinstance(dep.get("path"), str):
                relative = Path(dep["path"])
                if not relative.is_absolute() and ".." not in relative.parts and (app / relative).is_dir():
                    kit = app / relative
                    require(kit != app and kit_sha256(kit) == pin.get("kit-sha256"), kit,
                            "review the embedded HIK kit before excluding it from product checks")
        for path in files(app, kit):
            if path.suffix.lower() == ".rs":
                reviews.extend(source_reviews(path.read_text("utf-8"), path.relative_to(app).as_posix()))
        exceptions((app / "DESIGN-SYSTEM.md").read_text("utf-8"), reviews, source_only=True)
        enforce(reviews)
    except (OSError, ValueError) as exc:
        print(f"FAIL {exc}", file=sys.stderr)
        return 1
    finally:
        for line in review_lines(reviews, verbose=True):
            print(line)
    print("PASS element source checks. Review advisories, verify independent pins and run interaction tests separately.")
    return 0


if __name__ == "__main__":
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(errors="backslashreplace")
    sys.exit(main())
