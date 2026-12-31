//! A profile laid out like the community site's in the official client
//! (`[layout.areas]` `profile = "client"`): the column from top to bottom
//! over the background, the header with the level beside it, boxes with
//! title bars, and the plain list of counts on the right. Sizes are the
//! client's own pixels ([`Theme::px`]).

use super::{FrameData, Go, Here, badge_icon, confirm, friend_row, level_badge, next_level_text, paint_picture, paint_profile_background, their_actions, themes};
use crate::client_look::{boxed, item, line_of_text, menu, text_link};
use crate::shell::status_color;
use egui::{Align, Color32, CornerRadius, CursorIcon, Layout, Margin, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2};
use extensions::Action;
use i18n::t;
use model::{PersonaState, Visibility, art};
use ui::theme::Interact;
use ui::{Theme, widgets as w};

/// The column's width, and its parts below the header.
const COLUMN: f32 = 976.0;
const EDGE: f32 = 12.0;
const SIDE: f32 = 288.0;

pub(super) fn frame(ui: &mut Ui, t: &Theme, d: &FrameData, here: Here, embedded: bool, main: impl FnOnce(&mut Ui)) -> Vec<Go> {
    let mut go = Vec::new();
    let colors = d.info.as_ref().and_then(|i| themes::get(&i.theme)).or_else(|| themes::get(""));
    let full = if embedded { ui.clip_rect() } else { ui.max_rect() };
    let painted = d.info.as_ref().is_some_and(|i| paint_profile_background(ui, t, full, i.background.as_deref(), i.background_video.as_deref(), i.background_full));
    if !painted {
        w::paint_background(ui, t, full, "profile");
    }
    let between = ui.spacing().item_spacing;
    let body = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let room = ui.available_width();
        let width = t.px(COLUMN).min(room);
        let edge = t.px(EDGE);
        let under = ui.painter().add(egui::Shape::Noop);
        let left = ui.max_rect().left() + ((room - width) / 2.0).round();
        let top = ui.cursor().top();
        let at = Rect::from_min_size(pos2(left + edge, top), vec2(width - edge * 2.0, 0.0));
        let mut column = ui.new_child(UiBuilder::new().max_rect(at.with_max_y(f32::INFINITY)).layout(Layout::top_down(Align::Min)));
        {
            let ui = &mut column;
            let side = t.px(SIDE).min(at.width() * 0.34);
            let main_w = at.width() - side - edge;
            if here == Here::Profile {
                header(ui, t, d, main_w + edge, side, &mut go);
            } else {
                small_header(ui, t, d, here, &mut go);
            }
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = edge;
                ui.allocate_ui_with_layout(vec2(main_w, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(main_w);
                    ui.spacing_mut().item_spacing = vec2(between.x, edge);
                    main(ui);
                });
                ui.allocate_ui_with_layout(vec2(side, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(side);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    side_column(ui, t, d, here, &mut go);
                });
            });
            ui.add_space(t.px(40.0));
        }
        // The column reaches at least to the window's bottom.
        let bottom = column.min_rect().bottom().max(ui.clip_rect().bottom());
        let panel = Rect::from_min_max(pos2(left, top), pos2(left + width, bottom));
        match &colors {
            Some(c) => ui.painter().set(under, c.panel_shape(panel, t.px(1.0))),
            None => ui.painter().set(under, egui::Shape::rect_filled(panel, CornerRadius::ZERO, t.overlay_dark(3))),
        }
        ui.allocate_rect(Rect::from_min_max(pos2(ui.max_rect().left(), top), pos2(ui.max_rect().right(), bottom)), Sense::hover());
    };
    if embedded {
        body(ui);
    } else {
        egui::ScrollArea::vertical().id_salt(("profile-client", d.id)).auto_shrink([false, false]).show(ui, body);
    }
    more_info(ui, t, d);
    go
}

