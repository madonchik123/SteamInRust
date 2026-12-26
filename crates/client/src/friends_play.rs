//! Friends and a game, like the friends list on a game's page in Steam: who
//! plays it now, played it lately or before, owns it, or wishes for it.

use model::{AppId, FriendPlay, FriendsPlay, Persona, SteamId};
use net::Connection;
use proto::c_player_get_friends_gameplay_info_response::FriendsGameplayInfo;
use proto::{CPlayerGetFriendsGameplayInfoRequest, CPlayerGetFriendsGameplayInfoResponse};
use std::collections::{HashMap, HashSet};

pub(crate) async fn load(conn: &Connection, app_id: AppId) -> Result<FriendsPlay, String> {
    let req = CPlayerGetFriendsGameplayInfoRequest { appid: Some(app_id), ..Default::default() };
    conn.call::<_, CPlayerGetFriendsGameplayInfoResponse>("Player.GetFriendsGameplayInfo#1", &req).await.map(|r| from_reply(&r)).map_err(|e| e.to_string())
}

fn from_reply(r: &CPlayerGetFriendsGameplayInfoResponse) -> FriendsPlay {
    let list = |l: &[FriendsGameplayInfo]| l.iter().map(|f| FriendPlay { steam_id: f.steamid(), recent_minutes: f.minutes_played() as u64, total_minutes: f.minutes_played_forever() as u64 }).collect();
    FriendsPlay { in_game: list(&r.in_game), recent: list(&r.played_recently), before: list(&r.played_ever), own: list(&r.owns), wishlist: list(&r.in_wishlist) }
}

/// One friend in a group on the game's page.
#[derive(Debug, Clone)]
pub struct Friend {
    pub persona: Persona,
    pub recent_minutes: u64,
    pub total_minutes: u64,
}

/// A game's friends as shown: each friend once, in the first group that fits.
#[derive(Debug, Clone, Default)]
pub struct Groups {
    pub playing: Vec<Friend>,
    pub recent: Vec<Friend>,
    pub before: Vec<Friend>,
    pub own: Vec<Friend>,
    pub wishlist: Vec<Friend>,
}

/// Sort `friends` into groups for a game. Who plays right now comes from
/// their live status; the rest from Steam's answer, once it's here. Someone
/// who has stopped playing since that answer has played it recently.
pub fn groups(app_id: AppId, friends: Vec<Persona>, play: Option<&FriendsPlay>) -> Groups {
    let none = FriendsPlay::default();
    let play = play.unwrap_or(&none);
    let mut times: HashMap<SteamId, (u64, u64)> = HashMap::new();
    for f in [&play.in_game, &play.recent, &play.before, &play.own].into_iter().flatten() {
        let t = times.entry(f.steam_id).or_default();
        *t = (t.0.max(f.recent_minutes), t.1.max(f.total_minutes));
    }
    let ids = |lists: &[&Vec<FriendPlay>]| -> HashSet<SteamId> { lists.iter().flat_map(|l| l.iter()).map(|f| f.steam_id).collect() };
    let (recent, before, own, wishlist) = (ids(&[&play.in_game, &play.recent]), ids(&[&play.before]), ids(&[&play.own]), ids(&[&play.wishlist]));
    let mut out = Groups::default();
    for persona in friends {
        let id = persona.steam_id;
        let group = if persona.game_app_id == Some(app_id) {
            &mut out.playing
        } else if recent.contains(&id) {
            &mut out.recent
        } else if before.contains(&id) {
            &mut out.before
        } else if own.contains(&id) {
            &mut out.own
        } else if wishlist.contains(&id) {
            &mut out.wishlist
        } else {
            continue;
        };
        let (recent_minutes, total_minutes) = times.get(&id).copied().unwrap_or_default();
        group.push(Friend { persona, recent_minutes, total_minutes });
    }
    // Most played first; `friends` came by name, which settles ties.
    out.recent.sort_by_key(|f| std::cmp::Reverse((f.recent_minutes, f.total_minutes)));
    out.before.sort_by_key(|f| std::cmp::Reverse(f.total_minutes));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn friend(steam_id: SteamId, game_app_id: Option<AppId>) -> Persona {
        Persona { steam_id, game_app_id, ..Default::default() }
    }

    fn play(steam_id: SteamId, recent_minutes: u64, total_minutes: u64) -> FriendPlay {
        FriendPlay { steam_id, recent_minutes, total_minutes }
    }

    fn ids(list: &[Friend]) -> Vec<SteamId> {
        list.iter().map(|f| f.persona.steam_id).collect()
    }

    #[test]
    fn reads_steams_answer() {
        let info = |id, recent, total| FriendsGameplayInfo { steamid: Some(id), minutes_played: Some(recent), minutes_played_forever: Some(total) };
        let r = CPlayerGetFriendsGameplayInfoResponse {
            in_game: vec![info(1, 5, 50)],
            played_recently: vec![info(2, 6, 60)],
            played_ever: vec![info(3, 0, 70)],
            owns: vec![info(4, 0, 0)],
            in_wishlist: vec![FriendsGameplayInfo { steamid: Some(5), ..Default::default() }],
            ..Default::default()
        };
        let p = from_reply(&r);
        assert_eq!(p.in_game, [play(1, 5, 50)]);
        assert_eq!(p.recent, [play(2, 6, 60)]);
        assert_eq!(p.before, [play(3, 0, 70)]);
        assert_eq!(p.own, [play(4, 0, 0)]);
        assert_eq!(p.wishlist, [play(5, 0, 0)]);
    }

    #[test]
    fn shows_each_friend_once_in_the_first_group_that_fits() {
        let p = FriendsPlay {
            in_game: vec![],
            recent: vec![play(1, 30, 300), play(2, 60, 60)],
            before: vec![play(1, 30, 300), play(2, 60, 60), play(3, 0, 10), play(4, 0, 90)],
            own: vec![play(1, 30, 300), play(2, 60, 60), play(3, 0, 10), play(4, 0, 90), play(5, 0, 0)],
            wishlist: vec![play(5, 0, 0), play(6, 0, 0)],
        };
        let g = groups(620, (1..=7).map(|i| friend(i, (i == 1).then_some(620))).collect(), Some(&p));
        assert_eq!(ids(&g.playing), [1]);
        assert_eq!((g.playing[0].recent_minutes, g.playing[0].total_minutes), (30, 300));
        assert_eq!(ids(&g.recent), [2]);
        assert_eq!(ids(&g.before), [4, 3], "most played first");
        assert_eq!(ids(&g.own), [5]);
        assert_eq!(ids(&g.wishlist), [6]);
    }

    #[test]
    fn live_status_decides_who_plays_now() {
        // 1 stopped since Steam answered, 2 started, 3 plays something else.
        let p = FriendsPlay { in_game: vec![play(1, 5, 5)], ..Default::default() };
        let g = groups(620, vec![friend(1, None), friend(2, Some(620)), friend(3, Some(570))], Some(&p));
        assert_eq!(ids(&g.playing), [2]);
        assert_eq!(ids(&g.recent), [1]);
        // Before the answer, or without one: still who's playing.
        let g = groups(620, vec![friend(1, None), friend(2, Some(620))], None);
        assert_eq!(ids(&g.playing), [2]);
        assert!(g.recent.is_empty());
    }

    #[test]
    fn leaves_out_people_who_are_no_longer_friends() {
        let p = FriendsPlay { recent: vec![play(9, 5, 5)], ..Default::default() };
        assert!(groups(620, vec![friend(1, None)], Some(&p)).recent.is_empty());
    }
}
