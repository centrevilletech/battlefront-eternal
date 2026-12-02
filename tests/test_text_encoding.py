"""Every read and write of text in the tools names its encoding.

Windows reads and writes text in its ANSI code page unless told otherwise (cp1252 in Western Europe), so a
file the tools wrote as UTF-8 read back differently, and one with a name or a word in other than English
letters (a user folder like "José O'Brien", a localized copy's text) read back wrong or not at all. The
client starts the tools in UTF-8 mode (PYTHONUTF8, prepare.rs tool_env); the tools name the encoding too, so
they read the same when run any other way."""
import ast
from pathlib import Path
import unittest

TOOLS = Path(__file__).resolve().parents[1] / "tools"
TEXT_METHODS = {"read_text", "write_text"}
RUNNERS = {"run", "check_output", "Popen", "check_call", "call"}


def keyword(call, name):
    return next((k.value for k in call.keywords if k.arg == name), None)


def text_mode(call):
    """The mode of an open() call when it is a literal (an absent mode is text)."""
    mode = keyword(call, "mode")
    if mode is None:
        index = 1 if isinstance(call.func, ast.Name) else 0
        mode = call.args[index] if len(call.args) > index else None
    if mode is None:
        return True
    # A literal, or a choice between literals ("a+b" if create else "r+b"): binary when every one is.
    literals = [n.value for n in ast.walk(mode) if isinstance(n, ast.Constant) and isinstance(n.value, str)]
    return not (literals and all("b" in literal for literal in literals))


def unnamed(source):
    """The lines of source with a text read or write, a text-mode open or a text-mode child process that
    names no encoding."""
    found = []
    for node in ast.walk(ast.parse(source)):
        if not isinstance(node, ast.Call) or any(k.arg == "encoding" for k in node.keywords):
            continue
        func = node.func
        name = func.attr if isinstance(func, ast.Attribute) else func.id if isinstance(func, ast.Name) else None
        if isinstance(func, ast.Attribute) and name in TEXT_METHODS:
            found.append(node.lineno)
        elif name == "open" and not (isinstance(func, ast.Attribute) and isinstance(func.value, ast.Name)
                                     and func.value.id in ("os", "mmap", "tarfile", "zipfile", "gzip", "lzma",
                                                           "Image", "sf", "soundfile", "wave", "webbrowser")):
            if text_mode(node):
                found.append(node.lineno)
        elif name in RUNNERS and isinstance(func, ast.Attribute) and getattr(func.value, "id", None) == "subprocess":
            text = keyword(node, "text") or keyword(node, "universal_newlines")
            if isinstance(text, ast.Constant) and text.value is True:
                found.append(node.lineno)
    return sorted(found)


class TextEncodingTests(unittest.TestCase):
    def test_the_check_finds_what_it_is_for(self):
        self.assertEqual(unnamed("p.read_text()\np.write_text(t)\nopen(p)\nopen(p, 'w')\np.open()\n"
                                 "subprocess.run(c, text=True)\n"), [1, 2, 3, 4, 5, 6])
        self.assertEqual(unnamed("p.read_text(encoding='utf-8')\nopen(p, 'rb')\np.open('wb')\nos.open(p, 0)\n"
                                 "subprocess.run(c, capture_output=True)\n"
                                 "subprocess.run(c, text=True, encoding='utf-8', errors='replace')\n"), [])

    def test_every_tool_names_the_encoding_of_its_text(self):
        missing = {}
        for path in sorted(TOOLS.glob("*.py")):
            lines = unnamed(path.read_text(encoding="utf-8"))
            if lines:
                missing[path.name] = lines
        self.assertEqual(missing, {})


if __name__ == "__main__":
    unittest.main()
