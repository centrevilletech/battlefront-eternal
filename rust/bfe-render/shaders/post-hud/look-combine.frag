
uniform sampler2D map;
uniform sampler2D blurred;
uniform sampler2D bloom;
uniform sampler3D table;
uniform float blend;
uniform float speedBlur;
uniform float speedTurn;
uniform float bloomMode;
uniform float bloomBlend;
uniform vec3 bloomScale;
uniform float exposure;
in vec2 vUv;
// The look's combine: the scene (with the map's soft focus and the vehicle
// speed blur where they are on, as the composite draws them), decoded as the
// look reads it, its bloom mixed in (blended toward it, or added in the
// thresholded mode), the exposure, then the grading table, indexed by the
// colour's log encoding. Written sRGB-encoded, as the look's 8-bit image.
void main() {
  vec3 sharp = texelFetch(map, ivec2(gl_FragCoord.xy), 0).rgb;
  vec3 color = sharp;
  if (blend > 0.0) color = mix(color, textureLod(blurred, vUv, 0.0).rgb, blend);
  if (speedBlur > 0.0001) {
    vec2 radial = vUv - vec2(0.5);
    float iris = smoothstep(0.16, 0.62, length(radial));
    vec2 streak = (radial + vec2(speedTurn * 0.12, 0.0)) * speedBlur * iris;
    vec3 trail = sharp;
    for (int i = 1; i < 6; i++) {
      vec2 uv = clamp(vUv - streak * (float(i) / 5.0), vec2(0.001), vec2(0.999));
      trail += textureLod(map, uv, 0.0).rgb;
    }
    color = mix(color, trail / 6.0, iris * 0.85);
  }
  color = lookToLinear(min(color, vec3(2.0)));
  if (bloomMode > 0.5) {
    vec3 glow = lookTent9(bloom, vUv) * bloomScale;
    color = bloomMode > 1.5 ? color + glow : mix(color, glow, bloomBlend);
  }
  color *= exposure;
  vec3 coded = 0.244161 * (log(5.555556 * color + 0.047996) * 0.4342944819) + 0.386036;
  color = textureLod(table, coded * (31.0 / 32.0) + 1.0 / 64.0, 0.0).rgb;
  pc_fragColor = vec4(lookToSrgb(color), 1.0);
}
