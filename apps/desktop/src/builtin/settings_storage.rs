//! Installed game sizes and dates from the last local library scan.

use egui::Ui;
use i18n::t;
use model::{AppId, InstalledGame};
use std::collections::BTreeSet;
use std::path::PathBuf;
use ui::{Theme, widgets as w};

#[derive(Default, Clone, Copy, PartialEq)]
enum Order {
    #[default]
    Largest,
    Oldest,
    Newest,
}

#[derive(Default)]
pub(super) struct Storage {
    folder: Option<PathBuf>,
    order: Order,
    selected: BTreeSet<AppId>,
}

impl Storage {
    fn rows<'a>(&self, games: &'a [InstalledGame]) -> Vec<&'a InstalledGame> {
        let mut rows: Vec<_> = games.iter()
            .filter(|g| matches!(g.state, model::InstallState::Installed | model::InstallState::UpdateRequired))
            .filter(|g| self.folder.as_ref().is_none_or(|p| *p == g.library))
            .collect();
        // Unknown dates belong at the end in either direction.
        match self.order {
            Order::Largest => rows.sort_by_key(|g| std::cmp::Reverse(g.size_on_disk)),
            Order::Oldest => rows.sort_by_key(|g| g.last_played.filter(|&v| v > 0).unwrap_or(u64::MAX)),
            Order::Newest => rows.sort_by_key(|g| std::cmp::Reverse(g.last_played.unwrap_or(0))),
        }
        rows
    }

    // Resolve against the current list: a move or uninstall can finish while Settings is open.
    fn selection(&self, games: &[&InstalledGame]) -> (Vec<AppId>, u64) {
        let mut ids = Vec::with_capacity(self.selected.len());
        let mut bytes = 0u64;
        for g in games.iter().filter(|g| self.selected.contains(&g.app_id)) {
            ids.push(g.app_id);
            bytes = bytes.saturating_add(g.size_on_disk);
        }
        (ids, bytes)
    }

    pub(super) fn show(&mut self, ui: &mut Ui, t: &Theme, local: &local::LocalState) {
        if self.folder.as_ref().is_some_and(|p| !local.libraries.contains(p)) {
            self.folder = None;
            self.selected.clear();
        }
        super::group(ui, t, t!("Installed games"), |ui| {
            if local.games.is_empty() {
                self.selected.clear();
                ui.label(w::body_m(t, t!("No installed games"), t.text_dim));
                return;
            }
            let mut folders = vec![(None, t!("All library folders").to_string())];
            folders.extend(local.libraries.iter().map(|p| (Some(p.clone()), p.display().to_string())));
            let width = ui.available_width();
            if w::select(ui, t, &mut self.folder, &folders, width) {
                self.selected.clear();
            }
            ui.horizontal_wrapped(|ui| {
                for (order, label) in [
                    (Order::Largest, t!("Largest first")),
                    (Order::Oldest, t!("Least recently played")),
                    (Order::Newest, t!("Most recently played")),
                ] {
                    if w::sort_chip(ui, t, label, self.order == order).clicked() {
                        self.order = order;
                    }
                }
            });
            ui.label(w::body_s(t, t!("Local play dates and game sizes. Workshop files are counted when you move games."), t.text_dim));
            let games = self.rows(&local.games);
            if games.is_empty() {
                ui.label(w::body_m(t, t!("No installed games"), t.text_dim));
            }
            let height = t.dense(48.0).max(t.typography.body_m.size + t.typography.body_s.size + t.spacing.md);
            egui::ScrollArea::vertical()
                .id_salt(("storage-games", &self.folder, self.order as u8))
                .max_height(height * 7.0)
                .auto_shrink([false, true])
                .show_rows(ui, height, games.len(), |ui, range| {
                    for g in &games[range] {
                        ui.push_id(g.app_id, |ui| {
                            let mut checked = self.selected.contains(&g.app_id);
                            ui.horizontal(|ui| {
                                ui.set_height(height);
                                w::checkbox(ui, t, &mut checked, t.dense(20.0));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(w::body_m(t, ui::bytes(g.size_on_disk), t.text));
                                    let width = ui.available_width();
                                    ui.vertical(|ui| {
                                        ui.set_width(width);
                                        ui.spacing_mut().item_spacing.y = 0.0;
                                        let name = egui::Label::new(w::body_m(t, &g.name, t.text)).truncate().sense(egui::Sense::click());
                                        if ui.add(name).on_hover_text(g.library.display().to_string()).clicked() {
                                            checked = !checked;
                                        }
                                        let date = g.last_played.filter(|&v| v > 0).map(ui::date).unwrap_or_else(|| t!("Unknown").to_string());
                                        ui.add(egui::Label::new(w::body_s(t, t!("Last played {when}", when = date), t.text_dim)).truncate());
                                    });
                                });
                            });
                            if checked {
                                self.selected.insert(g.app_id);
                            } else {
                                self.selected.remove(&g.app_id);
                            }
                        });
                    }
                });
            if !self.selected.is_empty() {
                let (ids, bytes) = self.selection(&games);
                if ids.len() != self.selected.len() {
                    self.selected = ids.iter().copied().collect();
                }
                if !ids.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(w::body_m(t, t!("{n} selected · {size}", n = ids.len(), size = ui::bytes(bytes)), t.text));
                        if w::button(ui, t, None, t!("Move selected…"), w::Kind::Primary, w::Size::Sm).clicked() {
                            super::super::library::game_move::request_open(ids);
                            self.selected.clear();
                        }
                        if w::button(ui, t, None, t!("Clear selection"), w::Kind::Ghost, w::Size::Sm).clicked() {
                            self.selected.clear();
                        }
                    });
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(app_id: AppId, folder: &str, size: u64, last_played: Option<u64>) -> InstalledGame {
        InstalledGame {
            app_id, name: app_id.to_string(), library: folder.into(), install_dir: Default::default(),
            state: model::InstallState::Installed, size_on_disk: size, last_played, playtime_minutes: None,
            last_updated: None, last_update_bytes: None, update_at: None, update_bytes: None,
        }
    }

    #[test]
    fn selection_only_moves_and_counts_games_still_in_view() {
        let games = [game(1, "ssd", 9, None), game(2, "disk", 12, None), game(3, "ssd", 7, None)];
        let view = Storage { folder: Some("ssd".into()), selected: [1, 2, 3, 42].into(), ..Default::default() };
        assert_eq!(view.selection(&view.rows(&games)), (vec![1, 3], 16));
        assert_eq!(view.selection(&[]), (vec![], 0));
    }

    #[test]
    fn partial_downloads_are_not_offered_for_moves() {
        let mut games = [game(1, "ssd", 9, None), game(2, "ssd", 5, None)];
        games[0].state = model::InstallState::Downloading;
        games[1].state = model::InstallState::UpdateRequired;
        let view = Storage { selected: [1, 2].into(), ..Default::default() };
        assert_eq!(view.selection(&view.rows(&games)), (vec![2], 5));
    }

    #[test]
    fn storage_filters_by_library_and_orders_unknown_dates_last() {
        let games = [game(1, "ssd", 9, None), game(2, "disk", 12, Some(30)), game(3, "ssd", 7, Some(10)), game(4, "ssd", 4, Some(0))];
        let mut view = Storage::default();
        let ids = |v: &Storage| v.rows(&games).iter().map(|g| g.app_id).collect::<Vec<_>>();
        assert_eq!(ids(&view), [2, 1, 3, 4]);
        view.order = Order::Oldest;
        assert_eq!(ids(&view), [3, 2, 1, 4]);
        view.order = Order::Newest;
        assert_eq!(ids(&view), [2, 3, 1, 4]);
        view.folder = Some("ssd".into());
        assert_eq!(ids(&view), [3, 1, 4]);
        view.folder = Some("removed".into());
        assert!(ids(&view).is_empty());
    }
}
