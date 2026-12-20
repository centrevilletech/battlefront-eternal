precision highp float;
precision highp int;

uniform mat4 modelMatrix;
uniform mat4 projectionMatrix;
uniform mat4 viewMatrix;
uniform vec3 cameraPosition;
uniform float reach;
in mat4 instanceMatrix;
in vec3 position;
in vec2 uv;
#ifdef LIT
uniform vec3 sunDirection;
uniform vec3 sunColor;
uniform vec3 ambient;
in vec3 normal;
#endif
// Fade, haze, whether the ship is beyond the far plane, and its draw scale.
in vec4 look;
out vec2 vUv;
out vec3 vLight;
out float vFade;
out float vHaze;
out vec3 vDirection;

void main() {
  mat4 placed = modelMatrix * instanceMatrix;
  #ifdef LIT
    vec3 n = mat3(placed) * normal;
    n *= inversesqrt(max(dot(n, n), 1e-20));
    vLight = clamp(ambient + max(dot(n, -sunDirection), 0.0) * sunColor, 0.0, 1.0);
  #else
    vLight = vec3(1.0);
  #endif
  vUv = uv;
  vFade = look.x;
  vHaze = look.y;
  vec4 world = placed * vec4(position, 1.0);
  vDirection = world.xyz - cameraPosition;
  gl_Position = projectionMatrix * viewMatrix * world;
  if (look.z > 0.5) {
    // Enhanced scales distant ships toward the eye. Keep their original
    // depth order just inside the far plane, behind other distant scenery.
    float distanceToEye = length(vDirection) / max(look.w, 1e-6);
    float ratio = clamp(reach / max(distanceToEye, 1e-6), 0.0, 1.0);
    gl_Position.z = gl_Position.w * (0.999999 - 9e-6 * ratio);
  }
}
