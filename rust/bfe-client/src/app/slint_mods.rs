//! Projects the mod manager (`mods_manager.rs`) into the `ModsModel` global and
//! turns the screen's callbacks into the manager's actions. The lists live as long
//! as the screen host and are only edited (`slint_models::sync_rows`), so a row
//! keeps its hover and a click in progress from frame to frame.

use super::mods_manager::{
    byline, entry_coming, entry_display_name, entry_shown_size, game_label, game_tag, https_url,
    initials, kinds_label, Fact, ModsManager, Outcome, Sheet, Tab, GAMES,
};
use super::slint_models::sync_rows;
use super::text_language::{caption, told};
use bfe_render::hud_model2::message::listed;
use super::slint_ui::{GameUi, ModCardItem, ModFact, ModOptionItem, ModRowItem, ModStep, ModsModel, Theme};
use bfe_desktop::mods::{is_failure, size_text, CatalogueEntry, CatalogueTestStatus, ModConflictOver, ModRequireWhy};
use bfe_family::GameFamily;
use slint::{ComponentHandle, Image, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub(super) enum ModsAction {
    Tab(usize),
    Game(usize),
    Classic,
    RowSelected(usize),
    RowToggled(usize),
    RowMoved(usize, i32),
    RowRemoved(usize),
    CardSelected(usize),
    CardActivated(usize),
    DetailPrimary,
    DetailPage,
    DetailClosed,
    OptionStepped(usize, i32),
    OptionsReset,
    PickArchive,
    PickFolder,
    LinkEdited(String),
    LinkSubmitted(String),
    EmptyActed,
    Footer(usize),
    Sheet(usize),
    Pointed(i32, i32),
    RowPointed(i32, i32),
}

pub(super) struct ModsUi {
    actions: Rc<RefCell<Vec<ModsAction>>>,
    rows: Rc<VecModel<ModRowItem>>,
    cards: Rc<VecModel<ModCardItem>>,
    detail_options: Rc<VecModel<ModOptionItem>>,
    detail_facts: Rc<VecModel<ModFact>>,
    sheet_facts: Rc<VecModel<ModFact>>,
    sheet_warnings: Rc<VecModel<SharedString>>,
    sheet_steps: Rc<VecModel<ModStep>>,
    games: Rc<VecModel<SharedString>>,
    /// Decoded pictures by file; at most one file is decoded per frame.
    images: HashMap<PathBuf, Option<Image>>,
}

pub(super) fn register(root: &GameUi) -> ModsUi {
    let model = root.global::<ModsModel>();
    let ui = ModsUi {
        actions: Rc::new(RefCell::new(Vec::new())),
        rows: Rc::new(VecModel::default()),
        cards: Rc::new(VecModel::default()),
        detail_options: Rc::new(VecModel::default()),
        detail_facts: Rc::new(VecModel::default()),
        sheet_facts: Rc::new(VecModel::default()),
        sheet_warnings: Rc::new(VecModel::default()),
        sheet_steps: Rc::new(VecModel::default()),
        games: Rc::new(VecModel::default()),
        images: HashMap::new(),
    };
    model.set_rows(ui.rows.clone().into());
    model.set_cards(ui.cards.clone().into());
    model.set_detail_options(ui.detail_options.clone().into());
    model.set_detail_facts(ui.detail_facts.clone().into());
    model.set_sheet_facts(ui.sheet_facts.clone().into());
    model.set_sheet_warnings(ui.sheet_warnings.clone().into());
    model.set_sheet_steps(ui.sheet_steps.clone().into());
    sync_rows(&ui.games, &GAMES.iter().map(|g| SharedString::from(game_label(*g))).collect::<Vec<_>>());
    model.set_games(ui.games.clone().into());

    let index = |i: i32| i.max(0) as usize;
    macro_rules! on {
        ($name:ident, |$a:ident| $make:expr) => {{
            let q = ui.actions.clone();
            model.$name(move |$a| q.borrow_mut().push($make));
        }};
        ($name:ident, $make:expr) => {{
            let q = ui.actions.clone();
            model.$name(move || q.borrow_mut().push($make));
        }};
    }
    on!(on_tab_chosen, |i| ModsAction::Tab(index(i)));
    on!(on_game_chosen, |i| ModsAction::Game(index(i)));
    on!(on_classic_toggled, ModsAction::Classic);
    on!(on_row_selected, |i| ModsAction::RowSelected(index(i)));
    on!(on_row_toggled, |i| ModsAction::RowToggled(index(i)));
    {
        let q = ui.actions.clone();
        model.on_row_moved(move |i, d| q.borrow_mut().push(ModsAction::RowMoved(index(i), d)));
    }
    on!(on_row_removed, |i| ModsAction::RowRemoved(index(i)));
    {
        let q = ui.actions.clone();
        model.on_pointed(move |zone, item| q.borrow_mut().push(ModsAction::Pointed(zone, item)));
    }
    {
        let q = ui.actions.clone();
        model.on_row_pointed(move |row, control| q.borrow_mut().push(ModsAction::RowPointed(row, control)));
    }
    on!(on_card_selected, |i| ModsAction::CardSelected(index(i)));
    on!(on_card_activated, |i| ModsAction::CardActivated(index(i)));
    on!(on_card_primary, |i| ModsAction::CardActivated(index(i)));
    on!(on_detail_primary_activated, ModsAction::DetailPrimary);
    on!(on_detail_page_opened, ModsAction::DetailPage);
    on!(on_detail_closed, ModsAction::DetailClosed);
    {
        let q = ui.actions.clone();
        model.on_option_stepped(move |i, d| q.borrow_mut().push(ModsAction::OptionStepped(index(i), d)));
    }
    on!(on_options_reset, ModsAction::OptionsReset);
    on!(on_pick_archive, ModsAction::PickArchive);
    on!(on_pick_folder, ModsAction::PickFolder);
    on!(on_link_edited, |s| ModsAction::LinkEdited(s.to_string()));
    on!(on_link_submitted, |s| ModsAction::LinkSubmitted(s.to_string()));
    on!(on_empty_acted, ModsAction::EmptyActed);
    on!(on_footer_activated, |i| ModsAction::Footer(index(i)));
    on!(on_sheet_chosen, |i| ModsAction::Sheet(index(i)));
    ui
}

/// What the pointer reported without a click: it moves the highlight, never acts.
fn pointer_only(action: &ModsAction) -> bool {
    matches!(action, ModsAction::Pointed(..) | ModsAction::RowPointed(..) | ModsAction::CardSelected(_))
}

/// What works while the installed mods' files are still checked: looking, and choosing which play.
fn during_check(action: &ModsAction) -> bool {
    pointer_only(action)
        || matches!(
            action,
            ModsAction::Footer(0)
                | ModsAction::Tab(_)
                | ModsAction::Game(_)
                | ModsAction::Classic
                | ModsAction::RowSelected(_)
                | ModsAction::RowToggled(_)
                | ModsAction::RowMoved(..)
                | ModsAction::OptionStepped(..)
                | ModsAction::OptionsReset
        )
}

/// The reports to apply: with a key or pad press since the last drain, the keys win and the
/// pointer's highlight moves waiting with them are dropped (a key press acts on the highlight
/// it was pressed on, never on one a pointer move queued just before it).
fn applicable(pending: Vec<ModsAction>, keys_pressed: bool) -> Vec<ModsAction> {
    pending.into_iter().filter(|a| !(keys_pressed && pointer_only(a))).collect()
}

/// Applies what the screen reported. `Leave` when the player chose BACK.
pub(super) fn drain(ui: &ModsUi, mgr: &mut ModsManager, keys_pressed: bool) -> Outcome {
    let pending: Vec<ModsAction> = ui.actions.borrow_mut().drain(..).collect();
    let mut outcome = Outcome::Stay;
    for action in applicable(pending, keys_pressed) {
        if mgr.checking() && !matches!(action, ModsAction::Footer(0)) || mgr.settling() && !during_check(&action) {
            continue;
        }
        // A sheet takes every click until it is answered.
        if mgr.sheet.is_some() && !matches!(action, ModsAction::Sheet(_)) {
            continue;
        }
        match action {
            ModsAction::Tab(i) => {
                mgr.set_tab(match i {
                    0 => Tab::Featured,
                    2 => Tab::Add,
                    _ => Tab::Installed,
                });
            }
            ModsAction::Game(i) => mgr.set_game(GAMES[i.min(1)]),
            ModsAction::Classic => {
                mgr.zone = super::mods_manager::Zone::Classic;
                mgr.toggle_classic();
            }
            ModsAction::RowSelected(i) => {
                mgr.row = i;
                mgr.zone = super::mods_manager::Zone::List;
            }
            ModsAction::RowToggled(i) => mgr.toggle_row(i),
            ModsAction::RowMoved(i, d) => mgr.move_row(i, d),
            ModsAction::RowRemoved(i) => mgr.ask_remove(i),
            ModsAction::CardSelected(i) => {
                if !mgr.card_detail {
                    mgr.card = i;
                    mgr.zone = super::mods_manager::Zone::List;
                }
            }
            ModsAction::CardActivated(i) => {
                mgr.card = i;
                mgr.card_detail = true;
                mgr.zone = super::mods_manager::Zone::Detail;
                mgr.detail_cursor = 0;
            }
            ModsAction::DetailPrimary => {
                let card = mgr.card;
                mgr.card_primary(card);
            }
            ModsAction::DetailPage => mgr.open_detail_page(),
            ModsAction::DetailClosed => {
                mgr.card_detail = false;
                mgr.zone = super::mods_manager::Zone::List;
            }
            ModsAction::OptionStepped(i, d) => {
                mgr.zone = super::mods_manager::Zone::Detail;
                mgr.detail_cursor = i;
                mgr.step_mod_option(i, d);
            }
            ModsAction::OptionsReset => {
                mgr.reset_selected_options();
            }
            ModsAction::PickArchive => mgr.pick(false),
            ModsAction::PickFolder => mgr.pick(true),
            ModsAction::LinkEdited(s) => mgr.link_draft = s,
            ModsAction::LinkSubmitted(s) => {
                mgr.link_draft = s.clone();
                mgr.submit_link(&s);
            }
            ModsAction::EmptyActed => mgr.set_tab(Tab::Featured),
            ModsAction::Footer(i) => {
                if mgr.footer_activate(i) == Outcome::Leave {
                    outcome = Outcome::Leave;
                }
            }
            ModsAction::Sheet(i) => mgr.sheet_choose(i),
            ModsAction::Pointed(zone, item) => mgr.point(zone, item),
            ModsAction::RowPointed(row, control) => mgr.point_row(row, control),
        }
    }
    outcome
}

fn facts(list: &[Fact], named_mods: bool) -> Vec<ModFact> {
    list.iter()
        .map(|f| {
            // On dependency and server sheets the heading is a mod name. Most
            // values are already composed, or come straight from the author.
            let label = if named_mods { f.label.as_str() } else { caption(&f.label) };
            let value = match f.label.as_str() {
                "NOTES" | "PROBLEM" | "OUT OF DATE" | "NOT PREPARED" | "TO UPDATE" |
                "TO PREPARE" | "TO PREPARE AGAIN" if !named_mods => told(&f.value).into(),
                _ => f.value.as_str().into(),
            };
            ModFact { label: label.into(), value, warn: f.warn }
        })
        .collect()
}

impl ModsUi {
    /// The decoded picture of `path`, decoding at most one new file per frame (`budget`).
    fn image(&mut self, path: Option<&Path>, budget: &mut bool) -> Option<Image> {
        let path = path?;
        if let Some(known) = self.images.get(path) {
            return known.clone();
        }
        if !*budget {
            return None;
        }
        *budget = false;
        let image = load_picture(path);
        self.images.insert(path.to_path_buf(), image.clone());
        image
    }
}

/// A card picture from disk: PNG and JPEG through Slint, WebP (lossy or lossless) decoded here.
fn load_picture(path: &Path) -> Option<Image> {
    let bytes = std::fs::read(path).ok()?;
    if !(bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")) {
        return Image::load_from_path(path).ok();
    }
    let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(&bytes)).ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return None;
    }
    let count = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    let alpha = decoder.has_alpha();
    let mut rgba = vec![0u8; count];
    let len = if alpha { count } else { count / 4 * 3 };
    decoder.read_image(&mut rgba[..len]).ok()?;
    if !alpha {
        for i in (0..count / 4).rev() {
            let rgb = [rgba[3 * i], rgba[3 * i + 1], rgba[3 * i + 2]];
            rgba[4 * i..4 * i + 3].copy_from_slice(&rgb);
            rgba[4 * i + 3] = 255;
        }
    }
    let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&rgba, w, h);
    Some(Image::from_rgba8(buffer))
}

