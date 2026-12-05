// How many of the sun's shadow maps this program reads. A program built
// without shadows is given no count, so it is said here: a name that is not
// defined is an error in `#if` for a strict compiler, wherever it stands in
// the expression (after `&&` too), and several drivers' compilers are strict.
#ifndef NUM_DIR_LIGHT_SHADOWS
#define NUM_DIR_LIGHT_SHADOWS 0
#endif
layout(location = 0) out highp vec4 pc_fragColor;

uniform mat4 viewMatrix;
uniform vec3 cameraPosition;
uniform vec3 sunDirection;
uniform float bump;
uniform vec3 sunColor;
uniform float shadowStrength;
uniform vec3 ambient;
uniform float aaSamples;
uniform vec3 ambientTop;
uniform float terrainShade;
uniform vec3 ambientBottom;
uniform float farAaSamples;
uniform vec3 characterAmbient;
uniform vec3 fogColor;
uniform float cascadeFar;
uniform vec2 fade;
uniform vec2 resolution;
uniform vec2 fogRange;

uniform float sunScale;
uniform float brightness;
#ifdef DYNAMIC
uniform vec2 ambientPull;
uniform vec4 localLightPositions[4];
uniform vec3 localLightColors[4];
uniform float localLightCount;
#if !defined(NO_POINT) && !defined(FAR)
uniform vec4 zeroLights[ZERO_LIGHTS * 2];
uniform int zeroLightCount;
#endif
#endif

#ifdef USE_SHADOWMAP
#if NUM_DIR_LIGHT_SHADOWS > 0
uniform bool receiveShadow;
struct DirectionalLightShadow {
  float shadowIntensity;
  float shadowBias;
  float shadowNormalBias;
  float shadowRadius;
  vec2 shadowMapSize;
};
uniform DirectionalLightShadow directionalLightShadows[NUM_DIR_LIGHT_SHADOWS];
uniform highp sampler2DShadow cascadeMaps[NUM_DIR_LIGHT_SHADOWS];
uniform mat4 directionalShadowMatrix[NUM_DIR_LIGHT_SHADOWS];
uniform mat3 cascadePlanes[NUM_DIR_LIGHT_SHADOWS];
uniform vec2 cascades[4];
#endif
#endif

#ifdef SPECULAR
uniform vec4 specular;
#endif
// Painted ground reads its layers, not `map`: a sampler nobody reads is not declared, for a
// driver that counts declared samplers against its limit.
#if defined(USE_MAP) && !(defined(TERRAIN) && defined(TERRAIN_LAYERS) && !defined(FAR))
uniform sampler2D map;
#endif
#ifndef FAR
uniform sampler2D farMap;
#endif
#ifdef BUMP
uniform sampler2D bumpMap;
#endif
#ifdef TERRAIN
uniform vec2 layerScales;
// The battlefield's centre (x, z) and radius, and the far end of the map's
// own near scene (0: no rule).
uniform vec4 groundReach;
uniform vec2 farOrigin;
uniform vec3 bakedLit;
#ifndef FAR
#ifndef TERRAIN_LAYERS
uniform sampler2D layer1Map;
#endif
uniform sampler2D detailMap;
#ifdef TERRAIN_LAYERS
uniform vec4 layerScale0;
uniform vec4 layerScale1;
uniform sampler2D layerMap0;
#if TERRAIN_LAYERS > 1
uniform sampler2D layerMap1;
#endif
#if TERRAIN_LAYERS > 2
uniform sampler2D layerMap2;
#endif
#if TERRAIN_LAYERS > 3
uniform sampler2D layerMap3;
#endif
#if TERRAIN_LAYERS > 4
uniform sampler2D layerMap4;
#endif
#if TERRAIN_LAYERS > 5
uniform sampler2D layerMap5;
#endif
#if TERRAIN_LAYERS > 6
uniform sampler2D layerMap6;
#endif
#if TERRAIN_LAYERS > 7
uniform sampler2D layerMap7;
#endif
#endif
#endif
#endif

in vec2 vUv;
in vec4 vColor;
in vec3 vNormalW;
in vec3 vWorld;
in vec3 vPoint;
in float vDepth;
#ifdef BUMP
in vec3 vTangent;
in vec3 vBinormal;
#endif
#ifdef TERRAIN_LAYERS
in vec4 vWeights0;
in vec4 vWeights1;
#endif

#ifdef TERRAIN_LAYERS
void paint(inout vec4 sum, sampler2D layer, float weight, float scale, vec2 ground, vec2 dx, vec2 dy) {
  if (weight > 0.002) sum += weight * textureGrad(layer, ground / scale, dx / scale, dy / scale);
}
// `soften` widens the gradients (1: as authored): far ground reads its layers
// from smaller levels, so their repeat fades into their own colour.
vec4 paintedGround(vec2 ground, float soften) {
  vec2 dx = dFdx(ground) * soften;
  vec2 dy = dFdy(ground) * soften;
  vec4 sum = vec4(0.0);
  paint(sum, layerMap0, vWeights0.x, layerScale0.x, ground, dx, dy);
  #if TERRAIN_LAYERS > 1
    paint(sum, layerMap1, vWeights0.y, layerScale0.y, ground, dx, dy);
  #endif
  #if TERRAIN_LAYERS > 2
    paint(sum, layerMap2, vWeights0.z, layerScale0.z, ground, dx, dy);
  #endif
  #if TERRAIN_LAYERS > 3
    paint(sum, layerMap3, vWeights0.w, layerScale0.w, ground, dx, dy);
  #endif
  #if TERRAIN_LAYERS > 4
    paint(sum, layerMap4, vWeights1.x, layerScale1.x, ground, dx, dy);
  #endif
  #if TERRAIN_LAYERS > 5
    paint(sum, layerMap5, vWeights1.y, layerScale1.y, ground, dx, dy);
  #endif
  #if TERRAIN_LAYERS > 6
    paint(sum, layerMap6, vWeights1.z, layerScale1.z, ground, dx, dy);
  #endif
  #if TERRAIN_LAYERS > 7
    paint(sum, layerMap7, vWeights1.w, layerScale1.w, ground, dx, dy);
  #endif
  float total = dot(vWeights0, vec4(1.0)) + dot(vWeights1, vec4(1.0));
  return sum / max(total, 0.004);
}
#endif

