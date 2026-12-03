
  in vec2 maskUv;
  in vec4 tint;
  out vec2 vUv;
  out vec2 vMaskUv;
  out vec4 vTint;
  void main() {
    vUv = uv;
    vMaskUv = maskUv;
    vTint = tint;
    gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
  }
