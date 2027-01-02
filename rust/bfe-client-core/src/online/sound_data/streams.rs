//! Ordered stream indices and optional, line-by-line voice replacements for both games.
use crate::online::stream_assets::{Segment, Variant};
use audio_control::layout::segment;
use bfe_content::{enhanced::is_enhanced_stream, Value};
use bfe_content_native::textures::Library;
use bfe_family::GameFamily;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

fn json_nonneg_usize(v: Option<&Value>) -> Option<usize> {
    let n = v.and_then(Value::as_f64)?;
    if n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= usize::MAX as f64 {
        Some(n as usize)
    } else {
        None
    }
}

fn json_nonneg_int_f64(v: Option<&Value>) -> Option<f64> {
    let n = v.and_then(Value::as_f64)?;
    if n.is_finite() && n >= 0.0 && n.fract() == 0.0 {
        Some(n)
    } else {
        None
    }
}

pub(crate) struct ParsedStream {
    pub(crate) bin_name: String,
    format: Option<usize>,
    pub(crate) channels: usize,
    pub(crate) substreams: usize,
    interleave: usize,
    pub(crate) segments: Vec<ParsedStreamSegment>,
}

pub(crate) struct ParsedStreamSegment {
    pub(crate) key: String,
    offset_f: f64,
    size: usize,
    pub(crate) frames: f64,
    pub(crate) rate: f64,
}

pub(crate) fn parse_stream_manifest(raw: &[u8], fallback_name: &str, family: GameFamily) -> Result<ParsedStream, String> {
    let ordered = bfe_content::json::parse_bytes(raw).map_err(|e| e.to_string())?;
    let channels = json_nonneg_usize(ordered.get("channels")).unwrap_or(1);
    let substreams = json_nonneg_usize(ordered.get("substreams")).unwrap_or(1);
    let interleave = json_nonneg_usize(ordered.get("substreamInterleave")).unwrap_or(0);
    if channels == 0 || substreams == 0 || channels.saturating_mul(substreams) > 12
        || (substreams > 1 && (interleave == 0 || interleave.saturating_mul(substreams) > 256 << 20))
    {
        return Err("invalid stream channel layout".into());
    }
    let bin_name = ordered
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(fallback_name)
        .to_string();
    let mut segments = Vec::new();
    for (seg_key, entry) in ordered
        .get("segments")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|o| o.entries())
    {
        let offset_f = json_nonneg_int_f64(entry.at(0)).ok_or("invalid stream offset")?;
        let size = json_nonneg_usize(entry.at(1)).ok_or("invalid stream length")?;
        let frames = entry.at(2).and_then(Value::as_f64).unwrap_or(0.0);
        let rate = entry.at(3).and_then(Value::as_f64).ok_or("invalid stream rate")?;
        // Keep all authored 2004 slots. Some 2005 streams contain empty placeholders.
        if family == GameFamily::Swbf2 && (size == 0 || !frames.is_finite() || frames <= 0.0) {
            continue;
        }
        if !(8000. ..=192000.).contains(&rate) || size > 256 << 20 {
            return Err("stream segment exceeds bounds".into());
        }
        segments.push(ParsedStreamSegment {
            key: seg_key.to_string(),
            offset_f,
            size,
            frames,
            rate,
        });
    }
    let format = json_nonneg_usize(ordered.get("format"));
    Ok(ParsedStream { bin_name, format, channels, substreams, interleave, segments })
}

/// A direct mod preparation owns its sound. In a composed overlay each
/// library voice index lists only the lines the selected stream kept.
pub(crate) struct VoicePack {
    family: GameFamily,
    folder: String,
    streams: HashSet<String>,
}

pub(crate) struct VoiceStream {
    file: PathBuf,
    lines: HashMap<String, ParsedStreamSegment>,
}

pub(crate) fn is_voice_stream(name: &str) -> bool {
    name.ends_with("_vo") || name.contains("_vo_")
}

