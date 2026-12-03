      uniform sampler2D map;
      uniform vec2 offset;
      uniform float weight;
      in vec2 vUv;
      // One pass of the 2005 game's bloom: four diagonal taps `offset` away,
      // each weighted.
      void main() {
        vec3 c = texture(map, vUv + offset).rgb;
        c += texture(map, vUv + vec2(-offset.x, offset.y)).rgb;
        c += texture(map, vUv + vec2(offset.x, -offset.y)).rgb;
        c += texture(map, vUv - offset).rgb;
        pc_fragColor = vec4(c * weight, 1.0);
      }
