"""Structural checks on masked Rust. Shared by the offline and generated app checks."""
import re


def rust_tokens(code):
    """Return tokens, original line numbers and matching closing token offsets."""
    tokens, lines, stack, end = [], [], [], {}
    brackets = {")": "(", "}": "{", "]": "["}
    for line, row in enumerate(code.splitlines(), 1):
        for token in re.findall(r"\w+|::|\S", row):
            if token in ("(", "{", "["):
                stack.append(len(tokens))
            elif token in brackets and stack and tokens[stack[-1]] == brackets[token]:
                end[stack.pop()] = len(tokens)
            tokens.append(token)
            lines.append(line)
    return tokens, lines, end


CONTROLS = {
    "Button": "HikButton", "CheckBox": "HikCheckbox", "Switch": "HikSwitch",
    "Slider": "HikSlider", "ComboBox": "HikSelect", "RadioButton": "HikRadioGroup",
    "Tab": "HikSegmentedControl", "TextInput": "HikTextInput", "SpinButton": "HikStepper",
}
SIZES = {"Mini", "Small", "Regular", "Large", "ExtraLarge"}
APPEARANCE = re.compile(r"(!?)(?:\w+\.)*(is_glass|glass|matte)(?:\(\))?")


def appearance_value(value, glass):
    """Resolve literals and direct appearance checks only, leaving app logic unknown."""
    if branch := re.fullmatch(r"if([^{}]+)\{([^{}]+)\}else\{([^{}]+)\}", value):
        return {"true": branch[2], "false": branch[3]}.get(appearance_value(branch[1], glass))
    if test := APPEARANCE.fullmatch(value):
        is_glass = test[2] != "matte"
        if test[1]:
            is_glass = not is_glass
        return "true" if is_glass == glass else "false"
    return value


def inactive_branch(tokens, end, index, glass):
    """Locate the unselected branch of a direct Rust appearance test."""
    at = index + 1
    while at < len(tokens) and tokens[at] not in ("{", ";", "}"):
        at += 1
    if at in end:
        condition = "".join(tokens[index + 1:at])
        if APPEARANCE.fullmatch(condition):
            if appearance_value(condition, glass) == "false":
                return at
            after = end[at] + 1
            if tokens[after:after + 2] == ["else", "{"]:
                return after + 1
    return None