impl VoicePack {
    pub(crate) fn open(library: &Library, language: &str, family: GameFamily) -> Option<Self> {
        let supported = match family {
            GameFamily::Swbf1 => matches!(language, "en" | "de" | "fr" | "es" | "it"),
            GameFamily::Swbf2 => matches!(language, "de" | "fr"),
        };
        if !supported || library.root().join(".prepare-mod.json").exists() {
            return None;
        }
        let folder = format!("audio/voices/{language}");
        let ready = library.path(&format!("{folder}/ready.json")).ok()?;
        let raw = bfe_content::files::read_file(&ready, 64 * 1024).ok()?;
        let manifest: serde_json::Value = serde_json::from_slice(&raw).ok()?;
        if manifest["version"].as_u64()? != 1 {
            return None;
        }
        let streams = manifest["streams"].as_array()?.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
        Some(Self { family, folder, streams })
    }

    pub(crate) fn stream(&self, library: &Library, name: &str, original: &ParsedStream) -> Option<VoiceStream> {
        let eligible = match self.family {
            GameFamily::Swbf1 => matches!(name, "cw_vo" | "cw_tac_vo" | "gcw_vo" | "gcw_tac_vo"),
            GameFamily::Swbf2 => is_voice_stream(name),
        };
        if !eligible || !self.streams.contains(name)
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || original.channels != 1 || original.substreams != 1
        {
            return None;
        }
        let base = format!("{}/{name}", self.folder);
        let index = library.path(&format!("{base}.json")).ok()?;
        let raw = bfe_content::files::read_file(&index, 16 << 20).ok()?;
        let parsed = parse_stream_manifest(&raw, name, self.family).ok()?;
        if parsed.bin_name != name || parsed.format != Some(5) || parsed.channels != 1 || parsed.substreams != 1 {
            return None;
        }
        let file = library.path(&format!("{base}.bin")).ok()?;
        let (_, bytes) = bfe_content::files::open_regular(&file, u32::MAX).ok()?;
        let lines = parsed.segments.into_iter().filter(|seg| {
            // A mono Xbox ADPCM block holds 64 frames in 36 bytes.
            seg.size > 0 && seg.frames > 0. && seg.size.is_multiple_of(36) && seg.frames <= (seg.size / 36 * 64) as f64
                // Offsets and lengths are nonnegative integers. Every in-file
                // byte position fits in a u32 and is exact in the parsed f64.
                && seg.offset_f + seg.size as f64 <= f64::from(bytes)
        }).map(|seg| (seg.key.clone(), seg)).collect();
        Some(VoiceStream { file, lines })
    }
}

/// Keep the mission's stream and segment order. Translations can omit lines,
/// reorder them, and have different lengths and rates. Enhanced versions are
/// of the original recordings, so use one only for an untranslated line.
pub(crate) fn segment_source<'a>(
    voice: Option<&'a VoiceStream>,
    original: &'a Path,
    segment: &'a ParsedStreamSegment,
    enhanced: Option<&'a serde_json::Value>,
) -> (&'a Path, &'a ParsedStreamSegment, Option<&'a serde_json::Value>) {
    if let Some(voice) = voice {
        if let Some(line) = voice.lines.get(&segment.key) {
            return (&voice.file, line, None);
        }
    }
    (original, segment, enhanced.and_then(|s| s.get(segment.key.as_str())))
}

impl ParsedStream {
    pub(crate) fn asset(&self, file: &Path, line: &ParsedStreamSegment) -> Segment {
        let length = if self.substreams > 1 {
            let chunk = self.interleave * self.substreams;
            line.size.div_ceil(chunk) * chunk
        } else {
            line.size
        };
        Segment {
            file: file.to_owned(),
            offset: line.offset_f as _,
            length,
            rate: line.rate,
            channels: self.channels,
            substreams: self.substreams,
            interleave: self.interleave,
        }
    }
}

/// The Enhanced stream `file` as the manifest of `level` names it: the level's own, as a library
/// made before has one linked for each level, else the one the levels share. The level's when
/// neither is there, and the original recording then plays. None for a name that leads elsewhere.
fn enhanced_file(library: &Library, level: &str, file: &str) -> Option<PathBuf> {
    if !is_enhanced_stream(file) {
        return None;
    }
    // None where a link leads out of the library.
    let own = library.path(&format!("audio/enhanced/{level}/{file}")).ok();
    if own.as_ref().is_some_and(|path| path.is_file()) {
        return own;
    }
    library.path(&format!("audio/enhanced/{file}")).ok().filter(|path| path.is_file()).or(own)
}