fn set_message(current: SharedString, next: &str, set: impl FnOnce(SharedString)) {
    set_text(current, &told(next), set);
}

fn set_text(current: SharedString, next: &str, set: impl FnOnce(SharedString)) {
    if current.as_str() != next {
        set(next.into());
    }
}

/// Projects the manager into `ModsModel` (only while the screen is up).
pub(super) fn sync(root: &GameUi, ui: &mut ModsUi, mgr: &mut ModsManager) {
    let model = root.global::<ModsModel>();
    model.set_active(true);
    let mut budget = true;
    let theme = root.global::<Theme>();
    // Cards per row from the window's width: two on a small window, up to five on an ultrawide one.
    let body = (theme.get_viewport_width() - 2.0 * (theme.get_viewport_width() * 0.03).clamp(20.0, 56.0)).min(1680.0);
    mgr.card_columns = ((body / 290.0).floor() as usize).clamp(2, 5);
    model.set_card_columns(mgr.card_columns as i32);

    model.set_tab(mgr.tab.index());
    model.set_game_index(GAMES.iter().position(|g| *g == mgr.game).unwrap_or(0) as i32);
    model.set_focus_zone(mgr.zone.index());
    let focus_index = match mgr.zone {
        super::mods_manager::Zone::Tabs => mgr.tab_cursor,
        super::mods_manager::Zone::Add => mgr.add_cursor,
        super::mods_manager::Zone::Footer => mgr.footer,
        super::mods_manager::Zone::Detail => mgr.detail_cursor,
        _ => 0,
    };
    model.set_focus_index(focus_index as i32);
    model.set_focus_action(mgr.action as i32);
    model.set_classic_only(mgr.classic_only);
    model.set_classic_available(!mgr.installed.is_empty() || mgr.classic_only);
    set_message(
        model.get_classic_line(),
        if mgr.checking() || mgr.error_text.is_some() {
            ""
        } else if mgr.installed.is_empty() && !mgr.classic_only {
            "No mods installed: both games play exactly as released."
        } else if mgr.classic_only {
            "On: both games play exactly as released. Your mods stay installed for when you turn it off."
        } else {
            "Turn on to play both games exactly as released, every mod off. Your mods stay installed."
        },
        |s| model.set_classic_line(s),
    );
    let count = mgr.installed.len();
    set_message(model.get_installed_badge(), &if count > 0 { count.to_string() } else { String::new() }, |s| model.set_installed_badge(s));

    // Installed rows of the game shown.
    let enabled_of_game: Vec<u32> = mgr.shown_rows().iter().filter_map(|m| m.order).collect();
    let first_order = enabled_of_game.iter().min().copied();
    let last_order = enabled_of_game.iter().max().copied();
    // Each row as it shows, with the picture file it still needs decoded and its mod (id, game).
    let rows_src: Vec<(ModRowItem, Option<PathBuf>, String, GameFamily)> = mgr
        .shown_rows()
        .iter()
        .map(|m| {
            let r = &m.record;
            let needs_prep = m.needs_prepare();
            let game_ready = mgr.prepared[usize::from(r.game == GameFamily::Swbf2)];
            let (status, warn) = if !game_ready {
                ("GAME NOT PREPARED", true)
            } else if (r.needs_swbf2_refresh() || m.can_refresh_2004()) && m.release_conflict().is_none() {
                ("OUT OF DATE", true)
            } else if r.problems.iter().any(|p| is_failure(p)) {
                ("PROBLEM", true)
            } else if needs_prep {
                ("NOT PREPARED", true)
            } else {
                ("", false)
            };
            let bytes = r.archive_bytes.max(r.prepared_bytes);
            let item = ModRowItem {
                id: r.id.as_str().into(),
                name: r.name.as_str().into(),
                byline: byline(&r.authors).into(),
                kinds: kinds_label(&r.kinds).into(),
                size: if bytes > 0.0 { size_text(bytes).into() } else { SharedString::new() },
                status: caption(status).into(),
                status_warn: warn,
                enabled: m.enabled,
                order: match m.order {
                    Some(o) if !r.replaces.is_empty() => say!("Load order {number}", number = o + 1).into(),
                    _ => SharedString::new(),
                },
                mark: initials(&r.name).into(),
                game: SharedString::new(),
                has_picture: false,
                picture: Image::default(),
                can_move_up: m.enabled && m.order.is_some() && m.order != first_order,
                can_move_down: m.enabled && m.order.is_some() && m.order != last_order,
                conflict: !mgr.conflicts_of(&r.id).is_empty(),
            };
            (item, m.picture_path.clone(), r.id.clone(), r.game)
        })
        .collect();
    let mut rows = Vec::with_capacity(rows_src.len());
    for (mut item, picture, id, game) in rows_src {
        // A mod bringing no picture of its own shows its featured card's.
        let picture = picture.or_else(|| mgr.featured_picture(&id, game));
        if let Some(image) = ui.image(picture.as_deref(), &mut budget) {
            item.has_picture = true;
            item.picture = image;
        }
        rows.push(item);
    }
    sync_rows(&ui.rows, &rows);
    model.set_selected_row(mgr.row as i32);

    // Empty states.
    let (empty_title, empty_line, empty_action) = match mgr.tab {
        Tab::Installed if mgr.checking() => ("CHECKING INSTALLED MODS...".into(), String::new(), String::new()),
        Tab::Installed => {
            let other = mgr.installed.len() - mgr.shown_rows().len();
            if let Some(err) = &mgr.error_text {
                ("YOUR MODS COULD NOT BE READ".to_string(), format!("{} {}", told(err), caption("Your games are not affected.")), String::new())
            } else if other > 0 {
                (
                    say!("NO {game} MODS YET", game = game_label(mgr.game)),
                    counted!(
                        "You have {n} {game} mods installed: choose {game} at the top right to see them.",
                        "You have {n} {game} mod installed: choose {game} at the top right to see it.",
                        other, game = game_label(other_game(mgr.game))
                    ),
                    String::new(),
                )
            } else {
                (
                    "NO MODS YET".to_string(),
                    "Mods add maps, armies and sounds made by players. Pick one from Featured, or drop a mod you downloaded onto this window."
                        .to_string(),
                    "SEE FEATURED MODS".to_string(),
                )
            }
        }
        Tab::Featured => {
            if mgr.catalogue_loading && mgr.catalogue.is_empty() {
                ("FETCHING THE FEATURED MODS".to_string(), "One moment.".to_string(), String::new())
            } else if mgr.catalogue.is_empty() {
                (
                    "THE FEATURED LIST IS NOT HERE".to_string(),
                    "It is fetched from battlefronteternal.com and could not be reached. Mods you already have can still be added from ADD A MOD.".to_string(),
                    String::new(),
                )
            } else {
                (
                    say!("NO FEATURED {game} MODS YET", game = game_label(mgr.game)),
                    "The list grows as mods are tested with this game. Choose the other game at the top right.".to_string(),
                    String::new(),
                )
            }
        }
        Tab::Add => (String::new(), String::new(), String::new()),
    };
    set_message(model.get_empty_title(), &empty_title, |s| model.set_empty_title(s));
    set_message(model.get_empty_line(), &empty_line, |s| model.set_empty_line(s));
    set_message(model.get_empty_action(), &empty_action, |s| model.set_empty_action(s));

    // Featured cards of the game shown.
    let installing = mgr.installing_id().map(str::to_string);
    let cards_src: Vec<(CatalogueEntry, Option<PathBuf>)> = {
        let entries: Vec<CatalogueEntry> = mgr.shown_cards().into_iter().cloned().collect();
        entries
            .into_iter()
            .map(|e| {
                let pic = e.picture_url.clone().and_then(|u| mgr.picture_for(&u));
                (e, pic)
            })
            .collect()
    };
    let mut cards = Vec::with_capacity(cards_src.len());
    for (e, pic) in &cards_src {
        let image = ui.image(pic.as_deref(), &mut budget);
        let (state, kind) = if mgr.is_installed(&e.id) {
            ("INSTALLED", 1)
        } else if installing.as_deref() == Some(e.id.as_str()) {
            ("INSTALLING", 3)
        } else if mgr.waiting_for(&e.id) {
            ("WAITING FOR THE FILE", 4)
        } else if entry_coming(e).is_some() {
            ("COMING", 5)
        } else if e.is_one_click() {
            ("INSTALL", 0)
        } else {
            ("FROM ITS PAGE", 2)
        };
        let (tested, tested_kind) = tested_chip(e.test_status);
        let needs = mgr.missing_requirements(e);
        let needs = if let Some(reason) = entry_coming(e) {
            say!("Coming: needs {reason}", reason)
        } else if !needs.is_empty() {
            say!("Needs {names}", names = needs.iter().map(entry_display_name).collect::<Vec<_>>().join(", "))
        } else {
            String::new()
        };
        let adds = if e.main_zip().is_some() || e.adds.is_empty() { e.description.clone() } else { e.adds.join("; ") };
        // A card shows the start of it; the detail shows all of it.
        let adds = match adds.char_indices().nth(240) {
            Some((cut, _)) => format!("{}...", adds[..cut].trim_end()),
            None => adds,
        };
        cards.push(ModCardItem {
            id: e.id.as_str().into(),
            name: entry_display_name(e).into(),
            byline: byline(&e.authors).into(),
            size: size_line(e).into(),
            adds: adds.into(),
            needs: needs.into(),
            state: caption(state).into(),
            state_kind: kind,
            tested: caption(tested).into(),
            tested_kind,
            mark: initials(&e.name).into(),
            game: game_tag(e.game).into(),
            has_picture: image.is_some(),
            picture: image.unwrap_or_default(),
        });
    }
    sync_rows(&ui.cards, &cards);
    model.set_selected_card(mgr.card as i32);
    model.set_card_detail_open(mgr.card_detail);
    let (note, note_warn) = match (&mgr.catalogue_note, mgr.catalogue_loading) {
        (Some((n, w)), _) => (n.clone(), *w),
        (None, true) if !mgr.catalogue.is_empty() => ("Checking for an updated list...".to_string(), false),
        _ => (String::new(), false),
    };
    set_message(model.get_featured_note(), &note, |s| model.set_featured_note(s));
    model.set_featured_note_warn(note_warn);

    sync_detail(&model, ui, mgr, &cards_src, &mut budget);

    // Add tab.
    if !model.get_link_focused() && model.get_link_draft().as_str() != mgr.link_draft {
        model.set_link_draft(mgr.link_draft.as_str().into());
    }
    let (add_note, add_warn) = mgr.add_note.clone().unwrap_or_default();
    set_message(model.get_add_note(), &add_note, |s| model.set_add_note(s));
    model.set_add_note_warn(add_warn);
    set_message(
        model.get_drop_line(),
        "A mod's archive or its unpacked folder, straight from your downloads. Nothing is installed until you see what it adds.",
        |s| model.set_drop_line(s),
    );
    set_message(
        model.get_formats_line(),
        "Reads .zip, .7z, .rar, supported .exe installers, .bin parts and folders. Programs are never installed or run.",
        |s| model.set_formats_line(s),
    );

    let (waiting_title, waiting_text) = mgr.waiting_text().unwrap_or_default();
    set_text(model.get_waiting_title(), &waiting_title, |s| model.set_waiting_title(s));
    set_text(model.get_waiting_text(), &waiting_text, |s| model.set_waiting_text(s));
    let (status, status_warn) = mgr.status.clone().or_else(|| mgr.check_note().map(|note| (note, false))).unwrap_or_default();
    set_message(model.get_status(), &status, |s| model.set_status(s));
    model.set_status_warn(status_warn);
    let (middle, right) = mgr.footer_labels();
    set_message(model.get_middle_label(), middle, |s| model.set_middle_label(s));
    set_message(model.get_right_label(), right, |s| model.set_right_label(s));

    sync_sheet(&model, ui, mgr);
}

