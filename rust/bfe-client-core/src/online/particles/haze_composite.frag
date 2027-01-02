#version 300 es
precision highp float;
// Heat haze over the scene: each pixel under hot air shows the scene drawn so
// far from a little way off, by the bend the haze particles added to the haze
// field (haze.frag). Nothing in front of the hot air bends or is drawn into it.
uniform sampler2D hazeField;  // the bends' sum (xy), the depths' sum, the strengths' sum
uniform sampler2D sceneColor; // the scene drawn so far
uniform sampler2D sceneDepth;
uniform vec2 cameraRange;
uniform vec2 hazeSettings; // the bend at full strength (metres at the particle), the softening
in vec2 vScreen;
out vec4 fragColor;

// The faint warmth of the air at full strength.
const vec3 HAZE_WARMTH = vec3(1.0, 0.965, 0.92);
// The furthest a pixel is taken from, as a share of the screen's height.
const float HAZE_MOST = 0.012;

float distanceAt(vec2 uv) {
    float depth = texture(sceneDepth, uv).x;
    return cameraRange.x * cameraRange.y / (cameraRange.y - depth * (cameraRange.y - cameraRange.x));
}

void main() {
    vec4 field = texture(hazeField, vScreen);
    if (field.a < 0.004) {
        discard;
    }
    // The hot air's own depth here, against the scene at its full sharpness:
    // the field is coarser than the scene, and a hull edge in front of the
    // air must stay still.
    float air = field.b / field.a;
    float slack = 0.05 + 0.01 * air;
    float open = smoothstep(air - slack, air, distanceAt(vScreen));
    // Many patches over one another bend as far as one strong one.
    float strength = (1.0 - exp(-1.6 * field.a)) * open;
    if (strength < 0.004) {
        discard;
    }
    vec2 bend = field.rg / field.a * strength;
    vec2 size = vec2(textureSize(sceneColor, 0));
    bend *= min(1.0, HAZE_MOST * size.y / max(length(bend * size), 1e-4));
    // What stands in front of the hot air is never drawn into it.
    float behind = smoothstep(air - slack, air, distanceAt(vScreen + bend));
    vec3 color = textureLod(sceneColor, vScreen + bend * behind, hazeSettings.y * strength).rgb;
    fragColor = vec4(color * mix(vec3(1.0), HAZE_WARMTH, strength), 1.0);
}
