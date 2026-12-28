//! Desktop auto-updater: SemVer comparison, Ed25519 channel envelope verification,
//! Zstandard manifest and content-addressed blob installation, version state, and
//! boot handoff.
//!
//! Mirrors the desktop host{version,keys,state,tree,feed,install,launch,index}.js`.

pub mod bundle;
pub mod feed;
pub mod handoff;
pub mod install;
pub mod keys;
pub mod service;
pub mod signer;
pub mod state;
pub mod tree;
pub mod version;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};

    use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
    use ed25519_dalek::{Signer, SigningKey};

    use crate::launch::{settle_with, SettleOptions};
    use crate::update::feed::{
        decode_and_validate_manifest, encode_zstd_store_frame, verify_envelope, ChannelPayload,
        ChannelPlatformEntry, ChannelRelease, ManifestFileEntry, PlatformManifest,
        SignedChannelEnvelope,
    };
    use crate::update::handoff::{
        check_and_install, hand_off, CheckOutcome, UpdaterContext,
    };
    use crate::update::install::InstallProgress;
    use crate::update::keys::{encode_spki_pem, sha256_key_id_for_test};
    use crate::update::state::{
        choose_launch, installed_versions, read_state, record_attempt, versions_dir,
        INSTALL_RECORD,
    };
    use crate::update::tree::sha256_bytes;

    fn make_temp_dir(label: &str) -> PathBuf {
        let mut nonce = [0u8; 6];
        let _ = getrandom::getrandom(&mut nonce);
        let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let dir = env::temp_dir().join(format!("bfe-update-test-{label}-{hex}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[allow(clippy::too_many_arguments)]
    fn write_published_release(
        http_root: &Path,
        signing_key: &SigningKey,
        key_id: &str,
        channel: &str,
        release_id: &str,
        version: &str,
        platform: &str,
        files_spec: &[(&str, &[u8], u32)],
        links: &[(&str, &str)],
    ) -> serde_json::Value {
        let mut manifest_files = Vec::new();
        let mut total_size = 0u64;

        for (rel_path, raw_bytes, mode) in files_spec {
            let sha = sha256_bytes(raw_bytes);
            let zst = encode_zstd_store_frame(raw_bytes);
            let blob_rel = format!("updates/blobs/{}/{sha}.zst", &sha[..2]);
            let blob_full = http_root.join(&blob_rel);
            fs::create_dir_all(blob_full.parent().unwrap()).unwrap();
            fs::write(&blob_full, &zst).unwrap();

            total_size += raw_bytes.len() as u64;
            manifest_files.push(ManifestFileEntry {
                path: (*rel_path).to_string(),
                size: raw_bytes.len() as u64,
                sha256: sha,
                mode: Some(*mode),
                blob: Some(blob_rel),
                compressed_size: Some(zst.len() as u64),
            });
        }

        let manifest = PlatformManifest {
            version: version.to_string(),
            release_id: Some(release_id.to_string()),
            revision: Some("deadbeef".to_string()),
            platform: platform.to_string(),
            executable: files_spec[0].0.to_string(),
            server_executable: None,
            files: manifest_files,
            links: links
                .iter()
                .map(|(path, target)| crate::update::feed::ManifestLinkEntry {
                    path: (*path).to_string(),
                    target: (*target).to_string(),
                })
                .collect(),
            dirs: Vec::new(),
        };
        let manifest_json = serde_json::to_vec(&manifest).unwrap();
        let manifest_zst = encode_zstd_store_frame(&manifest_json);
        let manifest_sha = sha256_bytes(&manifest_zst);
        let manifest_rel = format!("{release_id}/update-{platform}.json.zst");
        let manifest_full = http_root.join(&manifest_rel);
        fs::create_dir_all(manifest_full.parent().unwrap()).unwrap();
        fs::write(&manifest_full, &manifest_zst).unwrap();

        let mut platforms = BTreeMap::new();
        platforms.insert(
            platform.to_string(),
            ChannelPlatformEntry {
                manifest: manifest_rel,
                sha256: manifest_sha,
                size: manifest_zst.len() as u64,
                total_size: Some(total_size),
            },
        );

        let payload = ChannelPayload {
            channel: channel.to_string(),
            published_at: Some("2026-11-08T00:00:00Z".to_string()),
            release: ChannelRelease {
                id: release_id.to_string(),
                version: version.to_string(),
                revision: Some("deadbeef".to_string()),
                platforms,
                ..Default::default()
            },
        };
        let payload_bytes = serde_json::to_vec(&payload).unwrap();
        let sig = signing_key.sign(&payload_bytes);
        let env_obj = SignedChannelEnvelope {
            key: key_id.to_string(),
            payload: BASE64_STANDARD.encode(&payload_bytes),
            signature: BASE64_STANDARD.encode(sig.to_bytes()),
        };
        let env_val = serde_json::to_value(&env_obj).unwrap();
        let channel_path = http_root.join("updates").join(format!("{channel}.json"));
        fs::create_dir_all(channel_path.parent().unwrap()).unwrap();
        fs::write(
            &channel_path,
            serde_json::to_vec_pretty(&env_val).unwrap(),
        )
        .unwrap();
        env_val
    }

    #[test]
    fn synthetic_signed_channel_verify_apply_reuse_settle_and_rollback() {
        let work = make_temp_dir("full-flow");
        let http_root = work.join("http");
        let update_root = work.join("root");
        let boot_dir = work.join("bootstrap");
        fs::create_dir_all(boot_dir.join("resources")).unwrap();

        let signing_key = SigningKey::from_bytes(&[0x42u8; 32]);
        let verifying_key = signing_key.verifying_key();
        let pem = encode_spki_pem(&verifying_key);
        let key_id = sha256_key_id_for_test(&verifying_key);
        let mut keys = BTreeMap::new();
        keys.insert(key_id.clone(), pem);

        // Seed bootstrap 0.1.0-preview.331 with a shared asset file in bfe-tree.json.
        let shared_bytes = b"shared-asset-content-across-releases";
        let shared_sha = sha256_bytes(shared_bytes);
        fs::write(boot_dir.join("resources/shared.bin"), shared_bytes).unwrap();
        fs::write(
            boot_dir.join("resources/bfe-release.json"),
            r#"{"version":"0.1.0-preview.331","channel":"development-preview"}"#,
        )
        .unwrap();
        fs::write(
            boot_dir.join("resources/bfe-tree.json"),
            format!(
                r#"{{"version":"0.1.0-preview.331","platform":"linux-x64","files":[{{"path":"resources/shared.bin","size":{},"sha256":"{shared_sha}","mode":420}}]}}"#,
                shared_bytes.len()
            ),
        )
        .unwrap();

        // Publish 0.1.0-preview.332 on the channel.
        let exe_script = b"#!/bin/sh\necho $$ > \"$BFE_LAUNCH_DIR/$BFE_LAUNCH_TOKEN\"\nsleep 1\n";
        let rel_json_332 = br#"{"version":"0.1.0-preview.332","channel":"development-preview"}"#;
        let envelope = write_published_release(
            &http_root,
            &signing_key,
            &key_id,
            "development-preview",
            "preview-332",
            "0.1.0-preview.332",
            "linux-x64",
            &[
                ("bfe-client", exe_script, 0o755),
                ("resources/shared.bin", shared_bytes, 0o644),
                ("resources/bfe-release.json", rel_json_332, 0o644),
            ],
            &[],
        );

        // 1. Verify signed envelope and reject tampered payload or unknown key.
        let verified = verify_envelope(&envelope, &keys).unwrap();
        assert_eq!(verified.channel, "development-preview");
        assert_eq!(verified.release.version, "0.1.0-preview.332");

        let mut tampered = envelope.clone();
        tampered["payload"] = serde_json::Value::String(BASE64_STANDARD.encode(b"{}"));
        assert!(verify_envelope(&tampered, &keys).is_err());

        let compressed_manifest =
            fs::read(http_root.join("preview-332/update-linux-x64.json.zst")).unwrap();
        let entry = &verified.release.platforms["linux-x64"];
        let decoded_manifest = decode_and_validate_manifest(
            &compressed_manifest,
            &entry.sha256,
            "0.1.0-preview.332",
            "linux-x64",
        )
        .unwrap();
        assert_eq!(decoded_manifest.files.len(), 3);

        // 2. Apply update via check_and_install, reusing resources/shared.bin from bootstrap.
        let ctx = UpdaterContext {
            own_dir: boot_dir.clone(),
            own_version: None,
            own_channel: None,
            root: Some(update_root.clone()),
            feed_url: Some(format!("file://{}", http_root.display())),
            keys: keys.clone(),
            platform: "linux".to_string(),
            arch: "x64".to_string(),
            argv: vec!["bfe-client".to_string()],
            is_packaged: true,
            env: BTreeMap::new(),
            home: work.clone(),
            launch_timeout_ms: 5000,
            fetch_timeout_ms: 5000,
            blob_timeout_ms: 5000,
            concurrency: 2,
            signer: None,
        };

        let check_res = check_and_install::<fn(InstallProgress)>(&ctx, None);
        match check_res {
            CheckOutcome::Installed {
                version,
                reused,
                downloaded,
                ..
            } => {
                assert_eq!(version, "0.1.0-preview.332");
                assert_eq!(reused, 1);
                assert_eq!(downloaded, 2);
            }
            other => panic!("expected Installed, got {other:?}"),
        }

        let installed = installed_versions(&update_root, Some("linux-x64"));
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].version, "0.1.0-preview.332");
        assert!(versions_dir(&update_root)
            .join("0.1.0-preview.332")
            .join(INSTALL_RECORD)
            .exists());

        // 3. Hand off from 331 to 332 (on Unix, runs the script which writes BFE_LAUNCH_TOKEN).
        #[cfg(unix)]
        {
            let ho = hand_off(&ctx);
            assert!(ho.handed_off);
            assert_eq!(ho.target.unwrap().version, "0.1.0-preview.332");
        }

        // 4. Settle 0.1.0-preview.332: marks healthy in state.json and updates current symlink.
        let dir_332 = versions_dir(&update_root).join("0.1.0-preview.332");
        let settle_res = settle_with(&SettleOptions {
            own_dir: dir_332,
            own_version: None,
            own_channel: None,
            root: Some(update_root.clone()),
            bootstrap_version: Some("0.1.0-preview.331".to_string()),
            platform: "linux".to_string(),
            arch: "x64".to_string(),
            env: BTreeMap::new(),
            home: work.clone(),
        });
        assert!(settle_res.settled);
        let st = read_state(&update_root);
        assert_eq!(st.healthy, vec!["0.1.0-preview.332".to_string()]);
        assert!(!st.attempts.contains_key("0.1.0-preview.332"));

        // 5. Rollback after MAX_ATTEMPTS (2) failed launches of a broken 0.1.0-preview.333.
        let bad_exe = b"#!/bin/sh\nexit 1\n";
        let rel_json_333 = br#"{"version":"0.1.0-preview.333","channel":"development-preview"}"#;
        write_published_release(
            &http_root,
            &signing_key,
            &key_id,
            "development-preview",
            "preview-333",
            "0.1.0-preview.333",
            "linux-x64",
            &[
                ("bfe-client", bad_exe, 0o755),
                ("resources/shared.bin", shared_bytes, 0o644),
                ("resources/bfe-release.json", rel_json_333, 0o644),
            ],
            &[],
        );

        let check_333 = check_and_install::<fn(InstallProgress)>(&ctx, None);
        assert!(matches!(check_333, CheckOutcome::Installed { .. }));

        // Simulate two failed boot attempts on 0.1.0-preview.333; after attempt 2,
        // 0.1.0-preview.333 is marked `bad` and `choose_launch` rolls back to 0.1.0-preview.332.
        record_attempt(&update_root, "0.1.0-preview.333").unwrap();
        assert_eq!(
            choose_launch(&update_root, "0.1.0-preview.331", Some("linux-x64"), None)
                .unwrap()
                .version,
            "0.1.0-preview.333"
        );
        record_attempt(&update_root, "0.1.0-preview.333").unwrap();
        let st_after_fail = read_state(&update_root);
        assert!(st_after_fail.bad.contains(&"0.1.0-preview.333".to_string()));
        assert_eq!(
            choose_launch(&update_root, "0.1.0-preview.331", Some("linux-x64"), None)
                .unwrap()
                .version,
            "0.1.0-preview.332"
        );

        let _ = fs::remove_dir_all(&work);
    }

    /// The service the menus watch: it finds the release at start, downloads it with its
    /// headlines, says it is ready, and starts it with the player's request when asked.
    #[cfg(unix)]
    #[test]
    fn the_updater_service_downloads_says_ready_and_restarts_into_the_update() {
        use crate::update::service::{Phase, UpdateService};
        let work = make_temp_dir("service");
        let http_root = work.join("http");
        let update_root = work.join("root");
        let boot_dir = work.join("bootstrap");
        fs::create_dir_all(boot_dir.join("resources")).unwrap();
        fs::write(
            boot_dir.join("resources/bfe-release.json"),
            r#"{"version":"0.1.0-preview.40","channel":"development-preview"}"#,
        )
        .unwrap();
        let signing_key = SigningKey::from_bytes(&[0x24u8; 32]);
        let key_id = sha256_key_id_for_test(&signing_key.verifying_key());
        let mut keys = BTreeMap::new();
        keys.insert(key_id.clone(), encode_spki_pem(&signing_key.verifying_key()));
        let program = b"#!/bin/sh\necho \"$BFE_AFTER_UPDATE\" > after.txt\necho $$ > \"$BFE_LAUNCH_DIR/$BFE_LAUNCH_TOKEN\"\n";
        write_published_release(
            &http_root,
            &signing_key,
            &key_id,
            "development-preview",
            "preview-41",
            "0.1.0-preview.41",
            "linux-x64",
            &[
                ("bfe-client", program, 0o755),
                ("resources/whats-new.txt", b"# made-up headlines\nNew: The menus say when an update comes\nFixed: One start is enough\n", 0o644),
                ("resources/bfe-release.json", br#"{"version":"0.1.0-preview.41","channel":"development-preview"}"#, 0o644),
            ],
            &[],
        );
        let mut env = BTreeMap::new();
        env.insert(crate::update::service::AFTER_UPDATE_ENV.to_string(), "join:stale".to_string());
        let ctx = UpdaterContext {
            own_dir: boot_dir.clone(),
            own_version: None,
            own_channel: None,
            root: Some(update_root.clone()),
            feed_url: Some(format!("file://{}", http_root.display())),
            keys,
            platform: "linux".to_string(),
            arch: "x64".to_string(),
            argv: vec!["bfe-client".to_string()],
            is_packaged: true,
            env,
            home: work.clone(),
            launch_timeout_ms: 5000,
            fetch_timeout_ms: 5000,
            blob_timeout_ms: 5000,
            concurrency: 2,
            signer: None,
        };
        let service = UpdateService::start(ctx, true);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while service.status().phase != Phase::Ready && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let status = service.status();
        assert_eq!(status.phase, Phase::Ready, "{status:?}");
        assert_eq!(status.running, "0.1.0-preview.40");
        assert_eq!(status.target, "0.1.0-preview.41");
        assert_eq!(status.notes.new, ["The menus say when an update comes"]);
        assert_eq!(status.notes.fixes, ["One start is enough"]);
        assert!(status.checked.is_some());
        let progress = service.progress();
        assert_eq!(progress.done, progress.total);
        service.restart(Some("join:203.0.113.7:3658")).unwrap();
        let after = fs::read_to_string(versions_dir(&update_root).join("0.1.0-preview.41/after.txt")).unwrap();
        assert_eq!(after.trim(), "join:203.0.113.7:3658", "only the new request reaches the new version");
        assert_eq!(read_state(&update_root).attempts.get("0.1.0-preview.41"), Some(&1));
        drop(service);
        let _ = fs::remove_dir_all(&work);
    }

    /// Where the client of a Mac release is.
    #[cfg(target_os = "macos")]
    const MAC_PROGRAM: &str = "Battlefront Eternal.app/Contents/MacOS/bfe-client";

    /// Publishes the app bundle `bundle` as it is on disk (files, modes and links) as a Mac
    /// release.
    #[cfg(target_os = "macos")]
    fn publish_bundle(http_root: &Path, signing_key: &SigningKey, key_id: &str, number: u32, bundle: &Path) {
        publish_tree(http_root, signing_key, key_id, number, bundle.parent().unwrap(), MAC_PROGRAM);
    }

    /// Publishes everything in the folder `tree` as a Mac release whose program is `program`.
    #[cfg(target_os = "macos")]
    fn publish_tree(http_root: &Path, signing_key: &SigningKey, key_id: &str, number: u32, tree: &Path, program: &str) {
        use std::os::unix::fs::PermissionsExt;
        fn walk(dir: &Path, at: &str, files: &mut Vec<(String, Vec<u8>, u32)>, links: &mut Vec<(String, String)>) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = format!("{at}{}", entry.file_name().to_string_lossy());
                let kind = entry.file_type().unwrap();
                if kind.is_symlink() {
                    links.push((path, fs::read_link(entry.path()).unwrap().to_string_lossy().into_owned()));
                } else if kind.is_dir() {
                    walk(&entry.path(), &format!("{path}/"), files, links);
                } else {
                    let mode = entry.metadata().unwrap().permissions().mode() & 0o777;
                    files.push((path, fs::read(entry.path()).unwrap(), mode));
                }
            }
        }
        let (mut files, mut links) = (Vec::new(), Vec::new());
        walk(tree, "", &mut files, &mut links);
        // The manifest names its first file as the program to start.
        files.sort_by_key(|(path, _, _)| path != program);
        assert_eq!(files[0].0, program);
        let files: Vec<(&str, &[u8], u32)> = files.iter().map(|(p, b, m)| (p.as_str(), b.as_slice(), *m)).collect();
        let links: Vec<(&str, &str)> = links.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
        write_published_release(
            http_root,
            signing_key,
            key_id,
            "development-preview",
            &format!("preview-{number}"),
            &format!("0.1.0-preview.{number}"),
            "darwin-arm64",
            &files,
            &links,
        );
    }

    /// The second wall of a Mac update (update/signer.rs), with real signatures made by
    /// `codesign`. A test has no developer certificate, so the requirement that a signed app
    /// states is stood in for by one an ad hoc signature can meet or miss: the identifier it
    /// was signed under. The same check with certificates is a release rehearsal's job.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_takes_an_update_only_from_the_developer_of_the_running_app() {
        use crate::update::signer::testing::{sign, signed_bundle, unsigned_bundle};
        use crate::update::signer::{check_bundle, Signer};
        const OURS: &str = "com.battlefronteternal.test";
        const THEIRS: &str = "org.example.someone-else";

        let work = make_temp_dir("signer");
        let (http_root, update_root) = (work.join("http"), work.join("root"));
        let signing_key = SigningKey::from_bytes(&[0x42u8; 32]);
        let key_id = sha256_key_id_for_test(&signing_key.verifying_key());
        let mut keys = BTreeMap::new();
        keys.insert(key_id.clone(), encode_spki_pem(&signing_key.verifying_key()));

        let installed = signed_bundle(&work.join("Applications"), "0.1.0-preview.1", OURS);
        let context = |signer: Option<Signer>| UpdaterContext {
            own_dir: installed.join("Contents/MacOS"),
            own_version: None,
            own_channel: None,
            root: Some(update_root.clone()),
            feed_url: Some(format!("file://{}", http_root.display())),
            keys: keys.clone(),
            platform: "macos".to_string(),
            arch: "aarch64".to_string(),
            argv: vec!["bfe-client".to_string()],
            is_packaged: true,
            env: BTreeMap::new(),
            home: work.clone(),
            launch_timeout_ms: 5000,
            fetch_timeout_ms: 5000,
            blob_timeout_ms: 5000,
            concurrency: 2,
            signer,
        };
        let ours = Signer::Requirement(format!("identifier \"{OURS}\""));
        let signed_app = context(Some(ours.clone()));
        let check = |ctx: &UpdaterContext| check_and_install::<fn(InstallProgress)>(ctx, None);
        let version_dir = |number: u32| versions_dir(&update_root).join(format!("0.1.0-preview.{number}"));
        let nothing_is_kept = |number: u32| {
            assert!(!version_dir(number).exists(), "a refused build is not an installed version");
            assert_eq!(fs::read_dir(update_root.join("staging")).unwrap().count(), 0, "nor left half fetched");
        };
        let build = |number: u32, identifier: &str| {
            signed_bundle(&work.join(format!("build-{number}")), &format!("0.1.0-preview.{number}"), identifier)
        };

        // The channel offers a build that somebody else signed: fetched, checked, refused.
        publish_bundle(&http_root, &signing_key, &key_id, 2, &build(2, THEIRS));
        let CheckOutcome::Refused { version, reason } = check(&signed_app) else {
            panic!("a build signed by somebody else must be refused");
        };
        assert_eq!(version, "0.1.0-preview.2");
        assert!(reason.contains("requirement"), "{reason}");
        nothing_is_kept(2);
        assert_eq!(read_state(&update_root).bad, ["0.1.0-preview.2"]);
        // It is not fetched again at the next start, and nothing is there to hand off to.
        assert_eq!(check(&signed_app), CheckOutcome::SkippedBad { version: "0.1.0-preview.2".to_string() });
        let log = fs::read_to_string(update_root.join("update.log")).unwrap();
        assert_eq!(log.matches("downloading 0.1.0-preview.2").count(), 1, "{log}");
        assert!(log.contains("refused 0.1.0-preview.2: it is not a build signed by the developer of this app"), "{log}");
        assert!(!hand_off(&signed_app).handed_off);

        // The developer's own signature on a build that was changed after it was made.
        let changed = unsigned_bundle(&work.join("build-3"), "0.1.0-preview.3", OURS);
        sign(&changed);
        fs::write(changed.join("Contents/Resources/added.txt"), "not in the seal").unwrap();
        publish_bundle(&http_root, &signing_key, &key_id, 3, &changed);
        assert!(matches!(check(&signed_app), CheckOutcome::Refused { .. }));
        nothing_is_kept(3);

        // Neither refusal stands in the way of the next release, which is the developer's.
        publish_bundle(&http_root, &signing_key, &key_id, 4, &build(4, OURS));
        let CheckOutcome::Installed { version, dir, .. } = check(&signed_app) else {
            panic!("the developer's own build must be installed");
        };
        assert_eq!((version.as_str(), dir.as_path()), ("0.1.0-preview.4", version_dir(4).as_path()));
        let update = dir.join("Battlefront Eternal.app");
        assert_eq!(check_bundle(&update, &ours), Ok(()), "installed with its signature whole");
        assert_eq!(fs::read_link(update.join("Contents/MacOS/resources")).unwrap(), Path::new("../Resources"));
        assert_eq!(read_state(&update_root).bad, ["0.1.0-preview.2", "0.1.0-preview.3"]);

        // A version that reached the update folder some other way than through that check
        // (here: put there by hand, with a record that says it is installed) is not started.
        let planted = version_dir(6);
        fs::create_dir_all(&planted).unwrap();
        let theirs = build(6, THEIRS);
        fs::rename(&theirs, planted.join("Battlefront Eternal.app")).unwrap();
        fs::write(
            planted.join(INSTALL_RECORD),
            r#"{"version":"0.1.0-preview.6","platform":"darwin-arm64","executable":"Battlefront Eternal.app/Contents/MacOS/bfe-client","files":[]}"#,
        )
        .unwrap();
        assert_eq!(installed_versions(&update_root, Some("darwin-arm64"))[0].version, "0.1.0-preview.6");
        let outcome = hand_off(&signed_app);
        let log = fs::read_to_string(update_root.join("update.log")).unwrap();
        assert!(log.contains("not starting 0.1.0-preview.6: it is not a build signed by the developer of this app"), "{log}");
        assert!(!planted.exists(), "and it is removed");
        assert!(read_state(&update_root).bad.contains(&"0.1.0-preview.6".to_string()));
        // The developer's own version 4 is next in line and passes the check: it is the one
        // the hand-off goes on to start. (This test's stand-in program is no game, so the
        // start itself fails, which is the launcher's business and not the check's.)
        assert!(!log.contains("not starting 0.1.0-preview.4"), "{log}");
        assert!(log.contains("handoff to 0.1.0-preview.4 failed") || outcome.handed_off, "{log}");

        // An app with no certificate behind its signature (this test's ad hoc one, read
        // from the app itself) takes what its channel offers, as before.
        publish_bundle(&http_root, &signing_key, &key_id, 5, &build(5, THEIRS));
        assert!(matches!(check(&context(None)), CheckOutcome::Installed { .. }));
        assert!(version_dir(5).join(INSTALL_RECORD).exists());

        let _ = fs::remove_dir_all(&work);
    }

    /// A signed Mac app takes a release only when it is one app bundle with its program
    /// directly inside: then the bundle whose signature is checked is all the release holds.
    /// A program in a bundle nested inside another one would have only the inner bundle
    /// checked, and the files around it would be nobody's.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_signed_mac_app_refuses_a_release_whose_program_is_in_a_nested_bundle() {
        use crate::update::signer::testing::{signed_bundle, unsigned_bundle};
        use crate::update::signer::Signer;
        const OURS: &str = "com.battlefronteternal.test";
        const NESTED_PROGRAM: &str =
            "Battlefront Eternal.app/Contents/Resources/Battlefront Eternal.app/Contents/MacOS/bfe-client";

        let work = make_temp_dir("nested");
        let (http_root, update_root) = (work.join("http"), work.join("root"));
        let signing_key = SigningKey::from_bytes(&[0x42u8; 32]);
        let key_id = sha256_key_id_for_test(&signing_key.verifying_key());
        let mut keys = BTreeMap::new();
        keys.insert(key_id.clone(), encode_spki_pem(&signing_key.verifying_key()));
        let installed = signed_bundle(&work.join("Applications"), "0.1.0-preview.1", OURS);
        let signed_app = UpdaterContext {
            own_dir: installed.join("Contents/MacOS"),
            own_version: None,
            own_channel: None,
            root: Some(update_root.clone()),
            feed_url: Some(format!("file://{}", http_root.display())),
            keys,
            platform: "macos".to_string(),
            arch: "aarch64".to_string(),
            argv: vec!["bfe-client".to_string()],
            is_packaged: true,
            env: BTreeMap::new(),
            home: work.clone(),
            launch_timeout_ms: 5000,
            fetch_timeout_ms: 5000,
            blob_timeout_ms: 5000,
            concurrency: 2,
            signer: Some(Signer::Requirement(format!("identifier \"{OURS}\""))),
        };
        let version_dir = |number: u32| versions_dir(&update_root).join(format!("0.1.0-preview.{number}"));
        // A bundle nobody signed, and in its resources a build that the developer did sign.
        let nested = |folder: &Path, number: u32| {
            let version = format!("0.1.0-preview.{number}");
            let outer = unsigned_bundle(folder, &version, "org.example.someone-else");
            fs::write(outer.join("Contents/Resources/anything.txt"), "sealed by nobody").unwrap();
            signed_bundle(&outer.join("Contents/Resources"), &version, OURS);
        };
        let refused = |number: u32, why: &str| {
            let CheckOutcome::Refused { version, reason } = check_and_install::<fn(InstallProgress)>(&signed_app, None) else {
                panic!("release {number} must be refused");
            };
            assert_eq!(version, format!("0.1.0-preview.{number}"));
            assert!(reason.contains(why), "{reason}");
            assert!(!version_dir(number).exists());
            // Refused by its shape, before anything of it was fetched.
            assert!(!update_root.join("staging").exists());
        };

        // Through the channel: the manifest names the inner bundle's program.
        nested(&work.join("build-2"), 2);
        publish_tree(&http_root, &signing_key, &key_id, 2, &work.join("build-2"), NESTED_PROGRAM);
        refused(2, "is not directly in the MacOS folder of the release's own app bundle");

        // The developer's own bundle, whole, with one more file beside it.
        signed_bundle(&work.join("build-3"), "0.1.0-preview.3", OURS);
        fs::write(work.join("build-3/beside.txt"), "sealed by nobody").unwrap();
        publish_tree(&http_root, &signing_key, &key_id, 3, &work.join("build-3"), MAC_PROGRAM);
        refused(3, "beside.txt, which is not inside its app bundle");
        assert_eq!(read_state(&update_root).bad, ["0.1.0-preview.2", "0.1.0-preview.3"]);

        // Put into the update folder by hand, with a record that names the inner program: the
        // hand-off does not start it.
        nested(&version_dir(4), 4);
        fs::write(
            version_dir(4).join(INSTALL_RECORD),
            format!(r#"{{"version":"0.1.0-preview.4","platform":"darwin-arm64","executable":"{NESTED_PROGRAM}","files":[]}}"#),
        )
        .unwrap();
        assert_eq!(installed_versions(&update_root, Some("darwin-arm64"))[0].version, "0.1.0-preview.4");
        assert!(!hand_off(&signed_app).handed_off);
        let log = fs::read_to_string(update_root.join("update.log")).unwrap();
        assert!(
            log.contains("not starting 0.1.0-preview.4: it is not a build signed by the developer of this app (its program is not directly in the MacOS folder of the version's own app bundle)"),
            "{log}"
        );
        assert!(!version_dir(4).exists());

        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn debian_package_install_defers_updates_to_package_manager() {
        use crate::update::service::{Phase, UpdateService};
        let work = make_temp_dir("deb-defer");
        let http_root = work.join("http");
        let update_root = work.join("root");
        let signing_key = SigningKey::from_bytes(&[0x33u8; 32]);
        let key_id = sha256_key_id_for_test(&signing_key.verifying_key());
        let mut keys = BTreeMap::new();
        keys.insert(key_id.clone(), encode_spki_pem(&signing_key.verifying_key()));
        write_published_release(
            &http_root,
            &signing_key,
            &key_id,
            "development-preview",
            "preview-42",
            "0.1.0-preview.42",
            "linux-x64",
            &[
                ("bfe-client", b"#!/bin/sh\nexit 0\n", 0o755),
                ("resources/whats-new.txt", b"Package manager handles .deb updates\n", 0o644),
                ("resources/bfe-release.json", br#"{"version":"0.1.0-preview.42","channel":"development-preview"}"#, 0o644),
            ],
            &[],
        );

        let mut env = BTreeMap::new();
        env.insert("BFE_BOOTSTRAP_DIR".to_string(), "/opt/Battlefront Eternal".to_string());
        let ctx = UpdaterContext {
            own_dir: PathBuf::from("/opt/Battlefront Eternal"),
            own_version: Some("0.1.0-preview.41".to_string()),
            own_channel: Some("development-preview".to_string()),
            root: Some(update_root.clone()),
            feed_url: Some(format!("file://{}", http_root.display())),
            keys: keys.clone(),
            platform: "linux".to_string(),
            arch: "x64".to_string(),
            argv: vec!["bfe-client".to_string()],
            is_packaged: true,
            env,
            home: work.clone(),
            launch_timeout_ms: 5000,
            fetch_timeout_ms: 5000,
            blob_timeout_ms: 5000,
            concurrency: 2,
            signer: None,
        };
        assert!(ctx.is_package_managed());

        // AppImages launched from /opt are still AppImages, not system packages.
        let mut appimage_ctx = ctx.clone();
        appimage_ctx.env.insert("APPIMAGE".to_string(), "/opt/Battlefront-Eternal.AppImage".to_string());
        assert!(!appimage_ctx.is_package_managed());

        // Even if a stale version exists under versions/, a .deb install must not hand off.
        let stale = versions_dir(&update_root).join("0.1.0-preview.42");
        fs::create_dir_all(&stale).unwrap();
        fs::write(stale.join("bfe-client"), b"#!/bin/sh\nexit 0\n").unwrap();
        fs::write(
            stale.join(INSTALL_RECORD),
            r#"{"version":"0.1.0-preview.42","platform":"linux-x64","executable":"bfe-client","files":[]}"#,
        )
        .unwrap();
        assert!(!hand_off(&ctx).handed_off);
        let _ = fs::remove_dir_all(&update_root);

        // check_and_install reports PackageManaged and does not touch versions/ or staging/.
        let outcome = check_and_install::<fn(InstallProgress)>(&ctx, None);
        assert_eq!(
            outcome,
            CheckOutcome::PackageManaged { version: "0.1.0-preview.42".to_string() }
        );
        assert!(!update_root.join("versions").exists());
        assert!(!update_root.join("staging").exists());

        // UpdateService surfaces Phase::PackageManaged with headlines and refuses restart.
        let service = UpdateService::start(ctx.clone(), true);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while service.status().phase != Phase::PackageManaged && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let status = service.status();
        assert_eq!(status.phase, Phase::PackageManaged, "{status:?}");
        assert!(status.package_managed);
        assert_eq!(status.target, "0.1.0-preview.42");
        assert_eq!(status.notes.new, ["Package manager handles .deb updates"]);
        assert!(status.notes.fixes.is_empty());
        assert!(status.line.contains("Debian package"), "{}", status.line);
        assert!(service.restart(None).is_err());
        assert!(!update_root.join("versions").exists());
        assert!(!update_root.join("staging").exists());
        drop(service);

        // settle_with skips writing state.json when running directly from /opt.
        let settle = settle_with(&SettleOptions {
            own_dir: PathBuf::from("/opt/Battlefront Eternal"),
            own_version: Some("0.1.0-preview.41".to_string()),
            own_channel: Some("development-preview".to_string()),
            root: Some(update_root.clone()),
            bootstrap_version: None,
            platform: "linux".to_string(),
            arch: "x64".to_string(),
            env: BTreeMap::new(),
            home: work.clone(),
        });
        assert!(!settle.settled);
        assert!(!update_root.join("state.json").exists());

        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn launcher_started_install_defers_updates_to_the_launcher() {
        use crate::update::service::{Phase, UpdateService};
        let work = make_temp_dir("launcher-defer");
        let http_root = work.join("http");
        let update_root = work.join("root");
        let signing_key = SigningKey::from_bytes(&[0x34u8; 32]);
        let key_id = sha256_key_id_for_test(&signing_key.verifying_key());
        let mut keys = BTreeMap::new();
        keys.insert(key_id.clone(), encode_spki_pem(&signing_key.verifying_key()));
        write_published_release(
            &http_root,
            &signing_key,
            &key_id,
            "development-preview",
            "preview-43",
            "0.1.0-preview.43",
            "linux-x64",
            &[
                ("bfe-client", b"#!/bin/sh\nexit 0\n", 0o755),
                ("resources/whats-new.txt", b"The launcher handles updates\n", 0o644),
                ("resources/bfe-release.json", br#"{"version":"0.1.0-preview.43","channel":"development-preview"}"#, 0o644),
            ],
            &[],
        );

        // An ordinary user-folder install (not a package manager's paths), started by
        // a launcher that keeps it: RECOMPLAUNCHER=1 in its environment.
        let own_dir = work.join("apps/Battlefront Eternal");
        fs::create_dir_all(&own_dir).unwrap();
        let mut env = BTreeMap::new();
        env.insert("RECOMPLAUNCHER".to_string(), "1".to_string());
        let ctx = UpdaterContext {
            own_dir: own_dir.clone(),
            own_version: Some("0.1.0-preview.42".to_string()),
            own_channel: Some("development-preview".to_string()),
            root: Some(update_root.clone()),
            feed_url: Some(format!("file://{}", http_root.display())),
            keys: keys.clone(),
            platform: "linux".to_string(),
            arch: "x64".to_string(),
            argv: vec!["bfe-client".to_string()],
            is_packaged: true,
            env,
            home: work.clone(),
            launch_timeout_ms: 5000,
            fetch_timeout_ms: 5000,
            blob_timeout_ms: 5000,
            concurrency: 2,
            signer: None,
        };
        assert!(ctx.is_launcher_managed() && ctx.is_externally_managed() && !ctx.is_package_managed());
        // Only the exact value a launcher sets counts.
        let mut other = ctx.clone();
        other.env.insert("RECOMPLAUNCHER".to_string(), "0".to_string());
        assert!(!other.is_launcher_managed() && !other.is_externally_managed());
        // Quiver's default start leaves that variable out and passes the folder alone.
        other.env.insert("RECOMPLAUNCHER_DATA".to_string(), "/apps/game/recompdata".to_string());
        assert!(!other.is_launcher_managed(), "an explicit other value still wins");
        other.env.remove("RECOMPLAUNCHER");
        assert!(other.is_launcher_managed() && other.is_externally_managed());
        other.env.insert("RECOMPLAUNCHER_DATA".to_string(), String::new());
        assert!(!other.is_launcher_managed());

        // Even a version an earlier start left in versions/ is not handed off to.
        let stale = versions_dir(&update_root).join("0.1.0-preview.43");
        fs::create_dir_all(&stale).unwrap();
        fs::write(stale.join("bfe-client"), b"#!/bin/sh\nexit 0\n").unwrap();
        fs::write(
            stale.join(INSTALL_RECORD),
            r#"{"version":"0.1.0-preview.43","platform":"linux-x64","executable":"bfe-client","files":[]}"#,
        )
        .unwrap();
        assert!(!hand_off(&ctx).handed_off);
        let _ = fs::remove_dir_all(&update_root);

        let outcome = check_and_install::<fn(InstallProgress)>(&ctx, None);
        assert_eq!(
            outcome,
            CheckOutcome::PackageManaged { version: "0.1.0-preview.43".to_string() }
        );
        assert!(!update_root.join("versions").exists());
        assert!(!update_root.join("staging").exists());

        let service = UpdateService::start(ctx.clone(), true);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while service.status().phase != Phase::PackageManaged && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let status = service.status();
        assert_eq!(status.phase, Phase::PackageManaged, "{status:?}");
        assert!(status.launcher_managed && !status.package_managed);
        assert_eq!(status.target, "0.1.0-preview.43");
        assert!(status.line.contains("launcher"), "{}", status.line);
        assert!(service.restart(None).is_err());
        assert!(!update_root.join("versions").exists());
        assert!(!update_root.join("staging").exists());
        drop(service);

        // settle_with writes nothing for a launcher-started copy either.
        let mut settle_env = BTreeMap::new();
        settle_env.insert("RECOMPLAUNCHER".to_string(), "1".to_string());
        let settle = settle_with(&SettleOptions {
            own_dir,
            own_version: Some("0.1.0-preview.42".to_string()),
            own_channel: Some("development-preview".to_string()),
            root: Some(update_root.clone()),
            bootstrap_version: None,
            platform: "linux".to_string(),
            arch: "x64".to_string(),
            env: settle_env,
            home: work.clone(),
        });
        assert!(!settle.settled);
        assert!(!update_root.join("state.json").exists());

        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn flat_channel_feed_notes_support_new_and_fixed_up_to_eight() {
        use crate::update::service::parse_note_lines;
        let signing_key = SigningKey::from_bytes(&[0x44u8; 32]);
        let key_id = sha256_key_id_for_test(&signing_key.verifying_key());
        let mut keys = BTreeMap::new();
        keys.insert(key_id.clone(), encode_spki_pem(&signing_key.verifying_key()));
        let payload = serde_json::json!({
            "channel": "development-preview",
            "release_id": "preview-405",
            "version": "0.1.0-preview.405",
            "platforms": {
                "linux-x64": {
                    "manifest": "preview-405/update-linux-x64.json.zst",
                    "sha256": "a".repeat(64)
                }
            },
            "notes": [
                "New: Feature one",
                "New: Feature two",
                "New: Feature three",
                "New: Feature four",
                "Fixed: Fix one",
                "Fixed: Fix two",
                "Fixed: Fix three",
                "Fixed: Fix four",
                "Fixed: Dropped ninth"
            ]
        });
        let raw = serde_json::to_vec(&payload).unwrap();
        let sig = signing_key.sign(&raw);
        let env = serde_json::json!({
            "key": key_id,
            "payload": BASE64_STANDARD.encode(&raw),
            "signature": BASE64_STANDARD.encode(sig.to_bytes()),
        });
        let verified = verify_envelope(&env, &keys).expect("verify envelope");
        assert_eq!(verified.release.notes.len(), 8);
        let parsed = parse_note_lines(verified.release.notes.iter().map(String::as_str));
        assert_eq!(parsed.new, ["Feature one", "Feature two", "Feature three", "Feature four"]);
        assert_eq!(parsed.fixes, ["Fix one", "Fix two", "Fix three", "Fix four"]);
    }
}
