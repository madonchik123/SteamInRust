//! Settings laid out like the official client's (`[layout.areas]`
//! `settings = "client"`): the sections on the left from top to bottom, the
//! open one beside them, one box per setting with its control at the right.
//! Sizes are the client's own pixels ([`Theme::px`]).

use super::Section;
use crate::client_look::{boxed, fitted, line_of_text, plain_icon};
use crate::shell::{status_color, status_text};
use client::Command;
use egui::{Align, Color32, CornerRadius, CursorIcon, Layout, Margin, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2};
use extensions::Ctx;
use i18n::t;
use ui::theme::{ColorRef, Fill, Interact};
use ui::{Theme, icons, widgets as w};

const NAV: f32 = 194.0;
/// The settings never get wider than this, however wide the window is.
const COLUMN: f32 = 900.0;

/// The sections in the client's order, then the ones only this app has.
pub(super) const SECTIONS: [Option<(Section, &str, &str)>; 24] = [
    Some((Section::Account, "Account", icons::ID_CARD)),
    Some((Section::Friends, "Friends & Chat", icons::USERS)),
    Some((Section::Family, "Family", icons::USERS_THREE)),
    Some((Section::Security, "Security", icons::SHIELD)),
    None,
    Some((Section::Notifications, "Notifications", icons::WARNING_CIRCLE)),
    Some((Section::Interface, "Interface", icons::MONITOR)),
    Some((Section::Appearance, "Appearance", icons::PALETTE)),
    Some((Section::Store, "Store", icons::CART)),
    Some((Section::Library, "Library", icons::GRID)),
    Some((Section::Downloads, "Downloads", icons::DOWNLOAD)),
    Some((Section::Folders, "Storage", icons::DRIVE)),
    Some((Section::Cloud, "Cloud", icons::CLOUD_CHECK)),
    Some((Section::Overlay, "In game", icons::PLAY_CIRCLE)),
    Some((Section::Accessibility, "Accessibility", icons::PERSON)),
    None,
    Some((Section::Controller, "Controller", icons::CONTROLLER)),
    Some((Section::Compatibility, "Compatibility", icons::WRENCH)),
    Some((Section::Language, "Language", icons::GLOBE)),
    Some((Section::Privacy, "Privacy", icons::EYE_SLASH)),
    Some((Section::Wallet, "Wallet & Purchases", icons::CREDIT_CARD)),
    None,
    Some((Section::Plugins, "Plugins", icons::PUZZLE)),
    Some((Section::About, "About", icons::INFO)),
];

pub(super) fn layout(ui: &mut Ui, t: &Theme, title: &str, right: impl FnOnce(&mut Ui), nav: impl FnOnce(&mut Ui), body: impl FnOnce(&mut Ui)) {
    let full = ui.max_rect();
    w::paint_background(ui, t, full, "page");
    let left = full.with_max_x(full.left() + t.px(NAV));
    let c = &t.components.settings_nav;
    w::paint_fill(ui, t, left, CornerRadius::ZERO, &t.look(c, Default::default()).fill);
    let mut side = ui.new_child(UiBuilder::new().max_rect(left).id_salt("settings-client-nav"));
    side.set_clip_rect(left.intersect(ui.clip_rect()));
    egui::ScrollArea::vertical().id_salt(("settings-client-nav", title)).auto_shrink([false, false]).show(&mut side, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(71.0)), Sense::hover());
        // Smaller where the words are too long for the column.
        let (title, room) = (title.to_uppercase(), r.width() - t.px(28.0));
        let font = fitted(ui, &title, w::font_bold(t.px(16.0)), room, 0.7);
        line_of_text(ui, pos2(r.left() + t.px(20.0), r.top() + t.px(39.0)), &title, font, t.accent, room);
        nav(ui);
        ui.add_space(t.px(16.0));
    });

    let rest = full.with_min_x(left.right());
    let mut page = ui.new_child(UiBuilder::new().max_rect(rest).id_salt("settings-client-body"));
    page.set_clip_rect(rest.intersect(ui.clip_rect()));
    egui::ScrollArea::vertical().id_salt(("settings-client-body", title)).auto_shrink([false, false]).show(&mut page, |ui| {
        let side = t.px(24.0);
        egui::Frame::new().inner_margin(Margin { left: side as i8, right: side as i8, top: t.px(16.0) as i8, bottom: t.px(40.0) as i8 }).show(ui, |ui| {
            ui.set_width(ui.available_width().min(t.px(COLUMN)));
            // Buttons that belong to the whole page, on the title's line.
            let line = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), t.px(42.0)));
            right(&mut ui.new_child(UiBuilder::new().max_rect(line).layout(Layout::right_to_left(Align::Center))));
            ui.spacing_mut().item_spacing.y = t.px(6.0);
            // Sliders: a round knob on a line that is highlighted up to it.
            // Keep `selection.bg_fill` translucent so text selection inside Settings stays readable.
            let v = ui.visuals_mut();
            v.slider_trailing_fill = true;
            v.handle_shape = egui::style::HandleShape::Circle;
            v.widgets.inactive.bg_fill = t.surface_hover;
            body(ui);
        });
    });
}

