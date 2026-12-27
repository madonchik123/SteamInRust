//! Building blocks for the areas laid out like the official client
//! (`[layout.areas]` set to `client`). They are placed at exact spots in the
//! client's own pixels ([`Theme::px`]) and take every color from the theme's
//! components, so any theme can use that arrangement.

use egui::{Color32, CursorIcon, FontId, Rect, Response, Sense, Stroke, Ui, pos2, vec2};
use ui::theme::{Component, Look};
use ui::{Theme, widgets as w};

/// A box in component style `c` at `rect`; returns it and its look, for the
/// text or icon on it.
pub fn boxed(ui: &mut Ui, t: &Theme, id: impl egui::AsIdSalt, rect: Rect, c: &Component, selected: bool) -> (Response, Look) {
    let r = ui.interact(rect, ui.scope_id().with(("client-box", id)), Sense::click());
    let open = selected || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&r));
    let look = t.look(c, w::interact(ui, &r, open));
    w::paint_box(ui, t, rect, c, &look, 0.0);
    (r.on_hover_cursor(CursorIcon::PointingHand), look)
}

/// One line of text with its left center at `at`, cut with "…" at `width`.
/// Returns where it is.
pub fn line_of_text(ui: &Ui, at: egui::Pos2, s: &str, font: FontId, color: Color32, width: f32) -> Rect {
    let mut job = egui::text::LayoutJob::simple_singleline(s.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
    let g = ui.painter().layout_job(job);
    let r = Rect::from_min_size(pos2(at.x, at.y - g.size().y / 2.0), g.size());
    ui.painter().galley(r.min, g, color);
    r
}

/// `font`, smaller (down to `least` of it) if `s` is wider than `width`:
/// for labels in narrow columns, which some languages need more room for.
pub fn fitted(ui: &Ui, s: &str, font: FontId, width: f32, least: f32) -> FontId {
    let wide = ui.painter().layout_no_wrap(s.to_string(), font.clone(), Color32::PLACEHOLDER).size().x;
    FontId::new(font.size * (width / wide.max(1.0)).clamp(least, 1.0), font.family)
}

/// Text in spaced capitals, as the client labels its controls ("SORT BY").
pub fn spaced(ui: &Ui, at: egui::Pos2, s: &str, font: FontId, color: Color32, gap: f32) -> Rect {
    let mut job = egui::text::LayoutJob::default();
    job.append(&s.to_uppercase(), 0.0, egui::TextFormat { font_id: font, extra_letter_spacing: gap, color, ..Default::default() });
    let g = ui.painter().layout_job(job);
    let r = Rect::from_min_size(pos2(at.x, at.y - g.size().y / 2.0), g.size());
    ui.painter().galley(r.min, g, color);
    r
}

/// A dropdown's box with its label on the left and a caret at the right end.
pub fn dropdown(ui: &mut Ui, t: &Theme, id: impl egui::AsIdSalt, rect: Rect, label: &str, px: f32) -> Response {
    let c = &t.components.sort;
    let (r, look) = boxed(ui, t, id, rect, c, false);
    line_of_text(ui, pos2(rect.left() + t.px(7.0), rect.center().y), label, font(t, c, px), look.text, rect.width() - t.px(28.0));
    w::icon_centered(ui.painter(), pos2(rect.right() - t.px(12.0), rect.center().y), ui::icons::CARET_DOWN, t.px(11.0), look.text);
    r
}

/// Text in one of the theme's component styles, at a client pixel size.
pub fn font(t: &Theme, c: &Component, px: f32) -> egui::FontId {
    egui::FontId::new(t.px(px), t.font_of(c).family)
}

/// A piece of text that can be clicked, painted at `at` (its left center).
/// `color` gets the hover amount.
pub fn text_link(ui: &mut Ui, id: &str, at: egui::Pos2, label: &str, font: egui::FontId, pad: egui::Vec2, color: impl Fn(f32) -> egui::Color32) -> Response {
    let g = ui.painter().layout_no_wrap(label.to_string(), font, egui::Color32::PLACEHOLDER);
    let rect = Rect::from_min_size(at - vec2(0.0, g.size().y / 2.0), g.size());
    let r = ui.interact(rect.expand2(pad), ui.scope_id().with(("client-link", id)), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(r.id.with("hover"), r.hovered() || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&r)), 0.1);
    ui.painter().galley(rect.min, g, color(hover));
    let mut r = r.on_hover_cursor(CursorIcon::PointingHand);
    r.rect = rect;
    r
}