def element_reviews(code: str):
    """Yield (line, rule, action, definite) for direct builders and simple locals.

    Compare immediate sibling controls only. A nested group, non-control or
    unknown expression ends an adjacent run. Never infer a role from an ID.
    """
    tokens, lines, end = rust_tokens(code)
    aliases = {alias: name for name, alias in re.findall(
        r"\b(HikButton|HikSegmentedControl|HikSelect|HikTextInput|HikStepper|div)\s+as\s+(\w+)", code)}
    findings = {}

    def flag(i, rule, action, definite):
        key = (lines[i], rule)
        if key not in findings or definite:
            findings[key] = (action, definite)

    def calls(after):
        while tokens[after:after + 1] == ["."] and after + 2 in end and tokens[after + 2] == "(":
            yield tokens[after + 1], after + 2
            after = end[after + 2] + 1

    def argument(at):
        return "".join(tokens[at + 1:end[at]]).removesuffix(",")

    def handbuilt(i, chain):
        # Require evidence on this receiver. A child button's handler does
        # not turn an ordinary layout container into a custom control.
        role = argument(chain["role"]).split("::")[-1] if "role" in chain else None
        input_event = chain.keys() & {"on_click", "on_mouse_down", "on_mouse_up",
                                      "on_key_down", "on_key_up", "on_a11y_action"}
        paint = any(m == "bg" or m.startswith(("rounded", "border_")) for m in chain)
        if role in CONTROLS and (input_event or paint):
            flag(i, "handbuilt-control",
                 f"use {CONTROLS[role]} or inspect its public slots before building a {role} on div",
                 bool(input_event and paint))
        elif not role and input_event and paint and (
                "cursor_pointer" in chain or "track_focus" in chain
                or ("child" in chain and not argument(chain["child"]))):
            flag(i, "handbuilt-control",
                 "check this interactive surface against HIK controls, keyboard handling and accessibility", False)

    def face(i, stop):
        """Recognize a control's size and explicit shape, ignoring nested callbacks."""
        if i >= stop:
            return None
        if (tokens[i:i + 2] == ["self", "."] and tokens[i + 3:i + 7] == [".", "clone", "(", ")"]
                and (i + 7 == stop or tokens[i + 7:i + 8] in ([","], [";"]))):
            # The entity and its role may be defined in a different module.
            # Its field name cannot tell us whether it is a value filter or art.
            return "indirect", None
        # An entity created by cx.new(|cx| { ... }) may be mounted by name.
        if tokens[i + 1:i + 4] == [".", "new", "("] and i + 3 in end:
            stop = end[i + 3]
            i += 4
            if tokens[i:i + 1] == ["move"]:
                i += 1
            if tokens[i:i + 1] != ["|"] or tokens[i + 2:i + 3] != ["|"]:
                return None
            i += 3
            if tokens[i:i + 1] == ["{"] and i in end:
                stop, i = end[i], i + 1
        while tokens[i + 1:i + 2] == ["::"] and tokens[i + 2:i + 3] not in (["new"], ["decimal"]):
            i += 2
        if i >= stop:
            return None
        if tokens[i + 1:i + 4] in (["::", "new", "("], ["::", "decimal", "("]) and i + 3 in end:
            name = aliases.get(tokens[i], tokens[i])
            if name not in ("HikButton", "HikSegmentedControl", "HikSelect", "HikTextInput", "HikStepper"):
                return
            if tokens[i + 2] == "decimal" and name != "HikStepper":
                return None
            after = end[i + 3] + 1
            size, capsule = "Regular", "auto"
        elif tokens[i] in scopes[-1]:
            size, capsule = scopes[-1][tokens[i]]
            name, after = None, i + 1
        else:
            return None
        chain = list(calls(after))
        if chain:
            after = end[chain[-1][1]] + 1
        if after < stop and tokens[after] not in (",", ";"):
            return None
        if name == "HikSegmentedControl":
            methods = dict(chain)
            if ("role" not in methods or argument(methods["role"]).split("::")[-1] != "ValueSelection"
                    or ("toolbar" in methods and argument(methods["toolbar"]) != "false")):
                return None
        if name == "HikTextInput":
            # Embedded editors have their own geometry and may not paint a face.
            methods = dict(chain)
            for mode in ("compact", "chromeless"):
                if mode in methods and appearance_value(argument(methods[mode]), glass) != "false":
                    return None
        for method, at in chain:
            if method == "in_toolbar":
                return None
            if method == "small":
                size = {"true": "Small", "false": "Regular"}.get(appearance_value(argument(at), glass))
            elif method == "control_size":
                value = appearance_value(argument(at), glass) or ""
                size = value.split("::")[-1] if re.fullmatch(r"(?:\w+::)*\w+", value) else None
                if size not in SIZES:
                    size = None
            elif method == "capsule":
                capsule = {"true": True, "false": False}.get(appearance_value(argument(at), glass))
            elif method in ("when", "map", "when_some") and re.search(
                    r"\.(small|control_size|capsule|compact|chromeless)\(", argument(at)):
                size = None
        return size, capsule

    def resolved_capsule(control):
        size, override = control
        return size in ("Large", "ExtraLarge") if override == "auto" else override

    def children(chain, conditional=False):
        for method, at in chain:
            start, stop = at + 1, end[at]
            if method in ("child", "leading", "trailing"):
                yield start, face(start, stop), conditional
            elif method in ("when", "when_some", "when_none"):
                # Follow only the row receiver in a direct closure. A child
                # inside a nested button callback belongs to another surface.
                pos = start
                while pos < stop and tokens[pos] != ",":
                    pos = end.get(pos, pos) + 1
                if method == "when" and appearance_value("".join(tokens[start:pos]), glass) == "false":
                    continue
                pos += 1
                if tokens[pos:pos + 1] == ["move"]:
                    pos += 1
                if tokens[pos:pos + 1] != ["|"]:
                    continue
                receiver = tokens[pos + 1:pos + 2]
                pos += 2
                while pos < stop and tokens[pos] != "|":
                    pos += 1
                pos += 1
                if tokens[pos:pos + 1] == ["{"]:
                    pos += 1
                if pos < stop and tokens[pos:pos + 1] == receiver:
                    yield from children(calls(pos + 1), conditional=True)
            elif method == "children":
                if tokens[start:start + 2] == ["vec", "!"]:
                    start += 2
                if tokens[start:start + 1] != ["["] or start not in end:
                    yield start, None, conditional
                    continue
                pos = start + 1
                while pos < end[start]:
                    item = pos
                    while pos < end[start] and tokens[pos] != ",":
                        pos = end.get(pos, pos) + 1
                    yield item, face(item, pos), conditional
                    pos += 1

    def row(chain):
        previous = None
        was_conditional = False
        for i, current, conditional in children(chain):
            if previous and current:
                left, right = previous[0], current[0]
                if "indirect" in (left, right):
                    other = current if left == "indirect" else previous
                    if other[0] != "indirect" and (other[0] != "Regular" or other[1] is True):
                        flag(i, "inline-control-size",
                             "check the neighboring field's role and painted height against this control", False)
                elif not left or not right:
                    flag(i, "inline-control-size",
                         "verify dynamic sizes and corners on the rendered inline row", False)
                elif left != right:
                    flag(i, "inline-control-size",
                         f"match adjacent sizes ({left} and {right}) and use variant for emphasis",
                         not (conditional or was_conditional))
                elif previous[1] is None or current[1] is None:
                    flag(i, "inline-control-shape",
                         "verify the dynamic corner override in each appearance", False)
                elif resolved_capsule(previous) != resolved_capsule(current):
                    flag(i, "inline-control-shape",
                         "keep adjacent corners compatible and remove the inline capsule override",
                         not (conditional or was_conditional))
            previous, was_conditional = current, conditional

    # Resolve both sides separately. Never compare a Glass-only child with
    # a matte-only neighbor. Keep one finding per source line and rule.
    for glass in (True, False):
        scopes = [{}]
        inactive, skip_until = set(), -1
        for i, token in enumerate(tokens):
            if token == "{":
                scopes.append(scopes[-1].copy())
            elif token == "}" and len(scopes) > 1:
                scopes.pop()
            if token == "if" and (block := inactive_branch(tokens, end, i, glass)) is not None:
                inactive.add(block)
            if i in inactive and i in end:
                skip_until = max(skip_until, end[i])
            if token == "let" and i + 2 < len(tokens):
                mutable = tokens[i + 1] == "mut"
                var = i + 2 if mutable else i + 1
                binding = scopes[-1]
                if tokens[var + 1:var + 2] == ["="] and (value := face(var + 2, len(tokens))):
                    # A conditional reassignment can change a mutable builder's geometry.
                    binding[tokens[var]] = (None, None) if mutable else value
                else:
                    binding.pop(tokens[var], None)
            if i + 1 not in end or tokens[i + 1] != "(":
                continue
            name = aliases.get(token, token)
            header = i >= 2 and tokens[i - 2:i + 1] == ["PageHeader", "::", "new"]
            if name not in ("div", "row", "h_flex", "action_row") and not header:
                continue
            chain = list(calls(end[i + 1] + 1))
            methods = dict(chain)
            if name == "div" and glass:
                handbuilt(i, methods)  # independent of appearance, visit once
            if (i > skip_until and (name != "div" or methods.keys() & {"flex", "flex_row", "flex_row_reverse"})
                    and not methods.keys() & {"flex_col", "flex_col_reverse", "grid", "block"}):
                row(chain)

    for (line, rule), (action, definite) in sorted(findings.items()):
        yield line, rule, action, definite


