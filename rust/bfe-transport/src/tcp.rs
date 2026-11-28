//! Bounded reads for the HTTP endpoints used to start or join a battle.
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::Instant;

/// All fragments of one request or reply share the same deadline.
pub fn read_before(stream: &mut TcpStream, bytes: &mut [u8], deadline: Instant) -> io::Result<usize> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(io::Error::new(io::ErrorKind::TimedOut, "HTTP read deadline expired"));
    }
    stream.set_read_timeout(Some(remaining))?;
    stream.read(bytes)
}

/// Partial writes must also finish within the request's original deadline.
pub fn write_all_before(stream: &mut TcpStream, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
    while !bytes.is_empty() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "HTTP write deadline expired"));
        }
        stream.set_write_timeout(Some(remaining))?;
        match stream.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Read through the closing EOF, rejecting an oversized reply before retaining the excess.
pub fn read_reply(stream: &mut TcpStream, deadline: Instant, limit: usize) -> io::Result<Vec<u8>> {
    let mut reply = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let count = read_before(stream, &mut chunk, deadline)?;
        if count == 0 { return Ok(reply); }
        if count > limit - reply.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "HTTP response exceeds bounds"));
        }
        reply.extend_from_slice(&chunk[..count]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, time::Duration};

    #[test]
    fn response_writes_share_the_request_deadline() -> io::Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let mut writer = TcpStream::connect(listener.local_addr()?)?;
        let (mut reader, _) = listener.accept()?;
        let deadline = Instant::now() + Duration::from_secs(2);
        write_all_before(&mut writer, b"reply", deadline)?;
        let error = write_all_before(&mut writer, b"late", Instant::now()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        drop(writer);
        assert_eq!(read_reply(&mut reader, deadline, 5)?, b"reply");
        Ok(())
    }
}
