// Persistent Ed25519 player identity, master HTTP request signing, and online
// notice acknowledgement storage.
//
// Ports `loadIdentity`, `getIdentity`, `signedHeaders`, `readOnlineConsent`,
// and `writeOnlineConsent` from the desktop host, plus `verifySignature`
// and `requireNotice` from `battlefront-eternal-master/src/auth.js` and
// `identity` / `default_identity` from `rust/bfe-client-core/src/online/info.rs`.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use bfe_transport::crypto::Identity as TransportIdentity;
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// Online notice version required in the `x-bfe-notice` header by
// (`NOTICE_VERSION`) and stored by
// the desktop host (`ONLINE_NOTICE_VERSION`).
pub const ONLINE_NOTICE_VERSION: &str = "2026-10-11";

// Fixed ASN.1 SubjectPublicKeyInfo (SPKI) DER prefix for a 32-byte raw Ed25519
// public key (`ED_PREFIX` in `rust/bfe-transport/src/crypto.rs`).
pub const ED25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

// Fixed ASN.1 PKCS#8 v1 DER prefix for a 32-byte raw Ed25519 private seed.
// Allows reading the desktop host's `player-identity.json` (`privateKey` base64 DER)
// as well as the native 32-byte `identity.key` seed file.
const ED25519_PKCS8_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

// Resolves the default native identity key path, matching
// `rust/bfe-client-core/src/online/info.rs::default_identity`.
pub fn default_identity_path() -> Option<PathBuf> {
    default_data_dir().map(|dir| dir.join("identity.key"))
}

// Resolves the default online notice consent path in the user's application
// data directory, matching the desktop host.
pub fn default_consent_path() -> Option<PathBuf> {
    default_data_dir().map(|dir| dir.join("online-consent.json"))
}

// Resolves the per-user `battlefront-eternal` application data directory across
// platforms:
// 1. `$XDG_DATA_HOME/battlefront-eternal` when `XDG_DATA_HOME` is non-empty on Unix.
// 2. `%APPDATA%/battlefront-eternal` on Windows when `APPDATA` is set.
// 3. `$HOME/.local/share/battlefront-eternal` as the standard freedesktop fallback.
pub fn default_data_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("battlefront-eternal"));
    }
    if let Some(dir) = env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("battlefront-eternal"));
    }
    let home = env::var_os("HOME").filter(|v| !v.is_empty())?;
    Some(
        PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("battlefront-eternal"),
    )
}

// In-memory Ed25519 player identity (`loadNetworkIdentity` in the desktop host).
// Holds the 32-byte secret seed and `ed25519_dalek::SigningKey` alongside the
// precomputed Base64 SPKI DER public key (`x-bfe-key`) and 64-char hex player ID
// (`sha256(publicKeyBase64)`).
#[derive(Clone)]
pub struct PlayerIdentity {
    // Raw 32-byte Ed25519 secret seed persisted in `identity.key`.
    seed: [u8; 32],
    // Pre-expanded Ed25519 signing keypair derived from `seed`.
    signing: SigningKey,
    // Standard Base64 of the 44-byte SPKI DER public key (`x-bfe-key`).
    public_key_b64: String,
    // 64-character lowercase hex SHA-256 of `public_key_b64`.
    id_hex: String,
}

// Custom `Debug` implementation that intentionally omits `seed` and `signing`
// so secret key material is never printed in logs or panic/test output.
impl std::fmt::Debug for PlayerIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlayerIdentity")
            .field("id_hex", &self.id_hex)
            .field("public_key_b64", &self.public_key_b64)
            .finish()
    }
}

// Complete set of `x-bfe-*` authentication and privacy-notice headers attached
// to every master HTTP request in the desktop host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedMasterHeaders {
    // Base64-encoded 44-byte SPKI DER Ed25519 public key (`x-bfe-key`).
    pub key: String,
    // Unix timestamp in seconds as an ASCII decimal string (`x-bfe-time`).
    pub time: String,
    // 32-character lowercase hex random request nonce (`x-bfe-nonce`).
    pub nonce: String,
    // Base64-encoded 64-byte Ed25519 signature over `{METHOD}\n{route}\n{time}\n{nonce}\n{sha256_hex(body)}`.
    pub signature: String,
    // Accepted online privacy notice version (`x-bfe-notice = ONLINE_NOTICE_VERSION`).
    pub notice: &'static str,
}

