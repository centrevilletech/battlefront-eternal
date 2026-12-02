#version 300 es
precision highp float;
// The frame's values are declared from here on (the fragment stage reads the camera).
uniform mat4 viewMatrix;
in vec3 position;
in vec2 uv;
out vec2 vUv;
void main() {
  vUv = uv;
  gl_Position = vec4(position.xy, 0.0, 1.0);
}
