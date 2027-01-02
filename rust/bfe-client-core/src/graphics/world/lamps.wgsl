// Reconstructed fixtures are independent of the scene and view point-light
// lists. A flat slot comes from the posed part or the actual prop instance.
struct LampEmitter {
    sphere: vec4f,
    color: vec4f,
}
struct LampSelection {
    ids: vec4u,
    brightness: f32,
    world: u32,
    padding: vec2u,
}
@group(3) @binding(0) var<storage, read> lamp_emitters: array<LampEmitter>;
@group(3) @binding(1) var<storage, read> lamp_selections: array<LampSelection>;

fn lamp_energy(ids: vec4u, position: vec3f, normal: vec3f) -> vec3f {
    var sum = vec3f(0.);
    let count = arrayLength(&lamp_emitters);
    for (var i = 0u; i < 4u; i++) {
        let id = ids[i];
        if id == 0u { break; }
        if id > count { continue; }
        let source = lamp_emitters[id - 1u];
        let delta = source.sphere.xyz - position;
        let d2 = dot(delta, delta);
        let radius = max(source.sphere.w, .001);
        if d2 >= radius * radius { continue; }
        let reach = 1. - d2 / (radius * radius);
        let incidence = max(dot(normal, delta * inverseSqrt(max(d2, .0001))), 0.);
        sum += source.color.rgb * reach * reach * incidence;
    }
    return sum;
}

// Returns tinted diffuse light, before the albedo, specular and fog.
// An empty row preserves the ordinary world pipeline's lighting exactly.
fn lamp_diffuse(slot: u32, p: vec3f, n: vec3f, light: vec3f, tint: vec3f,
                extended: bool, moving: bool) -> vec3f {
    if slot < arrayLength(&lamp_selections) {
        let picked = lamp_selections[slot];
        if picked.ids.x != 0u {
            let lamp = lamp_energy(picked.ids, p, n);
            if extended && picked.world != 0u {
                let sum = light + lamp;
                return sum / max(1., peak(sum)) * tint;
            }
            let base = clamp(light * tint, vec3f(0.), vec3f(1.));
            return clamp(base * picked.brightness + lamp * tint, vec3f(0.), vec3f(1.));
        }
    }
    if extended && !moving { return light / max(1., peak(light)) * tint; }
    return light * tint;
}
