//! The Steam store, natively: JSON endpoints in, Rust structs out. The UI
//! renders everything itself; no embedded browser.
//!
//! Checkout is the one exception: Steam only takes payments on its website,
//! so "Purchase" opens the store page in the system browser.

pub mod browse;
pub mod gift;
pub mod events;
pub mod itad;
pub mod query;
pub mod search;
pub mod html;
pub mod reviews;
pub mod points;
pub mod offers;
pub mod curators;

use model::AppId;
use serde::Deserialize;
use std::collections::HashMap;

const BASE: &str = "https://store.steampowered.com/api";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("app {0} isn't available in the store")]
    NotFound(AppId),
    #[error("This item isn't available")]
    Unavailable,
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Price {
    /// Minor units (cents). `None` = free or unknown.
    pub initial: Option<u64>,
    pub final_: Option<u64>,
    pub discount: u8,
    pub currency: String,
}

impl Price {
    /// Like Steam writes it: "$19.99", "4 480₸", "1 999 ₽"…
    pub fn format(cents: u64, currency: &str) -> String {
        model::format_price(cents as i64, currency)
    }
    pub fn label(&self) -> String {
        match self.final_ {
            Some(0) | None => "Free".into(),
            Some(c) => Self::format(c, &self.currency),
        }
    }
    pub fn original_label(&self) -> Option<String> {
        (self.discount > 0).then(|| self.initial.map(|c| Self::format(c, &self.currency))).flatten()
    }
}

/// A store listing card.
#[derive(Debug, Clone)]
pub struct Item {
    pub app_id: AppId,
    pub name: String,
    /// 460x215 header.
    pub header: String,
    /// 616x353 capsule, when the endpoint provides one.
    pub large: Option<String>,
    pub price: Price,
    pub windows: bool,
}

/// The store front's artwork during a sale: the picture behind the top of the
/// page and the pattern that repeats below it.
#[derive(Debug, Clone, PartialEq)]
pub struct SaleArt {
    pub banner: String,
    pub pattern: Option<String>,
}

impl SaleArt {
    fn from_page(html: &str) -> Option<Self> {
        // The address in the first `url(…)` after `mark`, from Steam's own
        // picture servers only.
        let url_after = |mark: &str| {
            let rest = &html[html.find(mark)? + mark.len()..];
            let rest = &rest[rest.find("url(")? + 4..];
            let url = rest[..rest.find(')')?].trim().trim_matches(['\'', '"']);
            let host = url.strip_prefix("https://")?.split('/').next()?;
            host.ends_with(".steamstatic.com").then(|| url.to_string())
        };
        Some(Self { banner: url_after("class=\"page_background_holder\"")?, pattern: url_after("body.v7.seasonal_sale") })
    }
}

#[derive(Debug, Clone)]
pub struct Section {
    pub id: String,
    pub title: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, Default)]
