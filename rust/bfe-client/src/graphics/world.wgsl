struct Surface {
    // Sky, lighting mode, alpha threshold and number of terrain layers.
    flags: vec4f,
    // XY detail repeat, or YZ atlas width and frame rate for animated models.
    model_uv: vec4f,
    frequency1: vec4f,
    // Peak 2004 baked light or 2005 painted mean, and the flat-ground flag.
    baked: vec4f,
    // Detail texture, painted weights, bump texture, additive blend.
    maps: vec4f,
    // Visible side, original posed winding, terrain overview present.
    // W is -1 for a fading solid, 0 for a solid, 1 for an authored blend.
    raster: vec4f,
    // Phong exponent, RGB strength, then UV speed in texture repeats/sec.
    // scroll.z selects fragment (0), vertex (1) or disabled (2) points.
    // scroll.w bit 0 selects the reflection atlas, bit 1 constant gloss.
    specular: vec4f,
    scroll: vec4f,
    tiles: array<vec4f, 8>,
}
@group(1) @binding(0) var<uniform> surface: Surface;
@group(1) @binding(1) var repeat_sampler: sampler;
@group(1) @binding(2) var albedo: texture_2d<f32>;
@group(1) @binding(3) var layer1: texture_2d<f32>;
@group(1) @binding(4) var layer2: texture_2d<f32>;
@group(1) @binding(5) var layer3: texture_2d<f32>;
@group(1) @binding(6) var layer4: texture_2d<f32>;
@group(1) @binding(7) var layer5: texture_2d<f32>;
@group(1) @binding(8) var layer6: texture_2d<f32>;
@group(1) @binding(9) var layer7: texture_2d<f32>;
@group(1) @binding(10) var detail_map: texture_2d<f32>;
@group(1) @binding(11) var bump_or_overview: texture_2d<f32>;

struct Interpolated {
    @builtin(position) position: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) color: vec4f,
    @location(4) weights0: vec4f,
    @location(5) weights1: vec4f,
    @location(6) current: vec4f,
    @location(7) previous: vec4f,
    @location(8) @interpolate(flat) moving: u32,
    @location(9) @interpolate(flat) mirrored: u32,
    @location(10) piece: vec4f,
    @location(11) @interpolate(flat) heat: vec4f,
    @location(12) @interpolate(flat) tear: vec4f,
    @location(13) @interpolate(flat) lamp_slot: u32,
    @location(14) detail_uv: vec2f,
}
struct Geometry {
    @location(0) position: vec3f, @location(1) normal: vec3f,
    @location(2) uv: vec2f, @location(3) color: vec4f,
    @location(4) weights0: vec4f, @location(5) weights1: vec4f,
    @location(6) x: vec4f, @location(7) y: vec4f,
    @location(8) z: vec4f, @location(9) translation: vec4f,
}
@vertex fn vertex(v: Geometry, @builtin(instance_index) instance: u32,
    @location(10) old_x: vec4f, @location(11) old_y: vec4f, @location(12) old_z: vec4f,
    @location(13) state: vec4f) -> Interpolated {
    let placed = state.w > .5;
    var out = project(v, v.position, select(0u, 2u, placed));
    if !placed && surface.flags.w == 0. { out.weights0.x = tree_selected(v.weights0); }
    if placed {
        // The same batch can contain both nearby and distant ship sections.
        // Reject an entire instance before it can write depth or motion.
        if select(state.x, state.y, camera.effects.y > .5) < .5 {
            out.position = vec4f(2., 2., 2., 1.);
            return out;
        }
        let p = vec4f(v.position, 1.);
        let old = vec4f(dot(p, old_x), dot(p, old_y), dot(p, old_z), 1.);
        out.previous = camera.previous_projection * camera.previous_view * old;
        out.weights1.w = state.z;
        // Both codes are placed parts. Keep the record's receive bit
        // independent of whether this part casts a shadow.
        out.moving = select(3u, 2u, state.w > 1.5);
    }
    if out.lamp_slot != 0u { out.lamp_slot += instance; }
    return out;
}
// GL's distant ship pass still draws the ordinary actor programs with
// the camera lights and map light grid. Only distant scenery omits them.
fn point_light_pass(moving: u32) -> bool {
    return moving != 0u || camera.effects.y < .5;
}

