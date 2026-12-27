//! The store laid out like the official client's (`[layout.areas]`
//! `store = "client"`): the menu bar with the search above every page, and
//! the front page: the sale's artwork while there is one, three tall
//! capsules at a time, offers, categories and the tabbed list with a
//! preview beside it. Sizes are the client's own pixels ([`Theme::px`]).

use super::home::CATEGORIES;
use super::{Load, Store, View};
use crate::client_look::{boxed, item, line, line_of_text, menu, text_link};
use client::Command;
use egui::{Align2, Color32, CornerRadius, CursorIcon, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2};
use extensions::Ctx;
use i18n::t;
use model::{AppId, art};
use store::search::Search;
use store::{Item, SaleArt, Section};
use ui::theme::Interact;
use ui::{Theme, icons, widgets as w};

/// The menu bar's height and the width of the column under it.
const BAR: f32 = 46.0;
const COLUMN: f32 = 1200.0;
/// The space between capsules.
const GAP: f32 = 16.0;

/// Where a row of the menu bar leads.
#[derive(Clone)]
enum Go {
    View(View),
    Tag(u32),
    /// A page only the website has.
    Web(&'static str),
    Page(&'static str, &'static str),
}

/// A menu of the bar; `None` is a line between its rows.
type Menu = (&'static str, Vec<Option<(String, Go)>>);

/// The column in the middle of `r`, or all of it with a margin when it's
/// narrower.
pub(super) fn column(t: &Theme, r: Rect) -> Rect {
    let width = t.px(COLUMN).min(r.width() - t.px(100.0)).max(t.px(200.0));
    Rect::from_min_size(pos2((r.center().x - width / 2.0).round(), r.top()), vec2(width, r.height()))
}

impl Store {
    // ---------- the menu bar ----------

    fn client_menus(&mut self, signed_in: bool) -> Vec<Menu> {
        let row = |label: &str, go: Go| Some((label.to_string(), go));
        let mut browse = vec![row(t!("All Products"), Go::View(View::Products(Search::default().to_query()))), None];
        if let Some(Ok((_, sections))) = self.front_data() {
            browse.extend(sections.iter().map(|s| Some((i18n::tr_dyn(&s.title).to_string(), Go::View(View::Section(s.id.clone()))))));
            browse.push(None);
        }
        browse.extend([row(t!("Points Shop"), Go::View(View::Points)), row(t!("Cart"), Go::View(View::Cart)), row(t!("Store preferences"), Go::Page("settings", "store"))]);
        let mut for_you = Vec::new();
        if signed_in {
            for_you.extend([row(t!("Discovery queue"), Go::View(View::Discovery(0))), row(t!("Discover"), Go::View(View::Discover))]);
        }
        for_you.push(row(t!("Curators"), Go::View(View::Curators)));
        let mut tags = |list: &[(u32, &str)]| -> Vec<Option<(String, Go)>> { list.iter().map(|(id, name)| Some((self.tag_name(*id).unwrap_or_else(|| name.to_string()), Go::Tag(*id)))).collect() };
        let categories = tags(&CATEGORIES.iter().map(|c| (c.0, c.2)).collect::<Vec<_>>());
        let play = tags(&[(4182, "Singleplayer"), (3859, "Multiplayer"), (1685, "Co-op"), (3843, "Online Co-Op"), (3841, "Local Co-Op"), (10816, "Split Screen"), (128, "Massively Multiplayer"), (7481, "Controller"), (21978, "VR")]);
        let mut special = tags(&[(113, "Free to Play"), (493, "Early Access"), (8013, "Software"), (7948, "Soundtrack")]);
        special.extend([None, row(t!("Demos"), Go::Web("https://store.steampowered.com/demos/")), row(t!("Gift cards"), Go::Web("https://store.steampowered.com/digitalgiftcards/"))]);
        let hardware = vec![
            row("Steam Deck", Go::Web("https://store.steampowered.com/hardware/steamdeck")),
            row("Steam Machine", Go::Web("https://store.steampowered.com/hardware/steammachine")),
            row("Steam Frame", Go::Web("https://store.steampowered.com/hardware/steamframe")),
            row("Steam Controller", Go::Web("https://store.steampowered.com/hardware/steamcontroller")),
        ];
        vec![(t!("Browse|store"), browse), (t!("Recommendations"), for_you), (t!("Categories"), categories), (t!("Hardware"), hardware), (t!("Ways to Play"), play), (t!("Special Sections"), special)]
    }

    pub(super) fn client_bar(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx) {
        // The page starts right under it.
        let between = std::mem::replace(&mut ui.spacing_mut().item_spacing.y, 0.0);
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(BAR)), Sense::hover());
        ui.spacing_mut().item_spacing.y = between;
        let c = &t.components.page_bar;
        w::paint_fill(ui, t, bar, CornerRadius::ZERO, &t.look(c, Default::default()).fill);
        let col = column(t, bar);
        let y = bar.center().y;
        let signed_in = ctx.state.steam_id != 0;
        let mut menus = self.client_menus(signed_in);
        let font = w::font_medium(t.px(13.0));

        // Measure the right-hand Wishlist / Cart links first so we know how
        // much width is left for the menus + search bar in every language.
        let cart = ctx.state.cart.as_ref().map(|c| c.len()).unwrap_or(0);
        let wished = ctx.state.wishlist.as_ref().map(|w| w.len()).unwrap_or(0);
        let lists: Vec<_> = [(cart > 0 || !signed_in, icons::CART, t!("Cart"), cart, View::Cart), (signed_in, icons::STAR, t!("Wishlist"), wished, View::Wishlist)]
            .into_iter()
            .filter(|l| l.0)
            .collect();
        let lists_w: f32 = lists
            .iter()
            .map(|(_, _, label, n, _)| {
                let count = if *n > 0 { n.to_string() } else { String::new() };
                let cw = ui.painter().layout_no_wrap(count, w::font(t.px(11.0)), t.text).size().x;
                let lw = ui.painter().layout_no_wrap(label.to_string(), font.clone(), t.text).size().x;
                lw + cw + t.px(5.0 + 44.0)
            })
            .sum();

        // Dynamically fold trailing menus into "More" whenever all labels +
        // Wishlist/Cart + a usable search box wouldn't fit (fixes Russian &
        // other long translations at default window width).
        let menu_gap = t.px(28.0);
        let menu_w = |ui: &Ui, label: &str| ui.painter().layout_no_wrap(label.to_string(), font.clone(), t.text).size().x + menu_gap;
        let min_search = t.px(200.0);
        let avail_menus = (col.width() - lists_w - min_search - t.px(16.0)).max(t.px(120.0));
        let total_w: f32 = menus.iter().map(|(l, _)| menu_w(ui, l)).sum();
        if total_w > avail_menus && menus.len() > 2 {
            let more_w = menu_w(ui, t!("More"));
            let mut keep = menus.len();
            while keep > 1 {
                let used: f32 = menus[..keep].iter().map(|(l, _)| menu_w(ui, l)).sum();
                if used + more_w <= avail_menus {
                    break;
                }
                keep -= 1;
            }
            keep = keep.max(1);
            let mut rest = Vec::new();
            for (_, rows) in menus.drain(keep..) {
                if !rest.is_empty() {
                    rest.push(None);
                }
                rest.extend(rows);
            }
            menus.push((t!("More"), rest));
        }

        let mut go = None;
        let mut x = col.left() + t.px(2.0);
        for (label, rows) in &menus {
            let r = text_link(ui, &format!("store-{label}"), pos2(x, y), label, font.clone(), vec2(t.px(8.0), t.px(13.0)), |h| w::mix(t.text, t.on_accent, 0.5 + h * 0.5));
            w::icon_centered(ui.painter(), pos2(r.rect.right() + t.px(11.0), y), icons::CARET_DOWN, t.px(11.0), t.text);
            menu(t, &r, |ui| {
                for row in rows {
                    match row {
                        None => line(ui, t),
                        Some((label, to)) => {
                            if item(ui, t, label) {
                                go = Some(to.clone());
                            }
                        }
                    }
                }
            });
            x = r.rect.right() + menu_gap;
        }

        // The wishlist and, with something in it, the cart at the right end.
        let mut right = col.right() - t.px(6.0);
        for (_, icon, label, n, view) in lists {
            let count = if n > 0 { n.to_string() } else { String::new() };
            let count = ui.painter().layout_no_wrap(count, w::font(t.px(11.0)), t.text);
            let width = ui.painter().layout_no_wrap(label.to_string(), font.clone(), t.text).size().x;
            let left = right - count.size().x - t.px(5.0) - width;
            text_link(ui, &format!("store-{label}"), pos2(left, y), label, font.clone(), vec2(t.px(20.0), t.px(13.0)), |h| w::mix(t.text, t.on_accent, 0.5 + h * 0.5)).clicked().then(|| go = Some(Go::View(view)));
            if icon == icons::STAR {
                star(ui, pos2(left - t.px(12.0), y), t.px(7.5), t.on_accent);
            } else {
                w::icon_centered(ui.painter(), pos2(left - t.px(12.0), y), icon, t.px(15.0), t.on_accent);
            }
            ui.painter().galley(pos2(right - count.size().x, y - count.size().y / 2.0), count, t.text);
            right = left - t.px(44.0);
        }

        // The search between them (always fits thanks to dynamic folding above).
        let left = x + t.px(4.0);
        let max_right = right.max(left + t.px(120.0)).min(col.right());
        let field = Rect::from_min_max(pos2(left.max(max_right - t.px(384.0)), bar.top() + t.px(6.0)), pos2(max_right, bar.top() + t.px(40.0)));
        if field.width() > t.px(90.0) {
            let mut c = ui.new_child(UiBuilder::new().max_rect(field));
            self.search_box(&mut c, t, ctx, field.width());
        }
        match go {
            Some(Go::View(v)) => self.open(v),
            Some(Go::Tag(tag)) => self.open_tag(tag),
            Some(Go::Web(url)) => {
                crate::links::open_http(url);
            }
            Some(Go::Page(page, arg)) => ctx.navigate(page, Some(arg.into())),
            None => {}
        }
    }