impl SignedMasterHeaders {
    // Header name/value pairs sent on every master HTTP request, matching
    // the desktop host.
    pub fn as_pairs(&self) -> [(&'static str, &str); 5] {
        [
            ("x-bfe-key", self.key.as_str()),
            ("x-bfe-time", self.time.as_str()),
            ("x-bfe-nonce", self.nonce.as_str()),
            ("x-bfe-signature", self.signature.as_str()),
            ("x-bfe-notice", self.notice),
        ]
    }
}

// JSON schema written by the desktop host's `loadNetworkIdentity` (`{ publicKey, privateKey }`)
// where `publicKey` is Base64 SPKI DER and `privateKey` is Base64 PKCS#8 v1 DER.
#[derive(Deserialize)]
struct StoredJsonIdentity {
    #[serde(rename = "publicKey")]
    public_key: String,
    #[serde(rename = "privateKey")]
    private_key: String,
}

impl PlayerIdentity {
    // Constructs a player identity from a 32-byte Ed25519 secret seed.
    // Ports `generateIdentity` / `loadIdentity` in the desktop host:
    // - `public_key_b64` is standard Base64 of the 44-byte SPKI DER public key.
    // - `id_hex` is lowercase hex SHA-256 of the Base64 `public_key_b64` string
    //   (matching `crypto.createHash("sha256").update(keys.publicKey).digest("hex")`
    //   in both the desktop host and `battlefront-eternal-master/src/auth.js`).
    pub fn from_seed(seed: [u8; 32]) -> Self {
        let signing = SigningKey::from_bytes(&seed);
        let verifying: VerifyingKey = signing.verifying_key();
        let mut spki = [0u8; 44];
        spki[..12].copy_from_slice(&ED25519_SPKI_PREFIX);
        spki[12..].copy_from_slice(&verifying.to_bytes());
        let public_key_b64 = BASE64.encode(spki);
        let id_digest = Sha256::digest(public_key_b64.as_bytes());
        let id_hex = hex_lower(&id_digest);
        Self {
            seed,
            signing,
            public_key_b64,
            id_hex,
        }
    }

    // Generates a new random Ed25519 player identity using OS CSPRNG bytes.
    // Generates a new random Ed25519 player identity using OS CSPRNG bytes.
    // The 32-byte seed is never transmitted over the network; only the derived
    // SPKI public key (`x-bfe-key`) and per-request signatures leave the client.
    pub fn generate() -> Result<Self, String> {
        let mut seed = [0u8; 32];
        getrandom::getrandom(&mut seed).map_err(|err| format!("random failed: {err}"))?;
        Ok(Self::from_seed(seed))
    }

    // Loads an existing identity from `path` or creates a new 32-byte seed file
    // when the file does not exist. Supports both the native 32-byte raw seed
    // format (`rust/bfe-client-core/src/online/info.rs::identity`) and
    // the desktop host's JSON PKCS#8 format (the desktop host).
    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        match bfe_content::files::read_file(path, 8192) {
            Ok(bytes) => Self::from_file_bytes(&bytes, path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Self::persist_new(path, Self::generate()?)
            }
            Err(err) => Err(format!("{}: {err}", path.display())),
        }
    }