#if defined(EXTENDED_LIGHT) && !defined(FAR)
// The 2005 game's unit shadows (stencil volumes of soldiers and vehicles,
// darkened by a screen quad) fall on its world surfaces at the map's
// shadow intensity (0.5 without one). A static surface's own shade from
// buildings is already in its vertex colours, so world surfaces read only
// the moving casters' own maps (the three nearest cascades, each a cell of
// unitAtlas) for their sun shadow, drawn while bfeLightMeta.w is set. (Baked
// surfaces have always read them this way; lit and terrain surfaces do now too.)
#define BFE_UNIT_SHADOW
#if !(defined(USE_SHADOWMAP) && NUM_DIR_LIGHT_SHADOWS > 0)
struct BfeUnitShadowValues {
  float shadowIntensity;
  float shadowBias;
  float shadowNormalBias;
  float shadowRadius;
  vec2 shadowMapSize;
};
layout(std140) uniform BfeShadow {
  BfeUnitShadowValues directionalLightShadows[4];
  mat4 directionalShadowMatrix[4];
  mat3 cascadePlanes[4];
  vec2 cascades[4];
};
#endif
// One texture unit for all three cascades' casters: an atlas of square cells,
// two a row (shadow.rs unit_cell_origin). A tap stays inside its cell, as a
// map of its own clamps at its edge.
uniform highp sampler2DShadow unitAtlas;
float bfeUnitMap(int cascade) {
  vec4 projected = directionalShadowMatrix[cascade] * vec4(vWorld, 1.0);
  vec3 coord = projected.xyz / projected.w;
  if (coord.z < 0.0 || coord.z > 1.0 || any(lessThan(coord.xy, vec2(0.0))) || any(greaterThan(coord.xy, vec2(1.0)))) return 1.0;
  vec2 atlas = vec2(textureSize(unitAtlas, 0));
  float size = atlas.x * 0.5;
  vec2 cell = vec2(float(cascade - 2 * (cascade / 2)), float(cascade / 2)) * size;
  vec2 pixel = coord.xy * size - 0.5;
  vec2 base = floor(pixel);
  vec2 f = fract(pixel);
  vec2 wa = 2.0 - f;
  vec2 wb = 1.0 + f;
  vec2 a = (cell + clamp(base - 0.5 + 1.0 / wa, vec2(0.5), vec2(size - 0.5))) / atlas;
  vec2 b = (cell + clamp(base + 1.5 + f / wb, vec2(0.5), vec2(size - 0.5))) / atlas;
  float reference = coord.z + directionalLightShadows[cascade].shadowBias;
  float result = wa.x * wa.y * texture(unitAtlas, vec3(a, reference));
  result += wb.x * wa.y * texture(unitAtlas, vec3(b.x, a.y, reference));
  result += wa.x * wb.y * texture(unitAtlas, vec3(a.x, b.y, reference));
  result += wb.x * wb.y * texture(unitAtlas, vec3(b, reference));
  return result / 9.0;
}
// The third cascade's shadows lie past 33 m: their cell is half the others'
// size, in a row of its own below them, and one comparison tap reads it (the
// hardware's own two by two filter) in place of the nine-texel filter.
float bfeUnitFar() {
  vec4 projected = directionalShadowMatrix[2] * vec4(vWorld, 1.0);
  vec3 coord = projected.xyz / projected.w;
  if (coord.z < 0.0 || coord.z > 1.0 || any(lessThan(coord.xy, vec2(0.0))) || any(greaterThan(coord.xy, vec2(1.0)))) return 1.0;
  vec2 atlas = vec2(textureSize(unitAtlas, 0));
  float size = atlas.x * 0.25;
  vec2 at = (vec2(0.0, atlas.x * 0.5) + clamp(coord.xy * size, vec2(0.5), vec2(size - 0.5))) / atlas;
  return texture(unitAtlas, vec3(at, coord.z + directionalLightShadows[2].shadowBias));
}
float bfeUnitRaw() {
  if (bfeLightMeta.w < 0.5) return 1.0;
  float linearDepth = vDepth / cascadeFar;
  if (linearDepth >= 1.0) return 1.0;
  // Each map hands over to the next over the last tenth of its cascade; the
  // third fades out at its own end (past the moving casters' 70 m). With two
  // cascades the second is the last (its end is the shadows' end) and the
  // third is never read.
  vec2 near = cascades[0];
  vec2 middle = cascades[1];
  vec2 far = cascades[2];
  float second = smoothstep(mix(near.x, near.y, 0.9), near.y, linearDepth);
  float third = middle.y < 1.0 ? smoothstep(mix(middle.x, middle.y, 0.9), middle.y, linearDepth) : 0.0;
  float fade = middle.y < 1.0 ? 1.0 - smoothstep(mix(far.x, far.y, 0.9), far.y, linearDepth)
    : 1.0 - smoothstep(mix(middle.x, middle.y, 0.9), middle.y, linearDepth);
  float shadow = 1.0;
  if (second < 1.0) shadow -= (1.0 - bfeUnitMap(0)) * (1.0 - second);
  if (second > 0.0 && third < 1.0) shadow -= (1.0 - bfeUnitMap(1)) * second * (1.0 - third) * (middle.y < 1.0 ? 1.0 : fade);
  if (third > 0.0 && fade > 0.0) shadow -= (1.0 - bfeUnitFar()) * third * fade;
  return shadow;
}
float bfeUnitShade() {
  if (bfeTerrainLight.y < 0.5) return 1.0;
  float level = bfeTerrainLight.w >= 0.0 ? bfeTerrainLight.w : 0.5;
  return mix(level, 1.0, bfeUnitRaw());
}
#endif

