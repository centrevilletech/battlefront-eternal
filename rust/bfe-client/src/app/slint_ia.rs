//! Slint synchronization and callback dispatch for the Instant Action flow
//! (`Singleplayer`, `InstantAction`) and the loading
//! screen's Saira page overlay (`LoadingPageOverlay`).

use super::{
    settings::AppSettingsStore,
    shell::{ShellHost, ShellTransition},
    slint_models::sync_rows,
    slint_mp::{browser_label, moved_value, playlist_rows, setting_row, stepped_value, sync_cells_badged},
    slint_pictures::{AsyncPictureCache, PictureLookup},
    slint_ui::{GameUi, IaModel, ListEntry, MenuRowItem, PickTick, SettingRow, Theme},
};
use crate::audio::SharedAudioRouter;
use bfe_shell::screens::{host, ia_setup::IaControl, match_pages, picker, ScreenId, ShellApp};
use slint::{ComponentHandle, SharedString, VecModel};
use std::{cell::RefCell, rc::Rc};

fn loading_caption(word: &str) -> &str {
    if word.eq_ignore_ascii_case("LOADING") { super::text_language::caption("LOADING") } else { word }
}

pub(super) enum IaAction {
    SpRowSelected(usize),
    SpRowActivated(usize),
    Back,
    /// An action of the Instant Action screen's shared picker.
    Setup(IaControl),
    /// A settings row stepped by its arrows (row, -1 or 1).
    SetupStepped(i32, i32),
    /// A settings slider moved to a fraction of its range (row, fraction).
    SetupMoved(i32, f32),
    /// CLASSIC ONLY on the Instant Action screen (offered while a mod is installed).
    ClassicToggled,
}

/// The list models behind the Instant Action screens. Each lives as long as the screens and is set
/// into `IaModel` once; `sync_ia` only edits rows (see `slint_models`), so a row keeps its hover,
/// held press and click timing from frame to frame.
struct IaModels {
    sp_rows: Rc<VecModel<MenuRowItem>>,
    games: Rc<VecModel<SharedString>>,
    maps: Rc<VecModel<ListEntry>>,
    modes: Rc<VecModel<PickTick>>,
    eras: Rc<VecModel<PickTick>>,
    playlist: Rc<VecModel<ListEntry>>,
    playlist_shown: RefCell<Vec<(Vec<String>, String)>>,
    ready: Rc<VecModel<SharedString>>,
    pages: Rc<VecModel<SharedString>>,
    settings: Rc<VecModel<SettingRow>>,
    /// The map picture last applied (`(path, ready)`), so each file decodes off-thread once.
    picture: RefCell<Option<(String, bool)>>,
}

/// The Slint callbacks' queue of actions, and the list models `sync_ia` keeps up to date.
pub(super) struct IaActionQueue {
    actions: Rc<RefCell<Vec<IaAction>>>,
    models: IaModels,
}