    // Writes `identity`'s seed to `path`, which must not exist yet, and returns
    // it. `create_new(true)` (`flag: 'wx'` in the desktop host) and mode `0o600`
    // on Unix let concurrent processes race safely: if another process created
    // the file first, its persisted key is adopted instead of overwritten.
    fn persist_new(path: &Path, identity: Self) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(path) {
            Ok(mut file) => {
                file.write_all(&identity.seed)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                Ok(identity)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let bytes = bfe_content::files::read_file(path, 8192).map_err(|re| format!("{}: {re}", path.display()))?;
                Self::from_file_bytes(&bytes, path)
            }
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    // Parses either a raw 32-byte Ed25519 seed (`identity.key`) or a JSON
    // `{ publicKey, privateKey }` file with a 48-byte PKCS#8 v1 DER private key,
    // verifying that the derived SPKI public key matches `stored.publicKey`.
    fn from_file_bytes(bytes: &[u8], path: &Path) -> Result<Self, String> {
        if bytes.len() == 32 {
            let mut seed = [0u8; 32];
            seed.copy_from_slice(bytes);
            return Ok(Self::from_seed(seed));
        }
        if let Ok(stored) = serde_json::from_slice::<StoredJsonIdentity>(bytes) {
            // The desktop host stores the key as PEM; bare base64 DER is read too.
            let body: String = stored
                .private_key
                .lines()
                .map(str::trim)
                .filter(|line| !line.starts_with("-----"))
                .collect();
            let pkcs8 = BASE64
                .decode(body)
                .map_err(|e| format!("{}: invalid base64 privateKey: {e}", path.display()))?;
            if pkcs8.len() == 48 && pkcs8[..16] == ED25519_PKCS8_PREFIX {
                let mut seed = [0u8; 32];
                seed.copy_from_slice(&pkcs8[16..48]);
                let id = Self::from_seed(seed);
                if id.public_key_b64 != stored.public_key.trim() {
                    return Err(format!(
                        "{}: publicKey does not match privateKey seed",
                        path.display()
                    ));
                }
                return Ok(id);
            }
        }
        Err(format!(
            "{}: expected 32-byte Ed25519 seed, found {} bytes",
            path.display(),
            bytes.len()
        ))
    }

    // Returns the raw 32-byte Ed25519 private seed.
    pub fn seed(&self) -> &[u8; 32] {
        &self.seed
    }

    // Returns the raw 32-byte Ed25519 verifying (public) key bytes.
    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    // Returns the 44-byte ASN.1 SubjectPublicKeyInfo (SPKI) DER encoding of the
    // Ed25519 public key (`12-byte OID prefix || 32-byte raw public key`).
    pub fn public_key_spki_der(&self) -> [u8; 44] {
        let mut out = [0u8; 44];
        out[..12].copy_from_slice(&ED25519_SPKI_PREFIX);
        out[12..].copy_from_slice(&self.public_key_bytes());
        out
    }

    // Standard Base64 of the 44-byte SPKI DER public key (`x-bfe-key`).
    pub fn public_key_base64(&self) -> &str {
        &self.public_key_b64
    }

    // 64-character lowercase hex SHA-256 of `public_key_base64()`.
    pub fn id_hex(&self) -> &str {
        &self.id_hex
    }

    // Colon-separated uppercase SHA-256 fingerprint of the 44-byte SPKI DER
    // public key (`sha-256 XX:XX:...`),::fingerprintOf`
    // and `battlefront-eternal-server/src/identity.js::fingerprintOf`.
    pub fn fingerprint(&self) -> String {
        let digest = Sha256::digest(self.public_key_spki_der());
        let mut out = String::with_capacity(8 + 32 * 3 - 1);
        out.push_str("sha-256 ");
        for (i, byte) in digest.iter().enumerate() {
            if i > 0 {
                out.push(':');
            }
            const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";
            out.push(HEX_UPPER[(byte >> 4) as usize] as char);
            out.push(HEX_UPPER[(byte & 0x0f) as usize] as char);
        }
        out
    }

    // Converts this player identity into the `bfe-transport` handshake identity.
    pub fn transport_identity(&self) -> TransportIdentity {
        TransportIdentity::from_seed(self.seed)
    }

    // Signs a master HTTP request at a caller-supplied Unix timestamp (seconds)
    // and 32-char lowercase hex nonce. Ports the desktop host
    // and `battlefront-eternal-master/src/auth.js::verifySignature`:
    //   message = "{METHOD}\n{route}\n{time}\n{nonce}\n{sha256_hex(body)}"
    pub fn sign_master_request_at(
        &self,
        method: &str,
        route: &str,
        body: &[u8],
        time_secs: u64,
        nonce_hex: &str,
    ) -> SignedMasterHeaders {
        let method_upper = method.to_ascii_uppercase();
        let time = time_secs.to_string();
        let body_hash = hex_lower(&Sha256::digest(body));
        let message = format!("{method_upper}\n{route}\n{time}\n{nonce_hex}\n{body_hash}");
        let sig = self.signing.sign(message.as_bytes());
        SignedMasterHeaders {
            key: self.public_key_b64.clone(),
            time,
            nonce: nonce_hex.to_string(),
            signature: BASE64.encode(sig.to_bytes()),
            notice: ONLINE_NOTICE_VERSION,
        }
    }

    // Signs a master HTTP request using the current Unix clock and 16 random
    // nonce bytes (32 lowercase hex characters).
    pub fn sign_master_request(
        &self,
        method: &str,
        route: &str,
        body: &[u8],
    ) -> Result<SignedMasterHeaders, String> {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| format!("system clock before unix epoch: {e}"))?
            .as_secs();
        let mut nonce_bytes = [0u8; 16];
        getrandom::getrandom(&mut nonce_bytes).map_err(|e| format!("random failed: {e}"))?;
        let nonce_hex = hex_lower(&nonce_bytes);
        Ok(self.sign_master_request_at(method, route, body, now_secs, &nonce_hex))
    }
}

