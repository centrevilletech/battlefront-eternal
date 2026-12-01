//! WaterState's authored cells are admitted once for private replay and item
//! presentation. Only the shared simulation owner advances waves or crossings.
use bfe_content_native::BattleContent;
use serde_json::Value;
pub fn new(content: &BattleContent) -> Option<bfe_sim::units::water::WaterState> {
    content.map.get("water").filter(|v| !v.is_null()).map(from_data)
}
/// The water as the battle's simulation has it (none for water kept apart from the map record,
/// `shown_only`): what a private replay of the world's own motion must use.
pub fn simulated(content: &BattleContent) -> Option<bfe_sim::units::water::WaterState> {
    content.map.get("water").filter(|w| !w.is_null() && w["shownOnly"].as_bool() != Some(true)).map(from_data)
}
/// The state for a map's water description it.
pub fn from_data(w: &Value) -> bfe_sim::units::water::WaterState {
    let cell = w["cell"].as_f64().unwrap_or(f64::NAN);
    let grid = w["grid"].as_f64().unwrap_or(0.);
    let cells = w["cells"]
        .as_array()
        .map_or(vec![], |cells| cells.iter().filter_map(|c| Some(c[1].as_f64()? * grid + c[0].as_f64()?)).collect());
    bfe_sim::units::water::WaterState {
        height: w["height"].as_f64().unwrap_or(0.),
        cell,
        grid,
        offset: [w["offset"][0].as_f64().unwrap_or(0.), w["offset"][1].as_f64().unwrap_or(0.)],
        cells: cells.into_iter().map(|n| (n + 0.).to_bits()).collect(),
        bobbing: w["look"]["OscillationEnable"][0].as_f64().unwrap_or(1.) > 0.,
        simulation_time: 0.,
        physics_wave: 0.,
    }
}

/// The water a 2005 world keeps apart from its map record (`shownOnly`, set by the loader: Jabba's
/// Palace's cistern, Kamino's sea, the Death Star's pool). The simulation of the battle does not
/// know it, so a shot that ends under it ends, as the battle has it, on the floor below.
pub fn shown_only(content: &BattleContent) -> Option<bfe_sim::units::water::WaterState> {
    content.map.get("water").filter(|w| w["shownOnly"].as_bool() == Some(true)).map(from_data)
}

/// The surface code of a water hit in a shot's terminal record (`hit_groups`: terrain, static,
/// soft, rigid, water, shield).
pub const WATER_SURFACE: f64 = 4.;

/// A shot's terminal record whose point lies under water the simulation does not know: shown, and
/// heard, as a hit on the water straight above that point, as the game shows a round ending in it.
pub fn shot_end(water: Option<&bfe_sim::units::water::WaterState>, end: &mut bfe_sim::wire::cosmetics::Compact) {
    let (Some(water), Some(point)) = (water, end.view.position.as_mut()) else {
        return;
    };
    let level = water.level();
    if end.surface != WATER_SURFACE && end.surface != 5. && point[1] < level && water.over(point[0], point[2]) {
        // Back along its flight to the surface when it came down into the water, else straight up.
        let back = match end.view.direction {
            Some(d) if d[1] < -0.05 => ((level - point[1]) / -d[1]).min(8.),
            _ => 0.,
        };
        if let Some(d) = end.view.direction.filter(|_| back > 0.) {
            point[0] -= d[0] * back;
            point[2] -= d[2] * back;
        }
        point[1] = level;
        end.surface = WATER_SURFACE;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_shot_ending_under_water_the_battle_does_not_know_ends_on_its_surface() {
        let data = serde_json::json!({"grid":64,"cell":32.0,"height":-10.5,"offset":[1024.0,1024.0],"cells":[[31,34,0]],"look":{"OscillationEnable":[0.0]},"shownOnly":true});
        let water = from_data(&data);
        let mut end = bfe_sim::wire::cosmetics::Compact::default();
        end.view.position = Some([-13., -11.1, 80.]);
        shot_end(Some(&water), &mut end);
        assert_eq!((end.surface, end.view.position), (WATER_SURFACE, Some([-13., -10.5, 80.])));
        // Beside the cistern, or above the water, a shot ends where the battle says.
        for at in [[-40., -11.1, 80.], [-13., -9., 80.]] {
            let mut end = bfe_sim::wire::cosmetics::Compact::default();
            end.view.position = Some(at);
            shot_end(Some(&water), &mut end);
            assert_eq!((end.surface, end.view.position), (0., Some(at)));
        }
    }
}