/// The tested result as a card shows it: an untried mod is "not tried yet", never broken.
fn tested_chip(status: CatalogueTestStatus) -> (&'static str, i32) {
    match status {
        CatalogueTestStatus::Works => ("TESTED: WORKS", 0),
        CatalogueTestStatus::WorksWithGaps => ("WORKS WITH GAPS", 1),
        CatalogueTestStatus::NotYet => ("NOT TRIED YET", 2),
    }
}

/// The pinned file's size, or "about" the host's listed size.
fn size_line(e: &CatalogueEntry) -> String {
    match entry_shown_size(e) {
        Some((bytes, true)) => size_text(bytes),
        Some((bytes, false)) => say!("about {size}", size = size_text(bytes)),
        None => String::new(),
    }
}

fn other_game(game: GameFamily) -> GameFamily {
    match game {
        GameFamily::Swbf1 => GameFamily::Swbf2,
        GameFamily::Swbf2 => GameFamily::Swbf1,
    }
}

fn sync_detail(
    model: &ModsModel,
    ui: &mut ModsUi,
    mgr: &ModsManager,
    cards: &[(CatalogueEntry, Option<PathBuf>)],
    budget: &mut bool,
) {
    let mut list: Vec<Fact> = Vec::new();
    let fact = |label: &str, value: String| Fact { label: label.to_string(), value, warn: false };
    let warn = |label: &str, value: String| Fact { label: label.to_string(), value, warn: true };
    let (name, by, badge, badge_kind, text, picture, mark, game, page, primary) = if mgr.tab == Tab::Featured {
        let Some((e, pic)) = cards.get(mgr.card) else {
            return;
        };
        if let Some(reason) = entry_coming(e) {
            list.push(warn("COMING", say!("The game cannot load it yet: it needs {reason}. It lights up here when it can.", reason)));
        }
        let needs = mgr.requirement_names(e);
        if !needs.is_empty() {
            let missing = mgr.missing_requirements(e);
            let line = if missing.is_empty() {
                say!("{name} (installed)", name = needs.join(", "))
            } else {
                say!("{name}: offered first when you install this.", name = needs.join(", "))
            };
            list.push(fact("NEEDS", line));
        }
        let guide = super::mods_manager::featured_guide(e);
        model.set_detail_zip_guide(guide.is_some());
        if guide.is_none() && !e.version.is_empty() {
            list.push(fact("VERSION", e.version.clone()));
        }
        let size = size_line(e);
        if !size.is_empty() {
            list.push(fact("SIZE", match e.archive_format.as_deref() {
                Some("exe-installer" | "exe" | "exe-sfx") => say!("{size} (installer, read as data when supported and never run)", size),
                Some(other) => say!("{size} ({format} archive)", size, format = other.to_uppercase()),
                None => size,
            }));
        }
        if !e.adds.is_empty() {
            list.push(fact("WHAT IT ADDS", e.adds.iter().map(|a| format!("\u{2022} {a}")).collect::<Vec<_>>().join("\n")));
        }
        let tested = match e.test_status {
            CatalogueTestStatus::Works => "Works".to_string(),
            CatalogueTestStatus::WorksWithGaps => "Works, with the gaps below".to_string(),
            CatalogueTestStatus::NotYet => "Not tried with Battlefront Eternal yet".to_string(),
        };
        let tested = match &e.tested_with {
            Some(build) => say!("{tested} (build {build})", tested = caption(&tested), build),
            None => caption(&tested).to_owned(),
        };
        list.push(fact("TESTED", tested));
        if !e.gaps.is_empty() {
            list.push(warn("KNOWN GAPS", e.gaps.iter().map(|g| format!("\u{2022} {g}")).collect::<Vec<_>>().join("\n")));
        }
        if !e.kinds.is_empty() {
            list.push(fact("KIND", kinds_label(&e.kinds)));
        }
        if let Some(l) = &e.licence {
            list.push(fact("LICENCE OR PERMISSION", l.clone()));
        }
        let (badge, kind) = match e.test_status {
            CatalogueTestStatus::Works => ("TESTED: WORKS", 1),
            CatalogueTestStatus::WorksWithGaps => ("WORKS WITH GAPS", 2),
            CatalogueTestStatus::NotYet => ("NOT TRIED YET", 0),
        };
        (
            entry_display_name(e),
            byline(&e.authors),
            badge,
            kind,
            guide.unwrap_or_else(|| e.description.clone()),
            pic.clone(),
            initials(&e.name),
            game_tag(e.game),
            e.page_url.clone().unwrap_or_default(),
            mgr.card_primary_label(e).to_string(),
        )
    } else {
        let rows = mgr.shown_rows();
        let Some(m) = rows.get(mgr.row) else {
            return;
        };
        let r = &m.record;
        let package = mgr.catalogue.iter().find(|e| e.id == r.id)
            .and_then(|e| super::mods_manager::package_fact(e, &r.parts));
        let guided = package.as_ref().is_some_and(|p| p.warn);
        list.extend(package);
        if let Some(generation) = r.prepared_generation {
            let label = if r.prepared_stale {
                "Previous install"
            } else if !m.prepared_ready {
                "Needs preparation"
            } else if !m.missing_parts.is_empty() {
                "Partial install"
            } else {
                "Prepared"
            };
            list.push(fact("FILES", say!("{status}, generation {number}", status = caption(label), number = generation)));
        }
        if !r.missions.is_empty() {
            list.push(fact("ADDS", super::mods_manager::missions_line(&r.missions)));
        } else if !r.addon_dirs.is_empty() {
            list.push(fact("ADDS", counted!("{n} add-on folders", "{n} add-on folder", r.addon_dirs.len())));
        }
        if !r.replaces.is_empty() {
            list.push(fact("REPLACES", super::mods_manager::replaces_line(&r.replaces)));
        }
        if !m.missing_requires.is_empty() {
            let names: Vec<String> = m
                .missing_requires
                .iter()
                .map(|id| mgr.catalogue.iter().find(|e| e.id == *id).map_or_else(|| id.clone(), entry_display_name))
                .collect();
            list.push(warn("NEEDS", say!("Not installed yet: {names}.", names = names.join(", "))));
        }
        for wait in &m.waiting_requires {
            let name = mgr.mod_name(&wait.provider);
            list.push(warn(
                "NEEDS",
                match wait.why {
                    ModRequireWhy::Off => say!("{name} has what it needs: turn {name} on.", name),
                    ModRequireWhy::NotPrepared => say!("{name} has what it needs: prepare {name} first.", name),
                    ModRequireWhy::LoadsAfter => {
                        say!("{name} has what it needs: move {name} earlier in the load order than {other}.", name, other = r.name)
                    }
                    ModRequireWhy::Cycle => say!("{name} has what it needs, but {name} needs {other} in turn: no load order puts each before the other.", name, other = r.name),
                },
            ));
        }
        for c in mgr.conflicts_of(&r.id) {
            let others_list: Vec<String> = c.mod_ids.iter().filter(|i| **i != r.id).map(|i| mgr.mod_name(i)).collect();
            let others = others_list.join(", ");
            let winner = if c.winner_id == r.id { r.name.clone() } else { mgr.mod_name(&c.winner_id) };
            let text = match c.over {
                ModConflictOver::File => format_conflict_detail(c, &others_list, &winner),
                ModConflictOver::AddOnFolder => say!("{others} also carries the add-on folder {folder}. Where both change the same files, {winner} wins because it is later in the load order.", others, folder = c.target, winner),
                ModConflictOver::Map => say!("{others} also adds a map named {map}. The map of {winner} plays because it is later in the load order.", others, map = c.target, winner),
                ModConflictOver::Mission => {
                    let mission = r.missions.iter().find(|m| m.id == c.target).map_or_else(
                        || c.target.clone(),
                        |m| super::mods_manager::missions_line(std::slice::from_ref(m)),
                    );
                    say!("{others} also adds the mission {mission}. The one of {winner} plays because it is later in the load order.", others, mission, winner)
                }
            };
            list.push(warn("CONFLICT", text));
        }
        let (failures, notes): (Vec<&String>, Vec<&String>) =
            super::mods_manager::package_notes(&r.problems, guided).partition(|p| is_failure(p));
        for p in failures {
            list.push(warn("PROBLEM", p.clone()));
        }
        if r.needs_swbf2_refresh() && m.release_conflict().is_none() {
            list.push(warn("OUT OF DATE", "Choose PREPARE AGAIN to update this mod. Battlefront II plays in Classic mode while any enabled mod is out of date.".into()));
        } else if m.can_refresh_gameplay(&mgr.ctx.mods_dir) {
            list.push(warn("TO UPDATE", "This mod still plays. Choose PREPARE AGAIN to pick up the latest map or soldier fixes.".into()));
        } else if m.can_refresh_2004() {
            list.push(warn("OUT OF DATE", "This Battlefront I mod still plays. Choose PREPARE AGAIN to pick up the latest map fixes.".into()));
        } else if m.needs_prepare() && m.release_conflict().is_none() {
            let note = if r.addon_dirs.is_empty() {
                "Its replacement files need preparing before they can be played: choose PREPARE below."
            } else {
                "Its maps need preparing before they can be played: choose PREPARE below."
            };
            list.push(warn("NOT PREPARED", note.to_string()));
        }
        if let Some(needs) = Some(mgr.footer_labels().1).filter(|label| label.starts_with("PREPARE")).and_then(|_| mgr.prepare_needs(m)) {
            list.push(fact(if m.needs_prepare() { "TO PREPARE" } else { "TO PREPARE AGAIN" }, needs));
        }
        let mut size = Vec::new();
        if r.archive_bytes > 0.0 {
            size.push(say!("{size} download", size = size_text(r.archive_bytes)));
        }
        if r.prepared_bytes > 0.0 {
            size.push(say!("{size} prepared", size = size_text(r.prepared_bytes)));
        }
        if !size.is_empty() {
            list.push(fact("SIZE", size.join(", ")));
        }
        if !r.version.is_empty() {
            list.push(fact("VERSION", r.version.clone()));
        }
        for part in &r.parts {
            list.push(fact("PART", super::mods_manager::part_line(part)));
        }
        if let Some(l) = &r.licence {
            list.push(fact("LICENCE OR PERMISSION", l.clone()));
        }
        if !notes.is_empty() {
            list.push(fact("NOTES", notes.iter().map(|n| format!("\u{2022} {n}")).collect::<Vec<_>>().join("\n")));
        }
        let (badge, kind) = if mgr.classic_only {
            ("CLASSIC ONLY", 0)
        } else if !m.enabled {
            ("OFF", 0)
        } else if r.game == GameFamily::Swbf2 && mgr.installed.iter().any(|row| row.enabled && row.record.needs_swbf2_refresh()) {
            ("PAUSED", 0)
        } else {
            ("ON", 1)
        };
        // A mod bringing no picture of its own shows its featured card's.
        let picture = m.picture_path.clone().or_else(|| {
            cards.iter().find(|(e, _)| e.id == r.id && e.game == r.game).and_then(|(_, pic)| pic.clone())
        });
        (
            r.name.clone(),
            byline(&r.authors),
            badge,
            kind,
            r.description.clone(),
            picture,
            initials(&r.name),
            game_tag(r.game),
            r.page_url.clone().unwrap_or_default(),
            String::new(),
        )
    };
    let image = ui.image(picture.as_deref(), budget);
    set_text(model.get_detail_name(), &name, |s| model.set_detail_name(s));
    set_text(model.get_detail_byline(), &by, |s| model.set_detail_byline(s));
    set_message(model.get_detail_badge(), badge, |s| model.set_detail_badge(s));
    model.set_detail_badge_kind(badge_kind);
    set_text(model.get_detail_text(), &text, |s| model.set_detail_text(s));
    let (option_rows, can_reset) = mgr.selected_option_rows();
    let option_note = if option_rows.is_empty() {
        String::new()
    } else if mgr.zone == super::mods_manager::Zone::Detail && mgr.detail_cursor < option_rows.len() {
        option_rows[mgr.detail_cursor].note.clone()
    } else {
        option_rows[0].note.clone()
    };
    let mut section_count = 0i32;
    let slint_opts: Vec<ModOptionItem> = option_rows
        .into_iter()
        .map(|o| {
            if !o.section.is_empty() {
                section_count += 1;
            }
            ModOptionItem {
                section: caption(&o.section).into(),
                label: caption(&o.label).into(),
                value: caption(&o.value).into(),
                note: told(&o.note).into(),
                changed: o.changed,
                disabled: o.disabled,
                server_choice: o.server_choice,
                sections_before: section_count,
            }
        })
        .collect();
    sync_rows(&ui.detail_options, &slint_opts);
    set_message(model.get_detail_option_note(), &option_note, |s| model.set_detail_option_note(s));
    model.set_detail_options_can_reset(can_reset);
    sync_rows(&ui.detail_facts, &facts(&list, false));
    model.set_detail_has_picture(image.is_some());
    if let Some(image) = image {
        if model.get_detail_picture() != image {
            model.set_detail_picture(image);
        }
    }
    set_text(model.get_detail_mark(), &mark, |s| model.set_detail_mark(s));
    set_message(model.get_detail_game(), game, |s| model.set_detail_game(s));
    let page = https_url(&page).unwrap_or_default();
    set_text(model.get_detail_page(), &page, |s| model.set_detail_page(s));
    set_message(model.get_detail_primary(), &primary, |s| model.set_detail_primary(s));
    model.set_detail_primary_disabled(primary == "INSTALLING" || (mgr.installing_id().is_some() && primary == "INSTALL"));
}