// On-disk JSON record for `online-consent.json`, storing the accepted notice
// date string (`ONLINE_NOTICE_VERSION`) and Unix timestamp in milliseconds.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ConsentRecord {
    // Accepted privacy notice version string (`ONLINE_NOTICE_VERSION`).
    version: String,
    // Acceptance timestamp in milliseconds since `UNIX_EPOCH`.
    #[serde(rename = "acceptedAt")]
    accepted_at: u64,
}

// The Electron build (preview 331 and earlier) kept the player's identity in
// `network-identity.json` and the online notice consent in `online-consent.json`
// inside the user data folder (`~/.config/Battlefront Eternal`,
// `%APPDATA%\Battlefront Eternal`). The native client keeps them in its own data
// folder. On the first native start both are copied over, once: the player keeps
// the same player ID (server bans, admin rights and scoreboards follow it) and is
// not asked to accept the notice again. Existing native files win; the old files
// stay where they are. Returns what was copied.
pub fn adopt_desktop_profile(user_data: &Path) -> Vec<&'static str> {
    match (default_identity_path(), default_consent_path()) {
        (Some(identity), Some(consent)) => adopt_desktop_profile_at(user_data, &identity, &consent),
        _ => Vec::new(),
    }
}

fn adopt_desktop_profile_at(user_data: &Path, identity: &Path, consent: &Path) -> Vec<&'static str> {
    let mut adopted = Vec::new();
    if !identity.exists() {
        let legacy = user_data.join("network-identity.json");
        if let Ok(bytes) = bfe_content::files::read_file(&legacy, 8192) {
            if let Ok(found) = PlayerIdentity::from_file_bytes(&bytes, &legacy) {
                if PlayerIdentity::persist_new(identity, found).is_ok() {
                    adopted.push("identity");
                }
            }
        }
    }
    if !read_online_consent(consent) {
        #[derive(Deserialize)]
        struct DesktopConsent {
            version: String,
        }
        let accepted = bfe_content::files::read_file(&user_data.join("online-consent.json"), 8192)
            .ok()
            .and_then(|raw| serde_json::from_slice::<DesktopConsent>(&raw).ok())
            .is_some_and(|record| record.version == ONLINE_NOTICE_VERSION);
        if accepted && write_online_consent(consent).is_ok() {
            adopted.push("online consent");
        }
    }
    adopted
}

// Fallible reader for the online notice consent file that reports path and
// schema errors.
pub fn try_read_online_consent(path: &Path) -> Result<bool, String> {
    let raw = bfe_content::files::read_text(path, 8192).map_err(|e| format!("{}: {e}", path.display()))?;
    let parsed = serde_json::from_str::<ConsentRecord>(&raw)
        .map_err(|e| format!("{}: version: {e}", path.display()))?;
    Ok(parsed.version == ONLINE_NOTICE_VERSION)
}

