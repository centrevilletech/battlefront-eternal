//! `CONTROLLER OPTIONS` and `CONTROLLER BUTTONS`: a game pad's settings and button layout.
//!
//! The desktop client keeps these in its own file (`controller-settings.json`, written only
//! after a change). It fills [`PadOptions::page`] with what to show; the pages hand the
//! player's changes back through [`PadOptions::events`]. The buttons page has the controls
//! page's own frame, seat tabs and list, so it reads the same in every menu style.
use super::{back_button, controls_page, reset_button, OptionsController};
use crate::hotkeys::tabs_for;
use crate::options::OptionKind;
use crate::popup::ok_popup;
use crate::screen::MenuScreen;
use crate::widgets::{ListEntry, OptionsItem, OptionsLayoutKind, OptionsWidget, TabItem, TabsWidget, TextWidget, Widget, WidgetAction};
use bfe_family::GameFamily;

pub const SETTINGS_PAGE: &str = "options-controller";
pub const BUTTONS_PAGE: &str = "options-controller-buttons";
const CAPTURE_POPUP: &str = "pad-capture";

/// One tuning row: an id the client knows, its label, the shown value and, for a slider,
/// where the value sits between its ends.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PadRow {
    pub id: String,
    pub label: String,
    pub value: String,
    pub slider: Option<f64>,
    /// Footer help while the row is selected.
    pub note: &'static str,
}

/// One physical button of the layout shown: its name on the connected pad and its action.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PadButton {
    pub glyph: String,
    pub action: String,
}

/// What the client shows on the two pages.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PadPage {
    /// The connected controller in words ("XBOX CONTROLLER"), or that none is connected.
    pub device: String,
    pub rows: Vec<PadRow>,
    /// The buttons of [`PadOptions::family`] in seat [`PadOptions::tab`].
    pub buttons: Vec<PadButton>,
}

/// A change the player asked for on the pages.
#[derive(Clone, Debug, PartialEq)]
pub enum PadEvent {
    Step { id: String, dir: i32 },
    Ratio { id: String, ratio: f64 },
    ResetSettings,
    ResetLayout { family: GameFamily, tab: String },
    /// The next pad button pressed takes row `row`'s action (the client ends the capture).
    Rebind { family: GameFamily, tab: String, row: usize },
}

#[derive(Clone, Debug)]
pub struct PadOptions {
    pub page: PadPage,
    pub events: Vec<PadEvent>,
    pub family: GameFamily,
    pub tab: String,
}

impl Default for PadOptions {
    fn default() -> Self {
        Self { page: PadPage::default(), events: Vec::new(), family: GameFamily::Swbf1, tab: "infantry".into() }
    }
}

fn title(text: &str) -> TextWidget {
    TextWidget::title("title", text, 10.0)
}

fn row(r: &PadRow) -> OptionsItem {
    OptionsItem {
        id: r.id.clone(),
        label: r.label.clone(),
        value_text: r.value.clone(),
        kind: if r.slider.is_some() { OptionKind::Slider } else { OptionKind::Choice },
        ratio: r.slider.unwrap_or(0.),
        min: 0.,
        max: 1.,
        step: 0.05,
        disabled: false,
        dim: false,
        hidden: false,
        note: r.note.into(),
        action: None,
    }
}

impl OptionsController {
    /// `CONTROLLER OPTIONS`: the connected pad, the tuning rows, then `BUTTON LAYOUT`.
    pub fn controller_screen(&self) -> MenuScreen {
        let page = &self.pad.page;
        let mut items = vec![OptionsItem {
            id: "pad.device".into(),
            label: "CONTROLLER".into(),
            value_text: page.device.clone(),
            kind: OptionKind::Fixed,
            ..row(&PadRow::default())
        }];
        items.extend(page.rows.iter().map(row));
        items.push(OptionsItem {
            id: "pad.buttons".into(),
            label: "BUTTON LAYOUT".into(),
            value_text: "EDIT".into(),
            kind: OptionKind::Action,
            action: Some(WidgetAction::OpenPage("controller-buttons".into())),
            ..row(&PadRow::default())
        });
        let rows = OptionsWidget::with_layout("rows", OptionsLayoutKind::Audio, items, self.context.surface_height);
        let mut screen = MenuScreen::new(
            SETTINGS_PAGE,
            vec![
                Widget::Text(title("CONTROLLER OPTIONS")),
                Widget::Options(rows),
                Widget::Button(back_button(&self.context.strings)),
                Widget::Button(reset_button("controller", &self.context.strings)),
            ],
        );
        screen.dim_behind = true;
        screen
    }

