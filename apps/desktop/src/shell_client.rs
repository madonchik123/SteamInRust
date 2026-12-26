//! The `client` arrangement of the shell: a menu row over the sections, the
//! page's address on web-like pages, and the bar along the bottom, as in the
//! official desktop client. Colors and fonts come from the theme's
//! components; sizes are the client's own pixels ([`Theme::px`]).

use super::*;
use crate::client_look::{font, item, line, menu, plain_icon, text_link};
use egui::{CornerRadius, CursorIcon, Response, UiBuilder, pos2};
use ui::theme::Area;

/// Heights in the client's pixels: the menu row, menus and sections
/// together, the address row under them, and the bottom bar.
const MENU_ROW: f32 = 28.0;
const BARS: f32 = 73.0;
const ADDRESS: f32 = 16.0;
const FOOTER: f32 = 49.0;

/// How tall the header is for the open page.
pub(super) fn header_height(app: &SteamApp, t: &Theme) -> f32 {
    t.px(BARS + if address(app).is_some() { ADDRESS } else { 0.0 })
}

pub(super) fn footer_height(t: &Theme) -> f32 {
    t.px(FOOTER)
}

/// Whether the bar under the header is still needed: only by pages that
/// aren't laid out like the client's (those have their own bars).
pub(super) fn wants_page_bar(app: &SteamApp, t: &Theme) -> bool {
    let area = match app.prefs.page.as_str() {
        "library" => Area::Library,
        "downloads" => Area::Downloads,
        "store" => Area::Store,
        "profile" => Area::Profile,
        "settings" => Area::Settings,
        _ => return true,
    };
    !t.is_client(area)
}

/// The open page's web address, on the pages that are web pages in the
/// official client.
fn address(app: &SteamApp) -> Option<String> {
    let page = app.prefs.page.as_str();
    if !matches!(current_section(app).as_str(), "store" | "community" | "profile") {
        return None;
    }
    let me = || app.state.steam_id;
    page_url(page, app.current_arg.as_deref()).or_else(|| match page {
        "profile" if me() != 0 => Some(format!("https://steamcommunity.com/profiles/{}/", me())),
        "store" => Some("https://store.steampowered.com/".into()),
        _ => Some("https://steamcommunity.com/".into()),
    })
}

/// A block on the header's right (`bar_button`), `rect` big.
fn block(ui: &mut Ui, t: &Theme, id: &str, rect: Rect, icon: &str, tip: &str, badge: usize) -> Response {
    let r = ui.interact(rect, ui.scope_id().with(("client-block", id)), Sense::click());
    let c = &t.components.bar_button;
    let look = t.look(c, w::interact(ui, &r, egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&r))));
    w::paint_box(ui, t, rect, c, &look, 0.0);
    if badge > 0 {
        // New ones: the block turns to the accent with the count beside the icon.
        ui.painter().rect_filled(rect, t.radius_of(c), t.accent);
        let x = rect.center().x;
        w::icon_centered(ui.painter(), pos2(x - t.px(8.0), rect.center().y), icon, t.px(14.0), t.on_accent);
        ui.painter().text(pos2(x + t.px(3.0), rect.center().y), Align2::LEFT_CENTER, badge.to_string(), w::font_semibold(t.px(12.0)), t.on_accent);
    } else {
        w::icon_centered(ui.painter(), rect.center(), icon, t.px(15.0), look.icon);
    }
    r.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand)
}

/// The header: menus, account and window buttons; back, forward and the
/// sections; and the address on web-like pages.
pub(super) fn header(app: &mut SteamApp, ui: &mut Ui, t: &Theme, actions: &mut Vec<Action>) {
    let full = ui.max_rect();
    crate::chrome::drag_area(ui, full, true);
    let right = header_right(app, ui, t, actions, full);
    // The window is briefly tiny while it grows after sign-in.
    if full.width() < t.px(420.0) {
        return;
    }
    menus(app, ui, t, actions, Rect::from_min_max(full.min, pos2(right, full.top() + t.px(MENU_ROW))));
    sections(app, ui, t, actions, full);
    if let Some(url) = address(app) {
        address_row(app, ui, t, actions, full.min + vec2(0.0, t.px(74.5)), url);
    }
}

