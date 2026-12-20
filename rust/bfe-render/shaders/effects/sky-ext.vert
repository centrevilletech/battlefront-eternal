uniform mat4 projectionMatrix;
uniform mat4 modelViewMatrix;
uniform float time;
#ifdef SCROLL
uniform vec2 scroll;
#endif
in vec3 position;
in vec2 uv;
uniform vec3 bfeModelUv;
out vec3 vDetail;
out vec2 vUv;
void main() {
  vUv = uv;
  vDetail = vec3(uv * bfeModelUv.xy, bfeModelUv.x);
  if (bfeModelUv.z > 0.0) {
    // Original UVs already address a cell. Advance across the sheet once.
    float width = bfeModelUv.y;
    float frame = mod(floor(time * bfeModelUv.z), width * width);
    vUv += vec2(mod(frame, width), floor(frame / width)) / width;
    vDetail.xy = uv;
  }
  #ifdef SCROLL
    vUv -= scroll * time;
  #endif
  gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
}
