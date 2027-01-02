#version 300 es
precision highp float;
// A heat haze particle: a patch of hot air. It has no colour of its own; it
// adds how far the scene behind it bends, and how deep it lies, to the haze
// field the composite reads (haze_composite.frag).
uniform sampler2D map;
uniform sampler2D sceneDepth;
uniform vec2 cameraRange;
uniform vec2 hazeSettings; // the bend at full strength (metres at the particle), the softening
in vec2 vUv;
in vec4 vColor;
in float vDepth;
in float vSoftDistance;
in vec2 vCorner;
in vec3 vWorld;
in vec4 vHazeClip;
in vec2 vHazeScale;
out vec4 fragColor;

// Ripples a metre, and how fast they climb (metres a second).
const float HAZE_GRAIN = 2.3;
const float HAZE_CLIMB = 1.6;
// Nearer than this many metres the bend stops growing on the screen, so hot
// air close to the eye ripples no harder than hot air a craft's length away.
const float HAZE_NEAR = 12.0;

float hazeCorner(vec3 cell) {
    return fract(sin(dot(mod(cell, 256.0), vec3(127.1, 311.7, 74.7))) * 43758.5453);
}

// The slope of a smooth field of random values on the unit lattice, at `x`:
// the eight values round it blended with a quintic ease, differentiated.
vec3 hazeSlope(vec3 x) {
    vec3 cell = floor(x);
    vec3 w = x - cell;
    vec3 u = w * w * w * (w * (w * 6.0 - 15.0) + 10.0);
    vec3 du = 30.0 * w * w * (w * (w - 2.0) + 1.0);
    float a = hazeCorner(cell);
    float b = hazeCorner(cell + vec3(1.0, 0.0, 0.0));
    float c = hazeCorner(cell + vec3(0.0, 1.0, 0.0));
    float d = hazeCorner(cell + vec3(1.0, 1.0, 0.0));
    float e = hazeCorner(cell + vec3(0.0, 0.0, 1.0));
    float f = hazeCorner(cell + vec3(1.0, 0.0, 1.0));
    float g = hazeCorner(cell + vec3(0.0, 1.0, 1.0));
    float h = hazeCorner(cell + vec3(1.0, 1.0, 1.0));
    float kx = b - a;
    float ky = c - a;
    float kz = e - a;
    float kxy = a - b - c + d;
    float kyz = a - c - e + g;
    float kzx = a - b - e + f;
    float kxyz = b + c - a - d + e - f - g + h;
    return du * vec3(
        kx + kxy * u.y + kzx * u.z + kxyz * u.y * u.z,
        ky + kxy * u.x + kyz * u.z + kxyz * u.x * u.z,
        kz + kyz * u.y + kzx * u.x + kxyz * u.x * u.y);
}

void main() {
    float rim = dot(vCorner, vCorner);
    if (rim >= 1.0) {
        discard;
    }
    // Nothing of the scene in front of the particle bends, and it fades out
    // where it meets a hull or a deck.
    vec2 screen = vHazeClip.xy / max(vHazeClip.w, 1e-5) * 0.5 + 0.5;
    float depth = texture(sceneDepth, screen).x;
    float bfeDenom = max(cameraRange.y - depth * (cameraRange.y - cameraRange.x), 1e-5);
    float surface = cameraRange.x * cameraRange.y / bfeDenom;
    float shape = (1.0 - rim) * (1.0 - rim) * (0.6 + 0.4 * texture(map, vUv).a);
    float bfeSoft = vSoftDistance > 0.0 ? smoothstep(0.0, vSoftDistance, surface - vDepth) : step(0.0, surface - vDepth);
    float strength = vColor.a * shape * bfeSoft;
    if (strength < 0.002) {
        discard;
    }
    // The ripples belong to the air, not to the screen: they are read where
    // the particle is in the world, climb, and churn at a finer grain.
    vec3 at = vWorld * HAZE_GRAIN;
    float climb = time * HAZE_CLIMB * HAZE_GRAIN;
    vec3 slope = hazeSlope(at - vec3(0.0, climb, 0.0))
        + 0.35 * hazeSlope(at * 2.6 + vec3(time * 4.1, -climb * 3.4, time * 3.3));
    vec3 right = vec3(viewMatrix[0][0], viewMatrix[1][0], viewMatrix[2][0]);
    vec3 up = vec3(viewMatrix[0][1], viewMatrix[1][1], viewMatrix[2][1]);
    vec2 bend = vec2(dot(slope, right), dot(slope, up)) * (hazeSettings.x * 1.4 * min(1.0, vDepth / HAZE_NEAR)) * vHazeScale;
    fragColor = vec4(bend * strength, vDepth * strength, strength);
}
