//! Descriptive operator status only. The comparison runs on a status
//! request. Neither these tallies nor the comparison enter shared evidence.
use super::{Review, HISTORY, INTERVAL};
use serde_json::{json, Value};

impl Review {
    pub(crate) fn window(&self) -> Option<Value> {
        let first = self.samples.front()?;
        let last = self.samples.back()?;
        if self.samples.len() != HISTORY
            || last.tick.checked_sub(first.tick)? != INTERVAL * (HISTORY as u32 - 1)
        {
            return None;
        }
        let before = first.decisions;
        let after = last.decisions;
        // A role or roster change can reset a score. Do not compare different rows.
        let kills = match (first.tally, last.tally) {
            (Some((old, start)), Some((current, end))) if old == current => end.checked_sub(start),
            _ => None,
        };
        Some(json!({
            "fromTick":first.tick, "throughTick":last.tick,
            "netKills":kills,
            "commands":after.accepted.checked_sub(before.accepted)?,
            "rejected":after.rejected.checked_sub(before.rejected)?,
            "late":after.late.checked_sub(before.late)?,
            "views":after.views.checked_sub(before.views)?,
            "limitedViews":after.limited_views.checked_sub(before.limited_views)?,
            "divergentAim":after.divergent_aim.checked_sub(before.divergent_aim)?,
            "highCounts":[],
        }))
    }
}

/// Highlight a high count only with at least eight comparable windows.
/// The upper fence is Q3 + 1.5 (Q3 - Q1). Ignore isolated occurrences even
/// when the rest of the lobby has zero. No client trust decision reads it.
pub(crate) fn mark_high_counts(players: &mut [Value]) {
    if players.len() < 8 {
        return;
    }
    for metric in [
        "netKills",
        "rejected",
        "late",
        "limitedViews",
        "divergentAim",
    ] {
        let mut counts: Vec<f64> = players
            .iter()
            .filter_map(|p| p["reviewWindow"][metric].as_f64())
            .collect();
        let n = counts.len();
        if n < 8 {
            continue;
        }
        counts.sort_unstable_by(f64::total_cmp);
        let (low, high) = (counts[n / 4], counts[3 * n / 4]);
        let fence = high + 1.5 * (high - low);
        for player in &mut *players {
            if player["reviewWindow"][metric]
                .as_f64()
                .is_some_and(|v| v >= 3. && v > fence)
            {
                if let Some(list) = player["reviewWindow"]["highCounts"].as_array_mut() {
                    list.push(json!(metric));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::Sample;
    use bfe_sim::players::fair_play::Decisions;

    #[test]
    fn status_uses_complete_comparable_windows_and_keeps_tallies_local() {
        let mut r = Review::new(0.);
        for i in 0..(HISTORY as u32) {
            assert!(r.window().is_none());
            r.samples.push_back(Sample {
                tick: i * INTERVAL,
                tally: Some((1, 10 + (i / 6) as i32)),
                decisions: Decisions {
                    accepted: 100 + 60 * i,
                    views: i * 20,
                    limited_views: i,
                    ..Default::default()
                },
                rtt: None,
                dropped: 0,
            });
        }
        let stats = r.window().unwrap();
        assert_eq!(stats["netKills"], 5);
        assert_eq!(stats["commands"], 1800);
        assert_eq!(stats["limitedViews"], 30);
        let history = r.history(None).to_string();
        assert!(!history.contains("netKills") && !history.contains("highCounts"));
        r.samples.back_mut().unwrap().tally = Some((7, 1000));
        assert!(r.window().unwrap()["netKills"].is_null());
        r.samples.back_mut().unwrap().decisions.accepted = 1;
        assert!(r.window().is_none());
    }

    #[test]
    fn high_counts_need_enough_peers_and_repeated_events() {
        let ordinary = json!({"reviewWindow":{"netKills":1,"late":0,"highCounts":[]}});
        let mut players = vec![ordinary.clone(); 7];
        players[0]["reviewWindow"]["netKills"] = json!(18);
        players[0]["reviewWindow"]["late"] = json!(2);
        players.push(json!({"reviewWindow":null}));
        mark_high_counts(&mut players);
        assert_eq!(players[0]["reviewWindow"]["highCounts"], json!([]));
        players.push(ordinary);
        mark_high_counts(&mut players);
        assert_eq!(
            players[0]["reviewWindow"]["highCounts"],
            json!(["netKills"])
        );
        assert!(players[7]["reviewWindow"].is_null());
    }
}
