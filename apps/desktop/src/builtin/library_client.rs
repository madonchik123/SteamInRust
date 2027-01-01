//! The library laid out like the official client's (`[layout.areas]`
//! `library = "client"`): the narrow game list with its search on the left;
//! "What's New", your shelves and every game on the page. Sizes are the
//! client's own pixels ([`Theme::px`]).

use super::views::{month_label, month_of, ready};
use super::{Entry, Filter, Library, Setup, Sort, Tab, kind_label, setup_state, shortcuts, toggle_set};
use crate::client_look::{boxed, dropdown, font, item, line, line_of_text, menu, plain_icon, spaced, text_link};
use egui::{Align2, CornerRadius, CursorIcon, Rect, Response, Sense, Ui, UiBuilder, Vec2, pos2, vec2};
use extensions::Ctx;
use i18n::t;
use model::{AppId, art};
use ui::{Theme, icons, widgets as w};

/// The game list's width, with the line at its right.
const SIDE: f32 = 273.0;
/// A list row's height.
const ROW: f32 = 26.0;
/// A cover's width at the default tile size.
const COVER: f32 = 154.0;
/// The page's margins: left, and right with the scroll bar.
const LEFT: f32 = 24.0;
const RIGHT: f32 = 36.0;
/// How long a game counts as new to the library.
const NEW_FOR: u64 = 14 * 86_400;

/// What the page's big grid shows when it isn't every game: a shelf's key,
/// like those in [`Library::shelves`] ("recent", or a collection's key).
type Shelf<'a> = (String, String, Vec<Entry<'a>>);

/// The rows of the game list.
enum Row<'a> {
    Head { key: String, title: String, count: usize, open: bool },
    Game(Entry<'a>),
}

pub(super) fn side_width(t: &Theme) -> f32 {
    t.px(SIDE)
}

impl Library {
    // ---------- the game list ----------

    pub(super) fn client_sidebar(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx) {
        let full = ui.max_rect();
        w::paint_fill(ui, t, full, CornerRadius::ZERO, &t.look(&t.components.sidebar, Default::default()).fill);
        ui.painter().rect_filled(full.with_min_x(full.right() - t.px(2.0)), CornerRadius::ZERO, t.chrome);
        let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(full.min + vec2(t.px(x), t.px(y)), vec2(t.px(w), t.px(h)));
        let c = &t.components.sidebar_item;

        // Home, and the collections behind the grid button.
        let home = at(5.0, 4.0, 224.0, 32.0);
        let (r, look) = boxed(ui, t, "home", home, c, self.selected.is_none() && self.tab == Tab::Home);
        line_of_text(ui, pos2(home.left() + t.px(8.0), home.center().y), t!("Home"), w::font_bold(t.px(13.0)), look.text, home.width());
        if r.clicked() {
            self.open_tab(Tab::Home);
        }
        let grid = at(233.0, 4.0, 32.0, 32.0);
        let (r, look) = boxed(ui, t, "collections", grid, c, self.selected.is_none() && self.tab == Tab::Collections);
        w::icon_centered(ui.painter(), grid.center(), icons::GRID, t.px(22.0), look.icon);
        if r.on_hover_text(t!("Collections")).clicked() {
            self.open_tab(Tab::Collections);
        }

        // Which kinds of apps, their order, recent and ready to play.
        self.kinds_dropdown(ui, t, ctx, at(5.0, 50.0, 175.0, 31.0));
        let order = at(185.0, 50.0, 32.0, 31.0);
        let (r, look) = boxed(ui, t, "order", order, c, false);
        w::icon_centered(ui.painter(), order.center(), if self.side_reversed { icons::ARROW_DOWN } else { icons::ARROW_UP }, t.px(16.0), look.icon);
        if r.on_hover_text(if self.side_reversed { t!("Sorted Z to A") } else { t!("Sorted A to Z") }).clicked() {
            self.side_reversed = !self.side_reversed;
        }
        let rest = t.look(c, Default::default()).icon;
        let toggle = |ui: &mut Ui, id: &str, x: f32, icon: &str, on: bool, tip: &str| {
            let base = if on { t.accent } else { rest };
            plain_icon(ui, id, full.min + vec2(t.px(x), t.px(66.0)), t.px(24.0), icon, t.px(17.0), |h| w::mix(base, t.text, h)).on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand).clicked()
        };
        if toggle(ui, "recent", 233.0, icons::CLOCK, self.recent, t!("Recent games")) {
            self.recent = !self.recent;
        }
        let installed = self.filter == Filter::Installed;
        if toggle(ui, "ready", 259.0, icons::PLAY_CIRCLE, installed, t!("Ready to play")) {
            self.filter = if installed { Filter::All } else { Filter::Installed };
        }

        self.client_search(ui, t, ctx, at(5.0, 88.0, 260.0, 31.0));