#if defined(USE_SHADOWMAP) && NUM_DIR_LIGHT_SHADOWS > 0
float planeShadow(highp sampler2DShadow depthMap, vec2 size, float bias, vec3 coord, vec2 gradient) {
  if (coord.z < 0.0 || coord.z > 1.0 || any(lessThan(coord.xy, vec2(0.0))) || any(greaterThan(coord.xy, vec2(1.0)))) return 1.0;
  vec2 pixel = coord.xy * size - 0.5;
  vec2 base = floor(pixel);
  vec2 f = fract(pixel);
  vec2 slope = abs(gradient) / size;
  if (max(slope.x, slope.y) > 2e-5) {
    vec4 wx = vec4(1.0 - f.x, 1.0, 1.0, f.x) / 3.0;
    vec4 wy = vec4(1.0 - f.y, 1.0, 1.0, f.y) / 3.0;
    float result = 0.0;
    for (int y = 0; y < 4; y++) {
      for (int x = 0; x < 4; x++) {
        vec2 uv = (base + vec2(float(x), float(y)) - 0.5) / size;
        float planeOffset = clamp(dot(gradient, uv - coord.xy), -0.002, 0.002);
        result += wx[x] * wy[y] * texture(depthMap, vec3(uv, coord.z + planeOffset + bias));
      }
    }
    return result;
  }
  vec2 wa = 2.0 - f;
  vec2 wb = 1.0 + f;
  vec2 a = (base - 0.5 + 1.0 / wa) / size;
  vec2 b = (base + 1.5 + f / wb) / size;
  float reference = coord.z + bias;
  float result = wa.x * wa.y * texture(depthMap, vec3(a, reference + clamp(dot(gradient, a - coord.xy), -0.002, 0.002)));
  result += wb.x * wa.y * texture(depthMap, vec3(b.x, a.y, reference + clamp(dot(gradient, vec2(b.x, a.y) - coord.xy), -0.002, 0.002)));
  result += wa.x * wb.y * texture(depthMap, vec3(a.x, b.y, reference + clamp(dot(gradient, vec2(a.x, b.y) - coord.xy), -0.002, 0.002)));
  result += wb.x * wb.y * texture(depthMap, vec3(b, reference + clamp(dot(gradient, b - coord.xy), -0.002, 0.002)));
  return result / 9.0;
}

