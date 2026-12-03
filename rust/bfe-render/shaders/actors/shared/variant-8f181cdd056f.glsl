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


  uniform float fabricTime;
  in vec2 fabricAnchor;
  float fabricOffset(vec3 p) {
    float loose = clamp((fabricAnchor.x - p.y) / fabricAnchor.y, 0.0, 1.0);
    float wave = sin(p.y * 1.7 + p.x * 0.23 + p.z * 0.19 - fabricTime * 2.1);
    wave += 0.3 * sin(p.y * 3.9 + p.x * 0.41 - fabricTime * 3.7);
    return 0.13 * loose * loose * wave;
  }
  vec3 fabricGradient(vec3 p) {
    const float e = 0.01;
    return vec3(
      fabricOffset(p + vec3(e,0,0)) - fabricOffset(p - vec3(e,0,0)),
      fabricOffset(p + vec3(0,e,0)) - fabricOffset(p - vec3(0,e,0)),
      fabricOffset(p + vec3(0,0,e)) - fabricOffset(p - vec3(0,0,e))
    ) / (2.0 * e);
  }
