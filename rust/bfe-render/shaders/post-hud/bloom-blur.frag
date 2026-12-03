
      uniform sampler2D map;
      uniform vec2 direction;
      in vec2 vUv;
      void main() {
        vec3 c = texture(map, vUv).rgb * 0.227027;
        c += texture(map, vUv + direction * 1.384615).rgb * 0.316216;
        c += texture(map, vUv - direction * 1.384615).rgb * 0.316216;
        c += texture(map, vUv + direction * 3.230769).rgb * 0.070270;
        c += texture(map, vUv - direction * 3.230769).rgb * 0.070270;
        pc_fragColor = vec4(c, 1.0);
      }
    