/// The menus across the top: the app's own, View, Friends, Games, Help.
fn menus(app: &mut SteamApp, ui: &mut Ui, t: &Theme, actions: &mut Vec<Action>, row: Rect) {
    let y = row.top() + t.px(14.0);
    let c = &t.components.bar_button;
    let (dim, bright) = (t.look(c, Default::default()).text, t.look(c, ui::theme::Interact { hover: 1.0, ..Default::default() }).text);
    let fid = font(t, c, 12.0);
    let pad = vec2(t.px(6.0), t.px(5.0));
    let mut x = row.left() + t.px(13.0) + crate::chrome::TRAFFIC_LIGHTS;
    let mark = Rect::from_center_size(pos2(x + t.px(8.0), y), egui::Vec2::splat(t.px(16.0)));
    let mut l = ui.new_child(UiBuilder::new().max_rect(mark));
    w::logo(&mut l, t, mark.width());
    x = mark.right() + t.px(5.0);
    let page = |p: &str, arg: Option<&str>| Action::Navigate { page: p.into(), arg: arg.map(String::from) };
    for (id, label) in [("app", "SteamInRust"), ("view", t!("View|menu")), ("friends", t!("Friends")), ("games", t!("Games")), ("help", t!("Help|menu"))] {
        let r = text_link(ui, id, pos2(x, y), label, fid.clone(), pad, |h| w::mix(dim, bright, h));
        x = r.rect.right() + t.px(15.0);
        if x > row.right() {
            break;
        }
        menu(t, &r, |ui| match id {
            "app" => {
                if item(ui, t, t!("Switch account…")) {
                    app.client.send(Command::LogOut);
                }
                let offline = matches!(app.state.link, ::client::Link::Offline);
                if item(ui, t, if offline { t!("Go online") } else { t!("Go offline") }) {
                    app.client.send(if offline { Command::GoOnline } else { Command::GoOffline });
                }
                if item(ui, t, t!("Check for SteamInRust updates…")) {
                    crate::updater::check(ui.ctx().clone(), true);
                }
                if item(ui, t, t!("Plugins")) {
                    actions.push(page("settings", Some("plugins")));
                }
                line(ui, t);
                if item(ui, t, t!("Settings")) {
                    actions.push(page("settings", None));
                }
                line(ui, t);
                if item(ui, t, t!("Exit")) {
                    app.request_exit(ui.ctx());
                }
            }
            "view" => {
                for (label, p, arg) in [
                    (t!("Library"), "library", None),
                    (t!("Downloads"), "downloads", None),
                    (t!("Inventory"), "inventory", None),
                    (t!("Screenshots"), crate::builtin::screenshots::PAGE, None),
                    (t!("News and Updates"), "library", Some("news")),
                ] {
                    if item(ui, t, label) {
                        actions.push(page(p, arg));
                    }
                }
                let plugins: Vec<_> = app.registry.pages().into_iter().filter(|p| p.placement == Placement::Apps).collect();
                if !plugins.is_empty() {
                    line(ui, t);
                    for p in plugins {
                        if item(ui, t, &i18n::tr_dyn(&p.title)) {
                            actions.push(page(&p.id, None));
                        }
                    }
                }
                line(ui, t);
                if item(ui, t, t!("Big Picture mode")) {
                    app.bigpicture.enter(ui.ctx());
                }
                if item(ui, t, t!("Appearance")) {
                    actions.push(page("settings", Some("appearance")));
                }
            }
            "friends" => {
                if item(ui, t, t!("Friends & Chat")) {
                    app.friends_window.raise();
                }
                if item(ui, t, t!("Edit profile")) {
                    actions.push(page("profile", Some("edit")));
                }
                line(ui, t);
                let me = app.state.me().cloned().unwrap_or_default();
                for s in PersonaState::SELECTABLE {
                    let label = i18n::tr_dyn(s.label()).to_string();
                    if item(ui, t, &if me.state == s { format!("{}  {label}", icons::CHECK) } else { label }) {
                        app.client.send(Command::SetPersonaState(s));
                    }
                }
            }
            "games" => {
                if item(ui, t, t!("Library")) {
                    actions.push(page("library", None));
                }
                line(ui, t);
                add_game_items(app, ui, t, actions);
                if item(ui, t, t!("Redeem a Steam Wallet code…")) {
                    crate::links::open_http("https://store.steampowered.com/account/redeemwalletcode");
                }
            }
            _ => {
                if item(ui, t, t!("Steam Support")) {
                    actions.push(page("support", None));
                }
                line(ui, t);
                if item(ui, t, t!("Report an issue…")) {
                    app.open_report(String::new());
                }
                if item(ui, t, t!("Open logs folder"))
                    && let Some(dir) = crate::diagnostics::logs_dir()
                {
                    let _ = std::fs::create_dir_all(&dir);
                    local::open_folder(&dir);
                }
                line(ui, t);
                if item(ui, t, t!("About")) {
                    actions.push(page("settings", Some("about")));
                }
            }
        });
    }
}

