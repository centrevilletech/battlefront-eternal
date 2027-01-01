//! Slint multiplayer screen model & action wiring (`rust/bfe-ui/ui/screens/mp.slint`).
//!
//! Feeds `MultiplayerScreen`, `HostScreen`, `DirectConnectModal`, and
//! `OnlineNoticeModal` via `MpModel` from `ShellHost` (`ShellApp` + `LiveServerBrowser`)
//! and routes UI callbacks back to the existing shell state machine.
use super::text_language::caption;

/// The server page's labels that carry a number, in German.
fn german_count(text: &str) -> Option<String> {
    let number = |v: &str| v.parse::<u32>().is_ok();
    let between = |start: &str, end: &str| text.strip_prefix(start)?.strip_suffix(end).filter(|v| number(v));
    if let Some((count, total)) = text.split_once(" OF ").filter(|(a, b)| number(a) && number(b)) {
        return Some(format!("{count} VON {total}"));
    }
    if let Some(n) = between("", " BATTLES") { return Some(format!("{n} GEFECHTE")); }
    if let Some(n) = between("", " BATTLE") { return Some(format!("{n} GEFECHT")); }
    if let Some(n) = between("SPAWN PROTECTION ", " S") { return Some(format!("EINSTIEGSSCHUTZ: {n} S")); }
    if let Some(n) = between("SPAWN WAVES ", " S") { return Some(format!("EINSTIEGSWELLEN: {n} S")); }
    if let Some(n) = between("OLDER SERVER (SIM ", ")") { return Some(format!("ÄLTERER SERVER (SIM {n})")); }
    between("UPDATE TO JOIN (SIM ", ")").map(|n| format!("UPDATE ERFORDERLICH (SIM {n})"))
}

#[cfg(test)]
#[test]
fn german_server_labels_keep_their_numbers() {
    for (english, german) in [
        ("12 OF 64", "12 VON 64"), ("1 BATTLE", "1 GEFECHT"), ("5 BATTLES", "5 GEFECHTE"),
        ("SPAWN PROTECTION 5 S", "EINSTIEGSSCHUTZ: 5 S"), ("SPAWN WAVES 10 S", "EINSTIEGSWELLEN: 10 S"),
        ("OLDER SERVER (SIM 30)", "ÄLTERER SERVER (SIM 30)"), ("UPDATE TO JOIN (SIM 32)", "UPDATE ERFORDERLICH (SIM 32)"),
    ] {
        assert_eq!(german_count(english).as_deref(), Some(german));
    }
    assert_eq!(german_count("BATTLE OF HOTH"), None);
}

/// A battle's title with its mode after it ("CORUSCANT, CONQUEST"), in German. The titles are in
/// capitals: a sentence with a comma in it is a description and stays as it is.
fn german_battle_title(text: &str) -> Option<String> {
    let (map, mode) = text.rsplit_once(", ").filter(|_| text == text.to_uppercase())?;
    let (map_de, mode_de) = (caption(map), caption(mode));
    (map_de != map || mode_de != mode).then(|| format!("{map_de}, {mode_de}"))
}

/// A paragraph of the online notice, in German.
fn german_notice(text: &str) -> Option<String> {
    if let Some(operator) = text.strip_prefix("Online services are operated by ").and_then(|v| v.strip_suffix('.')) {
        return Some(format!("Die Onlinedienste werden von {operator} betrieben."));
    }
    if let Some(url) = text.strip_prefix("Accept to contact ").and_then(|v| v.strip_suffix(". Your choice is saved on this computer.")) {
        return Some(format!("Mit deiner Zustimmung wird {url} kontaktiert. Deine Auswahl wird auf diesem Computer gespeichert."));
    }
    (text == "The service sees your IP address and public player ID. Standard browser pings also share your IP with servers. Change this in Online Options. Relays forward encrypted game traffic. Servers marked REPORT CLIPS can share short movement recordings with moderators. Reports are kept for 30 days.")
        .then(|| "Der Dienst sieht deine IP-Adresse und deine öffentliche Spieler-ID. Die normalen Ping-Messungen der Serverliste teilen deine IP-Adresse auch den Servern mit. Das kannst du in den Online-Optionen ändern. Relays leiten verschlüsselte Spieldaten weiter. Server mit der Kennzeichnung REPORT CLIPS können kurze Bewegungsaufzeichnungen an Moderatoren weitergeben. Meldungen werden 30 Tage aufbewahrt.".into())
}

fn notice_paragraph(text: &str) -> SharedString {
    let german = (bfe_render::hud_model2::language::active().code() == "de").then(|| german_notice(text)).flatten();
    german.unwrap_or_else(|| text.into()).into()
}

#[cfg(test)]
#[test]
fn every_paragraph_of_the_online_notice_has_its_german() {
    let PopupState::OnlineNotice { message, .. } = bfe_shell::screens::ShellApp::online_notice_for("https://online.example") else { panic!("not the notice") };
    let german: Vec<String> = message.split("\n\n").skip(1).map(|p| german_notice(p).unwrap_or_else(|| panic!("no German for: {p}"))).collect();
    assert_eq!(german.len(), 3);
    assert!(german[0].contains(bfe_shell::screens::ONLINE_NOTICE_OPERATOR));
    assert!(german[2].contains("https://online.example"));
}

// The host panel includes the configured port and the address the router reports.
fn forwarding_label(text: &str, german: bool) -> Option<String> {
    if text == "Off: players your router does not let in cannot join." {
        return Some(if german { "Aus. Spieler, die dein Router blockiert, können nicht beitreten." }
            else { "Désactivé. Les joueurs bloqués par votre routeur ne peuvent pas rejoindre la partie." }.into());
    }
    if let Some(port) = text.strip_prefix("Some players outside your network cannot join. Choose RELAY WHEN NEEDED above, or forward port ")
        .and_then(|v| v.strip_suffix(" (UDP and TCP) on your router to this computer.")) {
        return Some(if german {
            format!("Einige Spieler außerhalb deines Netzwerks können nicht beitreten. Wähle RELAY BEI BEDARF oder leite Port {port} (UDP und TCP) im Router an diesen Computer weiter.")
        } else {
            format!("Certains joueurs hors de votre réseau ne peuvent pas vous rejoindre. Choisissez RELAIS SI NÉCESSAIRE ou redirigez le port {port} (UDP et TCP) du routeur vers cet ordinateur.")
        });
    }
    let (family, rest) = text.strip_prefix("Your router stands in the way of direct joins over ")?.split_once(". ")?;
    let (relay, rest) = rest.split_once('\n')?;
    let (address, rest) = rest.split_once(": your router's address. Forward port ")?;
    let (port, _) = rest.split_once(" (UDP and TCP)")?;
    let on = relay.starts_with("Players");
    Some(if german {
        let note = if on { "Spieler können über das Relay beitreten." } else { "Ohne Relay können einige Spieler nicht beitreten." };
        format!("Dein Router blockiert direkte Verbindungen über {family}. {note}\nRouteradresse {address}. Leite Port {port} (UDP und TCP) an diesen Computer weiter.")
    } else {
        let note = if on { "Les joueurs peuvent passer par le relais." } else { "Sans relais, certains joueurs ne peuvent pas vous rejoindre." };
        format!("Votre routeur bloque les connexions directes en {family}. {note}\nAdresse du routeur {address}. Redirigez le port {port} (UDP et TCP) vers cet ordinateur.")
    })
}

#[test]
fn forwarding_instructions_keep_the_configured_port_in_both_languages() {
    let lines = host::connection_lines(&host::ConnectionFacts {
        port: 34567, relay_policy: "never".into(), check: host::Check::Done,
        ipv4: Some(host::SeenAddress { address: "example".into(), port: 34567, own: false }),
        ..Default::default()
    });
    for german in [true, false] {
        for name in ["IN SHORT", "IPV4", "RELAY"] {
            let line = lines.iter().find(|l| l.label == name).unwrap();
            let translated = forwarding_label(&line.text, german).unwrap();
            assert!(name == "RELAY" || translated.contains("34567"));
        }
    }
}

pub(super) fn browser_label(text: &str) -> SharedString {
    if bfe_render::hud_model2::language::active().code() == "de" {
        if let Some(label) = forwarding_label(text, true) { return label.into(); }
        if let Some(port) = text.strip_prefix("Players on your local network join directly, on port ")
            .and_then(|v| v.strip_suffix(". The server is not listed on the internet.")) {
            return format!("Spieler im lokalen Netzwerk verbinden sich über Port {port}. Der Server wird nicht im Internet angezeigt.").into();
        }
        if let Some((count, games)) = text.split_once(", ") {
            if let Some((n, unit)) = count.split_once(' ') {
                if n.parse::<usize>().is_ok() && matches!(unit, "BATTLE" | "BATTLES") {
                    return format!("{n} {} · {}", caption(unit), caption(games)).into();
                }
            }
        }
        let upper = text.to_uppercase();
        let translated = caption(&upper);
        if translated != upper { return translated.into(); }
        if let Some(label) = german_count(&upper) { return label.into(); }
        return german_battle_title(text).unwrap_or_else(|| caption(text).into()).into();
    }
    if bfe_render::hud_model2::language::active().code() != "fr" { return text.into(); }
    if let Some(label) = forwarding_label(text, false) { return label.into(); }
    if let Some(port) = text.strip_prefix("Players on your local network join directly, on port ")
        .and_then(|rest| rest.strip_suffix(". The server is not listed on the internet.")) {
        return format!("Les joueurs du réseau local se connectent sur le port {port}. Le serveur est invisible sur Internet.").into();
    }
    if let Some((count, games)) = text.split_once(", ") {
        if let Some(n) = count.split_whitespace().next().and_then(|v| v.parse::<usize>().ok()) {
            let which = match games { "BF ONLY" => Some("BF uniquement"), "BFII ONLY" => Some("BFII uniquement"), "BOTH GAMES" => Some("les deux jeux"), _ => None };
            if let Some(which) = which { return format!("{n} {} · {which}", if n == 1 { "bataille" } else { "batailles" }).into(); }
        }
    }
    let upper = text.to_uppercase();
    let translated = caption(&upper);
    if translated != upper { return translated.into(); }
    if let Some((count, total)) = upper.split_once(" OF ") {
        if count.parse::<u32>().is_ok() && total.parse::<u32>().is_ok() { return format!("{count} SUR {total}").into(); }
    }
    if let Some(count) = upper.strip_suffix(" BATTLES") {
        if count.parse::<u32>().is_ok() { return format!("{count} BATAILLES").into(); }
    }
    if let Some(seconds) = upper.strip_prefix("SPAWN WAVES ").and_then(|v| v.strip_suffix(" S")) {
        if seconds.parse::<u32>().is_ok() { return format!("VAGUES DE RÉAPPARITION : {seconds} S").into(); }
    }
    if let Some((map, mode)) = upper.split_once(", ") {
        let map_fr = caption(map);
        let mode_fr = caption(mode);
        if map_fr != map || mode_fr != mode { return format!("{map_fr}, {mode_fr}").into(); }
    }
    text.into()
}

