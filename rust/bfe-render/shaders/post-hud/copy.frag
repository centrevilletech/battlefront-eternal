
        uniform sampler2D map;
        in vec2 vUv;
        void main() { pc_fragColor = texture(map, vUv); }
      