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


class TakenNameTests(unittest.TestCase):
    """A name that is free in GLSL ES 3.00 and taken in another version of GLSL.

    A desktop driver reads GLSL ES text with the compiler of its desktop GLSL, which keeps the
    desktop language's names: a battle stopped at "'noise3' : built-in redefinition is not allowed"
    on one vendor's Windows driver, and compiled everywhere else."""

    FLAME = ("uniform highp sampler3D noiseField;\n"
             "float noise3(vec3 p) { return texture(noiseField, p / 32.0).r; }\n"
             "out vec4 c;\n"
             "void main() { c = vec4(noise3(vec3(1.0))); }\n")

    def test_the_function_name_that_stopped_a_battle(self):
        said = found(self.FLAME)
        self.assertEqual(len(said), 1, said)
        self.assertIn("function noise3", said[0])
        self.assertIn("a built-in function in GLSL 1.10 to 4.60", said[0])
        self.assertEqual(shader_lint.lint(HEAD + self.FLAME)[0][0], 4)
        # In the desktop form of the same stage too, and never under a name of ours.
        self.assertEqual(len(found(self.FLAME, head="#version 330 core\n")), 1)
        self.assertEqual(found(self.FLAME.replace("noise3", "bfeNoise3")), [])

    def test_every_kind_of_name_we_declare_is_checked(self):
        for body, word in (("#define texture2D texture\n", "macro texture2D: the name is a built-in function"),
                           ("#define varying in\n", "macro varying: the name is a keyword in GLSL 1.10 to 4.60"),
                           ("#define gl_FragColor pc_fragColor\n", "macro gl_FragColor: names that begin with gl_"),
                           ("#define pick(a, buffer) a\n", "macro parameter buffer"),
                           ("float average(vec3 v) { return v.x; }\n", "function average"),
                           ("float max3(vec3 v);\n", "function max3: the name is a built-in function in GLSL 4.30 to 4.60"),
                           ("void f() { float distance = 1.0; }\n", "variable distance"),
                           ("void f(vec2 p, float length) {}\n", "variable length"),
                           ("void f() { float a = max(1.0, 2.0), step = 2.0; }\n", "variable step"),
                           ("uniform float buffer;\n", "variable buffer: the name is a keyword in GLSL 4.30 to 4.60, GLSL ES 3.10 to 3.20"),
                           ("in vec3 precise;\n", "variable precise"),
                           ("uniform float lit;\n", "variable lit: the name is an HLSL intrinsic"),
                           ("struct Light { vec3 colour; float distance; };\n", "variable distance"),
                           ("struct buffer { float a; };\n", "structure buffer"),
                           ("uniform buffer { float a; };\n", "interface block buffer"),
                           ("struct A { float a; } buffer;\n", "variable buffer"),
                           ("float[2] buffer;\n", "variable buffer"),
                           ("float gl_Mine;\n", "variable gl_Mine: names that begin with gl_"),
                           ("float a__b;\n", "two underscores")):
            said = found(body)
            self.assertTrue(len(said) == 1 and word in said[0], (body, said))
        # A reserved word of GLSL ES 3.00 itself, wherever it stands; said once.
        for body in ("float sample;\n", "void f() { float a = input; }\n", "varying vec2 uv;\n"):
            self.assertEqual(len(found(body)), 1, (body, found(body)))
        # `sample` is free in desktop GLSL 3.30 and a keyword from 4.00 on.
        self.assertIn("a keyword in GLSL 4.00 to 4.60", found("float sample;\n", head="#version 330 core\n")[0])

    def test_the_languages_own_names_used_as_such_are_no_findings(self):
        body = ("precision highp sampler2DShadow;\n"
                "layout(std140) uniform Frame { mat4 projectionMatrix; vec3 sunColor; float fade; };\n"
                "struct Wave { vec2 direction; float steepness, reach; };\n"
                "uniform sampler2D map;\nuniform Wave waves[4];\n"
                "flat in int vRow;\nin vec2 vUv;\nin float vDepth;\n"
                "layout(location = 0) out highp vec4 pc_fragColor;\n"
                "#define bfeSaturate( a ) clamp( a, 0.0, 1.0 )\n"
                "float bfeNoise3( const in vec3 p ) { return fract( sin( dot( p, vec3( 12.9898, 78.233, 37.719 ) ) ) * 43758.5453 ); }\n"
                "vec3 shade( const in vec3 colour, in float amount, out float kept ) {\n"
                "  kept = step( 0.5, amount );\n"
                "  return mix( colour, sunColor, bfeSaturate( amount ) );\n"
                "}\n"
                "void main() {\n"
                "  vec4 texel = texture( map, vUv );\n"
                "  float kept, reach = 0.0;\n"
                "  for ( int i = 0; i < 4; i ++ ) { reach += waves[ i ].reach * length( waves[ i ].direction ); }\n"
                "  if ( texel.a < 0.5 ) { discard; } else if ( vRow > 2 ) { reach = distance( vUv, vec2( 0.5 ) ); }\n"
                "  float[2] pair = float[2]( 1.0, 2.0 );\n"
                "  pc_fragColor = vec4( shade( texel.rgb, reach * pair[ 0 ] + bfeNoise3( vec3( vUv, vDepth ) ), kept ), texel.a * fade );\n"
                "  gl_FragDepth = min( vDepth, 1.0 );\n"
                "}\n")
        self.assertEqual(found(body), [])
        self.assertEqual(found(body, head="#version 330 core\n"), [])

    def test_the_table_is_the_reference_compilers(self):
        names = shader_lint.taken_names()
        self.assertGreater(len(names), 1200)
        import glsl_names
        self.assertIn(("GLSL", 110), names["noise3"]["function"])
        self.assertNotIn(("GLSL ES", 300), names["noise3"]["function"])
        self.assertIn(("GLSL", 400), names["sample"]["keyword"])
        self.assertIn(("GLSL ES", 300), names["sample"]["reserved"])
        self.assertIn(("GLSL ES", 300), names["input"]["reserved"])
        self.assertIn(("GLSL ES", 300), names["texture"]["function"])
        self.assertIn("hlsl", names["lerp"])
        # The columns read back as they were written.
        versions = {("GLSL", 130), ("GLSL", 140), ("GLSL", 460), ("GLSL ES", 100), ("GLSL ES", 310), ("GLSL ES", 320)}
        self.assertEqual(glsl_names.packed(versions), "130-140,460,es100,es310-es320")
        self.assertEqual(glsl_names.unpacked(glsl_names.packed(versions)), versions)
        self.assertEqual(glsl_names.spans(versions), "GLSL 1.30 to 1.40, GLSL 4.60, GLSL ES 1.00, GLSL ES 3.10 to 3.20")

    def test_the_reference_compiler_reads_glsl_es_text_as_a_desktop_driver_may(self):
        text = HEAD + self.FLAME
        self.assertEqual([reading for reading, _ in shader_lint.readings(text)], ["as written", "read as desktop GLSL"])
        self.assertTrue(shader_lint.readings(text)[1][1].startswith("#version 460 core\nprecision highp float;\n"))
        self.assertEqual(len(shader_lint.readings("#version 330 core\nvoid main() {}\n")), 1)
        import shutil
        import tempfile
        glslang = shutil.which("glslangValidator")
        if glslang is None:
            self.skipTest("glslangValidator is not installed")
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "flame.frag").write_text(text)
            (Path(tmp) / "fixed.frag").write_text(text.replace("noise3", "bfeNoise3"))
            texts, complaints = shader_lint.validate_dump(tmp, glslang)
            self.assertEqual(texts, 2)
            # GLSL ES 3.00 has no noise3 and takes the stage; read as desktop GLSL it is refused.
            self.assertEqual([(path.name, count) for path, _, count in complaints], [("flame.frag", 1)])
            self.assertIn("read as desktop GLSL", complaints[0][1])
            self.assertIn("noise3", complaints[0][1])
            # Stages the compiler reads many a run give what each gets alone, passing or not.
            for number in range(5):
                (Path(tmp) / f"fixed{number}.frag").write_text(text.replace("noise3", "bfeNoise3") + f"// {number}\n")
            alone = shader_lint.validate_dump(tmp, glslang, batch=1)
            self.assertEqual(shader_lint.validate_dump(tmp, glslang, batch=3), alone)
            self.assertEqual(shader_lint.validate_dump(tmp, glslang, batch=64), alone)
            self.assertEqual(alone[0], 7)
            self.assertEqual([path.name for path, _, _ in alone[1]], ["flame.frag"])


