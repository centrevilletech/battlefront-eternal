//! Two same-named, authenticated players on a loopback match. Reports stay on
//! the private connection, and evidence goes through the actual writer thread.
mod common;

use bfe_server::{
    config::ServerConfig, identity::ServerIdentity, local_server::LocalDedicatedServer,
    operator::OperatorStore, players,
};
use bfe_transport::{
    connection::Lane, crypto::Identity, endpoint::Endpoint, layout::network_contract as contract,
};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn lines(peer: &mut Endpoint, out: &mut Vec<String>) {
    peer.pump(&mut |lane, text, bytes, _| {
        if text && lane == Lane::Events {
            let v: Value = serde_json::from_slice(bytes).unwrap();
            if v["type"] == "chat" {
                out.push(v["text"].as_str().unwrap().to_string());
            }
        }
    })
    .unwrap();
}

#[test]
fn duplicate_names_do_not_route_or_disclose_a_private_report() {
    let dir = std::env::temp_dir().join(format!("bfe-private-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = ServerConfig {
        data: common::minimal_content_dir(&dir)
            .to_string_lossy()
            .into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        discovery: false,
        game_port: Some(0),
        ..Default::default()
    };
    let srv_id = ServerIdentity::load(&dir).unwrap();
    let store = OperatorStore::open(&dir).unwrap();
    assert!(store.is_open());
    let writer = players::install(&dir);
    assert!(writer.is_some());
    let mut server =
        LocalDedicatedServer::start(&cfg, &srv_id, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let connect = |seed| {
        let id = Identity::from_seed([seed; 32]);
        let key: String = id.id.iter().map(|b| format!("{b:02x}")).collect();
        let hello = json!({"name":"Rook","protocol":contract::PROTOCOL,"profile":contract::PROFILE,
            "simulation":contract::SIMULATION,"content":server.fingerprint});
        let mut client = Endpoint::connect(
            &format!("127.0.0.1:{}", server.port),
            id,
            srv_id.inner.id,
            hello.to_string().as_bytes(),
        )
        .unwrap();
        client
            .establish(Duration::from_secs(5), &mut |_, _, _, _| {})
            .unwrap();
        assert!(client
            .send(
                Lane::Events,
                true,
                br#"{"type":"call","id":1,"method":"start"}"#
            )
            .unwrap());
        client.flush().unwrap();
        (client, key)
    };
    let (mut target, target_id) = connect(13);
    let (mut reporter, reporter_id) = connect(47);
    assert!(reporter
        .send(
            Lane::Events,
            true,
            br#"{"type":"player-report","text":"/report"}"#
        )
        .unwrap());
    reporter.flush().unwrap();
    let (mut seen, mut others) = (Vec::new(), Vec::new());
    let mut sent = false;
    let start = Instant::now();
    loop {
        lines(&mut reporter, &mut seen);
        lines(&mut target, &mut others);
        if !sent {
            if let Some(code) = seen.iter().find_map(|s| s.strip_suffix("  Rook")) {
                let command =
                    json!({"type":"player-report","text":format!("/report {code} vision")});
                assert!(reporter
                    .send(Lane::Events, true, command.to_string().as_bytes())
                    .unwrap());
                reporter.flush().unwrap();
                sent = true;
            }
        }
        if seen.iter().any(|s| s.contains("queued privately")) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "{seen:?}");
        std::thread::sleep(Duration::from_millis(3));
    }
    for _ in 0..10 {
        lines(&mut target, &mut others);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(others.is_empty(), "{others:?}");
    // A witness present before the departure may still select that exact
    // connection. Another active "Rook" remains in the same battle.
    let (mut witness, witness_id) = connect(82);
    server.kick(&target_id, "test departure");
    witness
        .send(
            Lane::Events,
            true,
            br#"{"type":"player-report","text":"/report"}"#,
        )
        .unwrap();
    witness.flush().unwrap();
    let start = Instant::now();
    let mut list = Vec::new();
    let mut reported = false;
    loop {
        lines(&mut witness, &mut list);
        if !reported {
            if let Some(code) = list.iter().find_map(|s| s.strip_suffix("  Rook (left)")) {
                let command =
                    json!({"type":"player-report","text":format!("/report {code} abuse")});
                witness
                    .send(Lane::Events, true, command.to_string().as_bytes())
                    .unwrap();
                witness.flush().unwrap();
                reported = true;
            }
        }
        if list.iter().any(|s| s.contains("queued privately")) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "{list:?}");
        std::thread::sleep(Duration::from_millis(3));
    }
    server.close();
    players::close(writer);
    store.close();
    let db = rusqlite::Connection::open(dir.join("operator.sqlite")).unwrap();
    let record = db
        .query_row(
            "SELECT reporter,target,reason FROM reports WHERE reason='vision'",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(record, (reporter_id, target_id.clone(), "vision".into()));
    assert_eq!(
        db.query_row(
            "SELECT target FROM reports WHERE reporter=? AND reason='abuse'",
            [witness_id],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        target_id
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM bans", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        0
    );
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}
