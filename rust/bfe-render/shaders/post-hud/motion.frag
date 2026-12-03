  void main() {
    pc_fragColor = vec4(nearestMotion(ivec2(gl_FragCoord.xy)), 1.0);
  }