class SquareTests(unittest.TestCase):
    """pow of a negative number is undefined: a ripple's `exp(-pow((r - .72) * 20.0, 2.0))` is NaN inside
    the ring on a driver that computes pow by a logarithm, and one NaN pixel becomes a black square that
    stays once bloom and the temporal filter have had it."""

    def test_a_square_written_with_pow_is_a_finding(self):
        body = ("in float r;\nout vec4 c;\n"
                "void main() {\n"
                "  float a = exp(-pow((r - .72) * 20.0, 2.0));\n"
                "  c = vec4(a, pow(max(r, 0.0), 2.), pow(r,\n   2), 1.0);\n"
                "}\n")
        said = shader_lint.lint(HEAD + body)
        self.assertEqual([line for line, _ in said], [6, 7, 7], said)
        self.assertIn("pow((r - .72) * 20.0, 2.0)", said[0][1])
        self.assertIn("write the square as x * x", said[0][1])

    def test_other_powers_and_other_names_are_none(self):
        body = ("in float r;\nout vec4 c;\n"
                "highp float bfeSquare( highp float a ) { return a * a; }\n"
                "float mypow(float a, float b) { return a * b; }\n"
                "void main() {\n"
                "  // pow(r, 2.0) in a comment\n"
                "  float a = exp(-bfeSquare((r - .72) * 20.0)) + mypow(r, 2.0);\n"
                "  c = vec4(a, pow(max(r, 0.0), 2.2), pow(r, 12.0), pow(pow(r, 3.0), 0.5));\n"
                "}\n")
        self.assertEqual(found(body), [])


