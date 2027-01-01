//! Controller assistance operates on the displayed, visible enemy under the reticle.
//! These small gains are inferred from the console behaviour. They are not weapon data.
#[derive(Clone, Copy, Default)]
pub struct Assist {
    pub slowdown: f64,
    pub follow: [f64; 2],
    pub target: Option<[f64; 3]>,
}

fn angles(d: [f64; 3]) -> [f64; 2] {
    [d[0].atan2(d[2]), d[1].atan2(d[0].hypot(d[2]))]
}

fn direction(from: [f64; 3], to: [f64; 3]) -> Option<[f64; 3]> {
    let d: [f64; 3] = std::array::from_fn(|i| to[i] - from[i]);
    let length = d[0].hypot(d[2]).hypot(d[1]);
    (1.0..=60.).contains(&length).then(|| d.map(|v| v / length))
}

fn in_cone(a: [f64; 3], b: [f64; 3], degrees: f64) -> bool {
    a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>() >= degrees.to_radians().cos()
}

impl Assist {
    pub fn for_target(
        origin: [f64; 3],
        facing: [f64; 3],
        point: [f64; 3],
        moving: bool,
        local: bool,
    ) -> Option<Self> {
        let desired = direction(origin, point)?;
        if !in_cone(facing, desired, 3.) {
            return None;
        }
        let mut result = Self {
            slowdown: 0.45,
            ..Self::default()
        };
        if local {
            if moving {
                let [a, b] = angles(facing);
                let [yaw, pitch] = angles(desired);
                let delta = yaw - a;
                // Positive look counts turn right and down. Bound the follow per fixed tick.
                result.follow = [delta.sin().atan2(delta.cos()), pitch - b]
                    .map(|d| (-d * 128.).clamp(-1.5, 1.5));
            }
            result.target = Some(point);
        }
        Some(result)
    }

    pub fn round(origin: [f64; 3], [yaw, pitch]: [f64; 2], target: [f64; 3]) -> Option<[f64; 2]> {
        let desired = direction(origin, target)?;
        let facing = [
            yaw.sin() * pitch.cos(),
            pitch.sin(),
            yaw.cos() * pitch.cos(),
        ];
        if !in_cone(facing, desired, 1.25) {
            return None;
        }
        // Bend only halfway toward the centre. Near misses outside the small muzzle cone stay misses.
        Some(angles(std::array::from_fn(|i| facing[i] + desired[i])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_visible_target_slows_the_pad_and_only_local_moving_players_get_follow() {
        let eye = [0.; 3];
        let view = [0., 0., 1.];
        let enemy = [0.25, 0., 20.];
        let online = Assist::for_target(eye, view, enemy, true, false).unwrap();
        assert!(online.slowdown > 0.);
        assert_eq!((online.target, online.follow), (None, [0.; 2]));
        let local = Assist::for_target(eye, view, enemy, true, true).unwrap();
        assert_eq!(local.target, Some(enemy));
        assert!(local.follow[0] < 0. && local.follow[0] >= -1.5);
        assert_eq!(
            Assist::for_target(eye, view, enemy, false, true)
                .unwrap()
                .follow,
            [0.; 2]
        );
        assert!(Assist::for_target(eye, view, [2., 0., 20.], true, true).is_none());
        let turn = Assist::round(eye, [0.; 2], enemy).unwrap();
        assert!(turn[0] > 0. && turn[0] < 0.25_f64.atan2(20.));
        assert!(Assist::round(eye, [0.; 2], [0.55, 0., 20.]).is_none());
        assert!(Assist::round(eye, [0.; 2], [0., 0., -20.]).is_none());
    }
}