# Match the argument or enclosing decision, never an unrelated child or a
# palette lookup elsewhere in the same builder. No Rust type inference here.
FACE = {
    "control_size": {"HikButton"}, "small": {"HikButton"}, "capsule": {"HikButton"},
    "icon_size": {"HikButton"}, "prominent": {"HikStatusPill"},
    "compact": {"HikTextInput", "HikColorPicker"}, "chromeless": {"HikTextInput"},
    "role": {"HikSegmentedControl"}, "toolbar": {"HikSegmentedControl"},
    "variant": {"HikButton", "HikDisclosure"},
}
FACE_ENUMS = {"control_size": {"ButtonSize"}, "role": {"SegmentedRole"},
              "variant": {"ButtonVariant", "DisclosureVariant"}}
TYPE = {"text_size", "text_metrics", "text_role", "line_height", "font_family", "font_weight",
        "letter_spacing", "font", "text_style"}
LAYOUT = {"shape", "size", "h", "w", "min_h", "min_w", "max_h", "max_w", "width", "height", "inset",
          "rounded", "rounded_full", "corner_radius", "corner_radii", "border_width", "gap",
          "gap_x", "gap_y", "p", "px", "py", "pl", "pr", "pt", "pb", "m", "mx", "my", "ml",
          "mr", "mt", "mb", "top", "bottom", "left", "right", "flex_col", "flex_row", "flex_wrap"}
MOTION = {"with_animation", "duration", "delay", "cubic_bezier", "easing", "retarget_spec"}
PREDICATES = {"is_glass", "is_light", "glass", "matte", "is_matte", "uses_glass_material"}


