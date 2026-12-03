#!/usr/bin/env python3
"""Every name GLSL keeps for itself, in any version a driver may compile a shader as.

    python3 tools/glsl_names.py --glslang glslangValidator --scanner SOURCE/glslang/MachineIndependent/Scan.cpp \
        [--intrinsics SOURCE/glslang/HLSL/hlslParseables.cpp] [--check]

The shaders are written in GLSL ES 3.00, and a name that is free there may be a keyword, a reserved
word or a built-in function in another version. A driver that compiles GLSL ES text with its desktop
compiler keeps those names taken: a function of ours named `noise3` is refused there ("built-in
redefinition is not allowed") and nowhere else. tools/shader_lint.py therefore refuses every name we
declare that any version takes, and reads them from tools/glsl-names.txt, which this tool writes.

Nothing here is written from memory. The names come from the reference compiler (glslang), which
carries the Khronos specifications' keyword and built-in tables:

- its built-in symbol table for every version, profile and stage (`--dump-builtin-symbols`): the
  built-in functions and variables, extensions' included;
- its scanner's keyword table and reserved set (Scan.cpp), each word then tried as a variable name
  in every version: refused as a reserved word, refused as a keyword, or taken;
- its table of HLSL intrinsics (optional): names a driver whose compiler also reads HLSL may warn on.

`--check` compares with the file instead of writing it. The file names the compiler version it was
made from; a newer glslang adds names, so a difference there is not an error of this repository.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

TABLE = Path(__file__).resolve().parent / "glsl-names.txt"

# (label, #version line, desktop). Core and compatibility are both read where a version has both.
DESKTOP = (110, 120, 130, 140, 150, 330, 400, 410, 420, 430, 440, 450, 460)
EMBEDDED = (100, 300, 310, 320)
STAGES = ("vert", "frag", "geom", "tesc", "tese", "comp")


def forms():
    """Every (family, number, #version line) a shader can open with."""
    out = []
    for number in DESKTOP:
        if number < 150:
            out.append(("GLSL", number, f"#version {number}"))
        else:
            out.append(("GLSL", number, f"#version {number} core"))
            out.append(("GLSL", number, f"#version {number} compatibility"))
    for number in EMBEDDED:
        out.append(("GLSL ES", number, f"#version {number}" + (" es" if number >= 300 else "")))
    return out


def run(glslang, arguments, folder):
    result = subprocess.run([str(glslang), *arguments], cwd=folder, capture_output=True, text=True,
                            encoding="utf-8", errors="replace")
    return result.stdout + result.stderr


def built_ins(glslang, scratch):
    """{name: {"function" | "variable": {(family, number)}}} from the compiler's own symbol tables."""
    found = {}
    jobs = []
    for index, (family, number, version) in enumerate(forms()):
        for stage in STAGES:
            # Only the stages the version has: asked for another, the compiler reads the shader as
            # a later version and prints that version's table.
            if stage not in ("vert", "frag") and number < (310 if family == "GLSL ES" else 420 if stage == "comp" else 150):
                continue
            path = scratch / f"b{index}.{stage}"
            path.write_text(f"{version}\nvoid main(){{}}\n", encoding="ascii", newline="\n")
            jobs.append((family, number, path.name))

    def one(job):
        family, number, name = job
        return family, number, run(glslang, ["--dump-builtin-symbols", name], scratch)

    with ThreadPoolExecutor(16) as pool:
        for family, number, said in pool.map(one, jobs):
            if "#version" in said:
                raise SystemExit(f"{family} {number}: the compiler did not read the shader as that version: {said[-300:]}")
            inside = False
            for row in said.splitlines():
                if row.startswith("BuiltinSymbolTable"):
                    inside = True
                    continue
                if not inside:
                    continue
                if row.startswith("}"):
                    inside = False
                    continue
                match = re.match(r"([A-Za-z_]\w*):\s+(.*)", row)
                if not match:
                    continue
                name, rest = match.group(1), match.group(2)
                kind = "function" if re.search(r"\b" + re.escape(name) + r"\(", rest) else "variable"
                found.setdefault(name, {}).setdefault(kind, set()).add((family, number))
    return found


def scanner_words(scanner):
    """(the keyword table's words, the reserved set's words) of the compiler's scanner source."""
    text = Path(scanner).read_text(encoding="utf-8", errors="replace")
    table = re.search(r"KeywordMap\s*\{(.*?)\n\};", text, re.S)
    reserved = re.search(r"ReservedSet\s*\{(.*?)\n\};", text, re.S)
    if not table or not reserved:
        raise SystemExit(f"{scanner}: the keyword table or the reserved set was not found")
    keywords = re.findall(r'\{\s*"([A-Za-z_]\w*)"\s*,', table.group(1))
    words = re.findall(r'"([A-Za-z_]\w*)"', reserved.group(1))
    if len(keywords) < 300 or len(words) < 30:
        raise SystemExit(f"{scanner}: only {len(keywords)} keywords and {len(words)} reserved words read")
    return keywords, words


def word_uses(glslang, words, scratch):
    """{word: {"keyword" | "reserved" | "later": {(family, number)}}}: each word tried as a variable's
    name in every version. `later`: taken as a name, with the compiler's warning that a later version
    keeps it."""
    found = {}
    names = {f"w{index}.vert": word for index, word in enumerate(words)}

    def one(form):
        family, number, version = form
        folder = scratch / re.sub(r"\W", "", version)
        folder.mkdir()
        for name, word in names.items():
            (folder / name).write_text(f"{version}\nint {word};\nvoid main(){{}}\n", encoding="ascii", newline="\n")
        return family, number, run(glslang, sorted(names), folder)

    with ThreadPoolExecutor(8) as pool:
        for family, number, said in pool.map(one, forms()):
            word = None
            verdicts = {}
            for row in said.splitlines():
                if row.strip() in names:
                    word = names[row.strip()]
                    verdicts.setdefault(word, None)
                elif word is not None and "Reserved word" in row:
                    verdicts[word] = "reserved"
                elif word is not None and row.startswith("ERROR") and verdicts[word] is None \
                        and "compilation errors" not in row and "compilation terminated" not in row:
                    verdicts[word] = "keyword"
                elif word is not None and row.startswith("WARNING") and verdicts[word] is None \
                        and re.search(r"future|reserved|keyword", row):
                    verdicts[word] = "later"
            if len(verdicts) != len(names):
                raise SystemExit(f"{family} {number}: the compiler answered for {len(verdicts)} of {len(names)} words")
            for word, verdict in verdicts.items():
                if verdict:
                    found.setdefault(word, {}).setdefault(verdict, set()).add((family, number))
    return found


def intrinsics(source):
    """The HLSL intrinsics' names, from the compiler's HLSL front end's table."""
    text = Path(source).read_text(encoding="utf-8", errors="replace")
    table = re.search(r"hlslIntrinsics\[\]\s*=\s*\{(.*?)\n\s*\};", text, re.S)
    if not table:
        raise SystemExit(f"{source}: the intrinsics table was not found")
    return sorted(set(re.findall(r'^\s*\{\s*"([A-Za-z_]\w*)"\s*,', table.group(1), re.M)))


FAMILIES = (("GLSL", DESKTOP, ""), ("GLSL ES", EMBEDDED, "es"))
# What a name can be, as the table's columns name it and as a finding says it.
KINDS = (("keyword", "a keyword"), ("reserved", "a reserved word"), ("later", "kept for a later version"),
         ("function", "a built-in function"), ("variable", "a built-in variable"),
         ("extension", "a keyword of an extension"), ("hlsl", "an HLSL intrinsic"))


def packed(versions):
    """A set of (family, number) as the table writes it: `130-460,es300-es320`."""
    parts = []
    for family, numbers, mark in FAMILIES:
        have = [(family, number) in versions for number in numbers]
        at = 0
        while at < len(numbers):
            if not have[at]:
                at += 1
                continue
            end = at
            while end + 1 < len(numbers) and have[end + 1]:
                end += 1
            parts.append(f"{mark}{numbers[at]}" if at == end else f"{mark}{numbers[at]}-{mark}{numbers[end]}")
            at = end + 1
    return ",".join(parts)


def unpacked(text):
    """The set of (family, number) a table column holds."""
    versions = set()
    for part in filter(None, text.split(",")):
        first, _, last = part.partition("-")
        family, numbers, mark = FAMILIES[1] if first.startswith("es") else FAMILIES[0]
        low, high = int(first[len(mark):]), int((last or first)[len(mark):])
        versions.update((family, number) for number in numbers if low <= number <= high)
    return versions


def spans(versions):
    """A set of (family, number) in words: `GLSL 1.30 to 4.60, GLSL ES 3.20`."""
    parts = []
    for part in filter(None, packed(versions).split(",")):
        first, _, last = part.partition("-")
        family = "GLSL ES" if first.startswith("es") else "GLSL"
        low, high = (int(end.removeprefix("es")) for end in (first, last or first))
        said = " to ".join(f"{n // 100}.{n % 100:02d}" for n in ((low,) if low == high else (low, high)))
        parts.append(f"{family} {said}")
    return ", ".join(parts)


def read_table(path=TABLE):
    """{name: {kind: {(family, number)}}} from the table; the kinds without versions hold an empty set."""
    names = {}
    for row in Path(path).read_text(encoding="utf-8").splitlines():
        if not row or row.startswith("#"):
            continue
        name, *columns = row.split("\t")
        names[name] = {kind: unpacked(versions) for kind, _, versions in (column.partition(":") for column in columns)}
    return names


def where(kinds):
    """What a name is and in which versions, in words, for a finding."""
    return "; ".join(f"{said} in {spans(kinds[kind])}" if kinds[kind] else said for kind, said in KINDS if kind in kinds)


def table(glslang, scanner, hlsl=None):
    """The table's text."""
    version = run(glslang, ["--version"], ".").splitlines()[0].strip()
    keywords, reserved = scanner_words(scanner)
    with tempfile.TemporaryDirectory(prefix="bfe-glsl-names-") as folder:
        scratch = Path(folder)
        symbols = built_ins(glslang, scratch)
        uses = word_uses(glslang, sorted(set(keywords) | set(reserved)), scratch)
    rows = {}
    for word in set(keywords) | set(reserved):
        rows[word] = dict(uses.get(word) or {"extension": set()})
    for name, kinds in symbols.items():
        rows.setdefault(name, {}).update(kinds)
    for name in (intrinsics(hlsl) if hlsl else ()):
        rows.setdefault(name, {"hlsl": set()})
    head = [
        "# Names GLSL keeps for itself in some version: keywords, reserved words, built-in functions and",
        "# variables (extensions' included) of GLSL 1.10 to 4.60 and GLSL ES 1.00 to 3.20, and the HLSL",
        "# intrinsics. tools/shader_lint.py refuses a shader that declares one of them.",
        f"# Written by tools/glsl_names.py from the reference compiler's tables ({version}). Do not edit.",
        "# name, then a column for each thing it is (kind:versions): keyword, reserved (a reserved word),",
        "# later (taken with a warning that a later version keeps it), function and variable (built in;",
        "# the compiler's table for a version also carries what an extension or a later version adds),",
        "# extension (a keyword of an extension), hlsl (an HLSL intrinsic). 130-460 is GLSL 1.30 to 4.60,",
        "# es300 is GLSL ES 3.00.",
    ]
    body = []
    for name in sorted(rows):
        columns = [f"{kind}:{packed(rows[name][kind])}" for kind, _ in KINDS if kind in rows[name]]
        body.append("\t".join([name, *columns]))
    return "\n".join(head + body) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description="Write tools/glsl-names.txt from the reference compiler's tables.")
    parser.add_argument("--glslang", required=True, help="glslangValidator")
    parser.add_argument("--scanner", required=True, help="glslang's MachineIndependent/Scan.cpp")
    parser.add_argument("--intrinsics", help="glslang's HLSL/hlslParseables.cpp")
    parser.add_argument("--check", action="store_true", help="compare with the file instead of writing it")
    args = parser.parse_args(argv)
    text = table(args.glslang, args.scanner, args.intrinsics)
    if args.check:
        if TABLE.read_text(encoding="utf-8") != text:
            print(f"{TABLE} differs from what this compiler's tables give", file=sys.stderr)
            return 1
        return 0
    TABLE.write_text(text, encoding="utf-8", newline="\n")
    print(f"{TABLE}: {len(read_table())} names")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
