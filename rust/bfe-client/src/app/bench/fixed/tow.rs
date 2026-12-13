//! Controlled presentation fixture for the last frame of an offline bench.
//! It uses both live Hoth rigs and the regular schema-8 decoder. It neither
//! executes a gameplay action nor changes an authoritative simulation tick.
use crate::online::{receiver::Receiver, replay::Replay, replicas::Replicas};
use bfe_presentation::network_layout::{net_kind as k, net_record as r};

pub(super) fn stage(
    mode: &str,
    online: &Replicas,
    receiver: &mut Receiver,
    replay: &mut Replay,
) -> Result<(), String> {
    let find = |class| {
        receiver
            .active_slots()
            .filter(|(_, row)| {
                row[r::KIND] == k::VEHICLE as f64
                    && row[r::DEAD] == 0.
                    && online.class_name(row[r::CLASS_ID] as usize) == class
            })
            .min_by_key(|(_, row)| row[r::ID] as u32)
            .map(|(slot, _)| slot)
    };
    let craft = find("all_fly_snowspeeder").ok_or("tow fixture needs a live snowspeeder")?;
    let walker = receiver.facts[find("imp_walk_atat").ok_or("tow fixture needs a live walker")?];
    let winding = match mode {
        "empty" | "attached" | "released" => 0.,
        "wrapped" => 1.75 * std::f64::consts::PI,
        _ => return Err("expected tow=empty, attached, wrapped or released".into()),
    };
    // Use the current record, without borrowing the delayed pose of the
    // parked craft. It is still posed, skinned and culled by the hull owner.
    let row = &mut receiver.facts[craft];
    let owner = (row[r::ID], row[r::GENERATION]);
    replay.fleet.identity = Some(owner);
    replay.fleet.state = None;
    for (i, delta) in [-25., 12., 4.].into_iter().enumerate() {
        row[r::POSITION + i] = walker[r::POSITION + i] + delta;
    }
    row[r::STATE] = 2.;
    let mut summary = [0.; r::STRIDE];
    summary[r::ID] = owner.0;
    summary[r::GENERATION] = owner.1;
    summary[r::KIND] = k::SUMMARY as f64;
    summary[r::SCHEMA] = 8.;
    summary[r::TICK] = receiver.latest;
    let target = walker[r::ID] as u32;
    let mut publish = |id: u32| -> Result<(), String> {
        let body = (
            owner.0 as u32,
            id,
            walker[r::GENERATION] as u32,
            [0., 4., 3.5],
            "",
            -1.41,
            winding,
        );
        receiver.publications.push(
            &summary,
            &serde_json::to_vec(&body).map_err(|e| e.to_string())?,
        );
        Ok(())
    };
    if mode != "empty" {
        publish(target)?;
    }
    if mode == "released" {
        publish(0)?;
    }
    eprintln!(
        "fixed battle staged tow mode={mode} craft={} walker={target}",
        owner.0
    );
    Ok(())
}