fn project(v: Geometry, last: vec3f, moving: u32) -> Interpolated {
    let x = v.x;
    let y = v.y;
    let z = v.z;
    let translation = v.translation;
    let model = mat4x4f(x, y, z, translation);
    let world = model * vec4f(v.position, 1.);
    var old = model * vec4f(last, 1.);
    var center = world;
    var uv = v.uv - surface.scroll.xy * camera.eye_time.w;
    var detail_uv = v.uv * surface.model_uv.xy;
    if surface.model_uv.z > 0. {
        let width = surface.model_uv.y;
        let frame = floor(camera.eye_time.w * surface.model_uv.z) % (width * width);
        // The mesh already addresses its starting cell, including any phase.
        uv += vec2f(frame % width, floor(frame / width)) / width;
        detail_uv = v.uv;
    }
    if surface.flags.x != 0. {
        // Sky meshes carry the vertical follow fraction, fixed height and
        // layer scroll in the vertex colour, and their colour in weights0.
        var eye = camera.eye_time.xyz;
        var previous_eye = camera.previous_eye.xyz;
        // Reflected skies follow the reflected eye at every height.
        if camera.effects.z >= 0. {
            eye.y = mix(v.color.y, eye.y, v.color.x);
            previous_eye.y = mix(v.color.y, previous_eye.y, v.color.x);
        }
        center = vec4f(world.xyz + eye, 1.);
        old = vec4f(old.xyz + previous_eye, 1.);
        uv -= v.color.zw * camera.eye_time.w;
    }
    let current = camera.projection * camera.view * center;
    let previous = camera.previous_projection * camera.previous_view * old;
    var clip = current + vec4f(camera.sample_offset.xy * current.w, 0., 0.);
    clip.z = select((clip.z + clip.w) * .5, clip.w, surface.flags.x != 0.);
    let scale = max(vec3f(dot(x.xyz, x.xyz), dot(y.xyz, y.xyz), dot(z.xyz, z.xyz)), vec3f(1e-8));
    let n = (model * vec4f(v.normal / scale, 0.)).xyz;
    let mirrored = select(0u, 1u, dot(cross(x.xyz, y.xyz), z.xyz) < 0.);
    var out = Interpolated(clip, world.xyz, n, uv, v.color, v.weights0, v.weights1,
        current, previous, moving, mirrored, vec4f(0., 0., 0., -1.), vec4f(0.), vec4f(0.),
        pack4x8unorm(v.weights1), detail_uv);
    if surface.flags.x != 0. { out.color = v.weights0; }
    if moving != 0u {
        // Live normals were normalized after skinning. Do the same for
        // placed parts before interpolation and before vertex point lights.
        if moving == 2u {
            let d2 = dot(n, n);
            out.normal = select(vec3f(0., 1., 0.), n * inverseSqrt(max(d2, 1e-10)), d2 > 1e-10);
        }
        // The 2004 actor program interpolates positive sun incidence.
        // Baked actors use these same lanes for their vertex point light.
        out.weights1 = vec4f(max(0., dot(out.normal, -camera.sun.xyz)), 0., 0., 1.);
        if moving == 1u && (out.lamp_slot & 0x80000000u) != 0u {
            // pose::lamp_or_gain stores an unselected draw's gain here.
            out.weights1.w = bitcast<f32>(out.lamp_slot & 0x7fffffffu);
            out.lamp_slot = 0u;
        }
    }
    if surface.flags.w == 0. && surface.scroll.z == 1. && point_light_pass(moving) {
        // The original map bakes the light footprint across each triangle.
        // Keep the lamp slot flat, then reuse the non-terrain weight varying.
        let normal = out.normal * inverseSqrt(max(dot(out.normal, out.normal), 1e-8));
        out.weights1 = vec4f(dynamic_lights(world.xyz, normal), out.weights1.w);
    }
    return out;
}

