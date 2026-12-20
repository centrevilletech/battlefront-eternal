layout(location = 0) out highp vec4 pc_fragColor;
uniform sampler2D map;
uniform sampler2D detailMap;
in vec3 vDetail;
in vec2 vUv;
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
  #ifdef BLENDED
    pc_fragColor = sky;
  #else
    pc_fragColor = vec4(sky.rgb, 1.0);
  #endif
}
