
// A mod's look: the post effects of the Shader Patch settings a 2005 mod
// ships, drawn as that replacement renderer draws them (see NOTICE). Its sRGB
// transfer functions as it writes them, and its bloom's linear reads, with
// whatever lies outside an image transparent black.
vec3 lookToLinear(vec3 c) {
  return mix(pow(abs(c + 0.055) / 1.055, vec3(2.4)), c / 12.92, lessThan(c, vec3(0.04045)));
}
vec3 lookToSrgb(vec3 c) {
  return mix(1.055 * pow(abs(c), vec3(1.0 / 2.4)) - 0.055, c * 12.92, lessThan(c, vec3(0.0031308)));
}
// One linear read of a one-level image of `size` texels at `uv`. The reads
// clamp at the edge: an edge texel then stands in for the one beyond it, so
// the read is scaled by the share of it that falls inside, which is what a
// border of zero gives (exact up to one texel beyond each edge).
vec3 lookTap(sampler2D map, vec2 uv, vec2 size) {
  vec2 t = uv * size;
  vec2 inside = clamp(t + 0.5, 0.0, 1.0) * clamp(size - t + 0.5, 0.0, 1.0);
  return textureLod(map, uv, 0.0).rgb * (inside.x * inside.y);
}
// The bloom's upsampling filter: nine reads a texel of `map` apart, weighted
// as a tent.
vec3 lookTent9(sampler2D map, vec2 uv) {
  vec2 size = vec2(textureSize(map, 0));
  vec2 ts = 1.0 / size;
  vec3 c = lookTap(map, uv, size) * 0.25;
  c += lookTap(map, uv + vec2(-1.0, -1.0) * ts, size) * 0.0625;
  c += lookTap(map, uv + vec2(0.0, -1.0) * ts, size) * 0.125;
  c += lookTap(map, uv + vec2(1.0, -1.0) * ts, size) * 0.0625;
  c += lookTap(map, uv + vec2(1.0, 0.0) * ts, size) * 0.125;
  c += lookTap(map, uv + vec2(1.0, 1.0) * ts, size) * 0.0625;
  c += lookTap(map, uv + vec2(0.0, 1.0) * ts, size) * 0.125;
  c += lookTap(map, uv + vec2(-1.0, 1.0) * ts, size) * 0.0625;
  c += lookTap(map, uv + vec2(-1.0, 0.0) * ts, size) * 0.125;
  return c;
}