// A material with a bump texture stores gloss in the normal map's alpha.
// It remains valid even where the UVs cannot define a tangent frame.
fn surface_normal(v: Interpolated, geometry: vec3f, alpha: f32) -> vec4f {
    let n = geometry * inverseSqrt(max(dot(geometry, geometry), 1e-8));
    if surface.maps.z == 0. || camera.sun.w < .5 { return vec4f(n, alpha); }
    let px = dpdx(v.world);
    let py = dpdy(v.world);
    let tx = dpdx(v.uv);
    let ty = dpdy(v.uv);
    let scale = exp2(camera.sample_offset.z);
    let sample = textureSampleGrad(bump_or_overview, repeat_sampler, v.uv, tx * scale, ty * scale);
    let bump = sample.xyz * 2. - 1.;
    if v.moving != 0u && map_lights.metadata.y > 0. {
        // Actor shaders use a cotangent frame with a common scale for
        // both axes. The reference framebuffer's Y axis points upward.
        let p = cross(-py, n);
        let q = cross(n, px);
        let t = p * tx.x - q * ty.x;
        let b = p * tx.y - q * ty.y;
        let m = max(dot(t, t), dot(b, b));
        if m <= 1e-10 || abs(tx.x * ty.y - ty.x * tx.y) <= 1e-12 { return vec4f(n, sample.a); }
        let normal = (t * bump.x + b * bump.y) * inverseSqrt(m) + n * bump.z;
        if dot(normal, normal) <= 1e-8 { return vec4f(n, sample.a); }
        return vec4f(normalize(normal), sample.a);
    }
    let determinant = tx.x * ty.y - ty.x * tx.y;
    let t = px * ty.y - py * tx.y;
    let b = py * tx.x - px * ty.x;
    if determinant == 0. || min(dot(t, t), dot(b, b)) < 1e-24 { return vec4f(n, sample.a); }
    let normal = n * bump.z + sign(determinant) * (normalize(t) * bump.x + normalize(b) * bump.y);
    return vec4f(normal * inverseSqrt(max(dot(normal, normal), 1e-8)), sample.a);
}

// Match ext-actor.frag. The six FACE tiles are +X, -X, +Y, -Y, +Z, -Z.
// Clamp to texel centers so bilinear filtering never crosses into a neighbor.
fn environment_color(r: vec3f) -> vec3f {
    let a = abs(r);
    var tile: vec2f;
    var st: vec2f;
    if a.x >= max(a.y, a.z) {
        tile = select(vec2f(1., 0.), vec2f(0.), r.x >= 0.);
        st = vec2f(select(r.z, -r.z, r.x >= 0.), -r.y) / max(a.x, 1e-8);
    } else if a.y >= a.z {
        tile = select(vec2f(0., 1.), vec2f(2., 0.), r.y >= 0.);
        st = vec2f(r.x, select(-r.z, r.z, r.y >= 0.)) / a.y;
    } else {
        tile = select(vec2f(2., 1.), vec2f(1.), r.z >= 0.);
        st = vec2f(select(-r.x, r.x, r.z >= 0.), -r.y) / a.z;
    }
    let edge = 1.5 / f32(textureDimensions(layer1, 0).x);
    let uv = (tile + clamp(st * .5 + .5, vec2f(edge), vec2f(1. - edge))) / vec2f(3., 2.);
    return textureSampleLevel(layer1, repeat_sampler, uv, 0.).rgb;
}

// The specular lobe is independent of the diffuse albedo, tint and
// incidence. It uses the eye of this pass, including distant and VR views.
fn highlight(p: vec3f, normal: vec4f, sun: f32, back: f32,
             region_dir: vec3f, region_color: vec3f) -> vec3f {
    let delta = camera.eye_time.xyz - p;
    let eye = delta * inverseSqrt(max(dot(delta, delta), 1e-10));
    let power = surface.specular.x;
    var result: vec3f;
    if (u32(surface.scroll.w) & 1u) != 0u {
        result = environment_color(reflect(-eye, normal.xyz));
    } else {
        let s = pow(saturate(dot(reflect(camera.sun.xyz, normal.xyz), eye)), power);
        result = camera.sunlight.rgb * (s * sun);
    }
    if map_lights.back_direction.w > .5 && map_lights.back_color.w > 0. {
        let b = pow(saturate(dot(reflect(map_lights.back_direction.xyz, normal.xyz), eye)), power);
        result += map_lights.back_color.rgb * (b * back * map_lights.back_color.w);
    }
    if any(region_color > vec3f(0.)) {
        let r = pow(saturate(dot(reflect(region_dir, normal.xyz), eye)), power);
        result += region_color * r;
    }
    return result * surface.specular.yzw * normal.w;
}

