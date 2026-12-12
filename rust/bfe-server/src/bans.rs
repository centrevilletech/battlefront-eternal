//! Signed master decisions. Both feeds share the same pinned directory key.
//! A cached file is a copy of the signed response, never an authority of its own.

use crate::{identity::verify, trust::digest};
use bfe_wide::Wide;
use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue, Value};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub trait BanRequester: Send + Sync {
    fn request_text(&self, path: &str) -> Result<String, String>;
    fn scoped(&self, _request: &Value) -> Result<String, String> {
        Err("Network moderation unsupported".into())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SignedBans<'a> {
    #[serde(borrow)]
    payload: &'a RawValue,
    signature: String,
    public_key: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BanItem {
    pub player: String,
    pub expires: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub(crate) fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

const MAX_BYTES: u32 = 1024 * 1024;
const SKEW: Duration = Duration::from_secs(60);
const INVALID: &str = "Invalid ban list lifetime";
const BAD_SIGNATURE: &str = "Invalid ban list signature";

pub(crate) fn valid_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(crate) struct Snapshot {
    issued: Duration,
    expires: Duration,
    revision: Wide,
    deadline: Instant,
    bans: HashMap<String, Duration>,
    pub(crate) member: bool,
    pub(crate) eligible: HashSet<String>,
}

impl Snapshot {
    pub(crate) fn valid(&self, at: Duration) -> bool {
        self.issued <= at + SKEW && self.expires > at && Instant::now() < self.deadline
    }

    pub(crate) fn banned(&self, id: &str, at: Duration) -> bool {
        self.bans.get(id).is_some_and(|until| *until > at)
    }
}

struct Scope {
    server: String,
    request: Value,
}

pub struct BanCache<R: BanRequester> {
    master: Arc<R>,
    file: PathBuf,
    cache: PathBuf,
    key: Option<String>,
    key_error: Option<String>,
    scope: Option<Arc<Scope>>,
    pub(crate) snapshot: Option<Arc<Snapshot>>,
    last_error: Option<&'static str>,
    restored: bool,
    saved: bool,
}

impl<R: BanRequester> BanCache<R> {
    pub fn new(master: Arc<R>, file: PathBuf) -> Self {
        Self::open(master, file, "", None)
    }

    pub(crate) fn directory(
        master: Arc<R>,
        file: PathBuf,
        url: &str,
        network: Option<(&str, Value)>,
    ) -> Self {
        Self::open(
            master,
            file,
            url,
            network.map(|(id, request)| Scope {
                server: id.into(),
                request,
            }),
        )
    }

    fn open(master: Arc<R>, file: PathBuf, url: &str, scope: Option<Scope>) -> Self {
        let (key, key_error) = match read(&file, 8192) {
            Ok(raw) if !raw.trim().is_empty() => (Some(raw.trim().into()), None),
            Ok(_) => (None, Some("empty master ban signing key".into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (None, None),
            Err(e) => (
                None,
                Some(format!("cannot read master ban signing key: {e}")),
            ),
        };
        let audience = scope
            .as_ref()
            .map(|s| format!("{}\n{}", s.server, s.request))
            .unwrap_or_default();
        let cache = file.with_added_extension(digest(&format!("{url}\n{audience}")));
        let mut result = Self {
            master,
            file,
            cache,
            scope: scope.map(Arc::new),
            key,
            key_error,
            snapshot: None,
            last_error: None,
            restored: false,
            saved: false,
        };
        // No pin means a first-use HTTPS exchange is still required.
        if result.key.is_some() {
            match read(&result.cache, MAX_BYTES) {
                Ok(raw) => match result.validate(&raw, now(), None) {
                    Ok((_, feed)) => {
                        result.snapshot = Some(Arc::new(feed));
                        result.restored = true;
                        result.saved = true;
                    }
                    Err(error) => result.failed(&error),
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => result.last_error = Some("storage"),
            }
        }
        result
    }

    /// Only immutable snapshots are shared with the game thread. No network
    /// or persistence work runs under its admission lock.
    pub(crate) fn for_refresh(&self) -> Self {
        Self {
            master: self.master.clone(),
            file: self.file.clone(),
            cache: self.cache.clone(),
            scope: self.scope.clone(),
            key: self.key.clone(),
            key_error: self.key_error.clone(),
            snapshot: self.snapshot.clone(),
            restored: self.restored,
            last_error: self.last_error,
            saved: self.saved,
        }
    }

    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }
    pub fn expires(&self) -> u64 {
        self.snapshot
            .as_ref()
            .map_or(0, |s| s.expires.as_millis().try_into().unwrap_or_default())
    }

    pub fn refresh(&mut self) -> Result<(), String> {
        self.refresh_at(now().as_millis().try_into().map_err(|_| INVALID)?)
    }

    pub fn refresh_at(&mut self, now_ms: u64) -> Result<(), String> {
        if let Some(error) = &self.key_error {
            return Err(error.clone());
        }
        let text = if let Some(scope) = &self.scope {
            self.master.scoped(&scope.request)?
        } else {
            self.master.request_text("/v1/bans")?
        };
        // Another feed may have established the shared pin since creation.
        let pin = match read(&self.file, 8192) {
            Ok(raw) => Some(raw.trim().to_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && self.key.is_none() => None,
            Err(_) => return Err("Cannot read master ban signing key".into()),
        };
        let first = if pin.is_none() {
            let info: Value = serde_json::from_str(&self.master.request_text("/v1/info")?)
                .map_err(|_| "Invalid master signing key response")?;
            Some(
                info["publicKey"]
                    .as_str()
                    .ok_or("Master ban signing key missing")?
                    .to_owned(),
            )
        } else {
            None
        };
        let (key, feed) = self.validate(
            &text,
            Duration::from_millis(now_ms),
            pin.as_deref().or(first.as_deref()),
        )?;
        if pin.is_none() {
            // Never replace a key, including when another process won first use.
            if create(&self.file, format!("{key}\n").as_bytes()).is_err()
                && !read(&self.file, 8192).is_ok_and(|s| s.trim() == key)
            {
                return Err("Cannot pin master ban signing key".into());
            }
        }
        self.key = Some(key);
        self.snapshot = Some(Arc::new(feed));
        self.restored = false;
        self.saved = save(&self.cache, &text).is_ok();
        self.last_error = (!self.saved).then_some("storage");
        Ok(())
    }

    fn validate(
        &self,
        text: &str,
        at: Duration,
        pin: Option<&str>,
    ) -> Result<(String, Snapshot), String> {
        if text.len() > MAX_BYTES as usize {
            return Err("Oversized ban list".into());
        }
        let document: SignedBans = serde_json::from_str(text).map_err(|_| BAD_SIGNATURE)?;
        let key = document.public_key;
        if self.key.as_deref().is_some_and(|v| key != v)
            || pin.is_some_and(|v| key != v)
            || (self.key.is_none() && pin.is_none())
        {
            return Err("Master ban signing key changed".into());
        }
        if !verify(&key, document.payload.get(), &document.signature) {
            return Err(BAD_SIGNATURE.into());
        }
        let p: Value = serde_json::from_str(document.payload.get()).map_err(|_| BAD_SIGNATURE)?;
        let issued = Duration::from_millis(p["issued"].as_u64().ok_or(INVALID)?);
        let expires = Duration::from_millis(p["expires"].as_u64().ok_or(INVALID)?);
        let revision = match p.get("revision") {
            Some(value) => Wide::from_le_bytes(value.as_u64().ok_or(INVALID)?.to_le_bytes()),
            None if self.scope.is_none() => Wide::ZERO,
            None => return Err(INVALID.into()),
        };
        if issued > at + SKEW
            || expires <= at
            || expires <= issued
            || expires - issued > Duration::from_secs(600)
            || expires - at > Duration::from_secs(600)
        {
            return Err(INVALID.into());
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| issued < s.issued || revision < s.revision)
        {
            return Err("Ban list rollback".into());
        }
        let mut eligible = HashSet::new();
        let mut member = false;
        if let Some(scope) = &self.scope {
            if p["kind"] != "BFE/network/1"
                || p["server"] != scope.server
                || p["network"] != scope.request["network"]
                || p["rules"] != scope.request["rules"]
            {
                return Err("Wrong network ban list audience".into());
            }
            member = p["member"].as_bool().ok_or(INVALID)?;
            let rows = p["eligible"].as_array().ok_or(INVALID)?;
            if rows.len() > 10_000
                || (!rows.is_empty() && scope.request["rules"]["verifiedOnly"] != true)
            {
                return Err(INVALID.into());
            }
            for row in rows {
                let id = row.as_str().filter(|id| valid_id(id)).ok_or(INVALID)?;
                if !eligible.insert(id.to_owned()) {
                    return Err(INVALID.into());
                }
            }
        } else if p.as_object().is_none_or(|obj| {
            obj.keys()
                .any(|k| !matches!(k.as_str(), "issued" | "expires" | "revision" | "bans"))
        }) {
            return Err("Wrong global ban list audience".into());
        }
        let rows = p["bans"].as_array().ok_or(INVALID)?;
        if rows.len() > 10_000
            || (self.scope.is_some() && !member && (!eligible.is_empty() || !rows.is_empty()))
        {
            return Err(INVALID.into());
        }
        let mut bans = HashMap::with_capacity(rows.len());
        for row in rows {
            let id = row["player"]
                .as_str()
                .filter(|id| valid_id(id))
                .ok_or(INVALID)?;
            let until = Duration::from_millis(row["expires"].as_u64().ok_or(INVALID)?);
            if until <= issued || bans.insert(id.to_owned(), until).is_some() {
                return Err(INVALID.into());
            }
        }
        Ok((
            key,
            Snapshot {
                issued,
                expires,
                revision,
                deadline: Instant::now() + (expires - at),
                bans,
                member,
                eligible,
            },
        ))
    }

    pub(crate) fn failed(&mut self, error: &str) {
        self.last_error = Some(if error.contains("signature") || error.contains("key") {
            "signature-or-key"
        } else if error.contains("lifetime") {
            "lifetime"
        } else if error.contains("audience") {
            "audience"
        } else if error.contains("rollback") {
            "rollback"
        } else {
            "refresh"
        });
    }

    pub fn health(&self) -> Value {
        let at = now();
        let s = self.snapshot.as_deref();
        json!({
            "valid": s.is_some_and(|s| s.valid(at)), "expires": self.expires(), "saved": self.saved,
            "restored": self.restored, "ageSeconds": s.map(|s| at.saturating_sub(s.issued).as_secs()),
            "bans": s.map_or(0, |s| s.bans.len()), "member": self.scope.as_ref().map(|_| s.is_some_and(|s| s.valid(at) && s.member)),
            "error": self.last_error,
        })
    }

    pub fn contains(&self, id: &str) -> bool {
        let at = now();
        self.snapshot
            .as_ref()
            .is_some_and(|s| s.valid(at) && s.banned(id, at))
    }

    pub fn contains_at(&self, id: &str, now_ms: u64) -> bool {
        let at = Duration::from_millis(now_ms);
        self.snapshot
            .as_ref()
            .is_some_and(|s| s.valid(at) && s.banned(id, at))
    }
}

fn read(path: &Path, limit: u32) -> std::io::Result<String> {
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(std::io::Error::other("regular file expected"));
    }
    bfe_content::files::read_text(path, limit)
}

fn create(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    if result.is_err() {
        // This call created the file exclusively. Never leave a partial pin
        // to block future refreshes, or keep a failed cache write around.
        drop(file);
        let _ = fs::remove_file(path);
    }
    result
}

fn save(path: &Path, text: &str) -> std::io::Result<()> {
    let mut suffix = [0; 12];
    getrandom::getrandom(&mut suffix).map_err(|_| std::io::Error::other("cache name"))?;
    let suffix: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = path.with_added_extension(format!("{suffix}.tmp"));
    create(&tmp, text.as_bytes())?;
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(tmp);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
