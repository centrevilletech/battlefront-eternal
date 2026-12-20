//! Mission-controlled 2005 flyer routes. A path's editor name identifies a
//! single route. The Name inside Properties can address a whole group.

use bfe_content::Value;
use std::rc::Rc;
use three::Vector3;

#[derive(Debug, Default)]
pub struct FlyerPaths(Vec<FlyerPath>);

#[derive(Debug)]
pub(crate) struct FlyerPath {
    name: Rc<str>,
    group: Option<Rc<str>>,
    class: Option<Rc<str>>,
    pub points: Rc<[[f64; 3]]>,
    /// Typed paths have always been candidates for launches out of hangars.
    pub hangar: bool,
    /// None retains the map's ordinary launch policy.
    pub enabled: Option<bool>,
}

fn label(value: &Value) -> Option<Rc<str>> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn point(node: &Value) -> Option<[f64; 3]> {
    let [x, y, z] = node.get("position")?.as_array()? else {
        return None;
    };
    let xyz = [x.as_f64()?, y.as_f64()?, z.as_f64()?];
    xyz.iter().all(|v| (*v as f32).is_finite()).then_some(xyz)
}

impl FlyerPath {
    fn read(path: &Value) -> Option<Self> {
        let name = label(path.get("name")?)?;
        let (tag, suffix) = name.split_once(' ')?;
        let hangar = tag.eq_ignore_ascii_case("type_entitypath");
        if suffix.trim().is_empty() || !(hangar || tag.eq_ignore_ascii_case("entitypath")) {
            return None;
        }
        let properties = path.get("properties");
        let group = properties.and_then(|p| p.get("Name")).and_then(label);
        let class = match properties.and_then(|p| p.get("Class")) {
            Some(value) => Some(label(value)?),
            None => None,
        };
        // A missing waypoint could send a pilot straight through an obstacle.
        // Reject a broken chain as a unit. Never reverse a landing approach.
        let nodes = path.get("nodes")?.as_array()?;
        if nodes.len() < 2 {
            return None;
        }
        let points = nodes.iter().map(point).collect::<Option<Vec<_>>>()?.into();
        Some(Self {
            name,
            group,
            class,
            points,
            hangar,
            enabled: None,
        })
    }

    fn matches(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
            || self
                .group
                .as_ref()
                .is_some_and(|group| group.eq_ignore_ascii_case(name))
    }

    pub(crate) fn permits(&self, vehicle_type: &str) -> bool {
        self.class
            .as_ref()
            .is_none_or(|c| c.eq_ignore_ascii_case(vehicle_type))
    }
}

impl FlyerPaths {
    pub(crate) const fn new() -> Self {
        Self(Vec::new())
    }

    pub(crate) fn read(world: &Value) -> Self {
        let paths = world.get("paths").and_then(Value::as_array).unwrap_or(&[]);
        Self(paths.iter().filter_map(FlyerPath::read).collect())
    }

