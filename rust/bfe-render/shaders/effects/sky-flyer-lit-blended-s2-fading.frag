#version 300 es

layout(location = 0) out highp vec4 pc_fragColor;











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
#define SHADER_NAME sky-flyer
#define LIT 
#define BLENDED 
#define DOUBLE_SIDED
uniform mat4 viewMatrix;
uniform vec3 cameraPosition;
uniform bool isOrthographic;
vec4 LinearTransferOETF( in vec4 value ) {
	return value;
}
vec4 sRGBTransferEOTF( in vec4 value ) {
	return vec4( mix( pow( value.rgb * 0.9478672986 + vec3( 0.0521327014 ), vec3( 2.4 ) ), value.rgb * 0.0773993808, vec3( lessThanEqual( value.rgb, vec3( 0.04045 ) ) ) ), value.a );
}
vec4 sRGBTransferOETF( in vec4 value ) {
	return vec4( mix( pow( value.rgb, vec3( 0.41666 ) ) * 1.055 - vec3( 0.055 ), value.rgb * 12.92, vec3( lessThanEqual( value.rgb, vec3( 0.0031308 ) ) ) ), value.a );
}
vec4 linearToOutputTexel( vec4 value ) {
	return LinearTransferOETF( vec4( value.rgb * mat3( 1.0000,-0.0000,-0.0000,-0.0000,1.0000,0.0000,0.0000,0.0000,1.0000 ), value.a ) );
}
float luminance( const in vec3 rgb ) {
	const vec3 weights = vec3( 0.2126, 0.7152, 0.0722 );
	return dot( weights, rgb );
}


  uniform sampler2D map;
  uniform samplerCube skyProbe;
  in vec2 vUv;
  in vec3 vLight;
  in float vFade;
  in float vHaze;
  in vec3 vDirection;
  void main() {
    vec4 texel = texture(map, vUv);
    #ifdef ALPHA_TEST
      if (texel.a * 255.0 <= 127.0) discard;
    #endif
    float alpha = vFade;
    #ifdef BLENDED
      alpha *= texel.a;
    #endif
    if (alpha <= 0.0) discard;
    vec3 color = texel.rgb * vLight;
    // Enhanced, far off and low: the sky behind it, softened.
    if (vHaze > 0.0) color = mix(color, texture(skyProbe, normalize(vDirection), 2.0).rgb, vHaze);
    #ifdef ADDITIVE
      pc_fragColor = vec4(color * alpha, 1.0);
    #else
      pc_fragColor = vec4(color, alpha);
    #endif
  }
