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
in vec2 vUv;
void main() {
  vec2 ndc = vUv * 2.0 - 1.0;
  vec3 eyeRay = vec3((ndc.x + projectionMatrix[2][0]) / projectionMatrix[0][0], (ndc.y + projectionMatrix[2][1]) / projectionMatrix[1][1], -1.0);
  vec3 ray = normalize(transpose(mat3(viewMatrix)) * eyeRay);
  float facing = dot(ray, sunAim.xyz);
  if (facing <= 0.0) discard;
  float radius = 120.0 * sqrt(max(1.0 - facing * facing, 0.0)) / facing;
  if (radius >= max(sunRadii.z, sunDisc.w * 1.1)) discard;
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
  pc_fragColor = vec4(halo.rgb * halo.a + sunDisc.rgb * disc, 1.0);
}
