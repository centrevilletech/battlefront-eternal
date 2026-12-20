// One palette per draw, shared by both generations of painted terrain.
// layer1Map is unused by painted layers and carries the overview for gaps.
uniform sampler2D layer1Map;
uniform vec4 terrainOverview;
in vec4 vWeights0;
in vec4 vWeights1;
uniform sampler2D layerMap0;
uniform vec4 layerUV0;
#if TERRAIN_LAYERS > 1
uniform sampler2D layerMap1;
uniform vec4 layerUV1;
#endif
#if TERRAIN_LAYERS > 2
uniform sampler2D layerMap2;
uniform vec4 layerUV2;
#endif
#if TERRAIN_LAYERS > 3
uniform sampler2D layerMap3;
uniform vec4 layerUV3;
#endif
#if TERRAIN_LAYERS > 4
uniform sampler2D layerMap4;
uniform vec4 layerUV4;
#endif
#if TERRAIN_LAYERS > 5
uniform sampler2D layerMap5;
uniform vec4 layerUV5;
#endif
#if TERRAIN_LAYERS > 6
uniform sampler2D layerMap6;
uniform vec4 layerUV6;
#endif
#if TERRAIN_LAYERS > 7
uniform sampler2D layerMap7;
uniform vec4 layerUV7;
#endif

// XY select the two world components, ZW rotate and scale the result.
vec2 terrainUV(vec3 p, vec4 tile) {
  vec2 uv = vec2(p[int(tile.x)], p[int(tile.y)]);
  return uv * tile.z + vec2(-uv.y, uv.x) * tile.w;
}

vec4 terrainSample(sampler2D layer, vec4 tile, vec3 p, vec3 dx, vec3 dy) {
  return textureGrad(layer, terrainUV(p, tile), terrainUV(dx, tile), terrainUV(dy, tile));
}

vec4 paintedGround(vec3 p, float soften) {
  // Take derivatives before branching on the interpolated weights.
  vec3 dx = dFdx(p);
  vec3 dy = dFdy(p);
  float total = dot(vWeights0 + vWeights1, vec4(1.0));
  if (total < 0.004) {
    if (terrainOverview.z > 0.0) {
      vec2 uv = (p.xz - terrainOverview.xy) * terrainOverview.zw;
      return textureGrad(layer1Map, uv, dx.xz * terrainOverview.zw, dy.xz * terrainOverview.zw);
    }
    return terrainSample(layerMap0, layerUV0, p, dx * soften, dy * soften);
  }
  dx *= soften;
  dy *= soften;
  vec4 sum = vec4(0.0);
  if (vWeights0.x > 0.002) sum += vWeights0.x * terrainSample(layerMap0, layerUV0, p, dx, dy);
#if TERRAIN_LAYERS > 1
  if (vWeights0.y > 0.002) sum += vWeights0.y * terrainSample(layerMap1, layerUV1, p, dx, dy);
#endif
#if TERRAIN_LAYERS > 2
  if (vWeights0.z > 0.002) sum += vWeights0.z * terrainSample(layerMap2, layerUV2, p, dx, dy);
#endif
#if TERRAIN_LAYERS > 3
  if (vWeights0.w > 0.002) sum += vWeights0.w * terrainSample(layerMap3, layerUV3, p, dx, dy);
#endif
#if TERRAIN_LAYERS > 4
  if (vWeights1.x > 0.002) sum += vWeights1.x * terrainSample(layerMap4, layerUV4, p, dx, dy);
#endif
#if TERRAIN_LAYERS > 5
  if (vWeights1.y > 0.002) sum += vWeights1.y * terrainSample(layerMap5, layerUV5, p, dx, dy);
#endif
#if TERRAIN_LAYERS > 6
  if (vWeights1.z > 0.002) sum += vWeights1.z * terrainSample(layerMap6, layerUV6, p, dx, dy);
#endif
#if TERRAIN_LAYERS > 7
  if (vWeights1.w > 0.002) sum += vWeights1.w * terrainSample(layerMap7, layerUV7, p, dx, dy);
#endif
  return sum / total;
}