fn sync_sheet(model: &ModsModel, ui: &mut ModsUi, mgr: &ModsManager) {
    let mut steps: Vec<ModStep> = Vec::new();
    let mut facts_list: Vec<Fact> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let (kind, eyebrow, title, text, accept, cancel, error, mark, fraction, indeterminate, detail, eta) = match &mgr.sheet {
        None => ("", String::new(), String::new(), String::new(), "", "", false, String::new(), 0.0, false, String::new(), String::new()),
        Some(Sheet::Requires { entry, needs, .. }) => {
            for n in needs {
                let mut line = byline(&n.authors);
                let size = size_line(n);
                if !size.is_empty() {
                    line = format!("{line}, {size}");
                }
                if !n.is_one_click() {
                    line.push_str(". ");
                    line.push_str(caption("Its page opens and the file is picked up from your Downloads."));
                }
                facts_list.push(Fact { label: entry_display_name(n).to_uppercase(), value: line, warn: false });
            }
            let names: Vec<String> = needs.iter().map(entry_display_name).collect();
            (
                "confirm",
                "ONE MORE FIRST".to_string(),
                say!("{name} needs {others}", name = entry_display_name(entry), others = listed(&names)),
                "Both are installed, one after the other, in this one step.".to_string(),
                "INSTALL BOTH",
                "NOT NOW",
                false,
                initials(&entry.name),
                0.0,
                false,
                String::new(),
                String::new(),
            )
        }
        Some(Sheet::Confirm { inspection, meta, catalogue_entry, found, choose_game, .. }) => {
            let (f, w) = mgr.confirm_facts();
            facts_list = f;
            warnings = w;
            let name = catalogue_entry
                .as_deref()
                .map(entry_display_name)
                .or_else(|| meta.as_deref().and_then(|m| m.name.clone()))
                .unwrap_or_else(|| inspection.suggested_name.clone());
            let (eyebrow, text, accept, cancel) = if *choose_game {
                (
                    "WHICH GAME IS IT FOR?".to_string(),
                    "Its files do not say which game it was made for. Choose its game (Escape cancels).".to_string(),
                    "BATTLEFRONT II (2005)",
                    "BATTLEFRONT (2004)",
                )
            } else if found.is_some() {
                ("FOUND IN YOUR DOWNLOADS: INSTALL THIS?".to_string(), String::new(), "INSTALL", "CANCEL")
            } else {
                ("ABOUT TO INSTALL".to_string(), String::new(), "INSTALL", "CANCEL")
            };
            (
                "confirm",
                eyebrow,
                name.clone(),
                text,
                accept,
                cancel,
                false,
                initials(&name),
                0.0,
                false,
                String::new(),
                String::new(),
            )
        }
        Some(Sheet::Progress(p)) => {
            if matches!(p.outcome, Some(Err(_))) {
                warnings = super::mods_manager::shown_reasons(&p.problems);
            }
            for (i, label) in p.steps.iter().enumerate() {
                let state = match &p.outcome {
                    Some(Err(_)) if i == p.current => 3,
                    Some(Ok(_)) => 2,
                    _ if i < p.current => 2,
                    _ if i == p.current => 1,
                    _ => 0,
                };
                steps.push(ModStep { label: told(label).into(), state });
            }
            let (text, accept, cancel, error) = match &p.outcome {
                None => (p.why.clone(), "", if p.cancelling { "" } else { "CANCEL" }, false),
                Some(Ok(_)) => (p.detail.clone(), "DONE", "", false),
                Some(Err(reason)) => (reason.clone(), "OK", "", true),
            };
            (
                "progress",
                if p.outcome.is_some() { String::new() } else { "PLEASE WAIT".to_string() },
                p.title.clone(),
                text,
                accept,
                cancel,
                error,
                p.mark.clone(),
                p.fraction,
                p.indeterminate && p.outcome.is_none(),
                if p.outcome.is_none() { p.detail.clone() } else { String::new() },
                if p.outcome.is_none() { p.eta_text() } else { String::new() },
            )
        }
        Some(Sheet::JoinWait) => {
            let (title, text) = mgr.waiting_text().unwrap_or_default();
            (
                "message",
                "GET AND JOIN".to_string(),
                title,
                format!("{text} {}", caption("Once it is in and prepared, you join the server.")),
                "",
                "STOP",
                false,
                String::new(),
                0.0,
                false,
                String::new(),
                String::new(),
            )
        }
        Some(Sheet::Message { eyebrow, title, text, error }) => (
            "message",
            eyebrow.clone(),
            title.clone(),
            text.clone(),
            "OK",
            "",
            *error,
            String::new(),
            0.0,
            false,
            String::new(),
            String::new(),
        ),
        Some(Sheet::Join { .. }) => {
            let gate = mgr.join.as_ref();
            let missing = gate.map(|g| g.plan.missing.as_slice()).unwrap_or(&[]);
            let total = gate.map_or(0.0, |g| g.plan.missing_total_bytes);
            for m in missing {
                let info = &m.server_mod;
                let mut line = Vec::new();
                if !info.version.is_empty() {
                    line.push(say!("version {version}", version = info.version));
                }
                let by = byline(&info.authors);
                if !by.is_empty() {
                    line.push(by);
                }
                let bytes = if info.size_bytes > 0.0 {
                    info.size_bytes
                } else {
                    m.catalogue_entry.as_ref().map_or(0.0, |e| e.size_bytes)
                };
                if bytes > 0.0 {
                    line.push(size_text(bytes));
                }
                let one_click = m.verified_in_catalogue
                    && m.catalogue_entry.as_ref().is_some_and(CatalogueEntry::is_one_click);
                let listed = m.in_featured_list();
                let host = m
                    .catalogue_entry
                    .as_ref()
                    .and_then(|e| e.download_urls.first().map(String::as_str))
                    .or(info.source_url.as_deref())
                    .and_then(https_url)
                    .map(|u| u.trim_start_matches("https://").split('/').next().unwrap_or("").to_string());
                if one_click {
                    if let Some(h) = &host {
                        line.push(say!("from {host}, verified in the featured list", host = h));
                    } else {
                        line.push(caption("verified in the featured list").to_string());
                    }
                } else if listed {
                    line.push(caption("in the featured list (download from its page)").to_string());
                } else {
                    line.push(caption("not in the featured list").to_string());
                }
                let value = line.join(", ");
                let label = if m.local_mismatch {
                    say!("{name} (YOUR COPY DIFFERS)", name = info.name.to_uppercase())
                } else {
                    info.name.to_uppercase()
                };
                facts_list.push(Fact { label, value, warn: !listed });
                if !listed {
                    warnings.push(say!("{name} is not in the featured list (or its version differs). Battlefront Eternal only downloads mods verified in the featured list automatically; open its page if you trust this server, add it in MODS, then join again.", name = info.name));
                } else if !one_click && mgr.join_page_download().is_some() {
                    warnings.push(say!("{name} must be downloaded from its own page: OPEN ITS PAGE opens it, and the file is picked up from your Downloads folder, installed and prepared, then you join.", name = info.name));
                } else if !one_click {
                    warnings.push(say!("{name} must be downloaded from its own page: open its page, add it in MODS, then join again.", name = info.name));
                }
            }
            let gettable = mgr.join_gettable();
            let pages = mgr.join_openable_pages();
            let accept = if gettable {
                "GET AND JOIN"
            } else if !pages.is_empty() {
                "OPEN ITS PAGE"
            } else {
                ""
            };
            let intro = if gettable {
                if total > 0.0 {
                    counted!("To join, get {n} mods ({size} in all). Nothing is downloaded unless you choose GET AND JOIN; your games are not changed.",
                        "To join, get {n} mod ({size} in all). Nothing is downloaded unless you choose GET AND JOIN; your games are not changed.",
                        missing.len(), size = size_text(total))
                } else {
                    counted!("To join, get {n} mods. Nothing is downloaded unless you choose GET AND JOIN; your games are not changed.",
                        "To join, get {n} mod. Nothing is downloaded unless you choose GET AND JOIN; your games are not changed.", missing.len())
                }
            } else if mgr.join_page_download().is_some() {
                "This server plays a mod you do not have in its version. Get it from its page: it is installed and prepared when it lands in your Downloads folder, then you join.".to_string()
            } else {
                counted!("This server plays {n} mods you do not have in its version. Add them in MODS first, then join again.",
                    "This server plays {n} mod you do not have in its version. Add it in MODS first, then join again.", missing.len())
            };
            (
                "confirm",
                "THIS SERVER PLAYS WITH MODS".to_string(),
                gate.map(|g| g.server.clone()).unwrap_or_default(),
                intro,
                accept,
                "BACK TO SERVERS",
                false,
                String::new(),
                0.0,
                false,
                String::new(),
                String::new(),
            )
        }
        Some(Sheet::Remove { name, needed_by, .. }) => (
            "remove",
            "REMOVE A MOD".to_string(),
            say!("Remove {name}?", name),
            if needed_by.is_empty() {
                caption("Its files are deleted from this computer. Your games and your other mods are not touched.").to_string()
            } else {
                let needed = match needed_by.as_slice() {
                    [name] => say!("{name} needs it: without it that mod does not play as its authors made it.", name),
                    names => say!("{names} need it: without it they do not play as their authors made them.", names = names.join(", ")),
                };
                format!("{needed} {}", caption("Its files are deleted from this computer. Your games and your other mods are not touched."))
            },
            "REMOVE",
            "KEEP IT",
            false,
            initials(name),
            0.0,
            false,
            String::new(),
            String::new(),
        ),
    };
    set_text(model.get_sheet(), kind, |s| model.set_sheet(s));
    model.set_join_open(mgr.join.is_some() && mgr.sheet.is_some());
    set_message(model.get_sheet_eyebrow(), &eyebrow, |s| model.set_sheet_eyebrow(s));
    set_text(model.get_sheet_title(), &title, |s| model.set_sheet_title(s));
    if matches!(mgr.sheet, Some(Sheet::JoinWait | Sheet::Remove { .. })) {
        set_text(model.get_sheet_text(), &text, |s| model.set_sheet_text(s));
    } else {
        set_message(model.get_sheet_text(), &text, |s| model.set_sheet_text(s));
    }
    set_message(model.get_sheet_accept(), accept, |s| model.set_sheet_accept(s));
    set_message(model.get_sheet_cancel(), cancel, |s| model.set_sheet_cancel(s));
    model.set_sheet_error(error);
    set_text(model.get_sheet_mark(), &mark, |s| model.set_sheet_mark(s));
    model.set_sheet_has_picture(false);
    model.set_sheet_fraction(fraction);
    model.set_sheet_indeterminate(indeterminate);
    set_message(model.get_sheet_detail(), &detail, |s| model.set_sheet_detail(s));
    set_message(model.get_sheet_eta(), &eta, |s| model.set_sheet_eta(s));
    model.set_sheet_tick(mgr.tick);
    // With one button, it is the one lit; with two, the manager's choice.
    let button = if cancel.is_empty() || accept.is_empty() {
        if accept.is_empty() { 1 } else { 0 }
    } else {
        mgr.sheet_button() as i32
    };
    model.set_sheet_button(button);
    sync_rows(&ui.sheet_facts, &facts(&facts_list, matches!(mgr.sheet, Some(Sheet::Join { .. } | Sheet::Requires { .. }))));
    sync_rows(&ui.sheet_warnings, &warnings.iter().map(|w| SharedString::from(told(w))).collect::<Vec<_>>());
    sync_rows(&ui.sheet_steps, &steps);
}

