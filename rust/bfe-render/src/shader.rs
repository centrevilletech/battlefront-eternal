// Programs made from the GLSL three.js compiled for a material, so they
// light exactly as three's do, with only where their inputs come from
// changed:
//
// - Every value the frame shares (camera, sun, ambient, fade, the frame's
//   point lights...) comes from one std140 uniform block, BfeFrame, written
//   once a frame, instead of a uniform call a value, a program and a frame.
// - Instanced programs (soldiers' bodies, the guns they hold) read what three
//   set per object (its matrices, light-region values, point lights) from a
//   row of an instance texture, one row an instance; a body's bones come
//   from one texture holding every drawn soldier's.
//
// The rest of three's source is left as it is: the same lighting code runs.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Vertex,
    Fragment,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    // One draw a mesh, model matrix the identity (the map's own meshes).
    World,
    // Instanced, one bone a vertex (RIGID_SKIN bodies).
    Skinned,
    // Instanced, no skin (a held gun).
    Rigid,
    // Three's GLSL as it is, every uniform its own: the pass that draws with
    // it sets each one (far.rs), the camera's too. For materials that keep
    // values of their own under a frame block member's name (a water's own
    // `time`).
    Plain,
    // One draw an object whose model matrix is the identity, which its
    // shader reads as modelViewMatrix (the effects' particle batches): the
    // view matrix, from the frame block.
    Effect,
    // The temporal upscaler's motion (a moving body's
    // proxy, the first-person view's locked mask), drawn by the motion pass
    // (motion.rs): instanced as Skinned and Rigid are, each instance's
    // matrices, bones' base and last frame's placement read from its row
    // (motion()); its programs read no frame block, the pass sets the
    // uniforms the frame shares (the projection, the view-projections now
    // and last frame, the depth range).
    Motion,
}

// BfeFrame's members as three declares them, in block order. Offsets are in
// floats (std140): see FRAME_OFFSETS.
pub const FRAME_MEMBERS: &[(&str, &str)] = &[
    ("projectionMatrix", "mat4"),
    ("viewMatrix", "mat4"),
    ("cameraPosition", "vec3"),
    ("time", "float"),
    ("sunDirection", "vec3"),
    ("bump", "float"),
    ("sunColor", "vec3"),
    ("shadowStrength", "float"),
    ("ambient", "vec3"),
    ("aaSamples", "float"),
    ("ambientTop", "vec3"),
    ("terrainShade", "float"),
    ("ambientBottom", "vec3"),
    ("farAaSamples", "float"),
    ("characterAmbient", "vec3"),
    ("cascadeNear", "float"),
    ("fogColor", "vec3"),
    ("cascadeFar", "float"),
    ("fade", "vec2"),
    ("resolution", "vec2"),
    ("fogRange", "vec2"),
];

pub const FRAME_OFFSETS: &[usize] = &[0, 16, 32, 35, 36, 39, 40, 43, 44, 47, 48, 51, 52, 55, 56, 59, 60, 63, 64, 66, 68];
pub const FRAME_LIGHT_COUNT: usize = 70;
pub const FRAME_LIGHTS: usize = 72;
pub const FRAME_FLOATS: usize = 72 + 4 * 32;
pub const MAX_LIGHTS: usize = 16;

const FRAME_BLOCK: &str = "layout(std140) uniform BfeFrame {
  mat4 projectionMatrix;
  mat4 viewMatrix;
  vec3 cameraPosition; float time;
  vec3 sunDirection; float bump;
  vec3 sunColor; float shadowStrength;
  vec3 ambient; float aaSamples;
  vec3 ambientTop; float terrainShade;
  vec3 ambientBottom; float farAaSamples;
  vec3 characterAmbient; float cascadeNear;
  vec3 fogColor; float cascadeFar;
  vec2 fade; vec2 resolution;
  vec2 fogRange; float bfeLightCount; float bfeFramePad;
  vec4 bfePointLights[32];
};
";

// Texels of an instance row (RGBA32F): the matrices three would have set,
// then the light region's values, the light count and bone base, then the
// indices of the frame's point lights that reach the instance, the bind
// matrix, then a material's own values the instance gives (EXTRAS).
pub const ROW_MODEL: usize = 0;
pub const ROW_MODEL_VIEW: usize = 4;
pub const ROW_NORMAL: usize = 8;
pub const ROW_BIND_INVERSE: usize = 11;
pub const ROW_LOOK: usize = 15;
pub const ROW_COUNTS: usize = 16;
pub const ROW_LIGHTS: usize = 17;
pub const ROW_BIND: usize = 21;
pub const ROW_EXTRA: usize = 25;
pub const ROW_EXTRA_TEXELS: usize = 5;
pub const ROW_TEXELS: usize = 32;

// A material's values an instanced program reads from its row when its
// source declares them (each instance's own, as three sets them per draw):
// name, type, texel (from ROW_EXTRA) and its components there. A zero
// material's scroll (a scrolling texture's speed), and the values a heated
// copy of one gives each object (heatMaterial: a
// dying droideka's body dissolving).
const EXTRAS: &[(&str, &str, usize, &str)] = &[
    ("scroll", "vec2", 0, "xy"),
    ("heat", "float", 1, "x"), ("heatBase", "float", 1, "y"), ("heatScale", "float", 1, "z"), ("soot", "float", 1, "w"),
    ("heatTear", "vec4", 2, ""), ("dissolve", "float", 3, "x"),
    // The arc caster's shock overlay on a struck body, in
    // the texels a heated body's values use: an overlay is never heated.
    ("shockTime", "float", 1, "x"), ("intensity", "float", 1, "y"), ("seed", "float", 1, "z"), ("inflate", "float", 1, "w"),
    ("color", "vec3", 2, "xyz"),
    // Placed prop specular [exponent, r, g, b], stored in texel 1 on non-heated extended props.
    ("bfeSpecular", "vec4", 1, ""),
    ("bfeConstantGloss", "bool", 2, "w"),
    ("bfeEnvironment", "float", 3, "x"),
    ("bfeModelUv", "vec3", 2, "xyz"),
    // How far a 2005 soldier near the camera has faded, body and all (0 for everything else).
    ("bfeFade", "float", 3, "w"),
];

// Extended lighting block (BfeLight2, binding 2): second global directional light,
// glow boost, the map's world-space light/shadow regions (e.g. hangar interiors)
// and its static local lights.
// Declared only by shaders with `#define EXTENDED_LIGHT`, leaving 2004 shaders untouched.
// Every region and every static local light of a 2005 world fits (the most any
// stock world has is 30 regions and 51 lights), so the block is filled once and
// nothing in it changes as the eye moves; a world with more carries the ones
// nearest the eye. A region's sphere (centre, radius) bounds it, its band
// included, so a pixel skips the regions far from it.
pub const MAX_LIGHT_REGIONS: usize = 32;
pub const MAX_LOCAL_LIGHTS: usize = 64;
pub const LIGHT2_BACK_DIR: usize = 0;
pub const LIGHT2_BACK_COLOR: usize = 4;
pub const LIGHT2_META: usize = 8;
pub const LIGHT2_REGION_INV: usize = 12;
pub const LIGHT2_REGION_HALF: usize = LIGHT2_REGION_INV + 16 * MAX_LIGHT_REGIONS;
pub const LIGHT2_REGION_AMB_TOP: usize = LIGHT2_REGION_HALF + 4 * MAX_LIGHT_REGIONS;
pub const LIGHT2_REGION_AMB_BOT: usize = LIGHT2_REGION_AMB_TOP + 4 * MAX_LIGHT_REGIONS;
pub const LIGHT2_REGION_DIR: usize = LIGHT2_REGION_AMB_BOT + 4 * MAX_LIGHT_REGIONS;
pub const LIGHT2_REGION_DIR_COL: usize = LIGHT2_REGION_DIR + 4 * MAX_LIGHT_REGIONS;
pub const LIGHT2_REGION_SPHERE: usize = LIGHT2_REGION_DIR_COL + 4 * MAX_LIGHT_REGIONS;
pub const LIGHT2_NEAR_FOG_COLOR: usize = LIGHT2_REGION_SPHERE + 4 * MAX_LIGHT_REGIONS;
pub const LIGHT2_NEAR_FOG_RANGE: usize = LIGHT2_NEAR_FOG_COLOR + 4;
pub const LIGHT2_TERRAIN_LIGHT: usize = LIGHT2_NEAR_FOG_RANGE + 4;
// The map's static local lights (points and spots): a count, then a sphere
// (position, range), a colour (rgb, outer cone cosine, -2 for a point) and a
// direction (xyz, inner cone cosine) a light. The meta's third value is the
// map's own near-scene start: the far image keeps drawing from there whatever the
// view distance (0: the frame's fade start).
pub const LIGHT2_LOCAL_META: usize = LIGHT2_TERRAIN_LIGHT + 4;
pub const LIGHT2_LOCAL_SPHERE: usize = LIGHT2_LOCAL_META + 4;
pub const LIGHT2_LOCAL_COLOR: usize = LIGHT2_LOCAL_SPHERE + 4 * MAX_LOCAL_LIGHTS;
pub const LIGHT2_LOCAL_DIR: usize = LIGHT2_LOCAL_COLOR + 4 * MAX_LOCAL_LIGHTS;
// Which of those lights, and which of the shade regions above, can reach each
// square of the ground: for each, a grid over their footprints (origin x and
// z, cells a metre, cells a side, 0 for no grid) and each cell's run (first *
// 128 + count) in one shared index list (slots, in slot order). A pixel then
// tries the few of its cell instead of every one the map has (see
// `pack_light_grids`).
pub const LOCAL_GRID_SIDE: usize = 16;
pub const LOCAL_GRID_ENTRIES: usize = 768;
pub const LIGHT2_LOCAL_GRID: usize = LIGHT2_LOCAL_DIR + 4 * MAX_LOCAL_LIGHTS;
pub const LIGHT2_LOCAL_CELLS: usize = LIGHT2_LOCAL_GRID + 4;
pub const LIGHT2_REGION_GRID: usize = LIGHT2_LOCAL_CELLS + LOCAL_GRID_SIDE * LOCAL_GRID_SIDE;
pub const LIGHT2_REGION_CELLS: usize = LIGHT2_REGION_GRID + 4;
pub const LIGHT2_LOCAL_INDEX: usize = LIGHT2_REGION_CELLS + LOCAL_GRID_SIDE * LOCAL_GRID_SIDE;
pub const LIGHT2_FLOATS: usize = LIGHT2_LOCAL_INDEX + LOCAL_GRID_ENTRIES;

