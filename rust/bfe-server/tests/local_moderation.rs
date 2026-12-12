//! End-to-end local moderation uses real authenticated sessions and the
//! operator's asynchronous writer. No public directory or accounts.
mod common;

use bfe_server::{
    config::ServerConfig, identity::ServerIdentity, local_server::LocalDedicatedServer,
    operator::OperatorStore, players,
};
use bfe_transport::{
    connection::Lane, crypto::Identity, endpoint::Endpoint, layout::network_contract as net,
};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn key(seed: u8) -> String {
    Identity::from_seed([seed; 32])
        .id
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

struct Player {
    socket: Endpoint,
    lines: Vec<String>,
}

impl Player {
    fn send(&mut self, kind: &str, text: &str) {
        let body = json!({"type":kind, "text":text});
        assert!(self
            .socket
            .send(Lane::Events, true, body.to_string().as_bytes())
            .unwrap());
        self.socket.flush().unwrap();
    }

    fn command(&mut self, text: &str) {
        self.send("player-command", text);
    }
    fn say(&mut self, text: &str) {
        self.send("chat", text);
    }

    fn wait(&mut self, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.socket
                .pump(&mut |lane, text, bytes, _| {
                    if lane == Lane::Events && text {
                        let message: Value = serde_json::from_slice(bytes).unwrap();
                        if message["type"] == "chat" {
                            self.lines
                                .push(message["text"].as_str().unwrap().to_owned());
                        }
                    }
                })
                .unwrap();
            if self.lines.iter().any(|s| s.contains(expected)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "Waiting for {expected:?}. Saw {:?}",
                self.lines
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

#[test]
fn privileges_follow_keys_and_private_controls_apply_to_one_connection() {
    let dir = std::env::temp_dir().join(format!("bfe-room-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut cfg = ServerConfig::from_json_value(&json!({
        "data":common::minimal_content_dir(&dir), "rotation":["swbf1/nab2:rep:conquest"],
        "discovery":false, "maxPlayers":3,"worldSpectators":true,
        "localModeration":{"adminKeys":[key(3)],"reservedAdminSlots":1,
            "worldSpectatorKeys":[key(5)],"filterWords":["example"],"voteToKick":true}
    }))
    .unwrap();
    cfg.game_port = Some(0);
    let id = ServerIdentity::load(&dir).unwrap();
    let store = OperatorStore::open(&dir).unwrap();
    assert!(store.is_open());
    let writer = players::install(&dir);
    assert!(writer.is_some());
    let mut server =
        LocalDedicatedServer::start(&cfg, &id, |_| false, |_, _, _, _, _, _| {}).unwrap();

    let connect = |seed, watch: Option<&str>| -> Result<Player, String> {
        let mut hello = json!({"name":"Rook","protocol":net::PROTOCOL,"profile":net::PROFILE,
            "simulation":net::SIMULATION,"content":server.fingerprint});
        if let Some(view) = watch {
            hello["spectate"] = json!(view);
        }
        let mut socket = Endpoint::connect(
            &format!("127.0.0.1:{}", server.port),
            Identity::from_seed([seed; 32]),
            id.inner.id,
            hello.to_string().as_bytes(),
        )
        .unwrap();
        socket
            .establish(Duration::from_secs(4), &mut |_, _, _, _| {})
            .map_err(|e| socket.failure(e))?;
        assert!(socket
            .send(
                Lane::Events,
                true,
                br#"{"type":"call","id":1,"method":"start"}"#
            )
            .unwrap());
        socket.flush().unwrap();
        Ok(Player {
            socket,
            lines: vec![],
        })
    };

    let mut first = connect(1, None).unwrap();
    let mut second = connect(2, None).unwrap();
    let reason = connect(4, None).err().unwrap();
    assert!(reason.contains("reserved"), "{reason}");
    let mut moderator = connect(3, None).unwrap();
    let reason = connect(4, Some("world")).err().unwrap();
    assert!(reason.contains("approved"), "{reason}");
    let mut observer = connect(5, Some("world")).unwrap();
    let _scores = connect(4, Some("scores")).unwrap();
    moderator.command("/players");
    moderator.wait("Rook #2");
    let list = server.udp.lock().unwrap().stats();
    let row = |n| list.iter().find(|p| p["id"] == key(n)).unwrap();
    assert_eq!(row(1)["name"], "Rook");
    assert_eq!(row(2)["name"], "Rook #2");
    assert_eq!(row(1)["localModerator"], false);
    assert_eq!(row(3)["localModerator"], true);
    let target = row(1)["connectionNumber"].as_u64().unwrap();
    second.command(&format!("/admin kick {target}"));
    second.wait("moderator access required");
    second.command(&format!("/vote kick {target}"));
    second.wait("Three other networks");
    second.command(&format!("/mute {target}"));
    second.wait("Muted for you");
    first.say("private test");
    moderator.wait("private test");
    second.command(&format!("/unmute {target}"));
    second.wait("Personal mute removed");
    first.say("ordinary example");
    second.wait("ordinary *******");
    observer.say("live commentary");
    observer.wait("live commentary");

    moderator.command(&format!("/admin silence {target}"));
    first.wait("silenced your chat");
    first.say("silenced message");
    first.wait("Message withheld.");
    moderator.command(&format!("/admin restore {target}"));
    first.wait("restored your chat");
    first.say("marker");
    second.wait("marker");
    assert!(second.lines.iter().all(|s| !matches!(
        s.as_str(),
        "private test" | "silenced message" | "live commentary"
    )));
    assert!(first.lines.iter().all(|s| !s.starts_with("/admin")));
    // A new connection has its own chat limit and can never inherit a role
    // from its name. Restore and removal are separately audited.
    let mut replacement = connect(6, Some("scores")).unwrap();
    replacement.command(&format!("/admin kick {target}"));
    replacement.wait("moderator access required");
    moderator.command(&format!("/admin kick {target}"));
    let deadline = Instant::now() + Duration::from_secs(4);
    while server.udp.lock().unwrap().has_peer(&key(1)) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let _rejoined = connect(1, None).unwrap();
    server.close();
    players::close(writer);
    store.close();
    let db = rusqlite::Connection::open(dir.join("operator.sqlite")).unwrap();
    let actions: Vec<String> = db
        .prepare("SELECT action FROM audit WHERE id=? ORDER BY rowid")
        .unwrap()
        .query_map([key(1)], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(actions, ["local-silence", "local-restore", "local-kick"]);
    assert_eq!(
        db.query_row("SELECT count(*) FROM bans", [], |r| r.get::<_, i32>(0))
            .unwrap(),
        0
    );
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}