/// A plain icon in the header or the bottom bar, no block behind it.
pub fn plain_icon(ui: &mut Ui, id: &str, center: egui::Pos2, hit: f32, icon: &str, size: f32, color: impl Fn(f32) -> egui::Color32) -> Response {
    let r = ui.interact(Rect::from_center_size(center, vec2(hit, hit)), ui.scope_id().with(("client-icon", id)), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(r.id.with("hover"), r.hovered(), 0.1);
    w::icon_centered(ui.painter(), center, icon, size, color(hover));
    r
}

/// A row in one of the menus: only its name, as in the client.
pub fn item(ui: &mut Ui, t: &Theme, label: &str) -> bool {
    let c = &t.components.menu_item;
    let g = ui.painter().layout_no_wrap(label.to_string(), font(t, c, 13.0), egui::Color32::PLACEHOLDER);
    let width = (g.size().x + t.px(36.0)).max(ui.available_width());
    let (rect, r) = ui.allocate_exact_size(vec2(width, t.px(28.0)), Sense::click());
    let look = t.look(c, w::interact(ui, &r, false));
    w::paint_box(ui, t, rect, c, &look, 0.0);
    ui.painter().galley(pos2(rect.left() + t.px(16.0), rect.center().y - g.size().y / 2.0), g, look.text);
    let clicked = r.on_hover_cursor(CursorIcon::PointingHand).clicked();
    if clicked {
        egui::Popup::close_all(ui.ctx());
    }
    clicked
}

pub fn line(ui: &mut Ui, t: &Theme) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(9.0)), Sense::hover());
    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, t.text_dim.gamma_multiply(0.4)));
}

pub fn menu(t: &Theme, r: &Response, add: impl FnOnce(&mut Ui)) {
    egui::Popup::menu(r).gap(t.px(4.0)).width(t.px(230.0)).show(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        add(ui)
    });
}

/// A dialog: the client's dark flat box, or `egui::Modal`'s own.
pub fn modal(t: &Theme, id: egui::Id) -> egui::Modal {
    let m = egui::Modal::new(id);
    if w::client_menus(t) { m.frame(dialog_frame(t)) } else { m }
}

/// The box of a client dialog, also for those that are windows.
pub fn dialog_frame(t: &Theme) -> egui::Frame {
    w::component_frame(t, &t.components.dialog)
}

/// A dialog's heading: the client's size, or `app` as it is.
pub fn title(ui: &mut Ui, t: &Theme, app: egui::RichText) {
    if !w::client_menus(t) {
        ui.add(egui::Label::new(app));
        return;
    }
    let color = t.look(&t.components.dialog, Default::default()).text;
    ui.add(egui::Label::new(egui::RichText::new(app.text()).font(egui::FontId::new(t.px(22.0), ui::theme::bold())).color(color)).wrap());
    ui.add_space(t.px(10.0));
}

/// The row of buttons under a dialog, the main one first; the client puts it
/// at the bottom right.
pub fn button_row(ui: &mut Ui, t: &Theme, add: impl FnOnce(&mut Ui)) {
    if !w::client_menus(t) {
        ui.horizontal(add);
        return;
    }
    ui.add_space(t.px(8.0));
    let id = ui.scope_id().with("dialog-buttons");
    // How wide the buttons were last frame says where they start.
    let was: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = t.px(10.0);
        ui.add_space((ui.available_width() - was).max(0.0));
        let start = ui.cursor().left();
        add(ui);
        let now = ui.min_rect().right() - start;
        if (now - was).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(id, now));
            ui.ctx().request_repaint();
        }
    });
}

/// A button of a dialog: `w::button`, or the client's, which has no icon and
/// is blue for the action and grey for the way out.
pub fn action(ui: &mut Ui, t: &Theme, icon: Option<&str>, label: &str, kind: w::Kind, size: w::Size) -> Response {
    if !w::client_menus(t) {
        return w::button(ui, t, icon, label, kind, size);
    }
    let kind = match kind {
        w::Kind::Ghost | w::Kind::Tertiary | w::Kind::Secondary => w::Kind::Secondary,
        _ => w::Kind::Primary,
    };
    let fs = t.px(14.0);
    let family = t.font_of(w::button_style(t, kind)).family;
    let text = ui.painter().layout_no_wrap(label.to_string(), egui::FontId::new(fs, family), Color32::PLACEHOLDER).size().x;
    let pad = ((t.px(120.0) - text) / 2.0).max(t.px(20.0));
    w::button_sized(ui, t, None, label, kind, t.px(32.0), fs, pad)
}