        let list = Rect::from_min_max(full.min + vec2(0.0, t.px(127.0)), pos2(full.right() - t.px(2.0), full.bottom()));
        let mut ui = ui.new_child(UiBuilder::new().max_rect(list));
        self.client_list(&mut ui, t, ctx);
    }

    /// "Games and Software": which kinds of apps the library shows.
    fn kinds_dropdown(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx, rect: Rect) {
        let mut kinds: Vec<&str> = ctx.state.apps.iter().flat_map(|a| a.values()).filter(|a| a.listed() && !a.kind.is_empty()).map(|a| a.kind.as_str()).collect();
        kinds.sort_unstable();
        kinds.dedup();
        let label = if self.adv.kinds.is_empty() { t!("Games and Software").to_string() } else { self.adv.kinds.iter().map(|k| kind_label(k)).collect::<Vec<_>>().join(", ") };
        let c = &t.components.sidebar_item;
        let (r, look) = boxed(ui, t, "kinds", rect, c, false);
        line_of_text(ui, pos2(rect.left() + t.px(8.0), rect.center().y), &label, font(t, c, 13.0), look.text, rect.width() - t.px(30.0));
        w::icon_centered(ui.painter(), pos2(rect.right() - t.px(13.0), rect.center().y), icons::CARET_DOWN, t.px(12.0), look.text);
        egui::Popup::from_toggle_button_response(&r).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_min_width(rect.width());
            egui::Frame::new().inner_margin(t.px(10.0)).show(ui, |ui| {
                for k in kinds {
                    let mut on = self.adv.kinds.contains(k);
                    if w::check(ui, t, &mut on, w::body_s(t, kind_label(k), t.text)).changed() {
                        toggle_set(&mut self.adv.kinds, Some(k.to_string()));
                    }
                }
            });
        });
    }

    /// The search over the list, with the filters at its right end.
    fn client_search(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, rect: Rect) {
        let c = &t.components.input;
        let rest = t.look(c, Default::default());
        w::paint_box(ui, t, rect, c, &rest, 0.0);
        let y = rect.center().y;
        w::icon_centered(ui.painter(), pos2(rect.left() + t.px(16.0), y), icons::SEARCH, t.px(16.0), rest.icon);
        let filters = self.adv.count();
        let base = if filters > 0 { t.accent } else { rest.icon };
        let r = plain_icon(ui, "filters", pos2(rect.right() - t.px(16.0), y), t.px(26.0), icons::FILTER_LINES, t.px(18.0), |h| w::mix(base, t.text, h));
        let tip = if filters > 0 { format!("{} ({filters})", t!("Filters")) } else { t!("Filters").to_string() };
        self.filters_popup(t, ctx, &r.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand));
        let mut end = rect.right() - t.px(34.0);
        if !self.search.is_empty() {
            let x = plain_icon(ui, "clear", pos2(end - t.px(6.0), y), t.px(18.0), icons::X, t.px(12.0), |h| w::mix(rest.icon, t.text, h));
            if x.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                self.search.clear();
            }
            end -= t.px(18.0);
        }
        let field = Rect::from_min_max(pos2(rect.left() + t.px(32.0), rect.top()), pos2(end, rect.bottom()));
        let fid = font(t, c, 13.0);
        ui.place(field, egui::TextEdit::singleline(&mut self.search).font(fid).text_color(rest.text).frame(egui::Frame::NONE).margin(Vec2::ZERO).align(Align2::LEFT_CENTER).desired_width(field.width()));
    }

    fn client_list(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx) {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let (state, local) = (ctx.state, ctx.local);
        if state.apps.is_none() {
            ui.horizontal(|ui| {
                ui.add_space(t.px(24.0));
                ui.add(egui::Spinner::new().size(t.px(13.0)).color(t.accent));
                ui.add_space(t.px(8.0));
                ui.label(w::text(t!("Loading owned games…"), t.px(12.0), t.text_dim));
            });
        }
        let rows = self.list_rows(state, local);
        let hidden = !self.hidden.is_empty();
        egui::ScrollArea::vertical().id_salt("lib-client-list").auto_shrink([false, false]).show_rows(ui, t.px(ROW), rows.len() + usize::from(hidden), |ui, range| {
            for i in range {
                match rows.get(i) {
                    Some(Row::Head { key, title, count, open }) => self.head_row(ui, t, key, title, *count, *open),
                    Some(Row::Game(e)) => self.client_row(ui, t, ctx, e),
                    None => {
                        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(ROW)), Sense::click());
                        let label = if self.show_hidden { t!("Leave out hidden games") } else { t!("Show hidden games") };
                        line_of_text(ui, pos2(r.left() + t.px(24.0), r.center().y), label, w::font(t.px(12.0)), if resp.hovered() { t.text } else { t.text_dim }, r.width());
                        if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            self.show_hidden = !self.show_hidden;
                        }
                    }
                }
            }
        });
    }

    /// The list's rows: by the month last played, or by collection.
    fn list_rows<'a>(&self, state: &'a client::State, local: &'a local::LocalState) -> Vec<Row<'a>> {
        let mut all = self.filtered_in(state, local, self.filter);
        all.sort_by_cached_key(|e| e.name.to_lowercase());
        if self.side_reversed {
            all.reverse();
        }
        // While searching, every match shows, also in closed groups.
        let open = |key: &str| !self.search.is_empty() || !self.collapsed.contains(key);
        let mut rows = Vec::new();
        let mut group = |key: String, title: String, games: Vec<Entry<'a>>| {
            let open = open(&key);
            rows.push(Row::Head { key, title, count: games.len(), open });
            if open {
                rows.extend(games.into_iter().map(Row::Game));
            }
        };
        if self.recent {
            all.sort_by_cached_key(|e| std::cmp::Reverse(self.last_played(e)));
            let mut months: Vec<(Option<(i64, u32)>, Vec<Entry>)> = Vec::new();
            for e in all {
                let m = self.last_played(&e).map(month_of);
                match months.last_mut() {
                    Some((last, games)) if *last == m => games.push(e),
                    _ => months.push((m, vec![e])),
                }
            }
            for (m, games) in months {
                let title = m.map(month_label).unwrap_or_else(|| t!("Not played yet").to_string());
                group(format!("side:month:{m:?}"), title, games);
            }
            return rows;
        }
        let groups = self.groups_from_sorted(&all);
        if groups.is_empty() {
            group("side:all".into(), t!("All").to_string(), all);
            return rows;
        }
        let mut grouped = std::collections::HashSet::new();
        for (key, title, games, _) in groups {
            grouped.extend(games.iter().map(|e| e.app_id));
            group(format!("side:{key}"), title, games);
        }
        all.retain(|e| !grouped.contains(&e.app_id));
        group("side:rest".into(), t!("Uncategorized").to_string(), all);
        rows
    }

    /// "− FAVORITES (3)": opens and closes its group.
    fn head_row(&mut self, ui: &mut Ui, t: &Theme, key: &str, title: &str, count: usize, open: bool) {
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(ROW)), Sense::click());
        let color = if resp.hovered() { t.text } else { t.text_dim };
        w::icon_centered(ui.painter(), pos2(r.left() + t.px(12.0), r.center().y), if open { icons::MINUS } else { icons::PLUS }, t.px(11.0), color);
        let title = line_of_text(ui, pos2(r.left() + t.px(24.0), r.center().y), &title.to_uppercase(), w::font_semibold(t.px(12.0)), color, r.width() - t.px(80.0));
        line_of_text(ui, pos2(title.right() + t.px(6.0), r.center().y), &format!("({count})"), w::font(t.px(12.0)), t.text_dim, r.width());
        if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() && !self.collapsed.remove(key) {
            self.collapsed.insert(key.to_string());
        }
    }

    /// One game: its icon and name, and what it's doing after the name.
    fn client_row(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx, e: &Entry) {
        let (id, c) = (e.app_id, &t.components.game_row);
        let selected = self.selected == Some(id);
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(ROW)), Sense::click());
        let look = t.look(c, w::interact(ui, &resp, selected));
        w::paint_box(ui, t, rect, c, &look, 0.0);
        let y = rect.center().y;
        if e.owned.is_some_and(|o| o.is_tool()) {
            w::icon_centered(ui.painter(), pos2(rect.left() + t.px(12.0), y), icons::WRENCH, t.px(14.0), t.text_dim);
        }
        let icon = Rect::from_center_size(pos2(rect.left() + t.px(34.0), y), Vec2::splat(t.px(20.0)));
        let url = shortcuts::icon(id, e.owned.and_then(|o| o.icon.as_deref()), self.shortcut(id).map(|g| g.icon.as_str()));
        let header = shortcuts::header(id);
        let urls: Vec<&str> = url.as_deref().into_iter().chain([header.as_str()]).filter(|u| !u.is_empty()).collect();
        if !w::paint_cover_first(ui, icon, &urls, CornerRadius::ZERO) {
            ui.painter().rect_filled(icon, CornerRadius::ZERO, t.surface_hover);
            w::icon_centered(ui.painter(), icon.center(), icons::CONTROLLER, icon.height() * 0.8, t.text_dim);
        }
        let playing = ctx.state.playing == Some(id);
        let busy = w::mix(t.accent, t.text, 0.25);
        let (doing, color) = match setup_state(ctx, id, e.installed.is_some()) {
            _ if playing => (t!("Running").to_string(), t.in_game),
            Setup::Downloading(d) if d.paused => (t!("Paused").to_string(), busy),
            Setup::Downloading(d) => (format!("{:.0}%", d.fraction() * 100.0), busy),
            Setup::Queued => (t!("Download Queued").to_string(), busy),
            // Games you can play stand out from the others.
            _ if ready(e) && !selected => (String::new(), t.text),
            _ => (String::new(), look.text),
        };
        let name = if doing.is_empty() { e.name.to_string() } else { format!("{} - {doing}", e.name) };
        line_of_text(ui, pos2(rect.left() + t.px(49.0), y), &name, font(t, c, 13.0), color, rect.width() - t.px(60.0));
        self.game_menu(t, &resp, id, e.installed.is_some(), playing);
        if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            self.selected = Some(id);
        }
    }

    // ---------- the page ----------

    pub(super) fn client_home(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx) {
        let ids = self.recent_ids(ctx);
        egui::ScrollArea::vertical().id_salt("lib-client-home").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            self.client_news(ui, t, ctx, &ids);
            self.add_shelf(ui, t, ctx);
            for key in self.shelves.clone() {
                self.client_shelf(ui, t, ctx, &ids, &key);
            }
            self.client_all_games(ui, t, ctx, &ids);
            ui.add_space(t.px(40.0));
        });
    }

    /// "What's New": the latest posts of the games you play, a row that the
    /// arrows page through.
    fn client_news(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, ids: &[AppId]) {
        let shown: Vec<AppId> = ids.iter().copied().filter(|id| !self.news_installed || ctx.local.games.iter().any(|g| g.app_id == *id)).collect();
        let (posts, loading) = self.whats_new_posts(&shown);
        if posts.is_empty() && !loading && !self.news_installed {
            return;
        }
        let (band, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(301.0)), Sense::hover());
        w::gradient(ui.painter(), band, t.chrome.gamma_multiply(0.0), t.chrome, false);
        let y = band.top() + t.px(28.0);
        let title = text_link(ui, "news-title", pos2(band.left() + t.px(LEFT), y), t!("What's New"), w::font_medium(t.px(16.5)), vec2(2.0, 2.0), |h| w::mix(t.text, t.on_accent, h));
        if title.clicked() {
            self.open_tab(Tab::News);
        }
        let gear = plain_icon(ui, "news-gear", pos2(title.rect.right() + t.px(13.0), y), t.px(20.0), icons::GEAR, t.px(16.0), |h| w::mix(t.text_dim, t.text, h)).on_hover_cursor(CursorIcon::PointingHand);
        menu(t, &gear, |ui| {
            if item(ui, t, t!("News and Updates")) {
                self.open_tab(Tab::News);
            }
            if item(ui, t, if self.news_installed { t!("News from every game you play") } else { t!("Only news from installed games") }) {
                self.news_installed = !self.news_installed;
                self.news_first = 0;
            }
        });

        let (pitch, card) = (t.px(296.0), vec2(t.px(280.0), t.px(158.0)));
        let row = Rect::from_min_max(pos2(band.left() + t.px(LEFT), band.top()), pos2(band.right() - t.px(12.0), band.bottom()));
        let page = ((row.width() / pitch).floor() as usize).max(1);
        let last = posts.len().saturating_sub(page);
        self.news_first = self.news_first.min(last);
        for (id, x, icon, on, to) in [("news-back", 69.0, icons::CARET_LEFT, self.news_first > 0, self.news_first.saturating_sub(page)), ("news-next", 33.0, icons::CARET_RIGHT, self.news_first < last, (self.news_first + page).min(last))] {
            let color = |h: f32| if on { w::mix(t.text, t.on_accent, h) } else { t.text_faint };
            let r = plain_icon(ui, id, pos2(band.right() - t.px(x + 12.0), y + t.px(1.0)), t.px(28.0), icon, t.px(20.0), color);
            if on && r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                self.news_first = to;
            }
        }
        let first = ui.ctx().animate_value_with_time(ui.scope_id().with("news-scroll"), self.news_first as f32, 0.3);
        let mut ui = ui.new_child(UiBuilder::new().max_rect(row));
        ui.set_clip_rect(row.intersect(ui.clip_rect()));
        if posts.is_empty() {
            for i in 0..if loading { page + 1 } else { 0 } {
                w::skeleton(&ui, t, Rect::from_min_size(row.min + vec2(i as f32 * pitch, t.px(61.0)), card), t.corner());
            }
            if !loading {
                line_of_text(&ui, pos2(row.left(), row.center().y), t!("No news yet"), w::font(t.px(14.0)), t.text_dim, row.width());
            }
        }
        let now = super::now();
        for (i, (id, index, e)) in posts.iter().enumerate() {
            let at = Rect::from_min_size(row.min + vec2((i as f32 - first) * pitch, t.px(42.0)), vec2(card.x, t.px(250.0)));
            if at.right() < row.left() || at.left() > row.right() {
                continue;
            }
            self.client_post(&mut ui, t, ctx, at, card, *id, *index, e, now);
        }
    }

    /// One post: when, its picture, its title and the game.
    #[allow(clippy::too_many_arguments)]
    fn client_post(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx, at: Rect, card: Vec2, id: AppId, index: usize, e: &store::events::GameEvent, now: u64) {
        let r = ui.interact(at, ui.scope_id().with(("post", id, index)), Sense::click());
        let hover = ui.ctx().animate_bool_with_time(r.id.with("hover"), r.hovered(), 0.12);
        let when = match now.saturating_sub(e.time) / 86_400 {
            0 => t!("Today").to_string(),
            1 => t!("Yesterday").to_string(),
            2..=6 => t!("This week").to_string(),
            7..=13 => t!("Last week").to_string(),
            days => t!("{n} weeks ago", n = days / 7),
        };
        line_of_text(ui, pos2(at.left(), at.top() + t.px(9.0)), &when, w::font(t.px(12.0)), t.text_dim, at.width());
        let img = Rect::from_min_size(at.min + vec2(0.0, t.px(19.0)), card);
        let radius = CornerRadius::same(t.px(4.0) as u8);
        let url = e.capsule.clone().or_else(|| e.header.clone()).unwrap_or_else(|| art::header(id));
        w::image_or_title(ui, t, img, &url, &e.title, radius);
        if hover > 0.0 {
            ui.painter().rect_filled(img, radius, t.overlay_light(0).gamma_multiply(hover));
        }
        let mut job = egui::text::LayoutJob::simple(e.title.clone(), w::font(t.px(14.0)), w::mix(t.text, t.on_accent, hover), card.x);
        job.wrap.max_rows = 2;
        job.wrap.overflow_character = Some('…');
        let g = ui.painter().layout_job(job);
        let top = pos2(at.left(), img.bottom() + t.px(3.0));
        let bottom = top.y + g.size().y;
        ui.painter().galley(top, g, t.text);
        // The game: its icon, then its name on a chip.
        let icon = Rect::from_min_size(pos2(at.left(), bottom + t.px(4.0)), Vec2::splat(t.px(20.0)));
        let hash = ctx.state.apps.as_ref().and_then(|a| a.get(&id)).and_then(|o| o.icon.as_deref());
        let name = ctx.state.app_name(id).unwrap_or_default().to_string();
        let g = ui.painter().layout_no_wrap(name, w::font(t.px(13.0)), t.text_dim);
        let chip = Rect::from_min_max(icon.min, pos2((icon.right() + g.size().x + t.px(13.0)).min(at.right()), icon.bottom()));
        ui.painter().rect_filled(chip, CornerRadius::same(2), t.raised);
        let (small, header) = (hash.map(|h| art::icon(id, h)).unwrap_or_default(), art::header(id));
        let urls: Vec<&str> = [small.as_str(), header.as_str()].into_iter().filter(|u| !u.is_empty()).collect();
        w::paint_cover_first(ui, icon, &urls, CornerRadius::ZERO);
        ui.painter().galley(pos2(icon.right() + t.px(6.0), chip.center().y - g.size().y / 2.0), g, t.text_dim);
        if r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            self.reader = Some(super::Reader { app: id, index });
        }
    }

    /// The shelves there can be: recent games and every collection.
    fn shelf<'a>(&self, state: &'a client::State, local: &'a local::LocalState, recent: &[AppId], key: &str) -> Option<Shelf<'a>> {
        if key == "recent" {
            let all = self.matching(state, local, self.filter);
            let games = super::recent_entries(all, recent);
            return Some((key.into(), t!("Recent games").to_string(), games));
        }
        self.groups(state, local).into_iter().find(|g| g.0 == key).map(|(key, title, games, _)| (key, title, games))
    }

    /// Every shelf's key and title.
    fn shelf_names(&self, ctx: &Ctx) -> Vec<(String, String)> {
        let mut names = vec![("recent".to_string(), t!("Recent games").to_string())];
        names.extend(self.groups(ctx.state, ctx.local).into_iter().map(|g| (g.0, g.1)));
        names
    }

    /// "Add shelf": puts recent games or a collection above all games.
    fn add_shelf(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx) {
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(43.0)), Sense::hover());
        let label = t!("Add shelf");
        let fid = w::font(t.px(14.0));
        let half = (ui.painter().layout_no_wrap(label.to_string(), fid.clone(), t.text_dim).size().x + t.px(25.0)) / 2.0;
        let y = row.top() + t.px(22.0);
        let x = row.center().x - t.px(6.0) - half;
        let hit = Rect::from_center_size(pos2(x + half, y), vec2(half * 2.0 + t.px(12.0), t.px(28.0)));
        let r = ui.interact(hit, ui.scope_id().with("add-shelf"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let color = w::mix(t.text_faint, t.text, ui.ctx().animate_bool_with_time(r.id.with("hover"), r.hovered(), 0.1));
        w::icon_centered(ui.painter(), pos2(x + t.px(8.0), y), icons::PLUS_CIRCLE, t.px(18.0), color);
        line_of_text(ui, pos2(x + t.px(25.0), y), label, fid, color, row.width());
        menu(t, &r, |ui| {
            for (key, title) in self.shelf_names(ctx) {
                if !self.shelves.contains(&key) && item(ui, t, &title) {
                    self.shelves.push(key);
                }
            }
            line(ui, t);
            if item(ui, t, t!("New collection…")) {
                self.naming = Some((None, String::new(), Vec::new()));
            }
        });
    }

    /// A shelf's title with its count and a caret; returns the title's
    /// response (for its menu) and where the row is.
    fn shelf_title(ui: &mut Ui, t: &Theme, id: &str, title: &str, n: usize) -> (Response, Rect) {
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(38.0)), Sense::hover());
        let at = pos2(row.left() + t.px(LEFT + 1.0), row.top() + t.px(12.0));
        let fid = w::font(t.px(16.0));
        let r = text_link(ui, id, at, title, fid.clone(), vec2(t.px(4.0), t.px(4.0)), |h| w::mix(t.text, t.on_accent, h));
        let count = line_of_text(ui, pos2(r.rect.right() + t.px(6.0), at.y), &format!("({n})"), w::font(t.px(15.0)), t.text_dim, row.width());
        w::icon_centered(ui.painter(), pos2(count.right() + t.px(14.0), at.y), icons::CARET_DOWN, t.px(13.0), t.text_dim);
        let caret = ui.interact(Rect::from_center_size(pos2(count.right() + t.px(14.0), at.y), Vec2::splat(t.px(22.0))), r.id.with("caret"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let rect = r.rect.union(count).with_max_x(count.right() + t.px(22.0));
        let mut r = r | caret;
        r.rect = rect;
        (r, row)
    }

    /// One of your shelves: a single row of covers the arrows page through.
    fn client_shelf(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, recent: &[AppId], key: &str) {
        let Some((_, title, games)) = self.shelf(ctx.state, ctx.local, recent, key) else { return };
        let (r, row) = Self::shelf_title(ui, t, &format!("shelf-{key}"), &title, games.len());
        let mut change = None;
        menu(t, &r, |ui| {
            for (label, act) in [(t!("Move up"), 0), (t!("Move down"), 1), (t!("Remove shelf"), 2)] {
                if item(ui, t, label) {
                    change = Some(act);
                }
            }
        });
        let (size, cols, gap) = self.covers(ui, t);
        let first = self.shelf_first.get(key).copied().unwrap_or(0).min(games.len().saturating_sub(cols));
        for (id, x, icon, on, to) in [("back", 45.0, icons::CARET_LEFT, first > 0, first.saturating_sub(cols)), ("next", 9.0, icons::CARET_RIGHT, first + cols < games.len(), first + cols)] {
            if games.len() <= cols {
                break;
            }
            let color = |h: f32| if on { w::mix(t.text_dim, t.on_accent, h) } else { t.text_faint.gamma_multiply(0.6) };
            let r = plain_icon(ui, &format!("{key}-{id}"), pos2(row.right() - t.px(RIGHT + x), row.top() + t.px(12.0)), t.px(26.0), icon, t.px(17.0), color);
            if on && r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                self.shelf_first.insert(key.to_string(), to.min(games.len().saturating_sub(cols)));
            }
        }
        if games.is_empty() {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(30.0)), Sense::hover());
            line_of_text(ui, pos2(r.left() + t.px(LEFT + 1.0), r.center().y), t!("No games here yet. Right-click a game to add it."), w::font(t.px(13.0)), t.text_dim, r.width());
        } else {
            self.cover_row(ui, t, ctx, &games[first..(first + cols).min(games.len())], size, gap, None);
        }
        ui.add_space(t.px(16.0));
        let Some(i) = self.shelves.iter().position(|k| k == key) else { return };
        match change {
            Some(0) if i > 0 => self.shelves.swap(i, i - 1),
            Some(1) if i + 1 < self.shelves.len() => self.shelves.swap(i, i + 1),
            Some(2) => {
                self.shelves.remove(i);
            }
            _ => {}
        }
    }

    /// Cover size, how many fit in a row and the space between them.
    fn covers(&self, ui: &Ui, t: &Theme) -> (Vec2, usize, f32) {
        let size = w::game_card_size(t, (t.px(COVER) * self.tile / super::TILE).round());
        let avail = ui.available_width() - t.px(LEFT + RIGHT);
        let min = t.px(16.0);
        let cols = (((avail + min) / (size.x + min)).floor() as usize).max(1);
        let gap = if cols > 1 { (avail - cols as f32 * size.x) / (cols - 1) as f32 } else { min };
        (size, cols, gap)
    }

    /// "All Games (1062)", what they're sorted by, and their covers.
    fn client_all_games(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, recent: &[AppId]) {
        let (state, local) = (ctx.state, ctx.local);
        let (title, mut games) = match self.grid_shelf.as_deref().and_then(|k| self.shelf(state, local, recent, k)) {
            Some((_, title, games)) => (title, games),
            None => (t!("All Games").to_string(), self.filtered_in(state, local, self.filter)),
        };
        self.client_sort(&mut games);
        let (r, row) = Self::shelf_title(ui, t, "all-games", &title, games.len());
        egui::Popup::menu(&r).width(t.px(230.0)).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if item(ui, t, t!("All Games")) {
                self.grid_shelf = None;
            }
            for (key, title) in self.shelf_names(ctx) {
                if item(ui, t, &title) {
                    self.grid_shelf = Some(key);
                }
            }
            line(ui, t);
            egui::Frame::new().inner_margin(egui::Margin::symmetric(t.px(16.0) as i8, t.px(6.0) as i8)).show(ui, |ui| {
                ui.label(w::text(t!("Tile size"), t.px(13.0), t.text));
                ui.add_space(t.px(6.0));
                ui.add(egui::Slider::new(&mut self.tile, 110.0..=260.0).show_value(false));
            });
        });

        // SORT BY and the line to the button that folds the covers away.
        let y = row.top() + t.px(12.0);
        let label = spaced(ui, pos2(r.rect.right() + t.px(18.0), y + t.px(1.0)), t!("Sort by"), w::font(t.px(13.0)), t.text_dim, t.px(1.4));
        let sorts = [(Sort::Name, t!("Alphabetical")), (Sort::Added, t!("Date Added to Library")), (Sort::Recent, t!("Last Played")), (Sort::Playtime, t!("Hours Played")), (Sort::Size, t!("Size on Disk"))];
        let current = sorts.iter().find(|s| s.0 == self.sort).map(|s| s.1).unwrap_or_default();
        let width = ui.painter().layout_no_wrap(current.to_string(), font(t, &t.components.sort, 13.0), t.text).size().x + t.px(29.0);
        let at = Rect::from_min_size(pos2(label.right() + t.px(7.0), y - t.px(10.5)), vec2(width, t.px(21.0)));
        let d = dropdown(ui, t, "sort", at, current, 13.0);
        menu(t, &d, |ui| {
            for (sort, label) in sorts {
                if item(ui, t, label) {
                    self.sort = sort;
                }
            }
        });
        let open = !self.collapsed.contains("home:all");
        let fold = pos2(row.right() - t.px(RIGHT + 4.0), y);
        ui.painter().hline(at.right() + t.px(8.0)..=fold.x - t.px(19.0), y, egui::Stroke::new(1.0, t.text_dim.gamma_multiply(0.2)));
        ui.painter().circle_filled(fold, t.px(11.0), t.overlay_light(0));
        let r = plain_icon(ui, "fold", fold, t.px(24.0), if open { icons::CARET_DOUBLE_UP } else { icons::CARET_DOWN }, t.px(13.0), |h| w::mix(t.text_dim, t.text, h));
        if r.on_hover_text(if open { t!("Hide") } else { t!("Show") }).on_hover_cursor(CursorIcon::PointingHand).clicked() && !self.collapsed.remove("home:all") {
            self.collapsed.insert("home:all".into());
        }
        if !open {
            return;
        }
        if games.is_empty() {
            ui.add_space(t.px(20.0));
            if state.apps.is_none() {
                w::loading(ui, t, t!("Loading your library…"));
            } else {
                w::empty(ui, t, icons::SEARCH, t!("No games match"), t!("Try a different search or filter."));
            }
            return;
        }
        let (size, cols, gap) = self.covers(ui, t);
        let row_gap = t.px(24.0);
        let row_stride = size.y + ui.spacing().item_spacing.y + row_gap;
        let rows: Vec<&[Entry]> = games.chunks(cols).collect();
        let clip = ui.clip_rect();
        let start_y = ui.cursor().top();
        let preload_margin = clip.height().max(t.px(400.0));
        let first_vis = (((clip.top() - preload_margin - start_y) / row_stride).floor() as isize).max(0) as usize;
        let last_vis = (((clip.bottom() + preload_margin - start_y) / row_stride).ceil() as isize).max(0) as usize;
        let first_vis = first_vis.min(rows.len());
        let last_vis = last_vis.min(rows.len());
        if first_vis > 0 {
            ui.add_space(first_vis as f32 * row_stride);
        }
        for row in &rows[first_vis..last_vis] {
            self.cover_row(ui, t, ctx, row, size, gap, Some(self.sort));
            ui.add_space(row_gap);
        }
        let after = rows.len().saturating_sub(last_vis);
        if after > 0 {
            ui.add_space(after as f32 * row_stride);
        }
    }

    fn client_sort(&self, games: &mut [Entry]) {
        games.sort_by_cached_key(|e| e.name.to_lowercase());
        match self.sort {
            Sort::Name => {}
            Sort::Added => games.sort_by_key(|e| std::cmp::Reverse(e.owned.map(|o| o.added))),
            Sort::Recent => games.sort_by_cached_key(|e| std::cmp::Reverse(self.last_played(e))),
            Sort::Playtime => games.sort_by_cached_key(|e| std::cmp::Reverse(self.minutes_played(e))),
            Sort::Size => games.sort_by_key(|e| std::cmp::Reverse(e.installed.map(|g| g.size_on_disk))),
        }
    }

    /// Covers side by side; `sort` puts what they're sorted by on each.
    #[allow(clippy::too_many_arguments)]
    fn cover_row(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx, games: &[Entry], size: Vec2, gap: f32, sort: Option<Sort>) {
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), size.y), Sense::hover());
        let place = |i: usize| Rect::from_min_size(row.min + vec2(t.px(LEFT) + i as f32 * (size.x + gap), 0.0), size);
        if !ui.is_rect_visible(row.expand(t.px(12.0))) {
            let near = if w::nearly_visible(ui, row) { games } else { &[] };
            for (i, e) in near.iter().enumerate() {
                w::preload(ui, place(i), &[&shortcuts::capsule(e.app_id), &shortcuts::header(e.app_id)]);
            }
            return;
        }
        for (i, e) in games.iter().enumerate() {
            let at = place(i);
            let value = match sort {
                Some(Sort::Added) => e.owned.map(|o| o.added).filter(|d| *d > 0).map(ui::date),
                Some(Sort::Recent) => self.last_played(e).map(ui::date),
                Some(Sort::Playtime) => self.minutes_played(e).filter(|m| *m > 0).map(ui::playtime),
                Some(Sort::Size) => e.installed.map(|g| ui::bytes(g.size_on_disk)),
                _ => None,
            };
            self.cover(ui, t, ctx, e, at, value);
        }
    }

    fn cover(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx, e: &Entry, at: Rect, value: Option<String>) {
        let id = e.app_id;
        let r = ui.interact(at, ui.scope_id().with(("cover", id)), Sense::click());
        let hover = ui.ctx().animate_bool_with_time(r.id.with("hover"), r.hovered(), 0.15);
        let c = &t.components.game_card;
        let radius = t.radius_of(c);
        let rect = at.expand(t.px(3.0) * hover);
        // A soft shadow under the picture, deeper under the pointer.
        ui.painter().add(egui::Shadow { offset: [0, t.px(3.0) as i8], blur: t.px(8.0 + 6.0 * hover) as u8, spread: 0, color: t.overlay_dark(1) }.as_shape(rect, radius));
        if !w::paint_tile_art(ui, t, rect, &shortcuts::capsule(id), &shortcuts::header(id), radius) {
            w::placeholder(ui, t, rect, e.name, radius);
        }
        if hover > 0.0 {
            ui.painter().rect_filled(rect, radius, t.overlay_light(0).gamma_multiply(hover));
        }
        let played = self.last_played(e);
        if e.owned.is_some_and(|o| o.added > 0 && super::now().saturating_sub(o.added) < NEW_FOR) && played.is_none() {
            let g = ui.painter().layout_no_wrap(t!("New to library").to_uppercase(), w::font_bold(t.px(10.5)), t.on_accent);
            let tag = Rect::from_min_size(pos2(rect.center().x - g.size().x / 2.0 - t.px(12.0), rect.top() - t.px(3.0)), vec2(g.size().x + t.px(24.0), t.px(24.0)));
            ui.painter().rect_filled(tag, CornerRadius::ZERO, t.accent);
            ui.painter().galley(tag.center() - g.size() / 2.0, g, t.on_accent);
        }
        if let Some(value) = value {
            let g = ui.painter().layout_no_wrap(value, w::font_semibold(t.px(12.0)), t.text);
            let tag = Rect::from_center_size(pos2(rect.center().x, rect.bottom() - t.px(6.0)), vec2(g.size().x + t.px(24.0), t.px(20.0)));
            ui.painter().rect_filled(tag, CornerRadius::same(2), t.surface_hover);
            ui.painter().galley(tag.center() - g.size() / 2.0, g, t.text);
        }
        let running = ctx.state.playing == Some(id);
        self.game_menu(t, &r, id, e.installed.is_some(), running);
        let r = r.on_hover_cursor(CursorIcon::PointingHand).on_hover_ui(|ui| cover_tip(ui, t, e, played, self.minutes_played(e)));
        if r.clicked() {
            self.selected = Some(id);
        }
    }

    /// Whether the page shows the client's home (not a game or a tab).
    pub(super) fn on_client_home(&self, t: &Theme) -> bool {
        t.is_client(ui::theme::Area::Library) && self.selected.is_none() && self.tab == Tab::Home
    }
}