/// Ways to add a game (the Games menu, "Add a Game").
fn add_game_items(app: &mut SteamApp, ui: &mut Ui, t: &Theme, actions: &mut Vec<Action>) {
    if item(ui, t, t!("Activate a product…")) {
        app.activate = Some(Default::default());
    }
    if item(ui, t, t!("Add a non-Steam Game")) {
        actions.push(Action::Navigate { page: "library".into(), arg: Some("add-game".into()) });
    }
}

/// The header's right end, from the window buttons leftward. Returns where
/// it starts.
fn header_right(app: &mut SteamApp, ui: &mut Ui, t: &Theme, actions: &mut Vec<Action>, full: Rect) -> f32 {
    let mut x = full.right();
    let row = |left: f32, right: f32| Rect::from_min_max(pos2(left, full.top() + t.px(2.0)), pos2(right, full.top() + t.px(26.0)));
    if !crate::chrome::system_frame() {
        let rect = Rect::from_min_max(pos2(x - t.px(96.0), full.top()), pos2(x, full.top() + t.px(27.0)));
        let mut b = ui.new_child(UiBuilder::new().max_rect(rect).layout(Layout::right_to_left(Align::Min)));
        crate::chrome::window_buttons_sized(&mut b, t, vec2(t.px(32.0), rect.height()), true);
        x = rect.left();
    }
    let look = t.look(&t.components.status_bar, Default::default());
    let hot = t.text;
    let big = plain_icon(ui, "bigpicture", pos2(x - t.px(23.0), full.top() + t.px(14.0)), t.px(24.0), icons::MONITOR, t.px(17.0), |h| w::mix(look.icon, hot, h));
    if big.on_hover_text(t!("Big Picture mode")).on_hover_cursor(CursorIcon::PointingHand).clicked() {
        app.bigpicture.enter(ui.ctx());
    }
    x -= t.px(47.0);
    x = account(app, ui, t, actions, row(x - 1.0, x)) - t.px(8.0);
    if let Some(raw) = app.state.notifications.as_ref() {
        let data = super::visible_notifications(app, raw);
        let waiting = data.unread + data.pending_gifts + data.pending_friends + data.confirmations + app.state.total_unread() as u32;
        let r = block(ui, t, "bell", row(x - t.px(48.0), x), icons::BELL, t!("Notifications"), waiting as usize);
        notifications_popup(app, t, actions, data, &r);
        x -= t.px(56.0);
    }
    if block(ui, t, "news", row(x - t.px(48.0), x), icons::MEGAPHONE, t!("News and Updates"), 0).clicked() {
        actions.push(Action::Navigate { page: "library".into(), arg: Some("news".into()) });
    }
    x -= t.px(56.0);
    // "Offline" beside them when there's no connection.
    let mut rest = ui.new_child(UiBuilder::new().max_rect(row((x - t.px(200.0)).max(full.left()), x)).layout(Layout::right_to_left(Align::Center)));
    crate::offline_ui::badge(app, &mut rest, t);
    x.min(rest.min_rect().left())
}