    pub(crate) fn set(&mut self, name: &str, enabled: bool) -> bool {
        let mut found = false;
        for path in &mut self.0 {
            if path.matches(name) {
                path.enabled = Some(enabled);
                found = true;
            }
        }
        found
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (usize, &FlyerPath)> {
        self.0.iter().enumerate()
    }

    pub(crate) fn get(&self, index: usize) -> Option<&FlyerPath> {
        self.0.get(index)
    }

    /// A ground battle's pilot already has an objective. Only join a leg
    /// that advances toward it, and approach the start in authored order.
    pub(crate) fn toward(
        &self,
        vehicle_type: &str,
        from: &Vector3,
        goal: &Vector3,
    ) -> Option<(usize, &FlyerPath)> {
        let distance = from.distance_to_squared(goal);
        self.choose(vehicle_type, |points| {
            let v = |[x, y, z]: [f64; 3]| Vector3::new(x, y, z);
            let start = v(points[0]);
            let end = v(*points.last()?);
            if end.distance_to_squared(goal) >= distance
                || from.distance_to_squared(&start) >= distance
                || from.distance_to_squared(&start) > from.distance_to_squared(&end)
            {
                return None;
            }
            Some(from.distance_to(&start) + end.distance_to(goal))
        })
    }

    /// Prefer a route authored for this class, then the closest usable entry.
    /// Equal scores keep file order. Each caller supplies its own approach test.
    pub(crate) fn choose(
        &self,
        vehicle_type: &str,
        mut score: impl FnMut(&[[f64; 3]]) -> Option<f64>,
    ) -> Option<(usize, &FlyerPath)> {
        self.iter()
            .filter(|(_, p)| p.enabled == Some(true) && p.permits(vehicle_type))
            .filter_map(|(i, p)| Some((i, p, score(&p.points)?)))
            .min_by(|a, b| {
                b.1.class
                    .is_some()
                    .cmp(&a.1.class.is_some())
                    .then_with(|| a.2.total_cmp(&b.2))
            })
            .map(|(i, p, _)| (i, p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_content::json::parse;

    #[test]
    fn flyer_path_groups_preserve_file_order_and_vehicle_class() {
        let mut paths = FlyerPaths::read(&parse(r#"{"paths":[
            {"name":"entitypath east","properties":{"Name":"supply"},"nodes":[{"position":[2,3,4]},{"position":[2,3,9]}]},
            {"name":"entitypath west","properties":{"Name":"supply"},"nodes":[{"position":[2,3,4]},{"position":[2,3,-9]}]},
            {"name":"type_EntityPath north","properties":{"Name":"supply","Class":"Transport"},
             "nodes":[{"position":[9,3,4]},{"position":[9,3,7]}]}
        ]}"#).unwrap());
        let pick =
            |paths: &FlyerPaths, class| paths.choose(class, |p| Some(p[0][0])).map(|(i, _)| i);
        assert_eq!(pick(&paths, "fighter"), None);
        assert!(paths.set("Supply", true));
        assert!(paths.set("supply", true));
        assert_eq!(pick(&paths, "fighter"), Some(0));
        assert_eq!(pick(&paths, "transport"), Some(2));
        assert!(paths.set("entitypath EAST", false));
        assert_eq!(pick(&paths, "fighter"), Some(1));
        assert!(paths.set("supply", false));
        assert_eq!(pick(&paths, "transport"), None);
    }

    #[test]
    fn flyer_path_requires_a_forward_leg_toward_the_ground_objective() {
        let mut paths = FlyerPaths::read(
            &parse(
                r#"{"paths":[
            {"name":"entitypath outbound","nodes":[{"position":[10,50,0]},{"position":[90,50,0]}]},
            {"name":"entitypath remote","nodes":[{"position":[300,50,0]},{"position":[95,50,0]}]}
        ]}"#,
            )
            .unwrap(),
        );
        let near = Vector3::new(0., 50., 0.);
        let far = Vector3::new(100., 50., 0.);
        assert!(paths.set("entitypath remote", true));
        assert!(paths.toward("fighter", &near, &far).is_none());
        assert!(paths.set("entitypath outbound", true));
        assert_eq!(
            paths.toward("fighter", &near, &far).map(|(id, _)| id),
            Some(0)
        );
        assert!(paths.toward("fighter", &far, &near).is_none());
        assert!(paths.set("entitypath outbound", false));
        assert!(paths.toward("fighter", &near, &far).is_none());
    }

    #[test]
    fn flyer_path_rejects_other_tags_and_broken_waypoints_without_bridging_gaps() {
        let mut paths = FlyerPaths::read(&parse(r#"{"paths":[
            {"name":"spawn","properties":{"Name":"gate"},"nodes":[{"position":[0,0,0]},{"position":[1,1,1]}]},
            {"name":"type_entityformation gate","nodes":[{"position":[0,0,0]},{"position":[1,1,1]}]},
            {"name":"entitypath short","nodes":[{"position":[0,0,0]}]},
            {"name":"entitypath broken","properties":{"Class":42},"nodes":[{"position":[0,0,0]},{"position":[1,1,1]}]},
            {"name":"entitypath gap","nodes":[{"position":[0,0,0]},{"position":[0,null,0,0]},{"position":[1,1,1]}]},
            {"name":"entitypath huge","nodes":[{"position":[0,0,0]},{"position":[0,1e99,0]}]}
        ]}"#).unwrap());
        assert_eq!(paths.iter().count(), 0);
        assert!(!paths.set("gate", true));
    }
}