use super::{
    slint_models::sync_rows,
    slint_pictures::PictureLookup,
    settings::AppSettingsStore,
    shell::{ShellHost, ShellTransition},
    slint_ui::{BrowserRowItem, FactItem, HostLine, ListEntry, MpModel, PickTick, SettingRow, SlintHost, UiAction},
};
use crate::audio::SharedAudioRouter;
use bfe_online::gameplay_rules::Rule;
use bfe_online::{default_consent_path, write_online_consent, ONLINE_NOTICE_VERSION};
use bfe_online::browser::{
    add_game_label, compatible, country_of, current_game, era_label, games_badge, join_for, join_sentence, join_tag, mode_label, ping_quality,
    playlist_games, swbf2_battle_title, BrowserState, FilterUpdate, JoinFor, MapCatalogEntry, PingFilter, ServerBrowserService,
    ServerContract, SortColumn, Source,
};
use bfe_shell::screens::{host, match_pages, picker, HostControl, MultiplayerKind, PopupState, ScreenId, ShellApp};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;

/// The persistent list models behind `MpModel`'s repeaters. Each is created once and set into the
/// global once; every sync updates it in place with `sync_rows`, so delegates (and the hover, press
/// and double-click state they carry) live as long as their row does.
pub(super) struct MpModels {
    pub(super) notice_paragraphs: Rc<VecModel<SharedString>>,
    pub(super) map_options: Rc<VecModel<SharedString>>,
    pub(super) server_rows: Rc<VecModel<BrowserRowItem>>,
    pub(super) info_chips: Rc<VecModel<SharedString>>,
    scenario_gameplay_rules: Rc<VecModel<SharedString>>,
    pub(super) info_facts: Rc<VecModel<FactItem>>,
    pub(super) host_network: Rc<VecModel<SharedString>>,
    pub(super) host_relay: Rc<VecModel<SharedString>>,
    /// Last dropdown sent to Slint, to distinguish a pointer toggle from a host key.
    host_choice_shown: Option<usize>,
    pub(super) host_game: Rc<VecModel<SharedString>>,
    pub(super) host_maps: Rc<VecModel<ListEntry>>,
    pub(super) host_modes: Rc<VecModel<PickTick>>,
    pub(super) host_eras: Rc<VecModel<PickTick>>,
    pub(super) host_playlist: Rc<VecModel<ListEntry>>,
    pub(super) host_playlist_shown: std::cell::RefCell<Vec<Vec<String>>>,
    pub(super) host_ready: Rc<VecModel<SharedString>>,
    pub(super) host_lines: Rc<VecModel<HostLine>>,
    pub(super) host_pages: Rc<VecModel<SharedString>>,
    pub(super) host_settings: Rc<VecModel<SettingRow>>,
    /// The Host Server map picture last applied (`(path, ready)`), decoded off-thread once.
    pub(super) host_picture: std::cell::RefCell<Option<(String, bool)>>,
    /// The last map still applied to GAME INFO (`("<game>/<map>", ready)`).
    pub(super) preview_still: Option<(String, bool)>,
    /// Map count the filter's map options were built for: the extracted-map list only changes
    /// with the content index, so it is rebuilt when that count changes, not every frame.
    pub(super) map_options_key: Option<(usize, Option<String>)>,
    /// Sponsored servers' logos, loaded off the interface thread.
    pub(super) logos: std::cell::RefCell<SponsorLogos>,
}

/// The sponsor logos the server browser shows: asked for from the directory the list came from,
/// loaded by `bfe_online::logo::LogoLoader` on its own thread, kept here once decoded. A logo
/// not loaded (yet, or ever) is not drawn.
#[derive(Default)]
pub(super) struct SponsorLogos {
    loader: Option<bfe_online::logo::LogoLoader>,
    started: bool,
    directory: String,
    shelf: bfe_online::logo::LogoShelf<slint::Image>,
}

impl SponsorLogos {
    /// Lets go of logos no listed server names, then takes the logos finished since the last frame.
    fn poll(&mut self, listed: &std::collections::HashSet<&str>) {
        self.shelf.keep_listed(listed);
        let Some(loader) = self.loader.as_mut() else { return };
        for (hash, result) in loader.poll() {
            if let Ok(logo) = result {
                let pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&logo.rgba, logo.width, logo.height);
                self.shelf.insert(hash, slint::Image::from_rgba8(pixels));
            }
        }
    }

    /// The logo `hash` if loaded; otherwise asks for it (once, while the shelf has room) and answers `None`.
    fn image(&mut self, hash: &str) -> Option<slint::Image> {
        if let Some(image) = self.shelf.get(hash) {
            return Some(image);
        }
        if !self.started {
            self.started = true;
            self.directory = bfe_online::master::resolve_master_url();
            let dir = bfe_online::identity::default_data_dir().map(|d| bfe_online::logo::cache_dir(&d));
            self.loader = dir.and_then(|dir| bfe_online::logo::LogoLoader::start(dir).ok());
        }
        if let Some(loader) = self.loader.as_mut() {
            if self.shelf.has_room(loader.pending()) {
                loader.want(&self.directory, hash);
            }
        }
        None
    }
}

impl MpModels {
    /// Creates every model and hands it to `MpModel` once.
    pub(super) fn install(root: &super::slint_ui::GameUi) -> Self {
        let models = Self {
            notice_paragraphs: Rc::new(VecModel::default()),
            map_options: Rc::new(VecModel::default()),
            server_rows: Rc::new(VecModel::default()),
            info_chips: Rc::new(VecModel::default()),
            scenario_gameplay_rules: Rc::new(VecModel::default()),
            info_facts: Rc::new(VecModel::default()),
            host_network: Rc::new(VecModel::default()),
            host_relay: Rc::new(VecModel::default()),
            host_choice_shown: None,
            host_game: Rc::new(VecModel::default()),
            host_maps: Rc::new(VecModel::default()),
            host_modes: Rc::new(VecModel::default()),
            host_eras: Rc::new(VecModel::default()),
            host_playlist: Rc::new(VecModel::default()),
            host_playlist_shown: Default::default(),
            host_ready: Rc::new(VecModel::default()),
            host_lines: Rc::new(VecModel::default()),
            host_pages: Rc::new(VecModel::default()),
            host_settings: Rc::new(VecModel::default()),
            host_picture: Default::default(),
            preview_still: None,
            map_options_key: None,
            logos: Default::default(),
        };
        let mp = root.global::<MpModel>();
        mp.set_notice_paragraphs(ModelRc::from(models.notice_paragraphs.clone()));
        mp.set_map_options(ModelRc::from(models.map_options.clone()));
        mp.set_server_rows(ModelRc::from(models.server_rows.clone()));
        mp.set_info_chips(ModelRc::from(models.info_chips.clone()));
        mp.set_scenario_gameplay_rules(ModelRc::from(models.scenario_gameplay_rules.clone()));
        mp.set_info_facts(ModelRc::from(models.info_facts.clone()));
        mp.set_host_network_options(ModelRc::from(models.host_network.clone()));
        mp.set_host_relay_options(ModelRc::from(models.host_relay.clone()));
        mp.set_host_game_options(ModelRc::from(models.host_game.clone()));
        mp.set_host_maps(ModelRc::from(models.host_maps.clone()));
        mp.set_host_modes(ModelRc::from(models.host_modes.clone()));
        mp.set_host_eras(ModelRc::from(models.host_eras.clone()));
        mp.set_host_playlist(ModelRc::from(models.host_playlist.clone()));
        mp.set_host_ready_options(ModelRc::from(models.host_ready.clone()));
        mp.set_host_lines(ModelRc::from(models.host_lines.clone()));
        mp.set_host_pages(ModelRc::from(models.host_pages.clone()));
        mp.set_host_settings(ModelRc::from(models.host_settings.clone()));
        models
    }
}

/// Brings a list model to `next` (each row its cells) row by row, comparing what is shown, so an
/// unchanged row is never rewritten (a row's cell model is new each time it is built).
pub(super) fn sync_cells(model: &VecModel<ListEntry>, shown: &std::cell::RefCell<Vec<Vec<String>>>, next: Vec<Vec<String>>) {
    let mut shown = shown.borrow_mut();
    let entry = |cells: &[String]| ListEntry {
        cells: ModelRc::new(VecModel::from(cells.iter().map(|c| SharedString::from(c.as_str())).collect::<Vec<_>>())),
        label_color: Default::default(),
        badge: "".into(),
        disabled: false,
    };
    for (row, cells) in next.iter().enumerate() {
        match shown.get(row) {
            Some(old) if old == cells => {}
            Some(_) => model.set_row_data(row, entry(cells)),
            None => model.push(entry(cells)),
        }
    }
    for row in (next.len()..shown.len()).rev() {
        model.remove(row);
    }
    *shown = next;
}

/// As [`sync_cells`], with a badge on each row (a playlist entry's mod).
pub(super) fn sync_cells_badged(
    model: &VecModel<ListEntry>,
    shown: &std::cell::RefCell<Vec<(Vec<String>, String)>>,
    next: Vec<(Vec<String>, String)>,
) {
    let mut shown = shown.borrow_mut();
    let entry = |(cells, badge): &(Vec<String>, String)| ListEntry {
        cells: ModelRc::new(VecModel::from(cells.iter().map(|c| SharedString::from(c.as_str())).collect::<Vec<_>>())),
        label_color: Default::default(),
        badge: badge.as_str().into(),
        disabled: false,
    };
    for (row, cells) in next.iter().enumerate() {
        match shown.get(row) {
            Some(old) if old == cells => {}
            Some(_) => model.set_row_data(row, entry(cells)),
            None => model.push(entry(cells)),
        }
    }
    for row in (next.len()..shown.len()).rev() {
        model.remove(row);
    }
    *shown = next;
}

/// Labels of a `host_choices` list as Slint strings.
fn choice_labels(choices: &[(String, String)]) -> Vec<SharedString> {
    choices
        .iter()
        .map(|(_, label)| SharedString::from(label.as_str()))
        .collect()
}

/// Resolves a server's current battle still source `(cache_key, root_dir, rel_path)` from
/// the player's prepared files so [`super::slint_pictures::AsyncPictureCache`] can decode it
/// off the render thread. Without a root, the path is the map's picture as the map lists show it
/// (an add-on's 2004 map: the game has no plan of it).
fn still_source(
    shell: &ShellHost,
    server: &bfe_online::browser::ServerEntry,
) -> Option<(String, Option<std::path::PathBuf>, String)> {
    let family = current_game(server)?;
    let map = server
        .battle
        .as_ref()
        .map(|b| b.map.as_str())
        .filter(|m| !m.is_empty())?;
    let data = &shell.app.data;
    let content = shell.content_dir.as_ref()?;
    if !data.prepared_games()[usize::from(family == bfe_family::GameFamily::Swbf2)] {
        return None;
    }
    let (root, path) = match family {
        bfe_family::GameFamily::Swbf2 => {
            let bare = bfe_family::swbf2::bare_map(map).unwrap_or(map);
            (
                Some(bfe_shell::data::swbf2_dir(content)),
                data.swbf2_pictures.get(bare)?.clone(),
            )
        }
        bfe_family::GameFamily::Swbf1 => {
            let shown = data
                .maps
                .iter()
                .find(|m| m.family == family && m.has_browser_id(map))?;
            match data.textures.get(&shown.preview_still()).filter(|_| shown.mod_id.is_none()) {
                Some(url) => (
                    Some(bfe_content::layout::family_dir(content, family)),
                    url.trim_start_matches('/').to_string(),
                ),
                None => (None, data.map_pictures.get(&shown.prefixed_id())?.clone()),
            }
        }
    };
    Some((format!("{}/{map}", family.as_str()), root, path))
}