/// The account block: picture with a line in your status color, name and
/// caret. `at` is its right edge's row. Returns its left edge.
fn account(app: &mut SteamApp, ui: &mut Ui, t: &Theme, actions: &mut Vec<Action>, at: Rect) -> f32 {
    let me = app.state.me().cloned().unwrap_or_default();
    let name = if app.state.persona_name.is_empty() { app.state.account.clone() } else { app.state.persona_name.clone() };
    let name: String = if name.chars().count() > 24 { name.chars().take(23).chain(std::iter::once('…')).collect() } else { name };
    let color = status_color(t, &me);
    let c = &t.components.bar_button;
    let g = ui.painter().layout_no_wrap(name, font(t, c, 12.5), color);
    let h = at.height();
    let rect = Rect::from_min_max(pos2(at.right() - h - t.px(8.0) - g.size().x - t.px(24.0), at.top()), at.max);
    let r = ui.interact(rect, ui.scope_id().with("client-account"), Sense::click());
    let look = t.look(c, w::interact(ui, &r, egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&r))));
    w::paint_box(ui, t, rect, c, &look, 0.0);
    let av = Rect::from_min_size(rect.min, egui::Vec2::splat(h));
    if !w::paint_cover(ui, av, &art::avatar(me.avatar_hash.as_deref()), CornerRadius::ZERO) {
        ui.painter().rect_filled(av, CornerRadius::ZERO, t.surface_hover);
    }
    ui.painter().rect_filled(Rect::from_min_max(pos2(av.right(), av.top()), pos2(av.right() + t.px(2.0), av.bottom())), CornerRadius::ZERO, color);
    ui.painter().galley(pos2(av.right() + t.px(8.0), rect.center().y - g.size().y / 2.0), g, color);
    w::icon_centered(ui.painter(), pos2(rect.right() - t.px(12.0), rect.center().y + t.px(1.0)), icons::CARET_DOWN, t.px(10.0), color);
    let r = r.on_hover_cursor(CursorIcon::PointingHand);
    egui::Popup::menu(&r).width(t.dense(250.0)).show(|ui| account_menu_rows(app, ui, t, actions, &me));
    rect.left()
}