const LIGHT2_BLOCK: &str = "layout(std140) uniform BfeLight2 {
  vec4 bfeBackLightDir;
  vec4 bfeBackLightColor;
  vec4 bfeLightMeta;
  mat4 bfeRegionInv[32];
  vec4 bfeRegionHalf[32];
  vec4 bfeRegionAmbTop[32];
  vec4 bfeRegionAmbBot[32];
  vec4 bfeRegionDir[32];
  vec4 bfeRegionDirCol[32];
  vec4 bfeRegionSphere[32];
  vec4 bfeNearFogColor;
  vec4 bfeNearFogRange;
  vec4 bfeTerrainLight;
  vec4 bfeLocalMeta;
  vec4 bfeLocalSphere[64];
  vec4 bfeLocalColor[64];
  vec4 bfeLocalDir[64];
  vec4 bfeLocalGrid;
  vec4 bfeLocalCells[64];
  vec4 bfeRegionGrid;
  vec4 bfeRegionCells[64];
  vec4 bfeLocalIndex[192];
};
";

pub fn uses_extended_light(source: &str) -> bool {
    source.lines().any(|l| l.trim() == "#define EXTENDED_LIGHT")
}

/// Writes the two grids (`LIGHT2_LOCAL_GRID`, `LIGHT2_REGION_GRID`) from the
/// static local lights and the shade regions already in the block (their
/// counts and bounding spheres): for each, a square of `LOCAL_GRID_SIDE`
/// cells a side over the ground they reach, each cell listing, in slot order,
/// the ones whose sphere comes within its column (a little past its edges, so
/// a pixel on a border rounded into its neighbour misses none). Whatever
/// reaches a pixel is listed in its cell, so trying only its cell's list gives
/// the same light. With none, or more cell entries than the list holds, there
/// is no grid (side 0) and a pixel tries them all.
pub fn pack_light_grids(l2: &mut [f64]) {
    if l2.len() < LIGHT2_FLOATS {
        return;
    }
    l2[LIGHT2_LOCAL_GRID..LIGHT2_FLOATS].fill(0.);
    let mut index = Vec::with_capacity(LOCAL_GRID_ENTRIES);
    let lights = footprints(l2, LIGHT2_LOCAL_META, LIGHT2_LOCAL_SPHERE, MAX_LOCAL_LIGHTS);
    let regions = footprints(l2, LIGHT2_META, LIGHT2_REGION_SPHERE, MAX_LIGHT_REGIONS);
    let grids = [(LIGHT2_LOCAL_GRID, grid(&lights, &mut index)), (LIGHT2_REGION_GRID, grid(&regions, &mut index))];
    if index.len() > LOCAL_GRID_ENTRIES {
        return;
    }
    for (at, made) in grids {
        if let Some((geometry, cells)) = made {
            l2[at..at + 4].copy_from_slice(&geometry);
            l2[at + 4..at + 4 + cells.len()].copy_from_slice(&cells);
        }
    }
    l2[LIGHT2_LOCAL_INDEX..LIGHT2_LOCAL_INDEX + index.len()].copy_from_slice(&index);
}

// Each of the first `count_at` spheres' slot, ground centre and radius, for
// those that reach anything.
fn footprints(l2: &[f64], count_at: usize, spheres: usize, most: usize) -> Vec<(usize, [f64; 3])> {
    let count = (l2[count_at].max(0.) as usize).min(most);
    (0..count)
        .map(|i| (i, [l2[spheres + 4 * i], l2[spheres + 4 * i + 2], l2[spheres + 4 * i + 3]]))
        .filter(|(_, s)| s[2] > 0. && s.iter().all(|v| v.is_finite()))
        .collect()
}

// One grid over `items`' footprints: its geometry (origin x and z, cells a
// metre, side) and each cell's run, appended to `index`.
fn grid(items: &[(usize, [f64; 3])], index: &mut Vec<f64>) -> Option<([f64; 4], [f64; LOCAL_GRID_SIDE * LOCAL_GRID_SIDE])> {
    const MARGIN: f64 = 0.05;
    if items.is_empty() {
        return None;
    }
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for (_, s) in items {
        lo = [lo[0].min(s[0] - s[2]), lo[1].min(s[1] - s[2])];
        hi = [hi[0].max(s[0] + s[2]), hi[1].max(s[1] + s[2])];
    }
    let side = LOCAL_GRID_SIDE;
    let cell = ((hi[0] - lo[0]).max(hi[1] - lo[1]) / side as f64).max(0.5);
    let mut cells = [0.; LOCAL_GRID_SIDE * LOCAL_GRID_SIDE];
    for z in 0..side {
        for x in 0..side {
            let (x0, z0) = (lo[0] + x as f64 * cell - MARGIN, lo[1] + z as f64 * cell - MARGIN);
            let (x1, z1) = (x0 + cell + 2. * MARGIN, z0 + cell + 2. * MARGIN);
            let first = index.len();
            for (slot, s) in items {
                // The nearest point of the cell's column to the sphere's centre.
                let dx = (x0 - s[0]).max(s[0] - x1).max(0.);
                let dz = (z0 - s[1]).max(s[1] - z1).max(0.);
                if dx * dx + dz * dz <= s[2] * s[2] {
                    index.push(*slot as f64);
                }
            }
            cells[z * side + x] = (first * 128 + (index.len() - first)) as f64;
        }
    }
    Some(([lo[0], lo[1], 1. / cell, side as f64], cells))
}

// The shadow receivers' inputs (three's USE_SHADOWMAP programs, the near
// scene's), one std140 block for every program, written once a frame, in
// place of what three sets each program: each cascade's shadow values (three's
// DirectionalLightShadow struct), its world-to-map matrix, the inverse
// transpose that carries plane normals into its map (materials.js
// cascadePlanes) and its slice of the view (cascades). Arrays of four, the
// most cascades a preset has; a program reads the first NUM_DIR_LIGHT_SHADOWS.
// The depth maps stay samplers (cascadeMaps[i], on the core's units 16 + i).
// Offsets in floats: SHADOW_VALUES (8 a cascade: intensity, bias, normal
// bias, radius, map size, 2 pad), SHADOW_MATRICES (16), SHADOW_PLANES (12:
// three columns of four), SHADOW_SLICES (4: the slice, 2 pad).
pub const SHADOW_VALUES: usize = 0;
pub const SHADOW_MATRICES: usize = 32;
pub const SHADOW_PLANES: usize = 96;
pub const SHADOW_SLICES: usize = 144;
pub const SHADOW_FLOATS: usize = 160;
const SHADOW_BLOCK: &str = "layout(std140) uniform BfeShadow {
  DirectionalLightShadow directionalLightShadows[4];
  mat4 directionalShadowMatrix[4];
  mat3 cascadePlanes[4];
  vec2 cascades[4];
};
";
// What the block holds that the source declares again later (after three's
// struct): dropped there.
const SHADOW_MEMBERS: &[(&str, &str)] = &[("directionalShadowMatrix", "mat4"), ("cascadePlanes", "mat3"), ("cascades", "vec2")];
// An instance's own shadow value, from its row (the record's EXTRA + 14),
// when the program receives shadows.
const SHADOW_EXTRAS: &[(&str, &str, usize, &str)] = &[("receiveShadow", "bool", 3, "z")];

// Whether a program's source is one of three's shadow receivers'.
pub fn receives_shadows(source: &str) -> bool {
    source.lines().any(|l| l.trim() == "#define USE_SHADOWMAP")
}

