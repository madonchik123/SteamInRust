//! Ways to add a friend beyond the friend code, like Steam's "Add a friend"
//! page: Quick Invite links (`s.team/p/…`) and searching profiles by name.

use crate::market::Web;
use model::SteamId;
use net::Connection;
use proto::webui::{
    CUserAccountCreateFriendInviteTokenRequest, CUserAccountCreateFriendInviteTokenResponse, CUserAccountGetFriendInviteTokensRequest,
    CUserAccountGetFriendInviteTokensResponse, CUserAccountRedeemFriendInviteTokenRequest, CUserAccountRedeemFriendInviteTokenResponse,
};
use serde_json::Value;

/// A Quick Invite link works once and lasts 30 days, like Steam's.
const INVITE_DAYS: u32 = 30;
const STEAMID_BASE: u64 = 76561197960265728;
/// Steam writes the account id in hex with these letters for the digits,
/// so the short code can't spell words or be confused with a friend code.
const CODE_LETTERS: &[u8; 16] = b"bcdfghjkmnpqrtvw";

/// The short code in a Quick Invite link: "fcvd-whbd" for account 836957442.
pub fn short_code(account_id: u32) -> String {
    let letters: String = format!("{account_id:x}").bytes().map(|b| CODE_LETTERS[(b as char).to_digit(16).unwrap_or(0) as usize] as char).collect();
    let (a, b) = letters.split_at(letters.len() / 2);
    format!("{a}-{b}")
}

/// The account behind a short code, if it is one.
pub fn account_from_code(code: &str) -> Option<u32> {
    let hex: String = code.chars().filter(|c| *c != '-').map(|c| CODE_LETTERS.iter().position(|l| *l as char == c).map(|i| char::from_digit(i as u32, 16).unwrap_or('0'))).collect::<Option<_>>()?;
    if hex.is_empty() || hex.len() > 8 {
        return None;
    }
    u32::from_str_radix(&hex, 16).ok()
}

/// A Quick Invite link pasted anywhere in `text`: whose it is and its token.
pub fn parse_invite_link(text: &str) -> Option<(SteamId, String)> {
    let i = text.find("s.team/p/")? + "s.team/p/".len();
    let mut parts = text[i..].split(['/', '?', '#', ' ']).filter(|p| !p.is_empty());
    let account = account_from_code(parts.next()?)?;
    let token = parts.next()?.trim().to_string();
    (!token.is_empty()).then_some((STEAMID_BASE + account as u64, token))
}

/// Your Quick Invite link: the newest one still usable, or a new one when
/// there's none (or `new` asks for one).
pub async fn invite(conn: &Connection, me: SteamId, new: bool) -> Result<model::QuickInvite, String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let made_by = |t: &CUserAccountCreateFriendInviteTokenResponse| model::QuickInvite {
        // Steam shows the token in lower case; either works.
        link: format!("https://s.team/p/{}/{}", short_code((me & 0xFFFF_FFFF) as u32), t.invite_token().to_lowercase()),
        expires: (t.time_created() as u64 + t.invite_duration()) as u32,
    };
    if !new {
        let r: CUserAccountGetFriendInviteTokensResponse = conn.call("UserAccount.GetFriendInviteTokens#1", &CUserAccountGetFriendInviteTokensRequest {}).await.map_err(|e| e.to_string())?;
        // One-use links only (Steam's default), still valid and not about to run out.
        if let Some(t) = r
            .tokens
            .iter()
            .filter(|t| t.valid() && t.invite_limit() == 1 && !t.invite_token().is_empty() && (t.time_created() as u64 + t.invite_duration()) > now + 3600)
            .max_by_key(|t| t.time_created())
        {
            return Ok(made_by(t));
        }
    }
    let req = CUserAccountCreateFriendInviteTokenRequest { invite_limit: Some(1), invite_duration: Some(INVITE_DAYS * 24 * 3600), invite_note: None };
    let t: CUserAccountCreateFriendInviteTokenResponse = conn.call("UserAccount.CreateFriendInviteToken#1", &req).await.map_err(|e| e.to_string())?;
    if t.invite_token().is_empty() {
        return Err("Steam didn't make a link".into());
    }
    Ok(made_by(&t))
}

