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
uniform vec3 ambientBottom;
uniform float cascadeFar;
uniform vec2 fade;
uniform vec2 resolution;

uniform float sunScale;
uniform vec2 ambientPull;
uniform float brightness;
uniform float bfeFade;
#if defined(DYNAMIC) && !defined(NO_POINT)
uniform vec4 zeroLights[ZERO_LIGHTS * 2];
uniform int zeroLightCount;
#endif
#ifdef DYNAMIC
uniform vec4 localLightPositions[4];
uniform vec3 localLightColors[4];
uniform float localLightCount;
#endif
#ifdef SPECULAR
uniform vec4 bfeSpecular;
uniform bool bfeConstantGloss;
uniform float bfeEnvironment;
uniform sampler2D environmentMap;

// FACE order +X, -X, +Y, -Y, +Z, -Z. Keep the bilinear footprint
// inside one face of the 3x2 atlas, even at an axis tie.
vec3 environmentColor(vec3 r) {
  vec3 a = abs(r);
  vec2 tile;
  vec2 st;
  if (a.x >= max(a.y, a.z)) {
    tile = r.x >= 0.0 ? vec2(0.0) : vec2(1.0, 0.0);
    st = vec2(r.x >= 0.0 ? -r.z : r.z, -r.y) / max(a.x, 1e-8);
  } else if (a.y >= a.z) {
    tile = r.y >= 0.0 ? vec2(2.0, 0.0) : vec2(0.0, 1.0);
    st = vec2(r.x, r.y >= 0.0 ? r.z : -r.z) / a.y;
  } else {
    tile = r.z >= 0.0 ? vec2(1.0) : vec2(2.0, 1.0);
    st = vec2(r.z >= 0.0 ? r.x : -r.x, -r.y) / a.z;
  }
  float edge = 1.5 / float(textureSize(environmentMap, 0).x);
  vec2 uv = (tile + clamp(st * 0.5 + 0.5, edge, 1.0 - edge)) / vec2(3.0, 2.0);
  return textureLod(environmentMap, uv, 0.0).rgb;
}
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

uniform sampler2D map;
uniform sampler2D farMap;
#ifdef BUMP
uniform sampler2D bumpMap;
#endif

#ifdef BAKED
in vec3 vBakedLight;
#ifndef NO_POINT
in vec3 vPoint;
#endif
#endif
in vec3 vTint;
uniform sampler2D detailMap;
in vec3 vDetail;
in vec2 vUv;
in vec3 vNormalW;
in vec3 vWorld;
in float vDepth;