float sunShadow() {
  float shadow = 1.0;
  if (receiveShadow) {
    float linearDepth = vDepth / cascadeFar;
    vec3 facet = cross(dFdx(vWorld), dFdy(vWorld));
    #if NUM_DIR_LIGHT_SHADOWS > 0
    {
      DirectionalLightShadow cs = directionalLightShadows[0];
      vec2 interval = cascades[0];
      float weight = 1.0;
      #if 0 < NUM_DIR_LIGHT_SHADOWS - 1
        weight = 1.0 - smoothstep(mix(interval.x, interval.y, 0.9), interval.y, linearDepth);
      #endif
      if (weight > 0.0 && linearDepth < 1.0) {
        vec4 projected = directionalShadowMatrix[0] * vec4(vWorld, 1.0);
        vec3 coord = projected.xyz / projected.w;
        vec3 plane = cascadePlanes[0] * facet;
        vec2 gradient = abs(plane.z) > 1e-12 ? -plane.xy / plane.z : vec2(0.0);
        shadow -= (1.0 - planeShadow(cascadeMaps[0], cs.shadowMapSize, cs.shadowBias, coord, gradient)) * weight;
      }
    }
    #endif
    #if NUM_DIR_LIGHT_SHADOWS > 1
    {
      DirectionalLightShadow cs = directionalLightShadows[1];
      vec2 interval = cascades[1];
      vec2 prev = cascades[0];
      float weight = smoothstep(mix(prev.x, prev.y, 0.9), prev.y, linearDepth);
      #if 1 < NUM_DIR_LIGHT_SHADOWS - 1
        weight *= 1.0 - smoothstep(mix(interval.x, interval.y, 0.9), interval.y, linearDepth);
      #endif
      if (weight > 0.0 && linearDepth < 1.0) {
        vec4 projected = directionalShadowMatrix[1] * vec4(vWorld, 1.0);
        vec3 coord = projected.xyz / projected.w;
        vec3 plane = cascadePlanes[1] * facet;
        vec2 gradient = abs(plane.z) > 1e-12 ? -plane.xy / plane.z : vec2(0.0);
        shadow -= (1.0 - planeShadow(cascadeMaps[1], cs.shadowMapSize, cs.shadowBias, coord, gradient)) * weight;
      }
    }
    #endif
    #if NUM_DIR_LIGHT_SHADOWS > 2
    {
      DirectionalLightShadow cs = directionalLightShadows[2];
      vec2 interval = cascades[2];
      vec2 prev = cascades[1];
      float weight = smoothstep(mix(prev.x, prev.y, 0.9), prev.y, linearDepth);
      #if 2 < NUM_DIR_LIGHT_SHADOWS - 1
        weight *= 1.0 - smoothstep(mix(interval.x, interval.y, 0.9), interval.y, linearDepth);
      #endif
      if (weight > 0.0 && linearDepth < 1.0) {
        vec4 projected = directionalShadowMatrix[2] * vec4(vWorld, 1.0);
        vec3 coord = projected.xyz / projected.w;
        vec3 plane = cascadePlanes[2] * facet;
        vec2 gradient = abs(plane.z) > 1e-12 ? -plane.xy / plane.z : vec2(0.0);
        shadow -= (1.0 - planeShadow(cascadeMaps[2], cs.shadowMapSize, cs.shadowBias, coord, gradient)) * weight;
      }
    }
    #endif
    #if NUM_DIR_LIGHT_SHADOWS > 3
    {
      DirectionalLightShadow cs = directionalLightShadows[3];
      vec2 prev = cascades[2];
      float weight = smoothstep(mix(prev.x, prev.y, 0.9), prev.y, linearDepth);
      if (weight > 0.0 && linearDepth < 1.0) {
        vec4 projected = directionalShadowMatrix[3] * vec4(vWorld, 1.0);
        vec3 coord = projected.xyz / projected.w;
        vec3 plane = cascadePlanes[3] * facet;
        vec2 gradient = abs(plane.z) > 1e-12 ? -plane.xy / plane.z : vec2(0.0);
        shadow -= (1.0 - planeShadow(cascadeMaps[3], cs.shadowMapSize, cs.shadowBias, coord, gradient)) * weight;
      }
    }
    #endif
  }
  return mix(1.0, shadow, shadowStrength);
}
#else
float sunShadow() { return 1.0; }
#endif

#ifdef EXTENDED_LIGHT
// How far this pixel lies inside one of the map's authored shade regions
// (set by bfeExtRegions). The game lights only moving objects by those
// regions; a static world surface keeps the world ambient and light, its
// shade being in its vertex colours. A pixel tries only the regions (and
// below, the lights) its square of the ground lists (bfeRegionGrid and
// bfeLocalGrid, shader.rs pack_light_grids), in slot order; with no grid, all.
float bfeShadeW = 0.0;
float bfeLocalPick(vec4 v, int k) {
  return dot(v, vec4(equal(ivec4(k), ivec4(0, 1, 2, 3))));
}
vec3 bfeExtRegions(vec3 n, vec3 baseAmb, float shadow, int shadowReg, out float dir0Scale, out float dir1Scale, out vec3 regDirect, out vec3 regSpecDir, out vec3 regSpecCol) {
  dir0Scale = 1.0;
  dir1Scale = 1.0;
  regDirect = vec3(0.0);
  regSpecDir = vec3(0.0, -1.0, 0.0);
  regSpecCol = vec3(0.0);
  vec3 amb = baseAmb;
  int rCount = int(bfeLightMeta.x + 0.5);
  int rFirst = 0;
  int rSide = int(bfeRegionGrid.w + 0.5);
  if (rSide > 0) {
    vec2 at = (vWorld.xz - bfeRegionGrid.xy) * bfeRegionGrid.z;
    if (any(lessThan(at, vec2(0.0))) || any(greaterThanEqual(at, vec2(float(rSide))))) {
      rCount = 0;
    } else {
      int cell = int(at.y) * rSide + int(at.x);
      int run = int(bfeLocalPick(bfeRegionCells[cell / 4], cell - 4 * (cell / 4)) + 0.5);
      rFirst = run / 128;
      rCount = run - 128 * rFirst;
    }
  }
  for (int k = 0; k < 32; k++) {
    if (k >= rCount) break;
    int r = k;
    if (rSide > 0) {
      int entry = rFirst + k;
      r = int(bfeLocalPick(bfeLocalIndex[entry / 4], entry - 4 * (entry / 4)) + 0.5);
    }
    vec3 toSphere = vWorld - bfeRegionSphere[r].xyz;
    if (dot(toSphere, toSphere) > bfeRegionSphere[r].w * bfeRegionSphere[r].w) continue;
    vec3 local = (bfeRegionInv[r] * vec4(vWorld, 1.0)).xyz;
    vec3 halfExt = bfeRegionHalf[r].xyz;
    float band = max(bfeRegionHalf[r].w, 0.01);
    float inside;
    if (halfExt.y < 0.0) {
      inside = halfExt.x - length(local);
    } else {
      vec3 d = halfExt - abs(local);
      inside = min(d.x, min(d.y, d.z));
    }
    float w = clamp(inside / band + 0.5, 0.0, 1.0);
    if (w > 0.0) {
      if (bfeRegionDirCol[r].w > 0.5 || bfeRegionAmbTop[r].w < 1.0) bfeShadeW = max(bfeShadeW, w);
      if (bfeRegionDir[r].w > 0.5) {
        float rl = max(dot(n, -bfeRegionDir[r].xyz), 0.0);
        float rShadow = (r == shadowReg) ? shadow : 1.0;
        regDirect += rl * bfeRegionDirCol[r].rgb * w * rShadow;
        regSpecDir = bfeRegionDir[r].xyz;
        regSpecCol += bfeRegionDirCol[r].rgb * w * rShadow;
      }
    }
  }
  return amb;
}
#endif

