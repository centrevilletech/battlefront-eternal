precision highp float;
precision highp int;
precision highp sampler2D;
precision highp samplerCube;

layout(location = 0) out highp vec4 pc_fragColor;
uniform sampler2D map;
uniform samplerCube skyProbe;
in vec2 vUv;
in vec3 vLight;
in float vFade;
in float vHaze;
in vec3 vDirection;

void main() {
  vec4 texel = texture(map, vUv);
  #ifdef ALPHA_TEST
    if (texel.a < 0.5) discard;
  #endif
  float alpha = vFade;
  #ifdef BLENDED
    alpha *= texel.a;
  #endif
  if (alpha <= 0.0) discard;
  vec3 color = texel.rgb * vLight;
  if (vHaze > 0.0) color = mix(color, texture(skyProbe, normalize(vDirection), 2.0).rgb, vHaze);
  #ifdef ADDITIVE
    // Additive traffic uses ONE, ONE and applies only the flight fade.
    pc_fragColor = vec4(color * alpha, 1.0);
  #else
    pc_fragColor = vec4(color, alpha);
  #endif
}