/// A playlist's rows as the shared picker shows them: the game, the map's
/// name, the mode and the era, both games in one list.
pub(super) fn playlist_cells(data: &bfe_shell::data::ShellData, playlist: &[bfe_shell::launch::PlaylistEntry]) -> Vec<Vec<String>> {
    playlist_rows(data, playlist).into_iter().map(|(cells, _)| cells).collect()
}

/// As [`playlist_cells`], each row with the name of the mod its map came from
/// (empty for the game's own maps), so a playlist entry keeps its source.
pub(super) fn playlist_rows(data: &bfe_shell::data::ShellData, playlist: &[bfe_shell::launch::PlaylistEntry]) -> Vec<(Vec<String>, String)> {
    let known: Vec<picker::PickMap> = [bfe_family::GameFamily::Swbf1, bfe_family::GameFamily::Swbf2]
        .into_iter()
        .flat_map(|family| picker::maps_of(data, family))
        .collect();
    playlist
        .iter()
        .map(|entry| {
            let game = match entry.family {
                bfe_family::GameFamily::Swbf1 => "BF",
                bfe_family::GameFamily::Swbf2 => "BFII",
            };
            let map = known.iter().find(|m| m.family == entry.family && m.id == entry.map);
            let name = map.map_or_else(|| entry.map.to_uppercase(), |m| m.name.clone());
            let mode = map
                .and_then(|m| m.modes.iter().find(|mode| mode.code == entry.mode))
                .map_or_else(|| entry.mode.to_uppercase(), |mode| mode.label.clone());
            let era = host::era_short(entry.era.as_deref().unwrap_or("cw")).to_string();
            let badge = map.map(super::slint_ia::mod_badge).unwrap_or_default();
            (vec![game.to_string(), browser_label(&name).to_string(), browser_label(&mode).to_string(), era], badge)
        })
        .collect()
}

/// A settings control as its row shows it.
pub(super) fn setting_row(control: &match_pages::Control, values: &match_pages::Values) -> SettingRow {
    let value = match_pages::value(values, control.id);
    let (slider, fraction) = match control.kind {
        match_pages::Kind::Slider { min, max, .. } if max > min => (true, (value - min) as f32 / (max - min) as f32),
        match_pages::Kind::Slider { .. } => (true, 0.0),
        match_pages::Kind::Choice(_) => (false, 0.0),
    };
    SettingRow {
        label: if control.id == "heroAtTime" && bfe_render::hud_model2::language::active().code() == "fr" { "Délai de déblocage" } else { caption(control.label) }.into(),
        value: caption(&match_pages::shown(values, control.id)).into(),
        slider,
        fraction,
        wired: control.wired,
        help: caption(control.help).into(),
    }
}

/// The value a control takes when its row is stepped (arrows, keys): a slider moves one step,
/// a choice goes round its names.
pub(super) fn stepped_value(control: &match_pages::Control, values: &match_pages::Values, delta: i32) -> i32 {
    let value = match_pages::value(values, control.id);
    match control.kind {
        match_pages::Kind::Slider { step, .. } => value + delta * step.max(1),
        match_pages::Kind::Choice(names) => (value + delta).rem_euclid(names.len().max(1) as i32),
    }
}

/// The value a slider takes when it is dragged to `fraction` of its track.
pub(super) fn moved_value(control: &match_pages::Control, fraction: f32) -> Option<i32> {
    match control.kind {
        match_pages::Kind::Slider { min, max, .. } => Some(min + ((max - min) as f32 * fraction.clamp(0.0, 1.0)).round() as i32),
        match_pages::Kind::Choice(_) => None,
    }
}

/// A key changing the form wins over the last frame. Otherwise a newly opened
/// field takes focus from a previous one that is still open in Slint.
fn host_choice(shown: Option<usize>, form: Option<usize>, fields: [(usize, bool); 4]) -> Option<usize> {
    if shown != form {
        return form;
    }
    fields.into_iter()
        .filter_map(|(field, open)| open.then_some(field))
        .max_by_key(|&field| Some(field) != shown)
}

#[test]
fn host_dropdown_follows_keys_pointer_and_dismissal() {
    let closed = [(1, false), (5, false), (9, false), (10, false)];
    for (i, (field, _)) in closed.into_iter().enumerate() {
        let mut open = closed;
        open[i].1 = true;
        let choice = Some(field);
        assert_eq!(host_choice(None, choice, closed), choice, "key opens");
        assert_eq!(host_choice(None, None, open), choice, "pointer opens");
        assert_eq!(host_choice(choice, choice, open), choice, "cursor moves");
        assert_eq!(host_choice(choice, None, open), None, "key closes");
        assert_eq!(host_choice(choice, choice, closed), None, "pointer closes");
    }
    let both = [(1, true), (5, true), (9, false), (10, false)];
    assert_eq!(host_choice(Some(1), Some(1), both), Some(5));
    assert_eq!(host_choice(Some(5), Some(5), both), Some(1));
}

#[derive(Debug)]
pub(super) enum MpAction {
    /// The password prompt's field, tick and buttons.
    /// The prompt's password as typed (a `Secret`: its Debug prints nothing).
    PasswordEdited(bfe_shell::screens::password::Secret),
    PasswordSubmit,
    PasswordCancel,
    TabCreate,
    SourceSelected(i32),
    SearchEdited(String),
    SearchSubmitted(String),
    MapSelected(i32),
    EraSelected(i32),
    PingSelected(i32),
    ModsSelected(i32),
    ToggleHideFull,
    ToggleHideEmpty,
    SortBy(i32),
    RowSelected(i32),
    RowDoubleClicked(i32),
    ReviewNotice,
    Refresh,
    DirectConnect,
    JoinSelected,
    SpectateSelected,
    Back,
    OpenSponsorUrl(String),
    HostNameEdited(String),
    HostScenario(HostControl),
    /// The page's password as typed (a `Secret`: its Debug prints nothing).
    HostPasswordEdited(bfe_shell::screens::password::Secret),
    HostFieldFocused(i32),
    HostNetworkSelected(i32),
    HostRelaySelected(i32),
    HostGameSelected(i32),
    HostMapSelected(i32),
    HostSelectAll,
    HostModeToggled(i32),
    HostEraToggled(i32),
    HostAdd,
    HostPlaylistSelected(i32),
    HostRemove,
    HostRemoveAll,
    HostMove(i32),
    HostReadySelected(i32),
    HostPageChosen(i32),
    HostSettingStepped(i32, i32),
    HostSettingMoved(i32, f32),
    HostSubmit,
    HostClose,
    DirectAddressEdited(String),
    DirectPortEdited(String),
    DirectFieldFocused(i32),
    DirectSubmit,
    DirectSpectate,
    DirectCancel,
    /// Accept clicked with the notice version the dialog shows (`bridge.request('accept', notice.version)`).
    NoticeAccept(String),
    /// Second phase of accept: the frame showing `Saving your choice…` has been drawn, so write consent now.
    NoticeCommit,
    NoticeDecline,
}

/// A text field of the multiplayer screens, or the mod manager's link field, holds the keys.
fn text_focused(root: &super::slint_ui::GameUi) -> bool {
    root.global::<MpModel>().get_any_input_focused()
        || root.global::<super::slint_ui::ModsModel>().get_link_focused()
}

/// A shell text field takes the pad's buttons as typing. A field keeps its focus under a
/// message (a refused Direct Connection address), whose buttons then have the pad. The shell
/// is asked for the message: several presses can arrive before the page shows it.
pub(super) fn pad_types(root: &super::slint_ui::GameUi, app: &ShellApp) -> bool {
    app.popup.is_none()
        && !root.get_theme_picker_open()
        && (root.get_profile_editing() || text_focused(root))
}

/// A message is over Direct Connection: the keys and the input method are the message's, and
/// the box under it keeps its focus for afterwards.
pub(super) fn direct_covered(root: &super::slint_ui::GameUi) -> bool {
    let mp = root.global::<MpModel>();
    mp.get_direct_active() && (root.get_popup_open() || mp.get_notice_active())
}

/// Lets the page act on focus that has moved. Slint runs these handlers once a frame, but
/// several presses can arrive in one, each meant for the control the last one moved to.
pub(super) fn settle_direct(root: &super::slint_ui::GameUi) {
    if root.global::<MpModel>().get_direct_active() {
        slint::platform::update_timers_and_animations();
    }
}

/// A pad poll can move focus or open a message even when frame pacing skips
/// the next draw. Update the page before the next desktop event in that case.
pub(super) fn direct_changed(root: &super::slint_ui::GameUi, app: &ShellApp) -> bool {
    let mp = root.global::<MpModel>();
    let open = app.stack.last() == Some(&ScreenId::DirectConnect);
    open != mp.get_direct_active()
        || open && (mp.get_direct_focus() != app.direct_field as i32 || root.get_popup_open() != app.popup.is_some())
}

/// Shows Direct Connection as the shell has it now, before the next press of a pad.
pub(super) fn project_direct(root: &super::slint_ui::GameUi, app: &ShellApp) {
    let mp = root.global::<MpModel>();
    let open = app.stack.last() == Some(&ScreenId::DirectConnect);
    if open {
        mp.set_direct_active(true);
        sync_direct(&mp, app);
        settle_direct(root);
    } else if mp.get_direct_active() {
        mp.set_direct_active(false);
    }
}

fn sync_direct(mp: &MpModel, app: &ShellApp) {
    if !mp.get_direct_addr_focused() && mp.get_direct_address().as_str() != app.direct_connect_draft {
        mp.set_direct_address(app.direct_connect_draft.clone().into());
    }
    if !mp.get_direct_port_focused() && mp.get_direct_port().as_str() != app.direct_port_draft {
        mp.set_direct_port(app.direct_port_draft.clone().into());
    }
    mp.set_direct_focus(app.direct_field as i32);
}

