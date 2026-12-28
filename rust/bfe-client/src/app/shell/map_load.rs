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

/// Resolving a modded root can check tens of thousands of files and build a
/// fresh overlay. The window only polls it. A new target drops the receiver,
/// so a late result can never replace the next map's pictures.
pub(super) struct Pending {
    pub(super) family: GameFamily,
    pub(super) map: String,
    selection: Option<(String, String)>,
    pub(super) retarget: bool,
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
        let selection = (planned.era.unwrap_or("cw"), planned.mode);
        self.prepare_loading_for(planned.family, planned.map, Some(selection), audio)
    }

    /// Queue the online loading screen. Missing 2005 data falls back to the planet screen.
    pub(crate) fn prepare_family_loading(
        &mut self, family: GameFamily, map: &str, audio: &SharedAudioRouter,
    ) -> Result<(), String> {
        self.prepare_loading_for(family, map, None, audio)
    }

    fn prepare_loading_for(
        &mut self, family: GameFamily, map: &str, selection: Option<(&str, &str)>, audio: &SharedAudioRouter,
    ) -> Result<(), String> {
        self.queue_loading(family, map, selection, false)?;
        self.release_map_load();
        self.suspend_movies();
        self.loading_time = 0.;
        self.loading_map = Some(map.into());
        self.loading_planet.clear();
        audio.set_live(None);
        Ok(())
    }

    pub(super) fn queue_loading(
        &mut self, family: GameFamily, map: &str, selection: Option<(&str, &str)>, retarget: bool,
    ) -> Result<(), String> {
        let root = self.content_dir.clone().ok_or("missing prepared content directory")?;
        let id = map.to_owned();
        let (tx, result) = mpsc::channel();
        thread::Builder::new().name("bfe-loading-root".into()).spawn(move || {
            let start = Instant::now();
            let played = crate::app::instant::battle_root(&root, family, &id);
            eprintln!("battle loading: {family:?} map files ready in {:.0} ms", start.elapsed().as_secs_f64() * 1000.);
            let _ = tx.send(played);
        }).map_err(|e| e.to_string())?;
        self.pending_load = Some(Pending {
            family, map: map.into(), selection: selection.map(|(era, mode)| (era.into(), mode.into())), retarget, result,
        });
        Ok(())
    }

    /// Instant Action passes the very same held root to admission. An online
    /// connection chooses its own root according to the server's mod policy.
    pub(crate) fn poll_loading(&mut self, audio: &SharedAudioRouter) -> Result<Option<bfe_content::mods::HeldRoot>, String> {
        let Some(pending) = &self.pending_load else { return Ok(None) };
        let played = match pending.result.try_recv() {
            Ok(root) => root,
            Err(mpsc::TryRecvError::Empty) => return Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => return Err("loading map files stopped".into()),
        };
        let Pending { family, map, selection, retarget, .. } = self.pending_load.take().unwrap();
        if family == GameFamily::Swbf1 {
            if retarget {
                self.load_map_pictures(&map, Some(&played.root));
            } else {
                self.start_planet_loading(&map, Some(&played.root), audio);
            }
        } else {
            let mission = selection.as_ref().map(|(era, mode)| (era.as_str(), mode.as_str()));
            if let Err(error) = self.start_backdrop(&played.root, &map, mission, audio) {
                if selection.is_some() {
                    return Err(error);
                }
                // An online client may sit out a game it has not prepared.
                eprintln!("battle loading: no Battlefront II loading screen here ({error})");
                self.start_planet_loading("", None, audio);
                self.name_loading_map(&map);
            }
        }
        Ok(Some(played))
    }

    fn start_backdrop(
        &mut self, root: &Path, map: &str, selection: Option<(&str, &str)>, audio: &SharedAudioRouter,
    ) -> Result<(), String> {
        let family = GameFamily::Swbf2;
        let lib = Library::new(root, false, 2048, 0)?;
        let path = lib.path("common/shell/load2.json")?;
        let script = selection.and_then(|(era, mode)| loading_script(&lib, map, era, mode));
        let data = PreparedBackdrop::read_mission(
            std::fs::File::open(path).map_err(|e| format!("2005 loading manifest: {e}"))?,
            map,
            script.as_deref(),
            bfe_render::hud_model2::catalog::message_locale().as_deref(),
        )?;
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
        self.loading_time = 0.;
        self.loading_peak_ms = 0.;
        self.loading_frames = 0;
        self.battle_loading_started = Instant::now();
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

    /// A 2005 loading screen of `map` is already up (its clock runs on).
    pub(crate) fn shows_map_load(&self, map: &str) -> bool {
        (self.map_load.is_some() && self.loading_map.as_deref() == Some(map))
            || self.pending_load.as_ref().is_some_and(|pending| pending.family == GameFamily::Swbf2 && pending.map == map)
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
