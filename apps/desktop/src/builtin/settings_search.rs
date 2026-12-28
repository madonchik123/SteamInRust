//! Individual settings, in addition to the section names in the sidebar.
use super::Section;
use egui::Ui;
use ui::Theme;

type Hit = (Section, &'static str);

// Use the same labels as the actual groups and rows, in either layout.
const SETTINGS: &[Hit] = {
    use Section::*;
    &[
        (Account, "Account details"),
        (Account, "Phone Number"),
        (Account, "Steam ID"),
        (Friends, "Your friend code"),
        (Security, "Steam Guard"),
        (Security, "Authorized devices"),
        (Security, "Password"),
        (Privacy, "Profile Privacy"),
        (Wallet, "Wallet code"),
        (Wallet, "Purchase history"),
        (Wallet, "Licenses"),
        (Wallet, "Market listings"),
        (Language, "Interface language"),
        (Notifications, "New chat messages"),
        (Notifications, "Steam notifications"),
        (Notifications, "Friend comes online"),
        (Notifications, "Friend starts playing a game"),
        (Interface, "Close to tray"),
        #[cfg(windows)]
        (Interface, "Close Steam after the game"),
        (Interface, "Ask which account to use"),
        (Interface, "Start SteamInRust in Big Picture"),
        (Interface, "Open steam:// links"),
        (Appearance, "Theme"),
        (Appearance, "Colors"),
        (Appearance, "Accent color"),
        (Appearance, "Second accent"),
        (Appearance, "Corner roundness"),
        (Appearance, "Layout"),
        (Appearance, "Interface scale"),
        (Appearance, "App icon"),
        (Library, "Collections"),
        (Library, "Add a non-Steam game"),
        (Downloads, "Automatic updates"),
        (Downloads, "Download region"),
        (Downloads, "Limit bandwidth"),
        (Downloads, "Temporary speed limit"),
        (Folders, "Picture cache"),
        (Folders, "Library folders"),
        (Folders, "Installed games"),
        (Cloud, "Steam Cloud"),
        (Overlay, "In-game overlay"),
        (Overlay, "Screenshots"),
        (Overlay, "FPS counter"),
        (Accessibility, "Interface size"),
        (Accessibility, "Scroll speed"),
        (About, "Data folder"),
    ]
};

pub(super) fn download_target(label: &str) -> Option<&'static str> {
    match label {
        "Limit bandwidth" => Some("bandwidth"),
        "Temporary speed limit" => Some("timer"),
        "Download region" => Some("region"),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Search {
    pub text: String,
    previous: String,
    language: Option<i18n::Lang>,
    hits: Vec<Hit>,
}

impl Search {
    fn update(&mut self) {
        let query = self.text.trim();
        if self.previous == query && self.language == Some(i18n::language()) {
            return;
        }
        self.language = Some(i18n::language());
        self.previous = query.to_owned();
        self.hits.clear();
        if query.is_empty() {
            return;
        }
        let query = query.to_lowercase();
        for &(section, label) in SETTINGS {
            let alias = match label {
                "Limit bandwidth" => "download speed limit",
                "Temporary speed limit" => "bandwidth timer",
                "Installed games" => "move games disk space",
                "FPS counter" => "frame rate",
                _ => "",
            };
            let names = format!("{} {} {alias}", label, i18n::tr(label)).to_lowercase();
            if query.split_whitespace().all(|term| names.contains(term)) {
                self.hits.push((section, label));
            }
        }
    }

    pub(super) fn results(&mut self, ui: &mut Ui, t: &Theme) -> Option<Hit> {
        self.update();
        for &(section, label) in &self.hits {
            let name = i18n::tr(label);
            let response = super::nav_item(ui, t, name, false).on_hover_ui(|ui| {
                if let Some((_, parent)) = super::SECTIONS.iter().flatten().find(|(s, _)| *s == section) {
                    ui.label(format!("{} › {name}", i18n::tr(parent)));
                }
            });
            if response.clicked() {
                return Some((section, label));
            }
        }
        None
    }
}

// The body for a newly selected section is drawn on the next frame.
fn target_id() -> egui::Id {
    egui::Id::unique("settings-search-target")
}

pub(super) fn target(ui: &Ui, label: &'static str) {
    ui.data_mut(|d| d.insert_temp(target_id(), i18n::tr(label)));
    ui.request_repaint();
}

pub(super) fn clear_target(ui: &Ui) {
    ui.data_mut(|d| d.remove::<&'static str>(target_id()));
}

pub(super) fn reveal(ui: &Ui, label: &str) {
    if ui.data(|d| d.get_temp::<&'static str>(target_id())) == Some(label) {
        ui.scroll_to_cursor(Some(egui::Align::Center));
        clear_target(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_targets_reach_the_controls_in_both_layouts() {
        use super::super::{self as settings, Ctx, Extension};
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let client = client::Client::spawn(rt.handle(), std::sync::Arc::new(|_| {}));
        let state = client::State::default();
        let mut local = local::LocalState::default();
        local.libraries.push("library".into());
        local.games.push(model::InstalledGame {
            app_id: 10, name: "Example".into(), library: "library".into(), install_dir: Default::default(),
            state: model::InstallState::Installed, size_on_disk: 1024, last_played: None, playtime_minutes: None,
            last_updated: None, last_update_bytes: None, update_at: None, update_bytes: None,
        });
        for theme in ui::themes::builtins() {
            let egui = egui::Context::default();
            ui::install_fonts(&egui);
            theme.apply(&egui);
            let mut registry = extensions::Registry::default();
            let mut actions = Vec::new();
            let flags = settings::SharedFlags::default();
            let mut storage = settings::storage::Storage::default();
            let mut downloads = crate::builtin::downloads::Downloads::new(flags.clone());
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))),
                ..Default::default()
            };
            let mut out = egui.run_ui(raw, |ui| {
                let mut ctx = Ctx::new(&state, &local, &theme, 1.0, &client, &mut registry, &mut actions);
                target(ui, "FPS counter");
                settings::overlay(ui, &theme, &mut ctx, &flags);
                assert!(ui.data(|d| d.get_temp::<&'static str>(target_id())).is_none());
                target(ui, "New chat messages");
                settings::notifications(ui, &theme, &flags);
                assert!(ui.data(|d| d.get_temp::<&'static str>(target_id())).is_none());
                target(ui, "Installed games");
                storage.show(ui, &theme, &local);
                assert!(ui.data(|d| d.get_temp::<&'static str>(target_id())).is_none());
                downloads.on_navigate("downloads", download_target("Limit bandwidth"));
                downloads.page("downloads", ui, &mut ctx);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn individual_settings_match_by_label_or_keyword() {
        let mut search = Search::default();
        for (input, section, label) in [
            (" FPS ", Section::Overlay, "FPS counter"),
            ("cache", Section::Folders, "Picture cache"),
            ("Overlay", Section::Overlay, "In-game overlay"),
            ("MOVE games", Section::Folders, "Installed games"),
            ("bandwidth", Section::Downloads, "Limit bandwidth"),
            ("speed limit", Section::Downloads, "Temporary speed limit"),
            ("chat messages", Section::Notifications, "New chat messages"),
        ] {
            search.text = input.into();
            search.update();
            assert!(search.hits.contains(&(section, label)), "{input}");
        }
        search.text.clear();
        search.update();
        assert!(search.hits.is_empty());
        assert_eq!(download_target("Limit bandwidth"), Some("bandwidth"));
        assert_eq!(download_target("Automatic updates"), None);
    }
}
