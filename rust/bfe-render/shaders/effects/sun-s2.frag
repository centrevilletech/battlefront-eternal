#version 300 es
precision highp float;
layout(location = 0) out highp vec4 pc_fragColor;
// The sun a map's sky settings describe, added over the sky dome: a disc and
// a halo of three rings around it. Radii are in 120ths of the distance the
// sun stands at, as the settings give them: the tangent of the angle from
// the sun's direction, times 120.
uniform mat4 projectionMatrix;
uniform mat4 viewMatrix;
// Where the sun stands (unit), then the Enhanced look (0 or 1).
uniform vec4 sunAim;
// The disc's colour and its radius.
uniform vec4 sunDisc;
// Each ring's colour and alpha, inner to outer, and their radii.
uniform vec4 sunRing0;
uniform vec4 sunRing1;
uniform vec4 sunRing2;
uniform vec3 sunRadii;
// The glare: the flare-out size, the number of copies, the smallest copy's
// alpha (0 to 1) and the spikes' size.
uniform vec4 sunFlare;
// The spikes' colour and alpha.
uniform vec4 sunSpike;
in vec2 vUv;
const float TAU = 6.2831853;

// The sun's own picture at a radius: the halo, then the disc over it.
vec3 picture(float radius) {
  // The halo: nothing inside the inner ring, then one ring's colour blended
  // into the next. Classic blends in straight lines, as the game's fan of
  // triangles does; Enhanced eases each blend, so the rings do not show
  // where they join.
  vec4 halo = vec4(0.0);
  if (radius >= sunRadii.x && radius < sunRadii.z) {
    bool inner = radius < sunRadii.y;
    float along = inner ? (radius - sunRadii.x) / max(sunRadii.y - sunRadii.x, 0.0001) : (radius - sunRadii.y) / max(sunRadii.z - sunRadii.y, 0.0001);
    if (sunAim.w > 0.5) along = along * along * (3.0 - 2.0 * along);
    halo = inner ? mix(sunRing0, sunRing1, along) : mix(sunRing1, sunRing2, along);
  }
  // The disc: hard edged in Classic, with a soft limb in Enhanced.
  float disc = sunAim.w > 0.5 ? 1.0 - smoothstep(sunDisc.w * 0.86, sunDisc.w * 1.06, radius) : step(radius, sunDisc.w);
  return halo.rgb * halo.a + sunDisc.rgb * disc;
}

// How much of a triangle's centre colour a point takes: the centre's share
// where the point lies in one of the three triangles from the centre to two
// neighbouring tips (the tips are clear), 0 outside them.
float star(vec2 at, vec2 t0, vec2 t1, vec2 t2) {
  float most = 0.0;
  for (int i = 0; i < 3; i++) {
    vec2 a = i == 0 ? t0 : (i == 1 ? t1 : t2);
    vec2 b = i == 0 ? t1 : (i == 1 ? t2 : t0);
    float det = a.x * b.y - a.y * b.x;
    if (abs(det) < 1e-6) continue;
    float la = (at.x * b.y - at.y * b.x) / det;
    float lb = (a.x * at.y - a.y * at.x) / det;
    if (la >= 0.0 && lb >= 0.0 && la + lb <= 1.0) most = max(most, 1.0 - la - lb);
  }
  return most;
}

void main() {
  vec2 ndc = vUv * 2.0 - 1.0;
  mat3 toWorld = transpose(mat3(viewMatrix));
  vec3 eyeRay = vec3((ndc.x + projectionMatrix[2][0]) / projectionMatrix[0][0], (ndc.y + projectionMatrix[2][1]) / projectionMatrix[1][1], -1.0);
  vec3 ray = normalize(toWorld * eyeRay);
  vec3 aim = sunAim.xyz;
  float facing = dot(ray, aim);
  if (facing <= 0.0) discard;
  // Where the ray meets the plane facing the eye at the sun, in 120ths of the
  // distance the sun stands at, along the screen's right and up.
  vec3 right = normalize(toWorld[0] - aim * dot(toWorld[0], aim));
  vec3 up = cross(right, aim);
  vec3 onPlane = ray / facing - aim;
  vec2 at = 120.0 * vec2(dot(onPlane, right), dot(onPlane, up));
  float radius = length(at);
  bool enhanced = sunAim.w > 0.5;

  // While the sun is on the screen: its place there (the tangents of its
  // view direction) and how near the middle it is (1 at the middle).
  vec3 seen = mat3(viewMatrix) * aim;
  vec2 tangent = seen.xy / max(-seen.z, 1e-4);
  vec2 place = vec2(projectionMatrix[0][0], projectionMatrix[1][1]) * tangent;
  bool onScreen = seen.z < 0.0 && abs(place.x) < 1.0 && abs(place.y) < 1.0;
  float middle = max(1.0 - 0.5 * dot(place, place), 0.0);
  float spikeSize = sunFlare.w * max(sunDisc.r, max(sunDisc.g, sunDisc.b));
  // The spikes' reach: the longest tip at the middle of the screen.
  float spikeLong = 0.283 * 2.0 * spikeSize * 2.5;
  float reach = max(max(sunRadii.z, sunDisc.w * 1.1), onScreen ? max(sunFlare.x * 1.42, spikeLong) : 0.0);
  if (radius >= reach) discard;

  vec3 colour = picture(radius);
  if (onScreen) {
    // The glare: the game copies the screen round the sun (a square as wide
    // as the disc) and draws it again over the scene, each copy larger, out
    // to the flare-out size, and fainter by the cube of the share left. The
    // copies here show the sun's own picture; Classic keeps the square
    // copies, Enhanced draws them round and softer.
    float disc = sunDisc.w;
    int copies = int(sunFlare.y);
    if (disc > 0.0 && sunFlare.x > disc && copies > 0) {
      vec3 glare = vec3(0.0);
      for (int k = 0; k < 64; k++) {
        if (k >= copies) break;
        float share = 1.0 - float(k) / float(copies);
        float alpha = sunFlare.z * share * share * share;
        if (alpha * 255.0 < 3.0) break;
        float half_size = disc + float(k + 1) * (sunFlare.x - disc) / float(copies);
        float extent = enhanced ? radius : max(abs(at.x), abs(at.y));
        if (extent < half_size) glare += alpha * picture(radius * disc / half_size);
      }
      colour += enhanced ? glare * 0.6 : glare;
    }
    // The spikes: two soft triangles from the sun's centre in the spike
    // colour to clear tips, turned by where the sun is on the screen and
    // shorter and fainter towards the screen's edge: tips every third of a
    // turn, one triangle twice as tall as it is wide, the other two and a
    // half times as wide.
    if (spikeSize > 0.0 && sunSpike.a > 0.0) {
      float size = 0.283 * (1.0 + middle) * spikeSize;
      float turn = (tangent.y * 2.0 + tangent.x) * 0.5 * TAU;
      float other = TAU / 6.0 - turn;
      vec2 t[3];
      vec2 u[3];
      for (int i = 0; i < 3; i++) {
        float a = turn + float(i) * TAU / 3.0;
        float b = other + float(i) * TAU / 3.0;
        t[i] = vec2(cos(a), 2.0 * sin(a)) * size;
        u[i] = vec2(2.5 * cos(b), sin(b)) * size;
      }
      float bfeLit = star(at, t[0], t[1], t[2]) + star(at, u[0], u[1], u[2]);
      colour += sunSpike.rgb * sunSpike.a * middle * bfeLit * (enhanced ? 0.6 : 1.0);
    }
  }
  pc_fragColor = vec4(colour, 1.0);
}