pub struct Details {
    pub app_id: AppId,
    pub name: String,
    pub kind: String,
    pub short_description: String,
    pub about: Vec<html::Block>,
    pub header: String,
    pub background: String,
    pub developers: Vec<String>,
    pub publishers: Vec<String>,
    pub genres: Vec<String>,
    pub categories: Vec<String>,
    pub release_date: String,
    pub coming_soon: bool,
    pub is_free: bool,
    pub price: Option<Price>,
    pub price_text: Option<String>,
    pub screenshots: Vec<Screenshot>,
    pub requirements_min: Vec<html::Block>,
    pub requirements_rec: Vec<html::Block>,
    /// Requirements per system ("windows", "macos", "linux"): (minimum, recommended).
    pub requirements: Vec<(&'static str, Vec<html::Block>, Vec<html::Block>)>,
    pub metacritic: Option<u32>,
    pub recommendations: Option<u64>,
    pub platforms: (bool, bool, bool),
    pub languages: String,
    pub website: Option<String>,
    /// Support website URL from `support_info`.
    pub support_url: Option<String>,
    /// Controller support level from `appdetails` (`"full"` or `"partial"`).
    pub controller_support: Option<String>,
    /// Steam achievements summary and highlighted icons from `appdetails`.
    pub achievements: Option<AchievementsPreview>,
    /// Steam content descriptor ids (1 = some nudity, 2 = violence/gore,
    /// 3 = adult-only sexual content, 4 = frequent nudity, 5 = mature).
    pub content_descriptors: Vec<u32>,
    pub content_notes: Option<String>,
    /// Package to add to the cart (the default purchase option).
    pub package_id: Option<u32>,
    /// DLC app ids.
    pub dlc: Vec<AppId>,
    /// Its demo, if it has one.
    pub demo: Option<AppId>,
}

#[derive(Debug, Clone)]
pub struct Screenshot {
    pub thumb: String,
    pub full: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AchievementHighlight {
    pub name: String,
    pub icon: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AchievementsPreview {
    pub total: u32,
    pub highlighted: Vec<AchievementHighlight>,
}

/// Early Access notice and developer Q&A ("What the developers have to say").
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EarlyAccess {
    pub subtitle: String,
    pub note: String,
    pub qa: Vec<(String, String)>,
}

/// Extra blocks parsed from a game's public Steam store HTML page (#299, #300).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppPageExtras {
    pub early_access: Option<EarlyAccess>,
    pub more_like_this: Vec<AppId>,
    /// `(label, url)` for external social links (X/Twitter, Discord, YouTube, etc.).
    pub social_links: Vec<(String, String)>,
}

impl AppPageExtras {
    /// Parse Early Access Q&A, "More Like This" app IDs, and social links from
    /// a `store.steampowered.com/app/<id>/` HTML page.
    pub fn from_page(page: &str) -> Self {
        Self {
            early_access: parse_early_access(page),
            more_like_this: parse_more_like_this(page),
            social_links: parse_social_links(page),
        }
    }
}

fn html_between<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let a = s.find(start)? + start.len();
    let b = s[a..].find(end)? + a;
    Some(&s[a..b])
}

fn parse_early_access(page: &str) -> Option<EarlyAccess> {
    let start = page.find("id=\"earlyAccessHeader\"")?;
    let rest = &page[start..];
    let end = rest.find("id=\"game_area_purchase\"")
        .or_else(|| rest.find("<!-- /devnotes_expander -->"))
        .unwrap_or_else(|| rest.len().min(12_000));
    let section = &rest[..end];
    let subtitle = html_between(section, "class=\"inset subtitle\">", "</p>")
        .map(html::text)
        .unwrap_or_default();
    let note = html_between(section, "<p><span>", "</p>")
        .map(|raw| {
            // Drop the trailing "Learn more" anchor if present.
            let body = raw.split("<a ").next().unwrap_or(raw);
            html::text(&format!("<span>{body}"))
        })
        .unwrap_or_default();
    let mut qa = Vec::new();
    let expander = html_between(section, "id=\"devnotes_expander\">", "</div>")
        .or_else(|| section.split("id=\"devnotes_expander\">").nth(1))
        .unwrap_or_default();
    for part in expander.split("<h3>").skip(1) {
        let Some((q_raw, a_raw)) = part.split_once("</h3>") else { continue };
        let q = html::text(q_raw).trim().to_string();
        let a = html::text(a_raw).trim().to_string();
        if !q.is_empty() && !a.is_empty() {
            qa.push((q, a));
        }
    }
    if subtitle.is_empty() && note.is_empty() && qa.is_empty() {
        return None;
    }
    Some(EarlyAccess { subtitle, note, qa })
}

fn parse_more_like_this(page: &str) -> Vec<AppId> {
    for marker in ["more_like_this_carousel", "More like "] {
        let Some(pos) = page.find(marker) else { continue };
        // Look backward briefly for `data-props="` containing this carousel.
        let back = page[..pos].rfind("data-props=\"").filter(|i| pos - *i < 800);
        let Some(start) = back.map(|i| i + "data-props=\"".len()) else { continue };
        let Some(end_rel) = page[start..].find('"') else { continue };
        let unescaped = page[start..start + end_rel].replace("&quot;", "\"").replace("&amp;", "&");
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&unescaped) else { continue };
        if let Some(arr) = v.get("appIDs").and_then(|a| a.as_array()) {
            let mut ids = Vec::new();
            for item in arr {
                if let Some(id) = item.as_u64().and_then(|n| u32::try_from(n).ok()) {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
            if !ids.is_empty() {
                return ids;
            }
        }
    }
    Vec::new()
}

fn parse_social_links(page: &str) -> Vec<(String, String)> {
    const DOMAINS: &[(&str, &str)] = &[
        ("twitter.com/", "X / Twitter"),
        ("x.com/", "X / Twitter"),
        ("discord.gg/", "Discord"),
        ("discord.com/invite/", "Discord"),
        ("youtube.com/", "YouTube"),
        ("twitch.tv/", "Twitch"),
        ("reddit.com/r/", "Reddit"),
        ("facebook.com/", "Facebook"),
        ("instagram.com/", "Instagram"),
    ];
    let mut out = Vec::new();
    let mut seen_labels = std::collections::HashSet::new();
    for part in page.split("class=\"linkbar").skip(1) {
        let chunk = &part[..part.len().min(400)];
        let Some(href) = html_between(chunk, "href=\"", "\"") else { continue };
        let raw = html::text(href);
        let target = raw
            .split("linkfilter/?u=")
            .nth(1)
            .or_else(|| raw.split("linkfilter/?url=").nth(1))
            .map(percent_decode)
            .unwrap_or(raw);
        let Some(url) = html::valid_http_url(&target) else { continue };
        let lower = url.to_lowercase();
        if let Some((_, label)) = DOMAINS.iter().find(|(d, _)| lower.contains(d)) {
            if seen_labels.insert(*label) {
                out.push(((*label).to_string(), url));
            }
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = ((bytes[i + 1] as char).to_digit(16), (bytes[i + 2] as char).to_digit(16)) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Clone)]
pub struct StoreClient {
    pub(crate) http: reqwest::Client,
    pub country: String,
    pub language: String,
}

impl Default for StoreClient {
    fn default() -> Self {
        Self::new("us", "english")
    }
}

impl StoreClient {
    pub fn new(country: &str, language: &str) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(concat!("SteamInRust/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("http client");
        Self { http, country: country.into(), language: language.into() }
    }

    /// Price history from IsThereAnyDeal (needs the user's API key).
    pub async fn price_history(&self, key: &str, app: AppId) -> Result<itad::PriceHistory> {
        itad::history(&self.http, key, app, &self.country).await
    }

    /// Same client with a different region/language (prices and text follow them).
    pub fn with_locale(&self, country: &str, language: &str) -> Self {
        Self { http: self.http.clone(), country: country.to_lowercase(), language: language.into() }
    }

    async fn get<T: for<'de> Deserialize<'de>>(&self, url: &str) -> Result<T> {
        Ok(self.http.get(url).send().await?.error_for_status()?.json().await?)
    }

    /// Store front page: spotlight items plus the standard rows.
    pub async fn front(&self) -> Result<(Vec<Item>, Vec<Section>)> {
        let q = format!("cc={}&l={}", self.country, self.language);
        let featured: RawFeatured = self.get(&format!("{BASE}/featured?{q}")).await?;
        let mut spotlight: Vec<Item> = featured
            .large_capsules
            .into_iter()
            .chain(featured.featured_win)
            .filter(|i| i.kind == 0)
            .map(Item::from)
            .collect();
        dedup(&mut spotlight);

        let cats: HashMap<String, serde_json::Value> = self.get(&format!("{BASE}/featuredcategories?{q}")).await?;
        let mut sections = Vec::new();
        for key in ["specials", "top_sellers", "new_releases", "coming_soon"] {
            let Some(v) = cats.get(key) else { continue };
            let Ok(cat) = serde_json::from_value::<RawCategory>(v.clone()) else { continue };
            let mut items: Vec<Item> = cat.items.into_iter().filter(|i| i.kind == 0).map(Item::from).collect();
            dedup(&mut items);
            if !items.is_empty() {
                sections.push(Section { id: key.into(), title: cat.name, items });
            }
        }
        Ok((spotlight, sections))
    }

    /// The artwork the store's front page wears during a sale, if it does
    /// now: only the page itself names it.
    pub async fn sale_art(&self) -> Result<Option<SaleArt>> {
        let q = [("cc", &self.country), ("l", &self.language)];
        let html = self.http.get("https://store.steampowered.com/").query(&q).send().await?.error_for_status()?.text().await?;
        Ok(SaleArt::from_page(&html))
    }

    /// Extra sections from a game's public store page HTML: Early Access Q&A,
    /// "More Like This" recommendations, and social links (#299, #300).
    pub async fn app_page_extras(&self, id: AppId) -> Result<AppPageExtras> {
        let q = [("cc", &self.country), ("l", &self.language)];
        let html = self
            .http
            .get(format!("https://store.steampowered.com/app/{id}/"))
            .header("Cookie", "birthtime=0; wants_mature_content=1; lastagecheckage=1-0-1990")
            .query(&q)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        Ok(AppPageExtras::from_page(&html))
    }

    /// Everything by one developer or publisher (`kind` is "developer" or
    /// "publisher"), like the store's developer and publisher pages.
    pub async fn creator(&self, kind: &str, name: &str) -> Result<Vec<Item>> {
        let mut ids: Vec<AppId> = Vec::new();
        // Steam's search pages give 50 at a time; a few pages covers almost anyone.
        for page in 0..4u32 {
            let resp: serde_json::Value = self
                .http
                .get("https://store.steampowered.com/search/results/")
                .query(&[
                    (kind, name),
                    ("json", "1"),
                    ("infinite", "1"),
                    ("start", &(page * 50).to_string()),
                    ("count", "50"),
                    ("cc", &self.country),
                    ("l", &self.language),
                ])
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            let html = resp.get("results_html").and_then(|h| h.as_str()).unwrap_or_default();
            let before = ids.len();
            for part in html.split("data-ds-appid=\"").skip(1) {
                // Bundles list several ids ("10,20"); the first is the main app.
                let first = part.split(['"', ',']).next().unwrap_or_default();
                if let Ok(id) = first.parse::<AppId>() {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
            let total = resp.get("total_count").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if ids.len() == before || ids.len() >= total {
                break;
            }
        }
        let cards = self.items(&ids).await?;
        // Keep Steam's order (by relevance / release).
        Ok(ids
            .iter()
            .filter_map(|id| cards.iter().find(|c| c.app_id == *id))
            .map(|c| Item { app_id: c.app_id, name: c.name.clone(), header: c.header.clone(), large: None, price: c.price.clone(), windows: c.platforms.0 })
            .collect())
    }

    pub async fn search(&self, term: &str) -> Result<Vec<Item>> {
        let resp: RawSearch = self
            .http
            .get(format!("{BASE}/storesearch/"))
            .query(&[("term", term), ("cc", &self.country), ("l", &self.language)])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(resp
            .items
            .into_iter()
            .filter(|i| i.kind == "app")
            .map(|i| Item {
                app_id: i.id,
                header: model::art::header(i.id),
                large: None,
                name: i.name,
                windows: i.platforms.windows,
                price: i
                    .price
                    .map(|p| Price {
                        discount: discount(p.initial, p.final_),
                        initial: Some(p.initial),
                        final_: Some(p.final_),
                        currency: p.currency,
                    })
                    .unwrap_or_default(),
            })
            .collect())
    }

    pub async fn details(&self, id: AppId) -> Result<Details> {
        let url = format!("{BASE}/appdetails?appids={id}&cc={}&l={}", self.country, self.language);
        let mut raw: HashMap<String, RawEnvelope> = self.get(&url).await?;
        let d = raw.remove(&id.to_string()).filter(|e| e.success).and_then(|e| e.data).ok_or(Error::NotFound(id))?;
        let split = |v: &serde_json::Value| match v {
            serde_json::Value::Object(m) => (
                m.get("minimum").and_then(|v| v.as_str()).map(requirements).unwrap_or_default(),
                m.get("recommended").and_then(|v| v.as_str()).map(requirements).unwrap_or_default(),
            ),
            _ => Default::default(),
        };
        let (min, rec) = split(&d.pc_requirements);
        let per_os: Vec<(&'static str, Vec<html::Block>, Vec<html::Block>)> = [("windows", &d.pc_requirements), ("macos", &d.mac_requirements), ("linux", &d.linux_requirements)]
            .into_iter()
            .map(|(os, v)| {
                let (a, b) = split(v);
                (os, a, b)
            })
            .filter(|(_, a, b)| !a.is_empty() || !b.is_empty())
            .collect();
        Ok(Details {
            app_id: id,
            name: d.name,
            kind: d.kind,
            short_description: html::text(&d.short_description),
            about: html::parse(&d.about_the_game),
            header: html::valid_http_url(&d.header_image).unwrap_or_else(|| model::art::header(id)),
            background: d.background_raw.or(d.background).and_then(|s| html::valid_http_url(&s)).unwrap_or_default(),
            developers: d.developers,
            publishers: d.publishers,
            genres: d.genres.into_iter().map(|g| g.description).collect(),
            categories: d.categories.into_iter().map(|g| g.description).collect(),
            release_date: d.release_date.as_ref().map(|r| r.date.clone()).unwrap_or_default(),
            coming_soon: d.release_date.map(|r| r.coming_soon).unwrap_or(false),
            is_free: d.is_free,
            price_text: d.price_overview.as_ref().map(|p| p.final_formatted.clone()),
            price: d.price_overview.map(|p| Price {
                initial: Some(p.initial),
                final_: Some(p.final_),
                discount: p.discount_percent,
                currency: p.currency,
            }),
            screenshots: d
                .screenshots
                .into_iter()
                .filter_map(|s| Some(Screenshot { thumb: html::valid_http_url(&s.path_thumbnail)?, full: html::valid_http_url(&s.path_full)? }))
                .collect(),
            requirements_min: min,
            requirements_rec: rec,
            requirements: per_os,
            metacritic: d.metacritic.map(|m| m.score),
            recommendations: d.recommendations.map(|r| r.total),
            platforms: d.platforms.map(|p| (p.windows, p.mac, p.linux)).unwrap_or((true, false, false)),
            languages: html::text(&d.supported_languages),
            website: d.website.and_then(|w| html::valid_http_url(&w)),
            support_url: d.support_info.and_then(|s| html::valid_http_url(&s.url)),
            controller_support: d.controller_support.filter(|s| !s.is_empty()),
            achievements: d.achievements.filter(|a| a.total > 0).map(|a| AchievementsPreview {
                total: a.total,
                highlighted: a
                    .highlighted
                    .into_iter()
                    .take(4)
                    .filter_map(|h| Some(AchievementHighlight { name: h.name, icon: html::valid_http_url(&h.path)? }))
                    .collect(),
            }),
            content_descriptors: d.content_descriptors.as_ref().map(|c| c.ids.clone()).unwrap_or_default(),
            content_notes: d.content_descriptors.and_then(|c| c.notes).filter(|n| !n.is_empty()),
            package_id: d
                .package_groups
                .iter()
                .find(|g| g.name == "default")
                .or(d.package_groups.first())
                .and_then(|g| g.subs.first())
                .map(|s| s.packageid)
                .or(d.packages.first().copied()),
            dlc: d.dlc,
            demo: d.demos.first().map(|x| x.appid),
        })
    }
}

/// System requirements without the leading "Minimum:" / "Recommended:" label
/// (the UI shows its own heading).
fn requirements(src: &str) -> Vec<html::Block> {
    let mut blocks = html::parse(src);
    if let Some(html::Block::Paragraph(runs)) = blocks.first() {
        if runs.len() == 1 && runs[0].0.trim_end().ends_with(':') && runs[0].0.len() < 40 {
            blocks.remove(0);
        }
    }
    blocks
}

#[derive(Deserialize)]
struct RawDemo {
    appid: AppId,
}

fn dedup(items: &mut Vec<Item>) {
    let mut seen = std::collections::HashSet::new();
    items.retain(|i| seen.insert(i.app_id));
}

fn discount(initial: u64, final_: u64) -> u8 {
    if initial == 0 || final_ >= initial { 0 } else { (100 - final_ * 100 / initial) as u8 }
}

/// Store page URL, used for checkout in the browser.
pub fn store_url(id: AppId) -> String {
    format!("https://store.steampowered.com/app/{id}")
}

// ---- raw JSON ----

#[derive(Deserialize)]
struct RawFeatured {
    #[serde(default)]
    large_capsules: Vec<RawItem>,
    #[serde(default)]
    featured_win: Vec<RawItem>,
}

#[derive(Deserialize)]
struct RawCategory {
    #[serde(default)]
    name: String,
    #[serde(default)]
    items: Vec<RawItem>,
}

#[derive(Deserialize)]
struct RawItem {
    id: AppId,
    #[serde(rename = "type", default)]
    kind: u8,
    name: String,
    #[serde(default)]
    discount_percent: u8,
    original_price: Option<u64>,
    final_price: Option<u64>,
    #[serde(default)]
    currency: String,
    #[serde(default)]
    header_image: String,
    large_capsule_image: Option<String>,
    #[serde(default)]
    windows_available: bool,
}

impl From<RawItem> for Item {
    fn from(i: RawItem) -> Self {
        Item {
            app_id: i.id,
            header: html::valid_http_url(&i.header_image).unwrap_or_else(|| model::art::header(i.id)),
            large: i.large_capsule_image.and_then(|s| html::valid_http_url(&s)),
            name: i.name,
            windows: i.windows_available,
            price: Price {
                initial: i.original_price,
                final_: i.final_price,
                discount: i.discount_percent,
                currency: i.currency,
            },
        }
    }
}

#[derive(Deserialize)]
struct RawSearch {
    #[serde(default)]
    items: Vec<RawSearchItem>,
}

#[derive(Deserialize)]
struct RawSearchItem {
    #[serde(rename = "type")]
    kind: String,
    id: AppId,
    name: String,
    price: Option<RawSearchPrice>,
    #[serde(default)]
    platforms: RawPlatforms,
}

#[derive(Deserialize)]
struct RawSearchPrice {
    currency: String,
    initial: u64,
    #[serde(rename = "final")]
    final_: u64,
}

#[derive(Deserialize, Default)]
struct RawPlatforms {
    #[serde(default)]
    windows: bool,
    #[serde(default)]
    mac: bool,
    #[serde(default)]
    linux: bool,
}

#[derive(Deserialize)]
struct RawEnvelope {
    success: bool,
    data: Option<RawDetails>,
}

#[derive(Deserialize)]
struct RawDetails {
    name: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    short_description: String,
    #[serde(default)]
    about_the_game: String,
    #[serde(default)]
    header_image: String,
    background: Option<String>,
    background_raw: Option<String>,
    #[serde(default)]
    is_free: bool,
    #[serde(default)]
    developers: Vec<String>,
    #[serde(default)]
    publishers: Vec<String>,
    #[serde(default)]
    genres: Vec<RawDesc>,
    #[serde(default)]
    categories: Vec<RawDesc>,
    release_date: Option<RawRelease>,
    price_overview: Option<RawPrice>,
    #[serde(default)]
    screenshots: Vec<RawShot>,
    #[serde(default)]
    pc_requirements: serde_json::Value,
    #[serde(default)]
    mac_requirements: serde_json::Value,
    #[serde(default)]
    linux_requirements: serde_json::Value,
    metacritic: Option<RawMeta>,
    recommendations: Option<RawRecs>,
    platforms: Option<RawPlatforms>,
    #[serde(default)]
    supported_languages: String,
    website: Option<String>,
    support_info: Option<RawSupportInfo>,
    controller_support: Option<String>,
    achievements: Option<RawAchievements>,
    content_descriptors: Option<RawDescriptors>,
    #[serde(default)]
    packages: Vec<u32>,
    #[serde(default)]
    package_groups: Vec<RawPackageGroup>,
    #[serde(default)]
    demos: Vec<RawDemo>,
    #[serde(default)]
    dlc: Vec<AppId>,
}

#[derive(Deserialize)]
struct RawPackageGroup {
    #[serde(default)]
    name: String,
    #[serde(default)]
    subs: Vec<RawSub>,
}

#[derive(Deserialize)]
struct RawSub {
    packageid: u32,
}

#[derive(Deserialize)]
struct RawDescriptors {
    #[serde(default)]
    ids: Vec<u32>,
    notes: Option<String>,
}

#[derive(Deserialize)]
struct RawDesc {
    description: String,
}
#[derive(Deserialize)]
struct RawRelease {
    #[serde(default)]
    coming_soon: bool,
    #[serde(default)]
    date: String,
}
#[derive(Deserialize)]
struct RawPrice {
    #[serde(default)]
    currency: String,
    initial: u64,
    #[serde(rename = "final")]
    final_: u64,
    #[serde(default)]
    discount_percent: u8,
    #[serde(default)]
    final_formatted: String,
}
#[derive(Deserialize)]
struct RawShot {
    path_thumbnail: String,
    path_full: String,
}
#[derive(Deserialize)]
struct RawMeta {
    score: u32,
}
#[derive(Deserialize)]
struct RawRecs {
    total: u64,
}
#[derive(Deserialize)]
struct RawSupportInfo {
    #[serde(default)]
    url: String,
}
#[derive(Deserialize)]
struct RawAchievements {
    #[serde(default)]
    total: u32,
    #[serde(default)]
    highlighted: Vec<RawAchievementItem>,
}
#[derive(Deserialize)]
struct RawAchievementItem {
    #[serde(default)]
    name: String,
    #[serde(default)]
    path: String,
}

#[cfg(test)]
mod tests {
    #[test]
    fn discount_math() {
        assert_eq!(super::discount(2000, 1000), 50);
        assert_eq!(super::discount(0, 0), 0);
    }

    #[test]
    fn sale_art_comes_from_the_front_page() {
        let page = |host: &str| {
            format!(
                "<style> body.v7.seasonal_sale {{ background: url('https://{host}/sale/tiled_bg_english.webp?t=1') repeat center top, #1f2a35; }} </style>\
                 <div class=\"page_background_holder\" style=\"max-height: 600px; background-image: url( 'https://{host}/sale/page_bg_english.webp?t=1' )\" > </div>"
            )
        };
        let art = super::SaleArt::from_page(&page("shared.fastly.steamstatic.com")).unwrap();
        assert_eq!(art.banner, "https://shared.fastly.steamstatic.com/sale/page_bg_english.webp?t=1");
        assert_eq!(art.pattern.as_deref(), Some("https://shared.fastly.steamstatic.com/sale/tiled_bg_english.webp?t=1"));
        // Not from anywhere else, and none on an ordinary day.
        assert_eq!(super::SaleArt::from_page(&page("steamstatic.com.example.org")), None);
        assert_eq!(super::SaleArt::from_page("<div class=\"home_page_body_ctn\"></div>"), None);
    }

    #[test]
    fn store_item_rejects_non_http_images() {
        let item = super::Item::from(super::RawItem {
            id: 440,
            kind: 0,
            name: "TF2".into(),
            discount_percent: 0,
            original_price: None,
            final_price: None,
            currency: String::new(),
            header_image: "file://attacker/share/pwn.png".into(),
            large_capsule_image: Some("javascript:alert(1)".into()),
            windows_available: true,
        });
        assert!(item.header.starts_with("https://"));
        assert_eq!(item.large, None);
    }

    #[test]
    fn early_access_and_extras_from_store_page() {
        let html = r#"
            <div id="earlyAccessHeader" class="early_access_header">
              <div class="heading">
                <h2 class="inset">Early Access Game</h2>
                <p class="inset subtitle">Get instant access and start playing.</p>
                <p><span>Note:</span> Games in Early Access are not complete. <a href="https://store.steampowered.com/earlyaccessfaq/">Learn more</a></p>
              </div>
              <div id="earlyAccessBody" class="devnotes">
                <div id="devnotes_expander">
                  <h3>Why Early Access?</h3>
                  “We want player feedback.”
                  <h3>How long?</h3>
                  “About a year.”
                </div> <!-- /devnotes_expander -->
              </div>
            </div>
            <div data-featuretarget="storeitems-carousel" data-props="{&quot;title&quot;:&quot;More like Test&quot;,&quot;appIDs&quot;:[361420,648800,361420,252490],&quot;navKey&quot;:&quot;more_like_this_carousel&quot;}"></div>
            <a class="linkbar" href="https://steamcommunity.com/linkfilter/?u=https%3A%2F%2Fdiscord.gg%2Ftestgame">Discord</a>
            <a class="linkbar" href="https://x.com/testgame">X</a>
            <a class="linkbar" href="javascript:alert(1)">Bad</a>
        "#;
        let extras = super::AppPageExtras::from_page(html);
        let ea = extras.early_access.unwrap();
        assert_eq!(ea.subtitle, "Get instant access and start playing.");
        assert_eq!(ea.qa.len(), 2);
        assert_eq!(ea.qa[0].0, "Why Early Access?");
        assert_eq!(ea.qa[0].1, "“We want player feedback.”");
        assert_eq!(extras.more_like_this, vec![361420, 648800, 252490]);
        assert_eq!(
            extras.social_links,
            vec![
                ("Discord".into(), "https://discord.gg/testgame".into()),
                ("X / Twitter".into(), "https://x.com/testgame".into()),
            ]
        );
    }
}