/// Back, forward, and the sections in capitals with a line under the open one.
fn sections(app: &mut SteamApp, ui: &mut Ui, t: &Theme, actions: &mut Vec<Action>, full: Rect) {
    let y = full.top() + t.px(42.5);
    let idle = t.look(&t.components.status_bar, Default::default()).icon;
    let hot = t.text;
    let (back, forward) = (!app.back.is_empty(), !app.forward.is_empty());
    for (id, x, icon, on, tip) in [("back", 22.0, icons::ARROW_LEFT, back, t!("Back")), ("forward", 54.0, icons::ARROW_RIGHT, forward, t!("Forward"))] {
        let color = |h: f32| if on { w::mix(idle, hot, h) } else { idle.gamma_multiply(0.5) };
        let r = plain_icon(ui, id, pos2(full.left() + t.px(x), y), t.px(26.0), icon, t.px(19.0), color).on_hover_text(tip);
        let r = if on { r.on_hover_cursor(CursorIcon::PointingHand) } else { r };
        if r.clicked() && on {
            if id == "back" { app.go_back() } else { app.go_forward() }
        }
    }
    let current = current_section(app);
    let c = t.components.section_tab.clone();
    // Store, Library, Community and you, then pages extensions add.
    let items = nav_items(app);
    let place = |id: &str| ["store", "library", crate::builtin::community_home::PAGE, "profile"].iter().position(|p| *p == id).unwrap_or(9);
    let mut tabs: Vec<_> = items.into_iter().filter(|(id, _, _)| id != "downloads").collect();
    tabs.sort_by_key(|(id, _, _)| place(id));
    let mut x = full.left() + t.px(76.0);
    for (id, label, _) in tabs {
        let open = current == section_of(&id) || (id == "library" && current == "downloads");
        let label = if c.uppercase { label.to_uppercase() } else { label };
        let look = |hover: f32| t.look(&c, ui::theme::Interact { hover, selected: open, ..Default::default() }).text;
        let r = text_link(ui, &id, pos2(x, y), &label, font(t, &c, 17.0), vec2(t.px(10.0), t.px(6.0)), look);
        if r.rect.right() > full.right() - t.px(8.0) {
            break;
        }
        if open {
            let y = full.top() + t.px(55.0);
            ui.painter().rect_filled(Rect::from_min_max(pos2(r.rect.left(), y), pos2(r.rect.right(), y + t.px(3.0))), CornerRadius::same(2), look(0.0));
        }
        x = r.rect.right() + t.px(20.0);
        if r.clicked() {
            actions.push(Action::Navigate { page: id.clone(), arg: None });
        }
        section_menu(app, ui, t, &id, &r, actions);
    }
}

/// Reload, a lock, and the page's address (a click copies it).
fn address_row(app: &mut SteamApp, ui: &mut Ui, t: &Theme, actions: &mut Vec<Action>, at: egui::Pos2, url: String) {
    let look = t.look(&t.components.status_bar, Default::default());
    let hot = t.text;
    let r = plain_icon(ui, "reload", at + vec2(t.px(22.0), 0.0), t.px(18.0), icons::RELOAD, t.px(15.0), |h| w::mix(look.icon, hot, h));
    if r.on_hover_text(t!("Reload")).on_hover_cursor(CursorIcon::PointingHand).clicked() {
        actions.push(Action::Navigate { page: app.prefs.page.clone(), arg: app.current_arg.clone() });
    }
    w::icon_centered(ui.painter(), at + vec2(t.px(55.0), 0.0), icons::LOCK_SIMPLE, t.px(13.0), look.icon);
    let r = text_link(ui, "address", at + vec2(t.px(69.0), 0.0), &url, w::font(t.px(10.5)), vec2(2.0, 1.0), |h| w::mix(look.icon, hot, h));
    if r.on_hover_text(&*i18n::tr_dyn("Copy page URL")).clicked() {
        ui.ctx().copy_text(url.clone());
        let now = ui.input(|i| i.time);
        app.toast(now, i18n::tr_dyn("Copied page URL"), url);
    }
}