pub(super) fn register_ia(root: &GameUi) -> IaActionQueue {
    let queue: Rc<RefCell<Vec<IaAction>>> = Rc::new(RefCell::new(Vec::new()));
    let ia = root.global::<IaModel>();
    let models = IaModels {
        sp_rows: Rc::new(VecModel::default()),
        games: Rc::new(VecModel::default()),
        maps: Rc::new(VecModel::default()),
        modes: Rc::new(VecModel::default()),
        eras: Rc::new(VecModel::default()),
        playlist: Rc::new(VecModel::default()),
        playlist_shown: RefCell::new(Vec::new()),
        ready: Rc::new(VecModel::default()),
        pages: Rc::new(VecModel::default()),
        settings: Rc::new(VecModel::default()),
        picture: RefCell::new(None),
    };
    ia.set_sp_rows(models.sp_rows.clone().into());
    ia.set_setup_games(models.games.clone().into());
    ia.set_setup_maps(models.maps.clone().into());
    ia.set_setup_modes(models.modes.clone().into());
    ia.set_setup_eras(models.eras.clone().into());
    ia.set_setup_playlist(models.playlist.clone().into());
    ia.set_setup_ready_options(models.ready.clone().into());
    ia.set_setup_pages(models.pages.clone().into());
    ia.set_setup_settings(models.settings.clone().into());

    {
        let q = queue.clone();
        ia.on_sp_row_selected(move |idx| {
            if idx >= 0 {
                q.borrow_mut().push(IaAction::SpRowSelected(idx as usize));
            }
        });
    }
    {
        let q = queue.clone();
        ia.on_sp_row_activated(move |idx| {
            if idx >= 0 {
                q.borrow_mut().push(IaAction::SpRowActivated(idx as usize));
            }
        });
    }
    {
        let q = queue.clone();
        ia.on_sp_back(move || q.borrow_mut().push(IaAction::Back));
    }
    {
        let q = queue.clone();
        ia.on_classic_toggled(move || q.borrow_mut().push(IaAction::ClassicToggled));
    }
    // The shared picker: each callback is one `IaControl`.
    let index = |idx: i32| idx.max(0) as usize;
    let push = |control: fn(usize) -> IaControl| {
        let q = queue.clone();
        move |idx: i32| q.borrow_mut().push(IaAction::Setup(control(index(idx))))
    };
    ia.on_setup_game_selected(push(IaControl::Game));
    ia.on_setup_map_selected(push(IaControl::Map));
    ia.on_setup_mode_toggled(push(IaControl::Mode));
    ia.on_setup_era_toggled(push(IaControl::Era));
    ia.on_setup_entry_selected(push(IaControl::Entry));
    {
        let q = queue.clone();
        // Entry 0 is the list's own heading ("TAKE A READY-MADE LIST").
        ia.on_setup_ready_selected(move |idx| {
            if idx > 0 {
                q.borrow_mut().push(IaAction::Setup(IaControl::Ready(idx as usize - 1)));
            }
        });
    }
    {
        let q = queue.clone();
        ia.on_setup_page_chosen(move |idx| {
            q.borrow_mut().push(IaAction::Setup(IaControl::Page((idx >= 0).then_some(idx as usize))))
        });
    }
    let plain = |control: IaControl| {
        let q = queue.clone();
        move || q.borrow_mut().push(IaAction::Setup(control.clone()))
    };
    ia.on_setup_select_all(plain(IaControl::SelectAll));
    ia.on_setup_add(plain(IaControl::AddMaps));
    ia.on_setup_remove(plain(IaControl::Remove));
    ia.on_setup_remove_all(plain(IaControl::RemoveAll));
    ia.on_setup_shuffle(plain(IaControl::Shuffle));
    ia.on_setup_back(plain(IaControl::Back));
    ia.on_setup_launch(plain(IaControl::Launch));
    {
        let q = queue.clone();
        ia.on_setup_move(move |delta| q.borrow_mut().push(IaAction::Setup(IaControl::Move(delta as isize))));
    }
    {
        let q = queue.clone();
        ia.on_setup_setting_stepped(move |row, delta| q.borrow_mut().push(IaAction::SetupStepped(row, delta)));
    }
    {
        let q = queue.clone();
        ia.on_setup_setting_moved(move |row, fraction| q.borrow_mut().push(IaAction::SetupMoved(row, fraction)));
    }

    IaActionQueue { actions: queue, models }
}

fn menu_items(rows: &[bfe_shell::screens::MenuRow]) -> Vec<MenuRowItem> {
    rows.iter()
        .map(|r| MenuRowItem {
            id: r.id.as_str().into(),
            label: r.label.as_str().into(),
            disabled: r.disabled,
            ..Default::default()
        })
        .collect()
}

