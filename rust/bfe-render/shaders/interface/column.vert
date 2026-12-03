uniform mat3 normalMatrix;
in vec3 normal;

  out vec2 vUv;
  out vec3 vNormal;
  out vec3 vView;
  void main() {
    vUv = uv;
    vec4 view = modelViewMatrix * vec4(position, 1.0);
    vNormal = normalize(normalMatrix * normal);
    vView = normalize(-view.xyz);
    gl_Position = projectionMatrix * view;
  }
