//! The sponsor logo a server announces to the online directory.
//!
//! The operator names a PNG in `config.json`: `sponsor.logoFile` (a file on this machine,
//! relative to the server's state folder or absolute) or `sponsor.logo` (an `https:` address,
//! fetched once by this server when it starts). The server announces the picture's SHA-256 with
//! its listing and sends the bytes only when the directory asks for them, which it does only for
//! a server it sponsors. Players' clients fetch the logo from the directory, never from here or
//! from the operator's address.

use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use std::time::Duration;

/// Largest logo file the directory takes.
pub const LOGO_MAX_BYTES: usize = 256 * 1024;
/// Largest logo width in pixels (a wide banner fits).
pub const LOGO_MAX_WIDTH: u32 = 1024;
/// Largest logo height in pixels.
pub const LOGO_MAX_HEIGHT: u32 = 512;
const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
// What is read at most: one byte past the largest logo, so a larger file is told as too large.
const READ_LIMIT: u32 = LOGO_MAX_BYTES as u32 + 1;

/// A logo ready to announce: its lowercase hex SHA-256 and the PNG itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SponsorLogo {
    pub sha256: String,
    pub png: Vec<u8>,
}

/// Checks what the server can before announcing a logo: the size, the PNG signature and the
/// picture's dimensions in its header. The directory checks the whole file again, and every
/// client decodes it with its own limits.
pub fn check(bytes: &[u8]) -> Result<(u32, u32), String> {
    if bytes.len() > LOGO_MAX_BYTES {
        return Err(format!("the logo is {} KB; the most is 256 KB", bytes.len().div_ceil(1024)));
    }
    if bytes.len() < 33 || bytes[..8] != SIGNATURE || &bytes[12..16] != b"IHDR" {
        return Err("the logo is not a PNG picture".to_string());
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 {
        return Err("the logo is not a PNG picture".to_string());
    }
    if width > LOGO_MAX_WIDTH || height > LOGO_MAX_HEIGHT {
        return Err(format!("the logo is {width}x{height} pixels; the most is 1024x512"));
    }
    Ok((width, height))
}

/// A logo from PNG bytes, checked.
pub fn from_bytes(png: Vec<u8>) -> Result<SponsorLogo, String> {
    check(&png)?;
    let sha256 = Sha256::digest(&png).iter().map(|b| format!("{b:02x}")).collect();
    Ok(SponsorLogo { sha256, png })
}

/// The operator's logo from the `sponsor` block of `config.json`, if it names one: `logoFile`
/// first, else the `https:` address in `logo`. `None` when it names none.
pub fn load(sponsor: Option<&serde_json::Value>, state_dir: &Path) -> Result<Option<SponsorLogo>, String> {
    let Some(sponsor) = sponsor else { return Ok(None) };
    if let Some(file) = sponsor.get("logoFile").and_then(|v| v.as_str()).map(str::trim).filter(|f| !f.is_empty()) {
        let path = state_dir.join(file);
        // A regular file only: a named pipe or a device would hold the server's start, and a
        // folder is no picture.
        let meta = std::fs::metadata(&path).map_err(|e| format!("cannot read the logo file {}: {e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("the logo file {} is not a regular file", path.display()));
        }
        let read = || -> std::io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            std::fs::File::open(&path)?.take(READ_LIMIT.into()).read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        let bytes = read().map_err(|e| format!("cannot read the logo file {}: {e}", path.display()))?;
        return from_bytes(bytes).map(Some);
    }
    if let Some(url) = sponsor.get("logo").and_then(|v| v.as_str()).map(str::trim).filter(|u| !u.is_empty()) {
        // A picture on the operator's own network (a private or loopback address) only when the
        // operator says so; plain http then only to this machine itself.
        let allow_private = sponsor.get("logoAllowPrivate") == Some(&serde_json::Value::Bool(true));
        let url = if allow_private && bfe_online::http::loopback_http(url) {
            url.to_string()
        } else {
            crate::browser_info::https_url(Some(url)).ok_or("the logo address must start with https://")?
        };
        return fetch(&url, allow_private).and_then(from_bytes).map(Some);
    }
    Ok(None)
}

// Whether `addr` is a public address (not private, loopback, link-local and the like).
fn public_socket(addr: &std::net::SocketAddr) -> bool {
    crate::online_server::public_address(&addr.ip().to_string())
}

// The host and port of an `http(s)://` address.
fn host_port(url: &str) -> Option<(String, u16)> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (host, port) = match authority.strip_prefix('[') {
        Some(v6) => {
            let (host, after) = v6.split_once(']')?;
            (host, after.strip_prefix(':'))
        }
        None => match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        },
    };
    let default = if scheme == "https" { 443 } else { 80 };
    let port = match port {
        Some(p) => p.parse().ok()?,
        None => default,
    };
    Some((host.to_string(), port))
}

