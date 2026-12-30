#version 300 es




precision highp float;
	precision highp int;
	precision highp sampler2D;
	precision highp samplerCube;
	precision highp sampler3D;
	precision highp sampler2DArray;
	precision highp sampler2DShadow;
	precision highp samplerCubeShadow;
	precision highp sampler2DArrayShadow;
	precision highp isampler2D;
	precision highp isampler3D;
	precision highp isamplerCube;
	precision highp isampler2DArray;
	precision highp usampler2D;
	precision highp usampler3D;
	precision highp usamplerCube;
	precision highp usampler2DArray;
	
#define HIGH_PRECISION
#define SHADER_TYPE ShaderMaterial
#define SHADER_NAME 
#define DOUBLE_SIDED
#define USE_SHADOWMAP
#define SHADOWMAP_TYPE_PCF_SOFT
uniform mat4 modelMatrix;
uniform mat4 modelViewMatrix;
uniform mat4 projectionMatrix;
uniform mat4 viewMatrix;
uniform mat3 normalMatrix;
uniform vec3 cameraPosition;
uniform bool isOrthographic;
#ifdef USE_INSTANCING
	in mat4 instanceMatrix;
#endif
#ifdef USE_INSTANCING_COLOR
	in vec3 instanceColor;
#endif
#ifdef USE_INSTANCING_MORPH
	uniform sampler2D morphTexture;
#endif
in vec3 position;
in vec3 normal;
in vec2 uv;
#ifdef USE_UV1
	in vec2 uv1;
#endif
#ifdef USE_UV2
	in vec2 uv2;
#endif
#ifdef USE_UV3
	in vec2 uv3;
#endif
#ifdef USE_TANGENT
	in vec4 tangent;
#endif
#if defined( USE_COLOR_ALPHA )
	in vec4 color;
#elif defined( USE_COLOR )
	in vec3 color;
#endif
#ifdef USE_SKINNING
	in vec4 skinIndex;
	in vec4 skinWeight;
#endif


  in vec2 corner;
  uniform sampler2D flakes, boxes;
  uniform int flakeCount;
  uniform float size;
  uniform vec3 cameraRight, cameraUp;
  out vec2 vUv;
  out vec3 vWorld;
  out float vAlpha, vDepth, vStreak;
  void main() {
    int flake = gl_InstanceID % flakeCount, cell = gl_InstanceID / flakeCount;
    vec4 at = texelFetch(flakes, ivec2(flake, 0), 0), spin = texelFetch(flakes, ivec2(flake, 1), 0);
    vec4 box = texelFetch(boxes, ivec2(cell, 0), 0);
    vec3 center = box.xyz + (at.xyz - 0.5) * 5.0;
    float angle = spin.x * 6.2831853, c = cos(angle), s = sin(angle);
    vec2 turned = vec2(c * corner.x - s * corner.y, s * corner.x + c * corner.y);
    vWorld = center + (cameraRight * turned.x + cameraUp * turned.y) * size;
    // A raindrop: a streak along its motion relative to the eye (the row's last
    // three values), running back from the drop. A flake has none.
    vec3 motion = spin.yzw;
    vStreak = step(1e-6, dot(motion, motion));
    if (vStreak > 0.5) {
      vec2 along = (mat3(viewMatrix) * motion).xy;
      vec2 side = along * inversesqrt(max(dot(along, along), 1e-8));
      vec3 across = cameraRight * -side.y + cameraUp * side.x;
      vWorld = center + across * (corner.x * size) - motion * (0.5 - 0.5 * corner.y);
    }
    vec4 view = viewMatrix * vec4(vWorld, 1.0);
    vUv = corner * 0.5 + 0.5;
    vAlpha = at.w * box.w;
    vDepth = -view.z;
    gl_Position = projectionMatrix * view;
  }
