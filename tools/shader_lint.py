#!/usr/bin/env python3
"""Strict checks of assembled shader text, for what a vendor's GLSL compiler refuses and Mesa accepts.

    python3 tools/shader_lint.py DUMP_DIR [--glslang PATH]

DUMP_DIR is what `render-smoke --dump-shaders DUMP_DIR` writes: every catalog program's two stages
exactly as a driver's compiler gets them, in each form a context can ask for. Software OpenGL (and
the reference compiler's preprocessor) evaluates `#if` like C: a name that is not a macro counts as
0, and the right side of `&&` is not looked at when the left side decides. The GLSL ES 3.00
specification says otherwise (an undefined name in `#if` is an error wherever it stands), and the
compilers of several Windows drivers follow it. A battle then stops at its first shader with
"incorrect expression in preprocessor directive" on such a computer and nowhere else.

`lint` reads one stage the strict way and returns its findings:

- `#if` and `#elif` (in text that is compiled): every name is a macro defined at that point, the
  expression is whole numbers and operators after expansion (no empty macro, no decimal point), and
  `defined` has its name. Both sides of `&&` and `||` are checked, and an `#elif` after a taken
  branch too.
- Only the directives GLSL ES 3.00 has; `#version` alone on line 1; `#extension` before any code;
  nothing after `#else` and `#endif`; every `#if` closed.
- No macro named GL_..., `defined` or a built-in; a macro defined again says the same; no `##` and
  no `#` operator (GLSL ES has neither); no call of a macro that takes arguments in `#if`.
- Plain ASCII everywhere, comments included; no line continuation in desktop GLSL 3.30.

With --glslang the reference compiler also validates each distinct stage.
"""

from __future__ import annotations

import argparse
import hashlib
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

DIRECTIVES = {"define", "undef", "if", "ifdef", "ifndef", "else", "elif", "endif", "error", "pragma",
              "extension", "version", "line"}
BUILT_IN = {"__LINE__", "__FILE__", "__VERSION__", "GL_ES"}
VERSIONS = ("300 es", "310 es", "330 core")
NAME = re.compile(r"[A-Za-z_]\w*")
TOKEN = re.compile(r"\s*(?:(0[xX][0-9a-fA-F]+|\d+)(?![\w.])|([A-Za-z_]\w*)|(\|\||&&|<<|>>|<=|>=|==|!=|[-+*/%<>!~&^|()])|(\S))")
# Lowest first; each level's operators associate to the left.
LEVELS = (("||",), ("&&",), ("|",), ("^",), ("&",), ("==", "!="), ("<", ">", "<=", ">="), ("<<", ">>"),
          ("+", "-"), ("*", "/", "%"))


class Refused(Exception):
    """A preprocessor expression a strict compiler does not take."""


def uncommented(text):
    """The text with comments blanked (line breaks kept), as the preprocessor sees it."""
    return re.sub(r"//[^\n]*|/\*.*?(?:\*/|\Z)", lambda found: " " + "\n" * found.group().count("\n"), text, flags=re.S)


def whole_number(text):
    """A literal of an `#if` expression: decimal, hexadecimal, or octal with its leading 0."""
    try:
        return int(text, 8) if len(text) > 1 and text.isdigit() and text[0] == "0" else int(text, 0)
    except ValueError:
        raise Refused(f"{text} is not a whole number") from None


