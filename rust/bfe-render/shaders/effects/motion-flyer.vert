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
#define SHADER_NAME sky-flyer-motion
#define USE_INSTANCING
#define DOUBLE_SIDED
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


  uniform mat4 currentViewProjection;
  uniform mat4 previousViewProjection;
  uniform float still;
  in mat4 previousMatrix;
  in float shown;
  out vec4 vCurrent;
  out vec4 vPrevious;
  out float vShown;
  void main() {
    vec4 world = modelMatrix * instanceMatrix * vec4(position, 1.0);
    vCurrent = currentViewProjection * world;
    // A frame without flight (paused): where it was is where it is.
    vec4 before = still > 0.5 ? world : modelMatrix * previousMatrix * vec4(position, 1.0);
    vPrevious = previousViewProjection * before;
    vShown = shown;
    gl_Position = projectionMatrix * viewMatrix * world;
    gl_Position.z = 0.0;
  }