// Ports `readOnlineConsent` in the desktop host: returns true only when
// the consent file exists and records `version == ONLINE_NOTICE_VERSION`.
pub fn read_online_consent(path: &Path) -> bool {
    try_read_online_consent(path).unwrap_or(false)
}

// Ports the `'accept'` action in the desktop host: records the player's
// acceptance of `ONLINE_NOTICE_VERSION` at the current system clock timestamp
// so subsequent master directory and signaling requests are permitted.
pub fn write_online_consent(path: &Path) -> Result<bool, String> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("system clock before unix epoch: {e}"))?
        .as_millis() as u64;
    write_online_consent_at(path, now_ms)
}

// Writes `online-consent.json` atomically via a per-PID `.tmp` sibling file
// with `0o600` permissions on Unix followed by `fs::rename`, matching the
// `writeFileSync(temporary, ..., { mode: 0o600 }); renameSync(temporary, consentFile)`
// pattern in the desktop host.
pub fn write_online_consent_at(path: &Path, accepted_at_ms: u64) -> Result<bool, String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    static SEQUENCE: AtomicU32 = AtomicU32::new(0);
    let seq = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let tmp_path = path.with_extension(format!("json.{}.{seq}.tmp", std::process::id()));
    let record = ConsentRecord {
        version: ONLINE_NOTICE_VERSION.to_string(),
        accepted_at: accepted_at_ms,
    };
    let payload = serde_json::to_vec(&record)
        .map_err(|e| format!("{}: serialize consent failed: {e}", path.display()))?;
    {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&tmp_path)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        file.write_all(&payload)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
    }
    if let Err(e) = bfe_storage::preserve_unreadable_text(path, |text| serde_json::from_str::<ConsentRecord>(text).is_ok())
        .and_then(|_| fs::rename(&tmp_path, path))
    {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(true)
}

// Encodes a byte slice as lowercase hexadecimal without allocations per byte.
pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

