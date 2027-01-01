//! The same language page precedes discovery results and opens from Options.
use super::{shell::ShellHost, StandaloneWindowApp};
use bfe_desktop::paths::{likely_content_dirs, DesktopPaths};
use bfe_render::hud_model2::language::{self, Language};
use bfe_ui::{GameUi, LanguageModel, Theme};
use slint::{ComponentHandle, SharedString, VecModel};
use std::{env, path::Path, rc::Rc};

/// Kept until the question is answered: the first start saves its graphics settings before that,
/// and a player who closes the window there is still asked at the next start.
const UNANSWERED: &str = "text-language-unanswered";

pub(super) fn begin_question(user_data: &Path) {
    language::suggest_system_language();
    if let Err(error) = std::fs::create_dir_all(user_data).and_then(|()| std::fs::write(user_data.join(UNANSWERED), "")) {
        eprintln!("Language question not noted: {error}");
    }
}

fn unanswered(user_data: &Path) -> bool {
    user_data.join(UNANSWERED).exists() && !user_data.join("text-language").exists()
}

pub(super) fn first_start(paths: &DesktopPaths, explicit: Option<&Path>) -> bool {
    if unanswered(&paths.user_data_dir) { return true; }
    if bfe_online::default_identity_path().is_some_and(|p| p.exists())
        || bfe_online::default_consent_path().is_some_and(|p| p.exists()) {
        return false;
    }
    let home = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")).map(std::path::PathBuf::from);
    let exe = env::current_exe().unwrap_or_default();
    let mut likely = likely_content_dirs(explicit, false, &paths.project_root,
        &exe, env::var_os("APPIMAGE").as_deref().map(Path::new),
        home.as_deref().unwrap_or(&paths.project_root));
    likely.push(paths.user_data_dir.join("content"));
    likely.push(paths.project_root.join("content"));
    if let Some(dir) = exe.parent() { likely.push(dir.join("content")); }
    if let Ok(cwd) = env::current_dir() { likely.extend([cwd.join("public"), cwd.join("content")]); }
    needs_choice(paths, likely.iter().map(|p| p.as_path()))
}

// Check markers before loading defaults or adopting an older profile. Logs,
// instance locks and an empty data folder can already exist on a clean start.
fn needs_choice<'a>(paths: &'a DesktopPaths, likely: impl Iterator<Item = &'a Path>) -> bool {
    if paths.settings_file.exists() || paths.player_settings_file.exists()
        || ["text-language", "network-identity.json", "online-consent.json", "profiles"]
            .iter().any(|name| paths.user_data_dir.join(name).exists()) {
        return false;
    }
    ![paths.content_root.as_path(), paths.managed_content_dir.as_path()].into_iter().chain(likely).any(|root| {
        [".prepare.json", "common/common.json", ".prepare-swbf2.json", "swbf2/.prepare-swbf2.json",
            "swbf2/common/common.json", "swbf2/.content/.prepare-swbf2.json", "swbf2/.content/common/common.json"]
            .iter().any(|file| root.join(file).is_file())
    })
}

pub(super) struct Picker {
    first: bool,
    choices: Vec<Language>,
    selected: usize,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Action {
    Hover(usize),
    Accept(usize),
    Cancel,
}

impl Picker {
    pub(super) fn new(first: bool) -> Self {
        let choices: Vec<_> = language::available().collect();
        let selected = choices.iter().position(|&l| l == language::active()).unwrap_or(0);
        Self { first, choices, selected }
    }

    fn columns(&self) -> usize { if self.choices.len() <= 5 { 1 } else { 3 } }

    fn key(&self, key: &str, shift: bool) -> Option<Action> {
        let index = self.selected;
        let count = self.choices.len();
        let columns = self.columns();
        let target = match key {
            "Home" => 0,
            "End" => count - 1,
            "ArrowLeft" | "Tab" if key != "Tab" || shift => (index + count - 1) % count,
            "ArrowRight" | "Tab" => (index + 1) % count,
            "ArrowUp" => index.checked_sub(columns).unwrap_or_else(|| index + (count - index - 1) / columns * columns),
            "ArrowDown" if index + columns < count => index + columns,
            "ArrowDown" => index % columns,
            "Enter" | " " | "Space" => return Some(Action::Accept(index)),
            "Escape" | "Backspace" => return Some(Action::Cancel),
            _ => return None,
        };
        Some(Action::Hover(target))
    }
}

pub(super) fn sync(root: &GameUi, shell: &ShellHost) {
    let model = root.global::<LanguageModel>();
    let Some(picker) = &shell.language_picker else {
        if model.get_visible() { model.set_visible(false); }
        return;
    };
    if !model.get_visible() {
        let names = picker.choices.iter().map(|lang| SharedString::from(lang.name())).collect::<Vec<_>>();
        model.set_names(Rc::new(VecModel::from(names)).into());
        model.set_columns(picker.columns() as i32);
        model.set_first(picker.first);
        root.global::<Theme>().set_menu_theme(shell.app.settings.menu_theme.as_str().into());
    } else if model.get_selected() == picker.selected as i32 {
        return;
    }
    // Preview this page only. Cancelling never changes the game or the saved preference.
    let [heading, back] = picker.choices[picker.selected].picker_labels();
    model.set_selected(picker.selected as i32);
    model.set_heading(heading.into());
    model.set_back(back.into());
    model.set_visible(true);
}

impl StandaloneWindowApp {
    pub(super) fn choosing_language(&self) -> bool {
        self.shell.as_ref().is_some_and(|s| s.language_picker.is_some())
    }