#ifdef EXTENDED_LIGHT
// The map's static local lights, as the game's lit program sums them: the
// strongest point and the strongest spot that reach this pixel, each
// max(dot(N, L), 0) times (1 - d^2 / range^2) times its colour, a spot also
// faded between its outer and inner cone cosines. (The game picks its pair
// a draw; here the strongest a pixel is the same pair on the lit surface.)
// A pixel tries only the lights its square of the ground lists (bfeLocalGrid,
// shader.rs pack_light_grids), in slot order as before; with no grid, all.
vec3 bfeLocalLights(vec3 n) {
  vec3 bestPoint = vec3(0.0);
  vec3 bestSpot = vec3(0.0);
  float bestPointLum = -1.0;
  float bestSpotLum = -1.0;
  int count = int(bfeLocalMeta.x + 0.5);
  int first = 0;
  int side = int(bfeLocalGrid.w + 0.5);
  if (side > 0) {
    vec2 at = (vWorld.xz - bfeLocalGrid.xy) * bfeLocalGrid.z;
    if (any(lessThan(at, vec2(0.0))) || any(greaterThanEqual(at, vec2(float(side))))) return vec3(0.0);
    int cell = int(at.y) * side + int(at.x);
    int run = int(bfeLocalPick(bfeLocalCells[cell / 4], cell - 4 * (cell / 4)) + 0.5);
    first = run / 128;
    count = run - 128 * first;
  }
  for (int k = 0; k < 64; k++) {
    if (k >= count) break;
    int i = k;
    if (side > 0) {
      int entry = first + k;
      i = int(bfeLocalPick(bfeLocalIndex[entry / 4], entry - 4 * (entry / 4)) + 0.5);
    }
    vec4 sphere = bfeLocalSphere[i];
    float range = sphere.w;
    if (range <= 0.0) continue;
    vec3 delta = sphere.xyz - vWorld;
    float d2 = dot(delta, delta);
    if (d2 >= range * range) continue;
    vec3 ldir = delta * inversesqrt(max(d2, 0.0001));
    float ndl = max(dot(n, ldir), 0.0);
    if (ndl <= 0.0) continue;
    float reach = 1.0 - d2 / (range * range);
    vec4 col = bfeLocalColor[i];
    if (col.w < -1.5) {
      vec3 c = ndl * reach * col.rgb;
      float lum = max(c.r, max(c.g, c.b));
      if (lum > bestPointLum) { bestPointLum = lum; bestPoint = c; }
    } else {
      vec4 dirCos = bfeLocalDir[i];
      float cosang = dot(-ldir, dirCos.xyz);
      float f = clamp((cosang - col.w) / max(dirCos.w - col.w, 0.0001), 0.0, 1.0);
      if (f <= 0.0) continue;
      vec3 c = ndl * reach * f * col.rgb;
      float lum = max(c.r, max(c.g, c.b));
      if (lum > bestSpotLum) { bestSpotLum = lum; bestSpot = c; }
    }
  }
  return bestPoint + bestSpot;
}
#endif