def appearance_reviews(code):
    """Trace direct tests, branches and simple local bindings in masked Rust.

    A conditional HIK face is actionable. Arbitrary GPUI layouts, illustration
    and animation need context. Review these without blocking product builds.
    """
    tokens, lines, end = rust_tokens(code)
    calls = FACE.keys() | TYPE | LAYOUT | MOTION
    findings = {}
    scopes = [{}]
    branches = []
    opening_for = {close: start for start, close in end.items()}
    closure_receivers = {}

    def local(name):
        for scope in reversed(scopes):
            if name in scope:
                return scope[name]
        return False, None

    def receiver(stop):
        """Follow the builder to its constructor or local, skipping nested arguments."""
        while stop > 0 and tokens[stop-1] == ")":
            opening = opening_for.get(stop-1)
            if opening is None or opening < 2:
                return None
            if tokens[opening-2] == ".":
                stop = opening - 2
            elif opening >= 3 and tokens[opening-2:opening] in (["::", "new"], ["::", "section"]):
                return tokens[opening-3]
            else:
                return None
        if stop and tokens[stop-2:stop-1] not in (["."], ["::"]):
            return closure_receivers.get(stop-1, local(tokens[stop-1])[1])
        return None

    def depends(start, stop):
        for j in range(start, stop):
            token = tokens[j]
            if token in PREDICATES or (token == "ThemeId" and tokens[j+1:j+2] == ["::"]):
                return True
            if tokens[j-1:j] not in (["."], ["::"]) and local(token)[0]:
                return True
        return False

    def boundary(start, stops):
        j = start
        while j < len(tokens) and tokens[j] not in stops:
            j = end.get(j, j) + 1
        return j

    def binding(start, stop):
        # A constructor taking a theme returns a control, not a boolean.
        conditional = (
            not any((t.startswith("Hik") and t != "HikUiState") or t in {"let", ";", "fn"}
                    or (t == "|" and (j == start or (tokens[j-1] != "|" and tokens[j+1:j+2] != ["|"])))
                    for j, t in enumerate(tokens[start:stop], start))
            and depends(start, stop))
        return conditional, receiver(stop)

    for i, token in enumerate(tokens):
        if token == "{":
            scopes.append({})
        elif token == "}" and len(scopes) > 1:
            scopes.pop()
        elif token == "let" and tokens[i-1] not in {"if", "while", "&"}:
            name = i + 1 + (tokens[i+1:i+2] == ["mut"])
            if name in end and tokens[name] == "(":
                # Flat tuple patterns, e.g. let (height, _) = if ... { ... }.
                pattern = tokens[name+1:end[name]]
                if any(t != "," and not t.isidentifier() for t in pattern):
                    continue
                names = [t for t in pattern if t not in {"mut", ","}]
            elif tokens[name+1:name+2] in (["="], [":"]):
                names = [tokens[name]]
            else:
                continue
            eq = boundary(name, {"=", ";", "}"})
            if eq < len(tokens) and tokens[eq] == "=" and name < eq:
                stop = boundary(eq+1, {";", "}"})
                if tokens[name] == "(" and end.get(eq+1) == stop-1 and tokens[eq+1] == "(":
                    # In a tuple literal each item has an independent source.
                    values = []
                    start = eq+2
                    while start < stop-1:
                        comma = boundary(start, {",", ")"})
                        values.append(binding(start, comma))
                        start = comma+1
                else:
                    values = [binding(eq+1, stop)] * len(names)
                scopes[-1].update((k, v) for k, v in zip(names, values) if k != "_")
        elif token in {"if", "match"}:
            opening = boundary(i+1, {"{", ";", "}"})
            if opening in end:
                stop = end[opening]
                if depends(i+1, opening) or (token == "match" and "ThemeId" in tokens[opening:stop]):
                    if tokens[stop+1:stop+3] == ["else", "{"]:
                        stop = end.get(stop+2, stop)
                    branches.append((opening, stop))
        elif token in {"when", "when_some"} and i + 1 in end:
            comma = boundary(i+2, {",", ")"})
            if depends(i+2, comma):
                branches.append((comma, end[i+1]))
                # A direct .when(test, |b| b.small(...)) preserves the receiver.
                arg = comma + 1 + (tokens[comma+1:comma+2] == ["move"])
                if (tokens[arg:arg+1] == ["|"] and tokens[arg+2:arg+3] == ["|"]
                        and tokens[arg+1:arg+2] == tokens[arg+3:arg+4]):
                    closure_receivers[arg+3] = receiver(i-1)
        elif token in calls and tokens[i-1:i] == ["."] and i + 1 in end:
            if not (depends(i+2, end[i+1]) or any(lo < i < hi for lo, hi in branches)):
                continue
            # Method names alone (e.g. artwork.compact or a GPUI role) cannot
            # establish that a conditional decision changes a HIK control.
            enums = FACE_ENUMS.get(token, ())
            face = token in FACE and (
                receiver(i-1) in FACE[token]
                or any(tokens[j] in enums and tokens[j+1] == "::" for j in range(i+2, end[i+1])))
            kind = "face" if face else "type" if token in TYPE else (
                "motion" if token in MOTION else "layout")
            message = (f"check .{token} against the shared {kind} for this placement. "
                       "Keep palette and material decisions out of control metrics")
            findings[lines[i], kind] = message, face
    for (line, kind), (message, definite) in sorted(findings.items()):
        yield line, f"appearance-{kind}", message, definite
