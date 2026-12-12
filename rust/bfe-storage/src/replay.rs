//! Bounded, independently compressed segments of tick-stamped replay records.
pub mod stream;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::mpsc::{sync_channel, Receiver, SyncSender},
    thread::{self, JoinHandle},
};

const MAGIC: &[u8; 8] = b"BFEREPL\0";
const VERSION: u32 = 1;
const SEGMENT: &[u8; 4] = b"SEGM";
const END: &[u8; 4] = b"DONE";
const LIMIT: u32 = 2 * 1024 * 1024;
const MAX_BLOCKS: u32 = 24000;
pub const INTERVAL: u32 = 300;
pub const EXTENSION: &str = "bfereplay";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Source {
    InstantAction,
    Server,
    Client,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Header {
    pub source: Source,
    pub family: String,
    pub map: String,
    pub query: String,
    pub simulation: String,
    pub protocol: u32,
    pub fingerprint: String,
    pub tick_rate: u16,
    /// The local admission or the public initialization of a snapshot receiver.
    pub setup: serde_json::Value,
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
fn number(reader: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

struct Block {
    start: u32,
    key: bool,
    data: Vec<u8>,
}
impl Block {
    fn empty() -> Self {
        Self {
            start: 0,
            key: false,
            data: Vec::with_capacity(LIMIT as usize),
        }
    }
}

enum Work {
    Write(Block),
    Finish(u32),
}

/// The battle thread only copies bytes into preallocated storage. Compression, disk writes
/// and final publication of the file belong to the writer thread.
pub struct Recorder {
    send: SyncSender<Work>,
    free: Receiver<Block>,
    block: Option<Block>,
    worker: Option<JoinHandle<io::Result<()>>>,
    latest: u32,
    failed: bool,
    pub path: PathBuf,
}

impl Recorder {
    pub fn create(dir: &Path, header: &Header) -> io::Result<Self> {
        Self::create_with_limit(dir, header, u32::MAX)
    }

    fn create_with_limit(dir: &Path, header: &Header, limit: u32) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let json = serde_json::to_vec(header)?;
        if json.len() > LIMIT as usize {
            return Err(invalid("Replay header is too large."));
        }
        let map: String = header
            .map
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(32)
            .collect();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        if json.len() + 28 > limit as usize { return Err(invalid("Recording limit is too small.")); }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if header.source == Source::Server {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let (file, path) = (0..100)
            .find_map(|suffix| {
                let path = dir.join(format!("{stamp:.3}-{map}-{suffix}.{EXTENSION}"));
                if path.exists() {
                    return None;
                }
                match options.open(path.with_extension("partial"))
                {
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
                    result => Some(result.map(|file| (file, path))),
                }
            })
            .ok_or_else(|| invalid("No free recording filename."))??;
        let (send, receive) = sync_channel(3);
        let (recycle, free) = sync_channel(3);
        for _ in 0..3 {
            recycle
                .send(Block::empty())
                .map_err(|_| invalid("Replay buffer unavailable."))?;
        }
        let destination = path.clone();
        let worker = thread::Builder::new()
            .name("replay-writer".into())
            .spawn(move || {
                let result = write_file(file, &json, receive, recycle, limit);
                let partial = destination.with_extension("partial");
                let result = result.and_then(|()| fs::hard_link(&partial, destination));
                let _ = fs::remove_file(partial);
                result
            })?;
        Ok(Self {
            send,
            free,
            block: Some(Block::empty()),
            worker: Some(worker),
            latest: 0,
            failed: false,
            path,
        })
    }

    /// Start an indexed segment. A stream key must start with a complete receiver baseline.
    pub fn segment(&mut self, tick: u32, key: bool) -> io::Result<()> {
        if self.failed {
            return Err(invalid("Recording could not keep up with the battle."));
        }
        if self
            .block
            .as_ref()
            .is_some_and(|block| !block.data.is_empty())
        {
            let next = match self.free.try_recv() {
                Ok(next) => next,
                Err(_) => {
                    self.failed = true;
                    return Err(invalid("Recording writer is behind."));
                }
            };
            let full = self.block.replace(next).unwrap();
            if self.send.try_send(Work::Write(full)).is_err() {
                self.failed = true;
                return Err(invalid("Recording writer stopped."));
            }
        }
        let block = self.block.as_mut().unwrap();
        block.start = tick;
        block.key = key;
        Ok(())
    }

    pub fn record(&mut self, tick: u32, kind: u8, bytes: &[u8]) -> io::Result<()> {
        if self.failed {
            return Err(invalid("Recording stopped."));
        }
        if tick < self.latest || bytes.len() > LIMIT as usize - 9 {
            self.failed = true;
            return Err(invalid("Invalid replay record."));
        }
        if self.block.as_ref().unwrap().data.len() + bytes.len() + 9 > LIMIT as usize {
            self.segment(tick, false)?;
        }
        let data = &mut self.block.as_mut().unwrap().data;
        data.extend_from_slice(&tick.to_le_bytes());
        data.push(kind);
        data.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        data.extend_from_slice(bytes);
        self.latest = tick;
        Ok(())
    }

    pub fn finish(mut self, tick: u32) -> io::Result<()> {
        let worker = self.worker.take().unwrap();
        if !self.failed {
            if self.latest > tick {
                let block = self.block.as_mut().unwrap();
                let mut rest = &block.data[..];
                let mut used = 0;
                while let Some((at, _, _)) = next_record(&mut rest)? {
                    if at > tick {
                        break;
                    }
                    used = block.data.len() - rest.len();
                }
                block.data.truncate(used);
            }
            if let Some(block) = self.block.take().filter(|b| !b.data.is_empty()) {
                let _ = self.send.send(Work::Write(block));
            }
            let _ = self.send.send(Work::Finish(tick));
        }
        drop(self.send);
        worker
            .join()
            .map_err(|_| invalid("Recording writer stopped."))?
    }
}

fn write_file(
    mut file: File,
    header: &[u8],
    receive: Receiver<Work>,
    recycle: SyncSender<Block>,
    limit: u32,
) -> io::Result<()> {
    file.write_all(MAGIC)?;
    file.write_all(&VERSION.to_le_bytes())?;
    file.write_all(&(header.len() as u32).to_le_bytes())?;
    file.write_all(header)?;
    let mut position = 16 + header.len() as u32;
    let mut blocks = 0u32;
    let mut compressor = flate2::Compress::new(flate2::Compression::fast(), true);
    let mut packed = Vec::with_capacity(LIMIT as usize + 16384);
    while let Ok(work) = receive.recv() {
        match work {
            Work::Write(mut block) => {
                if blocks >= MAX_BLOCKS {
                    return Err(invalid("Replay is too long."));
                }
                packed.clear();
                compressor.reset();
                let status = compressor.compress_vec(
                    &block.data,
                    &mut packed,
                    flate2::FlushCompress::Finish,
                )?;
                if status != flate2::Status::StreamEnd {
                    return Err(invalid("Replay compression exceeded its buffer."));
                }
                position = position
                    .checked_add(21 + packed.len() as u32)
                    .filter(|&p| p <= limit.saturating_sub(12))
                    .ok_or_else(|| invalid("Replay file is full."))?;
                file.write_all(SEGMENT)?;
                file.write_all(&block.start.to_le_bytes())?;
                file.write_all(&[u8::from(block.key)])?;
                file.write_all(&(block.data.len() as u32).to_le_bytes())?;
                file.write_all(&(packed.len() as u32).to_le_bytes())?;
                file.write_all(&crc32fast::hash(&block.data).to_le_bytes())?;
                file.write_all(&packed)?;
                blocks += 1;
                block.data.clear();
                let _ = recycle.try_send(block);
            }
            Work::Finish(tick) => {
                file.write_all(END)?;
                file.write_all(&blocks.to_le_bytes())?;
                file.write_all(&tick.to_le_bytes())?;
                file.sync_all()?;
                return Ok(());
            }
        }
    }
    Err(invalid("Recording was interrupted."))
}

#[derive(Clone, Copy)]
pub struct Segment {
    pub tick: u32,
    pub key: bool,
    offset: u32,
    raw: u32,
    packed: u32,
    crc: u32,
}

pub struct Tape {
    file: File,
    pub header: Header,
    pub segments: Vec<Segment>,
    pub duration: u32,
}

impl Tape {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let size = u32::try_from(file.metadata()?.len())
            .map_err(|_| invalid("Replay file is too large."))?;
        let mut magic = [0; 8];
        file.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(invalid("Unrecognized replay file."));
        }
        if number(&mut file)? != VERSION {
            return Err(invalid("Unsupported replay file version."));
        }
        let length = number(&mut file)?;
        if length > LIMIT {
            return Err(invalid("Invalid replay header length."));
        }
        let mut json = vec![0; length as usize];
        file.read_exact(&mut json)?;
        let header: Header = serde_json::from_slice(&json)?;
        if header.tick_rate != 60 || header.map.is_empty() {
            return Err(invalid("Invalid replay battle."));
        }
        let mut offset = 16 + length;
        let mut segments = Vec::new();
        loop {
            let mut tag = [0; 4];
            file.read_exact(&mut tag)?;
            if &tag == END {
                if offset.checked_add(12) != Some(size)
                    || number(&mut file)? != segments.len() as u32
                {
                    return Err(invalid("Invalid replay ending."));
                }
                let duration = number(&mut file)?;
                if segments.last().is_some_and(|s: &Segment| s.tick > duration) {
                    return Err(invalid("Invalid replay duration."));
                }
                return Ok(Self {
                    file,
                    header,
                    segments,
                    duration,
                });
            }
            if &tag != SEGMENT || segments.len() >= MAX_BLOCKS as usize {
                return Err(invalid("Invalid replay segment."));
            }
            let tick = number(&mut file)?;
            let mut key = [0];
            file.read_exact(&mut key)?;
            let (raw, packed, crc) = (number(&mut file)?, number(&mut file)?, number(&mut file)?);
            if key[0] > 1
                || raw > LIMIT
                || packed > LIMIT + 16384
                || segments.last().is_some_and(|s| s.tick > tick)
            {
                return Err(invalid("Invalid replay segment bounds."));
            }
            offset = offset
                .checked_add(21)
                .ok_or_else(|| invalid("Invalid replay offset."))?;
            segments.push(Segment {
                tick,
                key: key[0] == 1,
                raw,
                packed,
                crc,
                offset,
            });
            offset = offset
                .checked_add(packed)
                .filter(|&p| p < size)
                .ok_or_else(|| invalid("Incomplete replay segment."))?;
            file.seek(SeekFrom::Start(offset.into()))?;
        }
    }

    pub fn read_segment(&mut self, index: usize, dest: &mut Vec<u8>) -> io::Result<()> {
        let s = self
            .segments
            .get(index)
            .ok_or_else(|| invalid("No such replay segment."))?;
        self.file.seek(SeekFrom::Start(s.offset.into()))?;
        dest.clear();
        let input = (&mut self.file).take(s.packed.into());
        flate2::read::ZlibDecoder::new(input)
            .take((s.raw + 1).into())
            .read_to_end(dest)?;
        if dest.len() != s.raw as usize || crc32fast::hash(dest) != s.crc {
            return Err(invalid("Damaged replay segment."));
        }
        let end = self
            .segments
            .get(index + 1)
            .map_or(self.duration, |next| next.tick);
        let mut rest = &dest[..];
        let mut previous = s.tick;
        while let Some((tick, _, _)) = next_record(&mut rest)? {
            if tick < previous || tick > end {
                return Err(invalid("Invalid replay record tick."));
            }
            previous = tick;
        }
        Ok(())
    }
}

pub fn next_record<'a>(bytes: &mut &'a [u8]) -> io::Result<Option<(u32, u8, &'a [u8])>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let (head, rest) = bytes
        .split_at_checked(9)
        .ok_or_else(|| invalid("Incomplete replay record."))?;
    let tick = u32::from_le_bytes(head[..4].try_into().unwrap());
    let length = u32::from_le_bytes(head[5..].try_into().unwrap());
    let (payload, tail) = rest
        .split_at_checked(length as usize)
        .ok_or_else(|| invalid("Invalid replay record size."))?;
    *bytes = tail;
    Ok(Some((tick, head[4], payload)))
}