    /// The bar's search field with the blue button at its end. Clicking the
    /// button searches for what's typed, or shows every product.
    pub(super) fn client_search_field(&mut self, ui: &mut Ui, t: &Theme) -> egui::Response {
        let rect = ui.max_rect();
        let button = rect.with_min_x(rect.right() - rect.height());
        let field = rect.with_max_x(button.left());
        ui.painter().rect_filled(field, CornerRadius::ZERO, t.text.gamma_multiply(0.16));
        ui.painter().rect_stroke(field, CornerRadius::ZERO, Stroke::new(1.0, t.text.gamma_multiply(0.18)), StrokeKind::Inside);
        let hint = egui::RichText::new(t!("Search the store")).font(w::font(t.px(13.0))).color(t.text).italics();
        let edit = egui::TextEdit::singleline(&mut self.bar_query).frame(egui::Frame::NONE).font(w::font(t.px(13.0))).text_color(t.on_accent).hint_text(hint).align(Align2::LEFT_CENTER).margin(egui::Margin::ZERO);
        let mut r = ui.put(field.shrink2(vec2(t.px(10.0), 2.0)), edit);
        let (b, _) = boxed(ui, t, "store-search", button, &t.components.button_primary, false);
        w::icon_centered(ui.painter(), button.center(), icons::SEARCH, t.px(18.0), t.on_accent);
        let q = self.bar_query.trim().to_string();
        if b.clicked() {
            self.start_search(q);
        }
        r.rect = rect;
        r
    }

