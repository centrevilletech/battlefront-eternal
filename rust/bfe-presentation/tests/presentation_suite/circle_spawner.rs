use bfe_presentation::{
    layout::{command as c, command_kind as ck, draw as d, draw_kind as dk, frame as f, header as h},
    Limits, Presentation,
};

struct DrawnParticle {
    position: [f64; 3],
    velocity: [f64; 3],
}

fn spawn_particles(
    shape: &str,
    spawn_box: [[f64; 2]; 3],
    position_scale: [f64; 2],
    velocity_scale: [f64; 2],
    count: usize,
) -> Vec<DrawnParticle> {
    let mut content: serde_json::Value =
        serde_json::from_str(include_str!("../../../../tests/fixtures/presentation.json")).unwrap();
    let mut def = content["definitions"][0].clone();
    def["burstCount"] = serde_json::json!([count, count]);
    def["maxParticles"] = serde_json::json!([count, count]);
    def["registerStep"] = serde_json::json!(false);
    def["spawner"]["shape"] = serde_json::json!(shape);
    def["spawner"]["box"] = serde_json::json!(spawn_box);
    def["spawner"]["positionScale"] = serde_json::json!(position_scale);
    def["spawner"]["velocityScale"] = serde_json::json!(velocity_scale);
    def["spawner"]["offset"] = serde_json::json!([[0.0, 0.0], [0.0, 0.0], [0.0, 0.0]]);
    def["transformer"]["position"] = serde_json::json!([]);
    content["definitions"] = serde_json::json!([def]);
    content["groups"] = serde_json::json!([[], [0]]);
    let limits = Limits {
        effects: 2,
        emitters: 2,
        particles: count + 4,
        commands: 2,
        events: count * 2 + 8,
    };
    let mut p = Presentation::new(serde_json::from_value(content).unwrap(), limits);
    p.input[f::VERSION] = bfe_presentation::layout::VERSION as f64;
    p.input[f::PRESENT] = 1.0;
    let at = f::STRIDE;
    p.input[at + c::SEQUENCE] = 1.0;
    p.input[at + c::KIND] = ck::SPAWN as f64;
    p.input[at + c::ID] = 1.0;
    p.input[at + c::GENERATION] = 1.0;
    p.input[at + c::CONTENT] = 1.0;
    p.input[at + c::SEED] = 42.0;
    p.input[at + c::QUATERNION + 3] = 1.0;
    p.input[at + c::SCALE] = 1.0;
    p.input[at + c::TINT] = 1.0;
    p.input[at + c::SECONDS] = f64::NAN;
    p.input[at + c::EMITTER] = 1e18;
    p.input[f::COMMANDS] = 1.0;
    p.input[f::DT] = 0.0;
    p.frame();

    assert_eq!(p.header[h::REFUSED_PARTICLES], count.saturating_sub(128) as f64);
    let rows = p.header[h::DRAWS] as usize;
    (0..rows)
        .map(|i| &p.draws[i * d::STRIDE..(i + 1) * d::STRIDE])
        .filter(|row| row[d::KIND] == dk::PARTICLE as f64)
        .map(|row| DrawnParticle {
            position: [row[d::POSITION], row[d::POSITION + 1], row[d::POSITION + 2]],
            velocity: [row[d::VELOCITY], row[d::VELOCITY + 1], row[d::VELOCITY + 2]],
        })
        .collect()
}

#[test]
fn births_above_the_per_burst_limit_are_counted_as_refused() {
    let particles = spawn_particles("circle", [[-1., 1.]; 3], [1.; 2], [0.; 2], 256);
    assert_eq!(particles.len(), 128);
}

fn radius(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

// Reproduces the Coruscant star chamber projection: Circle(-5..5, -1..5, -5..5)
// with PositionScale(0.5, 5.5). Normalizing the sampled box vector keeps every
// star inside the 5.5 m shell instead of stretching it to 27.5 m past the walls.
#[test]
fn circle_spawner_normalizes_box_direction_before_position_scale() {
    let particles = spawn_particles(
        "circle",
        [[-5.0, 5.0], [-1.0, 5.0], [-5.0, 5.0]],
        [0.5, 5.5],
        [0.0, 0.0],
        128,
    );
    assert_eq!(particles.len(), 128);
    let mut min_r = f64::INFINITY;
    let mut max_r = 0.0f64;
    let mut above = 0usize;
    let mut below = 0usize;
    for particle in &particles {
        let r = radius(particle.position);
        assert!(
            (0.5 - 1e-6..=5.5 + 1e-6).contains(&r),
            "particle escaped positionScale shell: pos={:?}, r={r}",
            particle.position
        );
        min_r = min_r.min(r);
        max_r = max_r.max(r);
        if particle.position[1] > 0.0 {
            above += 1;
        } else {
            below += 1;
        }
    }
    assert!(min_r < 1.5 && max_r > 4.5, "spans the shell: {min_r}..{max_r}");
    assert!(above > below * 2, "upward box bias preserved: above={above} below={below}");
}

// A degenerate zero-volume Circle spawner (such as the Kashyyyk Islands bonfire)
// falls back to +Y so velocityScale carries particles straight upward instead of
// stalling them at the origin.
#[test]
fn degenerate_circle_spawner_falls_back_to_up_axis() {
    let particles = spawn_particles(
        "circle",
        [[0.0, 0.0], [0.0, 0.0], [0.0, 0.0]],
        [0.0, 0.0],
        [1.0, 5.0],
        32,
    );
    assert_eq!(particles.len(), 32);
    for particle in &particles {
        assert_eq!(particle.position, [0.0, 0.0, 0.0]);
        assert!(particle.velocity[0].abs() < 1e-9 && particle.velocity[2].abs() < 1e-9);
        assert!(
            (1.0 - 1e-6..=5.0 + 1e-6).contains(&particle.velocity[1]),
            "expected upward speed in [1, 5], got {:?}",
            particle.velocity
        );
    }
}

// A flat XZ Circle spawner places every particle on a ring at the exact
// positionScale radius rather than filling out to box_extent * positionScale.
#[test]
fn flat_xz_circle_spawner_forms_a_ring_at_position_scale() {
    let particles = spawn_particles(
        "circle",
        [[-5.0, 5.0], [0.0, 0.0], [-5.0, 5.0]],
        [5.0, 5.0],
        [0.0, 0.0],
        64,
    );
    assert_eq!(particles.len(), 64);
    for particle in &particles {
        assert!(particle.position[1].abs() < 1e-9, "stays in XZ plane: {:?}", particle.position);
        let r = radius(particle.position);
        assert!((r - 5.0).abs() < 1e-6, "ring radius should be 5.0, got {r}");
    }
}

// Spread spawners keep their box extent unnormalized before applying scale.
#[test]
fn spread_spawner_leaves_box_direction_unnormalized() {
    let particles = spawn_particles(
        "spread",
        [[-5.0, 5.0], [0.0, 0.0], [-5.0, 5.0]],
        [2.0, 2.0],
        [0.0, 0.0],
        128,
    );
    assert_eq!(particles.len(), 128);
    let max_r = particles.iter().map(|p| radius(p.position)).fold(0.0f64, f64::max);
    assert!(max_r > 8.0, "spread must preserve box scaling, max_r={max_r}");
}