/// Human-readable conflict line for the MODS detail pane. User script slot clashes
/// (`user_script_<N>.lvl`) name the colliding slot so the player sees that only the
/// later mod's script is kept.
fn format_conflict_detail(
    conflict: &bfe_desktop::mods::ModConflict,
    others: &[String],
    winner_name: &str,
) -> String {
    let leaf = conflict.target.rsplit('/').next().unwrap_or(&conflict.target);
    if let Some(slot) = bfe_desktop::mods::detect::user_script_slot(leaf) {
        say!("{others} also uses user script slot {slot} ({file}). Only {winner}'s script is kept because it is later in the load order.", others = others.join(", "), slot, file = leaf, winner = winner_name)
    } else {
        let kind = kinds_label(&[conflict.kind]);
        say!("{others} also replaces {what} ({file}). {winner} wins because it is later in the load order.", others = others.join(", "), what = leaf.trim_end_matches(".lvl"), file = if super::text_language::code() == "en" { kind.to_lowercase() } else { kind }, winner = winner_name)
    }
}

/// The screen is not shown: its model goes quiet (no sheet, nothing focused).
pub(super) fn hide(root: &GameUi) {
    let model = root.global::<ModsModel>();
    if model.get_active() {
        model.set_active(false);
        model.set_sheet("".into());
        model.set_join_open(false);
    }
}

