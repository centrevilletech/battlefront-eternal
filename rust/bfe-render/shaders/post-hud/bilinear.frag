
  uniform sampler2D map;
  in vec2 vUv;
  void main() { pc_fragColor = vec4(texture(map, vUv).rgb, 1.0); }
