//! Invented barriers shared by the 2005 search budget and allocation tests.

pub fn panels() -> Vec<serde_json::Value> {
    // The only door is behind the soldier. Overlapping panels around the
    // room use up the first local search before it can turn back outside.
    let mut panels = Vec::new();
    let mut panel = |x: f64, z: f64, hx: f64, hz: f64| {
        panels.push(serde_json::json!({
            "sourceIndex": panels.len(), "enabled": true, "flags": 1,
            "xfrm": [1,0,0,0,1,0,0,0,-1,x,0,-z], "size": [hx,2,hz]
        }));
    };
    for x in [-4., 4.] {
        panel(x, 8., 4.1, 0.6);
    }
    for side in [1., -1.] {
        for z in [-4., 4.] {
            panel(side * 8., z, 0.6, 4.1);
        }
        panel(side * 5., -8., 3., 0.6);
    }
    panels
}

pub fn streamed_route() -> Vec<u8> {
    // The first hub is inside the room. The path to the next hub crosses
    // its front wall. The only way out is to turn back through the door.
    let data = serde_json::json!({"schema": 2, "plan": {
        "hubs": [
            {"position":[0,0,-5],"radius":1},
            {"position":[0,0,0],"radius":0.5},
            {"position":[0,0,60],"radius":3}
        ],
        "arcs": [{"start":0,"end":1,"filterFlags":1},{"start":1,"end":2,"filterFlags":1}]
    }, "barriers": panels()});
    serde_json::to_vec(&data).unwrap()
}
