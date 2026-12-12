//! The peer_watch feed (X4's request 07:24Z; XeniaDestiny handlers/peer_watch_x360.py `observe`, fr5_fairplay_x360 `decode_link`): what a
//! member's console reports about its links, handed to a [`PeerFeed`] (frontier-server wires it to frontier-social's peer watch) after the
//! instance handled the message:
//! * kind 44 `report_lag_switch` -> the machines it names (`decode_44`: value[0][4][i][0], 8 bytes, hex);
//! * kind 45 `connection_quality_report` -> (mean, max, jitter) ms (`decode_45`: value[0][0x18] +0 / +4 / +8);
//! * kind 21 -> the member's MERGED transfer record (client_data[0xB8]: destination 0xA0[0], source [0], sub_stage 0x142, seq 0x140);
//! * any other kind -> `Other` (at most once a second per instance: the Python evaluated those at most once a second too).
//!
//! `forget(host_id)` when the instance ends.

use frontier_ah::client::ClientRecord;
use frontier_codec::Value;

/// One observation (frontier_social::peer_watch::Observation's shape).
#[derive(Debug, Clone, PartialEq)]
pub enum PeerObs {
    LagSwitch(Vec<String>),
    Quality(f64, f64, f64),
    /// (destination, source, sub_stage, sequence)
    Transfer(Option<i64>, Option<i64>, Option<i64>, Option<i64>),
    Other,
}

/// A live member (frontier_social::peer_watch::PeerMember's shape).
#[derive(Debug, Clone, PartialEq)]
pub struct PeerMemberInfo {
    pub index: Option<i64>,
    pub player: Option<String>,
    pub machine: Option<String>,
    pub bubble: Option<i64>,
}

pub trait PeerFeed: Send + Sync + 'static {
    fn observe(
        &self,
        host_id: u64,
        me: &PeerMemberInfo,
        obs: &PeerObs,
        members: &[PeerMemberInfo],
        now: f64,
    );
    fn forget(&self, host_id: u64);
}

fn first(v: &Value) -> Option<&Value> {
    match v {
        Value::List(l) => l.first().and_then(Option::as_ref),
        Value::Struct(_) => v.get(0),
        _ => None,
    }
}

fn index(v: &Value, i: u32) -> Option<&Value> {
    match v {
        Value::List(l) => l.get(i as usize).and_then(Option::as_ref),
        Value::Struct(_) => v.get(i),
        _ => None,
    }
}

/// `decode_link` for kind 44 / 45 (None: another kind or a value that does not fit).
pub fn decode_link(kind: u32, value: &Value) -> Option<PeerObs> {
    let v = first(value)?;
    match kind {
        45 => {
            let t = v.get(0x18)?;
            let r = |o: u32| {
                t.get(o).and_then(|x| {
                    x.as_real()
                        .map(f64::from)
                        .or_else(|| x.as_i64().map(|i| i as f64))
                })
            };
            Some(PeerObs::Quality(r(0)?, r(4)?, r(8)?))
        }
        44 => {
            let mut peers = Vec::new();
            if let Some(Value::List(l)) = v.get(4) {
                for e in l.iter().flatten() {
                    let Some(m) = first(e) else { continue };
                    let bytes: Option<Vec<u8>> = (0..8)
                        .map(|i| {
                            index(m, i)
                                .and_then(Value::as_i64)
                                .map(|b| (b & 0xFF) as u8)
                        })
                        .collect();
                    if let Some(b) = bytes {
                        peers.push(b.iter().map(|x| format!("{x:02x}")).collect());
                    }
                }
            }
            Some(PeerObs::LagSwitch(peers))
        }
        _ => None,
    }
}

/// `_transfer_of`: the member's merged transfer record (kind 21).
pub fn transfer_of(rec: &ClientRecord) -> Option<PeerObs> {
    let blk = rec.value.as_ref()?.get(0xB8)?;
    Some(PeerObs::Transfer(
        blk.get(0xA0).and_then(|d| d.get(0)).and_then(Value::as_i64),
        blk.get(0).and_then(|d| d.get(0)).and_then(Value::as_i64),
        blk.get(0x142).and_then(Value::as_i64),
        blk.get(0x140).and_then(Value::as_i64),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_44_and_45() {
        let q = Value::st([(
            0,
            Value::st([(
                0x18,
                Value::st([
                    (0, Value::Real(40.0)),
                    (4, Value::Real(90.0)),
                    (8, Value::Real(7.5)),
                ]),
            )]),
        )]);
        assert_eq!(decode_link(45, &q), Some(PeerObs::Quality(40.0, 90.0, 7.5)));
        let mach = Value::st((0..8u32).map(|i| (i, Value::int(0x5C + i as i64))));
        let e = Value::st([(0, mach)]);
        let l = Value::st([(0, Value::st([(4, Value::List(vec![Some(e)]))]))]);
        assert_eq!(
            decode_link(44, &l),
            Some(PeerObs::LagSwitch(vec!["5c5d5e5f60616263".into()]))
        );
        assert_eq!(decode_link(45, &Value::empty()), None);
    }
}
