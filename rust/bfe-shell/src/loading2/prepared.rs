//! Validate prepared loading data before using it to allocate or draw.
use super::{
    LedBar, LoadingColours, MapLoadTicks, MAX_LEDS, MAX_PICTURES, MAX_TIPS, TICKS_PER_SECOND,
};
use serde::Deserialize;
use std::{collections::BTreeMap, io::Read, num::NonZeroU32};

const MAX_MANIFEST_BYTES: usize = 4 << 20;
pub const MAX_TIP_UNITS: usize = 1024;
pub const MAX_TIP_LINES: usize = 64;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tip {
    pub text: String,
    pub line_ends: Vec<usize>,
}

/// The line over every tip in the game's English files.
const TIP_HEADING: &str = "Tips and Tricks:";

impl Tip {
    /// The tip under `heading` where it has the English one. The tip itself stays as the files have it.
    fn headed(mut self, heading: &str) -> Self {
        let old = TIP_HEADING.len();
        let stands = self.text.get(..old).is_some_and(|start| start.eq_ignore_ascii_case(TIP_HEADING));
        if stands && heading != TIP_HEADING {
            let text = format!("{heading}{}", &self.text[old..]);
            if text.encode_utf16().count() <= MAX_TIP_UNITS {
                self.line_ends.retain(|&end| end >= old);
                self.line_ends.iter_mut().for_each(|end| *end = *end - old + heading.len());
                self.text = text;
            }
        }
        self
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct World {
    pictures: Vec<String>,
    tips_prefix: String,
    duration_ticks: u32,
}

#[derive(Deserialize)]
struct Locale {
    tips: BTreeMap<String, Vec<Tip>>,
    titles: BTreeMap<String, String>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bar {
    num_leds: usize,
    led_width: f64,
    led_height: f64,
    led_spacing: f64,
    led_min_intensity: Vec<serde_json::Value>,
    led_texture: Option<String>,
    #[serde(default)]
    led_color: Vec<f64>,
}

#[derive(Deserialize)]
struct Panel {
    texture: Option<String>,
    #[serde(default)]
    border: Vec<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Display {
    progress_bar: Bar,
    tips_box: Panel,
    fallback_picture: Option<String>,
    tip_ticks: u32,
    loading_text_blink_rate: f64,
    max_tip_lines: usize,
    #[serde(default)]
    loading_text_colors: Vec<Vec<f64>>,
    #[serde(default)]
    tips_color: Vec<f64>,
}

impl Display {
    /// The stored 0 to 255 colours; a missing or odd one keeps the retail colour.
    fn colours(&self) -> LoadingColours {
        let colour = |stored: &[f64]| match stored {
            [r, g, b, a] if stored.iter().all(|v| (0. ..=255.).contains(v)) => {
                Some([r, g, b, a].map(|v| v / 255.))
            }
            _ => None,
        };
        let mut colours = LoadingColours::default();
        if let Some([r, g, b, _]) = colour(&self.progress_bar.led_color) {
            colours.lamp = [r, g, b];
        }
        if let [first, second] = self.loading_text_colors.as_slice() {
            if let (Some(first), Some(second)) = (colour(first), colour(second)) {
                colours.word = [first, second];
            }
        }
        if let Some(tip) = colour(&self.tips_color) {
            colours.tip = tip;
        }
        colours
    }
}

/// The loading manifest's bytes, refused when larger than it can be.
fn manifest_bytes(input: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    input
        .take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err("oversized loading manifest".into());
    }
    Ok(bytes)
}

/// A prepared picture path inside the loading pictures' own folder.
fn picture_path(path: &str) -> bool {
    path.starts_with("load/")
        && path.ends_with(".png")
        && path.len() <= 512
        && !path.contains(['\\', ':', '?', '\0'])
        && !path.split('/').any(|s| matches!(s, "" | "." | ".."))
}

/// What the 2005 look takes from the loading data for a screen of any map: the
/// lamp picture, the colours and the unlit lamp's light level.
pub struct PreparedLamps {
    pub led: Option<String>,
    pub floor: f64,
    pub colours: LoadingColours,
}

impl PreparedLamps {
    pub fn read(input: impl Read) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Only {
            display: Display,
        }
        let bytes = manifest_bytes(input)?;
        let display = serde_json::from_slice::<Only>(&bytes)
            .map_err(|e| format!("loading data: {e}"))?
            .display;
        let colours = display.colours();
        let floor = display
            .progress_bar
            .led_min_intensity
            .first()
            .and_then(|v| v.as_f64())
            .filter(|v| (0. ..=1.).contains(v))
            .ok_or("missing LED intensity")?;
        let led = display.progress_bar.led_texture;
        if led.as_deref().is_some_and(|path| !picture_path(path)) {
            return Err("invalid loading picture path".into());
        }
        Ok(Self { led, floor, colours })
    }
}

#[derive(Deserialize)]
struct Catalog {
    maps: BTreeMap<String, World>,
    languages: BTreeMap<String, Locale>,
    language: String,
    display: Display,
}

/// One world and language after validation. The map's duration travels
/// separately from the local art choices.
pub struct PreparedBackdrop {
    pub duration: MapLoadTicks,
    pub tip_ticks: NonZeroU32,
    pub pictures: Vec<String>,
    pub fallback: Option<String>,
    pub panel: Option<String>,
    pub border: [f64; 2],
    pub led: Option<String>,
    pub bar: LedBar,
    pub colours: LoadingColours,
    pub blink_rate: f64,
    pub tips: Vec<Tip>,
    pub max_lines: usize,
    pub title: String,
    pub label: String,
}

impl PreparedBackdrop {
    pub fn read(input: impl Read, world: &str, language: Option<&str>) -> Result<Self, String> {
        Self::read_mission(input, world, None, language)
    }

    /// A script may supply its own backdrop and captions. Keep the world's
    /// clock independent of that choice, including its fixed duration override.
    pub fn read_mission(
        input: impl Read,
        world: &str,
        script: Option<&str>,
        language: Option<&str>,
    ) -> Result<Self, String> {
        Self::from_catalog(input, world, script, language, None)
    }

    /// A server can announce an add-on before admission has selected its
    /// folder. Keep the 2005 display and its clock while the art arrives.
    pub fn read_online(
        input: impl Read, world: &str, language: Option<&str>, title: &str,
    ) -> Result<Self, String> {
        Self::from_catalog(input, world, None, language, Some(title))
    }

    fn from_catalog(
        input: impl Read, world: &str, script: Option<&str>, language: Option<&str>, online_title: Option<&str>,
    ) -> Result<Self, String> {
        let bytes = manifest_bytes(input)?;
        let catalog: Catalog =
            serde_json::from_slice(&bytes).map_err(|e| format!("loading data: {e}"))?;
        let display = catalog.display;
        let colours = display.colours();
        let border = match display.tips_box.border.as_slice() {
            [x, y] if [x, y].iter().all(|&&n| (0. ..=64.).contains(&n)) => [*x, *y],
            [] if display.tips_box.texture.is_none() => [0.; 2],
            _ => return Err("invalid loading panel border".into()),
        };
        let bar = display.progress_bar;
        let min_level = bar
            .led_min_intensity
            .first()
            .and_then(|v| v.as_f64())
            .ok_or("missing LED intensity")?;
        let shape = LedBar {
            count: bar.num_leds,
            width: bar.led_width,
            height: bar.led_height,
            spacing: bar.led_spacing,
            min_level,
        };
        if !(1..=MAX_LEDS).contains(&shape.count)
            || !(0.25..=256.).contains(&shape.width)
            || !(0.25..=48.).contains(&shape.height)
            || !(0.0..=4.).contains(&shape.spacing)
            || !(0.0..=1.).contains(&min_level)
            || bar.led_min_intensity.len() > 2
            || shape.total_width() > 720.
            || !(0.0..=60.).contains(&display.loading_text_blink_rate)
        {
            return Err("invalid loading display geometry or intensity".into());
        }
        if catalog.maps.len() > 512
            || catalog.languages.len() > 32
            || display.max_tip_lines > MAX_TIP_LINES
        {
            return Err("oversized loading catalog".into());
        }
        for map in catalog.maps.values() {
            if map.pictures.len() > MAX_PICTURES || MapLoadTicks::new(map.duration_ticks).is_none()
            {
                return Err("invalid map loading duration or picture set".into());
            }
        }
        for path in catalog
            .maps
            .values()
            .flat_map(|map| &map.pictures)
            .chain(display.fallback_picture.iter())
            .chain(display.tips_box.texture.iter())
            .chain(bar.led_texture.iter())
        {
            if !picture_path(path) {
                return Err("invalid loading picture path".into());
            }
        }
        for locale in catalog.languages.values() {
            if locale
                .titles
                .values()
                .chain(locale.label.iter())
                .any(|s| s.encode_utf16().count() > 160)
            {
                return Err("oversized loading label".into());
            }
            for tips in locale.tips.values() {
                if tips.len() > MAX_TIPS {
                    return Err("too many loading tips".into());
                }
                for tip in tips {
                    if tip.line_ends.len() > display.max_tip_lines
                        || tip.text.encode_utf16().count() > MAX_TIP_UNITS
                        || !valid_line_ends(&tip.text, &tip.line_ends)
                    {
                        return Err("invalid tip text or line boundaries".into());
                    }
                }
            }
        }
        if catalog.languages.is_empty() {
            return Err("missing loading languages".into());
        }
        let requested = language
            .unwrap_or(&catalog.language)
            .to_lowercase()
            .replace('_', "-");
        let tag = language_key(&requested);
        let base = if tag == "uk-english" {
            "english"
        } else {
            requested.split('-').next().unwrap_or(&requested)
        };
        let base_tag = language_key(base);
        let mut locales: Vec<_> = catalog.languages.into_iter().collect();
        locales.sort_by_cached_key(|(name, _)| {
            let literal = name.to_lowercase().replace('_', "-");
            let key = language_key(&literal);
            [
                literal == requested,
                key == tag,
                literal == base,
                key == base_tag,
                literal == "english",
                key == "english",
            ]
            .iter()
            .position(|&matches| matches)
            .unwrap_or(6)
        });
        let keys = [script, Some(world), Some("common")];
        let map = keys.iter().flatten().find_map(|key| catalog.maps.get(*key));
        let duration_ticks = match map {
            Some(entry) => catalog.maps.get(world).unwrap_or(entry).duration_ticks,
            None if online_title.is_some() => 12 * TICKS_PER_SECOND,
            None => return Err("unknown loading world".into()),
        };
        let duration_ticks = duration_override_ticks(world).unwrap_or(duration_ticks);
        let pictures = keys.iter().flatten()
            .filter_map(|key| catalog.maps.get(*key))
            .find(|entry| !entry.pictures.is_empty())
            .map(|entry| entry.pictures.clone())
            .unwrap_or_default();
        Ok(Self {
            duration: MapLoadTicks::new(duration_ticks).ok_or("invalid map duration")?,
            tip_ticks: MapLoadTicks::new(display.tip_ticks)
                .ok_or("invalid tip interval")?
                .0,
            pictures,
            fallback: display.fallback_picture,
            panel: display.tips_box.texture,
            border,
            led: bar.led_texture,
            bar: shape,
            colours,
            blink_rate: display.loading_text_blink_rate,
            tips: locales
                .iter_mut()
                .find_map(|(_, locale)| {
                    keys.iter().flatten().filter_map(|key| catalog.maps.get(*key))
                        .find_map(|entry| locale.tips.remove(&entry.tips_prefix).filter(|group| !group.is_empty()))
                })
                .unwrap_or_default()
                .into_iter()
                .map(|tip| tip.headed(bfe_render::hud_model2::captions::caption(TIP_HEADING)))
                .collect(),
            title: locales
                .iter_mut()
                .find_map(|(_, locale)| {
                    [script, Some(world)].into_iter().flatten()
                        .find_map(|key| locale.titles.remove(key).filter(|s| !s.trim().is_empty()))
                })
                .map(|name| bfe_render::hud_model2::captions::caption(&name).to_owned())
                .or_else(|| online_title.filter(|t| !t.is_empty() && t.encode_utf16().count() <= 160).map(str::to_owned))
                .unwrap_or_else(|| world.to_ascii_uppercase()),
            label: locales
                .iter_mut()
                .find_map(|(_, locale)| locale.label.take().filter(|s| !s.trim().is_empty()))
                .map(|label| bfe_render::hud_model2::captions::caption(&label).to_owned())
                .unwrap_or_else(|| bfe_render::hud_model2::captions::caption("LOADING").into()),
            max_lines: display.max_tip_lines,
        })
    }
}

/// Explicit loading duration overrides for 2005 worlds whose prepared Instant
/// Action entry carries a broken length.
///
/// Space Yavin (`spa1`) carries a 1-second Instant Action entry while its
/// campaign entry (`spa1g_c`) and the other large space worlds use 12 seconds.
/// Applying the 12-second override here gives every client the same fixed
/// length without modifying prepared content trees.
fn duration_override_ticks(world: &str) -> Option<u32> {
    match world {
        "spa1" => Some(12 * TICKS_PER_SECOND),
        _ => None,
    }
}

fn language_key(name: &str) -> String {
    let tag = name.to_ascii_lowercase().replace('_', "-");
    if matches!(tag.as_str(), "uk-english" | "en-gb") {
        return "uk-english".into();
    }
    let (base, region) = tag.split_once('-').unwrap_or((&tag, ""));
    let language = match base {
        "de" => "german",
        "en" => "english",
        "es" => "spanish",
        "fr" => "french",
        "it" => "italian",
        name => name,
    };
    if region.is_empty() {
        language.into()
    } else {
        format!("{language}-{region}")
    }
}

pub(crate) fn valid_line_ends(text: &str, ends: &[usize]) -> bool {
    ends.len() <= MAX_TIP_LINES
        && ends.last().copied().unwrap_or(0) == text.len()
        && ends
            .iter()
            .all(|&end| end != 0 && text.is_char_boundary(end))
        && ends.windows(2).all(|pair| pair[0] < pair[1])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_heading_of_a_tip_is_translated_and_the_tip_stays() {
        let tip = |text: &str, line_ends: &[usize]| Tip { text: text.into(), line_ends: line_ends.into() };
        for lang in bfe_render::hud_model2::language::available().filter(|lang| lang.code() != "en") {
            let heading = lang.lookup(TIP_HEADING).unwrap();
            let shown = tip("Tips and Tricks:\nStay low.", &[9, 17, 26]).headed(heading);
            assert_eq!(shown.text, format!("{heading}\nStay low."));
            assert_eq!(shown.line_ends, [heading.len() + 1, shown.text.len()]);
            assert!(valid_line_ends(&shown.text, &shown.line_ends));
            assert!(lang.lookup("Loading").is_some_and(|word| word != "Loading"), "{}", lang.code());
        }
        let own = tip("Trucs\nRestez bas.", &[6, 17]).headed("Dicas e truques:");
        assert_eq!((own.text.as_str(), own.line_ends.as_slice()), ("Trucs\nRestez bas.", &[6, 17][..]));
    }

    #[test]
    fn campaign_art_keeps_the_world_clock_and_localized_title_fallback() {
        let book = json!({
            "language": "english", "languages": {
                "english": {"titles":{"bay":"Bay","bayc_c":"Chapter One"}, "tips":{}},
                "french": {"titles":{"bay":"Baie","bayc_c":" "}, "label":"Attendre",
                           "tips":{"notes":[{"text":"Ici","lineEnds":[3]}]}}
            },
            "maps": {
                "bay":{"pictures":["load/bay.png"], "tipsPrefix":"notes", "durationTicks":190},
                "bayc_c":{"pictures":["load/story.png"], "tipsPrefix":"story", "durationTicks":720},
                "common":{"pictures":["load/other.png"], "tipsPrefix":"notes", "durationTicks":600}
            },
            "display": {"progressBar":{"numLeds":4, "ledWidth":11, "ledHeight":8, "ledSpacing":1,
                "ledMinIntensity":[0.25]}, "tipsBox":{}, "tipTicks":70, "loadingTextBlinkRate":0, "maxTipLines":1}
        }).to_string();
        let read = |world, script, locale| {
            PreparedBackdrop::read_mission(book.as_bytes(), world, script, Some(locale)).unwrap()
        };
        let fr = read("bay", Some("bayc_c"), "fr_FR");
        assert_eq!(fr.pictures, ["load/story.png"]);
        assert_eq!(fr.duration.get(), 190);
        assert_eq!(fr.title, "Baie");
        assert_eq!(fr.label, "Attendre");
        assert_eq!(fr.tips[0].text, "Ici");
        assert_eq!(read("bay", Some("bayc_c"), "en").title, "Chapter One");
        assert_eq!(read("bay", Some("missing"), "en").pictures, ["load/bay.png"]);
        assert_eq!(read("bay", None, "fr").duration.get(), 190);
        assert_eq!(read("new", None, "fr").pictures, ["load/other.png"]);
    }

    #[test]
    fn announced_addon_keeps_the_game_display_until_its_catalogue_arrives() {
        let mut book = json!({
            "language":"english", "languages":{"english":{"titles":{}, "tips":{}}},
            "maps":{"bay":{"pictures":["load/bay.png"], "tipsPrefix":"notes", "durationTicks":190}},
            "display":{"fallbackPicture":"load/plain.png", "progressBar":{"numLeds":4,
                "ledWidth":11, "ledHeight":8, "ledSpacing":1, "ledMinIntensity":[0.25]},
                "tipsBox":{}, "tipTicks":70, "loadingTextBlinkRate":0, "maxTipLines":1}
        });
        let base = book.to_string();
        assert!(PreparedBackdrop::read(base.as_bytes(), "new", None).is_err());
        let early = PreparedBackdrop::read_online(base.as_bytes(), "new", None, "Harbour").unwrap();
        assert!(early.pictures.is_empty());
        assert_eq!(early.fallback.as_deref(), Some("load/plain.png"));
        assert_eq!(early.duration.get(), 12 * TICKS_PER_SECOND);
        assert_eq!(early.title, "Harbour");
        book["maps"]["new"] = json!({"pictures":["load/new.png"], "tipsPrefix":"notes", "durationTicks":600});
        let resolved = PreparedBackdrop::read_online(book.to_string().as_bytes(), "new", None, "Harbour").unwrap();
        assert_eq!(resolved.pictures, ["load/new.png"]);
        assert_eq!(resolved.duration.get(), 600);
    }

    #[test]
    fn localized_fields_follow_requested_base_english_and_available_order() {
        let mut book = json!({
            "language": "Danish", "languages": {},
            "maps": {"garden":{"pictures":[], "tipsPrefix":"notes", "durationTicks":190}},
            "display": {"progressBar":{"numLeds":4, "ledWidth":11, "ledHeight":8, "ledSpacing":1,
                "ledMinIntensity":[0.25]}, "tipsBox":{}, "tipTicks":70, "loadingTextBlinkRate":0, "maxTipLines":1}
        });
        for name in ["Danish", "german", "English", "de-CH"] {
            book["languages"][name] = json!({"titles":{"garden":name}, "label":name,
                "tips":{"notes":[{"text":"mint","lineEnds":[4]}]}});
        }
        book["languages"]["de-CH"]["tips"] = json!({});
        for (requested, expected) in [
            (Some("DE_ch"), "de-CH"),
            (Some("de-AT"), "german"),
            (Some("UK_English"), "English"),
            (Some("absent"), "English"),
            (None, "Danish"),
        ] {
            let screen =
                PreparedBackdrop::read(book.to_string().as_bytes(), "garden", requested).unwrap();
            assert_eq!(screen.title, expected);
            assert_eq!(screen.label, expected);
            assert_eq!(screen.tips.len(), 1);
        }
        book["languages"]["de"] = json!({"titles":{"garden":"de"}, "tips":{}});
        for (requested, expected) in [("German", "german"), ("DE-AT", "de")] {
            let screen =
                PreparedBackdrop::read(book.to_string().as_bytes(), "garden", Some(requested))
                    .unwrap();
            assert_eq!(screen.title, expected);
        }
        book["languages"]
            .as_object_mut()
            .unwrap()
            .retain(|name, _| name == "Danish");
        let screen =
            PreparedBackdrop::read(book.to_string().as_bytes(), "garden", Some("en")).unwrap();
        assert_eq!(screen.title, "Danish");
    }

    #[test]
    fn rejects_invalid_manifest_values_before_drawing() {
        let valid = json!({
            "language": "en", "languages": { "en": { "tips":{"p":[]}, "titles":{} } },
            "maps": {"w":{"pictures":[], "tipsPrefix":"p", "durationTicks":475}},
            "display": {"progressBar":{"numLeds":6, "ledWidth":14, "ledHeight":9, "ledSpacing":1.75,
                "ledMinIntensity":[0.2]}, "tipsBox":{}, "tipTicks":115, "loadingTextBlinkRate":2.5, "maxTipLines":0}
        });
        let read = |value: &serde_json::Value| {
            PreparedBackdrop::read(value.to_string().as_bytes(), "w", None)
        };
        assert_eq!(read(&valid).unwrap().duration.get(), 475);
        for (path, invalid) in [
            ("/display/progressBar/numLeds", json!(u64::MAX)),
            ("/display/progressBar/numLeds", json!(2.5)),
            ("/display/progressBar/ledWidth", json!("20")),
            ("/display/tipsBox", json!({"border":[3,-1]})),
            ("/display/tipsBox", json!({"border":[65,8]})),
            (
                "/display/tipsBox",
                json!({"texture":"load/p.png","border":[4]}),
            ),
            ("/display/progressBar/ledHeight", json!(143)),
            ("/display/progressBar/ledSpacing", json!(-1)),
            ("/display/progressBar/ledMinIntensity/0", json!(2)),
            ("/display/tipTicks", json!(0)),
            ("/maps/w/durationTicks", json!(0)),
            ("/maps/w/pictures", json!(["load/../x.png"])),
            ("/display/maxTipLines", json!(100)),
            (
                "/languages/en/tips/p",
                json!([{"text":"last word", "lineEnds":[4]}]),
            ),
        ] {
            let mut value = valid.clone();
            *value.pointer_mut(path).unwrap() = invalid;
            assert!(read(&value).is_err(), "{path}");
        }
        assert!(PreparedBackdrop::read(std::io::repeat(b' '), "w", None).is_err());
    }

    #[test]
    fn space_yavin_instant_action_uses_twelve_second_override() {
        let manifest = json!({
            "language": "en",
            "languages": { "en": { "tips": { "p": [] }, "titles": {} } },
            "maps": {
                "spa1": { "pictures": [], "tipsPrefix": "p", "durationTicks": 137 },
                "test-short": { "pictures": [], "tipsPrefix": "p", "durationTicks": 83 },
                "test-long": { "pictures": [], "tipsPrefix": "p", "durationTicks": 911 }
            },
            "display": {
                "progressBar": {
                    "numLeds": 6,
                    "ledWidth": 14,
                    "ledHeight": 9,
                    "ledSpacing": 1.75,
                    "ledMinIntensity": [0.2]
                },
                "tipsBox": {},
                "tipTicks": 115,
                "loadingTextBlinkRate": 2.5,
                "maxTipLines": 0
            }
        });
        let bytes = manifest.to_string();
        for (world, expected) in [("spa1", 720), ("test-short", 83), ("test-long", 911)] {
            let screen = PreparedBackdrop::read(bytes.as_bytes(), world, None).unwrap();
            assert_eq!(screen.duration.get(), expected, "{world}");
        }
        let mut bad = manifest.clone();
        bad["maps"]["spa1"]["durationTicks"] = json!(0);
        assert!(PreparedBackdrop::read(bad.to_string().as_bytes(), "spa1", None).is_err());
    }
}
