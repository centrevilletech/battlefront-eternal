//! Options > UPDATES (app/updates.rs gives the rows): the version, what the updater does, when
//! it last looked, CHECK NOW, RESTART NOW when an update is ready, the new version's headlines,
//! the automatic updates switch and how the game was installed. It is an option page like the
//! others, so the keyboard, the mouse, a controller and the three menu looks all work on it.
use super::{shell::ShellHost, updates::OptionRow};
use bfe_desktop::update::service::ReleaseNotes;
use bfe_interface::{
    options::OptionKind,
    screen::MenuScreen,
    widgets::{ButtonWidget, OptionsItem, OptionsLayoutKind, OptionsWidget, TextWidget, Widget, WidgetAction},
};

/// The page's id on the options stack.
pub(super) const PAGE: &str = "options-updates";

fn item(row: &OptionRow) -> OptionsItem {
    // A row that only informs cannot be selected; one with a note can, so its note shows.
    let selectable = row.action.is_some() || !row.note.is_empty();
    OptionsItem {
        id: row.id.into(),
        label: row.label.clone(),
        value_text: row.value.clone(),
        kind: if row.choice {
            OptionKind::Choice
        } else if selectable {
            OptionKind::Action
        } else {
            OptionKind::Fixed
        },
        ratio: 0.,
        min: 0.,
        max: 1.,
        step: 1.,
        disabled: !selectable,
        dim: false,
        hidden: false,
        note: row.note.clone(),
        action: row.action.map(|name| WidgetAction::Named(name.into())),
    }
}

impl ShellHost {
    /// Whether Options > UPDATES is the page on top.
    pub(super) fn updates_page_open(&self) -> bool {
        self.options_ctrl.stack.top().is_some_and(|s| s.id == PAGE)
    }

    /// Whether the selected row of the open Options > UPDATES page is `id`.
    pub(super) fn updates_row_selected(&self, id: &str) -> bool {
        self.options_ctrl.stack.top().filter(|s| s.id == PAGE).is_some_and(|screen| {
            screen.widgets.iter().any(|w| matches!(w, Widget::Options(o) if o.items.get(o.selected).is_some_and(|i| i.id == id)))
        })
    }

    /// Whether the Options widget on Options > UPDATES is focused on its last selectable row.
    pub(super) fn updates_last_selectable_focused(&self) -> bool {
        self.options_ctrl.stack.top().filter(|s| s.id == PAGE).is_some_and(|screen| {
            let Some(wi) = screen.focused else { return false };
            matches!(screen.widgets.get(wi), Some(Widget::Options(o))
                if o.items.iter().rposition(|i| !i.hidden && !i.disabled) == Some(o.selected))
        })
    }

    /// Opens Options > UPDATES with `rows` and optional grouped release `notes`, or brings the
    /// open page up to date in place: the same rows keep the player's place; a row that comes or
    /// goes keeps it as near as it can.
    pub(super) fn show_updates(&mut self, rows: &[OptionRow], notes: Option<(String, ReleaseNotes)>, open: bool) {
        self.updates_notes = notes;
        let items: Vec<OptionsItem> = rows.iter().map(item).collect();
        if let Some(screen) = self.options_ctrl.stack.screens.last_mut().filter(|s| s.id == PAGE) {
            for widget in &mut screen.widgets {
                if let Widget::Options(options) = widget {
                    if options.items != items {
                        let selected_id = options.items.get(options.selected).map(|i| i.id.clone());
                        options.items = items;
                        options.selected = selected_id
                            .and_then(|id| options.items.iter().position(|i| i.id == id))
                            .or_else(|| options.items.iter().position(|i| !i.disabled))
                            .unwrap_or(0);
                    }
                    return;
                }
            }
            return;
        }
        if !open {
            return;
        }
        self.options_scroll_delta = Some(0.0);
        let mut options = OptionsWidget::with_layout("rows", OptionsLayoutKind::Game, items, self.interface_surface.height);
        if let Some(first) = options.items.iter().position(|i| !i.disabled) {
            options.selected = first;
        }
        let widgets = vec![
            Widget::Text(TextWidget::title("title", "UPDATES", 10.)),
            Widget::Options(options),
            Widget::Button(ButtonWidget::new("back", "back", "BACK", None)),
        ];
        let mut screen = MenuScreen::new(PAGE, widgets);
        screen.dim_behind = true;
        self.options_ctrl.stack.push(screen);
    }
}