/// The enhanced files belong to the original recording. Call only with the
/// entry returned by segment_source, which omits them for a translated line.
pub(crate) fn append_variants(
    library: &Library,
    level: &str,
    entry: Option<&serde_json::Value>,
    variants: &mut Vec<Variant>,
    row: &mut [f64; segment::STRIDE],
) {
    let Some(entry) = entry.filter(|e| !e["fallback"].as_bool().unwrap_or(true)) else { return };
    let gain_db = entry["playback_db"].as_f64().unwrap_or(0.);
    let mut first = -1.;
    for (layout, file) in entry["files"].as_object().into_iter().flatten() {
        let Some(file) = file.as_str() else { continue };
        let Some(path) = enhanced_file(library, level, file) else { continue };
        let at = variants.len() as f64;
        variants.push(Variant::new(path, gain_db, layout, entry["kind"].as_str()));
        if first < 0. {
            first = at;
        }
        match layout.as_str() {
            "stereo" => row[segment::STEREO] = at,
            "5.1" => row[segment::SURROUND6] = at,
            "7.1" => row[segment::SURROUND8] = at,
            _ => {}
        }
    }
    crate::online::stream_assets::add_upmixed_layouts(variants, row,
        [segment::STEREO, segment::SURROUND6, segment::SURROUND8], entry["kind"].as_str());
    row[segment::FIRST] = first;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_stream_manifest_single_pass_preserves_order_and_validates() {
        let raw = br#"{
            "name": "synth_stream",
            "channels": 2,
            "substreams": 1,
            "substreamInterleave": 0,
            "segments": {
                "seg_b": [1024, 4096, 2048, 22050],
                "seg_empty": [5120, 0, 0, 22050],
                "seg_a": [5120, 8192, 4096, 44100]
            }
        }"#;
        let parsed = parse_stream_manifest(raw, "fallback", GameFamily::Swbf2).unwrap();
        assert_eq!(parsed.bin_name, "synth_stream");
        assert_eq!(parsed.channels, 2);
        assert_eq!(parsed.segments.len(), 2);
        assert_eq!(parsed.segments[0].key, "seg_b");
        assert_eq!(parsed.segments[0].offset_f, 1024.0);
        assert_eq!(parsed.segments[0].size, 4096);
        assert_eq!(parsed.segments[1].key, "seg_a");
        assert_eq!(parsed.segments[1].rate, 44100.0);
        let classic = parse_stream_manifest(raw, "fallback", GameFamily::Swbf1).unwrap();
        assert_eq!(classic.segments.len(), 3);
        assert_eq!(classic.segments[1].key, "seg_empty");

        let bad_rate = br#"{"segments":{"x":[0,16,8,1000]}}"#;
        assert!(parse_stream_manifest(bad_rate, "bad", GameFamily::Swbf2).is_err());
        let bad_offset = br#"{"segments":{"x":[-1,16,8,22050]}}"#;
        assert!(parse_stream_manifest(bad_offset, "bad", GameFamily::Swbf2).is_err());
    }

    #[test]
    fn voice_language_uses_only_completed_stock_streams_and_matches_lines_by_id() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("bfe-voice-language-{}", std::process::id()));
        let folder = root.join("audio/voices/de");
        fs::create_dir_all(&folder).unwrap();
        let library = Library::new(&root, false, 1, 0).unwrap();
        let name = "synth_vo_slow";
        let original = parse_stream_manifest(
            br#"{"segments":{"one":[0,36,64,22050],"two":[36,36,64,22050],"three":[72,36,64,22050]}}"#, name, GameFamily::Swbf2,
        ).unwrap();
        let original_file = root.join("audio/streams/synth_vo_slow.bin");
        let enhanced = serde_json::json!({"one":"first","two":"second","three":"third"});
        let index = folder.join("synth_vo_slow.json");
        let bin = folder.join("synth_vo_slow.bin");
        fs::write(&index, br#"{"format":5,"segments":{"three":[0,36,64,8000],"one":[36,72,128,16000],"past":[4294967295,36,64,8000]}}"#).unwrap();
        assert!(VoicePack::open(&library, "de", GameFamily::Swbf2).is_none());
        fs::write(folder.join("ready.json"), br#"{"version":1,"streams":["synth_vo_slow","music"]}"#).unwrap();
        assert!(VoicePack::open(&library, "", GameFamily::Swbf2).is_none());
        assert!(VoicePack::open(&library, "../de", GameFamily::Swbf2).is_none());
        let pack = VoicePack::open(&library, "de", GameFamily::Swbf2).unwrap();
        assert!(pack.stream(&library, name, &original).is_none(), "missing binary");
        fs::write(&bin, [0_u8; 108]).unwrap();
        assert!(pack.stream(&library, "music", &original).is_none());
        assert!(pack.stream(&library, "other_vo", &original).is_none());
        let voice = pack.stream(&library, name, &original).unwrap();
        assert!(!voice.lines.contains_key("past"));
        let source = |i: usize| segment_source(Some(&voice), &original_file, &original.segments[i], Some(&enhanced));
        let (path, first, variant) = source(0);
        assert!(path.ends_with("audio/voices/de/synth_vo_slow.bin"));
        assert_eq!((first.offset_f, first.size, first.frames, first.rate), (36.0, 72, 128.0, 16000.0));
        assert!(variant.is_none());
        let (path, second, variant) = source(1);
        assert_eq!(path, original_file.as_path());
        assert_eq!((second.key.as_str(), second.rate), ("two", 22050.0));
        assert_eq!(variant.and_then(serde_json::Value::as_str), Some("second"));
        assert_eq!(source(2).1.offset_f, 0.0);

        fs::write(&bin, [0_u8; 36]).unwrap();
        let truncated = pack.stream(&library, name, &original).unwrap();
        assert!(!truncated.lines.contains_key("one"));
        assert!(truncated.lines.contains_key("three"));
        fs::write(&index, b"{").unwrap();
        assert!(pack.stream(&library, name, &original).is_none());
        fs::write(root.join(".prepare-mod.json"), b"{}").unwrap();
        assert!(VoicePack::open(&library, "de", GameFamily::Swbf2).is_none());
        let overlay = root.join(".overlay/test/swbf2/.content");
        fs::create_dir_all(overlay.join("audio/voices/de")).unwrap();
        fs::copy(folder.join("ready.json"), overlay.join("audio/voices/de/ready.json")).unwrap();
        let library = Library::new(overlay, false, 1, 0).unwrap();
        let pack = VoicePack::open(&library, "de", GameFamily::Swbf2).unwrap();
        assert!(pack.stream(&library, name, &original).is_none(), "the overlay omitted the replaced stream's translation");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_enhanced_stream_is_the_levels_own_then_the_shared_one_and_never_outside_the_library() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("library")).unwrap();
        let library = Library::new(tmp.path().join("library"), false, 1, 0).unwrap();
        let put = |rel: &str| {
            let path = library.root().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, rel).unwrap();
            path
        };
        let played = |file: &str| {
            let entry = serde_json::json!({"fallback": false, "files": {"mono": file}});
            let (mut variants, mut row) = (Vec::new(), [-1.; segment::STRIDE]);
            append_variants(&library, "era", Some(&entry), &mut variants, &mut row);
            assert_eq!(row[segment::FIRST], if variants.is_empty() { -1. } else { 0. });
            variants.first().map(|variant| variant.file.clone())
        };
        let shared = put("audio/enhanced/streams/vo/1.opus");
        assert_eq!(played("streams/vo/1.opus"), Some(shared));
        let own = put("audio/enhanced/era/streams/vo/1.opus");
        assert_eq!(played("streams/vo/1.opus"), Some(own));
        // Missing in both: named in the level's folder, and the original recording plays.
        assert_eq!(played("streams/vo/2.opus"), Some(library.root().join("audio/enhanced/era/streams/vo/2.opus")));
        put("audio/enhanced/other/1.opus");
        fs::write(tmp.path().join("outside.opus"), "x").unwrap();
        put("audio/enhanced/era/bare.opus");
        for bad in ["../other/1.opus", "streams/../../other/1.opus", "streams/vo/../../../../../outside.opus", "streams\\vo\\1.opus", "c:/1.opus",
                    "bare.opus", "streams/bare.opus", "manifest.json", "streams/vo/1.opus\0", "streams/vo\0/1.opus", "streams/vo/1.opus?x"] {
            assert_eq!(played(bad), None, "{bad:?}");
        }
        // Folders that are links out of the library: a level's streams, then the shared ones too.
        let link = |rel: &str| {
            let (target, link) = (tmp.path().join("elsewhere"), library.root().join(rel));
            fs::create_dir_all(target.join("vo")).unwrap();
            fs::write(target.join("vo/9.opus"), "x").unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, link).unwrap();
            #[cfg(windows)]
            assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"])
                .arg(link.to_str().unwrap().trim_start_matches(r"\\?\").replace('/', "\\")).arg(target).output().unwrap().status.success());
        };
        fs::remove_dir_all(library.root().join("audio/enhanced/era/streams")).unwrap();
        link("audio/enhanced/era/streams");
        assert!(library.root().join("audio/enhanced/era/streams/vo/9.opus").is_file());
        let shared = put("audio/enhanced/streams/vo/9.opus");
        assert_eq!(played("streams/vo/9.opus"), Some(shared));
        fs::remove_dir_all(library.root().join("audio/enhanced/streams")).unwrap();
        link("audio/enhanced/streams");
        assert_eq!(played("streams/vo/9.opus"), None);
    }

    #[test]
    #[ignore = "requires a prepared 2005 English library with German and French voice packs"]
    fn prepared_voice_languages_keep_missing_lines() {
        let root = PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED names the prepared 2005 .content folder"));
        let library = Library::new(root, false, 1, 0).unwrap();
        let name = "rep_unit_vo_slow";
        let original = parse_stream_manifest(&library.read(&format!("audio/streams/{name}.json")).unwrap(), name, GameFamily::Swbf2).unwrap();
        let file = library.path(&format!("audio/streams/{}.bin", original.bin_name)).unwrap();
        assert!(file.is_file());
        for language in ["de", "fr"] {
            let pack = VoicePack::open(&library, language, GameFamily::Swbf2).unwrap();
            let voice = pack.stream(&library, name, &original).unwrap();
            let mut translated = 0;
            let mut fallback = 0;
            for line in &original.segments {
                let (selected, source, _) = segment_source(Some(&voice), &file, line, None);
                assert_eq!(source.key, line.key);
                if selected == file.as_path() {
                    assert!(std::ptr::eq(source, line));
                    fallback += 1;
                } else {
                    assert!(selected.ends_with(format!("audio/voices/{language}/{name}.bin")));
                    translated += 1;
                }
            }
            println!("{language} {name} translated={translated} original={fallback}");
            assert!(translated > fallback && fallback > 0);
        }
    }

    #[test]
    fn voice_language_2004_maps_era_lines_without_substituting_other_art() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let library = Library::new(tmp.path(), false, 1, 0).unwrap();
        let family = GameFamily::Swbf1;
        let original = parse_stream_manifest(
            br#"{"segments":{"command":[0,36,64,22050],"missing":[36,36,64,22050]}}"#, "cw_vo", family,
        ).unwrap();
        let file = tmp.path().join("audio/streams/cw_vo.bin");
        let enhanced = serde_json::json!({
            "command":{"fallback":false,"files":{"mono":"streams/cw_vo/original.opus"}},
            "missing":{"fallback":false,"files":{"mono":"streams/cw_vo/missing.opus"}}
        });
        for language in ["en", "de", "fr", "it", "es"] {
            let folder = library.root().join("audio/voices").join(language);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("ready.json"), br#"{"version":1,"streams":["cw_vo","mod_vo"]}"#).unwrap();
            for name in ["cw_vo", "mod_vo"] {
                fs::write(folder.join(format!("{name}.json")),
                    br#"{"format":5,"segments":{"missing":[0,0,0,22050],"command":[36,72,115,16000]}}"#).unwrap();
                fs::write(folder.join(format!("{name}.bin")), [0_u8; 108]).unwrap();
            }
            let pack = VoicePack::open(&library, language, family).unwrap();
            assert!(pack.stream(&library, "mod_vo", &original).is_none());
            let voice = pack.stream(&library, "cw_vo", &original).unwrap();
            let mut variants = Vec::new();
            for (i, line) in original.segments.iter().enumerate() {
                let (path, source, entry) = segment_source(Some(&voice), &file, line, Some(&enhanced));
                let asset = original.asset(path, source);
                let mut row = [-1.; segment::STRIDE];
                append_variants(&library, "era", entry, &mut variants, &mut row);
                if i == 0 {
                    assert_eq!(asset.file, folder.join("cw_vo.bin"));
                    assert_eq!((asset.offset, asset.length, asset.rate, source.frames), (36, 72, 16000., 115.));
                    assert_eq!(row[segment::FIRST], -1.);
                    assert!(variants.is_empty());
                } else {
                    assert_eq!(asset.file, file);
                    assert_eq!(row[segment::FIRST], 0.);
                    assert!(variants[0].file.ends_with("audio/enhanced/era/streams/cw_vo/missing.opus"));
                }
            }
        }
        assert!(VoicePack::open(&library, "", family).is_none());
        assert!(VoicePack::open(&library, "es", GameFamily::Swbf2).is_none());
        fs::write(tmp.path().join(".prepare-mod.json"), b"{}").unwrap();
        assert!(VoicePack::open(&library, "fr", family).is_none());
    }

    #[test]
    #[ignore = "requires prepared 2004 audio in BFE_SWBF1_PREPARED"]
    fn prepared_2004_voice_streams() {
        use crate::online::stream_assets::Assets;
        use audio_control::streams::Request;
        use std::{fs, time::{Duration, Instant}};
        let root = PathBuf::from(std::env::var_os("BFE_SWBF1_PREPARED").expect("BFE_SWBF1_PREPARED"));
        let stock = Library::new(root, false, 1, 0).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let local = Library::new(tmp.path(), false, 1, 0).unwrap();
        let folder = local.root().join("audio/voices/fr");
        fs::create_dir_all(&folder).unwrap();
        let names = ["cw_vo", "cw_tac_vo", "gcw_vo", "gcw_tac_vo"];
        let ready = serde_json::json!({"version":1,"streams":names});
        fs::write(folder.join("ready.json"), ready.to_string()).unwrap();
        let family = GameFamily::Swbf1;
        let pack = VoicePack::open(&local, "fr", family).unwrap();
        for name in names {
            let raw = stock.read(&format!("audio/streams/{name}.json")).unwrap();
            let original = parse_stream_manifest(&raw, name, family).unwrap();
            let file = stock.path(&format!("audio/streams/{}.bin", original.bin_name)).unwrap();
            // Simulate a partial translation in scratch space. Never modify the installed library.
            let mut index: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            let first = &original.segments[0].key;
            index["segments"].as_object_mut().unwrap().remove(first).unwrap();
            fs::write(folder.join(format!("{name}.json")), index.to_string()).unwrap();
            fs::copy(&file, folder.join(format!("{name}.bin"))).unwrap();
            let voice = pack.stream(&local, name, &original).unwrap();
            let mut assets = Vec::new();
            for line in &original.segments {
                let (path, source, _) = segment_source(Some(&voice), &file, line, None);
                assert_eq!(source.key, line.key);
                assert_eq!(path == file, line.key == *first, "{name}: {}", line.key);
                assets.push(original.asset(path, source));
            }
            let worker = Assets::new(assets, vec![]);
            let mut audible = 0;
            for (segment, line) in original.segments.iter().enumerate() {
                assert!(worker.request(Request {
                    voice: 0, generation: 1, segment, part: 0, sample: 0, operation: 0, variant: usize::MAX,
                }));
                let start = Instant::now();
                let pcm = loop {
                    if let Some(response) = worker.receive() {
                        break response.pcm.unwrap();
                    }
                    assert!(start.elapsed() < Duration::from_secs(10), "{name} stream worker timeout");
                    std::thread::yield_now();
                };
                assert_eq!((pcm.channels, pcm.rate), (1, line.rate));
                assert!(pcm.frames as f64 >= line.frames);
                if pcm.sample.data.iter().any(|&v| v != 0.) {
                    audible += 1;
                }
            }
            println!("{name} stand-in={} original=1 non-silent starts={audible}", voice.lines.len());
            assert!(audible > 0);
        }
    }
}
