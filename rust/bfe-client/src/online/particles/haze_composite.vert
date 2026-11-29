#version 300 es
precision highp float;
// The part of the screen the frame's heat haze covers, as one quad.
uniform vec2 hazeSettings;
in vec2 corner;
in vec4 iRect; // clip space: left, bottom, right, top
out vec2 vScreen;

void main() {
    vec2 at = mix(iRect.xy, iRect.zw, corner * 0.5 + 0.5);
    vScreen = at * 0.5 + 0.5;
    gl_Position = vec4(at, 0.0, 1.0);
}