def expanded(expression, macros, seen=()):
    """`expression` with `defined` answered and every macro replaced by its text, strictly."""
    def answer(match):
        name = match.group(1) or match.group(2)
        if not name:
            raise Refused("`defined` without a name")
        return " 1 " if name in macros or name in BUILT_IN else " 0 "

    text = re.sub(r"\bdefined\b\s*(?:\(\s*([A-Za-z_]\w*)\s*\)|([A-Za-z_]\w*))?", answer, expression)
    out, at = [], 0
    # A number's own letters (0x0C, 2u) are no names: numbers are stepped over whole.
    for match in re.finditer(r"\d[\w.]*|([A-Za-z_]\w*)", text):
        name = match.group(1)
        if name is None:
            continue
        out.append(text[at:match.start()])
        at = match.end()
        if name == "defined":
            raise Refused("`defined` that comes out of a macro")
        if name == "__LINE__" or name == "__VERSION__" or name == "GL_ES":
            out.append(" 1 ")
            continue
        if name not in macros:
            raise Refused(f"{name} is not defined (a strict compiler does not read it as 0)")
        if name in seen:
            raise Refused(f"{name} is defined by itself")
        parameters, body = macros[name]
        if parameters is not None:
            raise Refused(f"{name} takes arguments")
        if not body.strip():
            raise Refused(f"{name} is defined empty and used as a number")
        out.append(" (" + expanded(body, macros, (*seen, name)) + ") ")
    out.append(text[at:])
    return "".join(out)


def evaluated(expression, macros):
    """The whole number a strict compiler computes for an `#if` expression."""
    text = expanded(expression, macros)
    tokens = []
    for number, name, operator, other in TOKEN.findall(text):
        if other or name:
            raise Refused(f"unexpected {other or name!r} (whole numbers and operators only)")
        tokens.append(whole_number(number) if number else operator)
    if not tokens:
        raise Refused("no expression")
    position = 0

    def peek():
        return tokens[position] if position < len(tokens) else None

    def take():
        nonlocal position
        position += 1
        return tokens[position - 1]

    def unary():
        token = peek()
        if token is None:
            raise Refused("the expression stops short")
        take()
        if isinstance(token, int):
            return token
        if token == "(":
            value = level(0)
            if peek() != ")":
                raise Refused("a bracket is not closed")
            take()
            return value
        if token in ("!", "~", "-", "+"):
            value = unary()
            return {"!": int(not value), "~": ~value, "-": -value, "+": value}[token]
        raise Refused(f"unexpected {token!r}")

    def level(depth):
        if depth == len(LEVELS):
            return unary()
        value = level(depth + 1)
        while peek() in LEVELS[depth]:
            operator = take()
            other = level(depth + 1)
            if operator in ("/", "%") and other == 0:
                raise Refused("division by zero")
            if operator in ("<<", ">>") and not 0 <= other < 32:
                raise Refused("a shift past the word")
            value = {
                "||": lambda: int(bool(value) or bool(other)), "&&": lambda: int(bool(value) and bool(other)),
                "|": lambda: value | other, "^": lambda: value ^ other, "&": lambda: value & other,
                "==": lambda: int(value == other), "!=": lambda: int(value != other),
                "<": lambda: int(value < other), ">": lambda: int(value > other),
                "<=": lambda: int(value <= other), ">=": lambda: int(value >= other),
                "<<": lambda: value << other, ">>": lambda: value >> other,
                "+": lambda: value + other, "-": lambda: value - other, "*": lambda: value * other,
                "/": lambda: int(value / other), "%": lambda: value - other * int(value / other),
            }[operator]()
        return value

    value = level(0)
    if position != len(tokens):
        raise Refused(f"unexpected {tokens[position]!r} after the expression")
    return value