// Lamp lighting (DYNAMIC, while lamps are on): the up to four
// lamps a draw's object has (select) come from the lamp
// table, a texture of every lamp source of the map (two RGBA32F texels a
// source, rows of LAMP_TABLE_WIDTH texels: position and radius, colour),
// by their index there (-1: none) and a count, in place of the uniforms
// three sets each draw. An instance's indices are its row's (the record's
// EXTRA + 16..19), its count too (EXTRA + 13); a world draw's are uniforms
// of its own (bfeLampIndex, bfeLampCount), set each frame.
pub const LAMP_TABLE_WIDTH: usize = 1024;
const LAMP_UNIFORMS: &[(&str, &str)] = &[("localLightPositions", "vec4"), ("localLightColors", "vec3"), ("localLightCount", "float")];
const LAMP_COMMON: &str = "uniform highp sampler2D bfeLamps;
vec4 localLightPositions[4]; vec3 localLightColors[4]; float localLightCount;
vec4 bfeLampTexel(int t) { int w = textureSize(bfeLamps, 0).x; return texelFetch(bfeLamps, ivec2(t % w, t / w), 0); }
void bfeLoadLamps(ivec4 index, float count) {
  localLightCount = count;
  for (int k = 0; k < 4; k++) {
    localLightPositions[k] = index[k] < 0 ? vec4(0.0) : bfeLampTexel(2 * index[k]);
    localLightColors[k] = index[k] < 0 ? vec3(0.0) : bfeLampTexel(2 * index[k] + 1).rgb;
  }
}
";
// The world draw's own lamp inputs (names add_program gives its uniforms).
pub const WORLD_LAMP_UNIFORMS: &[&str] = &["bfeLampIndex", "bfeLampCount"];
const WORLD_LAMPS: &str = "uniform vec4 bfeLampIndex; uniform float bfeLampCount;\n";

// Whether a source declares three's lamp uniforms (a DYNAMIC zero material's
// fragment shader).
pub fn reads_lamps(source: &str) -> bool {
    LAMP_UNIFORMS.iter().all(|&(n, t)| source.lines().any(|l| declaration(l) == Some((t, n))))
}

const INSTANCE_COMMON: &str = "uniform highp sampler2D bfeInstances;
float sunScale; vec2 ambientPull; float brightness; bool bfeAdditive; bool bfeCutout;
int zeroLightCount; int bfeBoneBase; ivec4 bfeLightIndex[4];
vec4 bfeTexel(int x) { int cols = max(textureSize(bfeInstances, 0).x >> 5, 1); return texelFetch(bfeInstances, ivec2((bfeRow % cols) * 32 + x, bfeRow / cols), 0); }
void bfeLoadLook() {
  vec4 look = bfeTexel(15); sunScale = look.x; ambientPull = look.yz; brightness = look.w;
  vec4 counts = bfeTexel(16); zeroLightCount = int(counts.x); bfeBoneBase = int(counts.y);
  bfeAdditive = counts.z > 0.5;
  bfeCutout = counts.w > 0.5;
  for (int k = 0; k < 4; k++) bfeLightIndex[k] = ivec4(bfeTexel(17 + k));
}
vec4 bfeLightSphere(int i) { return bfePointLights[2 * bfeLightIndex[i >> 2][i & 3]]; }
vec4 bfeLightColor(int i) { return bfePointLights[2 * bfeLightIndex[i >> 2][i & 3] + 1]; }
";

// `bfeRow` (and the resolve pass's `outputSize`) start with a value: a helper defined before main
// reads the global that main sets as it starts, and a compiler that follows the text in order
// says it is "used uninitialized" (Mesa warns; a stricter one may refuse).
const INSTANCE_VERTEX: &str = "uniform int bfeInstanceBase;
flat out int vBfeRow;
int bfeRow = 0;
mat4 modelMatrix; mat4 modelViewMatrix; mat3 normalMatrix; mat4 bindMatrixInverse; mat4 bindMatrix;
";

// The vertex stage reads as little of the row as it can, every vertex: a texel fetch each on old GPUs with
// one sampler (an Intel HD 2000 ran 25 a vertex at ~6.5k triangles per ms). The model-view and normal
// matrices come from the model matrix and the frame's view; the bind inverse is already in the bone rows
// (InstancePass::draw multiplies it in), and so is the bind matrix: the shader's are the identity.
const INSTANCE_VERTEX_LOAD: &str = "void bfeLoad() {
  bfeRow = bfeInstanceBase + gl_InstanceID; vBfeRow = bfeRow;
  modelMatrix = mat4(bfeTexel(0), bfeTexel(1), bfeTexel(2), bfeTexel(3));
  modelViewMatrix = viewMatrix * modelMatrix;
  normalMatrix = transpose(inverse(mat3(modelViewMatrix)));
  bindMatrixInverse = mat4(1.0);
  bindMatrix = mat4(1.0);
  bfeLoadLook();
  bfeLoadExtras();
}
";

const INSTANCE_FRAGMENT: &str = "flat in int vBfeRow;
int bfeRow = 0;
";

const INSTANCE_FRAGMENT_LOAD: &str = "void bfeLoad() { bfeRow = vBfeRow; bfeLoadLook(); bfeLoadExtras(); }
";

// Uniforms an instanced program takes from its row instead.
const PER_INSTANCE: &[&str] = &[
    "modelMatrix", "modelViewMatrix", "normalMatrix", "bindMatrixInverse", "bindMatrix",
    "sunScale", "ambientPull", "brightness", "zeroLights", "zeroLightCount",
];

// A uniform declaration on one line: (type, name) when it is one (a
// comment after it aside).
fn declaration(line: &str) -> Option<(&str, &str)> {
    let t = line.split("//").next().unwrap_or("").trim();
    if !t.starts_with("uniform ") || !t.ends_with(';') {
        return None;
    }
    let mut words = t[8..t.len() - 1].split_whitespace();
    let mut ty = words.next()?;
    if ty == "highp" || ty == "mediump" || ty == "lowp" {
        ty = words.next()?;
    }
    let rest: String = words.collect::<Vec<_>>().join(" ");
    let name = rest.split('[').next()?.trim();
    // The name, without any array size.
    let name_end = name.len();
    let name = &t[t.find(name)?..t.find(name)? + name_end];
    Some((ty, name))
}

// The EXTRAS a source declares, as globals and their load from the row
// (bfeLoadExtras, which bfeLoad calls).
fn extras(source: &str, shadows: bool) -> String {
    let shadow_extras: &[_] = if shadows { SHADOW_EXTRAS } else { &[] };
    let mut seen_extra = [false; EXTRAS.len()];
    let mut seen_shadow = [false; SHADOW_EXTRAS.len()];
    for line in source.lines() {
        let Some((ty, name)) = declaration(line) else { continue };
        for (i, &(n, t, _, _)) in EXTRAS.iter().enumerate() {
            if n == name && t == ty { seen_extra[i] = true; }
        }
        for (i, &(n, t, _, _)) in shadow_extras.iter().enumerate() {
            if n == name && t == ty { seen_shadow[i] = true; }
        }
    }
    let declared = EXTRAS.iter().enumerate().filter(|&(i, _)| seen_extra[i]).map(|(_, e)| e)
        .chain(shadow_extras.iter().enumerate().filter(|&(i, _)| seen_shadow[i]).map(|(_, e)| e));
    let mut out = String::new();
    for &(name, ty, _, _) in declared.clone() {
        out.push_str(&format!("{ty} {name};\n"));
    }
    out.push_str("void bfeLoadExtras() {\n");
    for &(name, ty, texel, parts) in declared {
        let swizzle = if parts.is_empty() { String::new() } else { format!(".{parts}") };
        let test = if ty == "bool" { " > 0.5" } else { "" };
        out.push_str(&format!("  {name} = bfeTexel({}){swizzle}{test};\n", ROW_EXTRA + texel));
    }
    out.push_str("}\n");
    out
}

/// The 2004 actor programs' colour output, which a record near the camera fades
/// (instances::REC_FADE, 0 leaving every pixel as it was). The extended actor
/// programs declare `bfeFade` themselves.
fn fading(source: &str) -> std::borrow::Cow<'_, str> {
    const OUTPUT: &str = "pc_fragColor = color;";
    match source.find("void main() {") {
        Some(main) if source[main..].contains(OUTPUT) && !source.contains("bfeFade") => {
            let body = source[main..].replacen(OUTPUT, "pc_fragColor = vec4(color.rgb, color.a * (1.0 - bfeFade));", 1);
            format!("{}uniform float bfeFade;\n{body}", &source[..main]).into()
        }
        _ => source.into(),
    }
}

pub fn rewrite(source: &str, stage: Stage, kind: Kind) -> Result<String, String> {
    rewrite_lamps(source, stage, kind, false)
}