// Validates that `value` is a 64-character lowercase hex SHA-256 digest
// (`/^[a-f0-9]{64}$/` in the desktop host and the desktop host).
pub(crate) fn is_lower_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Cross-language test vector verifying that `PlayerIdentity::from_seed([1..=32])`
    // produces the exact SPKI DER Base64 `publicKey`, SHA-256 `id_hex`, uppercase
    // colon-separated `fingerprint`, and Ed25519 `x-bfe-signature` produced by
    // Node's `node:crypto` in the desktop host and `battlefront-eternal-master`.
    #[test]
    fn matches_node_ed25519_spki_id_fingerprint_and_master_signature() {
        let mut seed = [0u8; 32];
        for (i, byte) in seed.iter_mut().enumerate() {
            *byte = (i + 1) as u8;
        }
        let id = PlayerIdentity::from_seed(seed);
        assert_eq!(
            id.public_key_base64(),
            "MCowBQYDK2VwAyEAebVWLo/mVPlAeLES6KmLp5AfhTrmlb7X4OORC60ElmQ="
        );
        assert_eq!(
            id.id_hex(),
            "25475f00ca333c44b9a0f87d1bc3f5dcdaa7d2aafc0fcf059b256350a42d7f4f"
        );
        assert_eq!(
            id.fingerprint(),
            "sha-256 64:6D:6B:E4:9D:9F:00:48:F9:4F:67:74:9E:CA:35:15:6E:ED:4F:7A:7B:E1:8E:4F:C4:A9:4B:FD:44:E3:00:B0"
        );

        let body = format!("{{\"serverId\":\"{}\"}}", "a".repeat(64));
        let signed = id.sign_master_request_at(
            "POST",
            "/v1/relay-credentials",
            body.as_bytes(),
            1_760_000_000,
            "000102030405060708090a0b0c0d0e0f",
        );
        assert_eq!(signed.key, id.public_key_base64());
        assert_eq!(signed.time, "1760000000");
        assert_eq!(signed.nonce, "000102030405060708090a0b0c0d0e0f");
        assert_eq!(signed.notice, ONLINE_NOTICE_VERSION);
        assert_eq!(
            signed.signature,
            "i4FIcYs3WubEFerHNMfp7jHatfMc8XlcOfbID9RHusxGWNcQPEBpqH2V656XXXgJrIt8QNtKF/2HgioVRMT1DQ=="
        );
    }

    // A profile from the Electron build (PEM key, consent without acceptedAt)
    // is adopted once, keeps the player ID, and never replaces native files.
    #[test]
    fn adopts_the_desktop_profile_once() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("bfe-online-adopt-{}", std::process::id()));
        let user_data = dir.join("Battlefront Eternal");
        fs::create_dir_all(&user_data)?;
        let old = PlayerIdentity::from_seed([7u8; 32]);
        let mut pkcs8 = ED25519_PKCS8_PREFIX.to_vec();
        pkcs8.extend_from_slice(old.seed());
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", BASE64.encode(&pkcs8));
        let json = serde_json::json!({ "publicKey": old.public_key_base64(), "privateKey": pem });
        fs::write(user_data.join("network-identity.json"), serde_json::to_vec(&json)?)?;
        let consent_json = serde_json::json!({ "version": ONLINE_NOTICE_VERSION, "master": "https://online.battlefronteternal.com" });
        fs::write(user_data.join("online-consent.json"), serde_json::to_vec(&consent_json)?)?;
        let identity = dir.join("native").join("identity.key");
        let consent = dir.join("native").join("online-consent.json");

        assert_eq!(adopt_desktop_profile_at(&user_data, &identity, &consent), vec!["identity", "online consent"]);
        assert_eq!(PlayerIdentity::load_or_create(&identity)?.id_hex(), old.id_hex());
        assert!(read_online_consent(&consent));
        assert!(user_data.join("network-identity.json").exists());
        // Second start: nothing to do, the native files stay.
        assert!(adopt_desktop_profile_at(&user_data, &identity, &consent).is_empty());
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    // Verifies atomic creation and reload of a 32-byte `identity.key` seed file,
    // compatibility with the desktop host's JSON PKCS#8 `player-identity.json` format,
    // and atomic persistence of `online-consent.json`.
    #[test]
    fn loads_and_persists_32_byte_seed_and_json_pkcs8() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!(
            "bfe-online-id-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)?
                .as_nanos()
        ));
        let key_path = dir.join("identity.key");
        let created = PlayerIdentity::load_or_create(&key_path)?;
        let raw = fs::read(&key_path)?;
        assert_eq!(raw.len(), 32);
        let loaded = PlayerIdentity::load_or_create(&key_path)?;
        assert_eq!(created.id_hex(), loaded.id_hex());
        assert_eq!(created.public_key_base64(), loaded.public_key_base64());

        // Also test loading the desktop host's JSON PKCS#8 identity format.
        let mut pkcs8 = Vec::with_capacity(48);
        pkcs8.extend_from_slice(&ED25519_PKCS8_PREFIX);
        pkcs8.extend_from_slice(created.seed());
        let json_path = dir.join("player-identity.json");
        let json = serde_json::json!({
            "publicKey": created.public_key_base64(),
            "privateKey": BASE64.encode(&pkcs8),
        });
        fs::write(&json_path, serde_json::to_vec(&json)?)?;
        let from_json = PlayerIdentity::load_or_create(&json_path)?;
        assert_eq!(from_json.id_hex(), created.id_hex());

        // Verify `read_online_consent` returns `false` before the file exists,
        // `write_online_consent_at` writes the current `ONLINE_NOTICE_VERSION`
        // atomically, and `read_online_consent` returns `true` afterward.
        let consent_path = dir.join("online-consent.json");
        assert!(!read_online_consent(&consent_path));
        write_online_consent_at(&consent_path, 1_760_000_000_000)?;
        assert!(read_online_consent(&consent_path));

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
