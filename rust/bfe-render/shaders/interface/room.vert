uniform mat4 modelMatrix;
uniform mat4 viewMatrix;
in vec3 normal;

  out vec3 vWorld;
  out vec3 vNormal;
  void main() {
    vec4 world = modelMatrix * vec4(position, 1.0);
    vWorld = world.xyz;
    vNormal = normalize(mat3(modelMatrix) * normal);
    gl_Position = projectionMatrix * viewMatrix * world;
  }