// The logo at the operator's address, read by this server once (players never contact it). Never
// redirected (to another host or down to plain http), and never to a private address unless the
// operator allowed it: every address the name resolves to is checked before and at connecting.
fn fetch(url: &str, allow_private: bool) -> Result<Vec<u8>, String> {
    if !allow_private {
        let (host, port) = host_port(url).ok_or_else(|| format!("the logo address {url} is not valid"))?;
        let addresses = bfe_transport::resolve::host(&host, port, std::time::Instant::now() + Duration::from_secs(5))
            .map_err(|e| format!("cannot fetch the logo from {url}: {e}"))?;
        if addresses.into_iter().any(|addr| !public_socket(&addr)) {
            return Err(format!(
                "the logo address {url} is private or on this machine; set \"logoAllowPrivate\": true in sponsor to fetch it"
            ));
        }
    }
    let config = ureq::config::Config::builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .https_only(!bfe_online::http::loopback_http(url))
        .timeout_global(Some(FETCH_TIMEOUT))
        .build();
    let agent = if allow_private {
        bfe_online::http::agent(config)
    } else {
        bfe_online::http::agent_accepting(config, public_socket)
    };
    let mut response = agent.get(url).call().map_err(|e| format!("cannot fetch the logo from {url}: {e}"))?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(format!("cannot fetch the logo from {url}: the site answered {status}"));
    }
    response
        .body_mut()
        .with_config()
        .limit(READ_LIMIT.into())
        .read_to_vec()
        .map_err(|e| {
            if e.to_string().to_ascii_lowercase().contains("limit") {
                "the logo is larger than 256 KB".to_string()
            } else {
                format!("cannot fetch the logo from {url}: {e}")
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&vec![200u8; (width * height * 4) as usize]).unwrap();
        writer.finish().unwrap();
        out
    }

    fn state(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-logo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_logo_file_is_read_beside_the_state_and_announced_by_its_hash() {
        let dir = state("file");
        let bytes = png(1024, 227);
        std::fs::write(dir.join("logo.png"), &bytes).unwrap();
        let logo = load(Some(&json!({"name": "S", "logoFile": "logo.png"})), &dir).unwrap().unwrap();
        assert_eq!(logo.png, bytes);
        assert_eq!(logo.sha256, Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect::<String>());
        assert_eq!(logo.sha256.len(), 64);
        assert_eq!(load(Some(&json!({"name": "S"})), &dir).unwrap(), None, "no logo named");
        assert_eq!(load(None, &dir).unwrap(), None);
    }

    #[test]
    fn oversized_wrong_type_and_missing_logos_are_told_not_announced() {
        let dir = state("bad");
        let mut big = png(16, 16);
        big.resize(LOGO_MAX_BYTES + 10, 0);
        std::fs::write(dir.join("big.png"), &big).unwrap();
        std::fs::write(dir.join("wide.png"), png(1025, 8)).unwrap();
        std::fs::write(dir.join("tall.png"), png(8, 513)).unwrap();
        std::fs::write(dir.join("logo.jpg"), [0xff, 0xd8, 0xff, 0xe0, 0, 0x10, b'J', b'F', b'I', b'F']).unwrap();
        std::fs::write(dir.join("short.png"), &png(16, 16)[..20]).unwrap();
        let err = |file: &str| load(Some(&json!({"name": "S", "logoFile": file})), &dir).unwrap_err();
        assert!(err("big.png").contains("256 KB"));
        assert!(err("wide.png").contains("1024x512"));
        assert!(err("tall.png").contains("1024x512"));
        assert!(err("logo.jpg").contains("not a PNG"));
        assert!(err("short.png").contains("not a PNG"));
        assert!(err("missing.png").contains("cannot read"));
        let insecure = load(Some(&json!({"name": "S", "logo": "http://example.com/logo.png"})), &dir).unwrap_err();
        assert!(insecure.contains("https://"));
    }
}

#[cfg(test)]
pub(crate) mod review_tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    // A one-answer-per-request HTTP server on loopback; counts the requests it was sent.
    pub(crate) fn serve(answer: String) -> (u16, Arc<AtomicU32>) {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicU32::new(0));
        let counted = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 65536];
                let _ = std::io::Read::read(&mut stream, &mut buf);
                counted.fetch_add(1, Ordering::SeqCst);
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        (port, hits)
    }

    fn state(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-logo-review-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_config_address_is_never_redirected() {
        let (other, hits) = serve("HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into());
        let (port, first) = serve(format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{other}/x.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ));
        // Plain http to loopback only with the operator's word for a private address (tests).
        let sponsor = json!({"name": "S", "logo": format!("http://127.0.0.1:{port}/a.png"), "logoAllowPrivate": true});
        let err = load(Some(&sponsor), &state("redirect")).unwrap_err();
        assert!(err.contains("302"), "{err}");
        assert_eq!(first.load(Ordering::SeqCst), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 0, "the redirect's target is never contacted");
    }

    #[test]
    fn a_private_or_loopback_address_is_refused_unless_the_operator_says_so() {
        let (port, hits) = serve("HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into());
        for url in [format!("https://127.0.0.1:{port}/a.png"), format!("https://localhost:{port}/a.png"), "https://10.0.0.1/a.png".into(),
            "https://169.254.169.254/latest".into(), "https://[::1]/a.png".into(), format!("http://127.0.0.1:{port}/a.png")] {
            let err = load(Some(&json!({"name": "S", "logo": url})), &state("private")).unwrap_err();
            assert!(err.contains("private") || err.contains("https://"), "{url}: {err}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0, "nothing private was contacted");
    }

    #[test]
    fn the_logo_file_must_be_a_regular_file() {
        let dir = state("regular");
        std::fs::create_dir_all(dir.join("folder.png")).unwrap();
        let err = load(Some(&json!({"name": "S", "logoFile": "folder.png"})), &dir).unwrap_err();
        assert!(err.contains("regular file"), "{err}");
        // A named pipe would hold the server's start forever. Unix only: the mkfifo a Windows
        // shell brings makes an ordinary file.
        if cfg!(unix) && std::process::Command::new("mkfifo").arg(dir.join("pipe.png")).status().is_ok_and(|s| s.success()) {
            let (tx, rx) = std::sync::mpsc::channel();
            let pipe_dir = dir.clone();
            std::thread::spawn(move || {
                let _ = tx.send(load(Some(&json!({"name": "S", "logoFile": "pipe.png"})), &pipe_dir));
            });
            let result = rx.recv_timeout(Duration::from_secs(5)).expect("a named pipe must not hold the start");
            assert!(result.unwrap_err().contains("regular file"));
        }
    }
}
