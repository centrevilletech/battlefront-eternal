//! The directory's WebSocket has a 32 KiB message limit and a finite budget for each operation.
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error, HandshakeError, Message, WebSocket};

const LIMIT: usize = 32 * 1024;

#[derive(Debug)]
struct TimedTcp {
    stream: TcpStream,
    deadline: Instant,
}

impl TimedTcp {
    fn remaining(&self) -> io::Result<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() { return Err(io::ErrorKind::TimedOut.into()); }
        Ok(left)
    }
}

impl Read for TimedTcp {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(bytes)
    }
}

impl Write for TimedTcp {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> { self.stream.flush() }
}

pub struct SignalSocket(WebSocket<MaybeTlsStream<TimedTcp>>);

impl SignalSocket {
    pub fn open(url: &str) -> Result<Self, String> {
        Self::open_for(url, Duration::from_secs(10))
    }

    pub(crate) fn open_for(url: &str, timeout: Duration) -> Result<Self, String> {
        let deadline = Instant::now() + timeout;
        let mut url = url.to_owned();
        for _ in 0..=3 {
            let request = url.as_str().into_client_request().map_err(|e| e.to_string())?;
            let uri = request.uri();
            let port = match uri.scheme_str() {
                Some("wss") => uri.port_u16().unwrap_or(443),
                Some("ws") => uri.port_u16().unwrap_or(80),
                _ => return Err("invalid signalling scheme".into()),
            };
            let host = uri.host().ok_or("missing signalling host")?.trim_start_matches('[').trim_end_matches(']');
            let mut connected = None;
            for addr in bfe_transport::resolve::host(host, port, deadline).map_err(|e| e.to_string())? {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() { break; }
                if let Ok(stream) = TcpStream::connect_timeout(&addr, left) { connected = Some(stream); break; }
            }
            let stream = connected.ok_or("cannot connect to signalling service")?;
            stream.set_nodelay(true).map_err(|e| e.to_string())?;
            let config = WebSocketConfig::default().max_frame_size(Some(LIMIT)).max_message_size(Some(LIMIT))
                .write_buffer_size(0).max_write_buffer_size(2 * LIMIT);
            match tungstenite::client_tls_with_config(request, TimedTcp { stream, deadline }, Some(config), None) {
                Ok((socket, _)) => return Ok(Self(socket)),
                Err(HandshakeError::Failure(Error::Http(response))) if response.status().is_redirection() => {
                    url = response.headers().get("location").and_then(|v| v.to_str().ok())
                        .ok_or("invalid signalling redirect")?.into();
                }
                Err(e) => return Err(format!("signalling handshake failed: {e}")),
            }
        }
        Err("too many signalling redirects".into())
    }

    fn deadline(&mut self, wait: Duration) -> io::Result<()> {
        let stream = match self.0.get_mut() {
            MaybeTlsStream::Plain(stream) => stream,
            MaybeTlsStream::Rustls(tls) => tls.get_mut(),
            _ => return Err(io::ErrorKind::Unsupported.into()),
        };
        stream.deadline = Instant::now() + wait;
        Ok(())
    }

    pub fn read(&mut self) -> io::Result<Message> {
        self.deadline(Duration::from_millis(50))?;
        self.0.read().map_err(socket_error)
    }
    pub fn send(&mut self, message: Message) -> io::Result<()> {
        self.deadline(Duration::from_secs(2))?;
        self.0.send(message).map_err(socket_error)
    }
    pub fn close(&mut self) {
        if self.deadline(Duration::from_secs(2)).is_ok() {
            let _ = self.0.close(None);
            let _ = self.0.flush();
        }
    }
}

fn socket_error(error: Error) -> io::Error {
    match error { Error::Io(error) => error, other => io::Error::other(other) }
}