fn title_id() -> egui::Id {
    egui::Id::unique("settings-client-title")
}

/// The open section's name above its settings. A group of the same name
/// under it doesn't repeat it.
pub(crate) fn page_title(ui: &mut Ui, t: &Theme, title: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(42.0)), Sense::hover());
    line_of_text(ui, r.left_center(), title, w::font_bold(t.px(21.0)), t.on_accent, r.width() * 0.75);
    ui.data_mut(|d| d.insert_temp(title_id(), title.to_string()));
    ui.add_space(t.px(10.0));
}

/// The magnifier beside the title; it opens a search box over the sections.
pub(super) fn search(ui: &mut Ui, t: &Theme, value: &mut String) {
    let id = ui.scope_id().with("settings-client-search");
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let at = pos2(ui.max_rect().right() - t.px(22.0), ui.cursor().top() - t.px(32.0));
    let icon = plain_icon(ui, "settings-search", at, t.px(28.0), icons::SEARCH, t.px(16.0), |h| w::mix(t.text_dim, t.on_accent, h));
    let focus = id.with("focus");
    if icon.on_hover_text(t!("Search settings…")).clicked() {
        open = !open;
        value.clear();
        ui.data_mut(|d| {
            d.insert_temp(id, open);
            d.insert_temp(focus, open);
        });
        ui.request_repaint();
    } else if open && ui.data_mut(|d| d.remove_temp::<bool>(focus)).unwrap_or(false) {
        // Only now: the click that opened it would take the focus away again.
        ui.data_mut(|d| d.insert_temp(focus.with("now"), true));
        ui.request_repaint();
    }
    if open || !value.is_empty() {
        egui::Frame::new().inner_margin(Margin { left: t.px(12.0) as i8, right: t.px(12.0) as i8, top: 0, bottom: t.px(10.0) as i8 }).show(ui, |ui| {
            let width = ui.available_width();
            let field = w::search(ui, t, value, t!("Search settings…"), width);
            if ui.data_mut(|d| d.remove_temp::<bool>(focus.with("now"))).unwrap_or(false) {
                field.request_focus();
            }
        });
    }
}

pub(crate) fn nav_item(ui: &mut Ui, t: &Theme, icon: Option<&str>, label: &str, selected: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(40.0)), Sense::click());
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let look = t.look(&t.components.settings_nav_item, w::interact(ui, &resp, selected));
    w::paint_fill(ui, t, r, CornerRadius::ZERO, &look.fill);
    let mut x = r.left() + t.px(20.0);
    if let Some(icon) = icon {
        w::icon_centered(ui.painter(), pos2(r.left() + t.px(30.0), r.center().y), icon, t.px(20.0), look.icon);
        x = r.left() + t.px(52.0);
    }
    let room = r.right() - x - t.px(6.0);
    line_of_text(ui, pos2(x, r.center().y), label, fitted(ui, label, w::font(t.px(14.5)), room, 0.85), look.text, room);
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

pub(crate) fn nav_divider(ui: &mut Ui, t: &Theme) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(r.left() + t.px(8.0)..=r.right() - t.px(26.0), r.center().y, Stroke::new(1.0, t.surface_hover));
}

