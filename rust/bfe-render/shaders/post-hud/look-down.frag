
uniform sampler2D map;
in vec2 vUv;
// A smaller bloom level: thirteen linear reads of the one above it (four
// inner ones a texel away, nine two texels apart), weighted as the look's
// downsampling filter.
void main() {
  vec2 size = vec2(textureSize(map, 0));
  vec2 ts = 1.0 / size;
  vec3 inner = lookTap(map, vUv + vec2(-1.0, -1.0) * ts, size) + lookTap(map, vUv + vec2(1.0, -1.0) * ts, size)
    + lookTap(map, vUv + vec2(-1.0, 1.0) * ts, size) + lookTap(map, vUv + vec2(1.0, 1.0) * ts, size);
  vec3 a = lookTap(map, vUv + vec2(-2.0, -2.0) * ts, size);
  vec3 b = lookTap(map, vUv + vec2(0.0, -2.0) * ts, size);
  vec3 c = lookTap(map, vUv + vec2(2.0, -2.0) * ts, size);
  vec3 d = lookTap(map, vUv + vec2(2.0, 0.0) * ts, size);
  vec3 e = lookTap(map, vUv + vec2(2.0, 2.0) * ts, size);
  vec3 g = lookTap(map, vUv + vec2(0.0, 2.0) * ts, size);
  vec3 h = lookTap(map, vUv + vec2(-2.0, 2.0) * ts, size);
  vec3 k = lookTap(map, vUv + vec2(-2.0, 0.0) * ts, size);
  vec3 i = lookTap(map, vUv, size);
  vec3 color = inner * 0.125 + ((a + b + k + i) + (b + c + i + d) + (i + d + g + e) + (k + i + h + g)) * 0.03125;
  pc_fragColor = vec4(color, 1.0);
}
