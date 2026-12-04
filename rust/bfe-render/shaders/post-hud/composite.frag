
        uniform sampler2D map;
        uniform sampler2D blurred;
        uniform sampler2D glow;
        uniform float blend;
        uniform float bloomStrength;
        uniform float speedBlur;
        uniform float speedTurn;
        uniform float glowAdd;
        in vec2 vUv;
        // Every read sits behind a switch. Explicit levels (the
        // targets have one each) keep them there on Direct3D, whose compiler
        // otherwise hoists or flattens implicit-gradient reads: a plain frame
        // would pay for the blur, the glow and five motion-blur taps.
        void main() {
          // Above the window's size (a supersampled scene drawn straight to
          // the window) each window pixel covers several scene pixels: average
          // them, four bilinear reads a quarter of the covered footprint from
          // its centre, as the spatial present does. One read would let detail
          // finer than a window pixel (tank treads, slats) alias and crawl.
          // At or below the window's size it is the one read it always was
          // (the scene target has one level, so the explicit level is the same).
          vec2 bfeInput = vec2(textureSize(map, 0));
          vec2 bfeCover = abs(vec2(dFdx(vUv.x), dFdy(vUv.y))) * bfeInput;
          vec3 sharp;
          if (bfeCover.x > 1.001 || bfeCover.y > 1.001) {
            vec2 bfeQuarter = 0.25 * max(bfeCover, vec2(1.0)) / bfeInput;
            sharp = 0.25 * (textureLod(map, vUv + vec2(-bfeQuarter.x, -bfeQuarter.y), 0.0).rgb
              + textureLod(map, vUv + vec2(bfeQuarter.x, -bfeQuarter.y), 0.0).rgb
              + textureLod(map, vUv + vec2(-bfeQuarter.x, bfeQuarter.y), 0.0).rgb
              + textureLod(map, vUv + bfeQuarter, 0.0).rgb);
          } else {
            sharp = textureLod(map, vUv, 0.0).rgb;
          }
          vec3 color = sharp;
          if (blend > 0.0) color = mix(color, textureLod(blurred, vUv, 0.0).rgb, blend);
          if (speedBlur > 0.0001) {
            vec2 radial = vUv - vec2(0.5);
            float iris = smoothstep(0.16, 0.62, length(radial));
            vec2 streak = (radial + vec2(speedTurn * 0.12, 0.0)) * speedBlur * iris;
            vec3 trail = sharp;
            for (int i = 1; i < 6; i++) {
              vec2 uv = clamp(vUv - streak * (float(i) / 5.0), vec2(0.001), vec2(0.999));
              trail += textureLod(map, uv, 0.0).rgb;
            }
            color = mix(color, trail / 6.0, iris * 0.85);
          }
          if (bloomStrength > 0.0) color += textureLod(glow, vUv, 0.0).rgb * bloomStrength * (1.0 - color);
          // The 2005 game adds its bloom to the finished frame.
          if (glowAdd > 0.0) color = min(color, vec3(1.0)) + textureLod(glow, vUv, 0.0).rgb * glowAdd;
          pc_fragColor = vec4(color, 1.0);
        }
      