    /// `CONTROLLER BUTTONS`: the controls page's frame with a game row, the game's seat
    /// tabs and the buttons of the chosen seat, each one rebindable.
    pub fn controller_buttons_screen(&self) -> MenuScreen {
        let pad = &self.pad;
        let mut screen = controls_page(&self.settings, &self.context, "infantry");
        screen.id = BUTTONS_PAGE.into();
        if let Some(Widget::Text(text)) = screen.widget_mut("title") {
            text.text = "CONTROLLER BUTTONS".into();
        }
        if let Some(Widget::Tabs(widget)) = screen.widget_mut("tabs") {
            let tabs = tabs_for(pad.family);
            let spacing = crate::option_pages::SAFE_W / tabs.len() as f64;
            let y = widget.y;
            let items = tabs
                .iter()
                .enumerate()
                .map(|(i, t)| TabItem {
                    id: t.id.into(),
                    label: t.label.into(),
                    x: 16. + i as f64 * spacing,
                    y,
                    width: spacing * 0.9,
                    flipped: false,
                })
                .collect();
            *widget = TabsWidget::new("tabs", items, &pad.tab, y, 24., crate::fonts::FONT_TINY);
        }
        if let Some(Widget::Options(opts)) = screen.widget_mut("rows") {
            opts.items = vec![OptionsItem {
                id: "pad.game".into(),
                label: "GAME".into(),
                value_text: pad.family.title().to_uppercase(),
                ..row(&PadRow::default())
            }];
            opts.selected = 0;
        }
        if let Some(Widget::Text(heading)) = screen.widget_mut("heading") {
            heading.text = format!("BUTTONS: {}", pad.page.device);
        }
        if let Some(Widget::List(list)) = screen.widget_mut("bindings") {
            list.rows = pad
                .page
                .buttons
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    let action = WidgetAction::StartRebind { tab: "pad".into(), action: i.to_string(), label: b.action.clone() };
                    ListEntry::two_col(i.to_string(), b.action.clone(), b.glyph.clone(), false, Some(action))
                })
                .collect();
        }
        if let Some(Widget::Button(reset)) = screen.widget_mut("reset") {
            reset.action = Some(WidgetAction::ResetPage("controller-buttons".into()));
        }
        // The d-pad walks the buttons first; the shoulders reach the seat tabs and the game.
        screen.focus_policy = crate::screen::ScreenFocus::Keep;
        screen.set_focus_by_id("bindings");
        screen
    }

    /// Rebuilds an open controller page from [`PadOptions::page`], keeping the selection.
    pub fn refresh_pad_screen(&mut self) {
        let Some(top) = self.stack.top() else { return };
        let fresh = match top.id.as_str() {
            SETTINGS_PAGE => self.controller_screen(),
            BUTTONS_PAGE => self.controller_buttons_screen(),
            _ => return,
        };
        let Some(top) = self.stack.top_mut() else { return };
        for (old, new) in top.widgets.iter_mut().zip(fresh.widgets) {
            match (old, new) {
                (Widget::Options(o), Widget::Options(n)) => {
                    let (selected, first) = (o.selected.min(n.items.len().saturating_sub(1)), o.first);
                    *o = n;
                    o.selected = selected;
                    o.first = first;
                }
                (Widget::List(l), Widget::List(n)) => {
                    let (selected, first) = (l.selected.min(n.rows.len().saturating_sub(1)), l.first);
                    *l = n;
                    l.selected = selected;
                    l.first = first;
                }
                (old, new) => *old = new,
            }
        }
    }

    /// Whether the press-a-button prompt is up (the client then reads the next pad button).
    pub fn pad_capturing(&self) -> bool {
        self.stack.top().is_some_and(|s| s.id == CAPTURE_POPUP)
    }

    /// Closes the press-a-button prompt once the client has taken the button.
    pub fn end_pad_capture(&mut self) {
        if self.pad_capturing() {
            self.stack.pop();
            self.refresh_pad_screen();
        }
    }

    /// Opens the controller pages; true when `page` was one of them.
    pub(super) fn open_pad_page(&mut self, page: &str) -> bool {
        let screen = match page {
            "controller" => {
                // The game the controls page shows (in a battle, the battle's game).
                self.pad.family = self.controls_family;
                self.controller_screen()
            }
            "controller-buttons" => {
                self.pad.tab = "infantry".into();
                self.controller_buttons_screen()
            }
            _ => return false,
        };
        self.stack.push(screen);
        true
    }

    /// Takes the events of the controller pages; true when the event was theirs.
    pub(super) fn pad_event(&mut self, event: &crate::input::MenuInputEvent) -> bool {
        use crate::input::MenuInputEvent as E;
        let Some(top) = self.stack.top().map(|s| s.id.clone()) else { return false };
        if top != SETTINGS_PAGE && top != BUTTONS_PAGE {
            return false;
        }
        match event {
            E::StepOption { key, .. } if key == "pad.game" => {
                self.pad.family = match self.pad.family {
                    GameFamily::Swbf1 => GameFamily::Swbf2,
                    GameFamily::Swbf2 => GameFamily::Swbf1,
                };
                self.pad.tab = "infantry".into();
                self.pad.events.push(PadEvent::Step { id: key.clone(), dir: 0 });
            }
            E::StepOption { key, dir } if key.starts_with("pad.") => {
                self.pad.events.push(PadEvent::Step { id: key.clone(), dir: *dir })
            }
            E::SetOptionRatio { key, ratio } if key.starts_with("pad.") => {
                self.pad.events.push(PadEvent::Ratio { id: key.clone(), ratio: *ratio })
            }
            E::Action(WidgetAction::ResetPage(page)) if page == "controller" => self.pad.events.push(PadEvent::ResetSettings),
            E::Action(WidgetAction::ResetPage(page)) if page == "controller-buttons" => {
                self.pad.events.push(PadEvent::ResetLayout { family: self.pad.family, tab: self.pad.tab.clone() })
            }
            E::Action(WidgetAction::SelectTab(tab)) if top == BUTTONS_PAGE => {
                self.pad.tab = tab.clone();
                self.pad.events.push(PadEvent::Step { id: "pad.tab".into(), dir: 0 });
            }
            E::Action(WidgetAction::StartRebind { tab, action, label }) if tab == "pad" => {
                let Ok(row) = action.parse() else { return true };
                self.pad.events.push(PadEvent::Rebind { family: self.pad.family, tab: self.pad.tab.clone(), row });
                let mut popup = ok_popup(&format!("PRESS THE NEW BUTTON FOR\n{label}\nON THE CONTROLLER"), &self.context.strings);
                popup.id = CAPTURE_POPUP.into();
                popup.modal = true;
                self.stack.push(popup);
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::MenuInputEvent as E;

    fn controller() -> OptionsController {
        let mut ctrl = OptionsController::new(crate::settings::Settings::new(), Default::default());
        ctrl.pad.page = PadPage {
            device: "XBOX CONTROLLER".into(),
            rows: vec![PadRow { id: "pad.deadZone".into(), label: "STICK DEAD ZONE".into(), value: "18%".into(), slider: Some(0.2), note: "" }],
            buttons: vec![PadButton { glyph: "A".into(), action: "Jump".into() }, PadButton { glyph: "B".into(), action: "Crouch".into() }],
        };
        ctrl
    }

    // Invented page data: the settings page lists the device, the rows and the way to the
    // buttons; the player's steps, slider drags, resets and rebinds come back as events.
    #[test]
    fn the_pages_show_the_clients_data_and_return_the_players_changes() {
        let mut ctrl = controller();
        ctrl.open_page("controller");
        let top = ctrl.stack.top().unwrap();
        assert_eq!(top.id, SETTINGS_PAGE);
        let Some(Widget::Options(opts)) = top.widget("rows") else { panic!("rows") };
        let ids: Vec<&str> = opts.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["pad.device", "pad.deadZone", "pad.buttons"]);
        ctrl.apply_event(E::StepOption { key: "pad.deadZone".into(), dir: 1 });
        ctrl.apply_event(E::SetOptionRatio { key: "pad.deadZone".into(), ratio: 0.5 });
        ctrl.apply_event(E::Action(WidgetAction::ResetPage("controller".into())));
        assert_eq!(
            ctrl.pad.events,
            [
                PadEvent::Step { id: "pad.deadZone".into(), dir: 1 },
                PadEvent::Ratio { id: "pad.deadZone".into(), ratio: 0.5 },
                PadEvent::ResetSettings,
            ]
        );
        ctrl.pad.events.clear();
        ctrl.apply_event(E::Action(WidgetAction::OpenPage("controller-buttons".into())));
        let top = ctrl.stack.top().unwrap();
        assert_eq!(top.id, BUTTONS_PAGE);
        let Some(Widget::List(list)) = top.widget("bindings") else { panic!("list") };
        assert_eq!(list.rows.len(), 2);
        ctrl.apply_event(E::StepOption { key: "pad.game".into(), dir: 1 });
        assert_eq!(ctrl.pad.family, GameFamily::Swbf2);
        ctrl.apply_event(E::Action(WidgetAction::StartRebind { tab: "pad".into(), action: "1".into(), label: "Crouch".into() }));
        assert!(ctrl.pad_capturing());
        assert!(ctrl.pad.events.contains(&PadEvent::Rebind { family: GameFamily::Swbf2, tab: "infantry".into(), row: 1 }));
        ctrl.end_pad_capture();
        assert!(!ctrl.pad_capturing());
        assert_eq!(ctrl.stack.top().unwrap().id, BUTTONS_PAGE);
    }

    // The options menu leads to the controller page in both games' menus.
    #[test]
    fn the_options_menu_lists_controller_options() {
        let ctrl = controller();
        let menu = ctrl.stack.top().unwrap();
        let found = menu.widgets.iter().any(|w| match w {
            Widget::Rows(rows) => rows.rows.iter().any(|r| r.action == Some(WidgetAction::OpenPage("controller".into()))),
            _ => false,
        });
        assert!(found);
    }
}