// Port of effects/sky-stars. Project the dome direction onto a cube face
// once for all three grids. Each grid sizes its stars in screen pixels.
fn star_hash(seed: vec3f) -> vec3f {
    var p = fract(seed * vec3f(.1031, .1030, .0973));
    p += dot(p, p.yxz + 33.33);
    return fract((p.xxy + p.yxx) * p.zyx);
}

fn star_layer(uv: vec2f, face: f32, scale: f32, threshold: f32, intensity: f32) -> vec3f {
    let grid = uv * scale;
    let px = max(length(fwidth(grid)), .02);
    let h = star_hash(vec3f(floor(grid), face + scale * .07));
    if h.z < threshold { return vec3f(0.); }
    let center = .2 + .6 * h.xy;
    let dist = length(fract(grid) - center);
    let radius = mix(.05, .13, fract(h.z * 37.1)) + px * .55;
    let core = 1. - smoothstep(0., radius, dist);
    let bright = pow((h.z - threshold) / (1. - threshold), 1.6) * intensity;
    let tint = mix(vec3f(.75, .86, 1.), vec3f(1., .93, .80), fract(h.x * 19.3));
    return tint * (core * core * bright);
}

fn star_field(dir: vec3f) -> vec3f {
    let a = abs(dir);
    var uv: vec2f;
    var face: f32;
    if a.x >= a.y && a.x >= a.z {
        uv = dir.yz / a.x;
        face = select(1., 0., dir.x > 0.);
    } else if a.y >= a.x && a.y >= a.z {
        uv = dir.xz / a.y;
        face = select(3., 2., dir.y > 0.);
    } else {
        uv = dir.xy / a.z;
        face = select(5., 4., dir.z > 0.);
    }
    return star_layer(uv, face, 95., .986, 1.25)
         + star_layer(uv, face, 185., .978, .82)
         + star_layer(uv, face, 320., .968, .48);
}

struct Pixel {
    @location(0) color: vec4f,
    @location(1) velocity: vec2f,
}

fn near_weight(v: Interpolated, depth: f32) -> f32 {
    let range = select(camera.fade_resolution.xy, camera.effects.zw, v.moving != 0u);
    if range.y <= 0. || range.y <= range.x { return 1.; }
    var weight = (range.y - depth) / max(1., range.y - range.x);
    let reach = shadows.ground_reach;
    if surface.flags.w > 0. && reach.w > 0. && range.y > reach.w {
        // A longer user view distance extends the playable area. Outside
        // it retain the authored edge and the width of its transition.
        let distance_xz = distance(v.world.xz, reach.xy);
        let end = mix(range.y, reach.w, smoothstep(reach.z, reach.z + 80., distance_xz));
        weight = min(weight, (end - depth) / max(1., end * (1. - range.x / range.y)));
    }
    return clamp(weight, 0., 1.);
}

// Both actor programs cap the tinted base before gain. A fixture adds
// tinted light independently, even when the base has been dimmed to zero.
fn actor_diffuse(v: Interpolated, n: vec3f, light: vec3f, tint: vec3f) -> vec3f {
    var gain = v.weights1.w;
    var lamp = vec3f(0.);
    if v.lamp_slot != 0u && v.lamp_slot < arrayLength(&lamp_selections) {
        let picked = lamp_selections[v.lamp_slot];
        if picked.ids.x != 0u {
            // Live rows hold gain here. Placed rows use the instance pulse.
            gain *= picked.brightness;
            if camera.effects.y < .5 { lamp = lamp_energy(picked.ids, v.world, n); }
        }
    }
    let base = clamp(light * tint, vec3f(0.), vec3f(1.));
    return clamp(base * gain + lamp * tint, vec3f(0.), vec3f(1.));
}

fn to_horizon(v: Interpolated, color: vec3f, weight: f32) -> vec3f {
    if weight >= 1. { return color; }
    let distant = textureLoad(far_scene, vec2i(v.position.xy), 0);
    return mix(distant.rgb, color, weight);
}
override coverage_test: bool = false;
override opaque_near: bool = false;
override plain_model: bool = false;