#[cfg(test)]
mod tests {
    use super::{applicable, format_conflict_detail, ModsAction};
    use bfe_desktop::mods::{ModConflict, ModConflictOver, ModKind};

    #[test]
    fn a_dependency_named_like_an_archive_error_survives() {
        crate::app::text_language::in_german(|| {
            let name = "Archive is truncated. {name}";
            let value = bfe_render::say!("{name} (installed)", name);
            let fact = super::Fact { label: "NEEDS".into(), value, warn: false };
            assert!(super::facts(&[fact], false)[0].value.as_str().contains(name));
        });
    }

    #[test]
    fn mod_fields_do_not_become_menu_text_or_error_messages() {
        crate::app::text_language::in_german(|| {
            for name in ["SPACE", "Found {n}. Keep it zipped.", "Archive is truncated.", "EXIT TO Mars", "A. B."] {
                let mut shown = slint::SharedString::default();
                super::set_text(Default::default(), name, |s| shown = s);
                assert_eq!(shown.as_str(), name);
                let named = super::Fact { label: name.into(), value: name.into(), warn: false };
                let facts = super::facts(&[named], true);
                assert_eq!(facts[0].label.as_str(), name);
                assert_eq!(facts[0].value.as_str(), name);
                let file = super::Fact { label: "FROM".into(), value: name.into(), warn: false };
                assert_eq!(super::facts(&[file], false)[0].value.as_str(), name);
            }
        });
    }