/// Use someone's Quick Invite link: you become friends right away.
pub async fn redeem(conn: &Connection, steam_id: SteamId, token: &str) -> Result<(), String> {
    // Links show the token in lower case; Steam issues it in upper case.
    let req = CUserAccountRedeemFriendInviteTokenRequest { steamid: Some(steam_id), invite_token: Some(token.to_uppercase()) };
    let _: CUserAccountRedeemFriendInviteTokenResponse = conn.call("UserAccount.RedeemFriendInviteToken#1", &req).await.map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum ProfileId<'a> {
    Steam(SteamId),
    Vanity(&'a str),
}

const INVALID_ID: &str = "Enter a valid SteamID64 or Steam Community profile URL.";
const LOOKUP_FAILED: &str = "Steam profile lookup isn't available right now.";

fn steam_id(text: &str) -> Option<SteamId> {
    text.parse().ok().filter(|id| (STEAMID_BASE + 1..=STEAMID_BASE + u64::from(u32::MAX)).contains(id))
}

fn vanity(text: &str) -> Option<&str> {
    (!text.is_empty() && text.len() <= 64 && text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))).then_some(text)
}

fn identifier(text: &str) -> Result<Option<ProfileId<'_>>, String> {
    let invalid = || INVALID_ID.to_string();
    if let Some(id) = text.strip_prefix("id:") {
        return steam_id(id.trim()).map(ProfileId::Steam).map(Some).ok_or_else(invalid);
    }
    if text.len() >= 17 && text.bytes().all(|b| b.is_ascii_digit()) {
        return steam_id(text).map(ProfileId::Steam).map(Some).ok_or_else(invalid);
    }
    let bare = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")).unwrap_or(text);
    let path = if let Some((_, path)) = bare.split_once('/').filter(|(host, _)| host.eq_ignore_ascii_case("steamcommunity.com") || host.eq_ignore_ascii_case("www.steamcommunity.com")) {
        path
    } else if bare == text && ["id/", "profiles/", "/id/", "/profiles/"].iter().any(|prefix| text.starts_with(prefix)) {
        text.trim_start_matches('/')
    } else if bare != text {
        return Err(invalid());
    } else {
        return Ok(None);
    };
    let path = path.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let (kind, value) = path.split_once('/').ok_or_else(invalid)?;
    match kind {
        "id" => vanity(value).map(ProfileId::Vanity),
        "profiles" => steam_id(value).map(ProfileId::Steam),
        _ => None,
    }.map(Some).ok_or_else(invalid)
}

/// Steam Community resolves vanity URLs and returns public identity fields
/// even for private profiles. ISteamUser.ResolveVanityURL requires a Web API key.
async fn lookup(http: &reqwest::Client, id: ProfileId<'_>) -> Result<Option<model::FoundUser>, String> {
    let profile = match id {
        ProfileId::Steam(id) => format!("https://steamcommunity.com/profiles/{id}"),
        ProfileId::Vanity(name) => format!("https://steamcommunity.com/id/{name}"),
    };
    let error = |_| LOOKUP_FAILED.to_string();
    let body = http.get(&profile).query(&[("xml", "1"), ("l", "english")]).timeout(std::time::Duration::from_secs(8))
        .send().await.map_err(error)?.error_for_status().map_err(error)?.text().await.map_err(error)?;
    parse_profile(&body, id, profile)
}

fn parse_profile(xml: &str, id: ProfileId<'_>, profile: String) -> Result<Option<model::FoundUser>, String> {
    fn field(xml: &str, tag: &str) -> Option<String> {
        let value = xml.split_once(&format!("<{tag}>"))?.1;
        if let Some(cdata) = value.strip_prefix("<![CDATA[") {
            return cdata.split_once("]]>").map(|(text, _)| text.to_string());
        }
        value.split_once(&format!("</{tag}>")).map(|(text, _)| unescape(text))
    }
    if xml.contains("<response>") && field(xml, "error").as_deref() == Some("The specified profile could not be found.") {
        return Ok(None);
    }
    let invalid = || LOOKUP_FAILED.to_string();
    let steam_id = field(xml, "steamID64").and_then(|value| steam_id(&value)).ok_or_else(invalid)?;
    if matches!(id, ProfileId::Steam(expected) if expected != steam_id) {
        return Err(invalid());
    }
    let name = field(xml, "steamID").ok_or_else(invalid)?;
    let avatar = field(xml, "avatarMedium").unwrap_or_default();
    Ok(Some(model::FoundUser { steam_id, name, avatar, profile, details: String::new() }))
}