pub(super) fn sync_ia(
    root: &GameUi,
    queue: &IaActionQueue,
    shell: &mut ShellHost,
    pictures: &mut AsyncPictureCache,
    shell_visible: bool,
) {
    let models = &queue.models;
    if shell.pictures_changed {
        models.picture.take();
        root.global::<IaModel>().set_setup_has_picture(false);
        root.global::<IaModel>().set_setup_picture(Default::default());
    }
    let menu_theme = match shell.app.settings.menu_theme.as_str() {
        "bf1" => "bf1",
        "bf2" => "bf2",
        _ => "eternal",
    };
    let theme = root.global::<Theme>();
    if theme.get_menu_theme().as_str() != menu_theme {
        theme.set_menu_theme(menu_theme.into());
    }

    let ia = root.global::<IaModel>();
    let backdrop = shell.map_load_text();
    let loading = backdrop.is_some() || shell.loading_overlay.is_some();
    let (label, credit) = loading.then(|| shell.loading_notice()).flatten().unwrap_or(("A MOD", String::new()));
    let label = super::text_language::caption(label);
    if ia.get_loading_credit().as_str() != credit {
        ia.set_loading_credit(credit.into());
    }
    if ia.get_loading_credit_label().as_str() != label {
        ia.set_loading_credit_label(label.into());
    }
    let sit = shell.sit_out.clone().unwrap_or_default();
    if ia.get_sit_out_title().as_str() != sit.title {
        ia.set_sit_out_title(sit.title.as_str().into());
    }
    if ia.get_sit_out_text().as_str() != sit.text {
        ia.set_sit_out_text(sit.text.as_str().into());
    }
    if ia.get_sit_out_keys().as_str() != sit.keys {
        ia.set_sit_out_keys(sit.keys.as_str().into());
    }
    ia.set_mods_installed(shell.mod_status.0 > 0);
    ia.set_classic_only(shell.mod_status.1);
    ia.set_map_loading(backdrop.is_some());
    if let Some((place, title, tip, word)) = backdrop {
        ia.set_loading_visible(!shell_visible);
        if ia.get_loading_planet().as_str() != title { ia.set_loading_planet(title.into()); }
        if ia.get_loading_tip().as_str() != tip { ia.set_loading_tip(tip.into()); }
        let word = loading_caption(word);
        if ia.get_loading_word().as_str() != word { ia.set_loading_word(word.into()); }
        let mut pos = ia.get_map_placement();
        pos.unit_width = place.unit_width;
        [pos.title_x, pos.title_y] = place.title;
        [pos.tip_x, pos.tip_y, pos.tip_width, pos.tip_height] = place.tip;
        [pos.word_left, pos.word_bottom] = place.word;
        pos.word_opacity = place.word_opacity;
        pos.vector = place.vector;
        ia.set_map_placement(pos);
        // The bar starts after the word as the overlay painted it.
        shell.loading_word_width = ia.get_map_word_width();
    } else if let Some((planet, word)) = &shell.loading_overlay {
        ia.set_loading_visible(!shell_visible);
        ia.set_loading_vector(shell.loading_vector);
        if ia.get_loading_planet().as_str() != planet {
            ia.set_loading_planet(planet.as_str().into());
        }
        let word = loading_caption(word);
        if ia.get_loading_word().as_str() != word {
            ia.set_loading_word(word.into());
        }
    } else if shell.sit_out.is_some() {
        // A sat-out battle's loading screen with neither a map's backdrop nor the planet screen
        // (the card the fallback draws): the overlay shows the panel only.
        ia.set_loading_visible(!shell_visible);
        ia.set_loading_vector(false);
    } else {
        ia.set_loading_visible(false);
    }

    if !shell_visible {
        return;
    }

    // Changing pages can remove the picker without the player closing its dropdown.
    if shell.app.current_screen() != ScreenId::InstantAction || shell.app.ia_setup.page.is_some() {
        ia.set_setup_games_open(false);
        ia.set_setup_ready_open(false);
    }

    let id = if shell.app.current_screen() == ScreenId::Popup {
        shell.app.stack.last().copied().unwrap_or(ScreenId::Main)
    } else {
        shell.app.current_screen()
    };

    match id {
        ScreenId::Singleplayer => {
            sync_rows(
                &models.sp_rows,
                &menu_items(&shell.app.rows_for(ScreenId::Singleplayer)),
            );
            let sp_sel = shell.app.selected_row_index(ScreenId::Singleplayer) as i32;
            if ia.get_sp_selected() != sp_sel {
                ia.set_sp_selected(sp_sel);
            }
        }
        ScreenId::InstantAction => sync_setup(&ia, models, &shell.app, pictures),
        _ => {}
    }
}

