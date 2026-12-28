//! Desktop settings view over the shared native options controller.
use super::{settings::AppSettingsStore, shell::ShellHost};
use bfe_desktop::discover::steam_roots;
use bfe_interface::{
    options::OptionKind,
    screen::MenuScreen,
    widgets::{
        ButtonWidget, OptionsItem, OptionsLayoutKind, OptionsWidget, TextWidget, Widget,
        WidgetAction,
    },
};
impl ShellHost {
    pub(super) fn open_integrations(&mut self, settings: &AppSettingsStore) {
        let env = std::env::vars().collect();
        let platform = if cfg!(target_os = "windows") {
            "win32"
        } else if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(std::path::PathBuf::from);
        let steam = steam_roots(platform, home.as_deref(), &env)
            .iter()
            .any(|p| p.exists());
        let detail = settings.desktop.discord_detail();
        let item =
            |id: &str, label: &str, value: &str, kind, disabled, note: &str, action| OptionsItem {
                id: id.into(),
                label: label.into(),
                value_text: value.into(),
                kind,
                ratio: 0.,
                min: 0.,
                max: 1.,
                step: 1.,
                disabled,
                dim: false,
                hidden: false,
                note: note.into(),
                action,
            };
        let activity = match detail {
            "full" => "MAP AND SERVER",
            "game" => "GAME ONLY",
            _ => "OFF",
        };
        let mut items = vec![
            item(
                "discord-activity",
                "DISCORD ACTIVITY",
                activity,
                OptionKind::Choice,
                false,
                "WHAT DISCORD FRIENDS SEE WHILE YOU PLAY",
                Some(WidgetAction::Named("discord-cycle".into())),
            ),
            item(
                "discord-status",
                "DISCORD",
                if detail == "off" {
                    "OFF"
                } else {
                    "NOT CONNECTED"
                },
                OptionKind::Fixed,
                true,
                "",
                None,
            ),
            item(
                "steam",
                "STEAM LIBRARY",
                if steam {
                    "ADD TO STEAM"
                } else {
                    "STEAM NOT FOUND"
                },
                OptionKind::Action,
                !steam,
                "STEAM SHOWS FRIENDS WHAT YOU PLAY WHEN THE GAME STARTS THROUGH IT",
                steam.then(|| WidgetAction::Named("steam-offer".into())),
            ),
        ];
        if steam && cfg!(target_os = "linux") {
            items.push(item(
                "steam-overlay-linux",
                "STEAM OVERLAY",
                "NOT ON LINUX",
                OptionKind::Fixed,
                true,
                "",
                None,
            ));
        }
        let widgets = vec![
            Widget::Text(TextWidget::title("title", "STEAM & DISCORD", 10.)),
            Widget::Options(OptionsWidget::with_layout(
                "rows",
                OptionsLayoutKind::Game,
                items,
                self.interface_surface.height,
            )),
            Widget::Button(ButtonWidget::new("back", "back", "BACK", None)),
        ];
        if self
            .options_ctrl
            .stack
            .top()
            .is_some_and(|s| s.id == "options-integrations")
        {
            self.options_ctrl.stack.pop();
        }
        let mut screen = MenuScreen::new("options-integrations", widgets);
        screen.dim_behind = true;
        self.options_ctrl.stack.push(screen);
    }
    /// A named pipe on disk is no proof Discord accepted the activity. Keep the
    /// open row current as the worker connects or loses the session.
    pub(super) fn update_discord_status(&mut self, detail: &str, connected: bool) {
        let Some(screen) = self
            .options_ctrl
            .stack
            .top_mut()
            .filter(|s| s.id == "options-integrations")
        else {
            return;
        };
        let Some(Widget::Options(rows)) = screen.widget_mut("rows") else {
            return;
        };
        if let Some(status) = rows
            .items
            .iter_mut()
            .find(|item| item.id == "discord-status")
        {
            let text = if detail == "off" {
                "OFF"
            } else if connected {
                "CONNECTED"
            } else {
                "NOT CONNECTED"
            };
            if status.value_text != text {
                status.value_text = text.into();
            }
        }
    }

    pub(super) fn step_discord_detail(&mut self, settings: &mut AppSettingsStore, back: bool) {
        let record = settings
            .desktop
            .presence
            .get_or_insert_with(Default::default);
        let i = match record.discord.as_deref() {
            Some("full") => 0,
            Some("game") => 1,
            _ => 2,
        };
        let next = ["full", "game", "off"][(i + if back { 2 } else { 1 }) % 3];
        record.discord = Some(next.into());
        settings.desktop.discord_presence = next != "off";
        if let Err(error) = settings.save_desktop() {
            eprintln!("cannot save presence preference: {error}");
        }
        self.open_integrations(settings);
    }
}
