use super::*;
use bfe_shell::{
    loading2::{prepared::PreparedBackdrop, MapLoadPhase, MapLoadSequence, TICKS_PER_SECOND},
    render::{
        bitmap_tip_lines, draw_loading2, BackdropDraw, BackdropTextPlacement, BackdropTextures,
    },
};
use std::io::Read;

/// Resolve the actual prepared script, including renamed add-on worlds.
/// A missing or mismatched record leaves loading on the ordinary map art.
fn loading_script(lib: &Library, map: &str, era: &str, mode: &str) -> Option<String> {
    let path = lib.path(&format!("maps/{map}/scripts/{era}-{mode}.json")).ok()?;
    let bytes = bfe_content::files::read_file(&path, 4 << 20).ok()?;
    let record: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if record["version"] != 1 || record["family"] != "swbf2" || record["map"] != map
        || record["era"] != era || record["mode"] != mode
    {
        return None;
    }
    Some(record["entry"].as_str()?.to_ascii_lowercase())
}

#[test]
fn loading_uses_the_prepared_entry_not_a_script_guessed_from_the_map() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("maps/bay2/scripts");
    std::fs::create_dir_all(&dir).unwrap();
    let lib = Library::new(root.path(), false, 2048, 0).unwrap();
    let manifest = serde_json::json!({
        "version":1,"family":"swbf2","map":"bay2","era":"gcw","mode":"c","entry":"CoastG_C"
    });
    std::fs::write(dir.join("gcw-c.json"), manifest.to_string()).unwrap();
    std::fs::write(dir.join("cw-c.json"), manifest.to_string()).unwrap();
    assert_eq!(loading_script(&lib, "bay2", "gcw", "c").as_deref(), Some("coastg_c"));
    assert_eq!(loading_script(&lib, "bay2", "cw", "c"), None);
    assert_eq!(loading_script(&lib, "bay2", "gcw", "con"), None);
}

enum OnlineBackdrop<'a> {
    Keep,
    Base,
    Selected { root: &'a Path, keep_clock: bool },
}

/// An announcement can repeat during a rotation. The selected folder,
/// however, can replace even a stock map's picture, tips and title.
fn online_picture<'a>(current: Option<&PreparedBackdrop>, root: Option<&'a Path>) -> OnlineBackdrop<'a> {
    match root {
        Some(root) => OnlineBackdrop::Selected { root, keep_clock: current.is_some() },
        None if current.is_some() => OnlineBackdrop::Keep,
        None => OnlineBackdrop::Base,
    }
}

#[test]
fn admission_replaces_a_stock_maps_picture_without_restarting_its_clock() {
    let base = tempfile::tempdir().unwrap();
    let selected = tempfile::tempdir().unwrap();
    for (dir, picture) in [(base.path(), "load/base.png"), (selected.path(), "load/replacement.png")] {
        let book = serde_json::json!({
            "language":"english", "languages":{"english":{"titles":{}, "tips":{}}},
            "maps":{"bay":{"pictures":[picture], "tipsPrefix":"notes", "durationTicks":190}},
            "display":{"progressBar":{"numLeds":4, "ledWidth":11, "ledHeight":8, "ledSpacing":1,
                "ledMinIntensity":[0.25]}, "tipsBox":{}, "tipTicks":70, "loadingTextBlinkRate":0, "maxTipLines":1}
        });
        std::fs::create_dir_all(dir.join("common/shell")).unwrap();
        std::fs::write(dir.join("common/shell/load2.json"), book.to_string()).unwrap();
    }
    let read = |root: &Path| {
        let file = std::fs::File::open(root.join("common/shell/load2.json")).unwrap();
        PreparedBackdrop::read_online(file, "bay", None, "Bay").unwrap()
    };
    assert!(matches!(online_picture(None, None), OnlineBackdrop::Base));
    assert!(matches!(
        online_picture(None, Some(selected.path())),
        OnlineBackdrop::Selected { keep_clock: false, .. }
    ));
    let first = read(base.path());
    assert_eq!(first.pictures, ["load/base.png"]);
    assert!(matches!(online_picture(Some(&first), None), OnlineBackdrop::Keep));
    let OnlineBackdrop::Selected { root, keep_clock } = online_picture(Some(&first), Some(selected.path())) else {
        panic!("admission must replace the base picture");
    };
    assert!(keep_clock);
    assert_eq!(read(root).pictures, ["load/replacement.png"]);
}

