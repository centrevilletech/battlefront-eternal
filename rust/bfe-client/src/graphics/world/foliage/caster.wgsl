// Reuse sun.wgsl's projection, regional caster bounds and double-sided
// cutout fragment. Its material threshold is .5, twice foliage's .25.
@vertex
fn card_shadow(v: Card) -> Caster {
    let posed = pose(v, placement(v.id), head);
    let world = vec4f(posed.world, 1.);
    var local = vec3f(0.);
    if projection.extent.w > 0. { local = (projection.inverse * world).xyz; }
    let alpha = v.color.a * posed.fade;
    let clip = select(projection.matrix * world, outside_clip, alpha <= card_cutoff);
    return Caster(clip, v.uv, 2. * alpha, local, 0u);
}
