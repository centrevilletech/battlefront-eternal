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
- No name of ours (a macro or its parameter, a function, a variable, a structure, a member, an
  interface block) is one that ANY version of GLSL keeps for itself: a keyword, a reserved word, a
  built-in function or variable of GLSL 1.10 to 4.60 or GLSL ES 1.00 to 3.20, an extension's, or an
  HLSL intrinsic (tools/glsl-names.txt, written from the reference compiler's tables by
  tools/glsl_names.py). The text is GLSL ES 3.00, where `noise3`, `sample` or `input` are free
  names; a desktop driver reads that text with the compiler of its desktop GLSL, where they are
  taken ("'noise3' : built-in redefinition is not allowed"), and stops the battle. No name that
  begins with gl_ or holds two underscores in a row either.
- No `pow(x, 2.0)`: pow of a negative number is undefined, and a driver that takes its logarithm
  gives NaN where the shader meant a square (`lint_squares`).

With --glslang the reference compiler also validates each distinct stage, warnings counted as
errors: as it is written (GLSL ES 3.00 or 3.10, or desktop GLSL 3.30) and, for GLSL ES text, once
more read as desktop GLSL (`readings`).
"""

from __future__ import annotations

import argparse
import hashlib
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import glsl_names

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


PIECE = re.compile(r"(\d[\w.]*|\.\d[\w.]*)|([A-Za-z_]\w*)|(\S)")
# Words that stand before an expression, never before the name a declaration gives.
NOT_A_TYPE = {"return", "else", "do", "case", "default", "if", "for", "while", "switch", "break", "continue",
              "discard", "goto"}
_names = None


def taken_names():
    """The names GLSL keeps for itself in some version (tools/glsl-names.txt)."""
    global _names
    if _names is None:
        _names = glsl_names.read_table()
    return _names


def declared(source):
    """Every name one stage's text declares, as (line, what it is, name): macros and their parameters,
    functions and theirs, variables, structures, their members and interface blocks. Read from the
    text as it is written, whatever `#if` it stands in."""
    found = []
    pieces = []  # (text, is a name, line) of everything outside the directives
    for number, row in enumerate(uncommented(source).split("\n"), 1):
        text = row.strip()
        if text.startswith("#"):
            macro = re.match(r"#\s*define\s+([A-Za-z_]\w*)(\(([^)]*)\))?", text)
            if macro:
                found.append((number, "macro", macro.group(1)))
                for parameter in NAME.findall(macro.group(3) or ""):
                    found.append((number, "macro parameter", parameter))
            continue
        pieces.extend((match.group(), match.group(2) is not None, number) for match in PIECE.finditer(row))
    for at, (text, is_name, number) in enumerate(pieces):
        if not is_name or at == 0 or at + 1 == len(pieces):
            continue
        before, before_is_name, _ = pieces[at - 1]
        after = pieces[at + 1][0]
        if before == ".":
            continue
        if after == "{":
            if before in ("struct", "uniform", "in", "out", "buffer"):
                found.append((number, "structure" if before == "struct" else "interface block", text))
            continue
        if before == "}":
            # `struct { ... } name;` and a block's instance name; `} name = ...` is a statement.
            if after in (";", ",", "["):
                found.append((number, "variable", text))
            continue
        if not (before_is_name and before not in NOT_A_TYPE or before == "]"):
            continue
        if after == "(":
            found.append((number, "function", text))
        elif after in (";", ",", "=", "[", ")"):
            found.append((number, "variable", text))
            # The other names of the same declaration: `float a, b = 1.0, c;`.
            depth, follow = 0, at + 1
            while follow + 1 < len(pieces) and depth >= 0:
                piece = pieces[follow][0]
                if piece in "([{":
                    depth += 1
                elif piece in ")]}":
                    depth -= 1
                elif piece == ";" and depth == 0:
                    break
                elif piece == "," and depth == 0 and pieces[follow + 1][1] and follow + 2 < len(pieces) \
                        and pieces[follow + 2][0] in (";", ",", "=", "["):
                    found.append((pieces[follow + 1][2], "variable", pieces[follow + 1][0]))
                follow += 1
    return found


def lint_names(source):
    """The names of one stage's text that another GLSL version keeps for itself, as (line, message)
    pairs. A driver may compile GLSL ES 3.00 text with the compiler of its desktop GLSL, where a
    built-in function, a keyword or a reserved word of that language is still taken: a function of
    ours called `noise3` is "built-in redefinition is not allowed" there and nowhere else. So no name
    we declare may be one that any version takes."""
    names = taken_names()
    first = source.split("\n", 1)[0].split()
    own = ("GLSL ES" if first[-1:] == ["es"] else "GLSL", int(first[1])) if len(first) > 1 and first[1].isdigit() else None
    findings = []
    told, named = set(), set()
    for number, what, name in declared(source):
        kinds = names.get(name)
        if name.startswith("gl_"):
            message = f"{what} {name}: names that begin with gl_ are OpenGL's"
        elif "__" in name:
            message = f"{what} {name}: names with two underscores in a row are reserved"
        elif kinds is None or not what.startswith("macro") and own in kinds.get("keyword", ()):
            # A keyword of the text's own language where a name could stand (`const in float`,
            # `else if (`): the compiler reads it as the keyword, it is no name of ours.
            continue
        else:
            message = f"{what} {name}: the name is {glsl_names.where(kinds)}"
        if (what, name) not in told:
            told.add((what, name))
            named.add(name)
            findings.append((number, message))
    if own is not None:
        # A reserved word of the text's own language, wherever it stands (used through a macro, say).
        for number, row in enumerate(uncommented(source).split("\n"), 1):
            if row.lstrip().startswith("#"):
                continue
            for name in NAME.findall(row):
                if own in names.get(name, {}).get("reserved", ()) and name not in named:
                    named.add(name)
                    findings.append((number, f"{name} is a reserved word of this text's own language"))
    return findings


def lint_squares(source):
    """Every `pow(x, 2.0)` of one stage's text, as (line, message) pairs.

    GLSL leaves pow undefined for a negative x, whatever the exponent, and the drivers that compute it as
    exp2(y * log2(x)) give NaN there: `exp(-pow((r - R) / 0.3, 2.0))` is not a number for every r below R.
    Through bloom and the temporal filter one such pixel becomes a black square that stays. A square is
    written `x * x` (the shaders' bfeSquare)."""
    plain = uncommented(source)
    findings = []
    for match in re.finditer(r"(?<![\w.])pow\s*\(", plain):
        depth, at, last, parts = 1, match.end(), match.end(), []
        while at < len(plain) and depth:
            piece = plain[at]
            if piece in "([":
                depth += 1
            elif piece in ")]":
                depth -= 1
                if depth == 0:
                    parts.append(plain[last:at])
            elif piece == "," and depth == 1:
                parts.append(plain[last:at])
                last = at + 1
            at += 1
        if len(parts) == 2 and re.fullmatch(r"2(?:\.0*)?", parts[1].strip()):
            findings.append((plain.count("\n", 0, match.start()) + 1,
                             f"pow({' '.join(parts[0].split())}, {parts[1].strip()}): pow of a negative number is "
                             "undefined (NaN on drivers that take its logarithm); write the square as x * x"))
    return findings


# The texture units OpenGL 3.3 and OpenGL ES 3.0 promise one stage, and a sampler's declaration with
# its array size, if it has one.
SAMPLERS_PROMISED = 16
SAMPLER = re.compile(r"\buniform\s+(?:(?:highp|mediump|lowp)\s+)?[iu]?sampler\w+\s+([A-Za-z_]\w*)\s*(?:\[([^\]]*)\])?\s*;")


def lint(source):
    """What a strict compiler refuses in one stage's text, as (line, message) pairs."""
    findings = []
    samplers = 0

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
                # Every sampler the stage declares where it is compiled, read or not: a driver may
                # give each a texture unit before it drops the ones nothing reads, and refuse the
                # program whose stage then has more than the 16 every driver promises.
                for sampler in SAMPLER.finditer(row):
                    try:
                        count = 1 if sampler.group(2) is None else evaluated(sampler.group(2), macros)
                    except Refused:
                        count = 1
                    if samplers <= SAMPLERS_PROMISED < samplers + count:
                        refuse(number, f"sampler {sampler.group(1)} brings this stage's declared samplers to "
                                       f"{samplers + count}: OpenGL 3.3 and OpenGL ES 3.0 promise one stage "
                                       f"{SAMPLERS_PROMISED} texture units, and a driver may count a sampler "
                                       "nothing reads; declare a sampler only where the stage reads it")
                    samplers += count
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
    findings.extend(lint_names(source))
    findings.extend(lint_squares(source))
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


# The newest desktop GLSL, which a driver's one compiler also knows while it reads GLSL ES text.
DESKTOP_READING = "#version 460 core"


def readings(text):
    """The texts the reference compiler is given for one stage, each with what it stands for.

    The stage as it is written, in the language its first line names. And GLSL ES text once more
    as desktop GLSL: a desktop driver takes GLSL ES text (in an OpenGL ES context it offers, or by
    GL_ARB_ES3_compatibility) and reads it with the compiler of its desktop GLSL, where the desktop
    language's own names are still taken. Nothing of the text changes but its first line."""
    first, _, rest = text.partition("\n")
    given = [("as written", text)]
    if first.startswith("#version ") and first.endswith(" es"):
        given.append(("read as desktop GLSL", f"{DESKTOP_READING}\n{rest}"))
    return given


def complaint(result):
    """The reference compiler's first error or warning, or None when it had none and exited 0."""
    said = [row for row in (result.stdout + result.stderr).splitlines() if row.startswith(("ERROR", "WARNING"))]
    if result.returncode or said:
        return said[0] if said else f"exit {result.returncode}"
    return None


def validate_dump(folder, glslang, jobs=8, batch=64):
    """The reference compiler over every distinct stage, in each of its `readings`, warnings counted
    as errors: (distinct texts, [(file, its first complaint, files with that text)]).

    The compiler takes `batch` stages a run and reads each file on its own (a compilation unit of
    its own, linked with none of the others; it names each file before what it says of it). A run
    that says nothing and exits 0 passes all of them; any other run is done again one stage at a
    time, so a complaint is always the one the stage gets alone."""
    import tempfile
    groups = distinct(folder)

    def run(paths):
        return subprocess.run([str(glslang), *map(str, paths)], capture_output=True, text=True, encoding="utf-8",
                              errors="replace")

    def alone(item):
        files, copies = item
        for reading, copy in copies:
            said = complaint(run([copy]))
            if said:
                return files[0], f"{reading}: {said}", len(files)
        return None

    def together(chunk):
        if complaint(run([copy for _, copies in chunk for _, copy in copies])) is None:
            return [None] * len(chunk)
        return [alone(item) for item in chunk]

    with tempfile.TemporaryDirectory(prefix="bfe-shader-lint-") as folder_name:
        scratch = Path(folder_name)
        items = []
        for number, files in enumerate(groups.values()):
            text = files[0].read_text(encoding="utf-8", errors="surrogateescape")
            copies = []
            for index, (reading, given) in enumerate(readings(text)):
                copy = scratch / f"{number}-{index}{files[0].suffix}"
                copy.write_text(given, encoding="utf-8", errors="surrogateescape", newline="\n")
                copies.append((reading, copy))
            items.append((files, copies))
        chunks = [items[start:start + max(1, batch)] for start in range(0, len(items), max(1, batch))]
        with ThreadPoolExecutor(jobs) as pool:
            found = [result for results in pool.map(together, chunks) for result in results]
        return len(groups), [result for result in found if result]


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
