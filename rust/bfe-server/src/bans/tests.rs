use super::*;
use crate::{
    config::ServerConfig,
    identity::ServerIdentity,
    trust::{Access, Outage},
};
use std::sync::Mutex;

struct Fixture {
    signer: ServerIdentity,
    reply: Mutex<String>,
    dir: PathBuf,
}

impl Fixture {
    fn new() -> Arc<Self> {
        let signer = ServerIdentity::generate().unwrap();
        let dir = std::env::temp_dir().join(format!("bfe-online-{}", signer.id));
        fs::create_dir(&dir).unwrap();
        Arc::new(Self {
            signer,
            reply: Mutex::new(String::new()),
            dir,
        })
    }
    fn publish(&self, p: &Value) {
        let payload = p.to_string();
        *self.reply.lock().unwrap() = json!({"publicKey": self.signer.public_key, "payload": p,
            "signature": self.signer.sign(&payload)})
        .to_string();
    }
    fn cache(self: &Arc<Self>, config: Option<&ServerConfig>) -> BanCache<Self> {
        BanCache::directory(
            self.clone(),
            self.dir.join("master-ban-key"),
            "https://test.invalid",
            config.map(|c| {
                (
                    self.signer.id.as_str(),
                    c.moderation.request(c.honor_global_bans),
                )
            }),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl BanRequester for Fixture {
    fn request_text(&self, path: &str) -> Result<String, String> {
        match path {
            "/v1/info" => Ok(json!({"publicKey": self.signer.public_key}).to_string()),
            "/v1/bans" => Ok(self.reply.lock().unwrap().clone()),
            _ => Err("unsupported".into()),
        }
    }
    fn scoped(&self, _: &Value) -> Result<String, String> {
        self.request_text("/v1/bans")
    }
}

fn config() -> ServerConfig {
    ServerConfig::from_json_value(&json!({
        "onlineNoticeAccepted":true, "moderationNetwork":"blue", "verifiedOnly":true,
        "minimumAccountDays":7, "minimumStandingDays":2, "banOutagePolicy":"requireFresh",
        "shareReports":true,
    }))
    .unwrap()
}

#[test]
fn policies_round_trip_and_invalid_values_stop_startup() {
    let c = config();
    assert_eq!(
        ServerConfig::from_json_value(&c.to_json_value())
            .unwrap()
            .moderation,
        c.moderation
    );
    assert!(c.moderation.check_online(false).is_err());
    assert!(c.moderation.check_online(true).is_ok());
    for values in [
        json!({"moderationNetwork":"A"}),
        json!({"moderationNetwork":"global"}),
        json!({"moderationNetwork":"a/b"}),
        json!({"minimumStandingDays":1}),
        json!({"verifiedOnly": true}),
        json!({"shareReports":true}),
        json!({"shareReports":true, "moderationNetwork":"blue", "recordPlayers":false}),
        json!({"honorGlobalBans":false, "banOutagePolicy":"requireFresh"}),
        json!({"moderationNetwork":"blue","verifiedOnly":true,"minimumAccountDays":3651}),
        json!({"banOutagePolicy":"silent"}),
        json!({"verifiedOnly":"no"}),
    ] {
        assert!(ServerConfig::from_json_value(&values).is_err(), "{values}");
    }
    let plain = ServerConfig::default();
    assert!(plain.moderation.check_online(false).is_ok());
    assert!(plain.to_json_value().get("moderationNetwork").is_none());
}

#[test]
fn cache_restarts_with_authenticated_bytes_and_preserves_decisions_on_bad_updates() {
    let f = Fixture::new();
    let mut live = f.cache(None);
    let player = "cd".repeat(32);
    let at = now();
    let ms = at.as_millis();
    let p = json!({"issued":ms, "expires":ms+300000, "revision":5,
        "bans":[{"player":player,"expires":ms+86400000}]});
    f.publish(&p);
    live.refresh().unwrap();
    assert!(live.contains(&player));
    assert_eq!(live.health()["saved"], true);
    let loaded = f.cache(None);
    assert!(loaded.contains(&player));
    assert_eq!(loaded.health()["restored"], true);
    assert!(!loaded.contains_at(&player, (ms + 300000).try_into().unwrap()));
    assert!(!loaded.contains_at(&player, (ms - 61000).try_into().unwrap()));
    let file = fs::read_to_string(&live.cache).unwrap();
    assert_eq!(file, *f.reply.lock().unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [&live.file, &live.cache] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
    for change in [
        json!({"issued":ms-1}),
        json!({"revision":4}),
        json!({"expires":ms}),
        json!({"expires":ms+600001}),
        json!({"issued":ms+90000}),
        json!({"bans":[{"player":"wrong","expires":ms+1}]}),
        json!({"bans":[p["bans"][0],p["bans"][0]]}),
        json!({"kind":"BFE/network/1"}),
        json!({"bans":[{"player":player}]}),
    ] {
        let mut bad = p.clone();
        bad.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        f.publish(&bad);
        assert!(live.refresh().is_err(), "{bad}");
        assert!(live.contains(&player));
        assert_eq!(fs::read_to_string(&live.cache).unwrap(), file);
    }
    fs::write(&live.cache, file.replace(&player, &"ab".repeat(32))).unwrap();
    assert!(f.cache(None).snapshot.is_none());
    fs::write(&live.cache, file).unwrap();
    fs::remove_file(&live.file).unwrap();
    assert!(f.cache(None).snapshot.is_none());
    assert!(live.refresh().is_err());
}

#[test]
fn a_failed_cache_write_preserves_the_live_decision_and_retries_cleanly() {
    let f = Fixture::new();
    let mut live = f.cache(None);
    let ms = now().as_millis();
    let player = "fa".repeat(32);
    f.publish(&json!({"issued":ms, "expires":ms+300000, "revision":1,
        "bans":[{"player":player,"expires":ms+86400000}]}));
    // A directory in place of the cache works even on hosts running tests
    // with elevated permissions. Saving may never remove someone else's file.
    fs::create_dir(&live.cache).unwrap();
    live.refresh().unwrap();
    assert!(live.contains(&player));
    assert_eq!(live.health()["saved"], false);
    assert_eq!(live.health()["error"], "storage");
    assert!(live.cache.is_dir());
    let pin = fs::read(&live.file).unwrap();
    assert!(create(&live.file, b"replacement").is_err());
    assert_eq!(fs::read(&live.file).unwrap(), pin);
    assert!(fs::read_dir(&f.dir)
        .unwrap()
        .all(|e| { e.unwrap().path().extension().is_none_or(|e| e != "tmp") }));
    fs::remove_dir(&live.cache).unwrap();
    live.refresh().unwrap();
    assert_eq!(live.health()["saved"], true);
    assert!(live.health()["error"].is_null());
    assert!(f.cache(None).contains(&player));
}

#[test]
fn scoped_admission_checks_audience_and_distinguishes_revocation_and_outage() {
    let f = Fixture::new();
    let at = now();
    let later = at + Duration::from_secs(301);
    let ms = at.as_millis();
    let server = &f.signer.id;
    let eligible = "dc".repeat(32);
    let banned = "af".repeat(32);
    let mut config = config();
    let mut global = f.cache(None);
    let mut network = f.cache(Some(&config));
    let common = json!({"issued":ms, "expires":ms+300000, "revision":5, "bans":[]});
    f.publish(&common);
    global.refresh().unwrap();
    assert!(network.refresh().is_err());
    let mut doc = common.clone();
    let policy = config.moderation.request(true);
    doc["kind"] = json!("BFE/network/1");
    doc["network"] = policy["network"].clone();
    doc["rules"] = policy["rules"].clone();
    doc["server"] = json!(server);
    doc["member"] = json!(true);
    doc["eligible"] = json!([digest(&format!("BFE/eligible/1\n{server}\n{eligible}"))]);
    doc["bans"] = json!([{"player": banned,"expires":ms+400000}]);
    for field in ["server", "network", "rules", "kind", "revision", "eligible"] {
        let mut bad = doc.clone();
        bad[field] = Value::Null;
        f.publish(&bad);
        assert!(network.refresh().is_err());
    }
    f.publish(&doc);
    network.refresh().unwrap();
    assert!(global.refresh().is_err());
    assert!(f.cache(Some(&config)).contains(&banned));
    let access = Access::ready(
        &config,
        server,
        global.snapshot.clone(),
        network.snapshot.clone(),
    );
    assert!(Access::starting(&config)
        .refusal(&eligible, false, at)
        .is_some());
    assert!(access.refusal(&eligible, false, at).is_none());
    assert!(access
        .refusal(&banned, true, at)
        .unwrap()
        .message()
        .contains("suspension"));
    assert!(access
        .refusal(&"cd".repeat(32), false, at)
        .unwrap()
        .message()
        .contains("Verified"));
    assert!(access
        .refusal(&eligible, false, later)
        .unwrap()
        .message()
        .contains("unavailable"));
    assert!(access.refusal(&banned, true, later).is_none());
    assert!(!access.member(later));

    doc["member"] = json!(false);
    f.publish(&doc);
    assert!(network.refresh().is_err());
    doc["eligible"] = json!([]);
    doc["bans"] = json!([]);
    f.publish(&doc);
    network.refresh().unwrap();
    let revoked = Access::ready(
        &config,
        server,
        global.snapshot.clone(),
        network.snapshot.clone(),
    );
    assert!(!revoked.member(at));
    assert!(revoked.refusal(&eligible, false, at).is_some());
    assert!(revoked.refusal(&eligible, true, at).is_none());

    config.moderation.ban_outage_policy = Outage::Continue;
    let verify = Access::ready(&config, server, None, None);
    assert!(verify.refusal(&eligible, false, at).is_some());
    config.moderation.verified_only = false;
    config.moderation.minimum_account_days = 0;
    config.moderation.minimum_standing_days = 0;
    assert!(f.cache(Some(&config)).snapshot.is_none());
    let casual = Access::ready(&config, server, None, None);
    assert!(casual.refusal(&eligible, false, at).is_none());
    config.moderation.ban_outage_policy = Outage::RequireFresh;
    let strict = Access::ready(&config, server, None, None);
    assert!(strict.refusal(&eligible, false, at).is_some());
    assert!(strict.refusal(&eligible, true, at).is_none());
}

#[test]
fn revision_order_survives_crossing_a_word_boundary_and_restart() {
    let fixture = Fixture::new();
    let mut cache = fixture.cache(None);
    let ms = now().as_millis();
    let mut list = json!({"issued":ms, "expires":ms+300000, "revision":u32::MAX, "bans":[]});
    fixture.publish(&list);
    cache.refresh().unwrap();
    list["revision"] = serde_json::from_str("4294967296").unwrap();
    fixture.publish(&list);
    cache.refresh().unwrap();
    let mut restored = fixture.cache(None);
    assert_eq!(restored.health()["restored"], true);
    list["revision"] = json!(u32::MAX);
    fixture.publish(&list);
    assert!(restored.refresh().is_err());
}
