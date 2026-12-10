
uniform sampler2D map;
uniform float casPeak;
uniform float upscalerSharpness;
uniform vec2 vignette;
uniform float vignetteOn;
in vec2 vUv;
// The look's last pass over its graded image (sRGB-encoded texels): its
// sharpening, its vignette in linear light, the sRGB encoding and a dither
// of about one step. Under the temporal upscaler it reads the upscaler's
// history and takes the place of the upscaler's own sharpening, which it
// draws itself when the look has none.

// A texel of the image, decoded; outside the image is black, as the look's
// sharpening reads it.
vec3 lookLoad(ivec2 p, ivec2 size) {
  if (p.x < 0 || p.y < 0 || p.x >= size.x || p.y >= size.y) return vec3(0.0);
  return lookToLinear(texelFetch(map, p, 0).rgb);
}
// The sharpening's approximations of a reciprocal and a square root, bit for
// bit as it computes them.
float lookLowRcp(float a) { return uintBitsToFloat(0x7ef07ebbu - floatBitsToUint(a)); }
float lookLowRoot(float a) { return uintBitsToFloat((floatBitsToUint(a) >> 1u) + 0x1fbc4639u); }
float lookMedRcp(float a) {
  float b = uintBitsToFloat(0x7ef19fffu - floatBitsToUint(a));
  return b * (-b * a + 2.0);
}
// Contrast adaptive sharpening, sharpen only, over the four neighbours: each
// channel's room to sharpen from the cross's soft minimum and maximum, the
// green channel's weight for all three.
vec3 lookSharpen(ivec2 p, ivec2 size) {
  vec3 b = lookLoad(p + ivec2(0, -1), size);
  vec3 d = lookLoad(p + ivec2(-1, 0), size);
  vec3 e = lookLoad(p, size);
  vec3 f = lookLoad(p + ivec2(1, 0), size);
  vec3 h = lookLoad(p + ivec2(0, 1), size);
  vec3 low = min(min(min(d, e), f), min(b, h));
  vec3 high = max(max(max(d, e), f), max(b, h));
  float room = clamp(min(low.g, 1.0 - high.g) * lookLowRcp(high.g), 0.0, 1.0);
  float w = lookLowRoot(room) * casPeak;
  float weight = lookMedRcp(1.0 + 4.0 * w);
  return clamp((b * w + d * w + f * w + h * w + e) * weight, 0.0, 1.0);
}
// The temporal upscaler's own sharpening (sharpen.frag), on the stored values.
vec3 lookUpscalerSharpen(ivec2 p, ivec2 size) {
  ivec2 last = size - 1;
  vec3 e = texelFetch(map, p, 0).rgb;
  vec3 b = texelFetch(map, clamp(p + ivec2(0, 1), ivec2(0), last), 0).rgb;
  vec3 d = texelFetch(map, clamp(p - ivec2(1, 0), ivec2(0), last), 0).rgb;
  vec3 f = texelFetch(map, clamp(p + ivec2(1, 0), ivec2(0), last), 0).rgb;
  vec3 h = texelFetch(map, clamp(p - ivec2(0, 1), ivec2(0), last), 0).rgb;
  vec3 lo = min(e, min(min(b, d), min(f, h)));
  vec3 hi = max(e, max(max(b, d), max(f, h)));
  vec3 amount = sqrt(clamp(min(lo, 2.0 - hi) / max(hi, vec3(1e-4)), 0.0, 1.0));
  vec3 w = -amount / mix(8.0, 5.0, upscalerSharpness);
  return clamp((e + (b + d + f + h) * w) / (1.0 + 4.0 * w), 0.0, 1.0);
}
void main() {
  ivec2 p = ivec2(gl_FragCoord.xy);
  ivec2 size = textureSize(map, 0);
  vec3 color;
  if (casPeak < 0.0) {
    // The look keeps its sharpened image in 8 bits (sRGB) before this pass.
    color = lookToLinear(floor(lookToSrgb(lookSharpen(p, size)) * 255.0 + 0.5) / 255.0);
  } else if (upscalerSharpness >= 0.0) {
    color = lookToLinear(lookUpscalerSharpen(p, size));
  } else {
    color = lookToLinear(texelFetch(map, p, 0).rgb);
  }
  if (vignetteOn > 0.5) {
    float t = clamp((distance(vUv, vec2(0.5)) - vignette.y) / (vignette.x - vignette.y), 0.0, 1.0);
    color *= t * t * (3.0 - 2.0 * t);
  }
  color = lookToSrgb(color);
  // About one step of shaped noise against banding (a fixed pattern a pixel).
  float n = fract(52.9829189 * fract(dot(vec2(p), vec2(0.06711056, 0.00583715)))) * 2.0 - 1.0;
  color += sign(n) * (1.0 - sqrt(1.0 - abs(n))) / 255.0;
  pc_fragColor = vec4(color, 1.0);
}