fn avatar(ui: &Ui, t: &Theme, d: &FrameData, img: Rect) {
    let still = art::avatar_full(d.persona.avatar_hash.as_deref());
    let picture = d.info.as_ref().and_then(|i| i.animated_avatar.clone()).unwrap_or(still);
    if !paint_picture(ui, img, &picture, CornerRadius::ZERO) {
        w::skeleton(ui, t, img, CornerRadius::ZERO);
    }
    match d.info.as_ref().and_then(|i| i.avatar_frame.as_deref()) {
        // Steam's frames reach 11 % past the picture on every side.
        Some(f) => {
            paint_picture(ui, img.expand(img.width() * 0.11), f, CornerRadius::ZERO);
        }
        None => {
            let line = t.px(3.0);
            ui.painter().rect_stroke(img.expand(line), CornerRadius::ZERO, Stroke::new(line, status_color(t, &d.persona)), StrokeKind::Inside);
        }
    }
}

/// The name with its menu; returns where it is.
fn name(ui: &mut Ui, t: &Theme, d: &FrameData, at: egui::Pos2, width: f32, go: &mut Vec<Go>) -> Rect {
    let r = line_of_text(ui, at, &d.name, w::font(t.px(24.0)), t.on_accent, width);
    let caret = Rect::from_center_size(pos2(r.right() + t.px(12.0), at.y + t.px(5.0)), Vec2::splat(t.px(22.0)));
    let hit = ui.interact(caret, ui.scope_id().with("client-name-menu"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let c = caret.center();
    let s = t.px(4.5);
    ui.painter().add(egui::Shape::convex_polygon(vec![c + vec2(-s, -s / 2.0), c + vec2(s, -s / 2.0), c + vec2(0.0, s / 2.0)], t.on_accent, Stroke::NONE));
    let id = d.id;
    menu(t, &hit, |ui| {
        if let Some(what) = crate::builtin::steam_id_menu(ui, t, id) {
            go.push(Go::Act(Action::Toast(t!("Copied: {what}", what = what))));
        }
        if item(ui, t, t!("View on Steam")) {
            crate::links::open_http(&format!("https://steamcommunity.com/profiles/{id}"));
        }
    });
    r
}

/// Avatar, name, place and summary on the left; the level, a badge and the
/// buttons on the right.
fn header(ui: &mut Ui, t: &Theme, d: &FrameData, side_at: f32, side: f32, go: &mut Vec<Go>) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(240.0)), Sense::hover());
    let at = |x: f32, y: f32| r.min + vec2(t.px(x), t.px(y));
    avatar(ui, t, d, Rect::from_min_size(at(13.0, 37.0), Vec2::splat(t.px(164.0))));
    let width = side_at - t.px(216.0) - t.px(16.0);
    name(ui, t, d, at(216.0, 55.0), width - t.px(26.0), go);
    let mut y = 83.0;
    if let Some(i) = &d.info {
        let place: Vec<&str> = [i.real_name.as_str(), i.location.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
        if !place.is_empty() || i.country_code.is_some() {
            let mut x_off = 0.0;
            if let Some(cc) = i.country_code.as_deref() {
                let url = format!("https://community.fastly.steamstatic.com/public/images/countryflags/{cc}.gif");
                let fr = Rect::from_min_size(at(216.0, y - 5.5), vec2(t.px(16.0), t.px(11.0)));
                w::paint_cover(ui, fr, &url, CornerRadius::ZERO);
                x_off = 22.0;
            }
            if !place.is_empty() {
                line_of_text(ui, at(216.0 + x_off, y), &place.join("     "), w::font(t.px(13.0)), t.text, width - t.px(x_off));
            }
        }
        y += 28.0;
        let summary = i.summary.trim();
        let text = if summary.is_empty() { t!("No information given.").to_string() } else { summary.to_string() };
        let area = Rect::from_min_size(at(216.0, y), vec2(width, t.px(56.0)));
        let mut c = ui.new_child(UiBuilder::new().max_rect(area));
        c.set_clip_rect(area.intersect(ui.clip_rect()));
        let used = super::summary_with_emoticons(&mut c, t, &text, t.px(13.0), t.text).rect;
        y += (used.height() / t.px(1.0)).min(56.0) + 14.0;
        if text_link(ui, "profile-info", at(216.0, y), t!("View more info"), w::font_medium(t.px(13.0)), vec2(4.0, 4.0), |h| w::mix(t.text, t.on_accent, h)).clicked() {
            ui.data_mut(|m| m.insert_temp(info_id(d.id), true));
        }
    } else {
        for i in 0..2 {
            w::skeleton(ui, t, Rect::from_min_size(at(216.0, y + 28.0 + 22.0 * i as f32), vec2(width * (0.8 - 0.2 * i as f32), t.px(12.0))), CornerRadius::ZERO);
        }
    }

    // The level, then the badge they show, then what you can do.
    let x = r.left() + side_at;
    let mut below = r.top() + t.px(170.0);
    if let Some(b) = &d.badges {
        let label = line_of_text(ui, pos2(x, r.top() + t.px(55.0)), t!("Level"), w::font(t.px(24.0)), t.on_accent, side);
        let ring = Rect::from_min_size(pos2(label.right() + t.px(8.0), r.top() + t.px(41.0)), Vec2::splat(t.px(32.0)));
        let mut c = ui.new_child(UiBuilder::new().max_rect(ring));
        level_badge(&mut c, t, b.level, ring.width());
        let whole = label.union(ring);
        let hit = ui.interact(whole, ui.scope_id().with("client-level"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        if hit.on_hover_text([b.xp.clone(), next_level_text(&b.next)].join("\n").trim().to_string()).clicked() {
            go.push(Go::Nav("profile", Some(format!("{}/badges", d.id))));
        }
        if let Some(badge) = b.items.first() {
            let box_ = Rect::from_min_size(pos2(x, r.top() + t.px(87.0)), vec2(side, t.px(70.0)));
            w::paint_fill(ui, t, box_, t.corner_small(), &t.look(&t.components.profile_inset, Default::default()).fill);
            let icon = Rect::from_min_size(box_.min + vec2(t.px(8.0), t.px(8.0)), Vec2::splat(t.px(54.0)));
            badge_icon(&mut ui.new_child(UiBuilder::new().max_rect(icon)), t, badge, icon.width());
            let left = icon.right() + t.px(8.0);
            line_of_text(ui, pos2(left, box_.top() + t.px(26.0)), &badge.title, w::font_medium(t.px(13.0)), t.on_accent, box_.right() - left - t.px(8.0));
            line_of_text(ui, pos2(left, box_.top() + t.px(44.0)), &badge.detail, w::font(t.px(13.0)), t.on_accent, box_.right() - left - t.px(8.0));
        }
    } else {
        below = r.top() + t.px(87.0);
    }
    if d.mine {
        let g = ui.painter().layout_no_wrap(t!("Edit Profile").to_string(), w::font(t.px(14.0)), Color32::PLACEHOLDER);
        let b = Rect::from_min_size(pos2(x, below), vec2(g.size().x + t.px(22.0), t.px(32.0)));
        let (hit, look) = boxed(ui, t, "client-edit", b, &t.components.button_secondary, false);
        ui.painter().galley(b.center() - g.size() / 2.0, g, look.text);
        if hit.clicked() {
            go.push(Go::Nav("profile", Some("edit".into())));
        }
    } else {
        let area = Rect::from_min_size(pos2(x, below), vec2(side, t.px(60.0)));
        let mut c = ui.new_child(UiBuilder::new().max_rect(area).layout(Layout::left_to_right(Align::Min)));
        c.spacing_mut().item_spacing = vec2(t.px(4.0), t.px(4.0));
        their_actions(&mut c, t, d, go);
        let mut c = ui.new_child(UiBuilder::new().max_rect(area.translate(vec2(0.0, t.px(36.0)))));
        confirm(&mut c, t, d, go);
    }
}

/// On a profile's lists the header is one line: picture, name, which list.
fn small_header(ui: &mut Ui, t: &Theme, d: &FrameData, here: Here, go: &mut Vec<Go>) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(96.0)), Sense::hover());
    let img = Rect::from_min_size(r.min + vec2(t.px(4.0), t.px(24.0)), Vec2::splat(t.px(48.0)));
    avatar(ui, t, d, img);
    let y = img.center().y;
    let back = text_link(ui, "profile-back", pos2(img.right() + t.px(20.0), y), &d.name, w::font(t.px(24.0)), vec2(4.0, 6.0), |h| w::mix(t.on_accent, t.accent, h));
    let whole = ui.interact(img, ui.scope_id().with("client-back-picture"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    if back.clicked() || whole.on_hover_text(t!("Back to Profile")).clicked() {
        go.push(Go::Nav("profile", Some(d.id.to_string())));
    }
    let label = match here {
        Here::Profile => "",
        Here::Games => t!("Games"),
        Here::Wishlist => t!("Wishlist"),
        Here::Inventory => t!("Inventory"),
        Here::Friends => t!("Friends"),
        Here::Reviews => t!("Reviews"),
        Here::Groups => t!("Groups"),
        Here::Badges => t!("Badges"),
        Here::Screenshots => t!("Screenshots"),
        Here::Artwork => t!("Artworks"),
        Here::Videos => t!("Videos"),
        Here::Workshop => t!("Workshop Items"),
        Here::Guides => t!("Guides"),
    };
    let x = back.rect.right() + t.px(12.0);
    let r = line_of_text(ui, pos2(x, y), "»", w::font(t.px(24.0)), t.text_dim, t.px(30.0));
    line_of_text(ui, pos2(r.right() + t.px(12.0), y), label, w::font(t.px(24.0)), t.text_dim, t.px(400.0));
}

/// The status, the ban record, badges and the counts; then friends.
fn side_column(ui: &mut Ui, t: &Theme, d: &FrameData, here: Here, go: &mut Vec<Go>) {
    let under = ui.painter().add(egui::Shape::Noop);
    let top = ui.cursor().min;
    let width = ui.available_width();
    let pad = t.px(10.0);
    let id = d.id;
    egui::Frame::new().inner_margin(Margin { left: pad as i8, right: pad as i8, top: 0, bottom: pad as i8 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let row = |ui: &mut Ui, h: f32| ui.allocate_exact_size(vec2(ui.available_width(), t.px(h)), Sense::hover()).0;
        let color = status_color(t, &d.persona);
        let r = row(ui, 50.0);
        let status = if d.persona.in_game() {
            t!("Currently In-Game")
        } else if d.persona.state == PersonaState::Offline {
            t!("Currently Offline")
        } else {
            t!("Currently Online")
        };
        line_of_text(ui, r.left_center(), status, w::font(t.px(20.0)), color, r.width());
        // The game, or when they were last here.
        let more = match (d.persona.in_game(), d.persona.state) {
            (true, _) => d.persona.game_name.clone().unwrap_or_else(|| d.status.clone()),
            (false, PersonaState::Offline) if d.persona.last_logoff.is_some_and(|at| at > 0) => d.status.clone(),
            _ => String::new(),
        };
        if !more.is_empty() {
            let r = row(ui, 22.0);
            let hit = ui.interact(r, ui.scope_id().with("client-status"), Sense::click());
            line_of_text(ui, r.left_center(), &more, w::font(t.px(13.0)), if d.persona.in_game() { color } else { t.text_dim }, r.width());
            if let Some(game) = d.persona.game_app_id.filter(|_| d.persona.in_game()) {
                if hit.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    go.push(Go::Game(game));
                }
            }
        }
        if d.info.as_ref().is_some_and(|i| i.vac_banned) {
            ui.add_space(t.px(20.0));
            let r = row(ui, 22.0);
            line_of_text(ui, r.left_center(), t!("VAC ban on record"), w::font(t.px(13.0)), t.danger, r.width());
        }
        if !d.open {
            ui.add_space(t.px(20.0));
            let text = if d.visibility == Visibility::FriendsOnly { t!("This profile is visible to friends only") } else { t!("This profile is private") };
            ui.label(w::text(text, t.px(13.0), t.text_dim));
            return;
        }
        ui.add_space(t.px(28.0));
        let mut link = |ui: &mut Ui, label: &str, count: &str, page: Here, to: Go| {
            let r = ui.allocate_exact_size(vec2(ui.available_width(), t.px(39.0)), Sense::hover()).0;
            let on = here == page;
            let hit = ui.interact(r, ui.scope_id().with(("client-count", label)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            let color = if on || hit.hovered() { t.accent } else { t.on_accent };
            let name = line_of_text(ui, pos2(r.left(), r.center().y + t.px(2.0)), label, w::font_medium(t.px(14.0)), color, r.width() * 0.7);
            line_of_text(ui, pos2(name.right() + t.px(9.0), r.center().y - t.px(1.0)), count, w::font(t.px(24.0)), if on || hit.hovered() { t.accent } else { t.text_dim }, r.right() - name.right() - t.px(9.0));
            if hit.clicked() && !on {
                go.push(to);
            }
        };
        let sub = |name: &str| Go::Nav("profile", Some(format!("{id}/{name}")));
        if let Some(b) = d.badges.as_ref().filter(|b| !b.items.is_empty()) {
            link(ui, t!("Badges"), &b.items.len().to_string(), Here::Badges, sub("badges"));
            let r = row(ui, 58.0);
            let mut x = r.left();
            for badge in b.items.iter().take(4) {
                let icon = Rect::from_min_size(pos2(x, r.top() + t.px(2.0)), Vec2::splat(t.px(54.0)));
                badge_icon(&mut ui.new_child(UiBuilder::new().max_rect(icon)), t, badge, icon.width());
                x += t.px(70.0);
            }
            ui.add_space(t.px(36.0));
        }
        let games: String = d.games.parse().map(crate::builtin::store::thousands).unwrap_or_else(|_| d.games.clone());
        for (label, count, page, to) in [
            (t!("Games"), games.as_str(), Here::Games, sub("games")),
            (t!("Wishlist"), d.wishlist.as_str(), Here::Wishlist, sub("wishlist")),
            (t!("Inventory"), "", Here::Inventory, sub("inventory")),
            (t!("Screenshots"), "", Here::Screenshots, sub("screenshots")),
            (t!("Videos"), "", Here::Videos, sub("videos")),
            (t!("Workshop Items"), "", Here::Workshop, sub("workshop")),
            (t!("Reviews"), "", Here::Reviews, sub("reviews")),
            (t!("Guides"), "", Here::Guides, sub("guides")),
            (t!("Artworks"), "", Here::Artwork, sub("artwork")),
        ] {
            link(ui, label, count, page, to);
        }
        ui.add_space(t.px(28.0));
        link(ui, t!("Groups"), "", Here::Groups, sub("groups"));
        ui.add_space(t.px(28.0));
        link(ui, t!("Friends"), &d.friends_total.map(|n| n.to_string()).unwrap_or_default(), Here::Friends, sub("friends"));
        ui.add_space(t.px(6.0));
        for p in &d.friends {
            if friend_row(ui, t, p).clicked() {
                go.push(Go::Nav("profile", Some(p.steam_id.to_string())));
            }
            ui.add_space(t.px(4.0));
        }
        if !d.mine {
            return;
        }
        let r = row(ui, 34.0);
        if text_link(ui, "client-add-friend", r.left_center(), t!("Add a friend"), w::font(t.px(13.0)), vec2(4.0, 6.0), |h| w::mix(t.text, t.on_accent, h)).clicked() {
            go.push(Go::Nav("friends", None));
        }
    });
    ui.painter().set(under, egui::Shape::rect_filled(Rect::from_min_max(top, pos2(top.x + width, ui.min_rect().bottom())), t.corner_small(), t.overlay_dark(0)));
}

/// A box in the main column: its title in a bar that fades from the left
/// color to the right one, the content on dark below.
pub(super) fn section<R>(ui: &mut Ui, t: &Theme, title: &str, note: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let c = &t.components.profile_box;
    let spacing = ui.spacing().item_spacing;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let under = ui.painter().add(egui::Shape::Noop);
        let top = ui.cursor().min;
        let width = ui.available_width();
        if !title.is_empty() || !note.is_empty() {
            let (bar, _) = ui.allocate_exact_size(vec2(width, t.px(40.0)), Sense::hover());
            let fill = t.look(c, Interact { selected: true, ..Default::default() }).fill;
            w::paint_fill(ui, t, bar, CornerRadius::ZERO, &fill);
            let title_color = match fill {
                ui::theme::ResolvedFill::Color(col) if col.a() == 0 => t.text,
                ui::theme::ResolvedFill::Color(col) => ui::theme::text_on(col),
                ui::theme::ResolvedFill::Linear { a, b, .. } if a.a() == 0 && b.a() == 0 => t.text,
                _ => t.on_accent,
            };
            line_of_text(ui, bar.left_center() + vec2(t.px(10.0), 0.0), title, w::font(t.px(16.0)), title_color, width * 0.65);
            if !note.is_empty() {
                let g = ui.painter().layout_no_wrap(note.to_string(), w::font(t.px(13.0)), t.text);
                ui.painter().galley(pos2(bar.right() - t.px(10.0) - g.size().x, bar.center().y - g.size().y / 2.0), g, t.text);
            }
        }
        let r = egui::Frame::new()
            .inner_margin(Margin::same(t.px(10.0) as i8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(spacing.x, t.px(10.0));
                add(ui)
            })
            .inner;
        let rect = Rect::from_min_max(top, pos2(top.x + width, ui.min_rect().bottom()));
        ui.painter().set(under, egui::Shape::rect_filled(rect, CornerRadius::ZERO, t.overlay_dark(0)));
        r
    })
    .inner
}

