//! Downloads laid out like the official client's (`[layout.areas]`
//! `downloads = "client"`): the running download over its game's picture
//! with the speed graph, then "Up Next", "Scheduled" and what's done.
//! Sizes are the client's own pixels ([`Theme::px`]).

use super::{Downloads, Kind, Row, notes};
use crate::client_look::{boxed, line_of_text, plain_icon, text_link};
use crate::builtin::library::shortcuts;
use egui::{Align2, Color32, CornerRadius, CursorIcon, Margin, Rect, Sense, Ui, UiBuilder, Vec2, pos2, vec2};
use extensions::Ctx;
use i18n::t;
use model::{AppId, art};
use ui::theme::Interact;
use ui::{Theme, icons, widgets as w};

/// The top part's height, with a running download and without.
const TOP: f32 = 200.0;
const TOP_IDLE: f32 = 96.0;
/// One download, its picture and the space to the next.
const ROW: f32 = 75.0;
const ART: f32 = 161.0;
const GAP: f32 = 16.0;

impl Downloads {
    pub(super) fn client_page(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, rows: &[Row], hidden: usize) {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let active = rows.iter().find(|r| matches!(r.kind, Kind::Active(_)));
        self.client_top(ui, t, ctx, active);
        egui::ScrollArea::vertical().id_salt("dl-client").auto_shrink([false, false]).show(ui, |ui| {
            let margin = Margin { left: t.px(24.0) as i8, right: t.px(65.0) as i8, top: t.px(10.0) as i8, bottom: t.px(40.0) as i8 };
            egui::Frame::new().inner_margin(margin).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if self.client_settings {
                    let back = ui.allocate_exact_size(vec2(ui.available_width(), t.px(40.0)), Sense::hover()).0;
                    if text_link(ui, "dl-back", pos2(back.left(), back.center().y), &format!("{}  {}", icons::CARET_LEFT, t!("Back to downloads")), w::font(t.px(15.0)), vec2(4.0, 6.0), |h| w::mix(t.accent, t.text, h)).clicked() {
                        self.client_settings = false;
                    }
                    ui.spacing_mut().item_spacing = vec2(t.spacing.sm, t.spacing.xs);
                    self.settings_card(ui, t, ctx);
                    return;
                }
                self.client_sections(ui, t, ctx, rows, active.map(|r| r.id), hidden);
            });
        });
    }

    /// The running (or paused) download over its game's picture.
    fn client_top(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, active: Option<&Row>) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(if active.is_some() { TOP } else { TOP_IDLE })), Sense::hover());
        let fill = w::mix(t.chrome, t.overlay_dark(9).to_opaque(), 0.8);
        ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
        // The right block: speeds, how far it got and the button.
        let pad = t.px(25.0);
        let block = Rect::from_min_max(pos2(rect.right() - pad - t.px(558.0).min(rect.width() * 0.48), rect.top()), pos2(rect.right() - pad, rect.bottom()));
        if let Some(row) = active {
            let art = Rect::from_min_max(rect.min, pos2(rect.left() + rect.width() * 0.5, rect.bottom()));
            let r = ui.interact(rect.with_max_x(block.left()), ui.scope_id().with("dl-hero"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            if r.clicked() {
                ctx.navigate("library", Some(row.id.to_string()));
            }
            r.context_menu(|ui| self.row_menu(ui, t, ctx, row, None, 0));
            w::paint_cover_first(ui, art, &[&shortcuts::hero(row.id), &art::header(row.id)], CornerRadius::ZERO);
            let edge = art.right() - t.px(3.0);
            w::gradient(ui.painter(), art.with_min_x(art.left() + art.width() * 0.35).with_max_x(edge), fill.gamma_multiply(0.0), fill, true);
            // The picture's soft edge would show as a line.
            ui.painter().rect_filled(art.with_min_x(edge).expand2(vec2(1.0, 0.0)), CornerRadius::ZERO, fill);
            let logo = Rect::from_min_size(rect.min + vec2(t.px(72.0), t.px(38.0)), vec2(t.px(318.0), t.px(126.0)));
            self.client_graph(ui, t, Rect::from_min_max(pos2(rect.left() + t.px(230.0), rect.top() + t.px(92.0)), pos2(block.left() - t.px(26.0), rect.bottom())), fill);
            if !w::paint_contain(ui, logo, &shortcuts::logo(row.id), Align2::CENTER_CENTER) {
                line_of_text(ui, logo.left_center(), &row.name, w::font_bold(t.px(30.0)), t.on_accent, logo.width() * 1.6);
            }
        }

        // Network, peak and disk.
        let (net, disk) = Self::running(ctx).fold((0, 0), |(n, d), x| (n + x.speed, d + x.disk_speed));
        let peak = self.history.iter().map(|s| s.1).max().unwrap_or(0).max(net);
        let stats = [(t!("Network"), self.rate(net), false), (t!("Peak"), self.rate(peak), false), (t!("Disk usage"), format!("{}/s", ui::bytes(disk)), true)];
        for (i, (label, value, is_disk)) in stats.into_iter().enumerate() {
            let x = block.left() + t.px(110.0) * i as f32;
            let y = rect.top() + t.px(27.0);
            if is_disk {
                ui.painter().hline(x..=x + t.px(14.0), y, egui::Stroke::new(t.px(2.0), t.play));
            } else {
                for (n, h) in [5.0, 11.0, 8.0].into_iter().enumerate() {
                    let left = x + t.px(2.0 + 4.0 * n as f32);
                    ui.painter().rect_filled(Rect::from_min_max(pos2(left, y + t.px(5.5 - h)), pos2(left + t.px(2.0), y + t.px(5.5))), CornerRadius::ZERO, t.accent_2);
                }
            }
            // The last one has room up to the gear.
            let room = if is_disk { block.right() - t.px(36.0) - x - t.px(20.0) } else { t.px(88.0) };
            line_of_text(ui, pos2(x + t.px(20.0), y), &label.to_uppercase(), w::font_semibold(t.px(11.0)), w::mix(t.text_dim, t.text, 0.6), room);
            line_of_text(ui, pos2(x + t.px(20.0), y + t.px(15.5)), &value, w::font_bold(t.px(13.0)), t.on_accent, t.px(88.0));
        }
        let gear = Rect::from_min_size(pos2(block.right() - t.px(28.0), rect.top() + t.px(20.0)), Vec2::splat(t.px(28.0)));
        let (r, look) = boxed(ui, t, "dl-gear", gear, &t.components.button_secondary, self.client_settings);
        w::icon_centered(ui.painter(), gear.center(), icons::GEAR, t.px(17.0), look.text);
        if r.on_hover_text(t!("Download settings")).clicked() {
            self.client_settings = !self.client_settings;
        }

        let Some(row) = active else {
            line_of_text(ui, pos2(rect.left() + t.px(25.0), rect.center().y), t!("No downloads right now"), w::font(t.px(17.0)), t.text_dim, block.left() - rect.left());
            return;
        };
        let Kind::Active(d) = &row.kind else { return };
        // What it's doing, how far it is, and the bar.
        let y = rect.top() + t.px(101.5);
        let mut status = i18n::tr_dyn(d.activity()).to_string();
        if !d.paused && !d.verifying() && d.speed > 0 {
            let left = d.download_total.saturating_sub(d.downloaded);
            status = format!("{status}  ·  {}", t!("{time} left", time = ui::playtime(left / d.speed / 60 + 1)));
        }
        let color = if d.error.is_some() { t.danger } else { t.text_dim };
        line_of_text(ui, pos2(block.left(), y), &status, w::font_semibold(t.px(13.0)), color, block.width() - t.px(60.0));
        ui.painter().text(pos2(block.right(), y), Align2::RIGHT_CENTER, format!("{:.0}%", d.fraction() * 100.0), w::font_bold(t.px(13.0)), t.on_accent);
        let bar = Rect::from_min_size(pos2(block.left(), rect.top() + t.px(113.0)), vec2(block.width(), t.px(4.0)));
        let p = &t.components.progress;
        w::paint_fill(ui, t, bar, CornerRadius::ZERO, &t.look(p, Default::default()).fill);
        let done = bar.with_max_x(bar.left() + bar.width() * d.fraction());
        if d.paused {
            ui.painter().rect_filled(done, CornerRadius::ZERO, w::mix(t.text_dim, t.surface_hover, 0.4));
        } else {
            w::paint_fill(ui, t, done, CornerRadius::ZERO, &t.look(p, Interact { selected: true, ..Default::default() }).fill);
        }
        // Downloaded and on disk, under the bar.
        let y = rect.top() + t.px(133.0);
        let mut x = block.left();
        for (icon, (a, b)) in [(icons::DOWNLOAD, d.shown()), (icons::DRIVES, (d.disk_done, d.disk_total))] {
            if b == 0 {
                continue;
            }
            w::icon_centered(ui.painter(), pos2(x + t.px(7.0), y), icon, t.px(14.0), t.text_dim);
            let r = line_of_text(ui, pos2(x + t.px(20.0), y), &format!("{} / {}", ui::bytes(a.min(b)), ui::bytes(b)), w::font(t.px(12.0)), t.text_dim, block.width());
            x = r.right() + t.px(22.0);
        }
        if let Some(e) = &d.error {
            line_of_text(ui, pos2(block.left(), rect.top() + t.px(158.0)), &i18n::tr_dyn(e), w::font(t.px(12.0)), t.danger, block.width() - t.px(60.0));
        } else if !d.notes.is_empty() {
            let at = Rect::from_min_size(pos2(block.left(), rect.top() + t.px(150.0)), vec2(block.width() - t.px(60.0), t.px(18.0)));
            notes(&mut ui.new_child(UiBuilder::new().max_rect(at)), t, d);
        }
        // Pause or go on (checking files can only be stopped).
        let b = Rect::from_min_size(pos2(block.right() - t.px(36.0), rect.top() + t.px(150.0)), Vec2::splat(t.px(36.0)));
        let (icon, tip, cmd) = if d.verifying() {
            (icons::X, t!("Cancel"), client::Command::CancelVerify { app_id: row.id })
        } else if d.paused {
            (icons::PLAY, t!("Resume download"), client::Command::ResumeDownload { app_id: row.id })
        } else {
            (icons::PAUSE, t!("Pause download"), client::Command::PauseDownload { app_id: row.id })
        };
        let c = if d.paused { &t.components.button_primary } else { &t.components.button_secondary };
        let (r, look) = boxed(ui, t, "dl-main", b, c, false);
        w::paint_icon(ui.painter(), b.center(), icon, t.px(22.0), look.text);
        if r.on_hover_text(tip).clicked() {
            ctx.send(cmd);
        }
    }

    /// The network speed as bars from the right, fading out to the left, and
    /// the disk's as a line.
    fn client_graph(&self, ui: &Ui, t: &Theme, r: Rect, fill: Color32) {
        let pitch = t.px(7.0);
        let n = (r.width() / pitch).floor() as usize;
        let samples: Vec<_> = self.history.iter().rev().take(n).collect();
        let peak = samples.iter().map(|s| s.1.max(s.2)).max().unwrap_or(0).max(1) as f32;
        let p = ui.painter_at(r);
        let mut line = Vec::with_capacity(samples.len());
        for (i, s) in samples.iter().enumerate() {
            let x = r.right() - pitch * (i + 1) as f32;
            let k = ((x - r.left()) / (r.width() * 0.45)).clamp(0.0, 1.0);
            let height = (s.1 as f32 / peak * r.height()).max(if s.1 > 0 { t.px(2.0) } else { 0.0 });
            // See-through over the picture, the plain color past it.
            let color = w::mix(t.accent_2, fill, 0.35).gamma_multiply(0.25 + 0.75 * k);
            p.rect_filled(Rect::from_min_max(pos2(x, r.bottom() - height), pos2(x + t.px(4.0), r.bottom())), CornerRadius::ZERO, color);
            line.push(pos2(x + t.px(2.0), r.bottom() - s.2 as f32 / peak * r.height() * 0.98));
        }
        p.add(egui::Shape::line(line, egui::Stroke::new(t.px(2.0), t.play)));
    }

    /// "Up Next (0)" with a line to the right end; returns where it is.
    fn client_heading(ui: &mut Ui, t: &Theme, title: &str, n: usize, note: &str) -> Rect {
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(38.0)), Sense::hover());
        let y = row.center().y;
        let title = line_of_text(ui, pos2(row.left(), y), title, w::font_medium(t.px(19.0)), t.text, row.width());
        let n = line_of_text(ui, pos2(title.right() + t.px(8.0), y + t.px(1.0)), &format!("({n})"), w::font_medium(t.px(16.0)), t.text_dim, row.width());
        let mut end = row.right();
        if !note.is_empty() {
            let g = ui.painter().layout_no_wrap(note.to_string(), w::font(t.px(12.0)), t.text_dim);
            end -= g.size().x;
            ui.painter().galley(pos2(end, y - g.size().y / 2.0), g, t.text_dim);
            end -= t.px(10.0);
        }
        ui.painter().hline(n.right() + t.px(10.0)..=end, y, egui::Stroke::new(1.0, t.text_dim.gamma_multiply(0.35)));
        row
    }

    fn client_sections(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, rows: &[Row], active: Option<AppId>, hidden: usize) {
        let pick = |f: &dyn Fn(&Kind) -> bool| -> Vec<&Row> { rows.iter().filter(|r| Some(r.id) != active && f(&r.kind)).collect() };
        let next = pick(&|k| matches!(k, Kind::Active(_) | Kind::Queued { .. }));
        let auto = if self.flags.lock().unwrap().auto_updates { t!("Auto-updates enabled") } else { t!("Auto-updates disabled") };
        Self::client_heading(ui, t, t!("Up Next"), next.len(), auto);
        let queued = ctx.state.download_queue.clone();
        if next.is_empty() {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(94.0)), Sense::hover());
            line_of_text(ui, pos2(r.left() + t.px(14.0), r.top() + t.px(16.0)), t!("There are no downloads in the queue"), w::font(t.px(16.0)), w::mix(t.text_dim, t.text, 0.5), r.width());
        }
        for row in &next {
            self.client_row(ui, t, ctx, row, &queued);
        }

        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let at = |id: AppId| ctx.local.games.iter().find(|g| g.app_id == id).and_then(|g| g.update_at).filter(|at| *at > now);
        let updates = pick(&|k| matches!(k, Kind::Update { .. }));
        let (mut scheduled, unscheduled): (Vec<&Row>, Vec<&Row>) = updates.into_iter().partition(|r| at(r.id).is_some());
        scheduled.sort_by_key(|r| at(r.id));
        let done = pick(&|k| matches!(k, Kind::Done(_)));
        for (title, list) in [(t!("Scheduled"), scheduled), (t!("Unscheduled"), unscheduled), (t!("Completed"), done)] {
            if list.is_empty() {
                continue;
            }
            ui.add_space(t.px(12.0));
            let clear = title == t!("Completed");
            let head = Self::client_heading(ui, t, title, list.len(), if clear { t!("Clear all") } else { "" });
            if clear {
                let hit = Rect::from_min_max(pos2(head.right() - t.px(80.0), head.top()), head.max);
                if ui.interact(hit, ui.scope_id().with("dl-clear"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    self.cleared.extend(list.iter().map(|r| r.id));
                }
            }
            for row in list {
                self.client_row(ui, t, ctx, row, &queued);
            }
        }
        if hidden > 0 {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(34.0)), Sense::hover());
            let label = format!("{}  ·  {}", t!("Hidden entries: {n}", n = hidden), t!("Restore dismissed entries"));
            if text_link(ui, "dl-restore", pos2(r.left() + t.px(14.0), r.center().y), &label, w::font(t.px(13.0)), vec2(4.0, 4.0), |h| w::mix(t.text_dim, t.text, h)).clicked() {
                self.settings.dismissed_updates.clear();
            }
        }

        // Not in the client, but the way to see what changed lately.
        let mut recent: Vec<&model::InstalledGame> = ctx.local.games.iter().filter(|g| g.last_updated.is_some()).collect();
        recent.sort_by_key(|g| std::cmp::Reverse(g.last_updated));
        recent.truncate(12);
        if recent.is_empty() {
            return;
        }
        let recent: Vec<_> = recent.iter().map(|g| (g.app_id, g.name.clone(), g.last_update_bytes, g.last_updated.unwrap_or(0))).collect();
        ui.add_space(t.px(12.0));
        Self::client_heading(ui, t, t!("Recently updated"), recent.len(), "");
        for (id, name, size, when) in recent {
            let (rect, _) = Self::client_entry(ui, t, ctx, id, &name, size, &ui::ago(when));
            let b = Rect::from_min_size(pos2(rect.right() - t.px(36.0), rect.center().y - t.px(18.0)), Vec2::splat(t.px(36.0)));
            let (r, look) = boxed(ui, t, ("dl-play", id), b, &t.components.button_secondary, false);
            w::paint_icon(ui.painter(), b.center(), icons::PLAY, t.px(22.0), look.text);
            if r.on_hover_text(t!("Play")).clicked() {
                ctx.navigate("library", Some(format!("play:{id}")));
            }
        }
    }

    /// The parts every entry has: picture, name, size, patch notes, and
    /// `right` before the button's place. Returns its box and response.
    fn client_entry(ui: &mut Ui, t: &Theme, ctx: &mut Ctx, id: AppId, name: &str, size: Option<u64>, right: &str) -> (Rect, egui::Response) {
        let c = &t.components.download_row;
        let (full, resp) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(ROW + GAP)), Sense::click());
        let rect = Rect::from_min_size(full.min + vec2(0.0, t.px(GAP / 2.0 + 5.0)), vec2(full.width(), t.px(ROW)));
        w::paint_box(ui, t, rect.expand2(vec2(t.px(4.0), t.px(4.0))), c, &t.look(c, w::interact(ui, &resp, false)), 0.0);
        let art_box = Rect::from_min_size(rect.min + vec2(t.px(2.0), 0.0), vec2(t.px(ART), t.px(ROW)));
        w::image_or_title(ui, t, art_box, &art::header(id), name, CornerRadius::ZERO);
        let x = rect.left() + t.px(187.0);
        line_of_text(ui, pos2(x, rect.top() + t.px(27.0)), name, w::font_medium(t.px(16.5)), t.text, rect.width() * 0.5);
        let y = rect.top() + t.px(49.0);
        let mut end = x;
        if let Some(size) = size.filter(|s| *s > 0) {
            end = line_of_text(ui, pos2(x, y), &ui::bytes(size), w::font_semibold(t.px(11.0)), t.text_dim, t.px(120.0)).right() + t.px(12.0);
        }
        let label = format!("{}  {}", icons::NOTE, t!("Patch notes").to_uppercase());
        if text_link(ui, &format!("dl-notes-{id}"), pos2(end, y), &label, w::font_semibold(t.px(12.0)), vec2(2.0, 4.0), |h| w::mix(t.accent, t.on_accent, h * 0.6)).clicked() {
            ctx.navigate("library", Some(format!("news:{id}")));
        }
        ui.painter().text(pos2(rect.right() - t.px(61.0), rect.center().y), Align2::RIGHT_CENTER, right.to_uppercase(), w::font_semibold(t.px(12.0)), t.text_dim);
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        if resp.clicked() {
            ctx.navigate("library", Some(id.to_string()));
        }
        (rect, resp)
    }

    fn client_row(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, row: &Row, queued: &[AppId]) {
        let id = row.id;
        let game = ctx.local.games.iter().find(|g| g.app_id == id);
        let owned = ctx.state.apps.as_ref().and_then(|a| a.get(&id));
        let new_size = || owned.map(|o| o.depots.iter().filter(|d| d.dlc_app.is_none() && !d.shared_install && model::os_matches(&d.os, model::THIS_OS)).filter_map(|d| d.manifest("public").map(|m| m.1)).sum::<u64>());
        let (size, right) = match &row.kind {
            Kind::Active(d) => (Some(d.shown().1), format!("{} {:.0}%", i18n::tr_dyn(d.activity()), d.fraction() * 100.0)),
            Kind::Queued { set_aside } => (game.and_then(|g| g.update_bytes).or_else(new_size), set_aside.map(|f| t!("{pct}% done", pct = (f * 100.0) as u32)).unwrap_or_default()),
            Kind::Update { .. } => (game.and_then(|g| g.update_bytes), game.and_then(|g| g.update_at).map(|at| when(at, client::market::utc_offset())).unwrap_or_else(|| t!("Update required").to_string())),
            Kind::Done(d) if d.error.is_some() => (None, t!("Failed").to_string()),
            Kind::Done(d) => (Some(if d.download_total > 0 { d.download_total } else { d.disk_total }), t!("Completed").to_string()),
        };
        let place = if matches!(row.kind, Kind::Queued { .. }) { queued.iter().position(|q| *q == id) } else { None };
        let (rect, resp) = Self::client_entry(ui, t, ctx, id, &row.name, size, &right);

        // Queued games are dragged by their picture to change the order.
        if let Some(to) = place {
            if let Some(from) = resp.dnd_release_payload::<AppId>().filter(|from| **from != id) {
                ctx.send(client::Command::MoveDownload { app_id: *from, to });
            }
            if resp.dnd_hover_payload::<AppId>().is_some() {
                ui.painter().hline(rect.x_range(), rect.top() - t.px(GAP / 2.0), egui::Stroke::new(t.px(2.0), t.accent));
            }
            let art_box = Rect::from_min_size(rect.min, vec2(t.px(ART), t.px(ROW)));
            let drag = ui.interact(art_box, ui.scope_id().with(("dl-client-drag", id)), Sense::click_and_drag());
            drag.dnd_set_drag_payload(id);
            if drag.clicked() {
                ctx.navigate("library", Some(id.to_string()));
            }
            drag.on_hover_cursor(CursorIcon::Grab).on_hover_text(t!("Drag to change the order")).context_menu(|ui| self.row_menu(ui, t, ctx, row, place, queued.len()));
        }

        let b = Rect::from_min_size(pos2(rect.right() - t.px(36.0), rect.center().y - t.px(18.0)), Vec2::splat(t.px(36.0)));
        let (icon, tip) = match &row.kind {
            Kind::Active(d) if d.verifying() => (icons::X, t!("Cancel")),
            Kind::Active(d) if d.paused => (icons::PLAY, t!("Resume download")),
            Kind::Active(_) => (icons::PAUSE, t!("Pause download")),
            Kind::Queued { .. } => (icons::DOWNLOAD, t!("Download now")),
            Kind::Update { .. } => (icons::DOWNLOAD, t!("Update")),
            Kind::Done(d) if d.error.is_some() => (icons::REFRESH, t!("Retry")),
            Kind::Done(_) => (icons::PLAY, t!("Play")),
        };
        let (r, look) = boxed(ui, t, ("dl-button", id), b, &t.components.button_secondary, false);
        w::paint_icon(ui.painter(), b.center(), icon, t.px(22.0), look.text);
        if r.on_hover_text(tip).clicked() {
            match &row.kind {
                Kind::Active(d) if d.verifying() => ctx.send(client::Command::CancelVerify { app_id: id }),
                Kind::Active(d) if d.paused => ctx.send(client::Command::ResumeDownload { app_id: id }),
                Kind::Active(_) => ctx.send(client::Command::PauseDownload { app_id: id }),
                Kind::Queued { .. } => ctx.send(client::Command::DownloadNow { app_id: id }),
                Kind::Update { .. } => ctx.navigate("library", Some(format!("update:{id}"))),
                Kind::Done(d) if d.error.is_some() => ctx.navigate("library", Some(format!("install:{id}"))),
                Kind::Done(_) => ctx.navigate("library", Some(format!("play:{id}"))),
            }
        }
        // Taking it off the list shows while the pointer is on the row.
        let removable = matches!(row.kind, Kind::Active(_) | Kind::Queued { .. } | Kind::Update { .. });
        if removable && ui.rect_contains_pointer(rect) {
            let x = plain_icon(ui, &format!("dl-x-{id}"), pos2(rect.right() + t.px(18.0), rect.center().y), t.px(24.0), icons::X, t.px(14.0), |h| w::mix(t.text_dim, t.text, h));
            let (tip, cancels) = if matches!(row.kind, Kind::Update { .. }) { (t!("Dismiss from this list"), false) } else { (t!("Remove from queue"), true) };
            if x.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                if cancels {
                    ctx.send(client::Command::CancelDownload { app_id: id });
                } else {
                    self.dismiss(ctx, row);
                }
            }
        }
        resp.context_menu(|ui| self.row_menu(ui, t, ctx, row, place, queued.len()));
    }
}