    // ---------- the front page ----------

    fn sale_art(&mut self) -> Option<SaleArt> {
        if self.sale.is_none() {
            let api = self.api.clone();
            self.sale = Some(self.fetch(async move { api.sale_art().await }));
        }
        match &*self.sale.as_ref()?.lock().unwrap() {
            Load::Ready(art) => art.clone(),
            _ => None,
        }
    }

    pub(super) fn client_home(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx) {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let page = ui.available_rect_before_wrap();
        let behind = ui.painter().add(egui::Shape::Noop);
        let sale = self.sale_art();
        if let Some(art) = &sale {
            // The pattern under everything, the banner over it at the top.
            let seen = ui.clip_rect();
            if let Some(url) = &art.pattern {
                ui.painter().set(behind, egui::Shape::Vec(w::tiled(ui, Rect::from_min_max(page.min, pos2(page.right(), seen.bottom())), seen, url)));
            }
            w::paint_cover(ui, Rect::from_min_size(page.min, vec2(page.width(), t.px(616.0))), &art.banner, CornerRadius::ZERO);
            ui.add_space(t.px(465.0));
        } else {
            ui.add_space(t.px(28.0));
        }
        let data = match self.front_data() {
            None => {
                let r = ui.allocate_exact_size(vec2(ui.available_width(), t.px(620.0)), Sense::hover()).0;
                w::skeleton(ui, t, column(t, r), CornerRadius::ZERO);
                return;
            }
            Some(Err(e)) => {
                w::empty(ui, t, icons::WARNING, t!("The store didn't load"), &e);
                if ui.vertical_centered(|ui| w::button(ui, t, Some(icons::REFRESH), t!("Try again"), w::Kind::Secondary, w::Size::Md).clicked()).inner {
                    self.front = None;
                }
                return;
            }
            Some(Ok(d)) => d,
        };
        let (mut featured, mut sections) = data;
        featured.retain(|i| self.safe(i.app_id) == Some(true));
        for s in &mut sections {
            s.items.retain(|i| self.safe(i.app_id) != Some(false));
        }
        if sale.is_none() {
            heading(ui, t, t!("Featured & recommended"), None);
        }
        self.client_capsules(ui, t, ctx, "client-featured", &featured, true);
        ui.add_space(t.px(44.0));
        if let Some(s) = sections.iter().find(|s| s.id == "specials") {
            if heading(ui, t, &i18n::tr_dyn(&s.title), Some(t!("Browse more"))) {
                self.open(View::Section(s.id.clone()));
            }
            self.client_capsules(ui, t, ctx, "client-specials", &s.items.clone(), false);
            ui.add_space(t.px(44.0));
        }
        if heading(ui, t, t!("Browse by category"), Some(t!("Browse more"))) {
            self.open(View::Browse);
        }
        self.client_categories(ui, t);
        ui.add_space(t.px(44.0));
        self.client_list(ui, t, ctx, &sections);
        ui.add_space(t.px(80.0));
    }