    pub(super) fn language_key(&mut self, key: &str, shift: bool) {
        if let Some(ui) = &mut self.slint_ui { ui.set_keyboard_nav(true); }
        if let Some(action) = self.shell.as_ref().and_then(|s| s.language_picker.as_ref()).and_then(|p| p.key(key, shift)) {
            self.language_action(action);
        }
    }

    pub(super) fn language_action(&mut self, action: Action) {
        let Some(shell) = &mut self.shell else { return };
        let Some(picker) = &mut shell.language_picker else { return };
        match action {
            Action::Hover(i) if i < picker.choices.len() => picker.selected = i,
            Action::Accept(i) if i < picker.choices.len() => {
                let choice = picker.choices[i];
                if let Err(error) = language::save(choice) {
                    eprintln!("Text language could not be saved: {error}");
                    language::preview(choice);
                } else {
                    let _ = std::fs::remove_file(self.settings.paths.user_data_dir.join(UNANSWERED));
                }
                shell.language_picker = None;
                if let Some(root) = &shell.controls_content_root {
                    shell.options_ctrl.context.swbf2_control_strings = super::control_strings::load(root);
                }
                shell.options_ctrl.refresh_active_screen();
                if let Some(ui) = &self.slint_ui { ui.refresh_language(shell); }
            }
            Action::Cancel if !picker.first => shell.language_picker = None,
            _ => return,
        }
        if let Some(ui) = &self.slint_ui {
            sync(&ui.root, shell);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_question_only_on_clean_start() {
        let dir = env::temp_dir().join(format!("language-first-{}", std::process::id()));
        let paths = bfe_desktop::paths::resolve_desktop_paths(&bfe_desktop::paths::DesktopPathsOptions {
            home: Some(dir.clone()), platform: "linux".into(), ..Default::default()
        });
        let other = dir.join("other");
        let ask = || needs_choice(&paths, std::iter::once(other.as_path()));
        std::fs::create_dir_all(&paths.user_data_dir).unwrap();
        assert!(ask());
        for file in [paths.settings_file.clone(), paths.player_settings_file.clone(),
            paths.user_data_dir.join("text-language"), paths.user_data_dir.join("network-identity.json"),
            paths.managed_content_dir.join(".prepare.json"), other.join("swbf2/.content/common/common.json")] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "unknown").unwrap();
            assert!(!ask(), "{}", file.display());
            std::fs::remove_file(file).unwrap();
        }
        assert!(ask());

        // Closed at the question: the graphics settings are saved by then, the answer is not.
        begin_question(&paths.user_data_dir);
        std::fs::create_dir_all(paths.player_settings_file.parent().unwrap()).unwrap();
        std::fs::write(&paths.player_settings_file, "{}").unwrap();
        assert!(first_start(&paths, None));
        std::fs::write(paths.user_data_dir.join("text-language"), "en").unwrap();
        assert!(!unanswered(&paths.user_data_dir) && !ask());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn language_keys_reach_every_name_and_return_to_english() {
        let mut picker = Picker { first: true, choices: language::ALL.to_vec(), selected: 0 };
        for count in (1..=language::ALL.len()).rev() {
            picker.choices.truncate(count);
            for i in 0..count {
                picker.selected = i;
                assert!(matches!(picker.key("Enter", false), Some(Action::Accept(j)) if i == j));
                assert!(matches!(picker.key("Home", false), Some(Action::Hover(0))));
                assert!(matches!(picker.key("Tab", false), Some(Action::Hover(j)) if j == (i + 1) % count));
                let Some(Action::Hover(next)) = picker.key("ArrowDown", false) else { panic!() };
                assert!(next < count);
                picker.selected = next;
                assert!(matches!(picker.key("ArrowUp", false), Some(Action::Hover(j)) if i == j));
            }
        }
    }
}