pub(super) fn drain_ia(
    queue: &IaActionQueue,
    shell: &mut ShellHost,
    settings: &mut AppSettingsStore,
    audio_router: &SharedAudioRouter,
) -> Option<ShellTransition> {
    let pending: Vec<IaAction> = queue.actions.borrow_mut().drain(..).collect();
    if pending.is_empty() {
        return None;
    }
    let mut transition = None;
    for action in pending {
        if shell.mod_wait(ScreenId::InstantAction).is_some()
            && !matches!(action, IaAction::Back | IaAction::SpRowSelected(_) | IaAction::SpRowActivated(_))
        {
            continue;
        }
        let next = match action {
            IaAction::SpRowSelected(idx) => {
                shell.app.set_selected_row_index(ScreenId::Singleplayer, idx);
                shell.flush_events(settings, audio_router)
            }
            IaAction::SpRowActivated(idx) => {
                shell.app.set_selected_row_index(ScreenId::Singleplayer, idx);
                shell.handle_key("Enter", settings, audio_router)
            }
            IaAction::Back => shell.handle_key("Escape", settings, audio_router),
            IaAction::ClassicToggled => {
                shell.toggle_classic_only(settings);
                shell.flush_events(settings, audio_router)
            }
            IaAction::Setup(control) => {
                shell.app.ia_control(control);
                shell.flush_events(settings, audio_router)
            }
            IaAction::SetupStepped(row, delta) => {
                if let Some(control) = shown_control(&shell.app, row) {
                    let value = stepped_value(control, &shown_values(&shell.app), delta);
                    shell.app.ia_control(IaControl::Setting(control.id.to_string(), value));
                }
                shell.flush_events(settings, audio_router)
            }
            IaAction::SetupMoved(row, fraction) => {
                if let Some((control, value)) = shown_control(&shell.app, row).and_then(|c| moved_value(c, fraction).map(|v| (c, v))) {
                    shell.app.ia_control(IaControl::Setting(control.id.to_string(), value));
                }
                shell.flush_events(settings, audio_router)
            }
        };
        if next.is_some() {
            transition = next;
        }
    }
    transition
}