    #[test]
    fn a_key_press_drops_the_pointer_moves_queued_before_it_but_never_a_click() {
        let queued = || {
            vec![
                ModsAction::Pointed(4, 2),
                ModsAction::RowPointed(1, 3),
                ModsAction::CardSelected(2),
                ModsAction::Sheet(1),
                ModsAction::RowToggled(0),
            ]
        };
        let kept = applicable(queued(), true);
        assert_eq!(kept.len(), 2);
        assert!(matches!(kept[0], ModsAction::Sheet(1)));
        assert!(matches!(kept[1], ModsAction::RowToggled(0)));
        // With no key pressed since the last drain the pointer's moves apply.
        assert_eq!(applicable(queued(), false).len(), 5);
    }

    #[test]
    fn user_script_slot_conflict_line_names_the_slot_and_winning_mod() {
        let conflict = ModConflict {
            target: "user_script_10.lvl".into(),
            kind: ModKind::Other,
            mod_ids: vec!["script-a".into(), "script-b".into()],
            winner_id: "script-b".into(),
            over: ModConflictOver::File,
        };
        let line = format_conflict_detail(&conflict, &["Script B".into()], "Script B");
        assert!(line.contains("user script slot 10"), "{line}");
        assert!(line.contains("user_script_10.lvl"), "{line}");
        assert!(line.contains("Script B"), "{line}");
    }
}