pub(super) struct MapLoad {
    data: PreparedBackdrop,
    sequence: MapLoadSequence,
    ticks: u32,
    /// The map's name and the loading word as the look writes them.
    title: String,
    label: String,
    word: Vec<u16>,
    lines: Vec<Vec<Vec<u16>>>,
    handles: Vec<LoadingTexture>,
    textures: BackdropTextures,
    overlay: Option<(BackdropTextPlacement, Option<usize>)>,
}

/// Instant Action keeps this root for both the loading art and admission.
pub(super) struct Pending {
    family: GameFamily,
    map: String,
    era: String,
    mode: String,
    result: mpsc::Receiver<bfe_content::mods::HeldRoot>,
}

impl ShellHost {
    pub(super) fn release_map_load(&mut self) {
        if let Some(load) = self.map_load.take() {
            self.retire_pictures(load.handles);
        }
    }

    pub(crate) fn prepare_instant_loading(
        &mut self,
        planned: bfe_shell::launch::PlannedBattle<'_>,
        audio: &SharedAudioRouter,
    ) -> Result<(), String> {
        let family = planned.family;
        let map = planned.map;
        let root = self.content_dir.clone().ok_or("missing prepared content directory")?;
        let id = map.to_owned();
        let (era, mode) = (planned.era.map(str::to_owned), planned.mode.to_owned());
        let reader = Arc::clone(&self.mod_maps.reader);
        let (tx, result) = mpsc::channel();
        thread::Builder::new().name("bfe-loading-root".into()).spawn(move || {
            let start = Instant::now();
            let played = crate::app::instant::battle_root(&root, bfe_shell::launch::PlannedBattle {
                family, map: &id, era: era.as_deref(), mode: &mode,
            });
            eprintln!("battle loading: {family:?} map files ready in {:.0} ms", start.elapsed().as_secs_f64() * 1000.);
            drop(reader);
            let _ = tx.send(played);
        }).map_err(|e| e.to_string())?;
        self.pending_load = Some(Pending {
            family,
            map: map.into(),
            era: planned.era.unwrap_or("cw").into(),
            mode: planned.mode.into(),
            result,
        });
        self.release_map_load();
        self.clear_planet_pictures();
        self.loading_timeline = LoadingTimeline::new(
            self.app.data.load.track, self.app.data.load.zoom, self.app.data.load.hold, Vec::new(),
        );
        self.suspend_movies();
        self.loading_time = 0.;
        self.loading_map = Some(map.into());
        self.loading_rules.clear();
        self.loading_planet.clear();
        self.loading_overlay = None;
        audio.set_live(None);
        Ok(())
    }

    /// Start with the base game while the server's selection is still unknown.
    pub(crate) fn prepare_family_loading(
        &mut self, family: GameFamily, map: &str, audio: &SharedAudioRouter,
    ) -> Result<(), String> {
        let dir = self.content_dir.as_deref().ok_or("missing prepared content directory")?;
        let root = crate::app::instant::content_root(dir, family).into_owned();
        self.loading_rules.clear();
        self.start_backdrop(&root, map, None, audio, false)
    }

