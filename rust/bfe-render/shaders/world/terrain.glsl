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

// As in terrain.wgsl, neighbouring triangles share offsets along each edge.
// Move the lookup within the tile, keeping the original pixel footprint.
vec2 patchOffset(vec2 node) {
  vec3 p = fract(node.xyx * vec3(0.1031, 0.1030, 0.0973));
  p += dot(p, p.yzx + 33.33);
  return fract((p.xx + p.yz) * p.zy);
}

vec4 terrainSample(sampler2D layer, vec4 tile, vec3 p, vec3 dx, vec3 dy, float variation) {
  vec2 uv = terrainUV(p, tile);
  vec2 du = terrainUV(dx, tile);
  vec2 dv = terrainUV(dy, tile);
  if (variation <= 0.0) return textureGrad(layer, uv, du, dv);

  vec2 grid = vec2(uv.x - uv.y * 0.57735027, uv.y * 1.15470054);
  vec2 cell = floor(grid);
  vec2 f = fract(grid);
  float third = 1.0 - f.x - f.y;
  vec2 corner = third >= 0.0 ? vec2(0.0) : vec2(1.0);
  vec3 bary = vec3(third >= 0.0 ? f : 1.0 - f.yx, abs(third));
  vec3 weights = bary * bary * bary;
  weights /= dot(weights, vec3(1.0));
  vec4 a = textureGrad(layer, uv + patchOffset(cell + vec2(1.0, 0.0)), du, dv);
  vec4 b = textureGrad(layer, uv + patchOffset(cell + vec2(0.0, 1.0)), du, dv);
  vec4 c = textureGrad(layer, uv + patchOffset(cell + corner), du, dv);
  vec4 varied = a * weights.x + b * weights.y + c * weights.z;
  if (variation >= 1.0) return varied;
  return mix(textureGrad(layer, uv, du, dv), varied, variation);
}

vec4 paintedGround(vec3 p, float enhanced, float depth) {
  // Take derivatives before branching on the interpolated weights.
  vec3 dx = dFdx(p);
  vec3 dy = dFdy(p);
  float total = dot(vWeights0 + vWeights1, vec4(1.0));
  if (total < 0.004) {
    if (terrainOverview.z > 0.0) {
      vec2 uv = (p.xz - terrainOverview.xy) * terrainOverview.zw;
      return textureGrad(layer1Map, uv, dx.xz * terrainOverview.zw, dy.xz * terrainOverview.zw);
    }
    return terrainSample(layerMap0, layerUV0, p, dx, dy, 0.0);
  }
  // Keep Classic and nearby paint intact. Break up distant repeats without
  // widening the gradients, which forced the coarsest mips even at full scale.
  float variation = enhanced * smoothstep(60.0, 120.0, depth);
  vec4 sum = vec4(0.0);
  if (vWeights0.x > 0.002) sum += vWeights0.x * terrainSample(layerMap0, layerUV0, p, dx, dy, variation);
#if TERRAIN_LAYERS > 1
  if (vWeights0.y > 0.002) sum += vWeights0.y * terrainSample(layerMap1, layerUV1, p, dx, dy, variation);
#endif
#if TERRAIN_LAYERS > 2
  if (vWeights0.z > 0.002) sum += vWeights0.z * terrainSample(layerMap2, layerUV2, p, dx, dy, variation);
#endif
#if TERRAIN_LAYERS > 3
  if (vWeights0.w > 0.002) sum += vWeights0.w * terrainSample(layerMap3, layerUV3, p, dx, dy, variation);
#endif
#if TERRAIN_LAYERS > 4
  if (vWeights1.x > 0.002) sum += vWeights1.x * terrainSample(layerMap4, layerUV4, p, dx, dy, variation);
#endif
#if TERRAIN_LAYERS > 5
  if (vWeights1.y > 0.002) sum += vWeights1.y * terrainSample(layerMap5, layerUV5, p, dx, dy, variation);
#endif
#if TERRAIN_LAYERS > 6
  if (vWeights1.z > 0.002) sum += vWeights1.z * terrainSample(layerMap6, layerUV6, p, dx, dy, variation);
#endif
#if TERRAIN_LAYERS > 7
  if (vWeights1.w > 0.002) sum += vWeights1.w * terrainSample(layerMap7, layerUV7, p, dx, dy, variation);
#endif
  return sum / total;
}
