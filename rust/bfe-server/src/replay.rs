//! The operator records public snapshots from the publication ring. There is no
//! synthetic player, acknowledgement, team reservation or network session.
use crate::world_worker::NativeWorldHost;
use bfe_storage::replay::{
    stream::{Setup, Stream},
    Header, Source,
};
use bfe_transport::layout::network_contract;

pub(crate) fn start(
    w: &NativeWorldHost,
    dir: &std::path::Path,
    show_names: bool,
) -> Option<Stream> {
    if !w.world_admitted {
        return None;
    }
    let query = bfe_content::mission::Query::parse(&w.query);
    let mode = match query.get("mode") {
        "" => "conquest",
        mode => mode,
    }
    .to_string();
    let table = (w.family == bfe_family::GameFamily::Swbf2).then(|| {
        use bfe_sim::wire::revisions::*;
        Table::of(if mode == "ass" { WRITES_SPACE } else { WRITES }).text()
    });
    let header = Header {
        source: Source::Server,
        family: w.family.as_str().into(),
        map: w.map.clone(),
        query: bfe_storage::replay::stream::battle_query(&w.query),
        simulation: network_contract::SIMULATION.into(),
        protocol: network_contract::PROTOCOL as u32,
        fingerprint: w.fingerprint.clone(),
        tick_rate: 60,
        setup: serde_json::to_value(Setup {
            era: match query.get("era") {
                "" => bfe_content::mission::era_of_side(query.get("side")).unwrap_or("cw"),
                era => era,
            }
            .into(),
            mode,
            table,
            registry: w.registry_message(),
            scores_only: false,
            show_names,
        })
        .ok()?,
    };
    Stream::create(dir, &header)
        .map_err(|e| eprintln!("Replay recording unavailable: {e}"))
        .ok()
}
pub(crate) fn sample(w: &NativeWorldHost, stream: &mut Option<Stream>) {
    let Some(record) = stream.as_mut() else {
        return;
    };
    let tick = w.tick;
    if record.last() == Some(tick) {
        return;
    }
    let base = if record.needs_key(tick) {
        None
    } else {
        record.last()
    };
    let result = w.context.owned(|world| {
        world.record_shared_snapshot(w.admitted_handles.publication, tick, base, |parts| {
            record.frame(tick, parts)
        })
    });
    if let Ok(Some(Err(error))) = w.context.owned(|world| {
        world
            .recorded_battle_events(w.admitted_handles.publication)
            .map(|events| -> std::io::Result<()> {
                for e in events.cosmetics() {
                    record.event(tick, bfe_storage::replay::stream::COSMETIC, &e.bytes)?;
                }
                for e in events.gameplay() {
                    record.combat(
                        tick,
                        e.id as u32,
                        e.generation as u32,
                        e.tick as u32,
                        e.schema as u16,
                        &e.payload,
                    )?;
                }
                Ok(())
            })
    }) {
        eprintln!("Replay event recording stopped: {error}");
        record.abort();
        *stream = None;
        return;
    }
    let error = match result {
        Ok(Ok(Some(Err(error)))) => Some(error.to_string()),
        Ok(Err(error)) => Some(error.into()),
        Err(error) => Some(format!("{error:?}")),
        _ => None,
    };
    if let Some(error) = error {
        eprintln!("Replay recording stopped: {error}");
        record.abort();
        *stream = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::time::Instant;

    #[global_allocator]
    static ALLOC: bfe_test_alloc::Allocator<false> = bfe_test_alloc::Allocator::new();

    #[test]
    #[ignore = "requires BFE_CONTENT_DIR"]
    fn recording_a_dedicated_battle_preserves_pilot_bytes_and_allocates_nothing() {
        let content = std::path::PathBuf::from(std::env::var_os("BFE_CONTENT_DIR").unwrap());
        let dir = std::env::temp_dir().join(format!("bfe-server-recording-{}", std::process::id()));
        let mut reference = None;
        for enabled in [false, true] {
            let mut world = NativeWorldHost::load_for(
                &content,
                "?map=nab2&side=rep&ai=classic&seed=7",
                1,
                bfe_family::GameFamily::Swbf1,
                bfe_family::Gate::BUILT,
            )
            .unwrap();
            world
                .add_player("pilot", "Pilot", false, true, false)
                .unwrap();
            world.links.push(bfe_sim::gen::WirePublicationLink {
                id: world.native_by_client["pilot"],
                ..Default::default()
            });
            world.handle_start("pilot", 1000.);
            let mut file = enabled.then(|| start(&world, &dir, true).unwrap());
            let mut digest = Sha256::new();
            let mut costs = Vec::with_capacity(3600);
            let mut packets = 0;
            for i in 1..=3600 {
                let now = 1000. + f64::from(i) * (1000. / 60.);
                let frame = world.step(now, now as _).unwrap();
                let start = Instant::now();
                let (_, allocations) = bfe_test_alloc::measure_thread(|| sample(&world, &mut file));
                costs.push(start.elapsed().as_secs_f64() * 1e6);
                assert_eq!(allocations, 0, "recorder allocations at {i}");
                assert_eq!(file.is_some(), enabled);
                if let Some(frame) = frame {
                    for packet in frame
                        .shared
                        .iter()
                        .flat_map(|g| &g.parts)
                        .chain(frame.own_packets.iter().map(|p| &p.bytes))
                    {
                        digest.update(packet);
                        packets += 1;
                    }
                }
            }
            drop(file);
            assert!(packets > 0);
            let hash = digest.finalize();
            if let Some(expected) = reference {
                assert_eq!(hash, expected);
            } else {
                reference = Some(hash);
            }
            costs.sort_by(f64::total_cmp);
            println!("Dedicated Naboo recording={enabled}: {packets} pilot packets, SHA256 {hash:x}, zero allocations, mean {:.3} us, p95 {:.3} us, max {:.3} us",costs.iter().sum::<f64>()/3600.,costs[3420],costs[3599]);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