fn velocity(v: Interpolated) -> vec2f {
    let now = v.current.xy / max(v.current.w, 1e-6);
    let then = v.previous.xy / max(v.previous.w, 1e-6);
    return select(vec2f(0.), (now - then) * vec2f(.5, -.5), v.previous.w > 0.);
}

fn model_texel(v: Interpolated) -> vec4f {
    let diffuse = textureSampleBias(albedo, repeat_sampler, v.uv, camera.sample_offset.z);
    if surface.maps.x == 0. { return diffuse; }
    let detail = textureSampleBias(detail_map, repeat_sampler, v.detail_uv, camera.sample_offset.z);
    return vec4f(diffuse.rgb * (2. * detail.rgb), diffuse.a);
}

// What a map's lightning leaves of its sky dome's light: all of it on every other map.
fn sky_light() -> f32 {
    return 1. - camera.fog_range_lights.w;
}

// Dome layers cover the whole screen and require no terrain or lighting.
@fragment
fn sky_fragment(v: Interpolated, @builtin(front_facing) ccw: bool) -> Pixel {
    let texel = model_texel(v);
    if surface.flags.y == 4. {
        return Pixel(vec4f(texel.rgb + star_field(normalize(v.world)), 1.), velocity(v));
    }
    let front = (ccw != (v.mirrored != 0u)) != (surface.raster.y > .5);
    if surface.raster.x < 2. && front != (surface.raster.x == 0.) { discard; }
    if texel.a < surface.flags.z { discard; }
    var sky = texel * v.color;
    sky = vec4f(sky.rgb * sky_light(), sky.a);
    return Pixel(vec4f(sky.rgb, select(1., sky.a, surface.flags.x > 1.5)), velocity(v));
}