class SamplerTests(unittest.TestCase):
    """OpenGL 3.3 and OpenGL ES 3.0 promise one stage 16 texture units. A driver may give every declared
    sampler a unit before it drops the ones nothing reads: the painted ground declared 18 (its layers,
    the shadow maps it reads and four of the library's it never did) and read 12."""

    LAYERS = "".join(f"uniform sampler2D layerMap{n};\n" for n in range(8))
    MAIN = "out vec4 c;\nvoid main() { c = vec4(1.0); }\n"

    def test_the_seventeenth_declared_sampler_is_a_finding(self):
        sixteen = (self.LAYERS + "uniform highp sampler2DShadow cascadeMaps[ 4 ];\n"
                   "uniform highp sampler2DShadow unitMaps[2];\nuniform sampler2D farMap;\nuniform sampler2D detailMap;\n")
        self.assertEqual(found(sixteen + self.MAIN), [])
        said = shader_lint.lint(HEAD + sixteen + "uniform sampler2D map;\nuniform sampler2D layer1Map;\n" + self.MAIN)
        # Said once, where the count passes the promise, with the sampler that passed it.
        self.assertEqual([line for line, _ in said], [15], said)
        self.assertIn("sampler map brings this stage's declared samplers to 17", said[0][1])
        # An array passes it by all of its elements at once.
        said = found(self.LAYERS + self.LAYERS.replace("layerMap", "other") + "uniform sampler2D directionalShadowMap[ 4 ];\n"
                     + self.MAIN)
        self.assertEqual(len(said), 1)
        self.assertIn("sampler directionalShadowMap brings this stage's declared samplers to 20", said[0])

    def test_only_what_the_stage_compiles_is_counted(self):
        # The library's unused shadow maps, sized by a name, and a block the stage leaves out.
        body = ("#define NUM_DIR_LIGHT_SHADOWS 4\n" + self.LAYERS
                + "uniform sampler2D directionalShadowMap[ NUM_DIR_LIGHT_SHADOWS ];\n"
                "uniform highp sampler2DShadow cascadeMaps[NUM_DIR_LIGHT_SHADOWS];\n"
                "#ifdef PAINTED\nuniform sampler2D map;\nuniform sampler2D layer1Map;\n#endif\n"
                "#if 0 > 0\nuniform sampler2D spotLightMap[ 0 ];\nuniform sampler2D pointShadowMap[ 9 ];\n#endif\n")
        self.assertEqual(found(body + self.MAIN), [])
        said = found("#define PAINTED\n" + body + self.MAIN)
        self.assertEqual(len(said), 1)
        self.assertIn("sampler map brings this stage's declared samplers to 17", said[0])
        # A sampler passed to a function and a uniform that is no sampler declare none.
        self.assertEqual(found(body + "uniform vec4 mapScale[ 9 ];\nfloat tap(highp sampler2DShadow depthMap) { return 1.0; }\n"
                               + self.MAIN), [])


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
