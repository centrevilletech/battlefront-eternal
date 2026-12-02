"""tools/shader_lint.py reads a shader's preprocessor lines the way the strictest compiler does.

Software OpenGL evaluates `#if` like C (a name that is not a macro is 0, and the right side of `&&`
is not looked at when the left decides). GLSL ES 3.00 makes an undefined name in `#if` an error
wherever it stands, and the compilers of several Windows drivers follow it: every Battlefront II
battle stopped there at its first shader with "incorrect expression in preprocessor directive".
"""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import shader_lint  # noqa: E402

HEAD = "#version 300 es\nprecision highp float;\n"


def found(body, head=HEAD):
    return [message for _, message in shader_lint.lint(head + body)]


class StrictPreprocessorTests(unittest.TestCase):
    def test_the_line_that_stopped_every_2005_battle(self):
        body = "#if !(defined(USE_SHADOWMAP) && NUM_DIR_LIGHT_SHADOWS > 0)\nfloat a;\n#endif\n"
        self.assertEqual(len(found(body)), 1)
        self.assertIn("NUM_DIR_LIGHT_SHADOWS is not defined", found(body)[0])
        self.assertEqual(shader_lint.lint(HEAD + body)[0][0], 3)
        # Said first, as the two 2005 shaders now do, it is a number everywhere.
        said = "#ifndef NUM_DIR_LIGHT_SHADOWS\n#define NUM_DIR_LIGHT_SHADOWS 0\n#endif\n"
        self.assertEqual(found(said + body), [])
        self.assertEqual(found("#define USE_SHADOWMAP\n#define NUM_DIR_LIGHT_SHADOWS 2\n" + body), [])

    def test_names_are_checked_on_both_sides_and_in_every_elif(self):
        self.assertTrue(found("#if 0 && MISSING\n#endif\n"))
        self.assertTrue(found("#if 1 || MISSING > 2\n#endif\n"))
        self.assertTrue(found("#if 1\n#elif MISSING\n#endif\n"))
        self.assertEqual(found("#if defined(MISSING) || defined MISSING || !defined( MISSING )\n#endif\n"), [])

    def test_text_that_is_not_compiled_is_not_evaluated(self):
        self.assertEqual(found("#ifdef TERRAIN_LAYERS\n#if TERRAIN_LAYERS > 1\n#elif OTHER\n#endif\n#endif\n"), [])
        self.assertEqual(found("#if 0\n#if MISSING\n#endif\n#weird\n#else\nfloat a;\n#endif\n"), [])

    def test_an_expression_is_whole_numbers_and_operators(self):
        self.assertEqual(found("#define A 3\n#define B (A - 1)\n#if 0 < B - 1 && A % 2 == 1 && (A << 2) >= 0x0C\n#endif\n"), [])
        self.assertEqual(found("#define DEPTH_PACKING 3201\n#if DEPTH_PACKING == 3200\n#elif DEPTH_PACKING == 3201\n#endif\n"), [])
        for body, word in (("#define BUMP\n#if BUMP\n#endif\n", "defined empty"),
                           ("#if 1.0 > 0\n#endif\n", "unexpected"),
                           ("#if\n#endif\n", "no expression"),
                           ("#if (1\n#endif\n", "bracket"),
                           ("#if 1 2\n#endif\n", "after the expression"),
                           ("#if 4 / 0\n#endif\n", "division"),
                           ("#if defined\n#endif\n", "without a name"),
                           ("#define F(x) x\n#if F(1)\n#endif\n", "takes arguments"),
                           ("#define A A\n#if A\n#endif\n", "by itself")):
            self.assertTrue(found(body) and word in found(body)[0], (body, found(body)))

    def test_directives_and_their_places(self):
        for body, word in (("#include \"a\"\n", "not a GLSL ES 3.00 directive"),
                           ("float a;\n#extension GL_OES_x : enable\n", "after code"),
                           ("#extension GL_OES_x\n", "#extension"),
                           ("#if 1\n", "never closed"),
                           ("#endif\n", "without an #if"),
                           ("#if 1\n#else\n#else\n#endif\n", "after #else"),
                           ("#if 1\n#endif NOW\n", "after #endif"),
                           ("#ifdef A B\n#endif\n", "takes one name"),
                           ("#define GL_FOO 1\n", "reserved"),
                           ("#define JOIN(a, b) a ## b\n", "operator"),
                           ("#define A 1\n#define A 2\n", "again"),
                           ("#version 300 es\n", "after line 1"),
                           ("#line one\n", "#line"),
                           ("#error stop\n", "#error")):
            self.assertTrue(found(body) and word in found(body)[0], (body, found(body)))
        self.assertEqual(found("#define A 1\n#define A 1\n#undef A\n#define A 2\n#pragma optimize(on)\n#line 7\n#\n"), [])
        self.assertEqual(found("// #if MISSING\n/* #if MISSING\n#endif */\n#if 1 // MISSING\n#endif /* done */\n"), [])

    def test_the_first_line_the_characters_and_the_desktop_form(self):
        self.assertTrue(found("", head="\n#version 300 es\n"))
        self.assertTrue(found("", head="#version 100\n"))
        self.assertIn("outside ASCII", found("// café\n")[0])
        continued = "#define A 1 + \\\n 2\n#if A == 3\n#endif\n"
        self.assertEqual(found(continued), [])
        self.assertIn("line continuation", found(continued, head="#version 330 core\n")[0])
        self.assertEqual(found("#extension GL_ARB_shading_language_packing : enable\nfloat a;\n", head="#version 330 core\n"), [])


class DumpTests(unittest.TestCase):
    def test_a_dump_is_read_once_per_distinct_text(self):
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            for folder in ("es300", "gl330"):
                (Path(tmp) / folder).mkdir()
            good = HEAD + "void main() {}\n"
            bad = HEAD + "#if MISSING\n#endif\nvoid main() {}\n"
            (Path(tmp) / "es300/a.vert").write_text(good)
            (Path(tmp) / "es300/b.vert").write_text(good)
            (Path(tmp) / "es300/a.frag").write_text(bad)
            (Path(tmp) / "gl330/a.frag").write_text(bad)
            stages, texts, findings = shader_lint.lint_dump(tmp)
            self.assertEqual((stages, texts, len(findings)), (4, 2, 1))
            path, line, message, count = findings[0]
            self.assertEqual((path.name, line, count), ("a.frag", 3, 2))


if __name__ == "__main__":
    unittest.main()
