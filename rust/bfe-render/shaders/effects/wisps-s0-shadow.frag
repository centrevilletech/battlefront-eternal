#version 300 es
highp float bfeSquare( highp float a ) { return a * a; }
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
#define SHADER_NAME 
#define USE_SHADOWMAP
#define SHADOWMAP_TYPE_PCF_SOFT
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


      uniform sampler2D map,sceneDepth;uniform float wispTime,hasDepth;uniform vec2 depthResolution,cameraRange;
      uniform vec4 wakes[8],motion[8];in vec2 vUv;in vec3 world;in float alpha,depth,turn;
      void main(){
        vec2 p=vUv-.5;vec2 uv=mat2(cos(turn),-sin(turn),sin(turn),cos(turn))*p+.5;
        vec4 smoke=texture(map,clamp(uv,0.,1.));
        float a=smoke.a*alpha*(1.-smoothstep(.12,.25,dot(p,p)));
        for(int j=0;j<8;j++){
          float age=wispTime-wakes[j].w;if(age>=0.&&age<2.){
            vec3 d=world-wakes[j].xyz-motion[j].xyz*age*.18;d.y-=clamp(d.y,.15,1.65);
            a*=1.-clamp(exp(-dot(d,d)/bfeSquare(.55+age*.42))*motion[j].w*exp(-age*1.8)*.94,0.,.98);
          }
        }
        if(hasDepth>.5){float z=texture(sceneDepth,gl_FragCoord.xy/depthResolution).r;
          float surface=cameraRange.x*cameraRange.y/(cameraRange.y-z*(cameraRange.y-cameraRange.x));a*=smoothstep(0.,.35,surface-depth);}
        if(a<.002)discard;pc_fragColor=vec4(mix(vec3(.38,.44,.51),vec3(.82,.87,.92),smoke.r),a);
      }