
// The last post shader writes display RGB. Intermediate draws (including
// temporal history) and neutral settings receive a zero gain and pass through.
uniform vec4 underwaterTint;
uniform vec2 sceneGrade;
void main() {
  vec4 color = sceneColor();
  if (sceneGrade.x != 0.0) {
    // Match the Low water overlay before the player's adjustment.
    vec3 scene = mix(clamp(color.rgb, 0.0, 1.0), underwaterTint.rgb, underwaterTint.a);
    color.rgb = clamp(scene * sceneGrade.x + sceneGrade.y, 0.0, 1.0);
    color.a = mix(color.a, 1.0, underwaterTint.a);
  }
  pc_fragColor = color;
}
