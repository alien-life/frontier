//! Who is in whose fireteam: the shared read view of the WorldServer's fireteam state (X1, wave 3). The activity host's instance
//! selection reads it (XeniaDestiny handlers/instance_fireteam_x360.py PM-1 `_may_share` / `leader_of`, fireteam_x360.py
//! `_share_ok`); the WorldServer owns the state (worldserver.FIRETEAM_LEADERS = family 7, each character's newest 702 profile).
//! Calls must not block (short critical sections only).

/// A character's published fireteam session: the 60 bytes of its newest 702 at profile +0x20 +0x3F0 (the XSESSION_INFO the
/// invite broker hands out: XNKID at 0..8, the session host's XNADDR with its ina at 8..12) and when that 702 came (`profile_t`,
/// unix seconds).
#[derive(Debug, Clone, PartialEq)]
pub struct Published {
    pub session: [u8; 60],
    pub profile_t: f64,
}

pub trait FireteamSource: Send + Sync + 'static {
    /// worldserver.FIRETEAM_LEADERS[account]: the leader account its family-7 subscription named, if any.
    fn family7_leader(&self, account_id: i64) -> Option<i64>;
    /// The 702 session of that character as stored (no validity or age check: the caller applies the Python's rules).
    /// `character` None, or a character the account does not have = the account's current character (worldserver.current_character:
    /// the newest selected_t, then profile_t).
    fn published(&self, account_id: i64, character: Option<i64>) -> Option<Published>;
    /// ST-8 CLAIMS[account]: (the leader its family-7 claim named, unix time of that claim), when the claim clock saw it.
    fn claim(&self, _account_id: i64) -> Option<(i64, f64)> {
        None
    }
    /// ET-1: unix time of the console's last `error.lost_fireteam` report (client_error reason 67), if any.
    fn lost_fireteam(&self, _account_id: i64) -> Option<f64> {
        None
    }
}

/// Nobody is in a fireteam (before the WorldServer is wired): every console is its own leader.
pub struct NoFireteams;

impl FireteamSource for NoFireteams {
    fn family7_leader(&self, _account_id: i64) -> Option<i64> {
        None
    }
    fn published(&self, _account_id: i64, _character: Option<i64>) -> Option<Published> {
        None
    }
}