/// When an update is due, in local time: "Monday 3:01 AM" within a week,
/// then "Sun, 3 Jan 2:01 AM".
fn when(at: u64, utc_offset: i64) -> String {
    let local = at.saturating_add_signed(utc_offset);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0).saturating_add_signed(utc_offset);
    // 1 January 1970 was a Thursday.
    let day = ((local / 86_400 + 4) % 7) as usize;
    let days = [t!("Sunday"), t!("Monday"), t!("Tuesday"), t!("Wednesday"), t!("Thursday"), t!("Friday"), t!("Saturday")];
    let full = ui::date_time(local);
    match full.split_once(", ") {
        Some((_, time)) if (local / 86_400).saturating_sub(now / 86_400) < 7 => format!("{} {time}", days[day]),
        _ => format!("{}, {full}", days[day]),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn updates_are_dated_by_weekday_within_a_week() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert!(!super::when(now + 86_400, 0).contains(','), "tomorrow: only the weekday and time");
        assert!(super::when(now + 20 * 86_400, 0).contains(','), "later: with the date");
        // 5 January 2026 was a Monday.
        assert!(super::when(1_767_571_200, 0).starts_with(i18n::t!("Monday")));
        // Late on a Sunday in UTC is Monday morning two hours east.
        assert!(super::when(1_767_571_200 - 3600, 7200).starts_with(i18n::t!("Monday")));
    }
}
