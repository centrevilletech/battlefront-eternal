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
  in vec3 iPosition;
  in vec4 iColor;
  in vec4 iShape; // half size, rotation, streak length, shape
  in vec3 iAxis; // streak direction, or the flat quad's first axis
  in vec3 iAxis2; // the flat quad's second axis; x is a streak's tail width
  in vec4 iFrame; // flipbook cell: uv offset, uv scale

  out vec2 vUv;
  out vec4 vColor;
  out float vDepth;
  out float vSoftDistance;
  void main() {
    vUv = vec2(0.0);
    vColor = vec4(0.0);
    vDepth = 0.0;
    vSoftDistance = 0.0;
    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
    bool dome = iShape.w >= 4.0;
    float shape = dome ? iShape.w - 4.0 : iShape.w;
    vColor = iColor;
    // Keep flat decals/shockwaves attached; soften volumetric sprites only.
    vSoftDistance = shape > 1.5 ? 0.0 : clamp(iShape.x * 0.6, 0.04, 0.6);
    float size = iShape.x;
    vec2 uv = corner * 0.5 + 0.5;
    vec4 mv = vec4(0.0, 0.0, 0.0, 1.0);
    if (shape > 1.5) {
      vec3 p = iPosition + iAxis * (corner.x * size) + iAxis2 * (corner.y * size);
      mv = modelViewMatrix * vec4(p, 1.0);
    } else if (shape > 0.5) {
      float head = corner.y * 0.5 + 0.5;
      vec3 dirRaw = iAxis + vec3(0.0, 1e-6, 0.0);
      float dirLen = length(dirRaw);
      vec3 dir = dirLen > 0.0 ? dirRaw / dirLen : vec3(0.0, 1.0, 0.0);
      mv = modelViewMatrix * vec4(iPosition - dir * ((1.0 - head) * iShape.z), 1.0);
      vec3 alongRaw = (modelViewMatrix * vec4(dir, 0.0)).xyz;
      float alongLen = length(alongRaw);
      vec3 along = alongLen > 1e-6 ? alongRaw / alongLen : vec3(0.0, 0.0, -1.0);
      float mvLen = length(mv.xyz);
      vec3 viewDir = mvLen > 1e-6 ? mv.xyz / mvLen : vec3(0.0, 0.0, -1.0);
      vec3 sideRaw = cross(along, viewDir) + vec3(1e-6, 0.0, 0.0);
      float sideLen = length(sideRaw);
      vec3 side = sideLen > 0.0 ? sideRaw / sideLen : vec3(1.0, 0.0, 0.0);
      mv.xyz += side * corner.x * size * mix(iAxis2.x, 1.0, head);
      uv = vec2(1.0 - head, corner.x * 0.5 + 0.5);
    } else {
      mv = modelViewMatrix * vec4(iPosition, 1.0);
      float c = cos(iShape.y);
      float s = sin(iShape.y);
      mv.xy += vec2(c * corner.x - s * corner.y, s * corner.x + c * corner.y) * size;
    }
    vUv = iFrame.xy + uv * iFrame.zw;
    vDepth = -mv.z;
    gl_Position = projectionMatrix * mv;
    // Draw against the clear depth behind opaque scenery, outside the near scene's fade.
    if (dome) {
      gl_Position.z = gl_Position.w;
      vSoftDistance = 0.0;
      vDepth = 0.0;
    }
    if (gl_Position == vec4(0.0)) {
      gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
    }
  }