/// A sequential reader which can restart at an indexed segment.
pub struct Records {
    pub tape: Tape,
    next: usize,
    data: Vec<u8>,
    at: usize,
}
impl Records {
    pub fn new(tape: Tape) -> Self {
        Self {
            tape,
            next: 0,
            data: Vec::new(),
            at: 0,
        }
    }
    pub fn restart(&mut self, segment: usize) {
        self.next = segment;
        self.data.clear();
        self.at = 0;
    }
    fn ready(&mut self) -> io::Result<bool> {
        while self.at == self.data.len() && self.next < self.tape.segments.len() {
            self.tape.read_segment(self.next, &mut self.data)?;
            self.next += 1;
            self.at = 0;
        }
        Ok(self.at < self.data.len())
    }
    pub fn peek(&mut self) -> io::Result<Option<(u32, u8)>> {
        if !self.ready()? {
            return Ok(None);
        }
        Ok(next_record(&mut &self.data[self.at..])?.map(|(tick, kind, _)| (tick, kind)))
    }
    pub fn take(&mut self) -> io::Result<Option<(u32, u8, &[u8])>> {
        if !self.ready()? {
            return Ok(None);
        }
        let mut bytes = &self.data[self.at..];
        let rec = next_record(&mut bytes)?;
        self.at = self.data.len() - bytes.len();
        Ok(rec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> Header {
        Header {
            source: Source::InstantAction,
            family: "swbf1".into(),
            map: "yard".into(),
            query: "?map=yard".into(),
            simulation: "fixture".into(),
            protocol: 4,
            fingerprint: "fixture".into(),
            tick_rate: 60,
            setup: serde_json::Value::Null,
        }
    }

    #[test]
    fn a_full_archive_never_publishes_a_truncated_replay() {
        let dir = tempfile::tempdir().unwrap();
        let header = Header { source: Source::Server, ..header() };
        let overhead = serde_json::to_vec(&header).unwrap().len() as u32 + 28;
        assert!(Recorder::create_with_limit(dir.path(), &header, overhead - 1).is_err());
        let mut writer = Recorder::create_with_limit(dir.path(), &header, overhead).unwrap();
        writer.segment(0, true).unwrap();
        writer.record(1, 1, &[0xaa, 0xbb]).unwrap();
        assert!(writer.finish(2).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn version_length_checksum_and_final_publication_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = Recorder::create(dir.path(), &header()).unwrap();
        let path = writer.path.clone();
        assert!(!path.exists());
        writer.segment(0, true).unwrap();
        writer.record(1, 1, &[0xaa, 0xbb]).unwrap();
        writer.finish(2).unwrap();
        let mut data = fs::read(&path).unwrap();
        let mut tape = Tape::open(&path).unwrap();
        assert_eq!(tape.segments.len(), 1);
        let checksum = tape.segments[0].offset as usize - 1;
        tape.read_segment(0, &mut Vec::new()).unwrap();
        drop(tape);
        data[checksum] ^= 1;
        fs::write(&path, &data).unwrap();
        assert!(Tape::open(&path)
            .unwrap()
            .read_segment(0, &mut Vec::new())
            .is_err());
        data[8] += 1;
        fs::write(&path, &data).unwrap();
        assert!(Tape::open(&path).is_err());
        data[8] -= 1;
        data[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        fs::write(&path, &data).unwrap();
        assert!(Tape::open(&path).is_err());
    }
}