fn info_id(id: model::SteamId) -> egui::Id {
    egui::Id::unique(("client-profile-info", id))
}

/// "View more info": the whole summary in a window of its own.
fn more_info(ui: &mut Ui, t: &Theme, d: &FrameData) {
    if !ui.data(|m| m.get_temp::<bool>(info_id(d.id))).unwrap_or(false) {
        return;
    }
    let frame = w::component_frame(t, &t.components.settings_group).inner_margin(Margin::same(t.px(24.0) as i8));
    let shown = egui::Modal::new(egui::Id::unique("profile-info")).frame(frame).show(ui.ctx(), |ui| {
        ui.set_width(t.px(560.0).min(ui.ctx().content_rect().width() - 80.0));
        ui.spacing_mut().item_spacing.y = t.px(10.0);
        ui.label(w::text_semibold(&d.name, t.px(20.0), t.on_accent));
        if let Some(i) = &d.info {
            for line in [i.real_name.as_str(), i.location.as_str()].into_iter().filter(|s| !s.is_empty()) {
                ui.label(w::text(line, t.px(13.0), t.text_dim));
            }
            egui::ScrollArea::vertical().max_height(t.px(360.0)).show(ui, |ui| {
                w::markup_label(ui, i.summary.trim(), t.px(14.0), t.text);
            });
            if let Some(since) = i.member_since {
                ui.label(w::text(t!("Member since {date}", date = ui::date(since)), t.px(13.0), t.text_dim)).on_hover_text(ui::ago(since));
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| w::button(ui, t, None, t!("Close"), w::Kind::Secondary, w::Size::Md).clicked()).inner
    });
    if shown.inner || shown.should_close() {
        ui.data_mut(|m| m.remove::<bool>(info_id(d.id)));
    }
}