void main() {
  #ifdef BUMP
    vec2 bumpDx = dFdx(vUv);
    vec2 bumpDy = dFdy(vUv);
  #endif
  #ifdef FAR
    // The far image fills what the near scene leaves out. A longer view
    // distance moves the near scene's fade out, but geometry that exists
    // only in the far scene (a sinkhole's outer walls) has no near copy:
    // it keeps drawing from the map's own near-scene start.
    float farStart = fade.x;
    #ifdef EXTENDED_LIGHT
      if (bfeLocalMeta.z > 0.0) farStart = min(farStart, bfeLocalMeta.z);
    #endif
    #ifdef TERRAIN
      // The far ground likewise: outside the battlefield the near ground
      // ends at the map's own range however long the view distance.
      if (groundReach.w > 0.0 && fade.y > groundReach.w) farStart = min(farStart, groundReach.w * fade.x / fade.y);
    #endif
    if (vDepth < farStart) discard;
  #endif
  #ifdef TERRAIN
    vec2 ground = vWorld.xz;
    #ifdef FAR
      vec4 texel = texture(map, (ground - farOrigin) / layerScales);
      // Enhanced terrain: the far ground keeps the near ground's colour. A
      // map's small picture of its ground can be far darker than the layers
      // it stands for (Mos Eisley's is half as bright), so past the near
      // scene the sand turned to dark patches 8 m wide. The picture's mean
      // (its smallest level) is brought to the near layers' mean (bakedLit,
      // set for a 2005 far ground only), channel by channel.
      if (terrainShade > 0.5 && bakedLit.r + bakedLit.g + bakedLit.b > 0.0) {
        vec3 pictureMean = textureLod(map, vec2(0.5), 16.0).rgb;
        texel.rgb *= clamp(bakedLit / max(pictureMean, vec3(0.004)), vec3(0.5), vec3(3.0));
      }
    #else
      #ifdef TERRAIN_LAYERS
        vec4 texel = paintedGround(ground, 1.0 + terrainShade * 23.0 * smoothstep(60.0, 220.0, vDepth));
      #else
        vec4 texel = mix(texture(map, ground / layerScales.x), texture(layer1Map, ground / layerScales.y), vColor.a);
      #endif
      float detail = 1.0 - smoothstep(30.0, 80.0, vDepth);
      vec2 groundDx = dFdx(ground);
      vec2 groundDy = dFdy(ground);
      texel.rgb *= detail > 0.0 ? mix(vec3(0.5), textureGrad(detailMap, ground / 2.0, groundDx / 2.0, groundDy / 2.0).rgb, detail) * 2.0 : vec3(1.0);
    #endif
  #else
    #ifdef USE_MAP
      vec4 texel = texture(map, vUv);
    #else
      vec4 texel = vec4(1.0);
    #endif
  #endif

  #ifdef ALPHA_TEST
    float coverage = 1.0;
    #ifdef FAR
      #define BFE_SAMPLES farAaSamples
    #else
      #define BFE_SAMPLES aaSamples
    #endif
    #ifndef BLENDED
    if (BFE_SAMPLES > 0.0) {
      float width = max(fwidth(texel.a), 0.0001);
      coverage = smoothstep(0.5 - width * 0.5, 0.5 + width * 0.5, texel.a);
      if (coverage <= 0.0) discard;
    } else
    #endif
    if (texel.a * 255.0 <= 127.0) discard;
  #endif

  #ifdef FAR
    float shadow = 1.0;
  #else
    float shadow = sunShadow();
  #endif
  // On a 2005 world surface whose sun is static, the sun's own shadow
  // comes from the moving casters only (see BFE_UNIT_SHADOW): the
  // cascades' static depth would darken a shade the vertex colours
  // already hold. A dynamic sun is not in the colours, so its surfaces
  // keep the full cascade shadow, which also still serves a regional
  // light's own shadow. (Lit surfaces outside the map's shade regions
  // take the full cascade shadow again below.)
  float bfeSunShade = shadow;
  #if defined(EXTENDED_LIGHT) && !defined(FAR)
    if (bfeTerrainLight.x < 0.5) bfeSunShade = bfeUnitShade();
  #endif

  vec3 tint = vec3(1.0);
  #ifdef TINT
    tint = vColor.rgb;
  #endif
  vec3 geoNormal = normalize(vNormalW);
  if (!gl_FrontFacing) geoNormal = -geoNormal;
  vec3 normal = geoNormal;
  float gloss = texel.a;
  #ifdef BUMP
    if (bump > 0.5) {
      vec4 bumpTexel = textureGrad(bumpMap, vUv, bumpDx, bumpDy);
      vec3 bn = bumpTexel.xyz * 2.0 - 1.0;
      normal = normalize(normalize(vTangent) * bn.x + normalize(vBinormal) * bn.y + normal * bn.z);
      gloss = bumpTexel.a;
    }
  #endif

  vec3 point = vPoint;
  #if defined(DYNAMIC) && !defined(NO_POINT) && !defined(FAR)
    point = vec3(0.0);
    for (int i = 0; i < ZERO_LIGHTS; i++) {
      if (i >= zeroLightCount) break;
      vec4 sphere = zeroLights[2 * i];
      vec3 delta = sphere.xyz - vWorld;
      float range = sphere.w;
      float d2 = dot(delta, delta);
      if (range <= 0.0 || d2 < range * range) {
        float reach = range > 0.0 ? max(1.0 - d2 / (range * range), 0.0) : 1.0;
        point += max(dot(normal, delta * inversesqrt(max(d2, 0.0001))), 0.0) * reach * zeroLights[2 * i + 1].rgb;
      }
    }
  #endif
  #if defined(EXTENDED_LIGHT) && !defined(NO_POINT) && !defined(FAR) && !defined(TERRAIN)
    point += bfeLocalLights(normal);
  #endif

  float dir0Scale = 1.0;
  float dir1Scale = 1.0;
  vec3 regSpecDir = vec3(0.0, -1.0, 0.0);
  vec3 regSpecCol = vec3(0.0);
  vec3 light;
  #if defined(GLOW)
    float glowBoost = 1.35;
    #ifdef EXTENDED_LIGHT
      glowBoost = bfeLightMeta.y > 0.0 ? bfeLightMeta.y : 1.35;
      #if !defined(ALPHA_TEST) && !defined(BLENDED)
        // The 2005 game brightens a glowing surface by 1 + a + a squared. An
        // opaque one reads a from its texture's alpha, a glow mask; one whose
        // alpha is its shape (cut out or blended) glows at the full a = 1.
        if (bfeLightMeta.y > 0.0) glowBoost = 1.0 + texel.a + texel.a * texel.a;
      #endif
    #endif
    light = tint * glowBoost;
  #elif defined(UNLIT)
    light = tint;
  #elif defined(TERRAIN)
    // 2005 terrain lighting combines a per-pixel diffuse pass (baked vertex
    // colour plus non-static directional lights, capped at 1) with a
    // multiplicative detail pass that omits static lights and scales dynamic
    // terrain light by its normalised sum. Static-sun worlds keep baked
    // lighting un-squared and darken dynamic cast shadows toward the shadow
    // intensity floor. Far terrain stays flat-lit.
    #ifdef FAR
      vec3 terrainLight = vColor.rgb + sunColor * sunScale * max(-sunDirection.y, 0.0);
      light = terrainLight / max(max(terrainLight.r, max(terrainLight.g, terrainLight.b)), 1.0);
    #else
      #ifdef EXTENDED_LIGHT
        bool terrainSunDynamic = bfeTerrainLight.x > 0.5;
        bool terrainBackDynamic = bfeTerrainLight.z > 0.5 && bfeBackLightDir.w > 0.5;
        float terrainSun = terrainSunDynamic && dot(geoNormal, -sunDirection) > 0.0
          ? max(dot(normal, -sunDirection), 0.0) : 0.0;
        vec3 terrainBack = terrainBackDynamic
          ? bfeBackLightColor.rgb * max(dot(normal, -bfeBackLightDir.xyz), 0.0) : vec3(0.0);
        float terrainShadow = bfeTerrainLight.y > 0.5 ? (terrainSunDynamic ? shadow : bfeUnitRaw()) : 1.0;
        vec3 litUnshadowed = vColor.rgb + sunColor * sunScale * terrainSun + terrainBack;
        vec3 normUnshadowed = litUnshadowed / max(max(litUnshadowed.r, max(litUnshadowed.g, litUnshadowed.b)), 1.0);
        if (terrainSunDynamic || terrainBackDynamic) {
          if (bfeTerrainLight.w >= 0.0) {
            light = min(litUnshadowed, vec3(1.0)) * normUnshadowed * mix(bfeTerrainLight.w, 1.0, terrainShadow);
          } else {
            vec3 litShadowed = vColor.rgb + sunColor * sunScale * terrainShadow * terrainSun + terrainBack;
            light = min(litShadowed, vec3(1.0)) * normUnshadowed;
          }
        } else {
          float shadowFloor = bfeTerrainLight.w >= 0.0 ? bfeTerrainLight.w : 0.5;
          light = normUnshadowed * mix(shadowFloor, 1.0, terrainShadow);
        }
      #else
        float terrainSun = dot(geoNormal, -sunDirection) > 0.0 ? max(dot(normal, -sunDirection), 0.0) : 0.0;
        vec3 terrainLight = vColor.rgb + sunColor * sunScale * shadow * terrainSun;
        light = terrainLight / max(max(terrainLight.r, max(terrainLight.g, terrainLight.b)), 1.0);
      #endif
    #endif
  #elif defined(BAKED)
    // The 2005 game sums a surface's light and scales the sum down so that its brightest channel is at most 1
    // (its world vertex programs: max of the three channels, reciprocal, multiply), keeping the light's hue
    // where a clamp of each channel would turn it white.
    vec3 bakedLight = vColor.rgb + point;
    light = bakedLight / max(max(bakedLight.r, max(bakedLight.g, bakedLight.b)), 1.0);
    #ifdef BFE_UNIT_SHADOW
      light *= bfeUnitShade();
    #endif
  #else
    #ifdef DYNAMIC
      vec3 base = mix(ambientTop, ambientBottom, 0.5 * (1.0 - normal.y));
      base = mix(mix(base, vec3(0.0), ambientPull.x), vec3(1.0), ambientPull.y);
    #elif defined(EXTENDED_LIGHT)
      vec3 base = mix(ambientTop, ambientBottom, 0.5 * (1.0 - normal.y));
    #else
      vec3 base = ambient;
    #endif
    vec3 regDirect = vec3(0.0);
    int shadowReg = -1;
    #ifdef EXTENDED_LIGHT
      shadowReg = int(bfeLightMeta.z + 0.5) - 1;
      base = bfeExtRegions(normal, base, shadow, shadowReg, dir0Scale, dir1Scale, regDirect, regSpecDir, regSpecCol);
      #ifndef FAR
        // A static sun's own shade from buildings is in the vertex colours
        // only inside the map's authored shade regions (interiors,
        // overhangs): there the cascades would darken it twice,
        // so only the moving casters shadow it. On open ground the full
        // cascade shadow stays.
        if (bfeTerrainLight.x < 0.5) {
          float inShade = bfeShadeW;
          bfeSunShade = mix(shadow, bfeUnitShade(), inShade);
        }
        // The game casts no shadow of its world onto a world model: a round
        // wall, a tower or a dome is lit by the smooth normals its model
        // carries, and only soldiers and vehicles shade it. Its few flat faces
        // stand in for the curve, so the cascades' static depth drew a ledge's
        // or a neighbour's shadow across it with a hard line at each face edge
        // (Mos Eisley's docking bay, cantina and towers). Where the model's
        // normals bend across a face (curvature over about 1/125 m: the
        // interpolated normal's change a metre, constant over a face), the
        // sun takes the moving casters' shadow only. Flat-shaded walls, stairs
        // and floors keep the buildings' shadows.
        vec2 bendStep = vec2(length(dFdx(vWorld)), length(dFdy(vWorld)));
        vec2 bendTurn = vec2(length(dFdx(vNormalW)), length(dFdy(vNormalW)));
        float bend = max(bendTurn.x / max(bendStep.x, 1e-6), bendTurn.y / max(bendStep.y, 1e-6));
        bfeSunShade = mix(bfeSunShade, bfeUnitShade(), smoothstep(0.002, 0.008, bend));
      #endif
    #endif
    float sunShadowFactor = (shadowReg < 0) ? bfeSunShade : 1.0;
    float sunLit = dot(geoNormal, -sunDirection) > 0.0 ? max(dot(normal, -sunDirection), 0.0) : 0.0;
    vec3 direct = sunLit * sunColor * sunScale * sunShadowFactor * dir0Scale;
    #ifdef EXTENDED_LIGHT
      if (bfeBackLightDir.w > 0.5) {
        float backLit = dot(geoNormal, -bfeBackLightDir.xyz) > 0.0 ? max(dot(normal, -bfeBackLightDir.xyz), 0.0) : 0.0;
        direct += backLit * bfeBackLightColor.rgb * dir1Scale;
      }
      direct += regDirect;
    #endif
    // Summed, scaled down to a brightest channel of at most 1, then tinted (the game's order).
    light = base + direct + point;
    #ifndef DYNAMIC
      light = light / max(max(light.r, max(light.g, light.b)), 1.0) * tint;
    #endif
  #endif

  vec4 color = vec4(texel.rgb * light * brightness, texel.a);
  #if defined(HAS_COLOR) && defined(BLENDED) && !defined(TERRAIN)
    // A blended surface's vertex colour carries its opacity too: the game
    // multiplies the texture by the whole vertex colour, alpha included, so
    // an overlay (Mygeeto's snow over the rock, its low mist) fades out
    // between vertices instead of covering the ground in flat sheets.
    color.a *= vColor.a;
  #endif
  // A glowing surface is unlit: lamps neither add to nor cap its glow.
  #if defined(DYNAMIC) && !defined(GLOW)
    vec3 lamp = vec3(0.0);
    for (int i = 0; i < 4; i++) {
      if (float(i) >= localLightCount) break;
      vec3 delta = localLightPositions[i].xyz - vWorld;
      float d2 = dot(delta, delta);
      float radius = max(localLightPositions[i].w, 0.001);
      float reach = max(1.0 - d2 / (radius * radius), 0.0);
      lamp += localLightColors[i] * reach * reach * max(dot(normal, delta * inversesqrt(max(d2, 0.0001))), 0.0);
    }
    // The lamps join the sum before it is scaled down, as the game's point and spot lights do.
    vec3 litSum = light + lamp;
    color.rgb = texel.rgb * litSum / max(max(litSum.r, max(litSum.g, litSum.b)), 1.0) * tint * brightness;
  #endif

  #ifdef SPECULAR
    vec3 toEye = normalize(cameraPosition - vWorld);
    float specSunShadow = bfeSunShade;
    #ifdef EXTENDED_LIGHT
      if (bfeLightMeta.z > 0.5) specSunShadow = 1.0;
    #endif
    float highlight = pow(max(dot(reflect(sunDirection, normal), toEye), 0.0), specular.x);
    color.rgb += highlight * specular.yzw * sunColor * sunScale * specSunShadow * dir0Scale * gloss;
    #ifdef EXTENDED_LIGHT
      if (bfeBackLightDir.w > 0.5 && bfeBackLightColor.w > 0.0) {
        float bh = pow(max(dot(reflect(bfeBackLightDir.xyz, normal), toEye), 0.0), specular.x);
        color.rgb += bh * specular.yzw * bfeBackLightColor.rgb * bfeBackLightColor.w * dir1Scale * gloss;
      }
      if (any(greaterThan(regSpecCol, vec3(0.0)))) {
        float rh = pow(max(dot(reflect(regSpecDir, normal), toEye), 0.0), specular.x);
        color.rgb += rh * specular.yzw * regSpecCol * gloss;
      }
    #endif
  #endif

  #ifdef FAR
    float fog = clamp((vDepth - fogRange.x) / (fogRange.y - fogRange.x), 0.0, 1.0);
    #ifdef ADDITIVE
      color.rgb *= 1.0 - fog;
    #else
      color.rgb = mix(color.rgb, fogColor, fog);
    #endif
  #else
    #ifdef EXTENDED_LIGHT
      if (bfeNearFogColor.w > 0.5) {
        float nearFog = clamp((vDepth - bfeNearFogRange.x) / max(bfeNearFogRange.y - bfeNearFogRange.x, 0.0001), 0.0, 1.0);
        // The sky's second fog range is by height: clear above its first value, full fog
        // below its second; the game fogs by whichever of the two is thicker.
        if (bfeNearFogRange.z > bfeNearFogRange.w) nearFog = max(nearFog, clamp((bfeNearFogRange.z - vWorld.y) / (bfeNearFogRange.z - bfeNearFogRange.w), 0.0, 1.0));
        #ifdef ADDITIVE
          color.rgb *= 1.0 - nearFog;
        #else
          color.rgb = mix(color.rgb, bfeNearFogColor.rgb, nearFog);
        #endif
      }
    #endif
    float near = clamp((fade.y - vDepth) / max(fade.y - fade.x, 1.0), 0.0, 1.0);
    #ifdef TERRAIN
      // A view distance longer than the map's own (groundReach.w): outside
      // the battlefield the ground still ends where the game ended it, over
      // the same share of the range, and what the game showed past it (the
      // far ground, or the sky) shows as it did.
      if (groundReach.w > 0.0 && fade.y > groundReach.w) {
        float end = mix(fade.y, groundReach.w, smoothstep(groundReach.z, groundReach.z + 80.0, distance(vWorld.xz, groundReach.xy)));
        near = min(near, clamp((end - vDepth) / max(end * (1.0 - fade.x / fade.y), 1.0), 0.0, 1.0));
      }
    #endif
    #ifdef BLENDED
      color.a *= near * near;
    #else
      if (near < 1.0) color.rgb = mix(textureLod(farMap, gl_FragCoord.xy / resolution, 0.0).rgb, color.rgb, near);
      color.a = 1.0;
    #endif
  #endif
  #if defined(ALPHA_TEST) && !defined(BLENDED)
    color.a = coverage;
  #endif
  pc_fragColor = color;
}
