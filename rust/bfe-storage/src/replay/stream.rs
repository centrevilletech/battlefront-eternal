//! A recording contains complete shared entity images at five-second intervals.
//! All following deltas refer to images recorded by this writer.
use super::{Header, Recorder, INTERVAL};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

pub const ENTITIES: u8 = 10;
pub const GAMEPLAY: u8 = 11;
pub const BOARD: u8 = 12;
pub const COSMETIC: u8 = 13;

/// Save only the selection that describes the battle, with the host's rules that change how
/// it played (`ff` team damage, `sp` spawn protection, `wave` spawn waves). Session identifiers
/// and transport options do not belong to a player's file.
pub fn battle_query(query: &str) -> String {
    let mut battle = String::new();
    for pair in query.trim_start_matches('?').split('&') {
        let Some((name, _)) = pair.split_once('=') else {
            continue;
        };
        if matches!(
            name,
            "map" | "mission" | "side" | "era" | "mode" | "seed" | "ai" | "ff" | "sp" | "wave"
        ) {
            battle.push(if battle.is_empty() { '?' } else { '&' });
            battle.push_str(pair);
        }
    }
    battle
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Setup {
    pub era: String,
    pub mode: String,
    pub table: Option<String>,
    pub registry: serde_json::Value,
    pub scores_only: bool,
    pub show_names: bool,
}

/// Append one complete multipart public image or delta to a recording.
pub fn write_snapshot(
    writer: &mut Recorder,
    at: u32,
    kind: u8,
    parts: &[Vec<u8>],
    key: bool,
) -> io::Result<()> {
    let header = parts
        .first()
        .and_then(|p| p.get(..20))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Missing snapshot header."))?;
    if &header[..4] != b"BNS1" || key && header[11..15] != [0; 4] {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid snapshot keyframe.",
        ));
    }
    for part in parts {
        writer.record(at, kind, part)?;
    }
    // The receiver commits a completed multipart image with this empty own part.
    let mut end = [0; 21];
    end[..4].copy_from_slice(b"BNO1");
    end[4..15].copy_from_slice(&header[4..15]);
    end[15] = 1;
    writer.record(at, kind, &end)
}

pub struct Stream {
    writer: Option<Recorder>,
    start: Option<u32>,
    key: u32,
    last: u32,
    end: u32,
}
impl Stream {
    pub fn create(dir: &Path, header: &Header) -> io::Result<Self> {
        Self::create_with_limit(dir, header, u32::MAX)
    }

    /// Apply the limit to the final compressed file including its footer.
    pub fn create_with_limit(dir: &Path, header: &Header, limit: u32) -> io::Result<Self> {
        let writer = Recorder::create_with_limit(dir, header, limit)?;
        eprintln!("Recording battle to {}", writer.path.display());
        Ok(Self {
            writer: Some(writer),
            start: None,
            key: 0,
            last: 0,
            end: 0,
        })
    }
    /// Filename only. Match identifiers and local paths stay out of replay metadata.
    pub fn filename(&self) -> Option<&str> {
        self.writer.as_ref()?.path.file_name()?.to_str()
    }
    pub fn needs_key(&self, tick: u32) -> bool {
        self.start.is_none() || tick.saturating_sub(self.key) >= INTERVAL
    }
    pub fn last(&self) -> Option<u32> {
        self.start.map(|_| self.last)
    }
    pub fn frame(&mut self, tick: u32, parts: &[Vec<u8>]) -> io::Result<()> {
        if parts.is_empty() || self.last().is_some_and(|last| tick <= last) {
            return Ok(());
        }
        let key = self.needs_key(tick);
        let at = tick - *self.start.get_or_insert(tick);
        let writer = self.writer.as_mut().unwrap();
        if key {
            writer.segment(at, true)?;
            self.key = tick;
        }
        write_snapshot(writer, at, ENTITIES, parts, key)?;
        self.last = tick;
        self.end = tick;
        Ok(())
    }
    pub fn event(&mut self, tick: u32, kind: u8, bytes: &[u8]) -> io::Result<()> {
        if let Some(start) = self.start {
            self.writer
                .as_mut()
                .unwrap()
                .record(tick.saturating_sub(start), kind, bytes)?;
            self.end = self.end.max(tick);
        }
        Ok(())
    }
    pub fn combat(
        &mut self,
        at: u32,
        id: u32,
        generation: u32,
        tick: u32,
        schema: u16,
        payload: &[u8],
    ) -> io::Result<()> {
        let mut bytes = [0; 2048];
        if payload.len() > bytes.len() - 14 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Oversize combat event.",
            ));
        }
        bytes[..4].copy_from_slice(&id.to_le_bytes());
        bytes[4..8].copy_from_slice(&generation.to_le_bytes());
        bytes[8..12].copy_from_slice(&tick.to_le_bytes());
        bytes[12..14].copy_from_slice(&schema.to_le_bytes());
        bytes[14..14 + payload.len()].copy_from_slice(payload);
        self.event(at, GAMEPLAY, &bytes[..14 + payload.len()])
    }
    pub fn scores(&mut self, tick: u32, board: &[u8]) -> io::Result<()> {
        let key = self.needs_key(tick);
        let at = tick.saturating_sub(*self.start.get_or_insert(tick));
        let writer = self.writer.as_mut().unwrap();
        if key {
            writer.segment(at, true)?;
            self.key = tick;
        }
        writer.record(at, BOARD, board)?;
        self.last = tick;
        self.end = tick;
        Ok(())
    }
    pub fn abort(&mut self) {
        self.writer.take();
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        if let (Some(start), Some(writer)) = (self.start, self.writer.take()) {
            if let Err(error) = writer.finish(self.end - start) {
                eprintln!("Replay save failed: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::battle_query;

    // A recording keeps the battle and the host's rules it was played with; the session's own
    // keys stay out.
    #[test]
    fn the_battle_and_its_rules_are_kept() {
        assert_eq!(
            battle_query("?map=swbf2/tat2&mode=con&era=gcw&ai=3&ff=0&sp=5&wave=0&match=abc&relay=1&seed=7"),
            "?map=swbf2/tat2&mode=con&era=gcw&ai=3&ff=0&sp=5&wave=0&seed=7"
        );
        assert_eq!(battle_query("?map=nab2&side=rep&ai=off&seed=1&match=x"), "?map=nab2&side=rep&ai=off&seed=1");
    }
}
