
  uniform sampler2D map;
  in vec2 vUv;
  vec4 sceneColor() { return vec4(texture(map, vUv).rgb, 1.0); }