    pub(crate) fn poll_loading(&mut self, audio: &SharedAudioRouter) -> Result<Option<bfe_content::mods::HeldRoot>, String> {
        let Some(pending) = &self.pending_load else { return Ok(None) };
        let played = match pending.result.try_recv() {
            Ok(root) => root,
            Err(mpsc::TryRecvError::Empty) => return Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => return Err("loading map files stopped".into()),
        };
        let Pending { family, map, era, mode, .. } = self.pending_load.take().unwrap();
        if family == GameFamily::Swbf1 {
            self.start_planet_loading(&map, Some(&played.root), None, audio);
        } else {
            self.start_backdrop(&played.root, &map, Some((&era, &mode)), audio, false)?;
        }
        Ok(Some(played))
    }

    fn start_backdrop(
        &mut self, root: &Path, map: &str, selection: Option<(&str, &str)>, audio: &SharedAudioRouter,
        keep_clock: bool,
    ) -> Result<(), String> {
        let family = GameFamily::Swbf2;
        let lib = Library::new(root, false, 2048, 0)?;
        let path = lib.path("common/shell/load2.json")?;
        let input = std::fs::File::open(path).map_err(|e| format!("2005 loading manifest: {e}"))?;
        let language = bfe_render::hud_model2::catalog::message_locale();
        let data = if let Some((era, mode)) = selection {
            let script = loading_script(&lib, map, era, mode);
            PreparedBackdrop::read_mission(input, map, script.as_deref(), language.as_deref())
        } else {
            let title = self.app.data.maps.iter().find(|m| m.family == family && m.id == map)
                .map_or("", |m| if m.mod_id.is_some() { m.name.as_str() } else { crate::app::text_language::caption(&m.name) });
            PreparedBackdrop::read_online(input, map, language.as_deref(), title)
        }.map_err(|error| format!("2005 loading manifest: {error}"))?;
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos();
        let sequence = MapLoadSequence::new(
            data.duration,
            data.tip_ticks,
            data.pictures.len(),
            data.tips.len(),
            seed,
        )?;
        let MapLoadPhase::Showing(frame) = sequence.phase(false, 0.) else {
            return Err("empty loading sequence".into());
        };
        let lines = data
            .tips
            .iter()
            .map(|tip| bitmap_tip_lines(&tip.text, &tip.line_ends).ok_or("invalid loading tip"))
            .collect::<Result<Vec<_>, _>>()?;
        let mut handles = Vec::with_capacity(3);
        let textures = BackdropTextures::load(
            self.textures.solid,
            frame.picture.map(|i| data.pictures[i].as_str()),
            data.fallback.as_deref(),
            data.panel.as_deref(),
            data.led.as_deref(),
            |name| {
                let path = lib.path(&format!("common/shell/{name}")).ok()?;
                let file = std::fs::File::open(path).ok()?;
                if file.metadata().ok()?.len() > 20 << 20 {
                    return None;
                }
                let mut bytes = Vec::new();
                file.take((20 << 20) + 1).read_to_end(&mut bytes).ok()?;
                if bytes.len() > 20 << 20 {
                    return None;
                }
                let img = bfe_render::texture_image::decode_png(&bytes, 2048).ok()?;
                let (handle, tex) = Self::loading_picture(
                    &mut self.core, &mut self.native_images, [img.width, img.height], &img.rgba,
                ).ok()?;
                handles.push(tex);
                Some((handle, img.width, img.height))
            },
        );
        self.release_map_load();
        self.suspend_movies();
        self.prepare_loading_art();
        let skin = self.loading_art.skin(&self.app.settings.menu_theme, 0);
        let (title, label) = (skin.cased(&data.title), skin.cased(&data.label));
        self.loading_map = Some(map.to_string());
        audio.set_live(None);
        audio.set_shell(None);
        self.loading_overlay = None;
        self.battle_loading_kind = loading_screen_for(family);
        if !keep_clock {
            self.loading_time = 0.;
            self.loading_peak_ms = 0.;
            self.loading_frames = 0;
            self.battle_loading_started = Instant::now();
        }
        eprintln!(
            "battle loading: {:?}/{} {} ticks, picture {}",
            family,
            map,
            data.duration.get(),
            textures.picture
        );
        self.map_load = Some(MapLoad {
            word: label.encode_utf16().collect(),
            title,
            label,
            data,
            sequence,
            ticks: 0,
            lines,
            handles,
            textures,
            overlay: None,
        });
        Ok(())
    }

