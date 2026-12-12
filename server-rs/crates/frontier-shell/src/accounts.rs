//! Who owns an account: the shared read view of the WorldServer's accounts (V4's AccountBook implements it; board
//! 2026-10-28 02:17Z / V1's answer). Read by the BAP control service (0x17 account-id translation, handlers/bap.py
//! `_acct_reply` -> gamestate.STORE.peek) and the activity host's join check (SECURITY_AUDIT B2). Calls must not block.

/// The owner of an account as gamestate.Account knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountOwner {
    /// the 36-byte platform id as stored (the 360's XUID zero-padded, FINDINGS X77)
    pub platform_id: Vec<u8>,
    /// the first 8 bytes of the platform id, upper hex (the gateway's SRX1 identity)
    pub xuid: String,
    pub characters: Vec<i64>,
}

pub trait AccountLookup: Send + Sync + 'static {
    /// gamestate.STORE.peek(platform_id): the account id of a platform id that logged in on this server, if any.
    fn account_id(&self, platform_id: &[u8]) -> Option<i64>;
    fn owner(&self, account_id: i64) -> Option<AccountOwner>;
}

/// No accounts known (before the WorldServer is wired): 0x17 answers derived ids, as the Python before a login.
pub struct NoAccounts;

impl AccountLookup for NoAccounts {
    fn account_id(&self, _platform_id: &[u8]) -> Option<i64> {
        None
    }
    fn owner(&self, _account_id: i64) -> Option<AccountOwner> {
        None
    }
}