/// Exact lookups are independent of display-name search and only probed once
/// per paginated search. A failed optional vanity probe never hides name results.
pub async fn search(web: Result<&Web, String>, text: &str, page: u32) -> Result<model::UserSearch, String> {
    let text = text.trim();
    let mut result = model::UserSearch { text: text.into(), page, ..Default::default() };
    if let Some(id) = identifier(text)? {
        let anonymous;
        let http = match web {
            Ok(web) => &web.http,
            Err(_) => {
                anonymous = Web::anonymous();
                &anonymous.http
            }
        };
        result.exact = Some(lookup(http, id).await?.ok_or("No Steam profile was found for that identifier.")?);
        return Ok(result);
    }
    let web = web?;
    let exact = async {
        if let Some(name) = vanity(text).filter(|_| page == 1) {
            return tokio::time::timeout(std::time::Duration::from_secs(2), lookup(&web.http, ProfileId::Vanity(name))).await.unwrap_or_else(|_| Err(LOOKUP_FAILED.into()));
        }
        Ok(None)
    };
    let (names, exact) = tokio::join!(search_names(web, text, page), exact);
    result.exact = match exact {
        Ok(found) => found,
        Err(err) => {
            tracing::debug!(%err, "Optional vanity lookup failed");
            None
        }
    };
    match names {
        Ok((total, users)) => {
            result.total = total;
            result.users = users;
        }
        Err(e) if result.exact.is_some() => tracing::debug!(%e, "Display-name search failed"),
        Err(e) => return Err(e),
    }
    Ok(result)
}

async fn search_names(web: &Web, text: &str, page: u32) -> Result<(u32, Vec<model::FoundUser>), String> {
    let v: Value = web
        .http
        .get("https://steamcommunity.com/search/SearchCommunityAjax")
        .query(&[("text", text), ("filter", "users"), ("sessionid", web.session_id.as_str()), ("steamid_user", "false"), ("page", &page.to_string())])
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
        .map_err(|_| "Search isn't available right now".to_string())?
        .json()
        .await
        .map_err(|_| "Search isn't available right now".to_string())?;
    if v.get("success").and_then(|s| s.as_i64().or_else(|| s.as_bool().map(i64::from))) != Some(1) {
        return Err("Search isn't available right now".into());
    }
    let html = v.get("html").and_then(|h| h.as_str()).unwrap_or_default();
    let total = v.get("search_result_count").and_then(|n| n.as_u64().or_else(|| n.as_str()?.parse().ok())).unwrap_or(0) as u32;
    Ok((total, parse_search(html)))
}

/// The result rows of Steam Community's people search.
pub fn parse_search(html: &str) -> Vec<model::FoundUser> {
    html.split("class=\"search_row")
        .skip(1)
        .filter_map(|row| {
            let account: u64 = attr(row, "data-miniprofile")?.parse().ok()?;
            let name_at = row.find("searchPersonaName")?;
            let name = between(&row[name_at..], ">", "</a>")?;
            let profile = attr(&row[name_at..], "href").unwrap_or_default();
            let avatar = row.find("<img").and_then(|i| attr(&row[i..], "src")).unwrap_or_default();
            // Under the name: real name and/or country, and old names ("Also known as").
            let info = row.find("searchPersonaInfo").map(|i| &row[i..]).unwrap_or_default();
            let after_name = info.find("</a>").map(|i| &info[i + 4..]).unwrap_or_default();
            // The Add/Report buttons come after; old names ("Also known as") too.
            let details = text_of(after_name.split("search_result_friend").next().unwrap_or_default().split("search_match_info").next().unwrap_or_default());
            Some(model::FoundUser { steam_id: STEAMID_BASE + account, name: unescape(name.trim()), avatar, profile, details })
        })
        .collect()
}

fn attr(s: &str, name: &str) -> Option<String> {
    let key = format!("{name}=\"");
    let i = s.find(&key)? + key.len();
    let j = s[i..].find('"')? + i;
    Some(unescape(&s[i..j]))
}

fn between<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let a = s.find(start)? + start.len();
    let b = s[a..].find(end)? + a;
    Some(&s[a..b])
}

/// Visible text of an HTML fragment, one line per block, blank lines dropped.
fn text_of(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut tag = String::new();
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' if in_tag => {
                in_tag = false;
                if tag.starts_with("br") || tag.starts_with("div") || tag.starts_with("/div") {
                    out.push('\n');
                }
            }
            _ if in_tag => tag.push(c),
            _ => out.push(c),
        }
    }
    unescape(&out).lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