// rewrite, with the lamps (lamps: lamp lighting is on and the program's pass
// gives each draw its lamps) read from the lamp table.
pub fn rewrite_lamps(source: &str, stage: Stage, kind: Kind, lamps: bool) -> Result<String, String> {
    if kind == Kind::Motion {
        return if stage == Stage::Vertex { motion(source) } else { Ok(source.to_string()) };
    }
    if kind == Kind::Plain {
        return Ok(source.to_string());
    }
    let instanced = kind == Kind::Skinned || kind == Kind::Rigid;
    let faded;
    let source = if instanced && stage == Stage::Fragment {
        faded = fading(source);
        faded.as_ref()
    } else {
        source
    };
    // Shadow receivers read the BfeShadow block (World and instanced kinds;
    // a Classic source has no USE_SHADOWMAP and stays as it was).
    let shadows = (kind == Kind::World || instanced) && receives_shadows(source);
    let extended_light = (kind == Kind::World || instanced) && uses_extended_light(source);
    let lamps = lamps && (kind == Kind::World || instanced) && reads_lamps(source);
    let mut lamped = false;
    let mut block = false;
    let mut saw_shadow_member = false;
    let mut out = String::with_capacity(source.len() + 4096);
    let mut inserted = false;
    for line in source.lines() {
        if let Some((ty, name)) = declaration(line) {
            if !inserted {
                // Three's prefix declares its own uniforms after every define,
                // outside any condition: the block and the instance inputs go
                // there, where every define they test is already set.
                out.push_str(FRAME_BLOCK);
                if extended_light {
                    out.push_str(LIGHT2_BLOCK);
                }
                if kind == Kind::Effect {
                    out.push_str("#define modelViewMatrix viewMatrix\n");
                }
                if instanced {
                    out.push_str(if stage == Stage::Vertex { INSTANCE_VERTEX } else { INSTANCE_FRAGMENT });
                    out.push_str(INSTANCE_COMMON);
                    out.push_str(&extras(source, shadows));
                    out.push_str(if stage == Stage::Vertex { INSTANCE_VERTEX_LOAD } else { INSTANCE_FRAGMENT_LOAD });
                }
                inserted = true;
            }
            if let Some(&(_, want)) = FRAME_MEMBERS.iter().find(|(n, _)| *n == name) {
                if want != ty {
                    return Err(format!("{name} is a {ty} here, the frame block holds a {want}"));
                }
                continue;
            }
            if instanced && PER_INSTANCE.contains(&name) {
                continue;
            }
            if instanced && EXTRAS.iter().any(|&(n, t, _, _)| n == name && t == ty) {
                continue;
            }
            if shadows && ty == "DirectionalLightShadow" && name == "directionalLightShadows" {
                out.push_str(SHADOW_BLOCK);
                block = true;
                continue;
            }
            if shadows && SHADOW_MEMBERS.contains(&(name, ty)) {
                saw_shadow_member = true;
                continue;
            }
            if shadows && instanced && SHADOW_EXTRAS.iter().any(|&(n, t, _, _)| n == name && t == ty) {
                continue;
            }
            if lamps && LAMP_UNIFORMS.contains(&(name, ty)) {
                if !lamped {
                    out.push_str(LAMP_COMMON);
                    if kind == Kind::World {
                        out.push_str(WORLD_LAMPS);
                    }
                    lamped = true;
                }
                continue;
            }
            if kind == Kind::Effect && name == "modelViewMatrix" {
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    if !inserted {
        return Err("no uniform declarations found".into());
    }
    if shadows && !block && saw_shadow_member {
        return Err("a shadow receiver without three's DirectionalLightShadow uniforms".into());
    }
    if instanced {
        out = out
            .replace("zeroLights[ 2 * i + 1 ]", "bfeLightColor( i )")
            .replace("zeroLights[ 2 * i ]", "bfeLightSphere( i )");
        if out.contains("zeroLights[") {
            return Err("a point-light read in a form the rewrite does not know".into());
        }
        if stage == Stage::Vertex && kind == Kind::Skinned {
            let before = out.len();
            out = out.replacen("int j = int( i ) * 4;", "int j = ( bfeBoneBase + int( i ) ) * 4;", 1);
            if out.len() == before {
                return Err("getBoneMatrix not found".into());
            }
            // A bone with no weight on this vertex (most of a soldier's vertices hang from one) is not fetched.
            for c in ["y", "z", "w"] {
                out = out.replace(
                    &format!("mat4 boneMat{} = getBoneMatrix( skinIndex.{c} );", c.to_uppercase()),
                    &format!("mat4 boneMat{u} = mat4( 0.0 ); if ( skinWeight.{c} != 0.0 ) boneMat{u} = getBoneMatrix( skinIndex.{c} );", u = c.to_uppercase()),
                );
            }
        }
        let main = out.find("void main() {").ok_or("no main")?;
        out.insert_str(main + "void main() {".len(), "\n  bfeLoad();");
    }
    if lamped {
        // After bfeLoad (an instance's row), before anything main computes.
        let load = if instanced { "\n  bfeLoadLamps(ivec4(bfeTexel(29)), bfeTexel(28).y);" } else { "\n  bfeLoadLamps(ivec4(bfeLampIndex), bfeLampCount);" };
        let main = out.find("void main() {").ok_or("no main")?;
        let at = main + "void main() {".len() + if instanced { "\n  bfeLoad();".len() } else { 0 };
        out.insert_str(at, load);
    }
    Ok(out)
}

// A motion program's row (Kind::Motion; motion.rs writes it): an
// instance's matrices where an instance row has them (ROW_MODEL,
// ROW_MODEL_VIEW, ROW_NORMAL, ROW_BIND_INVERSE, ROW_BIND), its bones' base
// in the bone texture at ROW_COUNTS .y and last frame's in previousBones at
// .z, last frame's model matrix in the point lights' texels and last
// frame's bind inverse in the extras' (a motion program reads neither).
pub const ROW_PREVIOUS_MODEL: usize = ROW_LIGHTS;
pub const ROW_PREVIOUS_BIND_INVERSE: usize = ROW_EXTRA;

const MOTION_VERTEX: &str = "uniform highp sampler2D bfeInstances;
uniform int bfeInstanceBase;
int bfeRow = 0; int bfeBoneBase; int bfePreviousBoneBase;
mat4 modelMatrix; mat4 modelViewMatrix; mat3 normalMatrix; mat4 bindMatrixInverse; mat4 bindMatrix; mat4 previousModel; mat4 previousBindInverse;
vec4 bfeTexel(int x) { int cols = max(textureSize(bfeInstances, 0).x >> 5, 1); return texelFetch(bfeInstances, ivec2((bfeRow % cols) * 32 + x, bfeRow / cols), 0); }
void bfeLoad() {
  bfeRow = bfeInstanceBase + gl_InstanceID;
  modelMatrix = mat4(bfeTexel(0), bfeTexel(1), bfeTexel(2), bfeTexel(3));
  modelViewMatrix = mat4(bfeTexel(4), bfeTexel(5), bfeTexel(6), bfeTexel(7));
  normalMatrix = mat3(bfeTexel(8).xyz, bfeTexel(9).xyz, bfeTexel(10).xyz);
  bindMatrixInverse = mat4(bfeTexel(11), bfeTexel(12), bfeTexel(13), bfeTexel(14));
  vec4 counts = bfeTexel(16); bfeBoneBase = int(counts.y); bfePreviousBoneBase = int(counts.z);
  previousModel = mat4(bfeTexel(17), bfeTexel(18), bfeTexel(19), bfeTexel(20));
  bindMatrix = mat4(bfeTexel(21), bfeTexel(22), bfeTexel(23), bfeTexel(24));
  previousBindInverse = mat4(bfeTexel(25), bfeTexel(26), bfeTexel(27), bfeTexel(28));
}
";

// The uniforms a motion program takes from its row instead.
const MOTION_PER_INSTANCE: &[&str] = &["modelMatrix", "modelViewMatrix", "normalMatrix", "bindMatrixInverse", "bindMatrix", "previousModel", "previousBindInverse"];

// Kind::Motion's vertex stage: the row's inputs (MOTION_VERTEX) where
// three's prefix declares its first uniform, the declarations they replace
// dropped, three's bone read (getBoneMatrix) and the proxy's read of last
// frame's bones (previousBone) offset by the row's bases,
// and the row loaded first in main. The rest is three's as it compiled it:
// its projection and the frame's other values stay uniforms.
fn motion(source: &str) -> Result<String, String> {
    let mut out = String::with_capacity(source.len() + 2048);
    let mut inserted = false;
    for line in source.lines() {
        if let Some((_, name)) = declaration(line) {
            if !inserted {
                out.push_str(MOTION_VERTEX);
                inserted = true;
            }
            if MOTION_PER_INSTANCE.contains(&name) {
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    if !inserted {
        return Err("no uniform declarations found".into());
    }
    out = out.replacen("int j = int( i ) * 4;", "int j = ( bfeBoneBase + int( i ) ) * 4;", 1);
    out = out.replacen("int j = int(i) * 4;", "int j = (bfePreviousBoneBase + int(i)) * 4;", 1);
    if out.contains("previousBones") && !out.contains("bfePreviousBoneBase + int(i)") {
        return Err("previousBone not found".into());
    }
    let main = out.find("void main() {").ok_or("no main")?;
    out.insert_str(main + "void main() {".len(), "\n  bfeLoad();");
    Ok(out)
}

/// The two stages as a driver's compiler gets them: the frame and instance rewrite, then, on a
/// desktop context without ES 3 compatibility (`desktop`), the GLSL 3.30 spelling. The program
/// builder and the shader checks both go through here, so what is checked is what is compiled.
pub fn for_driver(vs: &str, fs: &str, kind: Kind, lamps: bool, desktop: bool, packing: bool) -> Result<(String, String), String> {
    let vs = rewrite_lamps(vs, Stage::Vertex, kind, lamps)?;
    let fs = rewrite_lamps(fs, Stage::Fragment, kind, lamps)?;
    Ok(if desktop { (to_desktop_glsl(&vs, packing), to_desktop_glsl(&fs, packing)) } else { (vs, fs) })
}

// The shaders are GLSL ES 3.00. A desktop context compiles them as they are when it
// has GL_ARB_ES3_compatibility (Mesa from Sandy Bridge on, every GL 4.3 driver);
// without it (a GL 3.3 driver, macOS) the version line must name desktop GLSL
// 3.30, which takes the same language and ignores the precision statements.
pub fn desktop_glsl(embedded: bool, es3_compatible: bool) -> bool { !embedded && !es3_compatible }
/// What a driver's compiler said when it refused a stage, with the version line the stage was
/// sent under: the same program is GLSL ES 3.00, 3.10 or desktop GLSL 3.30 text by the context,
/// and a line number means nothing without knowing which. Begins `vertex shader: ` or
/// `fragment shader: `, which is how a battle's start reads that the driver refused it.
pub fn refusal(vertex: bool, log: &str, source: &str) -> String {
    let stage = if vertex { "vertex" } else { "fragment" };
    format!("{stage} shader: {} (sent as {})", log.trim_end(), source.lines().next().unwrap_or("").trim())
}
/// How a context's driver is given the shaders, in one line for the logs: the driver's own
/// version strings, the kind of context, the form the stages are sent in and the extensions that
/// decide it. A fault report without it cannot say which form the driver's compiler refused.
pub fn driver_line(vendor: &str, version: &str, glsl: &str, embedded: bool, has: impl Fn(&str) -> bool) -> String {
    let yes = |name: &str| if has(name) { "yes" } else { "no" };
    let form = if desktop_glsl(embedded, has("GL_ARB_ES3_compatibility")) { "desktop GLSL 3.30" } else { "GLSL ES 3.00" };
    format!(
        "{vendor}, {version}, GLSL {glsl}; {} context; shaders sent as {form}; ES3 compatibility {}, ES3.1 compatibility {}, half-float packing {}",
        if embedded { "OpenGL ES" } else { "desktop OpenGL" },
        yes("GL_ARB_ES3_compatibility"),
        yes("GL_ARB_ES3_1_compatibility"),
        yes("GL_ARB_shading_language_packing"),
    )
}
// GLSL ES 3.00's half-float packing came to desktop GLSL with
// GL_ARB_shading_language_packing (4.20). A driver without it (an old GL 3.3
// driver, macOS's 4.1) gets the two functions the shaders use written out in
// GLSL 3.30 (normal and zero halves; values past the half range become infinity).
const HALF_FALLBACK: &str = "uint bfeHalf(float f){uint x=floatBitsToUint(f);uint s=(x>>16)&0x8000u;int e=int((x>>23)&0xffu)-112;uint m=x&0x7fffffu;if(e<=0)return s;if(e>=31)return s|0x7c00u;return s|((uint(e)<<10)+((m+0x1000u)>>13));}\nfloat bfeFloat(uint h){uint s=(h&0x8000u)<<16;uint e=(h>>10)&0x1fu;uint m=h&0x3ffu;if(e==0u){float v=float(m)*exp2(-24.0);return s!=0u?-v:v;}if(e==31u)return uintBitsToFloat(s|0x7f800000u|(m<<13));return uintBitsToFloat(s|((e+112u)<<23)|(m<<13));}\nuint bfePackHalf2x16(vec2 v){return bfeHalf(v.x)|(bfeHalf(v.y)<<16);}\nvec2 bfeUnpackHalf2x16(uint p){return vec2(bfeFloat(p&0xffffu),bfeFloat(p>>16));}\n";
// A name that is free in GLSL ES 3.00 can be a built-in function, a keyword or a reserved word
// of desktop GLSL (noise1 to noise4, sample, input, filter...). The driver's one compiler reads
// both languages, and some keep the desktop names taken while they read GLSL ES text: no change
// of the version line helps there. So no shader declares such a name in any form; the strict
// shader check (tools/shader_lint.py, tools/glsl-names.txt) refuses one that does.
pub fn to_desktop_glsl(source: &str, packing: bool) -> String {
    let Some(rest) = source.strip_prefix("#version 300 es") else { return source.to_string() };
    if !rest.contains("packHalf2x16") {
        return format!("#version 330 core{rest}");
    }
    if packing {
        return format!("#version 330 core\n#extension GL_ARB_shading_language_packing : enable{rest}");
    }
    // The functions go after the leading directives and before the first statement.
    let body = rest.replace("unpackHalf2x16(", "bfeUnpackHalf2x16(").replace("packHalf2x16(", "bfePackHalf2x16(").replace("bfeUnbfePackHalf2x16(", "bfeUnpackHalf2x16(");
    let mut at = 0;
    for line in body.split_inclusive('\n') {
        let t = line.trim();
        if !(t.is_empty() || t.starts_with('#')) { break; }
        at += line.len();
    }
    format!("#version 330 core{}{HALF_FALLBACK}{}", &body[..at], &body[at..])
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_ground_square_lists_every_light_and_shade_region_that_reaches_it_in_slot_order() {
        use super::*;
        let mut l2 = vec![0.; LIGHT2_FLOATS];
        // Five lights over a 300 m street, one of them out of reach of everything (range 0);
        // three shade regions' bounding spheres elsewhere.
        let lights = [[-120., 3., 40., 12.], [-118., 6., 44., 5.], [0., 2., 0., 0.], [60., 1., -30., 9.], [150., 4., 90., 15.]];
        let regions = [[-60., 0., 10., 25.], [-50., 0., 20., 8.], [100., 5., -20., 30.]];
        l2[LIGHT2_LOCAL_META] = lights.len() as f64;
        for (i, s) in lights.iter().enumerate() {
            l2[LIGHT2_LOCAL_SPHERE + 4 * i..LIGHT2_LOCAL_SPHERE + 4 * i + 4].copy_from_slice(s);
        }
        l2[LIGHT2_META] = regions.len() as f64;
        for (i, s) in regions.iter().enumerate() {
            l2[LIGHT2_REGION_SPHERE + 4 * i..LIGHT2_REGION_SPHERE + 4 * i + 4].copy_from_slice(s);
        }
        pack_light_grids(&mut l2);
        for (grid_at, spheres, empty) in [(LIGHT2_LOCAL_GRID, &lights[..], Some(2)), (LIGHT2_REGION_GRID, &regions[..], None)] {
            let grid = &l2[grid_at..grid_at + 4];
            assert_eq!(grid[3], LOCAL_GRID_SIDE as f64);
            // A pixel's cell as the world program finds it, then its run of the list.
            let listed = |x: f64, z: f64| -> Option<Vec<usize>> {
                let at = [(x - grid[0]) * grid[2], (z - grid[1]) * grid[2]];
                if at.iter().any(|&a| a < 0. || a >= grid[3]) {
                    return None;
                }
                let run = l2[grid_at + 4 + at[1] as usize * LOCAL_GRID_SIDE + at[0] as usize] as usize;
                Some((run / 128..run / 128 + run % 128).map(|k| l2[LIGHT2_LOCAL_INDEX + k] as usize).collect())
            };
            let mut tried = 0;
            for step in 0..160_000 {
                let (x, z) = (-140. + (step % 400) as f64 * 0.8, -50. + (step / 400) as f64 * 0.4);
                let reach: Vec<usize> = (0..spheres.len()).filter(|&i| (x - spheres[i][0]).powi(2) + (z - spheres[i][2]).powi(2) < spheres[i][3].powi(2)).collect();
                match listed(x, z) {
                    Some(list) => {
                        assert!(reach.iter().all(|i| list.contains(i)), "({x}, {z}): {reach:?} not all in {list:?}");
                        assert!(list.windows(2).all(|w| w[0] < w[1]) && empty.is_none_or(|e| !list.contains(&e)));
                        tried += list.len();
                    }
                    None => assert!(reach.is_empty(), "({x}, {z}) is off the grid but reached by {reach:?}"),
                }
            }
            // Far fewer tries than all of them for every pixel.
            assert!(tried < 160_000, "{tried}");
        }
        // None: no grid, and a pixel tries them all (none).
        l2[LIGHT2_LOCAL_META] = 0.;
        pack_light_grids(&mut l2);
        assert_eq!((l2[LIGHT2_LOCAL_GRID + 3], l2[LIGHT2_REGION_GRID + 3]), (0., LOCAL_GRID_SIDE as f64));
    }
    #[test]
    fn a_desktop_context_without_es3_compatibility_gets_glsl_330() {
        assert!(super::desktop_glsl(false, false) && !super::desktop_glsl(false, true) && !super::desktop_glsl(true, false));
        assert_eq!(super::to_desktop_glsl("#version 300 es\nprecision highp float;\nvoid main(){}\n", false), "#version 330 core\nprecision highp float;\nvoid main(){}\n");
        assert!(super::to_desktop_glsl("#version 300 es\nuint h = packHalf2x16(v);\n", true).starts_with("#version 330 core\n#extension GL_ARB_shading_language_packing : enable\n"));
        let fallback = super::to_desktop_glsl("#version 300 es\n#define A 1\nprecision highp float;\nvec2 r = unpackHalf2x16(packHalf2x16(v));\n", false);
        assert!(fallback.starts_with("#version 330 core\n#define A 1\nuint bfeHalf("), "{fallback}");
        assert!(fallback.ends_with("precision highp float;\nvec2 r = bfeUnpackHalf2x16(bfePackHalf2x16(v));\n"), "{fallback}");
    }
    #[test]
    fn a_refusal_names_the_stage_and_the_version_it_was_sent_under() {
        let said = super::refusal(false, "ERROR: 0:81: 'noise3' : built-in redefinition is not allowed\n\n", "#version 300 es\nprecision highp float;\n");
        assert_eq!(said, "fragment shader: ERROR: 0:81: 'noise3' : built-in redefinition is not allowed (sent as #version 300 es)");
        assert!(super::refusal(true, "bad", "#version 330 core\n").starts_with("vertex shader: bad (sent as #version 330 core)"));
    }
    #[test]
    fn the_driver_line_says_which_form_the_stages_are_sent_in() {
        // A desktop driver that also reads GLSL ES 3.00 gets the stages as they are written.
        let both = super::driver_line("Vendor", "4.6.0 - Build 1", "4.60", false, |name| name == "GL_ARB_ES3_compatibility");
        assert_eq!(both, "Vendor, 4.6.0 - Build 1, GLSL 4.60; desktop OpenGL context; shaders sent as GLSL ES 3.00; ES3 compatibility yes, ES3.1 compatibility no, half-float packing no");
        let desktop = super::driver_line("Vendor", "3.3", "3.30", false, |_| false);
        assert!(desktop.contains("desktop OpenGL context; shaders sent as desktop GLSL 3.30; ES3 compatibility no"), "{desktop}");
        let embedded = super::driver_line("Vendor", "OpenGL ES 3.2", "OpenGL ES GLSL ES 3.20", true, |_| false);
        assert!(embedded.contains("OpenGL ES context; shaders sent as GLSL ES 3.00"), "{embedded}");
    }
    #[test]
    fn no_catalog_shader_declares_a_noise_function_of_desktop_glsl() {
        // noise1 to noise4 are built-in functions of desktop GLSL. A driver whose compiler keeps
        // them while it reads GLSL ES text refused the battle's flame shader for its own noise3
        // ("built-in redefinition is not allowed"). The strict shader check holds every other such
        // name (tools/glsl-names.txt); this holds the four that stopped a battle, in the crate.
        let taken = |text: &str| {
            text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|word| matches!(word, "noise1" | "noise2" | "noise3" | "noise4"))
        };
        for spec in crate::programs::specs() {
            let (vertex, fragment) = crate::programs::sources(spec);
            assert!(!taken(&vertex) && !taken(&fragment), "{}", spec.key);
        }
        assert!(taken("float noise3(vec3 p){return p.x;}") && !taken("float bfeNoise3(vec3 p){return p.x;}"));
        // The desktop form changes the version line and nothing else.
        assert_eq!(super::to_desktop_glsl("#version 300 es\nfloat bfeNoise3(vec3 p){return p.x;}\n", false), "#version 330 core\nfloat bfeNoise3(vec3 p){return p.x;}\n");
    }
    use super::*;
    #[test]
    fn declarations() {
        assert_eq!(declaration("uniform mat4 viewMatrix;"), Some(("mat4", "viewMatrix")));
        assert_eq!(declaration("  uniform vec4 zeroLights[ZERO_LIGHTS * 2];"), Some(("vec4", "zeroLights")));
        assert_eq!(declaration("\tuniform highp sampler2D boneTexture;"), Some(("sampler2D", "boneTexture")));
        assert_eq!(declaration("vec3 x;"), None);
    }
    #[test]
    fn an_instance_reads_a_materials_own_values_from_its_row() {
        let fs = "#version 300 es\nprecision highp float;\n#define HEATED\nuniform vec2 scroll;\nuniform float heat;\nuniform vec4 heatTear; // where it tore\nuniform float dissolve;\nuniform float time;\nout vec4 c;\nvoid main() {\n  c = vec4(scroll, heat + dissolve, heatTear.w + time);\n}\n";
        let out = rewrite(fs, Stage::Fragment, Kind::Skinned).unwrap();
        for gone in ["uniform vec2 scroll;", "uniform float heat;", "uniform vec4 heatTear;", "uniform float dissolve;", "uniform float time;"] {
            assert!(!out.contains(gone), "{gone} declared still");
        }
        assert!(out.contains("vec2 scroll;\nfloat heat;\nvec4 heatTear;\nfloat dissolve;\n"), "each a global of the program's");
        assert!(out.contains("textureSize(bfeInstances, 0).x >> 5"));
        assert!(out.contains("scroll = bfeTexel(25).xy;") && out.contains("heat = bfeTexel(26).x;") && out.contains("heatTear = bfeTexel(27);") && out.contains("dissolve = bfeTexel(28).x;"));
        assert!(!out.contains("heatBase"), "only what the source declares");
        assert!(out.contains("bfeLoadLook(); bfeLoadExtras(); }"));
        // A program that declares none loads none.
        let plain = rewrite("#version 300 es\nuniform float sunScale;\nvoid main() {}\n", Stage::Vertex, Kind::Rigid).unwrap();
        // An instance's vertex stage fetches the model matrix only; the model-view and normal matrices are made
        // from it and the frame's view, and the bind inverse is already in the bones.
        assert!(plain.contains("modelViewMatrix = viewMatrix * modelMatrix;") && plain.contains("bindMatrixInverse = mat4(1.0);"));
        assert!(!plain.contains("bfeTexel(4)") && !plain.contains("bfeTexel(8)") && !plain.contains("bfeTexel(11)") && !plain.contains("bfeTexel(21)"));
        assert!(plain.contains("void bfeLoadExtras() {\n}\n") && plain.contains("bfeLoadExtras();"));
    }

    // A receiver's fragment shader as three compiles a zero material's with
    // shadows on (materials.js; the shadow chunk, then the material's own).
    const RECEIVER: &str = "#version 300 es\n#define USE_SHADOWMAP\n#define NUM_DIR_LIGHT_SHADOWS 2\nprecision highp float;\nuniform mat4 viewMatrix;\nuniform bool receiveShadow;\n#ifdef USE_SHADOWMAP\n\t#if NUM_DIR_LIGHT_SHADOWS > 0\n\t\tuniform sampler2D directionalShadowMap[ NUM_DIR_LIGHT_SHADOWS ];\n\t\tstruct DirectionalLightShadow {\n\t\t\tfloat shadowIntensity;\n\t\t\tfloat shadowBias;\n\t\t\tfloat shadowNormalBias;\n\t\t\tfloat shadowRadius;\n\t\t\tvec2 shadowMapSize;\n\t\t};\n\t\tuniform DirectionalLightShadow directionalLightShadows[ NUM_DIR_LIGHT_SHADOWS ];\n\t#endif\n#endif\nuniform sampler2D map;\nuniform vec2 cascades[4];\nuniform float cascadeFar;\n#if defined( USE_SHADOWMAP ) && NUM_DIR_LIGHT_SHADOWS > 0\nuniform highp sampler2DShadow cascadeMaps[ NUM_DIR_LIGHT_SHADOWS ];\nuniform mat4 directionalShadowMatrix[ NUM_DIR_LIGHT_SHADOWS ];\nuniform mat3 cascadePlanes[ NUM_DIR_LIGHT_SHADOWS ];\n#endif\nout vec4 c;\nvoid main() {\n  c = receiveShadow ? directionalShadowMatrix[ 1 ] * vec4(cascadePlanes[ 0 ] * vec3(cascades[ 1 ], cascadeFar), directionalLightShadows[ 1 ].shadowMapSize.x) : texture(map, vec2(0.0));\n}\n";

    #[test]
    fn a_shadow_receiver_reads_the_shadow_block() {
        for kind in [Kind::World, Kind::Skinned, Kind::Rigid] {
            let out = rewrite(RECEIVER, Stage::Fragment, kind).unwrap();
            assert!(out.contains(SHADOW_BLOCK), "{kind:?}: the block");
            for gone in ["uniform DirectionalLightShadow", "uniform mat4 directionalShadowMatrix[", "uniform mat3 cascadePlanes[", "uniform vec2 cascades[4];", "uniform float cascadeFar;"] {
                assert!(!out.contains(gone), "{kind:?}: {gone} declared still");
            }
            assert!(out.contains("struct DirectionalLightShadow {"), "three's struct stays, before the block");
            assert!(out.find("struct DirectionalLightShadow {").unwrap() < out.find("uniform BfeShadow").unwrap());
            assert!(out.contains("uniform highp sampler2DShadow cascadeMaps[ NUM_DIR_LIGHT_SHADOWS ];"), "the maps stay samplers");
            assert!(out.contains("uniform sampler2D map;"));
        }
        // receiveShadow: the draw's own uniform for the world, an instance's from its row.
        assert!(rewrite(RECEIVER, Stage::Fragment, Kind::World).unwrap().contains("uniform bool receiveShadow;"));
        let skinned = rewrite(RECEIVER, Stage::Fragment, Kind::Skinned).unwrap();
        assert!(!skinned.contains("uniform bool receiveShadow;") && skinned.contains("bool receiveShadow;\n") && skinned.contains("receiveShadow = bfeTexel(28).z > 0.5;"));
        // Not a receiver (no USE_SHADOWMAP): byte for byte as before.
        let classic = RECEIVER.replace("#define USE_SHADOWMAP\n", "");
        for kind in [Kind::World, Kind::Skinned] {
            let out = rewrite(&classic, Stage::Fragment, kind).unwrap();
            assert!(!out.contains("BfeShadow") && out.contains("uniform DirectionalLightShadow directionalLightShadows[ NUM_DIR_LIGHT_SHADOWS ];") && out.contains("uniform vec2 cascades[4];"));
            assert!(out.contains("uniform bool receiveShadow;"), "{kind:?}");
        }
        // The plain and effect kinds are three's GLSL as it is (no receivers).
        assert!(!rewrite(RECEIVER, Stage::Fragment, Kind::Plain).unwrap().contains("BfeShadow"));
        // Offsets in floats as std140 lays the block out.
        assert_eq!((SHADOW_VALUES, SHADOW_MATRICES, SHADOW_PLANES, SHADOW_SLICES, SHADOW_FLOATS), (0, 4 * 8, 4 * 8 + 4 * 16, 4 * 8 + 4 * 16 + 4 * 12, 4 * 8 + 4 * 16 + 4 * 12 + 4 * 4));
    }

    // A DYNAMIC zero material's fragment shader as three compiles it, lamps included.
    const DYNAMIC_FS: &str = "#version 300 es\nprecision highp float;\nprecision highp int;\nuniform mat4 viewMatrix;\nuniform float sunScale;\n#ifdef DYNAMIC\n    uniform vec4 localLightPositions[4];\n    uniform vec3 localLightColors[4];\n    uniform float localLightCount;\n#endif\nuniform sampler2D map;\nout vec4 c;\nvoid main() {\n  vec3 lamp = vec3(0.0);\n  for (int i = 0; i < 4; i++) {\n    if (float(i) >= localLightCount) break;\n    lamp += localLightColors[i] * localLightPositions[i].w;\n  }\n  c = vec4(lamp, sunScale);\n}\n";

    #[test]
    fn lamps_come_from_the_lamp_table_when_the_pass_gives_them() {
        // Off (Classic, or a pass that doesn't give lamps): three's uniforms as they are.
        for kind in [Kind::World, Kind::Skinned] {
            let out = rewrite(DYNAMIC_FS, Stage::Fragment, kind).unwrap();
            assert!(out.contains("uniform vec4 localLightPositions[4];") && !out.contains("bfeLamps"), "{kind:?}");
        }
        let skinned = rewrite_lamps(DYNAMIC_FS, Stage::Fragment, Kind::Skinned, true).unwrap();
        assert!(!skinned.contains("uniform vec4 localLightPositions[4];") && !skinned.contains("uniform float localLightCount;"));
        assert!(skinned.contains(LAMP_COMMON) && skinned.contains("void main() {\n  bfeLoad();\n  bfeLoadLamps(ivec4(bfeTexel(29)), bfeTexel(28).y);"));
        let world = rewrite_lamps(DYNAMIC_FS, Stage::Fragment, Kind::World, true).unwrap();
        assert!(world.contains(LAMP_COMMON) && world.contains(WORLD_LAMPS) && world.contains("void main() {\n  bfeLoadLamps(ivec4(bfeLampIndex), bfeLampCount);"));
        assert!(world.find("uniform highp sampler2D bfeLamps;").unwrap() > world.find("#ifdef DYNAMIC").unwrap(), "where three declared them");
        // A source without lamps (a vertex shader) is left as it is.
        let vs = "#version 300 es\nuniform mat4 viewMatrix;\nuniform float sunScale;\nin vec3 position;\nvoid main() { gl_Position = viewMatrix * vec4(position, sunScale); }\n";
        assert!(!rewrite_lamps(vs, Stage::Vertex, Kind::World, true).unwrap().contains("bfeLamps"));
    }

    #[test]
    fn a_shock_overlay_reads_its_values_from_the_heat_texels() {
        let fs = "#version 300 es\nprecision highp float;\nuniform float shockTime;\nuniform float intensity;\nuniform float seed;\nuniform float inflate;\nuniform vec3 color;\nout vec4 c;\nvoid main() {\n  c = vec4(color * intensity, shockTime + seed + inflate);\n}\n";
        let out = rewrite(fs, Stage::Fragment, Kind::Skinned).unwrap();
        for gone in ["uniform float shockTime;", "uniform float intensity;", "uniform float seed;", "uniform float inflate;", "uniform vec3 color;"] {
            assert!(!out.contains(gone), "{gone} declared still");
        }
        assert!(out.contains("shockTime = bfeTexel(26).x;") && out.contains("intensity = bfeTexel(26).y;") && out.contains("seed = bfeTexel(26).z;")
            && out.contains("inflate = bfeTexel(26).w;") && out.contains("color = bfeTexel(27).xyz;"));
        // A colour that is an attribute (a zero material's vertex colour) is not one.
        let vs = rewrite("#version 300 es\nuniform float sunScale;\nin vec4 color;\nvoid main() { gl_Position = color; }\n", Stage::Vertex, Kind::Rigid).unwrap();
        assert!(vs.contains("in vec4 color;") && !vs.contains("bfeTexel(27)"));
    }

    #[test]
    fn an_effect_reads_the_view_matrix_for_its_model_view() {
        let vs = "#version 300 es\nuniform mat4 modelMatrix;\nuniform mat4 modelViewMatrix;\nuniform mat4 projectionMatrix;\nuniform mat4 viewMatrix;\nin vec3 p;\nvoid main() {\n  gl_Position = projectionMatrix * modelViewMatrix * vec4(p, 1.0);\n}\n";
        let out = rewrite(vs, Stage::Vertex, Kind::Effect).unwrap();
        assert!(out.contains("#define modelViewMatrix viewMatrix"));
        assert!(!out.contains("uniform mat4 modelViewMatrix;"));
        assert!(!out.contains("uniform mat4 viewMatrix;") && !out.contains("uniform mat4 projectionMatrix;"));
        assert!(out.contains("uniform mat4 modelMatrix;"), "the rest of three's declarations stay");
        assert!(!out.contains("bfeLoad"), "not instanced");
        let world = rewrite(vs, Stage::Vertex, Kind::World).unwrap();
        assert!(world.contains("uniform mat4 modelViewMatrix;") && !world.contains("#define modelViewMatrix"));
    }
    #[test]
    fn frame_offsets_are_std140() {
        // Each member's offset as std140 lays the block out.
        let sizes = |ty: &str| match ty { "mat4" => (16, 4), "vec3" => (3, 4), "vec2" => (2, 2), _ => (1, 1) };
        let mut at = 0usize;
        for (i, (_, ty)) in FRAME_MEMBERS.iter().enumerate() {
            let (size, align) = sizes(ty);
            at = at.div_ceil(align) * align;
            assert_eq!(at, FRAME_OFFSETS[i], "{i}");
            at += size;
        }
        assert_eq!(at, 70);
    }

    #[test]
    fn a_motion_proxy_reads_its_placement_and_both_frames_bones_from_its_row() {
        // three's prefix, its skinning chunk and the proxy's own declarations
        //, as three compiles a skinned proxy.
        let vs = "#version 300 es\n#define USE_SKINNING\nuniform mat4 modelMatrix;\nuniform mat4 modelViewMatrix;\nuniform mat4 projectionMatrix;\nuniform mat4 viewMatrix;\nuniform mat3 normalMatrix;\n\
            uniform mat4 bindMatrix;\nuniform mat4 bindMatrixInverse;\nuniform highp sampler2D boneTexture;\nmat4 getBoneMatrix( const in float i ) {\n  int j = int( i ) * 4;\n  return mat4(float(j));\n}\n\
            uniform mat4 currentViewProjection;\nuniform mat4 previousModel;\nuniform mat4 previousBindInverse;\nuniform highp sampler2D previousBones;\n\
            mat4 previousBone(const in float i) {\n  int j = int(i) * 4;\n  return mat4(float(j));\n}\nin vec3 position;\nvoid main() {\n  gl_Position = projectionMatrix * modelViewMatrix * previousModel * vec4(position, 1.0);\n}\n";
        let out = rewrite(vs, Stage::Vertex, Kind::Motion).unwrap();
        for gone in ["uniform mat4 modelMatrix;", "uniform mat4 modelViewMatrix;", "uniform mat3 normalMatrix;", "uniform mat4 bindMatrix;", "uniform mat4 bindMatrixInverse;",
            "uniform mat4 previousModel;", "uniform mat4 previousBindInverse;"] {
            assert!(!out.contains(gone), "{gone} declared still");
        }
        for kept in ["uniform mat4 projectionMatrix;", "uniform mat4 viewMatrix;", "uniform mat4 currentViewProjection;", "uniform highp sampler2D boneTexture;", "uniform highp sampler2D previousBones;"] {
            assert!(out.contains(kept), "{kept} is the pass's to set");
        }
        assert!(!out.contains("BfeFrame"), "no frame block");
        assert!(out.contains("int j = ( bfeBoneBase + int( i ) ) * 4;") && out.contains("int j = (bfePreviousBoneBase + int(i)) * 4;"));
        assert!(out.contains("void main() {\n  bfeLoad();"));
        assert!(out.find("uniform highp sampler2D bfeInstances;").unwrap() < out.find("uniform mat4 projectionMatrix;").unwrap(), "the row's inputs where the prefix starts");
        assert!(out.contains("previousModel = mat4(bfeTexel(17)") && out.contains("previousBindInverse = mat4(bfeTexel(25)"));
        // The fragment stage is three's as it is; a source that reads last
        // frame's bones in a form the rewrite does not know is refused.
        let fs = "#version 300 es\nuniform highp sampler2D sceneDepth;\nvoid main() {}\n";
        assert_eq!(rewrite(fs, Stage::Fragment, Kind::Motion).unwrap(), fs);
        assert!(rewrite(&vs.replace("int j = int(i) * 4;", "int j = 4 * int(i);"), Stage::Vertex, Kind::Motion).is_err());
        // The locked mask: no skinning, no last frame.
        let locked = rewrite("#version 300 es\nuniform mat4 modelViewMatrix;\nuniform mat4 projectionMatrix;\nin vec3 position;\nvoid main() {\n  gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);\n}\n", Stage::Vertex, Kind::Motion).unwrap();
        assert!(locked.contains("bfeLoad();") && !locked.contains("uniform mat4 modelViewMatrix;"));
    }
    #[test]
    fn a_skinned_vertex_skips_the_bones_it_has_no_weight_on() {
        let vs = "#version 300 es\nuniform mat4 bindMatrix;\nuniform highp sampler2D boneTexture;\nin vec4 skinIndex;\nin vec4 skinWeight;\nmat4 getBoneMatrix( const in float i ) {\n  int j = int( i ) * 4;\n  return mat4(float(j));\n}\nvoid main() {\n\tmat4 boneMatX = getBoneMatrix( skinIndex.x );\n\tmat4 boneMatY = getBoneMatrix( skinIndex.y );\n\tgl_Position = boneMatX[0] + boneMatY[0];\n}\n";
        let out = rewrite(vs, Stage::Vertex, Kind::Skinned).unwrap();
        assert!(out.contains("mat4 boneMatX = getBoneMatrix( skinIndex.x );"));
        assert!(out.contains("mat4 boneMatY = mat4( 0.0 ); if ( skinWeight.y != 0.0 ) boneMatY = getBoneMatrix( skinIndex.y );"));
    }
    #[test]
    fn every_2004_actor_colour_program_fades_by_its_row() {
        let mut faded = 0;
        for spec in crate::programs::specs() {
            if !matches!(spec.kind, Kind::Skinned | Kind::Rigid) {
                continue;
            }
            let source = format!("{}{}", spec.fragment_prefix, spec.fragment.concat());
            let out = rewrite(&source, Stage::Fragment, spec.kind).unwrap();
            // The extended actor programs write the same output and declare `bfeFade`
            // themselves (the next test); the 2004 programs are the ones without it.
            if source.contains("pc_fragColor = color;") && !source.contains("bfeFade") {
                assert!(out.contains("float bfeFade;\n") && !out.contains("uniform float bfeFade;"), "{}", spec.key);
                assert!(out.contains(&format!("bfeFade = bfeTexel({}).w;", ROW_EXTRA + 3)), "{}: read from the row", spec.key);
                assert!(out.contains("color.a * (1.0 - bfeFade)"), "{}", spec.key);
                faded += 1;
            }
            // No actor colour program is left without a fade: each takes it here or declares it.
            assert!(!source.contains("pc_fragColor = color;") || out.contains("bfeFade"), "{}", spec.key);
            assert!(!out.contains("gl_FragColor"), "{}: three's old output name", spec.key);
        }
        // As many as when the sources still wrote three's `gl_FragColor`: 304 programs.
        assert!(faded >= 304, "the 2004 actor colour programs: {faded}");
    }
    #[test]
    fn extended_models_read_reflections_and_fog_blending_from_the_instance_row() {
        use crate::instances::{REC_CONSTANT_GLOSS, REC_ENVIRONMENT, REC_EXTRA};
        assert_eq!(REC_CONSTANT_GLOSS - REC_EXTRA, 11);
        assert_eq!(REC_ENVIRONMENT - REC_EXTRA, 12);
        let actor = include_str!("../shaders/actors/ext-actor.frag");
        let world = include_str!("../shaders/world/ext-world.frag");
        let projection = actor.split_once("vec3 environmentColor").unwrap().1.split_once("\n}").unwrap().0;
        assert!(world.contains(projection));
        for kind in [Kind::Skinned, Kind::Rigid] {
            let out = rewrite(actor, Stage::Fragment, kind).unwrap();
            assert!(out.contains(&format!("bfeConstantGloss = bfeTexel({}).w > 0.5;", ROW_EXTRA + 2)));
            assert!(out.contains(&format!("bfeEnvironment = bfeTexel({}).x;", ROW_EXTRA + 3)));
            assert!(out.contains("bfeAdditive = counts.z > 0.5;"));
            assert!(out.contains("bfeCutout = counts.w > 0.5;"));
            assert!(out.contains("if (bfeCutout && texel.a < 0.5) discard;"));
            assert!(out.contains("bfeAdditive ? vec3(0.0) : bfeNearFogColor.rgb"));
        }
    }

    #[test]
    fn an_extended_actor_takes_its_soldier_fade_from_its_row() {
        // The record's EXTRA + 15 (instances::REC_FADE): texel 3 of the extras, its last component.
        assert_eq!(crate::instances::REC_FADE - crate::instances::REC_EXTRA, 3 * 4 + 3);
        let source = include_str!("../shaders/actors/ext-actor.frag");
        for kind in [Kind::Skinned, Kind::Rigid] {
            let out = rewrite(source, Stage::Fragment, kind).unwrap();
            assert!(!out.contains("uniform float bfeFade;") && out.contains("float bfeFade;\n"), "{kind:?}: a global of the shader's");
            assert!(out.contains(&format!("bfeFade = bfeTexel({}).w;", ROW_EXTRA + 3)), "{kind:?}: read from the row");
            let applied = out.find("color.a *= 1.0 - bfeFade;").expect("the fade applies to the output");
            assert!(applied < out.rfind("pc_fragColor = color;").unwrap(), "{kind:?}: before the output is written");
        }
    }
    #[test]
    fn an_extended_actor_takes_cascade_shadows_only_when_receiving_outside_shade_regions_and_sums_four_point_lights() {
        // In Classic (USE_SHADOWMAP undefined), sunShadow() returns 1.0.
        // In Enhanced (USE_SHADOWMAP defined), sunShadow() gates on per-actor
        // receiveShadow (off on baked indoor floors and non-shadowing static
        // suns, on over outdoor/lit ground), and shade regions still exempt
        // both diffuse and specular sun terms without any ambient cutoff.
        let source = include_str!("../shaders/actors/ext-actor.frag");
        assert!(source.contains("#if defined(USE_SHADOWMAP) && NUM_DIR_LIGHT_SHADOWS > 0"));
        assert!(source.contains("if (receiveShadow) {"));
        assert!(source.contains("float sunShadowFactor = (shadowReg < 0) ? mix(shadow, 1.0, bfeShadeW) : 1.0;"));
        assert!(source.contains("float specSunShadow = (shadowReg < 0) ? mix(shadow, 1.0, bfeShadeW) : 1.0;"));
        assert!(!source.contains("bfeAmbientGiven"));
        assert!(source.contains("float rShadow = (r == shadowReg) ? shadow : 1.0;"));
        assert!(source.contains("light *= bfeUnitShade();"));
        assert!(source.contains("return p0 + p1 + p2 + p3 + bestSpot;"));
        let regions = source.find("base = bfeExtRegions(").expect("shade regions run first");
        let sun_factor = source
            .find("float sunShadowFactor = (shadowReg < 0) ? mix(shadow, 1.0, bfeShadeW) : 1.0;")
            .expect("shade regions exempt sun shadow");
        let direct = source
            .find("vec3 direct = sunLit * sunColor * sunScale * sunShadowFactor * dir0Scale;")
            .expect("sun diffuse term");
        assert!(regions < sun_factor && sun_factor < direct);
    }
}