def lint(source):
    """What a strict compiler refuses in one stage's text, as (line, message) pairs."""
    findings = []

    def refuse(line, message):
        findings.append((line, message))

    for strange in re.finditer(r"[^\t\n\r\x20-\x7e]", source):
        refuse(source.count("\n", 0, strange.start()) + 1,
               f"a character outside ASCII ({strange.group()!r}): some compilers refuse it even in a comment")
        break
    first = source.split("\n", 1)[0]
    if not first.startswith("#version ") or first[9:].strip() not in VERSIONS or first != first.rstrip():
        refuse(1, f"line 1 is not a #version this engine compiles ({first!r})")
    desktop = first.endswith("core")
    rows = uncommented(source).split("\n")
    # A line that ends in a backslash goes on in the next; the count of lines stays.
    joined, pending, start = [], "", None
    for number, row in enumerate(rows, 1):
        if row.endswith("\\"):
            if desktop:
                refuse(number, "a line continuation: desktop GLSL 3.30 has none")
            pending += row[:-1]
            start = start or number
            continue
        joined.append((start or number, pending + row))
        pending, start = "", None
    macros = {}
    stack = []  # [compiled before this #if, a branch was taken, this branch is compiled, line, else seen]
    code_seen = False
    for number, row in joined:
        text = row.strip()
        compiled = all(entry[2] for entry in stack)
        if not text.startswith("#"):
            if compiled and text:
                code_seen = True
            continue
        match = re.match(r"#\s*([A-Za-z_]\w*)?(.*)", text, re.S)
        name, rest = match.group(1), match.group(2).strip()
        if name is None:
            if rest and compiled:
                refuse(number, f"not a directive: {text!r}")
            continue
        if name in ("if", "ifdef", "ifndef"):
            outer = compiled
            taken = False
            if outer:
                if name == "if":
                    try:
                        taken = evaluated(rest, macros) != 0
                    except Refused as error:
                        refuse(number, f"#if {rest}: {error}")
                else:
                    if not NAME.fullmatch(rest):
                        refuse(number, f"#{name} takes one name, not {rest!r}")
                    taken = (rest in macros or rest in BUILT_IN) == (name == "ifdef")
            stack.append([outer, taken, outer and taken, number, False])
            if len(stack) > 64:
                refuse(number, "conditions nested deeper than 64")
            continue
        if name in ("elif", "else", "endif"):
            if not stack:
                refuse(number, f"#{name} without an #if")
                continue
            entry = stack[-1]
            if name == "endif":
                if rest:
                    refuse(number, f"text after #endif: {rest!r}")
                stack.pop()
            elif entry[4]:
                refuse(number, f"#{name} after #else")
            elif name == "else":
                if rest:
                    refuse(number, f"text after #else: {rest!r}")
                entry[2] = entry[0] and not entry[1]
                entry[1] = entry[4] = True
            else:
                value = False
                if entry[0]:
                    # Checked even after a taken branch: the strictest reader looks at every one.
                    try:
                        value = evaluated(rest, macros) != 0
                    except Refused as error:
                        refuse(number, f"#elif {rest}: {error}")
                entry[2] = entry[0] and not entry[1] and value
                entry[1] = entry[1] or value
            continue
        if not compiled:
            continue
        if name not in DIRECTIVES:
            refuse(number, f"#{name} is not a GLSL ES 3.00 directive")
        elif name == "define":
            match = re.match(r"([A-Za-z_]\w*)(\([^)]*\))?(.*)", rest, re.S)
            if not match:
                refuse(number, f"#define without a name: {rest!r}")
                continue
            macro, parameters, body = match.group(1), match.group(2), match.group(3).strip()
            if macro.startswith("GL_") or macro in BUILT_IN or macro == "defined":
                refuse(number, f"#define {macro}: the name is reserved")
            if "##" in body or re.search(r"#\s*[A-Za-z_]", body):
                refuse(number, f"#define {macro}: GLSL ES has no # or ## operator")
            new = (None if parameters is None else tuple(p.strip() for p in parameters[1:-1].split(",") if p.strip()),
                   " ".join(body.split()))
            if macro in macros and macros[macro] != new:
                refuse(number, f"#define {macro} again with other text")
            macros[macro] = new
        elif name == "undef":
            if not NAME.fullmatch(rest) or rest in BUILT_IN:
                refuse(number, f"#undef {rest!r}")
            macros.pop(rest, None)
        elif name == "version":
            if number != 1:
                refuse(number, "#version after line 1")
        elif name == "extension":
            if not re.fullmatch(r"[A-Za-z_]\w*\s*:\s*(require|enable|warn|disable)", rest):
                refuse(number, f"#extension {rest!r}")
            if code_seen:
                refuse(number, "#extension after code")
        elif name == "line":
            if not re.fullmatch(r"\d+(\s+\d+)?", rest):
                refuse(number, f"#line {rest!r}")
        elif name == "error":
            refuse(number, f"#error {rest}")
    for entry in stack:
        refuse(entry[3], "an #if that is never closed")
    return findings