/// Settings that belong together: their name, then each in its own box.
pub(super) fn group<R>(ui: &mut Ui, t: &Theme, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let page = ui.data(|d| d.get_temp::<String>(title_id())).unwrap_or_default();
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = t.px(6.0);
        if !title.is_empty() && title != page {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(40.0)), Sense::hover());
            line_of_text(ui, pos2(r.left(), r.bottom() - t.px(14.0)), title, w::font_medium(t.px(15.0)), t.on_accent, r.width());
        }
        let r = add(ui);
        ui.add_space(t.px(10.0));
        r
    })
    .inner
}

/// The buttons in settings, darker than the ones on pages.
pub(super) fn button(ui: &mut Ui, t: &Theme, label: &str) -> bool {
    let mut c = t.components.button_secondary.clone();
    c.normal.fill = Some(Fill::Color(ColorRef(ui::theme::to_hex(w::mix(t.surface, t.surface_hover, 0.45)))));
    let g = ui.painter().layout_no_wrap(label.to_string(), w::font(t.px(14.0)), Color32::PLACEHOLDER);
    let (r, _) = ui.allocate_exact_size(vec2(g.size().x + t.px(28.0), t.px(34.0)), Sense::hover());
    let (hit, look) = boxed(ui, t, ("settings-button", label, ui.next_auto_id()), r, &c, false);
    ui.painter().galley(r.center() - g.size() / 2.0, g, look.text);
    hit.clicked()
}

/// One setting in its box: the name with its value right after it and what
/// it does under both; the controls at the right end.
pub(super) fn row(ui: &mut Ui, t: &Theme, label: &str, about: &str, value: Option<(&str, Color32)>, controls: impl FnOnce(&mut Ui)) {
    let pad = t.px(12.0);
    let width = ui.available_width();
    // The controls are measured as they're drawn, for the next frame.
    let id = ui.scope_id().with(("settings-client-row", label, about));
    let known = ui.data(|d| d.get_temp::<Vec2>(id));
    let size = known.unwrap_or_default();
    let gap = if size.x > 0.0 { t.px(16.0) } else { 0.0 };
    let room = (width - pad * 2.0 - size.x - gap).max(t.px(80.0));

    let p = ui.painter();
    let name = p.layout(label.to_string(), w::font(t.px(15.0)), t.text, room);
    let between = if label.is_empty() { 0.0 } else { t.px(10.0) };
    let value = value.filter(|(s, _)| !s.is_empty()).map(|(s, color)| {
        // Beside the name if it fits there, else on lines of its own.
        let one = p.layout_no_wrap(s.to_string(), w::font(t.px(14.0)), color);
        let beside = name.size().x + between + one.size().x <= room;
        (if beside { one } else { p.layout(s.to_string(), w::font(t.px(14.0)), color, room) }, beside)
    });
    let about = (!about.is_empty()).then(|| p.layout(about.to_string(), w::font(t.px(13.0)), t.text_dim, room));
    let first = name.size().y;
    let mut text_h = first;
    if let Some((g, false)) = &value {
        text_h += t.px(3.0) + g.size().y;
    }
    if let Some(g) = &about {
        text_h += t.px(4.0) + g.size().y;
    }
    let h = t.px(62.0).max(text_h + t.px(24.0)).max(size.y + t.px(20.0));
    let (r, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());

    let c = &t.components.settings_group;
    let hover = ui.ctx().animate_bool_with_time(id.with("hover"), ui.rect_contains_pointer(r), 0.1);
    w::paint_fill(ui, t, r, t.corner_small(), &t.look(c, Interact { hover, ..Default::default() }).fill);
    let mut at = pos2(r.left() + pad, r.center().y - text_h / 2.0);
    let name_w = name.size().x;
    ui.painter().galley(at, name, t.text);
    at.y += first;
    if let Some((g, beside)) = value {
        if beside {
            ui.painter().galley(pos2(at.x + name_w + between, at.y - first / 2.0 - g.size().y / 2.0 + t.px(0.5)), g, t.text_dim);
        } else {
            let h = g.size().y;
            ui.painter().galley(pos2(at.x, at.y + t.px(3.0)), g, t.text_dim);
            at.y += t.px(3.0) + h;
        }
    }
    if let Some(g) = about {
        ui.painter().galley(pos2(at.x, at.y + t.px(4.0)), g, t.text_dim);
    }

    // As much room to the side as they could want, from where they start;
    // no higher than they are, or they'd take all of it.
    let area = Rect::from_min_size(pos2(r.right() - pad - size.x, r.center().y - size.y / 2.0), vec2((width * 0.5).min(t.px(440.0)), size.y));
    let mut child = ui.new_child(UiBuilder::new().max_rect(area).id_salt(("settings-client-controls", label)).layout(Layout::left_to_right(Align::Center)));
    child.spacing_mut().item_spacing.x = t.px(8.0);
    if known.is_none() {
        child.set_invisible();
    }
    let start = child.cursor().left();
    let used = child.scope(controls).response.rect;
    let now = if used.width() > 1.0 { vec2(used.right() - start, used.height()) } else { Vec2::ZERO };
    if known.is_none_or(|k| (k - now).abs().max_elem() > 0.5) {
        ui.data_mut(|d| d.insert_temp(id, now));
        ui.ctx().request_repaint();
    }
}