    pub(super) fn draw_map_load(&mut self) {
        let load = self.map_load.as_mut().unwrap();
        self.loading_time = self.battle_loading_started.elapsed().as_secs_f64();
        self.loading_frames += 1;
        let clock = self.loading_time * f64::from(TICKS_PER_SECOND);
        let target = (clock as u32).min(load.data.duration.get());
        while load.ticks < target {
            load.sequence.tick();
            load.ticks += 1;
        }
        let state = load.sequence.display_frame(clock);
        let rows = state.tip.map_or(&[][..], |i| load.lines[i].as_slice());
        let mut skin = self
            .loading_art
            .skin(&self.app.settings.menu_theme, self.textures.get("load_led_0"));
        // The map's own loading data names the lamps of the 2005 look.
        if let Some(stock) = &mut skin.stock {
            stock.lamp = load.textures.led;
            stock.colours = load.data.colours;
            stock.lamp_floor = load.data.bar.min_level;
        }
        // The overlay measures vector text; until it has, the game font's width stands in.
        let word_width = match f64::from(self.loading_word_width) {
            measured if measured > 0. => measured,
            _ => self.fonts.medium.width(&load.word, 1., 0.),
        };
        let show = BackdropDraw {
            textures: load.textures,
            state,
            tip: rows,
            border: load.data.border,
            max_tip_lines: load.data.max_lines,
            leds: load.data.bar,
            blink_rate: load.data.blink_rate,
            tip_height: rows.len() as f64 * (self.fonts.small.height + 2.),
            word_width,
            ..Default::default()
        };
        let placement = draw_loading2(
            &mut self.batch,
            &self.fonts,
            &show,
            &load.data.title,
            &load.data.label,
            skin,
            self.layout_size[0] as f64,
            self.layout_size[1] as f64,
        );
        load.overlay = Some((placement, state.tip));
        self.upload_and_draw_batch();
    }

    /// The announcement may have started the clock many frames earlier.
    pub(super) fn online_backdrop(
        &mut self, map: &str, root: Option<&Path>, audio: &SharedAudioRouter,
    ) -> Result<(), String> {
        let current = self.map_load.as_ref().filter(|_| self.loading_map.as_deref() == Some(map));
        match online_picture(current.map(|load| &load.data), root) {
            OnlineBackdrop::Keep => return Ok(()),
            OnlineBackdrop::Base => {}
            OnlineBackdrop::Selected { root, keep_clock } => {
                // Both messages can arrive in the same frame. If the selected
                // catalogue is damaged, still give the base display a chance.
                match self.start_backdrop(root, map, None, audio, keep_clock) {
                    Ok(()) => return Ok(()),
                    Err(error) if keep_clock => return Err(error),
                    Err(error) => eprintln!("battle loading: selected pictures unavailable ({error})"),
                }
            }
        }
        self.prepare_family_loading(GameFamily::Swbf2, map, audio)
    }

    pub(super) fn map_load_left(&self) -> Option<f64> {
        self.map_load
            .as_ref()
            .map(|load| f64::from(load.data.duration.get()) / f64::from(TICKS_PER_SECOND) - self.loading_time)
    }

    pub(super) fn map_load_done(&self) -> Option<bool> {
        self.map_load
            .as_ref()
            .map(|load| load.ticks >= load.data.duration.get())
    }

    pub(crate) fn map_load_text(&self) -> Option<(BackdropTextPlacement, &str, &str, &str)> {
        let load = self.map_load.as_ref()?;
        let (placement, tip) = load.overlay?;
        Some((
            placement,
            &load.title,
            tip.map_or("", |i| &load.data.tips[i].text),
            &load.label,
        ))
    }
}