/// What shows beside a cover under the pointer: the game's name, its
/// picture and how long you've played it.
fn cover_tip(ui: &mut Ui, t: &Theme, e: &Entry, played: Option<u64>, minutes: Option<u64>) {
    let width = t.px(270.0);
    ui.set_width(width);
    ui.spacing_mut().item_spacing.y = t.px(6.0);
    ui.label(w::text_medium(e.name, t.px(16.0), t.text));
    let (img, _) = ui.allocate_exact_size(vec2(width, (width * 215.0 / 460.0).round()), Sense::hover());
    w::image_or_title(ui, t, img, &shortcuts::header(e.app_id), e.name, CornerRadius::ZERO);
    ui.label(w::text_semibold(t!("Time played").to_uppercase(), t.px(11.0), t.text_dim));
    let total = minutes.filter(|m| *m > 0).map(ui::playtime).unwrap_or_else(|| t!("Not played yet").to_string());
    let mut lines = vec![(t!("Total"), total)];
    if let Some(at) = played {
        lines.push((t!("Last played"), ui::date(at)));
    }
    for (label, value) in lines {
        ui.label(w::text(format!("{label}: {value}"), t.px(13.0), t.text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Collection;

    fn state() -> client::State {
        let apps = [(1, "Beta"), (2, "alpha"), (3, "Delta"), (4, "Echo")].into_iter().map(|(app_id, name)| {
            (app_id, model::OwnedApp { app_id, name: name.into(), kind: "game".into(), ..Default::default() })
        });
        client::State { apps: Some(apps.collect()), ..Default::default() }
    }

    #[test]
    fn overlapping_collections_keep_their_order_and_stay_out_of_uncategorized() {
        let (state, local) = (state(), local::LocalState::default());
        let mut lib = Library::default();
        lib.favorites = [1, 2].into();
        lib.collections.push(Collection { name: "Test".into(), games: [1, 3].into(), ..Default::default() });
        let ids = |lib: &Library| {
            lib.list_rows(&state, &local)
                .into_iter()
                .filter_map(|row| match row {
                    Row::Game(e) => Some(e.app_id),
                    Row::Head { .. } => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&lib), [2, 1, 1, 3, 4]);
        lib.side_reversed = true;
        assert_eq!(ids(&lib), [1, 2, 3, 1, 4]);
        lib.collapsed.insert("side:favorite".into());
        assert_eq!(ids(&lib), [3, 1, 4]);
    }

    #[test]
    fn recent_shelf_skips_hidden_and_missing_games_and_keeps_history_order() {
        let (state, local) = (state(), local::LocalState::default());
        let mut lib = Library::default();
        lib.hidden.insert(2);
        let (_, _, games) = lib.shelf(&state, &local, &[3, 2, 99, 1], "recent").unwrap();
        assert_eq!(games.iter().map(|e| e.app_id).collect::<Vec<_>>(), [3, 1]);
    }

    #[test]
    fn client_sorts_by_account_history_with_alphabetical_ties() {
        let (mut state, local) = (state(), local::LocalState::default());
        let mut lib = Library::default();
        let game = |app_id, minutes, last| model::PlayerGame { app_id, playtime_minutes: minutes, last_played: Some(last), ..Default::default() };
        state.player_games.insert(state.steam_id, Ok(vec![game(1, 20, 30), game(2, 20, 10), game(3, 5, 30)]));
        lib.refresh_play_history(&state);
        let mut games = lib.filtered_in(&state, &local, Filter::All);
        lib.sort = Sort::Playtime;
        lib.client_sort(&mut games);
        assert_eq!(games.iter().map(|e| e.app_id).collect::<Vec<_>>(), [2, 1, 3, 4]);
        lib.sort = Sort::Recent;
        lib.client_sort(&mut games);
        assert_eq!(games.iter().map(|e| e.app_id).collect::<Vec<_>>(), [1, 3, 2, 4]);
    }
}