/// The bottom bar: Add a Game, the state of the downloads, Friends & Chat.
pub(super) fn footer(app: &mut SteamApp, ui: &mut Ui, t: &Theme, actions: &mut Vec<Action>) {
    let full = ui.max_rect().expand2(vec2(t.padding_of(&t.components.status_bar).x, 0.0));
    let y = full.top() + t.px(25.0);
    let c = &t.components.status_bar;
    let rest = t.look(c, Default::default());
    let hot = t.look(c, ui::theme::Interact { hover: 1.0, ..Default::default() });
    let fid = font(t, c, 12.0);
    let mark = |ui: &Ui, x: f32, icon: &str, hover: f32| {
        // A small filled square with the sign cut out of it.
        let r = Rect::from_center_size(pos2(x, y), egui::Vec2::splat(t.px(16.0)));
        ui.painter().rect_filled(r, CornerRadius::same(2), w::mix(rest.icon, hot.icon, hover));
        w::icon_centered(ui.painter(), r.center(), icon, t.px(12.0), t.chrome);
    };
    let entry = |ui: &mut Ui, id: &str, x: f32, label: &str, icon: &str, icon_left: bool| -> Response {
        // `x` is the outer edge: the icon's side.
        let g = ui.painter().layout_no_wrap(label.to_string(), fid.clone(), egui::Color32::PLACEHOLDER);
        let w = g.size().x + t.px(24.0);
        let rect = if icon_left { Rect::from_min_size(pos2(x, y - t.px(12.0)), vec2(w, t.px(24.0))) } else { Rect::from_min_size(pos2(x - w, y - t.px(12.0)), vec2(w, t.px(24.0))) };
        let r = ui.interact(rect, ui.scope_id().with(("client-footer", id)), Sense::click());
        let hover = ui.ctx().animate_bool_with_time(r.id.with("hover"), r.hovered(), 0.1);
        let text_x = if icon_left { rect.left() + t.px(24.0) } else { rect.left() };
        mark(ui, if icon_left { rect.left() + t.px(8.0) } else { rect.right() - t.px(8.0) }, icon, hover);
        ui.painter().galley(pos2(text_x, y - g.size().y / 2.0), g, w::mix(rest.text, hot.text, hover));
        r.on_hover_cursor(CursorIcon::PointingHand)
    };

    let add = entry(ui, "add", full.left() + t.px(15.0), t!("Add a Game"), icons::PLUS, true);
    menu(t, &add, |ui| {
        add_game_items(app, ui, t, actions);
        if item(ui, t, t!("Browse the store")) {
            actions.push(Action::Navigate { page: "store".into(), arg: None });
        }
    });

    let unread = app.state.total_unread();
    let label = if unread > 0 { format!("{} ({unread})", t!("Friends & Chat")) } else { t!("Friends & Chat").to_string() };
    if entry(ui, "friends", full.right() - t.px(16.0), &label, icons::USERS, false).clicked() {
        app.friends_window.raise();
    }

    // The middle: what the Downloads page is doing.
    let (label, fraction) = downloads_label(app);
    let half = (ui.painter().layout_no_wrap(label.clone(), fid.clone(), rest.text).size().x + t.px(26.0)) / 2.0;
    let r = entry(ui, "downloads", full.center().x - half - t.px(8.0), &label, icons::DOWNLOAD, true);
    if let Some(f) = fraction {
        let bar = Rect::from_min_size(pos2(r.rect.left() + t.px(24.0), y + t.px(11.0)), vec2(r.rect.width() - t.px(24.0), t.px(3.0)));
        let p = &t.components.progress;
        w::paint_fill(ui, t, bar, CornerRadius::same(1), &t.look(p, Default::default()).fill);
        w::paint_fill(ui, t, bar.with_max_x(bar.left() + bar.width() * f.clamp(0.0, 1.0)), CornerRadius::same(1), &t.look(p, ui::theme::Interact { selected: true, ..Default::default() }).fill);
    }
    if r.clicked() {
        actions.push(Action::Navigate { page: "downloads".into(), arg: None });
    }
}

/// What the bottom bar says about downloads, and how far the running one is.
fn downloads_label(app: &SteamApp) -> (String, Option<f32>) {
    let active = active_download(app);
    let waiting = app.state.download_queue.iter().filter(|id| active.as_ref().is_none_or(|(a, _, _)| a != *id)).count();
    match active {
        Some((_, f, false)) => (t!("Downloading - {pct}%", pct = format!("{:.0}", f * 100.0)), Some(f)),
        Some((_, _, true)) if waiting == 0 => (t!("Downloads Paused - 1 Item Queued").to_string(), None),
        Some((_, _, true)) => (t!("Downloads Paused - {n} Items Queued", n = waiting + 1), None),
        None if waiting == 1 => (t!("1 Item Queued").to_string(), None),
        None if waiting > 0 => (t!("{n} Items Queued", n = waiting), None),
        None => (t!("Manage Downloads").to_string(), None),
    }
}
