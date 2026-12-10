
uniform sampler2D map;
uniform sampler2D base;
uniform vec3 scale;
in vec2 vUv;
// A bloom level on its way back up: its own downsample (`base`) plus the
// smaller level below it (`map`, already brought up) through the tent filter,
// at that level's scale. The look adds the two in place; this writes their
// sum to an image of its own.
void main() {
  vec3 own = texelFetch(base, ivec2(gl_FragCoord.xy), 0).rgb;
  pc_fragColor = vec4(own + lookTent9(map, vUv) * scale, 1.0);
}