@fragment
fn fragment(v: Interpolated, @builtin(front_facing) ccw: bool) -> Pixel {
    let motion = velocity(v);

    let horizon = textureDimensions(far_scene).x > 1u;
    let ground = !plain_model && (opaque_near || surface.flags.w > 0.);
    var distant = 0.;
    if ground { distant = overview_weight(v, horizon); }
    let dx = dpdx(v.uv);
    let dy = dpdy(v.uv);
    var texel: vec4f;
    if ground {
        texel = vec4f(1.);
        if camera.effects.y < .5 || surface.raster.z == 0. { texel = terrain(v); }
    } else {
        texel = model_texel(v);
    }
    // Instance matrices can change handedness within a batch. Actor
    // vertices are already posed, so their original parity is per draw.
    let front = (ccw != (v.mirrored != 0u)) != (surface.raster.y > .5);
    let side = surface.raster.x;
    let geo_normal = select(v.normal, -v.normal, !front && map_lights.metadata.y > 0.);
    var normal = surface_normal(v, geo_normal, texel.a);
    if surface.scroll.w >= 2. { normal.w = 1.; }
    let n = normal.xyz;
    // Use the actual triangle for the depth gradient, before any discard.
    let facet = cross(dpdx(v.world), dpdy(v.world));
    // Only cutout surfaces encode coverage in alpha. Opaque textures can
    // use the same channel for gloss, bump strength or emission.
    let base = v.color * texel;
    let fading = plain_model && !opaque_near && surface.raster.w < 0.;
    var coverage = 1.;
    if fading && surface.flags.z > 0. {
        // The retained actor program tests texture alpha alone. After
        // MSAA resolve it still smooths the edge but blends coverage once.
        if camera.ambient.w > 1. {
            let radius = .5 * max(.0001, fwidth(texel.a));
            coverage = smoothstep(.5 - radius, .5 + radius, texel.a);
        } else {
            coverage = select(0., 1., texel.a >= surface.flags.z);
        }
    } else if coverage_test && surface.flags.z > 0. {
        let radius = max(.0001, .5 * fwidth(base.a));
        coverage = smoothstep(surface.flags.z - radius, surface.flags.z + radius, base.a);
    }
    if !opaque_near {
        if side < 2. && front != (side == 0.) { discard; }
        // Additive sky layers share the additive surface pipeline.
        if surface.flags.x != 0. {
            if texel.a < surface.flags.z { discard; }
            let alpha = select(1., base.a, surface.flags.x > 1.5);
            return Pixel(vec4f(base.rgb * sky_light(), alpha), motion);
        }
        // Authored blends test the original texture before applying actor fade or tint.
        let mask_alpha = select(base.a, texel.a, surface.raster.w > .5);
        if (!coverage_test && !fading && mask_alpha < surface.flags.z) || coverage <= 0. { discard; }
        if fading { coverage *= v.color.a; }
        if v.moving == 0u && !ground && v.weights0.x > .5 &&
           tree_detail(v.position.xy, distance(v.world, camera.eye_time.xyz)) { discard; }
    }
    if surface.flags.y == 6. { return Pixel(vec4f(base.rgb, select(base.a, coverage, coverage_test)), motion); }
    // Use view depth for fog and the start of the distant scene. A radial
    // distance would give the two eyes different haze across a flat wall.
    let depth = -(camera.view * vec4f(v.world, 1.)).z;
    // Near surfaces dissolve into the fixed distant image. A translucent
    // overlay instead scales its coverage quadratically. Probe-only and
    // first-person passes have no distant image or actor fade.
    var opacity = select(base.a, coverage, coverage_test);
    var near_mix = 1.;
    if horizon || v.moving == 1u {
        let weight = near_weight(v, depth);
        // Fully faded solids still occlude water and particles behind the
        // ground. Leaving a hole in near depth can expose a buried lake.
        if weight <= 0. {
            if opaque_near || (horizon && surface.raster.w < .5) {
                return Pixel(vec4f(textureLoad(far_scene, vec2i(v.position.xy), 0).rgb, coverage), motion);
            }
            if !opaque_near { discard; }
        }
        if surface.raster.w > .5 {
            opacity *= weight * weight;
        } else if horizon {
            opacity = coverage;
            near_mix = weight;
        } else {
            opacity = coverage * weight;
        }
    }
    if !opaque_near && camera.effects.y > .5 && v.moving == 0u {
        var start = camera.sample_offset.w;
        if map_lights.local_meta.z > 0. { start = min(start, map_lights.local_meta.z); }
        // An extended near range still fades earlier outside the playable
        // terrain. Keep its far copy beneath the whole transition.
        let range = camera.fade_resolution.xy;
        let reach = shadows.ground_reach.w;
        if surface.flags.w > 0. && reach > 0. && range.y > reach {
            start = min(start, reach * range.x / range.y);
        }
        if start > 0. && depth < start { discard; }
    }
    var overview = vec3f(0.);
    if distant > 0. {
        overview = overview_color(v, dx, dy);
        if distant >= 1. { return Pixel(vec4f(to_horizon(v, overview, near_mix), coverage), motion); }
    }
    let additive = surface.maps.w > .5;
    let moving = v.moving != 0u;
    let gain = select(1., v.weights1.w, moving);
    let baked_tint = select(vec3f(1.), v.weights0.rgb, moving && v.weights0.w > .5);
    // Keep emission above display white until light bloom has sampled it.
    // Opaque 2005 surfaces mask the boost with their texture's alpha.
    if surface.flags.y == 2. || surface.flags.y == 3. {
        let a = select(texel.a, 1., surface.flags.y == 3.);
        let emission = base.rgb * baked_tint * (1. + a + a*a) * gain;
        let fogged = scene_fog(heated(v, emission), depth, v.world.y, additive);
        return Pixel(vec4f(to_horizon(v, fogged, near_mix), opacity), motion);
    }
    var light = vec3f(gain);
    var tint = v.color.rgb;
    var reflection = vec3f(0.);
    let glossy = surface.specular.x > 0. && normal.w > 0.;
    let lit = (surface.flags.y == 0. || surface.flags.y == 5.) && !ground;
    let baked = surface.flags.y == 7. && !ground;
    if lit || baked {
        let extended = map_lights.metadata.y > 0.;
        var point = vec3f(0.);
        if point_light_pass(v.moving) && surface.scroll.z < 1.5 {
            point = local_lights(v.world, n, moving);
            if surface.scroll.z == 1. {
                point += v.weights1.rgb;
            } else {
                var point_normal = n;
                if !extended {
                    point_normal = geo_normal * inverseSqrt(max(dot(geo_normal, geo_normal), 1e-8));
                }
                point += dynamic_lights(v.world, point_normal);
            }
        }
        if baked {
            let sum = v.color.rgb + point;
            if extended && !moving {
                light = sum / max(1., peak(sum));
            } else {
                light = clamp(sum, vec3f(0.), vec3f(1.));
            }
            light *= baked_tint * unit_shade(v.world) * gain;
            if glossy {
                reflection = highlight(v.world, normal, 1., 1., vec3f(0.), vec3f(0.));
            }
        } else {
            // The 2004 hemisphere is linear in the interpolated vertex
            // normal's Y. The extended shader instead uses the pixel normal.
            let classic = moving && !extended && !(surface.maps.z > .5 && camera.sun.w > .5);
            let hemi_y = select(n.y, v.normal.y, classic);
            let hemi = mix(camera.bottom.rgb, camera.top.rgb, hemi_y * .5 + .5);
            var ambient = camera.ambient.rgb;
            if extended || (moving && any(camera.top.rgb + camera.bottom.rgb > vec3f(0.))) {
                ambient = hemi;
            }
            if !extended && moving && surface.maps.z > .5 && camera.sun.w > .5 {
                ambient = camera.character.rgb;
            }
            // The 2004 actor look samples the body's surroundings. A 2005
            // registry actor publishes a neutral look for per-pixel regions.
            var sun_scale = 1.;
            if v.moving == 1u && v.weights0.w > .5 {
                sun_scale = v.weights0.x;
                ambient = mix(mix(ambient, vec3f(0.), v.weights0.y), vec3f(1.), v.weights0.z);
            }
            let receive = surface.flags.y != 5. && v.moving != 3u;
            let region = regional_light(v.world, n, ambient, moving, receive, facet);
            light = region.ambient + region.direct + point;
            // The map's secondary directional light has no cascade.
            let back = map_lights.back_direction;
            if back.w > .5 && dot(geo_normal, -back.xyz) > 0. {
                light += map_lights.back_color.rgb * max(0., dot(n, -back.xyz)) * region.scale.y;
            }
            let sun = select(max(0., dot(n, -camera.sun.xyz)), v.weights1.x, classic);
            let incidence = sun * region.scale.x * sun_scale;
            let facing = incidence > 0. && (classic || dot(geo_normal, -camera.sun.xyz) > 0.);
            if facing || glossy {
                var shadow = 1.;
                if receive && map_lights.metadata.z == 0. {
                    shadow = sunlight_at(v.world, facet);
                    if moving {
                        shadow = mix(shadow, 1., region.shade);
                    } else if extended {
                        let shade = select(0., region.shade, map_lights.terrain_light.x < .5);
                        let weight = mix(shade, 1., smooth_surface_weight(facet, v.normal));
                        if weight > 0. { shadow = mix(shadow, unit_shade(v.world), weight); }
                    }
                }
                if facing { light += camera.sunlight.rgb * (incidence * shadow); }
                if glossy {
                    reflection = highlight(v.world, normal, shadow * region.scale.x * sun_scale,
                        region.scale.y, region.spec_direction, region.spec_color);
                }
            }
            if moving {
                light = actor_diffuse(v, n, light, tint);
                tint = vec3f(1.);
            } else if camera.effects.y < .5 && v.lamp_slot != 0u {
                light = lamp_diffuse(v.lamp_slot, v.world, n, light, tint, extended, moving);
                tint = vec3f(1.);
            } else if extended {
                light /= max(1., peak(light));
            } else {
                light = clamp(light * tint, vec3f(0.), vec3f(1.));
                tint = vec3f(1.);
            }
        }
    }
    if ground {
        light = terrain_lighting(v, n, texel.rgb, facet);
    }
    let color = texel.rgb * select(tint, vec3f(1.), ground || baked) * light;
    let near = scene_fog(heated(v, color + reflection), depth, v.world.y, additive);
    return Pixel(vec4f(to_horizon(v, mix(near, overview, distant), near_mix), opacity), motion);
}