#if defined(BAKED) && defined(EXTENDED_LIGHT) && !defined(FAR)
// The 2005 game's unit shadows (stencil volumes of soldiers and vehicles,
// darkened by a screen quad) fall on its baked surfaces too, at the map's
// shadow intensity (0.5 without one), and never darken what the baked light
// already shades: these surfaces read only the moving casters' own maps
// (the three nearest cascades, each a cell of unitAtlas), drawn while
// bfeLightMeta.w is set.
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
// As ext-world.frag's: the third cascade's half-size cell, one tap, past 33 m.
float bfeUnitFar() {
  vec4 projected = directionalShadowMatrix[2] * vec4(vWorld, 1.0);
  vec3 coord = projected.xyz / projected.w;
  if (coord.z < 0.0 || coord.z > 1.0 || any(lessThan(coord.xy, vec2(0.0))) || any(greaterThan(coord.xy, vec2(1.0)))) return 1.0;
  vec2 atlas = vec2(textureSize(unitAtlas, 0));
  float size = atlas.x * 0.25;
  vec2 at = (vec2(0.0, atlas.x * 0.5) + clamp(coord.xy * size, vec2(0.5), vec2(size - 0.5))) / atlas;
  return texture(unitAtlas, vec3(at, coord.z + directionalLightShadows[2].shadowBias));
}
float bfeUnitShade() {
  if (bfeLightMeta.w < 0.5 || bfeTerrainLight.y < 0.5) return 1.0;
  float linearDepth = vDepth / cascadeFar;
  if (linearDepth >= 1.0) return 1.0;
  // As ext-world.frag's bfeUnitRaw: three maps, each handing over to the
  // next; with two cascades the third is never read.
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
  float level = bfeTerrainLight.w >= 0.0 ? bfeTerrainLight.w : 0.5;
  return mix(level, 1.0, shadow);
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
// (set by bfeExtRegions). Inside a shade region the region's own ambient and
// sun scale govern the actor, so static cascades do not darken it a second
// time. Outside shade regions, receiveShadow decides per actor whether the
// world surface under it takes static cascades (lit/outdoor ground: yes;
// baked indoor floors and Classic mode with shadows off: no). A pixel tries
// only the regions (and below, the lights) its square of the ground lists
// (bfeRegionGrid and bfeLocalGrid, shader.rs pack_light_grids), in slot
// order; with no grid, all.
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
      vec4 ambTop = bfeRegionAmbTop[r];
      vec4 ambBot = bfeRegionAmbBot[r];
      dir0Scale = min(dir0Scale, mix(1.0, ambTop.w, w));
      dir1Scale = min(dir1Scale, mix(1.0, ambBot.w, w));
      if (bfeRegionDirCol[r].w > 0.5 || ambTop.w < 1.0) bfeShadeW = max(bfeShadeW, w);
      if (bfeRegionDirCol[r].w > 0.5) {
        vec3 rAmb = mix(ambTop.rgb, ambBot.rgb, 0.5 * (1.0 - n.y));
        amb = mix(amb, rAmb, w);
      }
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
// The map's static local lights, as the 2005 game sums them on an actor: up to
// the four strongest reaching point lights plus the strongest reaching spot
// light, each max(dot(N, L), 0) times (1 - d^2 / range^2) times its colour, a
// spot also faded between its outer and inner cone cosines. A pixel tries only
// the lights its square of the ground lists (bfeLocalGrid, shader.rs
// pack_light_grids), in slot order; with no grid, all.
vec3 bfeLocalLights(vec3 n) {
  vec3 p0 = vec3(0.0);
  vec3 p1 = vec3(0.0);
  vec3 p2 = vec3(0.0);
  vec3 p3 = vec3(0.0);
  float l0 = -1.0;
  float l1 = -1.0;
  float l2 = -1.0;
  float l3 = -1.0;
  vec3 bestSpot = vec3(0.0);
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
      if (lum > l0) {
        l3 = l2; p3 = p2; l2 = l1; p2 = p1; l1 = l0; p1 = p0; l0 = lum; p0 = c;
      } else if (lum > l1) {
        l3 = l2; p3 = p2; l2 = l1; p2 = p1; l1 = lum; p1 = c;
      } else if (lum > l2) {
        l3 = l2; p3 = p2; l2 = lum; p2 = c;
      } else if (lum > l3) {
        l3 = lum; p3 = c;
      }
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
  return p0 + p1 + p2 + p3 + bestSpot;
}
#endif

void main() {
  #ifdef BUMP
    vec2 bumpDx = dFdx(vUv);
    vec2 bumpDy = dFdy(vUv);
    vec3 dp1 = dFdx(vWorld);
    vec3 dp2 = dFdy(vWorld);
  #endif
  vec4 texel = texture(map, vUv);
  vec2 detailDx = dFdx(vDetail.xy);
  vec2 detailDy = dFdy(vDetail.xy);
  if (vDetail.z > 0.0) {
    texel.rgb *= 2.0 * textureGrad(detailMap, vDetail.xy, detailDx, detailDy).rgb;
  }
  #ifdef ALPHA_TEST
    float coverage = 1.0;
    #ifndef BLENDED
    if (aaSamples > 1.0) {
      float width = max(fwidth(texel.a), 0.0001);
      coverage = smoothstep(0.5 - width * 0.5, 0.5 + width * 0.5, texel.a);
      if (coverage <= 0.0) discard;
    } else
    #endif
    if (texel.a < 0.5) discard;
  #elif defined(BLENDED)
    if (bfeCutout && texel.a < 0.5) discard;
  #endif

  vec3 geoNormal = normalize(vNormalW);
  if (!gl_FrontFacing) geoNormal = -geoNormal;
  vec3 normal = geoNormal;
  float gloss = texel.a;
  #ifdef BUMP
    if (bump > 0.5) {
      vec4 bumpTexel = textureGrad(bumpMap, vUv, bumpDx, bumpDy);
      vec3 bn = bumpTexel.xyz * 2.0 - 1.0;
      vec3 dp2perp = cross(dp2, normal);
      vec3 dp1perp = cross(normal, dp1);
      vec3 T = dp2perp * bumpDx.x + dp1perp * bumpDy.x;
      vec3 B = dp2perp * bumpDx.y + dp1perp * bumpDy.y;
      float maxLen2 = max(dot(T, T), dot(B, B));
      float uvDeterminant = bumpDx.x * bumpDy.y - bumpDx.y * bumpDy.x;
      if (maxLen2 > 1e-10 && abs(uvDeterminant) > 1e-12) {
        float invmax = inversesqrt(maxLen2);
        vec3 mapped = mat3(T * invmax, B * invmax, normal) * bn;
        if (dot(mapped, mapped) > 1e-8) normal = normalize(mapped);
      }
      gloss = bumpTexel.a;
    }
  #endif

  float shadow = sunShadow();
  float dir0Scale = 1.0;
  float dir1Scale = 1.0;
  int shadowReg = -1;
  vec3 regSpecDir = vec3(0.0, -1.0, 0.0);
  vec3 regSpecCol = vec3(0.0);
  vec3 tint = vTint;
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
    #ifdef BAKED
      light *= vBakedLight;
    #endif
  #elif defined(UNLIT)
    light = tint;
  #elif defined(BAKED)
    vec3 baked = vBakedLight;
    #ifndef NO_POINT
      baked += vPoint;
      #ifdef EXTENDED_LIGHT
        baked += bfeLocalLights(normal);
      #endif
    #endif
    light = clamp(baked, 0.0, 1.0) * tint;
    #ifdef BFE_UNIT_SHADOW
      light *= bfeUnitShade();
    #endif
  #else
    vec3 point = vec3(0.0);
    #if !defined(NO_POINT)
      for (int i = 0; i < ZERO_LIGHTS; i++) {
        if (i >= zeroLightCount) break;
        vec4 sphere = zeroLights[ 2 * i ];
        vec3 delta = sphere.xyz - vWorld;
        float range = sphere.w;
        float d2 = dot(delta, delta);
        if (range <= 0.0 || d2 < range * range) {
          float reach = range > 0.0 ? max(1.0 - d2 / (range * range), 0.0) : 1.0;
          point += max(dot(normal, delta * inversesqrt(max(d2, 0.0001))), 0.0) * reach * zeroLights[ 2 * i + 1 ].rgb;
        }
      }
      #ifdef EXTENDED_LIGHT
        point += bfeLocalLights(normal);
      #endif
    #endif
    vec3 base = mix(ambientTop, ambientBottom, 0.5 * (1.0 - normal.y));
    base = mix(mix(base, vec3(0.0), ambientPull.x), vec3(1.0), ambientPull.y);
    vec3 regDirect = vec3(0.0);
    #ifdef EXTENDED_LIGHT
      shadowReg = int(bfeLightMeta.z + 0.5) - 1;
      base = bfeExtRegions(normal, base, shadow, shadowReg, dir0Scale, dir1Scale, regDirect, regSpecDir, regSpecCol);
      float sunShadowFactor = (shadowReg < 0) ? mix(shadow, 1.0, bfeShadeW) : 1.0;
    #else
      float sunShadowFactor = shadow;
    #endif
    float sunLit = dot(geoNormal, -sunDirection) > 0.0 ? max(dot(normal, -sunDirection), 0.0) : 0.0;
    vec3 direct = sunLit * sunColor * sunScale * sunShadowFactor * dir0Scale;
    #ifdef EXTENDED_LIGHT
      if (bfeBackLightDir.w > 0.5) {
        float backLit = dot(geoNormal, -bfeBackLightDir.xyz) > 0.0 ? max(dot(normal, -bfeBackLightDir.xyz), 0.0) : 0.0;
        direct += backLit * bfeBackLightColor.rgb * dir1Scale;
      }
      direct += regDirect;
    #endif
    light = clamp((base + direct + point) * tint, 0.0, 1.0);
  #endif

  vec4 color = vec4(texel.rgb * light * brightness, texel.a);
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
    color.rgb = texel.rgb * clamp(light * brightness + lamp * tint, 0.0, 1.0);
  #endif

  #ifdef SPECULAR
    if (bfeConstantGloss) gloss = 1.0;
    float specExp = max(bfeSpecular.x, 10.0);
    vec3 specCol = bfeSpecular.yzw;
    vec3 toEye = normalize(cameraPosition - vWorld);
    #ifdef EXTENDED_LIGHT
      float specSunShadow = (shadowReg < 0) ? mix(shadow, 1.0, bfeShadeW) : 1.0;
    #else
      float specSunShadow = shadow;
    #endif
    if (bfeEnvironment >= 2.0) {
      // The environment sample replaces the first highlight. It has its
      // own lighting and survives shade. Secondary lights stay independent.
      color.rgb += environmentColor(reflect(-toEye, normal)) * specCol * gloss;
    } else {
      float highlight = pow(clamp(dot(reflect(sunDirection, normal), toEye), 0.0, 1.0), specExp);
      color.rgb += highlight * specCol * sunColor * sunScale * specSunShadow * dir0Scale * gloss;
    }
    #ifdef EXTENDED_LIGHT
      if (bfeBackLightDir.w > 0.5 && bfeBackLightColor.w > 0.0) {
        float bh = pow(clamp(dot(reflect(bfeBackLightDir.xyz, normal), toEye), 0.0, 1.0), specExp);
        color.rgb += bh * specCol * bfeBackLightColor.rgb * bfeBackLightColor.w * dir1Scale * gloss;
      }
      if (any(greaterThan(regSpecCol, vec3(0.0)))) {
        float rh = pow(clamp(dot(reflect(regSpecDir, normal), toEye), 0.0, 1.0), specExp);
        color.rgb += rh * specCol * regSpecCol * gloss;
      }
    #endif
  #endif

  #ifdef EXTENDED_LIGHT
    if (bfeNearFogColor.w > 0.5) {
      float nearFog = clamp((vDepth - bfeNearFogRange.x) / max(bfeNearFogRange.y - bfeNearFogRange.x, 0.0001), 0.0, 1.0);
      // The sky's second fog range is by height (see ext-world.frag).
      if (bfeNearFogRange.z > bfeNearFogRange.w) nearFog = max(nearFog, clamp((bfeNearFogRange.z - vWorld.y) / (bfeNearFogRange.z - bfeNearFogRange.w), 0.0, 1.0));
      color.rgb = mix(color.rgb, bfeAdditive ? vec3(0.0) : bfeNearFogColor.rgb, nearFog);
    }
  #endif
  float near = clamp((fade.y - vDepth) / max(fade.y - fade.x, 1.0), 0.0, 1.0);
  #ifdef BLENDED
    color.a *= near * near;
  #else
    if (near < 1.0) color.rgb = mix(textureLod(farMap, gl_FragCoord.xy / resolution, 0.0).rgb, color.rgb, near);
    color.a = 1.0;
  #endif
  #if defined(ALPHA_TEST) && !defined(BLENDED)
    color.a = coverage;
  #endif
  // A soldier near the camera, drawn in the blended pass: its parts fade together (times exactly 1 otherwise).
  color.a *= 1.0 - bfeFade;
  pc_fragColor = color;
}
