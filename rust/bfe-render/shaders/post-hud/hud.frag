
  uniform sampler2D map;
  uniform sampler2D mask;
  uniform bool masked;
  in vec2 vUv;
  in vec2 vMaskUv;
  in vec4 vTint;
  void main() {
    vec4 color = texture(map, vUv) * vTint;
    if (masked) color.a *= texture(mask, vMaskUv).a;
    pc_fragColor = color;
  }