/// The Instant Action screen as the shared picker shows it: the games the player
/// has prepared, every map of the chosen one with every mode and era it offers,
/// the playlist of both games, and the settings page chosen (no Host page).
fn sync_setup(ia: &IaModel, models: &IaModels, app: &ShellApp, pictures: &mut AsyncPictureCache) {
    let setup = &app.ia_setup;
    let picker = &setup.picker;
    let games = app.ia_game_picker_options();
    let labels: Vec<SharedString> = games.iter().map(|(_, label)| SharedString::from(super::text_language::caption(label))).collect();
    sync_rows(&models.games, &labels);
    ia.set_setup_game_index(games.iter().position(|(family, _)| *family == picker.family).unwrap_or(0) as i32);

    let maps = app.ia_maps();
    sync_map_rows(&models.maps, &maps, mod_badge);
    ia.set_setup_map_index(picker.map.min(maps.len().saturating_sub(1)) as i32);
    ia.set_setup_all_maps(picker.all);
    let modes: Vec<PickTick> = picker
        .modes(&maps)
        .iter()
        .map(|m| PickTick { label: browser_label(&m.label), ticked: picker.mode_ticked(&maps, &m.code), playable: !m.playable.is_empty() })
        .collect();
    sync_rows(&models.modes, &modes);
    let eras: Vec<PickTick> = picker
        .eras(&maps)
        .into_iter()
        .map(|(code, label, playable)| PickTick { ticked: picker.era_ticked(&maps, &code), label: browser_label(&label), playable })
        .collect();
    sync_rows(&models.eras, &eras);
    let (title, line) = super::slint_mp::map_description(picker, &maps);
    // A mod's map says whose it is.
    let mut line = match maps.get(picker.map).and_then(|m| app.data.maps.iter().find(|s| s.family == m.family && s.id == m.id)) {
        Some(shown) if shown.mod_name.is_some() => {
            let by = super::mods_manager::byline(&shown.mod_authors);
            let name = shown.mod_name.as_deref().unwrap_or("");
            let credit = if by.is_empty() { say!("From the mod {name}.", name) } else { say!("From the mod {name}, {authors}.", name, authors = by) };
            if line.trim().is_empty() { credit } else { format!("{line} {credit}") }
        }
        _ => line,
    };
    ia.set_setup_desc_title(title);
    if let Some(note) = super::shell::map_note(app, maps.get(picker.map).filter(|_| !picker.all)) {
        line = format!("{note} {line}");
    }
    ia.set_setup_desc_line(line.trim_end().into());
    let picture = picker::picture(picker, &maps);
    let mut shown = models.picture.borrow_mut();
    match picture {
        None => {
            if shown.is_some() {
                ia.set_setup_has_picture(false);
                ia.set_setup_picture(Default::default());
                *shown = None;
            }
        }
        Some(path) => {
            let already_ready = shown
                .as_ref()
                .is_some_and(|(cur, ready)| *ready && *cur == path);
            if !already_ready {
                match pictures.get_file(&app.data, &path) {
                    PictureLookup::Ready(image) => {
                        ia.set_setup_has_picture(image.is_some());
                        ia.set_setup_picture(image.unwrap_or_default());
                        *shown = Some((path, true));
                    }
                    PictureLookup::Pending => {
                        if shown.as_ref().map(|(cur, _)| cur.as_str()) != Some(path.as_str()) {
                            // An empty frame until it comes, so the text beside it stays put.
                            ia.set_setup_has_picture(picker.family == bfe_family::GameFamily::Swbf1);
                            ia.set_setup_picture(Default::default());
                            *shown = Some((path, false));
                        }
                    }
                }
            }
        }
    }
    drop(shown);

    sync_cells_badged(&models.playlist, &models.playlist_shown, playlist_rows(&app.data, &app.ia_entries));
    ia.set_setup_playlist_index(picker.entry as i32);
    let note = setup.error.clone().unwrap_or_else(|| host::playlist_summary(&app.ia_entries));
    ia.set_setup_playlist_note(browser_label(&note));
    let mut ready: Vec<SharedString> = vec![browser_label("TAKE A READY-MADE LIST")];
    ready.extend(host::ReadyMade::ALL.iter().map(|r| browser_label(r.label())));
    sync_rows(&models.ready, &ready);
    // Keep the controller's highlight until the list closes, then restore its heading.
    if !ia.get_setup_ready_open() {
        ia.set_setup_ready_index(0);
    }

    let pages = ShellApp::ia_pages();
    let labels: Vec<SharedString> = pages.iter().map(|p| SharedString::from(super::text_language::caption(p.label()))).collect();
    sync_rows(&models.pages, &labels);
    ia.set_setup_page_index(setup.page.and_then(|page| pages.iter().position(|p| *p == page)).map_or(-1, |i| i as i32));
    if let Some(page) = setup.page {
        let values = shown_values(app);
        let settings: Vec<SettingRow> = match_pages::controls(page)
            .map(|c| setting_row(c, &values))
            .collect();
        sync_rows(&models.settings, &settings);
    }
}

/// The badge of a mod's map, in the map list and in the playlist: its mod's own name from its
/// installed record on one line (its authors are in the description below), so its maps can be told
/// from the game's and from another mod's; nothing for the game's own maps.
pub(super) fn mod_badge(map: &picker::PickMap) -> String {
    let Some(name) = &map.mod_name else { return String::new() };
    let name = bfe_online::text::display_text(name, 80);
    if name.is_empty() { super::text_language::caption("MOD").to_owned() } else { name }
}