fn unescape(s: &str) -> String {
    s.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&nbsp;", " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_codes_match_steams() {
        assert_eq!(short_code(836957442), "fcvd-whbd");
        assert_eq!(account_from_code("fcvd-whbd"), Some(836957442));
        assert_eq!(account_from_code("hello"), None);
    }

    #[test]
    fn reads_invite_links() {
        let (id, token) = parse_invite_link("join me: https://s.team/p/fcvd-whbd/kjqgknfr thanks").unwrap();
        assert_eq!(id, STEAMID_BASE + 836957442);
        assert_eq!(token, "kjqgknfr");
        assert!(parse_invite_link("https://s.team/p/fcvd-whbd").is_none());
    }

    #[test]
    fn reads_search_rows() {
        let html = r##"<div class="search_row" data-panel="{}"><div class="mediumHolder_default" data-miniprofile="1234"><div class="avatarMedium"><a href="https://steamcommunity.com/id/ea"><img src="https://avatars.example/a.jpg"></a></div></div><div class="searchPersonaInfo"><a class="searchPersonaName" href="https://steamcommunity.com/id/ea">EA &amp; co</a><br />John Smith<br />Moscow, Russia&nbsp;<img src="flag.gif"></div><div class="search_result_friend"><a href="#" class="btnv6_blue_hoverfade"><span>Add as friend</span></a></div></div>"##;
        let u = parse_search(html);
        assert_eq!(u.len(), 1);
        assert_eq!(u[0].steam_id, STEAMID_BASE + 1234);
        assert_eq!(u[0].name, "EA & co");
        assert_eq!(u[0].profile, "https://steamcommunity.com/id/ea");
        assert_eq!(u[0].avatar, "https://avatars.example/a.jpg");
        assert_eq!(u[0].details, "John Smith\nMoscow, Russia");
    }

    #[test]
    fn recognizes_explicit_ids_without_treating_names_as_identifiers() {
        for query in ["76561197967511585", "id:76561197967511585", "https://steamcommunity.com/profiles/76561197967511585/"] {
            assert_eq!(identifier(query).unwrap(), Some(ProfileId::Steam(76561197967511585)));
        }
        for query in ["/id/host", "id/host", "https://steamcommunity.com/id/host/?l=english#top", "steamcommunity.com/id/host"] {
            assert_eq!(identifier(query).unwrap(), Some(ProfileId::Vanity("host")));
        }
        for query in ["id:host", "/id/", "/id/../host", "https://steamcommunity.com.example/id/host", "76561197960265728", "103582791429521412"] {
            assert!(identifier(query).is_err(), "{query}");
        }
        for query in ["host", "Host Name", "123456789", "😀 Player"] {
            assert_eq!(identifier(query).unwrap(), None);
        }
    }

    #[test]
    fn reads_public_identity_even_when_profile_is_private() {
        let xml = r#"<profile><steamID64>76561197967511585</steamID64><steamID><![CDATA[Display & Name]]></steamID><privacyState>friendsonly</privacyState></profile>"#;
        let profile = parse_profile(xml, ProfileId::Vanity("host"), "https://steamcommunity.com/id/host".into()).unwrap().unwrap();
        assert_eq!(profile.steam_id, 76561197967511585);
        assert_eq!(profile.name, "Display & Name");
        assert!(parse_profile(xml, ProfileId::Steam(STEAMID_BASE + 1), String::new()).is_err());
        assert!(parse_profile("<html>Steam is down</html>", ProfileId::Vanity("host"), String::new()).is_err());
        let missing = "<response><error><![CDATA[The specified profile could not be found.]]></error></response>";
        assert!(parse_profile(missing, ProfileId::Vanity("host"), String::new()).unwrap().is_none());
    }

    #[tokio::test]
    #[ignore = "uses public Steam Community endpoints"]
    async fn live_direct_lookup() {
        let id = 76561197967511585;
        let web = Web::anonymous();
        for query in ["76561197967511585", "https://steamcommunity.com/id/host/", "/id/host"] {
            let result = search(Ok(&web), query, 1).await.unwrap();
            assert_eq!(result.exact.unwrap().steam_id, id);
        }
        let private = search(Ok(&web), "/id/gabelogannewell", 1).await.unwrap();
        assert_eq!(private.exact.unwrap().steam_id, 76561197960287930);

        // Steam Community issues an anonymous session for its people search.
        let mut web = Web::anonymous();
        web.http = reqwest::Client::builder().cookie_store(true).build().unwrap();
        let html = web.http.get("https://steamcommunity.com/search/").send().await.unwrap().text().await.unwrap();
        web.session_id = between(&html, "g_sessionID = \"", "\"").unwrap().to_string();
        let result = search(Ok(&web), "host", 1).await.unwrap();
        assert_eq!(result.exact.unwrap().steam_id, id);
        assert!(result.total > 0 && !result.users.is_empty());
    }
}