    /// Games three at a time with the big arrows beside them: tall pictures
    /// (`tall`) or the store's wide ones, the price under each.
    fn client_capsules(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, key: &str, items: &[Item], tall: bool) {
        let col_w = column(t, ui.available_rect_before_wrap()).width();
        let per = if col_w < t.px(640.0) { 2 } else { 3 };
        let width = ((col_w - t.px(GAP) * (per as f32 - 1.0)) / per as f32).floor();
        let img_h = (width * if tall { 448.0 / 374.0 } else { 215.0 / 460.0 }).round();
        let strip = t.px(38.0);
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), img_h + strip), Sense::hover());
        let col = column(t, row);
        let pages = items.len().div_ceil(per).max(1);
        let page = self.shelf_page.get(key).copied().unwrap_or(0).min(pages - 1);
        let wishlist = ctx.state.wishlist.clone().unwrap_or_default();
        for i in 0..per {
            let rect = Rect::from_min_size(pos2(col.left() + (width + t.px(GAP)) * i as f32, row.top()), vec2(width, row.height()));
            let img = rect.with_max_y(rect.top() + img_h);
            let Some(it) = items.get(page * per + i) else {
                if items.is_empty() {
                    w::skeleton(ui, t, img, CornerRadius::ZERO);
                }
                continue;
            };
            if self.safe(it.app_id).is_none() {
                w::skeleton(ui, t, img, CornerRadius::ZERO);
                continue;
            }
            let c = &t.components.store_card;
            let r = ui.interact(rect, ui.scope_id().with((key, it.app_id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            let look = t.look(c, w::interact(ui, &r, false));
            w::paint_box(ui, t, rect, c, &look, 0.0);
            let drawn = if tall {
                match self.browse_info(it.app_id) {
                    Some(info) => w::paint_cover_first(ui, img, &[info.upright.as_deref().unwrap_or_default(), &art::capsule(it.app_id), &it.header], CornerRadius::ZERO),
                    None => false,
                }
            } else {
                w::paint_cover_first(ui, img, &[&it.header, &art::header(it.app_id)], CornerRadius::ZERO)
            };
            if !drawn {
                w::skeleton(ui, t, img, CornerRadius::ZERO);
            }
            self.micro(ui, it.app_id, if tall { img.with_min_y(img.bottom() - width * 9.0 / 16.0) } else { img }, CornerRadius::ZERO, r.hovered());
            let owned = self.owned.contains(&it.app_id);
            if owned {
                flag(ui, t, img, t!("In library"), t.play, false);
            } else if wishlist.iter().any(|(a, _)| *a == it.app_id) {
                flag(ui, t, img, t!("On wishlist"), t.accent, true);
            }
            let y = img.bottom() + strip / 2.0;
            let used = price(ui, t, pos2(rect.right(), y), strip, it);
            line_of_text(ui, pos2(rect.left() + t.px(12.0), y), &it.name, w::font_medium(t.px(14.0)), look.text, width - used - t.px(24.0));
            let wished = wishlist.iter().any(|(a, _)| *a == it.app_id);
            if ctx.state.steam_id != 0 && !owned {
                r.context_menu(|ui| {
                    if item(ui, t, if wished { t!("Remove from wishlist") } else { t!("Add to wishlist") }) {
                        ctx.send(if wished { Command::WishlistRemove { app_id: it.app_id } } else { Command::WishlistAdd { app_id: it.app_id } });
                    }
                });
            }
            if r.clicked() {
                self.open(View::App(it.app_id));
            }
        }
        let mut turn = arrows(ui, t, col, img_h, key, pages);
        ui.add_space(t.px(16.0));
        let dots = ui.allocate_exact_size(vec2(ui.available_width(), t.px(12.0)), Sense::hover()).0;
        if let Some(p) = pager(ui, t, dots, key, pages, page) {
            turn = p as i32 - page as i32;
        }
        if turn != 0 {
            self.shelf_page.insert(key.into(), (page as i32 + turn).rem_euclid(pages as i32) as usize);
        }
    }

    /// Steam's category pictures, four at a time, with their names on them.
    fn client_categories(&mut self, ui: &mut Ui, t: &Theme) {
        const KEY: &str = "client-categories";
        let col_w = column(t, ui.available_rect_before_wrap()).width();
        let per = if col_w < t.px(800.0) { 3 } else { 4 };
        let gap = t.px(10.0);
        let width = ((col_w - gap * (per as f32 - 1.0)) / per as f32).floor();
        let height = (width * 0.56).round();
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        let col = column(t, row);
        let pages = CATEGORIES.len().div_ceil(per);
        let page = self.shelf_page.get(KEY).copied().unwrap_or(0).min(pages - 1);
        let mut picked = None;
        for (i, (tag, slug, english)) in CATEGORIES.iter().skip(page * per).take(per).enumerate() {
            let r = Rect::from_min_size(pos2(col.left() + (width + gap) * i as f32, row.top()), vec2(width, height));
            let resp = ui.interact(r, ui.scope_id().with((KEY, tag)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            let url = self.category_picture(slug);
            w::image_or_skeleton(ui, t, r, &url, CornerRadius::ZERO);
            let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.12);
            let shade = w::mix(t.bg, t.accent_2, 0.35);
            w::gradient(ui.painter(), r.with_min_y(r.top() + height * 0.3), shade.gamma_multiply(0.0), shade.gamma_multiply(0.95 - hover * 0.3), false);
            let name = self.tag_name(*tag).unwrap_or_else(|| english.to_string()).to_uppercase();
            ui.painter().text(pos2(r.center().x, r.bottom() - t.px(20.0)), Align2::CENTER_CENTER, name, w::font_bold(t.px(17.0)), t.on_accent);
            if resp.clicked() {
                picked = Some(*tag);
            }
        }
        let mut turn = arrows(ui, t, col, height, KEY, pages);
        ui.add_space(t.px(16.0));
        let dots = ui.allocate_exact_size(vec2(ui.available_width(), t.px(12.0)), Sense::hover()).0;
        if let Some(p) = pager(ui, t, dots, KEY, pages, page) {
            turn = p as i32 - page as i32;
        }
        if turn != 0 {
            self.shelf_page.insert(KEY.into(), (page as i32 + turn).rem_euclid(pages as i32) as usize);
        }
        if let Some(tag) = picked {
            self.open_tag(tag);
        }
    }

    /// The store's lists as tabs over one list; the game under the pointer
    /// is shown in more detail beside it.
    fn client_list(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, sections: &[Section]) {
        const TAB: &str = "client-tab";
        const ROW: f32 = 69.0;
        if sections.is_empty() {
            return;
        }
        let tab = self.shelf_page.get(TAB).copied().unwrap_or(0).min(sections.len() - 1);
        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(34.0)), Sense::hover());
        let col = column(t, head);
        let panel = &t.components.store_card;
        let rest = t.look(panel, Default::default());
        let mut x = col.left();
        for (i, s) in sections.iter().enumerate() {
            let g = ui.painter().layout_no_wrap(i18n::tr_dyn(&s.title).to_string(), w::font_medium(t.px(13.0)), Color32::PLACEHOLDER);
            let r = Rect::from_min_size(pos2(x, head.top()), vec2(g.size().x + t.px(24.0), head.height()));
            let resp = ui.interact(r, ui.scope_id().with((TAB, i)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            if i == tab {
                w::paint_fill(ui, t, r, CornerRadius::ZERO, &rest.fill);
            }
            ui.painter().galley(r.center() - g.size() / 2.0, g, if i == tab || resp.hovered() { t.on_accent } else { t.accent });
            if resp.clicked() {
                self.shelf_page.insert(TAB.into(), i);
            }
            x = r.right() + t.px(2.0);
        }
        let section = &sections[tab];
        let items: Vec<Item> = section.items.iter().take(10).cloned().collect();
        let pick_id = ui.scope_id().with("client-pick");
        let pick = ui.data(|d| d.get_temp::<AppId>(pick_id)).filter(|p| items.iter().any(|i| i.app_id == *p)).or(items.first().map(|i| i.app_id));
        let side = if col.width() < t.px(900.0) { 0.0 } else { t.px(380.0) };
        let pitch = t.px(ROW + 5.0);
        let pad = t.px(8.0);
        let (block, _) = ui.allocate_exact_size(vec2(ui.available_width(), pitch * items.len() as f32 + pad * 2.0), Sense::hover());
        let block = column(t, block);
        w::paint_fill(ui, t, block, CornerRadius::ZERO, &rest.fill);
        let on = t.look(panel, Interact { selected: true, ..Default::default() });
        for (i, it) in items.iter().enumerate() {
            let r = Rect::from_min_size(pos2(block.left() + pad, block.top() + pad + pitch * i as f32), vec2(block.width() - side - pad * 2.0, t.px(ROW)));
            let img = Rect::from_min_size(r.min, vec2(t.px(ROW * 460.0 / 215.0), r.height()));
            if !ui.is_rect_visible(r) {
                if w::nearly_visible(ui, r) && self.safe(it.app_id).is_some() {
                    w::preload(ui, img, &[&it.header]);
                }
                continue;
            }
            if self.safe(it.app_id).is_none() {
                w::skeleton(ui, t, r, CornerRadius::ZERO);
                continue;
            }
            let resp = ui.interact(r, ui.scope_id().with(("client-row", it.app_id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            if resp.hovered() {
                ui.data_mut(|d| d.insert_temp(pick_id, it.app_id));
            }
            let picked = pick == Some(it.app_id) && side > 0.0;
            if picked {
                // It runs into the preview beside it.
                w::paint_fill(ui, t, r.with_max_x(block.right() - side), CornerRadius::ZERO, &on.fill);
            } else {
                ui.painter().rect_filled(r, CornerRadius::ZERO, t.overlay_dark(1));
            }
            let (text, dim) = if picked { (on.text, on.text.gamma_multiply(0.75)) } else { (rest.text, t.text_dim) };
            w::image_or_title(ui, t, img, &it.header, &it.name, CornerRadius::ZERO);
            if self.owned.contains(&it.app_id) {
                flag(ui, t, img, t!("In library"), t.play, false);
            }
            let used = price(ui, t, pos2(r.right() - t.px(12.0), r.center().y), t.px(34.0), it);
            let left = img.right() + t.px(12.0);
            let room = r.right() - left - used - t.px(30.0);
            line_of_text(ui, pos2(left, r.top() + t.px(20.0)), &it.name, w::font_medium(t.px(15.0)), text, room);
            let mut x = left;
            if it.windows {
                w::icon_centered(ui.painter(), pos2(x + t.px(6.0), r.top() + t.px(41.0)), icons::WINDOWS, t.px(13.0), dim);
                x += t.px(20.0);
            }
            let tags = self.top_tags(it.app_id, &[], 4);
            line_of_text(ui, pos2(x, r.top() + t.px(41.0)), &tags.iter().map(|t| t.1.as_str()).collect::<Vec<_>>().join(", "), w::font(t.px(12.0)), dim, room);
            if resp.clicked() {
                self.open(View::App(it.app_id));
            }
        }
        if side > 0.0 && let Some(it) = pick.and_then(|p| items.iter().find(|i| i.app_id == p)) {
            let r = block.with_min_x(block.right() - side);
            self.client_preview(ui, t, r, it, &on);
        }
        ui.add_space(t.px(12.0));
        let (more, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(30.0)), Sense::hover());
        let more = column(t, more);
        line_of_text(ui, pos2(more.left(), more.center().y), &format!("{}:", t!("See more")), w::font(t.px(13.0)), t.text_dim, t.px(200.0));
        if text_link(ui, "client-more", pos2(more.left() + t.px(80.0), more.center().y), &i18n::tr_dyn(&section.title), w::font_medium(t.px(13.0)), vec2(4.0, 6.0), |h| w::mix(t.text, t.accent, h)).clicked() {
            self.open(View::Section(section.id.clone()));
        }
        let _ = ctx;
    }

    /// The picked game: its name, reviews, tags and screenshots.
    fn client_preview(&mut self, ui: &mut Ui, t: &Theme, r: Rect, it: &Item, look: &ui::theme::Look) {
        w::paint_fill(ui, t, r, CornerRadius::ZERO, &look.fill);
        let inner = r.shrink(t.px(16.0));
        let mut y = inner.top() + t.px(12.0);
        line_of_text(ui, pos2(inner.left(), y), &it.name, w::font_medium(t.px(20.0)), look.text, inner.width());
        y += t.px(26.0);
        if let Some(v) = self.browse_info(it.app_id).and_then(|i| i.reviews) {
            let note = format!("{}  {} ({})", t!("Overall user reviews:"), i18n::tr_dyn(&v.label), super::thousands(v.count));
            let band = Rect::from_min_size(pos2(inner.left(), y - t.px(4.0)), vec2(inner.width(), t.px(28.0)));
            ui.painter().rect_filled(band, CornerRadius::ZERO, look.text.gamma_multiply(0.16));
            line_of_text(ui, band.left_center() + vec2(t.px(8.0), 0.0), &note, w::font_medium(t.px(12.0)), look.text, band.width() - t.px(16.0));
            y = band.bottom() + t.px(8.0);
        }
        let mut x = inner.left();
        let mut picked = None;
        for (id, name) in self.top_tags(it.app_id, &[], 5) {
            let g = ui.painter().layout_no_wrap(name, w::font(t.px(11.0)), Color32::PLACEHOLDER);
            let b = Rect::from_min_size(pos2(x, y), g.size() + vec2(t.px(12.0), t.px(6.0)));
            if b.right() > inner.right() {
                break;
            }
            let resp = ui.interact(b, ui.scope_id().with(("client-preview-tag", id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            ui.painter().rect_filled(b, t.corner_small(), look.text.gamma_multiply(if resp.hovered() { 0.9 } else { 0.7 }));
            ui.painter().galley(b.center() - g.size() / 2.0, g, t.on_accent);
            if resp.clicked() {
                picked = id;
            }
            x = b.right() + t.px(4.0);
        }
        y += t.px(28.0);
        let shot_h = (inner.width() * 9.0 / 16.0).min((inner.bottom() - y - t.px(15.0)) / 4.0);
        let shots = self.details(it.app_id).map(|d| d.screenshots).unwrap_or_default();
        for i in 0..4 {
            let r = Rect::from_min_size(pos2(inner.left(), y + (shot_h + t.px(5.0)) * i as f32), vec2(inner.width(), shot_h));
            if let Some(s) = shots.get(i) {
                w::image_or_skeleton(ui, t, r, &s.thumb, CornerRadius::ZERO);
            }
        }
        if let Some(tag) = picked {
            self.open_tag(tag);
        }
    }
}

/// A part's title over the column, with a button at its right end; true when
/// that was clicked.
fn heading(ui: &mut Ui, t: &Theme, title: &str, more: Option<&str>) -> bool {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.px(38.0)), Sense::hover());
    let col = column(t, row);
    let y = col.top() + t.px(13.0);
    line_of_text(ui, pos2(col.left(), y), &title.to_uppercase(), w::font_semibold(t.px(15.0)), t.on_accent, col.width() * 0.7);
    let Some(more) = more else { return false };
    let g = ui.painter().layout_no_wrap(more.to_uppercase(), w::font_medium(t.px(11.0)), t.text);
    let b = Rect::from_min_max(pos2(col.right() - g.size().x - t.px(20.0), y - t.px(11.0)), pos2(col.right(), y + t.px(11.0)));
    let (r, look) = boxed(ui, t, ("store-more", title), b, &t.components.button_secondary, false);
    ui.painter().galley(b.center() - g.size() / 2.0, g, look.text);
    r.clicked()
}

/// The big arrows outside the column; -1 or 1 when one was clicked.
fn arrows(ui: &mut Ui, t: &Theme, col: Rect, height: f32, key: &str, pages: usize) -> i32 {
    let mut turn = 0;
    if pages < 2 {
        return turn;
    }
    for dir in [-1i32, 1] {
        let x = if dir < 0 { col.left() - t.px(27.0) } else { col.right() + t.px(27.0) };
        let hit = Rect::from_center_size(pos2(x, col.top() + height / 2.0), vec2(t.px(44.0), height.min(t.px(150.0))));
        let r = ui.interact(hit, ui.scope_id().with(("client-arrow", key, dir)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.1);
        if hover > 0.0 {
            ui.painter().rect_filled(hit, t.corner_small(), t.on_accent.gamma_multiply(0.12 * hover));
        }
        let (w2, h2, d) = (t.px(9.0), t.px(20.0), dir as f32);
        let c = hit.center();
        let points = vec![pos2(c.x - w2 * d, c.y - h2), pos2(c.x + w2 * d, c.y), pos2(c.x - w2 * d, c.y + h2)];
        ui.painter().add(egui::Shape::line(points, Stroke::new(t.px(7.0), w::mix(t.text, t.on_accent, hover))));
        if r.clicked() {
            turn = dir;
        }
    }
    turn
}

/// The short bars under a row of capsules, one per page; the one clicked.
fn pager(ui: &mut Ui, t: &Theme, row: Rect, key: &str, pages: usize, page: usize) -> Option<usize> {
    if pages < 2 {
        return None;
    }
    let (w1, gap) = (t.px(18.0), t.px(4.0));
    let mut x = row.center().x - ((w1 + gap) * pages as f32 - gap) / 2.0;
    let mut out = None;
    for i in 0..pages {
        let r = Rect::from_min_size(pos2(x, row.top()), vec2(w1, row.height()));
        let resp = ui.interact(r, ui.scope_id().with(("client-dot", key, i)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let fill = t.on_accent.gamma_multiply(if i == page { 0.6 } else if resp.hovered() { 0.35 } else { 0.2 });
        ui.painter().rect_filled(r, t.corner_small(), fill);
        if resp.clicked() {
            out = Some(i);
        }
        x += w1 + gap;
    }
    out
}

/// "ON WISHLIST" or "IN LIBRARY" at a picture's top left corner.
fn flag(ui: &Ui, t: &Theme, img: Rect, label: &str, color: Color32, starred: bool) {
    let fill = w::mix(color, t.bg, 0.45);
    let g = ui.painter().layout_no_wrap(label.to_uppercase(), w::font_semibold(t.px(10.0)), t.on_accent);
    let left = if starred { t.px(19.0) } else { t.px(6.0) };
    let r = Rect::from_min_size(img.min + vec2(0.0, t.px(5.0)), vec2(left + g.size().x + t.px(6.0), t.px(18.0)));
    ui.painter().rect_filled(r, CornerRadius::ZERO, fill);
    if starred {
        star(ui, pos2(r.left() + t.px(10.0), r.center().y), t.px(5.0), t.on_accent);
    }
    ui.painter().galley(pos2(r.left() + left, r.center().y - g.size().y / 2.0), g, t.on_accent);
}

/// A filled five-pointed star (the icon font only has its outline).
pub(super) fn star(ui: &Ui, c: egui::Pos2, radius: f32, color: Color32) {
    // Inner radius ratio of a classic straight-armed pentagram: cos(72°)/cos(36°).
    let inner = radius * 0.381_966;
    let at = |i: usize| {
        let a = std::f32::consts::PI * (i as f32 / 5.0 - 0.5);
        c + vec2(a.cos(), a.sin()) * if i % 2 == 0 { radius } else { inner }
    };
    let pts: [egui::Pos2; 10] = std::array::from_fn(at);
    // Draw five overlapping convex triangles (one per arm, spanning to the two
    // opposite inner vertices) so egui feathers every outer edge cleanly with
    // exact collinear arms instead of a chunky unfeathered raw mesh.
    for k in 0..5 {
        let tri = vec![pts[k * 2], pts[(k * 2 + 3) % 10], pts[(k * 2 + 7) % 10]];
        ui.painter().add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
    }
}

/// A price as the store writes it, ending at `right`, `height` tall: the
/// discount in its green box, the old price struck out over the new one.
/// Returns how wide it is.
fn price(ui: &Ui, t: &Theme, right: egui::Pos2, height: f32, it: &Item) -> f32 {
    let p = ui.painter();
    let pad = t.px(8.0);
    if it.price.final_.is_none() {
        return 0.0;
    }
    let label = if it.price.final_ == Some(0) { t!("Free").to_string() } else { it.price.label() };
    let old = it.price.original_label();
    let now = p.layout_no_wrap(label, w::font_medium(t.px(if old.is_some() { 14.0 } else { 13.0 })), if old.is_some() { t.price_new } else { t.text });
    let Some(old) = old else {
        let at = pos2(right.x - pad - now.size().x, right.y - now.size().y / 2.0);
        let used = now.size().x + pad * 2.0;
        // On its own block, so it reads on any background.
        p.rect_filled(Rect::from_min_max(pos2(right.x - used, right.y - height / 2.0), pos2(right.x, right.y + height / 2.0)), CornerRadius::ZERO, t.bg.gamma_multiply(0.6));
        p.galley(at, now, t.text);
        return used;
    };
    let old = p.layout_no_wrap(old, w::font(t.px(11.0)), t.price_old);
    let width = old.size().x.max(now.size().x) + pad * 2.0;
    let block = Rect::from_min_max(pos2(right.x - width, right.y - height / 2.0), pos2(right.x, right.y + height / 2.0));
    p.rect_filled(block, CornerRadius::ZERO, w::mix(t.tertiary, t.text_dim, 0.22));
    let at = pos2(block.right() - pad - old.size().x, block.top() + height * 0.29 - old.size().y / 2.0);
    let y = at.y + old.size().y / 2.0;
    p.hline(at.x..=at.x + old.size().x, y, Stroke::new(1.0, t.price_old));
    p.galley(at, old, t.price_old);
    p.galley(pos2(block.right() - pad - now.size().x, block.top() + height * 0.7 - now.size().y / 2.0), now, t.price_new);
    let pct = p.layout_no_wrap(format!("-{}%", it.price.discount), w::font_semibold(t.px(17.0)), t.discount_text);
    let cut = Rect::from_min_max(pos2(block.left() - pct.size().x - t.px(14.0), block.top()), block.left_bottom());
    p.rect_filled(cut, CornerRadius::ZERO, t.discount);
    p.galley(cut.center() - pct.size() / 2.0, pct, t.discount_text);
    block.right() - cut.left()
}