/// Both pickers show the same map labels. Preserve unchanged delegates across frames,
/// including when only the map colour setting changed on another row.
pub(super) fn sync_map_rows(
    model: &VecModel<ListEntry>,
    maps: &[picker::PickMap],
    badge_for: impl Fn(&picker::PickMap) -> String,
) {
    use slint::Model;
    for (row, map) in maps.iter().enumerate() {
        let badge = badge_for(map);
        let label_color = map.label_color.map(|[r, g, b]| slint::Color::from_rgb_u8(r, g, b)).unwrap_or_default();
        let mut cells = vec![super::slint_mp::map_label(&map.name, map.mod_name.is_some())];
        if !map.any_playable() {
            cells.push(super::text_language::caption("NOT YET").into());
        }
        if model.row_data(row).is_some_and(|entry| {
            entry.badge.as_str() == badge && entry.label_color == label_color && entry.cells.iter().eq(cells.iter().cloned())
        }) {
            continue;
        }
        let entry = ListEntry {
            cells: slint::ModelRc::new(VecModel::from(cells)),
            badge: badge.as_str().into(),
            label_color,
            disabled: false,
        };
        if row < model.row_count() {
            model.set_row_data(row, entry);
        } else {
            model.push(entry);
        }
    }
    for row in (maps.len()..model.row_count()).rev() {
        model.remove(row);
    }
}

// A mod's map is badged with its mod's own name, an unnamed record still
// reads MOD, and the game's own maps carry nothing (no stale label either).
#[test]
fn a_mod_maps_badge_is_its_mods_own_name() {
    let map = |mod_name: Option<&str>| picker::PickMap {
        family: bfe_family::GameFamily::Swbf2, id: "zz1".into(), name: "VALLEY".into(),
        label_color: None, title: String::new(), line: String::new(), eras: Vec::new(), modes: Vec::new(),
        mod_name: mod_name.map(str::to_string), picture: None,
    };
    assert_eq!(mod_badge(&map(Some("Star Wars Battlefront Conversion Pack"))), "Star Wars Battlefront Conversion Pack");
    assert_eq!(mod_badge(&map(Some("  "))), "MOD");
    assert_eq!(mod_badge(&map(Some("Two\r\nLines\u{202e} Pack"))), "Two Lines Pack");
    assert_eq!(mod_badge(&map(Some(&"Long ".repeat(60)))).chars().count(), 80);
    assert_eq!(mod_badge(&map(None)), "");
    super::text_language::in_german(|| {
        use slint::Model;
        let model = VecModel::default();
        let mut custom = map(Some("SPACE"));
        custom.name = "Archive is truncated. {name}".into();
        sync_map_rows(&model, &[custom], mod_badge);
        let row = model.row_data(0).unwrap();
        assert_eq!(row.cells.row_data(0).unwrap().as_str(), "Archive is truncated. {name}");
        assert_eq!(row.badge.as_str(), "SPACE");
    });
}

#[test]
fn battle_options_recolour_the_map_model_without_changing_the_badge_or_status() {
    use slint::Model;
    let model = VecModel::default();
    let mut maps = [picker::PickMap {
        family: bfe_family::GameFamily::Swbf2, id: "zz1".into(), name: "VALLEY".into(),
        label_color: None, title: String::new(), line: String::new(), eras: Vec::new(), modes: Vec::new(), mod_name: None, picture: None,
    }];
    for rgb in [[255, 128, 0], [255, 0, 0]] {
        maps[0].label_color = Some(rgb);
        sync_map_rows(&model, &maps, |_| "MOD".into());
        let row = model.row_data(0).unwrap();
        assert_eq!(row.label_color, slint::Color::from_rgb_u8(rgb[0], rgb[1], rgb[2]));
        assert_eq!(row.badge.as_str(), "MOD");
        assert_eq!(row.cells.row_data(1).unwrap().as_str(), "NOT YET");
    }
    maps[0].label_color = None;
    sync_map_rows(&model, &maps, |_| String::new());
    assert_eq!(model.row_data(0).unwrap().label_color, slint::Color::default());
}

/// The settings values as the page shows them (Map Playlist follows the playlist's order).
fn shown_values(app: &ShellApp) -> match_pages::Values {
    let mut values = app.ia_setup.settings.clone();
    values.insert("mapOrder".to_string(), app.ia_setting("mapOrder"));
    values
}

/// The control on row `row` of the settings page shown.
fn shown_control(app: &ShellApp, row: i32) -> Option<&'static match_pages::Control> {
    app.ia_setup.page.and_then(|page| match_pages::controls(page).nth(row.max(0) as usize))
}
