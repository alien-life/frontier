//! The WorldServer's fireteam state as the activity host's share rules read it (frontier_shell::fireteams::FireteamSource over
//! frontier-world's `World`: FIRETEAM_LEADERS = `World::fireteams().leaders`, each character's newest 702 profile in the account
//! book). X1, wave 3; frontier-world itself is not changed (its public API is read).

use std::sync::Arc;

use frontier_shell::fireteams::{FireteamSource, Published};
use frontier_world::{AccountsRead, World};
use serde_json::{Map, Value as J};

/// 702 profile +0x20 (destination) +0x3F0 (the fireteam session), [0][4] = the 60 bytes (instance_fireteam_x360 `_published`).
const PROFILE_DESTINATION: &str = "32";
const PROFILE_SESSION: &str = "1008";

pub struct WorldFireteams(pub Arc<World>);

pub fn session_of(c: &Map<String, J>) -> Option<Published> {
    let arr = c
        .get("profile")?
        .get(PROFILE_DESTINATION)?
        .get(PROFILE_SESSION)?
        .get("0")?
        .get("4")?
        .as_array()?;
    if arr.len() < 60 {
        return None;
    }
    let mut session = [0u8; 60];
    for (i, v) in arr.iter().take(60).enumerate() {
        session[i] = (v.as_i64()? & 0xFF) as u8;
    }
    Some(Published {
        session,
        profile_t: c.get("profile_t").and_then(J::as_f64).unwrap_or(0.0),
    })
}

impl FireteamSource for WorldFireteams {
    fn family7_leader(&self, account_id: i64) -> Option<i64> {
        self.0
            .fireteams()
            .leaders
            .get(&(account_id as u64))
            .map(|l| *l as i64)
    }

    fn published(&self, account_id: i64, character: Option<i64>) -> Option<Published> {
        let acc = self.0.book.by_id(account_id as u64)?;
        let c = character
            .and_then(|id| acc.character(id as u64))
            .or_else(|| frontier_world::session::current_character(&acc))?;
        session_of(c)
    }

    /// ST-8 CLAIMS (ET-1: the trait's default None made stale_family7 a no-op on this server)
    fn claim(&self, account_id: i64) -> Option<(i64, f64)> {
        self.0
            .fireteams()
            .claims
            .get(&(account_id as u64))
            .map(|(l, t)| (*l as i64, *t))
    }

    fn lost_fireteam(&self, account_id: i64) -> Option<f64> {
        self.0.fireteams().lost.get(&(account_id as u64)).copied()
    }
}

/// ET-1: a console's `error.lost_fireteam` (client_error reason 67 on its gateway link): the time, and its family-7 claim if any.
/// -> (account id, (leader, claim time)) when the XUID names an account here.
pub fn note_lost_fireteam(
    world: &World,
    xuid: &str,
    now: f64,
) -> Option<(u64, Option<(u64, f64)>)> {
    let acc = world
        .book
        .accounts()
        .into_iter()
        .find(|a| a.xuid().eq_ignore_ascii_case(xuid.trim()))?;
    let mut ft = world.fireteams();
    ft.lost.insert(acc.account_id, now);
    Some((acc.account_id, ft.claims.get(&acc.account_id).copied()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_702_session_as_stored() {
        let bytes: Vec<u8> = (0..60).collect();
        let c = json!({"profile": {"32": {"1008": {"0": {"4": bytes}}}}, "profile_t": 12.5});
        let p = session_of(c.as_object().unwrap()).unwrap();
        assert_eq!(p.session[59], 59);
        assert_eq!(p.profile_t, 12.5);
        assert!(session_of(json!({"profile": {}}).as_object().unwrap()).is_none());
    }
}
