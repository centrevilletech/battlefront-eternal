use super::*;
use tokio::io::AsyncWrite;

#[test]
fn no_default_or_unrecognized_choice_enables_discord() {
    let mut settings = crate::settings::DesktopSettings::default();
    assert!(settings.discord_presence);
    assert_eq!(settings.discord_detail(), "off");
    for choice in ["off", "unknown", "full", "game"] {
        settings
            .presence
            .get_or_insert_with(Default::default)
            .discord = Some(choice.into());
        assert_eq!(
            settings.discord_detail(),
            if choice == "unknown" { "off" } else { choice }
        );
    }
    let mut publisher = DiscordPublisher::default();
    publisher.set(None);
    assert!(publisher.worker.is_none());
}

async fn ack(peer: &mut (impl AsyncWrite + Unpin), data: &Value) {
    let reply = json!({"cmd":"SET_ACTIVITY", "nonce":data["nonce"], "evt":null});
    peer.write_all(&encode_frame(OP_FRAME, &reply))
        .await
        .unwrap();
}

// Use a private name, never a player's running Discord. Exercise real Windows
// pipes and Unix sockets with the same peer, including a fragmented READY.
#[tokio::test]
async fn discord_session_waits_for_ready_keeps_the_socket_and_clears_on_off() {
    #[cfg(windows)]
    let path = format!(r"\\.\pipe\bfe-test-{}", std::process::id());
    #[cfg(windows)]
    let mut peer = tokio::net::windows::named_pipe::ServerOptions::new()
        .first_pipe_instance(true)
        .create(&path)
        .unwrap();
    #[cfg(unix)]
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let path = dir.path().join("ipc").to_string_lossy().into_owned();
    #[cfg(unix)]
    let listener = tokio::net::UnixListener::bind(&path).unwrap();

    let paths = [path];
    let connected = AtomicBool::new(false);
    let (tx, rx) = watch::channel(Some(json!({"details":"In the menus"})));
    let client = run(rx, &paths, "123", &connected);
    let server = async {
        #[cfg(windows)]
        peer.connect().await.unwrap();
        #[cfg(unix)]
        let (mut peer, _) = listener.accept().await.unwrap();

        let hello = read_frame(&mut peer).await.unwrap();
        assert_eq!(hello.op, OP_HANDSHAKE);
        assert_eq!(hello.data, json!({"v":1, "client_id":"123"}));
        let ready = encode_frame(OP_FRAME, &json!({"cmd":"DISPATCH","evt":"READY"}));
        peer.write_all(&ready[..5]).await.unwrap();
        // The player changed scenes while Discord was starting.
        let battle = json!({"details":"Online: Naboo", "state":"Example server"});
        tx.send(Some(battle.clone())).unwrap();
        peer.write_all(&ready[5..]).await.unwrap();
        let set = read_frame(&mut peer).await.unwrap();
        assert_eq!(set.op, OP_FRAME);
        assert_eq!(set.data["cmd"], "SET_ACTIVITY");
        assert_eq!(
            set.data["args"],
            json!({"pid":std::process::id(),"activity":battle})
        );
        assert!(!connected.load(Ordering::Relaxed));
        ack(&mut peer, &set.data).await;
        peer.write_all(&encode_frame(OP_PING, &json!({"n":1})))
            .await
            .unwrap();
        let pong = read_frame(&mut peer).await.unwrap();
        assert_eq!(pong.op, OP_PONG);
        assert_eq!(pong.data["n"], 1);
        assert!(connected.load(Ordering::Relaxed));

        tx.send(Some(json!({"details":"Pending menu"}))).unwrap();
        tx.send(None).unwrap();
        let clear = read_frame(&mut peer).await.unwrap();
        assert_eq!(clear.data["cmd"], "SET_ACTIVITY");
        assert_ne!(clear.data["nonce"], set.data["nonce"]);
        assert_eq!(clear.data["args"], json!({"pid":std::process::id()}));
        ack(&mut peer, &clear.data).await;
        drop(tx);
    };
    timeout(Duration::from_secs(3), async {
        tokio::join!(client, server);
    })
    .await
    .unwrap();
    assert!(!connected.load(Ordering::Relaxed));
}
