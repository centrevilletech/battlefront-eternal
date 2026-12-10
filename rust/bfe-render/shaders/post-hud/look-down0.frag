
uniform sampler2D map;
uniform float threshold;
// The window's size in pixels: the look draws on a scene of that size. A
// scene drawn larger (supersampled) or smaller is read as one of that size.
uniform vec2 grid;
in vec2 vUv;
// The scene as the look reads it. The game draws at half its lighting into an
// 8-bit image, which the look doubles back before its sRGB decode; this scene
// is drawn at full lighting, so that is its colour up to 2. Outside the scene
// is black.
vec3 lookScene(ivec2 p, ivec2 size) {
  if (p.x < 0 || p.y < 0 || p.x >= size.x || p.y >= size.y) return vec3(0.0);
  return lookToLinear(min(texelFetch(map, p, 0).rgb, vec3(2.0)));
}
// A pixel of the window-sized scene when this one is another size: the scene
// read at that pixel's centre, as an image resolved to the window's size
// holds it (before the decode).
vec3 lookWindow(ivec2 p, ivec2 size) {
  if (p.x < 0 || p.y < 0 || p.x >= size.x || p.y >= size.y) return vec3(0.0);
  return lookToLinear(min(textureLod(map, (vec2(p) + 0.5) / vec2(size), 0.0).rgb, vec3(2.0)));
}
// The bloom's first level: thirteen linear reads of the linear scene around
// this texel's centre (four inner ones a texel away, nine two texels apart).
// Every read is a whole number of scene texels from the centre, so all share
// its fraction: the 6 x 6 scene texels they cover are decoded once each.
void main() {
  ivec2 own = textureSize(map, 0);
  ivec2 size = ivec2(grid + 0.5);
  bool same = size == own || size.x <= 0 || size.y <= 0;
  if (same) size = own;
  vec2 at = vUv * vec2(size) - 0.5;
  vec2 corner = floor(at);
  vec2 f = at - corner;
  ivec2 o = ivec2(corner) - 2;
  vec3 t[36];
  for (int y = 0; y < 6; y++) {
    for (int x = 0; x < 6; x++) {
      t[y * 6 + x] = same ? lookScene(o + ivec2(x, y), size) : lookWindow(o + ivec2(x, y), size);
    }
  }
  // The linear read k texels right and j up of the centre (k, j from -2 to 2).
  #define LOOK_READ(k, j) mix(mix(t[(j + 2) * 6 + k + 2], t[(j + 2) * 6 + k + 3], f.x), mix(t[(j + 3) * 6 + k + 2], t[(j + 3) * 6 + k + 3], f.x), f.y)
  vec3 inner = LOOK_READ(-1, -1) + LOOK_READ(1, -1) + LOOK_READ(-1, 1) + LOOK_READ(1, 1);
  vec3 a = LOOK_READ(-2, -2);
  vec3 b = LOOK_READ(0, -2);
  vec3 c = LOOK_READ(2, -2);
  vec3 d = LOOK_READ(2, 0);
  vec3 e = LOOK_READ(2, 2);
  vec3 g = LOOK_READ(0, 2);
  vec3 h = LOOK_READ(-2, 2);
  vec3 k = LOOK_READ(-2, 0);
  vec3 i = LOOK_READ(0, 0);
  vec3 color = inner * 0.125 + ((a + b + k + i) + (b + c + i + d) + (i + d + g + e) + (k + i + h + g)) * 0.03125;
  // The thresholded mode keeps only what is bright enough (no threshold: below 0).
  if (threshold >= 0.0 && dot(vec3(0.2126, 0.7152, 0.0722), color) < threshold) color = vec3(0.0);
  pc_fragColor = vec4(color, 1.0);
}