def distinct(folder):
    """The dump's stages grouped by text: {(suffix, digest): [files]}."""
    groups = {}
    for path in sorted(Path(folder).rglob("*")):
        if path.suffix in (".vert", ".frag") and path.is_file():
            groups.setdefault((path.suffix, hashlib.sha256(path.read_bytes()).digest()), []).append(path)
    return groups


def lint_dump(folder):
    """Every distinct stage of a dump, strictly: (files read, distinct texts, [(file, line, message)])."""
    groups = distinct(folder)
    findings = []
    for files in groups.values():
        for line, message in lint(files[0].read_text(encoding="utf-8", errors="surrogateescape")):
            findings.append((files[0], line, message, len(files)))
    return sum(map(len, groups.values())), len(groups), findings


# The reference compiler has a name `average` of its own in GLSL ES and refuses the helper of that
# name the lit materials carry ("function name is redeclaration of existing name"); drivers and
# browsers compile it. It reads a copy with the helper under another name: nothing else differs.
REFERENCE_ONLY_NAMES = {"average": "bfeAverageOfThree"}


def validate_dump(folder, glslang, jobs=8):
    """The reference compiler over every distinct stage: [(file, its first complaint, files with that text)]."""
    import tempfile
    groups = distinct(folder)
    renamed = re.compile(r"\b(" + "|".join(map(re.escape, REFERENCE_ONLY_NAMES)) + r")\b")

    def one(item):
        number, files = item
        text = files[0].read_text(encoding="utf-8", errors="surrogateescape")
        copy = scratch / f"{number}{files[0].suffix}"
        copy.write_text(renamed.sub(lambda found: REFERENCE_ONLY_NAMES[found.group()], text), encoding="utf-8",
                        errors="surrogateescape", newline="\n")
        result = subprocess.run([str(glslang), str(copy)], capture_output=True, text=True, encoding="utf-8",
                                errors="replace")
        said = [row for row in (result.stdout + result.stderr).splitlines() if row.startswith(("ERROR", "WARNING"))]
        copy.unlink()
        return (files[0], said[0] if said else f"exit {result.returncode}", len(files)) if result.returncode or said else None

    with tempfile.TemporaryDirectory(prefix="bfe-shader-lint-") as folder_name:
        scratch = Path(folder_name)
        with ThreadPoolExecutor(jobs) as pool:
            return len(groups), [found for found in pool.map(one, enumerate(groups.values())) if found]


def main(argv=None):
    parser = argparse.ArgumentParser(description="Strict checks of the shaders render-smoke --dump-shaders wrote.")
    parser.add_argument("dump", type=Path)
    parser.add_argument("--glslang", help="glslangValidator, to validate each distinct stage as well")
    args = parser.parse_args(argv)
    files, texts, findings = lint_dump(args.dump)
    print(f"strict preprocessor: {files} stages, {texts} distinct texts, {len(findings)} findings")
    for path, line, message, count in findings[:40]:
        print(f"  {path.relative_to(args.dump)}:{line}: {message} ({count} stages with this text)")
    failed = bool(findings)
    if args.glslang:
        texts, complaints = validate_dump(args.dump, args.glslang)
        print(f"reference compiler: {texts} distinct texts, {len(complaints)} refused")
        for path, said, count in complaints[:40]:
            print(f"  {path.relative_to(args.dump)}: {said} ({count} stages with this text)")
        failed = failed or bool(complaints)
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