impl SlintHost {
    pub(super) fn register_mp_callbacks(&self) {
        let mp = self.root.global::<MpModel>();
        let actions = &self.actions;

        {
            let q = actions.clone();
            mp.on_tab_create(move || q.borrow_mut().push(UiAction::Mp(MpAction::TabCreate)));
        }
        {
            let q = actions.clone();
            mp.on_source_selected(move |idx| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::SourceSelected(idx)));
            });
        }
        {
            let q = actions.clone();
            mp.on_search_edited(move |val| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::SearchEdited(val.into())));
            });
        }
        {
            let q = actions.clone();
            mp.on_search_submitted(move |val| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::SearchSubmitted(val.into())));
            });
        }
        {
            let q = actions.clone();
            mp.on_map_selected(move |idx| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::MapSelected(idx)));
            });
        }
        {
            let q = actions.clone();
            mp.on_era_selected(move |idx| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::EraSelected(idx)));
            });
        }
        {
            let q = actions.clone();
            mp.on_ping_selected(move |idx| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::PingSelected(idx)));
            });
        }
        {
            let q = actions.clone();
            mp.on_mods_selected(move |idx| {
                q.borrow_mut().push(UiAction::Mp(MpAction::ModsSelected(idx)));
            });
        }
        {
            let q = actions.clone();
            mp.on_toggle_hide_full(move || {
                q.borrow_mut().push(UiAction::Mp(MpAction::ToggleHideFull));
            });
        }
        {
            let q = actions.clone();
            mp.on_toggle_hide_empty(move || {
                q.borrow_mut().push(UiAction::Mp(MpAction::ToggleHideEmpty));
            });
        }
        {
            let q = actions.clone();
            mp.on_sort_by(move |col| {
                q.borrow_mut().push(UiAction::Mp(MpAction::SortBy(col)));
            });
        }
        {
            let q = actions.clone();
            mp.on_row_selected(move |idx| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::RowSelected(idx)));
            });
        }
        {
            let q = actions.clone();
            mp.on_row_double_clicked(move |idx| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::RowDoubleClicked(idx)));
            });
        }
        {
            let q = actions.clone();
            mp.on_review_notice(move || {
                q.borrow_mut().push(UiAction::Mp(MpAction::ReviewNotice));
            });
        }
        {
            let q = actions.clone();
            mp.on_refresh(move || {
                q.borrow_mut().push(UiAction::Mp(MpAction::Refresh));
            });
        }
        {
            let q = actions.clone();
            mp.on_direct_connect(move || {
                q.borrow_mut().push(UiAction::Mp(MpAction::DirectConnect));
            });
        }
        {
            let q = actions.clone();
            mp.on_spectate_selected(move || q.borrow_mut().push(UiAction::Mp(MpAction::SpectateSelected)));
        }
        {
            let q = actions.clone();
            mp.on_join_selected(move || {
                q.borrow_mut().push(UiAction::Mp(MpAction::JoinSelected));
            });
        }
        {
            let q = actions.clone();
            mp.on_back(move || {
                q.borrow_mut().push(UiAction::Mp(MpAction::Back));
            });
        }
        {
            let q = actions.clone();
            mp.on_open_sponsor_url(move |url| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::OpenSponsorUrl(url.into())));
            });
        }

        // Host dialog callbacks
        {
            let q = actions.clone();
            mp.on_host_name_edited(move |val| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::HostNameEdited(val.into())));
            });
        }
        {
            let q = actions.clone();
            mp.on_host_password_edited(move |val| {
                let typed = bfe_shell::screens::password::Secret::new(val.as_str());
                q.borrow_mut().push(UiAction::Mp(MpAction::HostPasswordEdited(typed)));
            });
        }
        macro_rules! host_callback {
            ($setter:ident, |$($arg:ident),*| $action:expr) => {{
                let q = actions.clone();
                mp.$setter(move |$($arg),*| q.borrow_mut().push(UiAction::Mp($action)));
            }};
        }
        host_callback!(on_scenario_edit, | | MpAction::HostScenario(HostControl::EditScenario));
        host_callback!(on_scenario_name_edited, |name| MpAction::HostScenario(HostControl::ScenarioName(name.into())));
        host_callback!(on_scenario_label_edited, |label| MpAction::HostScenario(HostControl::ScenarioLabel(label.into())));
        host_callback!(on_scenario_step, |delta| MpAction::HostScenario(HostControl::ScenarioRule(delta)));
        host_callback!(on_scenario_gameplay_step, |index, delta| MpAction::HostScenario(HostControl::ScenarioGameplayRule(index as usize, delta)));
        host_callback!(on_scenario_save, |copy| MpAction::HostScenario(HostControl::SaveScenario { copy }));
        host_callback!(on_host_field_focused, |idx| MpAction::HostFieldFocused(idx));
        host_callback!(on_host_network_selected, |idx| MpAction::HostNetworkSelected(idx));
        host_callback!(on_host_relay_selected, |idx| MpAction::HostRelaySelected(idx));
        host_callback!(on_host_game_selected, |idx| MpAction::HostGameSelected(idx));
        host_callback!(on_host_map_selected, |idx| MpAction::HostMapSelected(idx));
        host_callback!(on_host_select_all, | | MpAction::HostSelectAll);
        host_callback!(on_host_mode_toggled, |idx| MpAction::HostModeToggled(idx));
        host_callback!(on_host_era_toggled, |idx| MpAction::HostEraToggled(idx));
        host_callback!(on_host_add, | | MpAction::HostAdd);
        host_callback!(on_host_playlist_selected, |idx| MpAction::HostPlaylistSelected(idx));
        host_callback!(on_host_remove, | | MpAction::HostRemove);
        host_callback!(on_host_remove_all, | | MpAction::HostRemoveAll);
        host_callback!(on_host_move, |delta| MpAction::HostMove(delta));
        host_callback!(on_host_ready_selected, |idx| MpAction::HostReadySelected(idx));
        host_callback!(on_host_page_chosen, |idx| MpAction::HostPageChosen(idx));
        host_callback!(on_host_setting_stepped, |idx, delta| MpAction::HostSettingStepped(idx, delta));
        host_callback!(on_host_setting_moved, |idx, fraction| MpAction::HostSettingMoved(idx, fraction));
        {
            let q = actions.clone();
            mp.on_host_submit(move || {
                q.borrow_mut().push(UiAction::Mp(MpAction::HostSubmit));
            });
        }
        {
            let q = actions.clone();
            mp.on_host_close(move || {
                q.borrow_mut().push(UiAction::Mp(MpAction::HostClose));
            });
        }

        // Direct connect callbacks
        host_callback!(on_direct_field_focused, |idx| MpAction::DirectFieldFocused(idx));
        {
            let q = actions.clone();
            mp.on_direct_address_edited(move |val| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::DirectAddressEdited(val.into())));
            });
        }
        {
            let q = actions.clone();
            mp.on_direct_port_edited(move |val| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::DirectPortEdited(val.into())));
            });
        }
        {
            let q = actions.clone();
            mp.on_direct_spectate(move || q.borrow_mut().push(UiAction::Mp(MpAction::DirectSpectate)));
        }
        {
            let q = actions.clone();
            mp.on_direct_submit(move || {
                q.borrow_mut().push(UiAction::Mp(MpAction::DirectSubmit));
            });
        }
        {
            let q = actions.clone();
            mp.on_direct_cancel(move || {
                q.borrow_mut().push(UiAction::Mp(MpAction::DirectCancel));
            });
        }
        {
            let q = actions.clone();
            mp.on_password_edited(move |val| {
                let typed = bfe_shell::screens::password::Secret::new(val.as_str());
                q.borrow_mut().push(UiAction::Mp(MpAction::PasswordEdited(typed)));
            });
        }
        {
            let q = actions.clone();
            mp.on_password_submit(move || q.borrow_mut().push(UiAction::Mp(MpAction::PasswordSubmit)));
        }
        {
            let q = actions.clone();
            mp.on_password_cancel(move || q.borrow_mut().push(UiAction::Mp(MpAction::PasswordCancel)));
        }

        // Online privacy notice callbacks
        {
            let q = actions.clone();
            mp.on_notice_accept(move |version| {
                q.borrow_mut()
                    .push(UiAction::Mp(MpAction::NoticeAccept(version.into())));
            });
        }
        {
            let q = actions.clone();
            mp.on_notice_decline(move || {
                q.borrow_mut().push(UiAction::Mp(MpAction::NoticeDecline));
            });
        }
    }

    pub(super) fn mp_controls_active(&self) -> bool {
        if self.root.get_gameplay() || !self.root.get_shell_visible() {
            return false;
        }
        let mp = self.root.global::<MpModel>();
        mp.get_browser_active()
            || mp.get_host_active()
            || mp.get_direct_active()
            || mp.get_notice_active()
    }

    /// An Instant Action or Host Server dropdown owns the menu keys.
    pub(super) fn picker_list_open(&self) -> bool {
        let (mp, ia) = (self.root.global::<MpModel>(), self.root.global::<super::slint_ui::IaModel>());
        // Only on the screen that shows the picker: a list left open on a screen that has gone
        // never takes another screen's Escape.
        (mp.get_host_active() && (mp.get_host_network_open() || mp.get_host_relay_open()
            || mp.get_host_games_open() || mp.get_host_ready_open()))
            || (self.root.get_active_screen() == "ia" && (ia.get_setup_games_open() || ia.get_setup_ready_open()))
    }

    fn close_host_lists(&self) {
        let mp = self.root.global::<MpModel>();
        mp.set_host_network_open(false);
        mp.set_host_relay_open(false);
        mp.set_host_games_open(false);
        mp.set_host_ready_open(false);
    }

    /// Closes the open dropdown (Escape), leaving the screen as it is.
    pub(super) fn close_picker_lists(&self) {
        self.close_host_lists();
        let ia = self.root.global::<super::slint_ui::IaModel>();
        ia.set_setup_games_open(false);
        ia.set_setup_ready_open(false);
    }

    /// One of the server browser's lists (source, maps, eras, ping, mods) is open.
    pub(super) fn browser_list_open(&self) -> bool {
        let mp = self.root.global::<MpModel>();
        mp.get_browser_active()
            && (mp.get_source_open() || mp.get_map_open() || mp.get_era_open() || mp.get_ping_open() || mp.get_mods_open())
    }

    /// Closes the server browser's lists (Escape, or the browser leaving the window).
    pub(super) fn close_browser_lists(&self) {
        let mp = self.root.global::<MpModel>();
        mp.set_source_open(false);
        mp.set_map_open(false);
        mp.set_era_open(false);
        mp.set_ping_open(false);
        mp.set_mods_open(false);
    }

    /// A text field of the multiplayer screens, or the mod manager's link field, holds the keys.
    pub(super) fn mp_text_focused(&self) -> bool {
        text_focused(&self.root)
    }

    /// A text box of the host form or of Direct Connection holds the keys: Tab there is the
    /// form's own step.
    pub(super) fn form_text_focused(&self) -> bool {
        let mp = self.root.global::<MpModel>();
        mp.get_host_active() && (mp.get_host_name_focused() || mp.get_host_password_focused() || mp.get_scenario_focused())
            || mp.get_direct_active() && (mp.get_direct_addr_focused() || mp.get_direct_port_focused())
    }

    /// The shell is not drawn (a battle is loading, running or being hosted): none of the multiplayer
    /// screens or dialogs may stay on, and their state starts fresh the next time the shell shows.
    pub(super) fn hide_mp(&mut self) {
        self.close_browser_lists();
        self.close_picker_lists();
        let mp = self.root.global::<MpModel>();
        mp.set_browser_active(false);
        mp.set_modal_open(false);
        mp.set_host_active(false);
        mp.set_direct_active(false);
        mp.set_notice_active(false);
        mp.set_notice_busy(false);
        mp.set_notice_status_text("".into());
        mp.set_notice_status_error(false);
        mp.set_has_selected_server(false);
        mp.set_has_preview_image(false);
    }

    pub(super) fn sync_mp(&mut self, shell: &mut ShellHost) {
        let current = shell.app.current_screen();
        let top_non_popup = if current == ScreenId::Popup {
            shell.app.stack.last().copied().unwrap_or(ScreenId::Main)
        } else {
            current
        };
        let base_screen = if matches!(
            top_non_popup,
            ScreenId::DirectConnect | ScreenId::HostDialog
        ) {
            shell
                .app
                .stack
                .iter()
                .rev()
                .skip(1)
                .copied()
                .find(|id| *id != ScreenId::Popup)
                .unwrap_or(ScreenId::Multiplayer)
        } else {
            top_non_popup
        };

        let mp_active = matches!(
            base_screen,
            ScreenId::Multiplayer
                | ScreenId::MultiplayerList(_)
                | ScreenId::HostDialog
                | ScreenId::DirectConnect
        ) || matches!(
            current,
            ScreenId::Multiplayer
                | ScreenId::MultiplayerList(_)
                | ScreenId::HostDialog
                | ScreenId::DirectConnect
        );
        let host_active = top_non_popup == ScreenId::HostDialog;
        let direct_active = top_non_popup == ScreenId::DirectConnect;
        let (notice_active, notice_selected, notice_paragraphs) = match &shell.app.popup {
            Some(PopupState::OnlineNotice {
                message,
                selected_accept,
            }) => {
                let paras: Vec<SharedString> = message
                    .split("\n\n")
                    .skip(1)
                    .map(notice_paragraph)
                    .collect();
                (true, if *selected_accept { 1 } else { 0 }, Some(paras))
            }
            _ => (false, 0, None),
        };
        let any_modal = direct_active
            || notice_active
            || shell.app.popup.is_some()
            || shell.app.profile.editing
            || shell.page.discord_offer
            || shell.steam_offer.open;

        let mp = self.root.global::<MpModel>();
        // No dropdown behind a dialog or a different page may keep taking the controller.
        if !mp_active || host_active || any_modal || shell.app.password_prompt.is_some() {
            self.close_browser_lists();
        }
        if mp.get_host_active() && !host_active {
            self.close_host_lists();
            self.mp_models.host_choice_shown = None;
        }
        // The Host Server screen is a page of its own: the browser is not drawn under it.
        mp.set_browser_active(mp_active && !host_active);
        mp.set_modal_open(any_modal);
        mp.set_host_active(host_active);
        mp.set_direct_active(direct_active);
        mp.set_notice_active(notice_active);
        mp.set_notice_selected(notice_selected);
        mp.set_notice_version(ONLINE_NOTICE_VERSION.into());
        // The team limit is the simulation's (`MAX_TEAM_SIZE`).
        mp.set_max_team_size(bfe_sim::battle::roster::MAX_TEAM_SIZE as i32);
        if !notice_active && (mp.get_notice_busy() || !mp.get_notice_status_text().is_empty()) {
            // A closed notice starts fresh the next time it opens.
            mp.set_notice_busy(false);
            mp.set_notice_status_text("".into());
            mp.set_notice_status_error(false);
        }
        if let Some(paras) = notice_paragraphs {
            sync_rows(&self.mp_models.notice_paragraphs, &paras);
        }

        if mp_active {
            shell.sync_page_browser();
            self.sync_mp_browser(shell);
        }
        if host_active {
            self.sync_mp_host(shell);
        }
        if direct_active {
            self.sync_mp_direct(shell);
        }
        self.sync_mp_password(shell);
    }

    /// The password prompt: open while the shell holds one; the typed text stays the
    /// field's own (never read back from the model), the note says why it is asked again.
    fn sync_mp_password(&mut self, shell: &ShellHost) {
        let mp = self.root.global::<MpModel>();
        let prompt = shell.app.password_prompt.as_ref();
        let open = prompt.is_some();
        if mp.get_password_active() != open {
            mp.set_password_active(open);
            // A prompt starts empty; a closed one keeps nothing.
            mp.set_password_draft("".into());
        }
        let (server, note) = prompt.map_or((String::new(), String::new()), |p| {
            (bfe_online::text::display_text(&p.server_name, 80), p.message.clone().unwrap_or_default())
        });
        // Each ask (also a refused password asked again after a battle that never drew this page)
        // starts with an empty field.
        let ask = shell.app.password_asks as i32;
        if mp.get_password_ask() != ask {
            mp.set_password_ask(ask);
            mp.set_password_draft("".into());
        }
        if mp.get_password_server().as_str() != server {
            mp.set_password_server(server.into());
        }
        if mp.get_password_note().as_str() != note {
            mp.set_password_note(note.into());
        }
    }

    fn sync_mp_browser(&mut self, shell: &ShellHost) {
        let mp = self.root.global::<MpModel>();
        let browser = &shell.browser;
        let source = browser.source();
        mp.set_source_index(if source == Source::Lan { 1 } else { 0 });

        let filters = browser.filters();
        if !mp.get_search_focused() && mp.get_search_value().as_str() != filters.name {
            mp.set_search_value(filters.name.clone().into());
        }

        // Map filter options: ALL MAPS + extracted maps. The list follows the content index, so
        // its labels are built only when the map count changes; the selection is found without
        // building anything.
        let extracted = || {
            shell
                .app
                .data
                .maps
                .iter()
                .filter(|m| m.extracted != Some(false))
        };
        let map_idx = extracted()
            .position(|m| m.has_browser_id(&filters.map))
            .map_or(0, |at| at + 1);
        if self.mp_models.map_options_key != Some((shell.app.data.maps.len(), bfe_render::hud_model2::catalog::message_locale())) {
            let choices = |labels: &[&str]| -> ModelRc<SharedString> {
                ModelRc::new(VecModel::from(labels.iter().map(|label| browser_label(label)).collect::<Vec<_>>()))
            };
            mp.set_era_options(choices(&["ALL ERAS", "CLONE WARS", "GALACTIC CIVIL WAR"]));
            mp.set_ping_options(choices(&["ANY PING", "UNDER 50 MS", "UNDER 100 MS", "UNDER 150 MS"]));
            let labels: Vec<SharedString> = std::iter::once(browser_label("ALL MAPS"))
                .chain(extracted().map(|m| browser_label(&m.name.to_uppercase())))
                .collect();
            sync_rows(&self.mp_models.map_options, &labels);
            self.mp_models.map_options_key = Some((shell.app.data.maps.len(), bfe_render::hud_model2::catalog::message_locale()));
        }
        mp.set_map_index(map_idx as i32);

        // Era filter options
        let era_idx = match filters.era.as_str() {
            "cw" => 1,
            "gcw" => 2,
            _ => 0,
        };
        mp.set_era_index(era_idx);

        // Ping filter options
        let ping_idx = PingFilter::ALL
            .iter()
            .position(|p| *p == filters.ping)
            .unwrap_or(0);
        mp.set_ping_index(ping_idx as i32);

        // The Mods filter appears once a listed server runs mods (or while it is set).
        let mods_idx = match filters.mods {
            bfe_online::ModsFilter::All => 0,
            bfe_online::ModsFilter::ClassicOnly => 1,
            bfe_online::ModsFilter::ModdedOnly => 2,
        };
        mp.set_mods_index(mods_idx);
        let show_mods = mods_idx != 0 || browser.inner.servers().iter().any(|s| !s.mods.is_empty());
        mp.set_mods_filter_shown(show_mods);
        if !show_mods {
            mp.set_mods_open(false);
        }

        mp.set_hide_full(filters.hide_full);
        mp.set_hide_empty(filters.hide_empty);
        mp.set_is_filtered(filters.is_filtered());

        // Sort specification
        let sort = browser.sort_spec();
        let sort_col = SortColumn::ALL
            .iter()
            .position(|c| *c == sort.column)
            .unwrap_or(5) as i32;
        mp.set_sort_column(sort_col);
        mp.set_sort_dir(sort.dir as i32);

        // Browser state & error
        let (state_str, err_str) = match browser.state() {
            BrowserState::Loading => ("loading", String::new()),
            BrowserState::Notice => ("notice", String::new()),
            BrowserState::Error(msg) => ("error", msg.clone()),
            BrowserState::Idle | BrowserState::Ready => ("ready", String::new()),
        };
        mp.set_browser_state(state_str.into());
        mp.set_browser_error(err_str.into());

        // Rows
        let contract = ServerContract::current();
        let rows = browser.rows();
        let total_servers = browser.inner.servers().len();
        let selected_id = browser.selected().map(|s| s.id.as_str());
        let mut selected_idx: i32 = -1;
        let mut row_items = Vec::with_capacity(rows.len());
        let mut total_players: u32 = 0;
        let mut logos = self.mp_models.logos.borrow_mut();
        // The logos the directory names for the listed servers (a LAN list names none).
        let listed: std::collections::HashSet<&str> = if source == Source::Lan {
            Default::default()
        } else {
            browser.inner.servers().iter().filter_map(|s| s.logo.as_deref()).collect()
        };
        logos.poll(&listed);
        // The games this player has prepared, `[2004, 2005]`: what each row's
        // join is measured against.
        let prepared = shell.app.data.prepared_games();

        let catalog: Vec<MapCatalogEntry> =
            shell.app.data.maps.iter().map(bfe_shell::data::ShellMap::browser_catalog_entry).collect();
        for (idx, s) in rows.iter().enumerate() {
            total_players += s.players;
            if selected_id == Some(s.id.as_str()) {
                selected_idx = idx as i32;
            }
            let b = s.battle.as_ref();
            let map_name_str = b
                .map(|v| {
                    if let Some(title) = swbf2_battle_title(s, &catalog) {
                        title
                    } else if !v.map_name.is_empty() {
                        v.map_name.clone()
                    } else if let Some(m) = shell.app.data.maps.iter().find(|m| m.has_browser_id(&v.map)) {
                        m.name.clone()
                    } else if !v.map.is_empty() {
                        v.map.clone()
                    } else {
                        "-".into()
                    }
                })
                .unwrap_or_else(|| "-".into());
            let mode_str = b
                .map(|v| {
                    if v.mode.is_empty() {
                        "-".into()
                    } else if current_game(s) == Some(bfe_family::GameFamily::Swbf2) {
                        swbf2_mode_name(&shell.app.data, &v.map, &v.era, &v.mode)
                    } else {
                        mode_label(&v.mode)
                    }
                })
                .unwrap_or_else(|| "-".into());
            let era_str = b
                .map(|v| {
                    let lbl = era_label(&v.era);
                    if lbl.is_empty() {
                        "-".into()
                    } else {
                        lbl
                    }
                })
                .unwrap_or_else(|| "-".into());
            let (ping_q, _) = ping_quality(s.latency_ms);
            let ping_text = browser_label(&bfe_online::ping_text(s));
            let fill = if s.max_players > 0 {
                (s.players as f32 / s.max_players as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            // JOIN works for a server of this version whose playlist has a
            // battle the player can play (the battles of a game not prepared are
            // sat out); a server only of such a game offers ADD instead.
            let join = join_for(s, &contract, prepared);
            let is_compat = compatible(s, &contract) && !matches!(join, JoinFor::NeedsGame(_));
            let games = playlist_games(s);
            // A 2004-only player hears of the 2005 game only where a playlist needs it.
            let games_text = if prepared[1] || games[1] { games_badge(games) } else { "" };

            // A sponsored server's logo: only rows of the online directory name one.
            let logo = if source == Source::Lan { None } else { s.logo.as_deref().and_then(|hash| logos.image(hash)) };
            row_items.push(BrowserRowItem {
                has_logo: logo.is_some(),
                logo: logo.unwrap_or_default(),
                id: s.id.clone().into(),
                name: shown_name(&s.name).into(),
                players_text: format!("{}/{}", s.players, s.max_players).into(),
                fill_ratio: fill,
                map_name: browser_label(&map_name_str),
                mode_label: browser_label(&mode_str),
                era_label: browser_label(&era_str),
                ping_text,
                ping_bars: ping_q.bars() as i32,
                location: (if s.location.is_empty() {
                    "-".to_string()
                } else {
                    bfe_online::text::display_text(&s.location, 80)
                })
                .into(),
                country: country_of(s).into(),
                compatible: is_compat,
                // A server running mods says so (an unmodded server's row is as before).
                tag: if join_tag(join).is_empty() && !s.mods.is_empty() { "MODS".into() } else { browser_label(join_tag(join)) },
                games: games_text.into(),
                locked: s.password,
            });
        }

        sync_rows(&self.mp_models.server_rows, &row_items);
        mp.set_selected_row_index(selected_idx);

        // Status line (`count` + `updated`)
        let count_label = if matches!(browser.state(), BrowserState::Ready | BrowserState::Idle) {
            let filtered_out = total_servers.saturating_sub(rows.len());
            let filtered_suffix = if filtered_out > 0 {
                format!("  \u{00b7}  {filtered_out} FILTERED OUT")
            } else {
                String::new()
            };
            format!(
                "{} {}  \u{00b7}  {} {}{}",
                rows.len(),
                caption(if rows.len() == 1 { "SERVER" } else { "SERVERS" }),
                total_players,
                caption(if total_players == 1 {
                    "PLAYER"
                } else {
                    "PLAYERS"
                }),
                filtered_suffix
            )
        } else {
            String::new()
        };
        mp.set_count_label(count_label.into());
        let updated_label = match browser.state() {
            BrowserState::Loading => "SEARCHING\u{2026}".to_string(),
            BrowserState::Ready | BrowserState::Idle => {
                if !browser.inner.stale().is_empty() {
                    "CAN'T UPDATE, RETRYING\u{2026}".to_string()
                } else {
                    "UPDATED JUST NOW".to_string()
                }
            }
            _ => String::new(),
        };
        mp.set_updated_label(caption(&updated_label).into());

        // Selected server `GAME INFO` panel + map preview texture
        if let Some(selected) = browser.selected() {
            let info = browser.describe(selected, &catalog);
            mp.set_has_selected_server(true);
            mp.set_preview_caption(browser_label(&info.preview_caption));
            mp.set_info_name(shown_name(&selected.name).into());
            // Which games its playlist needs, and, when that limits this player's
            // join, why, in one sentence before the server's own description.
            let prepared = shell.app.data.prepared_games();
            let games = playlist_games(selected);
            let join = join_for(selected, &ServerContract::current(), prepared);
            let mut lines = Vec::new();
            if join != JoinFor::Now {
                let reason = if bfe_render::hud_model2::language::active().code() == "fr" {
                    match join {
                        JoinFor::NeedsGame(game) => format!("Ce serveur nécessite {}. Choisissez « {} » pour préparer le jeu.", game.title(), caption(add_game_label(game))),
                        JoinFor::SitsOut(game) => format!("Vous pouvez rejoindre la partie. Les cartes de {} seront ignorées tant que ce jeu ne sera pas préparé.", game.title()),
                        JoinFor::OtherVersion => "Ce serveur utilise une autre version de Battlefront Eternal.".into(),
                        JoinFor::Unknown => "Cette version ne reconnaît pas le jeu du serveur.".into(),
                        JoinFor::Now => String::new(),
                    }
                } else if bfe_render::hud_model2::language::active().code() == "de" {
                    match join {
                        JoinFor::NeedsGame(game) => format!("Dieser Server benötigt {}. Wähle „{}“, um das Spiel vorzubereiten.", game.title(), caption(add_game_label(game))),
                        JoinFor::SitsOut(game) => format!("Du kannst beitreten. Karten für {} werden übersprungen, bis das Spiel vorbereitet ist.", game.title()),
                        JoinFor::OtherVersion => "Dieser Server verwendet eine andere Version von Battlefront Eternal.".into(),
                        JoinFor::Unknown => "Diese Version erkennt das Spiel des Servers nicht.".into(),
                        JoinFor::Now => String::new(),
                    }
                } else { join_sentence(join) };
                lines.push(reason);
            }
            if let Some(policy) = &selected.moderation { lines.push(policy.notice()); }
            if !selected.description.is_empty() { lines.push(selected.description.clone()); }
            let description = lines.join(" ");
            mp.set_info_description(bfe_online::text::display_text(&description, 400).into());

            let mut chips: Vec<SharedString> = info
                .chips
                .iter()
                .map(|c| SharedString::from(c.as_str()))
                .collect();
            // A 2005 battle's mode mark in words, as on its row.
            if let (Some(battle), Some(bfe_family::GameFamily::Swbf2)) = (selected.battle.as_ref(), current_game(selected)) {
                let code = mode_label(&battle.mode);
                if let Some(chip) = chips.iter_mut().find(|chip| chip.as_str() == code) {
                    *chip = swbf2_mode_name(&shell.app.data, &battle.map, &battle.era, &battle.mode).into();
                }
            }
            if prepared[1] || games[1] {
                chips.push(games_badge(games).into());
            }
            for chip in &mut chips { *chip = browser_label(chip.as_str()); }
            sync_rows(&self.mp_models.info_chips, &chips);

            let facts: Vec<FactItem> = info
                .facts
                .iter()
                .map(|(k, v)| FactItem {
                    label: caption(k).into(),
                    value: browser_label(v),
                })
                .collect();
            sync_rows(&self.mp_models.info_facts, &facts);
            mp.set_info_country(info.country.into());

            let logo = if source == Source::Lan { None } else { selected.logo.as_deref().and_then(|hash| logos.image(hash)) };
            mp.set_info_has_logo(logo.is_some());
            mp.set_info_logo(logo.clone().unwrap_or_default());
            if let Some(sponsor) = &info.sponsor {
                mp.set_info_has_sponsor(true);
                mp.set_info_sponsor_title(bfe_online::text::display_text(&sponsor.name, 60).into());
                mp.set_info_sponsor_display_link(
                    sponsor.display_link.clone().unwrap_or_default().into(),
                );
                mp.set_info_sponsor_url(sponsor.url.clone().unwrap_or_default().into());
            } else {
                // A sponsored server that names no sponsor still shows its logo.
                mp.set_info_has_sponsor(logo.is_some());
                mp.set_info_sponsor_title("".into());
                mp.set_info_sponsor_display_link("".into());
                mp.set_info_sponsor_url("".into());
            }

            // Both backends keep the same texture while the movie advances.
            // During a delay or a missing movie, use the normal still/mark path.
            let preview = if !shell.preview_movies.has_frame() {
                None
            } else if let Some(graphics) = &shell.native_menu {
                graphics.menu_preview().and_then(|texture| slint::Image::try_from(texture).ok())
            } else {
                let [tw, th] = shell.preview_texture.size();
                (tw > 0 && th > 0).then(|| {
                    // SAFETY: the GL renderer shares the context with ShellHost,
                    // which keeps this RGBA8 texture alive across UI frames.
                    unsafe {
                        slint::BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(
                            shell.preview_texture.texture.0,
                            (tw as u32, th as u32).into(),
                        )
                        .build()
                    }
                })
            };
            if let Some(img) = preview {
                self.mp_models.preview_still = None;
                mp.set_preview_image(img);
                mp.set_has_preview_image(true);
                mp.set_preview_mark("".into());
            } else {
                let fallback_mark = match current_game(selected) {
                    Some(bfe_family::GameFamily::Swbf1) => "BATTLEFRONT\n(2004)",
                    Some(bfe_family::GameFamily::Swbf2) => "BATTLEFRONT\nII\n(2005)",
                    None => "",
                };
                if let Some((key, root, rel_path)) = still_source(shell, selected) {
                    let already_ready = self
                        .mp_models
                        .preview_still
                        .as_ref()
                        .is_some_and(|(cur, ready)| *ready && *cur == key);
                    if !already_ready {
                        let still = match &root {
                            Some(root) => self.pictures.get_still(&key, root, &rel_path),
                            None => self.pictures.get_file(&shell.app.data, &rel_path),
                        };
                        match still {
                            PictureLookup::Ready(Some(still)) => {
                                mp.set_preview_image(still);
                                mp.set_has_preview_image(true);
                                mp.set_preview_mark("".into());
                                self.mp_models.preview_still = Some((key, true));
                            }
                            PictureLookup::Ready(None) => {
                                mp.set_has_preview_image(false);
                                mp.set_preview_mark(fallback_mark.into());
                                self.mp_models.preview_still = Some((key, true));
                            }
                            PictureLookup::Pending => {
                                if self
                                    .mp_models
                                    .preview_still
                                    .as_ref()
                                    .map(|(cur, _)| cur.as_str())
                                    != Some(key.as_str())
                                {
                                    mp.set_has_preview_image(false);
                                    mp.set_preview_mark(fallback_mark.into());
                                    self.mp_models.preview_still = Some((key, false));
                                }
                            }
                        }
                    }
                } else {
                    self.mp_models.preview_still = None;
                    mp.set_has_preview_image(false);
                    mp.set_preview_mark(fallback_mark.into());
                }
            }

            mp.set_spectate_enabled(!selected.spectators.unavailable());
            mp.set_join_enabled(matches!(join, JoinFor::Now | JoinFor::SitsOut(_) | JoinFor::NeedsGame(_)));
            mp.set_join_label(browser_label(match join {
                JoinFor::NeedsGame(family) => add_game_label(family),
                _ => "JOIN",
            }));
        } else {
            mp.set_has_selected_server(false);
            mp.set_has_preview_image(false);
            mp.set_spectate_enabled(false);
            mp.set_join_enabled(false);
            mp.set_join_label(browser_label("JOIN"));
        }

        mp.set_footer_focus(shell.page.browser.focus as i32);
    }

    fn sync_mp_host(&mut self, shell: &mut ShellHost) {
        let mp = self.root.global::<MpModel>();
        // A pointer can toggle a SelectField directly. The keyboard and pad instead open
        // the host form's select and move its cursor. Publish just one open list either way.
        let choice = if mp.get_modal_open() || shell.app.host_form.scenario.is_some() {
            None
        } else {
            host_choice(
                self.mp_models.host_choice_shown,
                shell.app.host_form.choice,
                [
                    (1, mp.get_host_network_open()),
                    (5, mp.get_host_relay_open()),
                    (9, mp.get_host_games_open()),
                    (10, mp.get_host_ready_open()),
                ],
            )
        };
        if shell.app.host_form.choice != choice {
            if let Some(field) = choice {
                shell.app.host_control(HostControl::Select(field));
            } else {
                shell.app.host_form.choice = None;
            }
        }
        self.mp_models.host_choice_shown = choice;
        mp.set_host_network_open(choice == Some(1));
        mp.set_host_relay_open(choice == Some(5));
        mp.set_host_games_open(choice == Some(9));
        mp.set_host_ready_open(choice == Some(10));
        let app = &shell.app;
        let form = &app.host_form;
        let config = &app.host_config;

        // The field keeps what is typed; the model's password (memory only) fills it when the page
        // opens again before the game is closed.
        if !mp.get_host_password_focused() && mp.get_host_password().as_str() != config.password.reveal() {
            mp.set_host_password(config.password.reveal().into());
        }
        // A name typed past what the directory lists is cut back in the field at once.
        let typed_past = mp.get_host_name().as_str().encode_utf16().count() > bfe_shell::screens::SERVER_NAME_MAX_UNITS;
        if (!mp.get_host_name_focused() || typed_past) && mp.get_host_name().as_str() != config.server_name {
            mp.set_host_name(config.server_name.clone().into());
        }
        let index_of = |field: usize| {
            if choice == Some(field) {
                return form.choice_cursor as i32;
            }
            app.host_choices(field).iter().position(|(v, _)| v == app.host_value(field)).unwrap_or(0) as i32
        };
        let upper = |choices: Vec<(String, String)>| -> Vec<SharedString> {
            choices.iter().map(|(_, label)| browser_label(&label.to_uppercase())).collect()
        };
        sync_rows(&self.mp_models.host_network, &upper(app.host_choices(1)));
        mp.set_host_network_index(index_of(1));
        sync_rows(&self.mp_models.host_relay, &upper(app.host_choices(5)));
        mp.set_host_relay_index(index_of(5));
        sync_rows(&self.mp_models.host_game, &choice_labels(&app.host_choices(9)));
        mp.set_host_game_index(index_of(9));

        // MAP, MODE and ERA: every map of the game shown, every mode and era it offers.
        let maps = app.host_maps();
        let picker = &form.picker;
        super::slint_ia::sync_map_rows(&self.mp_models.host_maps, &maps, |_| String::new());
        mp.set_host_map_index(picker.map.min(maps.len().saturating_sub(1)) as i32);
        mp.set_host_all_maps(picker.all);
        let modes: Vec<PickTick> = picker
            .modes(&maps)
            .iter()
            .map(|m| PickTick { label: browser_label(&m.label), ticked: picker.mode_ticked(&maps, &m.code), playable: !m.playable.is_empty() })
            .collect();
        sync_rows(&self.mp_models.host_modes, &modes);
        let eras: Vec<PickTick> = picker
            .eras(&maps)
            .into_iter()
            .map(|(code, label, playable)| PickTick { ticked: picker.era_ticked(&maps, &code), label: browser_label(&label), playable })
            .collect();
        sync_rows(&self.mp_models.host_eras, &eras);
        let (title, line) = if maps.is_empty() {
            (host::game_name(picker.family).to_string(), host::catalog_note(picker.family).to_string())
        } else {
            picker::description(picker, &maps)
        };
        mp.set_host_desc_title(browser_label(&title));
        let mut line = browser_label(&line).to_string();
        if let Some(note) = super::shell::map_note(app, maps.get(picker.map).filter(|_| !picker.all)) {
            line = format!("{note} {line}");
        }
        mp.set_host_desc_line(line.trim_end().into());
        let mut rows = playlist_cells(&app.data, &config.playlist);
        mp.set_scenario_open(form.scenario.is_some());
        let (picture, mark) = if let (Some(draft), Some(entry), Some(row)) =
            (&form.scenario, config.playlist.get(picker.entry), rows.get(picker.entry))
        {
            if mp.get_scenario_name().as_str() != draft.display_name {
                mp.set_scenario_name(draft.display_name.as_str().into());
            }
            if mp.get_scenario_label().as_str() != draft.label {
                mp.set_scenario_label(draft.label.as_str().into());
            }
            mp.set_scenario_default(row[1].as_str().into());
            mp.set_scenario_battle(format!("{} · {} · {}", row[0], row[3], row[2]).into());
            let (heroes, captures) = host::effective_rule(entry, draft, &config.settings);
            let mut rule = super::text_language::scenario_rule(heroes, captures);
            if host::variant_rule(entry).is_some() && draft.heroes.is_none() && draft.ctf_score.is_none() {
                if rule.is_empty() {
                    rule = caption("Mission score limit").to_string();
                } else {
                    rule.push(' ');
                    rule.push_str(caption("(host)"));
                }
            }
            mp.set_scenario_rule(rule.into());
            let on = host::effective_gameplay_rules(draft, &config.settings);
            let rules: Vec<SharedString> = Rule::ALL.into_iter().map(|rule| {
                let mut shown = super::text_language::gameplay_rules([(rule, on.contains(&rule))]);
                if !draft.gameplay_rules.contains_key(&rule) {
                    shown.push(' ');
                    shown.push_str(caption("(host)"));
                }
                shown.into()
            }).collect();
            sync_rows(&self.mp_models.scenario_gameplay_rules, &rules);
            let picture = picker::host_maps_of(&app.data, entry.family).into_iter().find(|map| map.id == entry.map).and_then(|m| m.picture);
            (picture, host::game_name(entry.family))
        } else {
            let picture = picker::picture(picker, &maps);
            let mark = match (&picture, maps.get(picker.map)) {
                (None, Some(map)) if !picker.all => host::game_name(map.family),
                _ => "",
            };
            (picture, mark)
        };
        if mp.get_host_picture_mark().as_str() != mark {
            mp.set_host_picture_mark(mark.into());
        }
        let mut host_shown = self.mp_models.host_picture.borrow_mut();
        match picture {
            None => {
                if host_shown.is_some() {
                    mp.set_host_has_picture(false);
                    mp.set_host_picture(Default::default());
                    *host_shown = None;
                }
            }
            Some(path) => {
                let already_ready = host_shown
                    .as_ref()
                    .is_some_and(|(cur, ready)| *ready && *cur == path);
                if !already_ready {
                    match self.pictures.get_file(&shell.app.data, &path) {
                        PictureLookup::Ready(image) => {
                            mp.set_host_has_picture(image.is_some());
                            mp.set_host_picture(image.unwrap_or_default());
                            *host_shown = Some((path, true));
                        }
                        PictureLookup::Pending => {
                            if host_shown.as_ref().map(|(cur, _)| cur.as_str())
                                != Some(path.as_str())
                            {
                                // An empty frame until it comes, so the text beside it stays put.
                                mp.set_host_has_picture(picker.family == bfe_family::GameFamily::Swbf1);
                                mp.set_host_picture(Default::default());
                                *host_shown = Some((path, false));
                            }
                        }
                    }
                }
            }
        }
        drop(host_shown);

        // PLAYLIST: each battle with its game, both games in one list.
        for (row, entry) in rows.iter_mut().zip(&config.playlist) {
            if let Some(scenario) = &entry.scenario {
                let variant = scenario.for_display();
                let title = if variant.display_name.is_empty() { &row[1] } else { &variant.display_name };
                let rule = super::text_language::scenario_rule(variant.heroes, variant.ctf_score);
                let own = super::text_language::gameplay_rules(variant.gameplay_rules);
                row[1] = playlist_scenario_cell(title, rule.as_str(), &variant.label);
                if !own.is_empty() {
                    row[1].push_str(" · ");
                    row[1].push_str(&own);
                }
            }
        }
        sync_cells(&self.mp_models.host_playlist, &self.mp_models.host_playlist_shown, rows);
        mp.set_host_playlist_index(picker.entry as i32);
        mp.set_host_playlist_summary(browser_label(&host::playlist_summary(&config.playlist)));
        let mut ready: Vec<SharedString> = vec![browser_label("TAKE A READY-MADE LIST")];
        ready.extend(host::ReadyMade::ALL.iter().map(|r| browser_label(r.label())));
        sync_rows(&self.mp_models.host_ready, &ready);
        // Slint shows a prompt before the form's zero-based list of playlists.
        mp.set_host_ready_index(if choice == Some(10) { form.choice_cursor as i32 + 1 } else { 0 });

        // SETTINGS: the pages down the left and the controls of the one shown.
        let pages = match_pages::Page::of(true);
        let labels: Vec<SharedString> = pages.iter().map(|p| SharedString::from(p.label())).collect();
        sync_rows(&self.mp_models.host_pages, &labels);
        mp.set_host_page_index(form.page.and_then(|page| pages.iter().position(|p| *p == page)).map_or(-1, |i| i as i32));
        if let Some(page) = form.page {
            let settings: Vec<SettingRow> = match_pages::controls(page)
                .map(|c| setting_row(c, &config.settings))
                .collect();
            sync_rows(&self.mp_models.host_settings, &settings);
        }

        // CONNECTION: how players reach this host, in plain words.
        let lines: Vec<HostLine> = host::connection_lines(&form.connection)
            .into_iter()
            .map(|l| HostLine { label: browser_label(l.label), text: browser_label(&l.text), warn: l.warn })
            .collect();
        sync_rows(&self.mp_models.host_lines, &lines);

        let (status_text, status_err) = match &form.error {
            Some(err) => (err.clone(), true),
            None => (String::new(), false),
        };
        mp.set_host_status_text(caption(&status_text).into());
        mp.set_host_status_error(status_err);
        mp.set_host_busy(false);
        mp.set_host_focus(form.focus as i32);
    }

    fn sync_mp_direct(&mut self, shell: &ShellHost) {
        let mp = self.root.global::<MpModel>();
        sync_direct(&mp, &shell.app);
        mp.set_direct_status_text("".into());
        mp.set_direct_status_error(false);
    }

    pub(super) fn drain_mp_action(
        &mut self,
        action: MpAction,
        sh: &mut ShellHost,
        settings: &mut AppSettingsStore,
        audio_router: &SharedAudioRouter,
    ) -> Option<ShellTransition> {
        let was_notice = sh.app.mp_needs_notice;
        let prev_screen = sh.app.current_screen();
        if sh.mod_wait(prev_screen).is_some() {
            return None;
        }

        match action {
            MpAction::TabCreate => {
                sh.app.request_host();
            }
            MpAction::SourceSelected(idx) => {
                let source = if idx == 1 {
                    Source::Lan
                } else {
                    Source::Internet
                };
                sh.browser.set_source(source);
                sh.sync_page_browser();
            }
            MpAction::SearchEdited(val) | MpAction::SearchSubmitted(val) => {
                sh.browser.set_filter(FilterUpdate::Name(val));
                sh.sync_page_browser();
            }
            MpAction::MapSelected(idx) => {
                let map_id = if idx <= 0 {
                    "all".to_string()
                } else {
                    sh.app
                        .data
                        .maps
                        .iter()
                        .filter(|m| m.extracted != Some(false))
                        .nth((idx - 1) as usize)
                        .map(|m| m.browser_id().into_owned())
                        .unwrap_or_else(|| "all".into())
                };
                sh.browser.set_filter(FilterUpdate::Map(map_id));
                sh.sync_page_browser();
            }
            MpAction::EraSelected(idx) => {
                let era = match idx {
                    1 => "cw",
                    2 => "gcw",
                    _ => "all",
                };
                sh.browser.set_filter(FilterUpdate::Era(era.into()));
                sh.sync_page_browser();
            }
            MpAction::PingSelected(idx) => {
                let ping = PingFilter::ALL
                    .get(idx.max(0) as usize)
                    .copied()
                    .unwrap_or(PingFilter::Any);
                sh.browser.set_filter(FilterUpdate::Ping(ping));
                sh.sync_page_browser();
            }
            MpAction::ModsSelected(idx) => {
                let mods = match idx {
                    1 => bfe_online::ModsFilter::ClassicOnly,
                    2 => bfe_online::ModsFilter::ModdedOnly,
                    _ => bfe_online::ModsFilter::All,
                };
                sh.browser.set_filter(FilterUpdate::Mods(mods));
                sh.sync_page_browser();
            }
            MpAction::ToggleHideFull => {
                let next = !sh.browser.filters().hide_full;
                sh.browser.set_filter(FilterUpdate::HideFull(next));
                sh.sync_page_browser();
            }
            MpAction::ToggleHideEmpty => {
                let next = !sh.browser.filters().hide_empty;
                sh.browser.set_filter(FilterUpdate::HideEmpty(next));
                sh.sync_page_browser();
            }
            MpAction::SortBy(col) => {
                if let Some(&column) = SortColumn::ALL.get(col.max(0) as usize) {
                    sh.browser.sort_by(column);
                    sh.sync_page_browser();
                }
            }
            MpAction::RowSelected(idx) => {
                let id = sh
                    .browser
                    .rows()
                    .get(idx.max(0) as usize)
                    .map(|s| s.id.clone());
                if let Some(id) = id {
                    sh.browser.select(Some(&id));
                }
                sh.page.browser.focus = 0;
                sh.sync_page_browser();
            }
            MpAction::RowDoubleClicked(idx) => {
                let server = sh
                    .browser
                    .rows()
                    .get(idx.max(0) as usize)
                    .map(|s| (*s).clone());
                if let Some(server) = server {
                    sh.browser.select(Some(&server.id));
                    sh.page.browser.focus = 0;
                    sh.sync_page_browser();
                    sh.join_or_add_game(server);
                }
            }
            MpAction::ReviewNotice => {
                sh.app.popup = Some(bfe_shell::screens::ShellApp::online_notice());
            }
            MpAction::Refresh => {
                sh.browser_footer_action(1);
            }
            MpAction::DirectConnect => {
                sh.browser_footer_action(2);
            }
            MpAction::SpectateSelected => { sh.watch_selected(); }
            MpAction::JoinSelected => {
                sh.browser_footer_action(3);
            }
            MpAction::Back => {
                sh.browser_footer_action(0);
            }
            MpAction::OpenSponsorUrl(_url) => {}
            MpAction::HostScenario(control) => sh.app.host_control(control),
            MpAction::HostNameEdited(val) => {
                sh.app.host_config.server_name = bfe_shell::screens::clip_server_name(&val);
                sh.app.host_form.error = None;
            }
            MpAction::HostPasswordEdited(typed) => {
                sh.app.host_config.password = typed;
                sh.app.host_form.error = None;
            }
            MpAction::HostFieldFocused(field) => {
                sh.app.host_control(HostControl::Field(field as usize));
            }
            MpAction::HostNetworkSelected(idx) => {
                sh.app.host_form.choice = Some(1);
                sh.app.host_control(HostControl::Choice(idx.max(0) as usize));
            }
            MpAction::HostRelaySelected(idx) => {
                sh.app.host_form.choice = Some(5);
                sh.app.host_control(HostControl::Choice(idx.max(0) as usize));
            }
            MpAction::HostGameSelected(idx) => {
                sh.app.host_form.choice = Some(9);
                sh.app.host_control(HostControl::Choice(idx.max(0) as usize));
            }
            MpAction::HostMapSelected(idx) => sh.app.host_control(HostControl::Map(idx.max(0) as usize)),
            MpAction::HostSelectAll => sh.app.host_control(HostControl::SelectAll),
            MpAction::HostModeToggled(idx) => sh.app.host_control(HostControl::Mode(idx.max(0) as usize)),
            MpAction::HostEraToggled(idx) => sh.app.host_control(HostControl::Era(idx.max(0) as usize)),
            MpAction::HostAdd => sh.app.host_control(HostControl::AddMaps),
            MpAction::HostPlaylistSelected(idx) => sh.app.host_control(HostControl::Entry(idx.max(0) as usize)),
            MpAction::HostRemove => sh.app.host_control(HostControl::Remove),
            MpAction::HostRemoveAll => sh.app.host_control(HostControl::RemoveAll),
            MpAction::HostMove(delta) => sh.app.host_control(HostControl::Move(delta as isize)),
            MpAction::HostReadySelected(idx) => {
                // The select's first row is its prompt; the lists follow it.
                if idx > 0 {
                    sh.app.host_form.choice = Some(10);
                    sh.app.host_control(HostControl::Choice(idx as usize - 1));
                }
            }
            MpAction::HostPageChosen(idx) => {
                sh.app.host_control(HostControl::Page(usize::try_from(idx).ok()));
            }
            MpAction::HostSettingStepped(idx, delta) => {
                let control = sh.app.host_form.page.and_then(|page| match_pages::controls(page).nth(idx.max(0) as usize));
                if let Some(control) = control {
                    let value = stepped_value(control, &sh.app.host_config.settings, delta);
                    sh.app.host_control(HostControl::Setting(control.id.to_string(), value));
                }
            }
            MpAction::HostSettingMoved(idx, fraction) => {
                let control = sh.app.host_form.page.and_then(|page| match_pages::controls(page).nth(idx.max(0) as usize));
                if let Some((control, value)) = control.and_then(|c| moved_value(c, fraction).map(|v| (c, v))) {
                    sh.app.host_control(HostControl::Setting(control.id.to_string(), value));
                }
            }
            MpAction::HostSubmit => {
                sh.app.host_control(HostControl::Start);
            }
            MpAction::HostClose => {
                sh.app.host_control(HostControl::Cancel);
            }
            MpAction::DirectAddressEdited(val) => {
                sh.app.direct_connect_draft = val;
                sh.app.direct_field = 0;
            }
            MpAction::DirectPortEdited(val) => sh.app.direct_port_edited(&val),
            MpAction::DirectFieldFocused(field) => sh.app.direct_field = field.clamp(0, 1) as usize,
            MpAction::DirectSpectate => sh.app.submit_direct(true),
            MpAction::DirectSubmit => {
                sh.app.accept(&mut sh.browser);
            }
            MpAction::DirectCancel => {
                sh.app.back();
            }
            MpAction::PasswordEdited(typed) => sh.app.password_edited(typed.reveal()),
            MpAction::PasswordSubmit => sh.app.password_submit(),
            MpAction::PasswordCancel => sh.app.password_cancel(),
            MpAction::NoticeAccept(version) => {
                // The earlier build refuses a notice whose version differs from the one
                // it was opened for (`onlineNotice`).
                let mp = self.root.global::<MpModel>();
                if mp.get_notice_busy() {
                    return None;
                }
                if version.as_str() != ONLINE_NOTICE_VERSION {
                    mp.set_notice_status_text(
                        "Your choice could not be saved. The notice has changed. Close this dialog and open it again."
                            .into(),
                    );
                    mp.set_notice_status_error(true);
                    return None;
                }
                // Draw one frame of `Saving your choice…` with both buttons
                // disabled before the write while it awaits.
                mp.set_notice_status_text("Saving your choice\u{2026}".into());
                mp.set_notice_status_error(false);
                mp.set_notice_busy(true);
                self.actions
                    .borrow_mut()
                    .push(UiAction::Mp(MpAction::NoticeCommit));
                return None;
            }
            MpAction::NoticeCommit => {
                let mp = self.root.global::<MpModel>();
                let saved = default_consent_path()
                    .ok_or_else(|| "No application data folder is available.".to_string())
                    .and_then(|path| write_online_consent(&path));
                mp.set_notice_busy(false);
                match saved {
                    Ok(_) => {
                        mp.set_notice_status_text("".into());
                        if let Some(PopupState::OnlineNotice {
                            selected_accept, ..
                        }) = &mut sh.app.popup
                        {
                            *selected_accept = true;
                        }
                        sh.app.accept(&mut sh.browser);
                    }
                    Err(cause) => {
                        mp.set_notice_status_text(
                            format!("Your choice could not be saved. {cause}").into(),
                        );
                        mp.set_notice_status_error(true);
                        return None;
                    }
                }
            }
            MpAction::NoticeDecline => {
                if let Some(PopupState::OnlineNotice {
                    selected_accept, ..
                }) = &mut sh.app.popup
                {
                    *selected_accept = false;
                }
                sh.app.accept(&mut sh.browser);
            }
        }

        sh.browser.privacy_accepted = !sh.app.mp_needs_notice;
        let entered_list = matches!(
            sh.app.current_screen(),
            ScreenId::MultiplayerList(MultiplayerKind::Online) | ScreenId::Multiplayer
        ) && prev_screen != sh.app.current_screen();
        if (was_notice && !sh.app.mp_needs_notice)
            || (entered_list && !sh.browser.is_refresh_in_flight())
        {
            sh.browser.trigger_refresh();
            sh.sync_page_browser();
        }
        sh.flush_events(settings, audio_router)
    }
}


/// A 2005 battle's mode as the browser names it: in the game's own words, from
/// the player's prepared strings or, without them, the game's names
/// (`bfe_family::swbf2::mode_name`), else its code.
fn swbf2_mode_name(data: &bfe_shell::data::ShellData, map: &str, era: &str, mode: &str) -> String {
    let id = bfe_family::swbf2::bare_map(map).unwrap_or(map);
    let ours = data.maps.iter()
        .find(|m| m.family == bfe_family::GameFamily::Swbf2 && m.id == id)
        .and_then(|m| m.eras.get(era))
        .and_then(|e| e.modes.iter().find(|m| m.code == mode))
        .map(|m| m.label.clone());
    ours.unwrap_or_else(|| bfe_family::swbf2::mode_name(mode).unwrap_or(mode).to_ascii_uppercase())
}

/// A server's name as the browser draws it: without breaks or direction controls, at most 80
/// characters, `UNNAMED SERVER` when nothing is left.
fn shown_name(name: &str) -> String {
    let shown = bfe_online::text::display_text(name, 80);
    if shown.is_empty() { "UNNAMED SERVER".to_string() } else { shown }
}

/// Format a named playlist entry's title cell so its display name always leads
/// (never pushed to the elided tail by a rule or scenario label).
pub(super) fn playlist_scenario_cell(title: &str, rule: &str, label: &str) -> String {
    [title, rule, label]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
mod tests {
    use super::playlist_scenario_cell;

    #[test]
    fn named_playlist_entry_places_display_name_first() {
        assert_eq!(
            playlist_scenario_cell("Night Assault", "Heroes off", "Evening"),
            "Night Assault · Heroes off · Evening"
        );
        assert_eq!(
            playlist_scenario_cell("Night Assault", "", "Evening"),
            "Night Assault · Evening"
        );
        assert_eq!(playlist_scenario_cell("Night Assault", "", ""), "Night Assault");
    }
}
