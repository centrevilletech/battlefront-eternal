layout(location = 0) out highp vec4 pc_fragColor;
uniform sampler2D map;
uniform sampler2D detailMap;
// The dome's own light, which a map's lightning darkens between flashes.
uniform float sunScale;
in vec3 vDetail;
in vec2 vUv;
#ifdef TINT
in vec4 vTint;
#endif
void main() {
  vec4 sky = texture(map, vUv);
  vec2 detailDx = dFdx(vDetail.xy);
  vec2 detailDy = dFdy(vDetail.xy);
  if (vDetail.z > 0.0) {
    sky.rgb *= 2.0 * textureGrad(detailMap, vDetail.xy, detailDx, detailDy).rgb;
  }
  #ifdef ALPHA_TEST
    if (sky.a < 0.5) discard;
  #endif
  #ifdef TINT
    // The dome's own colour and alpha, which fade its layers out towards their edges.
    sky *= vTint;
  #endif
  sky.rgb *= sunScale;
  #ifdef BLENDED
    pc_fragColor = sky;
  #else
    pc_fragColor = vec4(sky.rgb, 1.0);
  #endif
}