/// What was pressed on the account page.
pub(super) enum Pick {
    Privacy,
    Details,
}

/// The account's first page: who you are, three tiles, then the rows.
pub(super) fn account(ui: &mut Ui, t: &Theme, ctx: &mut Ctx, reveal: &mut bool) -> Option<Pick> {
    let mut pick = None;
    let me = ctx.state.persona(ctx.state.steam_id);
    let name = if ctx.state.persona_name.is_empty() { me.name.clone() } else { ctx.state.persona_name.clone() };
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(90.0)), Sense::hover());
    let r = Rect::from_min_max(pos2(r.left(), r.top() + t.px(2.0)), r.max);
    // The picture, with the frame around it if there is one.
    let img = Rect::from_min_size(r.min + vec2(t.px(23.0), t.px(9.0)), Vec2::splat(t.px(54.0)));
    let color = status_color(t, &me);
    let url = model::art::avatar_full(me.avatar_hash.as_deref());
    if !w::paint_cover(ui, img, &url, CornerRadius::ZERO) {
        w::skeleton(ui, t, img, CornerRadius::ZERO);
    }
    match ctx.state.profiles.get(&ctx.state.steam_id).and_then(|p| p.avatar_frame.as_deref()) {
        Some(f) => {
            w::paint_cover(ui, img.expand(img.width() * 0.11), f, CornerRadius::ZERO);
        }
        None => {
            let line = t.px(2.0);
            ui.painter().rect_stroke(img.expand(line), CornerRadius::ZERO, Stroke::new(line, color), StrokeKind::Inside);
        }
    }
    let x = img.right() + t.px(13.0);
    line_of_text(ui, pos2(x, img.center().y - t.px(7.0)), &name, w::font(t.px(15.0)), color, r.width() * 0.5);
    line_of_text(ui, pos2(x, img.center().y + t.px(9.0)), &status_text(ctx.state, &me), w::font(t.px(13.0)), w::mix(color, t.bg, 0.35), r.width() * 0.5);
    let at = Rect::from_min_max(pos2(r.left(), img.top() - t.px(4.0)), pos2(r.right() - t.px(12.0), img.top() + t.px(30.0)));
    let mut c = ui.new_child(UiBuilder::new().max_rect(at).layout(Layout::right_to_left(Align::Center)));
    if button(&mut c, t, t!("View Profile")) {
        ctx.navigate("profile", None);
    }

    let gap = t.px(9.0);
    let inset = t.px(9.0);
    super::search::reveal(ui, t!("Account details"));
    let (tiles, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(115.0)), Sense::hover());
    let width = (tiles.width() - inset - gap * 2.0) / 3.0;
    for (n, (icon, label, about)) in [
        (icons::CREDIT_CARD, t!("Add Funds"), ""),
        (icons::EYE_SLASH, t!("Privacy Settings"), t!("Profile, games, inventory and more")),
        (icons::PENCIL, t!("Account Details"), t!("Contact, Steam Guard, password, devices")),
    ]
    .into_iter()
    .enumerate()
    {
        let b = Rect::from_min_size(pos2(tiles.left() + inset + (width + gap) * n as f32, tiles.top()), vec2(width, tiles.height()));
        let (hit, look) = boxed(ui, t, ("settings-tile", n), b, &t.components.settings_group, false);
        w::icon_centered(ui.painter(), pos2(b.center().x, b.top() + t.px(36.0)), icon, t.px(40.0), t.on_accent);
        let centered = |y: f32, s: &str, size: f32, color: Color32| {
            let mut job = egui::text::LayoutJob::simple_singleline(s.to_string(), w::font(t.px(size)), color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(b.width() - t.px(16.0));
            let g = ui.painter().layout_job(job);
            ui.painter().galley(pos2(b.center().x - g.size().x / 2.0, b.top() + t.px(y) - g.size().y / 2.0), g, color);
        };
        centered(79.0, label, 15.0, t.on_accent);
        centered(99.0, about, 13.0, look.text);
        if hit.clicked() {
            match n {
                0 => super::web("https://store.steampowered.com/steamaccount/addfunds"),
                1 => pick = Some(Pick::Privacy),
                _ => pick = Some(Pick::Details),
            }
        }
    }
    ui.add_space(t.px(6.0));

    let code = (ctx.state.steam_id & 0xFFFF_FFFF).to_string();
    let (mut copy, mut add) = (false, false);
    row(ui, t, t!("Friend Code"), "", Some((&code, t.text_dim)), |ui| {
        copy = button(ui, t, t!("Copy"));
        add = button(ui, t, t!("Add Friends"));
    });
    if copy {
        ui.ctx().copy_text(code);
        ctx.toast(t!("Friend code copied"));
    }
    if add {
        ctx.navigate("friends", None);
    }
    let email = match &ctx.state.email {
        Some((e, true)) => super::masked_email(e),
        Some((e, false)) => format!("{}  ·  {}", super::masked_email(e), t!("not verified")),
        None => "—".to_string(),
    };
    row(ui, t, t!("Email Address"), "", Some((&email, t.text_dim)), |ui| {
        if button(ui, t, t!("Email Preferences")) {
            super::web("https://store.steampowered.com/account/emailoptout");
        }
        if button(ui, t, t!("Change Email Address")) {
            super::web("https://help.steampowered.com/wizard/HelpChangeEmail");
        }
    });
    let phone = match &ctx.state.account_security {
        Some(Ok(s)) if s.phone_verified => t!("A verified phone number is on your account"),
        Some(Ok(_)) => t!("No phone number"),
        _ => "…",
    };
    super::search::reveal(ui, t!("Phone Number"));
    row(ui, t, t!("Phone Number"), "", Some((phone, t.text_dim)), |ui| {
        if button(ui, t, t!("Manage phone number")) {
            super::web("https://store.steampowered.com/phone/manage");
        }
    });
    let (vac, color) = match ctx.state.profiles.get(&ctx.state.steam_id) {
        Some(p) if p.vac_banned => (t!("VAC bans on record"), t.danger),
        Some(_) => (t!("No VAC bans on this account"), t.text_dim),
        None => ("…", t.text_dim),
    };
    row(ui, t, t!("VAC Status"), "", Some((vac, color)), |ui| {
        if button(ui, t, t!("Learn More")) {
            super::web("https://help.steampowered.com/faqs/view/647C-5CC1-7EA9-3C29");
        }
    });
    let account = if *reveal { ctx.state.account.clone() } else { "•".repeat(ctx.state.account.chars().count().clamp(6, 12)) };
    row(ui, t, t!("Account name"), "", Some((&account, t.text_dim)), |ui| {
        if button(ui, t, if *reveal { t!("Hide") } else { t!("Show") }) {
            *reveal = !*reveal;
        }
    });
    let id = format!("{} · {}", ctx.state.steam_id, ctx.state.country);
    super::search::reveal(ui, t!("Steam ID"));
    row(ui, t, t!("Steam ID"), "", Some((&id, t.text_dim)), |ui| {
        if button(ui, t, t!("Sign out")) {
            ctx.send(Command::LogOut);
        }
    });
    pick
}
