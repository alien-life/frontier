//! The ah adapter: frontier-ah's wire forms <-> frontier-instance's domain forms (NOTES_W3 "what the wave-2 ah adapter needs",
//! NOTES_W5 W5-9), and the `ah_client` / `ah_send` log lines the tools read (acklag_local.py: ah_send step membership
//! `generation`, ah_client kind 36 `value["+0x0"]`; go_delay.py: `conn`, `session_id`, ah_send step snapshot / authority_update
//! `promote`, ah_client kind 21 `transfer`, kind 17 `value["+0x4"]`, kind 32 / 44).
//!
//! In: [`LinkAdapter::decode`] = one BAP 0x08 payload of a member's link -> the instance's [`ClientMsg`] + its `ah_client` line.
//! It keeps ONE kind-21 record per link (the merge of every delta the link sent, never reset on a join: activityhost
//! `Engine.client_data` lives on the link) and decodes kind 6 with THIS instance's scenario dumps.
//! Out: [`Encoder::encode`] = one [`HostMsg`] for one member -> the 0x09 body + its `ah_send` line (activityhost `_notify`).

use std::collections::BTreeMap;
use std::sync::Arc;

use frontier_ah::bodies::{LifetimeBody, SlotRef};
use frontier_ah::client::{self as ahc, ClientRecord, Identity};
use frontier_ah::host::{
    self as ahh, AckRow as WireAckRow, GlobalActivityState, MemberRecord, MembershipBlock,
    TransferOrder,
};
use frontier_ah::kinds::{self, NO_HASH};
use frontier_ah::sensor::{
    self, AuthorityEntry, AuthorityTable, SensePart, SensorAuthUpdate, SensorRow as WireRow,
};
use frontier_ah::{envelope, logform, sense};
use frontier_codec::{Handle, Schema, Value};
use frontier_instance::{
    AuthTable, AuthorityWhy, ClaimWhy, ClientMsg, EntityMask, HostMsg, Incident, LifetimeRow,
    PurgeWhy, RowBody, RowsWhy, ScenarioInfo, SenseRow, SenseUpdate, SensorRow, SlotKey, SlotsWhy,
};
use serde_json::{json, Map, Value as J};

use crate::content::ScenarioDumps;
use crate::values::{record_of, value_of};

/// What an instance's adapter needs to know of its launch (read-only, shared by its links).
#[derive(Debug, Clone)]
pub struct AdapterCtx {
    pub schema: &'static Schema,
    pub dumps: Arc<ScenarioDumps>,
    pub scenario: ScenarioInfo,
    pub host_id: u64,
    pub host_name: Vec<u8>,
    /// ah_max_log_value: a decoded value longer than this (JSON characters) is logged as `value_omitted`
    pub max_log_value: usize,
    /// hex bodies in the log (log_hex; off on public worlds)
    pub log_hex: bool,
    /// ah_scenarios_dir was set (activity_state logs scenario_how / scenario_dir)
    pub scenario_how: Option<&'static str>,
    /// a shared instance (ah_shared_instance): the regrant after an entry is logged as "authority_update" (activityhost
    /// `_regrant_after_entry` goes through `_authority_update` there; solo it is its own step)
    pub shared: bool,
    /// activity_settings_x360: the world list of this instance's global_activity_state (empty = as the bare Python)
    pub settings: Vec<frontier_ah::host::ActivitySetting>,
}

/// A line for server.jsonl: the note and its fields in order.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub note: &'static str,
    pub fields: Vec<(&'static str, J)>,
}

impl Line {
    pub fn new(note: &'static str) -> Line {
        Line {
            note,
            fields: Vec::with_capacity(12),
        }
    }
    pub fn f(mut self, k: &'static str, v: impl Into<J>) -> Line {
        self.fields.push((k, v.into()));
        self
    }
    pub fn opt(self, k: &'static str, v: Option<impl Into<J>>) -> Line {
        match v {
            Some(v) => self.f(k, v),
            None => self,
        }
    }
    pub fn get(&self, k: &str) -> Option<&J> {
        self.fields.iter().find(|f| f.0 == k).map(|f| &f.1)
    }
}

pub fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

fn hex_cut(b: &[u8], limit: usize) -> String {
    if b.len() <= limit {
        hex(b)
    } else {
        hex(&b[..limit]) + "..."
    }
}

pub fn host_hex(id: u64) -> String {
    format!("0x{id:016X}")
}

fn slot_key(r: SlotRef) -> SlotKey {
    SlotKey {
        bundle: r.bundle,
        kind: r.slot_type as u8 as u16,
        index: r.index as u16,
    }
}

fn slot_ref(k: SlotKey) -> SlotRef {
    SlotRef::new(k.bundle, k.kind as i8, k.index as i16)
}

fn mask_of(m: &ahc::EntityMask) -> EntityMask {
    EntityMask::from_bytes(&m.0[..])
}

fn wire_mask(m: &EntityMask) -> ahc::EntityMask {
    ahc::EntityMask::from_slice(&m.to_bytes()).unwrap_or_default()
}

/// One member link's adapter state.
#[derive(Debug, Default)]
pub struct LinkAdapter {
    /// the join_request body (join_result echoes it bit for bit)
    pub join_body: Vec<u8>,
    /// the merged kind-21 record of this link
    pub record: ClientRecord,
    pub kinds: BTreeMap<u32, u64>,
    pub push_id: u32,
    /// the session id the 0x09 envelope carries (the join's session, else the host id)
    pub session: u64,
    pub member_index: Option<u8>,
    /// the bubble whose dump this link's snapshot / rows use (the last kind 17 naming a bubble; else the start bubble)
    pub refresh_bubble: Option<i32>,
    /// the peer_watch observation of the last decoded message (crate::peer), taken by the instance actor
    pub peer: Option<crate::peer::PeerObs>,
}

impl LinkAdapter {
    /// One BAP 0x08 payload -> (the instance's message, the ah_client line). Never fails: an undecodable body is logged and
    /// gives no message (the Python logged it and answered nothing).
    pub fn decode(
        &mut self,
        ctx: &AdapterCtx,
        id: u32,
        payload: &[u8],
    ) -> (Option<ClientMsg>, Line) {
        let n = match envelope::parse_client_notification(payload) {
            Ok(n) => n,
            Err(e) => {
                let line = Line::new("ah_client")
                    .f("id", id)
                    .f("undecodable", e.to_string())
                    .opt("payload_hex", ctx.log_hex.then(|| hex_cut(payload, 1024)));
                return (None, line);
            }
        };
        let (kind, body) = (n.kind, n.body);
        let count = {
            let c = self.kinds.entry(kind).or_insert(0);
            *c += 1;
            *c
        };
        let mut line = Line::new("ah_client")
            .f("id", id)
            .f("kind", kind)
            .opt("kind_name", kinds::name(kind))
            .f("word", n.word.map_or(J::Null, J::from))
            .f("size", body.len())
            .f("count", count);
        let mut hex_limit = 16384;
        let msg = match ahc::decode_client_msg(ctx.schema, kind, body) {
            Err(e) => {
                line = line
                    .opt(
                        "definition",
                        kinds::c2h_definition(kind).map(|h| format!("0x{h:08X}")),
                    )
                    .f("undecodable", e.to_string());
                None
            }
            Ok(m) => {
                if let Some(h) = kinds::c2h_definition(kind) {
                    line = line.f("definition", format!("0x{h:08X}"));
                } else {
                    line = line.f("definition", J::Null);
                }
                self.map(ctx, kind, body, m, &mut line, &mut hex_limit)
            }
        };
        if ctx.log_hex {
            line = line.f("body_hex", hex_cut(body, hex_limit));
        }
        self.peer = match kind {
            44 | 45 => ahc::decode_client(ctx.schema, kind, body)
                .ok()
                .and_then(|b| crate::peer::decode_link(kind, &b.value)),
            21 => crate::peer::transfer_of(&self.record),
            _ => Some(crate::peer::PeerObs::Other),
        };
        (msg, line)
    }

    fn value_fields(ctx: &AdapterCtx, v: &Value, line: &mut Line) {
        let j = logform::log_json(v);
        let text_len = serde_json::to_string(&j).map_or(usize::MAX, |s| s.len());
        if text_len <= ctx.max_log_value {
            line.fields.push(("value", j));
        } else {
            line.fields.push(("value", J::Null));
            line.fields.push((
                "value_omitted",
                J::from(format!("{text_len} characters of JSON")),
            ));
        }
    }

    fn map(
        &mut self,
        ctx: &AdapterCtx,
        kind: u32,
        body: &[u8],
        m: ahc::ClientMsg,
        line: &mut Line,
        hex_limit: &mut usize,
    ) -> Option<ClientMsg> {
        use ahc::ClientMsg as W;
        // the decoded value for the log, the Python's `value` (kinds with a definition)
        let logged_value = |line: &mut Line| {
            if let Ok(b) = ahc::decode_client(ctx.schema, kind, body) {
                Self::value_fields(ctx, &b.value, line);
            }
        };
        Some(match m {
            W::Join(_) => {
                logged_value(line);
                return None; // the router's (frontier-host service): a join never reaches an instance as a client message
            }
            W::Refresh { bubble } => {
                logged_value(line);
                if bubble >= 0 {
                    self.refresh_bubble = Some(bubble);
                }
                ClientMsg::Refresh { bubble }
            }
            W::AuthoritativeData(v) => {
                Self::value_fields(ctx, &v, line);
                if let Some(t) = self.record.apply(&v) {
                    line.fields.push((
                        "transfer",
                        json!({"destination": t.destination, "source": t.source, "sequence": t.sequence, "sub_stage": t.sub_stage}),
                    ));
                }
                ClientMsg::Record(record_of(&v))
            }
            W::Keepalive => {
                logged_value(line);
                ClientMsg::Keepalive
            }
            W::MembershipAck { generation } => {
                logged_value(line);
                ClientMsg::MembershipAck { generation }
            }
            W::Heartbeat { definition } => {
                *hex_limit = 64;
                line.fields.push(("value", J::Null));
                if let Some(d) = definition {
                    line.fields
                        .push(("summary", json!({"definition": format!("0x{:08X}", d.0)})));
                }
                ClientMsg::Other { kind }
            }
            W::Allocate { count } => {
                logged_value(line);
                ClientMsg::AllocateIndices { count }
            }
            W::Free(mask) => {
                logged_value(line);
                ClientMsg::FreeIndices {
                    mask: mask_of(&mask),
                }
            }
            W::Abandon(r) => {
                logged_value(line);
                ClientMsg::Abandon {
                    bubble: r.first,
                    mask: mask_of(&r.mask),
                    owner: r.owner.unwrap_or(3),
                }
            }
            W::PurgeRequest(r) => {
                logged_value(line);
                ClientMsg::RequestPurge {
                    owner: r.first,
                    mask: mask_of(&r.mask),
                }
            }
            W::Abdicate(r) => {
                logged_value(line);
                ClientMsg::Abdicate {
                    bubble: r.first,
                    mask: mask_of(&r.mask),
                }
            }
            W::Reservation(ahc::Reservation::Request { identities, .. }) => {
                logged_value(line);
                ClientMsg::ReservePeers {
                    identities: identities
                        .iter()
                        .map(|i| frontier_instance::JoinIdentity::from_image(&i.0))
                        .collect(),
                }
            }
            W::Reservation(ahc::Reservation::Release { machine, .. }) => {
                logged_value(line);
                ClientMsg::ReleasePeer {
                    machine: frontier_instance::MachineId(machine),
                }
            }
            W::PeerLeave { .. } => {
                logged_value(line);
                ClientMsg::Leave
            }
            W::Incident(inc) => {
                *hex_limit = 64;
                let records: Vec<Vec<u16>> = inc
                    .records
                    .iter()
                    .map(|r| r.iter().map(|x| *x as u16).collect())
                    .collect();
                line.fields.push(("value", J::Null));
                // who killed whom (activityhost.kill_parties; tests/kills.rs: 16,124 / 16,124 equal to the Python's)
                let parties = crate::incident::kill_parties(ctx.schema, &inc.data);
                let party_json = |p: &frontier_instance::Party| {
                    json!({"ai": p.player.is_none(), "character": p.player,
                           "type_hash": p.type_hash.map(|h| format!("{h:08X}"))})
                };
                let mut summary = json!({"ints": if records.len() == 1 { json!(records[0]) } else { json!(records) },
                                         "data_bytes": inc.data.len()});
                if let Some(p) = &parties {
                    summary["killer"] = party_json(&p.killer);
                    summary["victim"] = party_json(&p.victim);
                    if let Some(pos) = p.position {
                        summary["position"] = json!(pos);
                    }
                }
                line.fields.push(("incident", summary));
                ClientMsg::Incident(Arc::new(Incident {
                    records,
                    killer: parties.as_ref().map(|p| p.killer.clone()),
                    victim: parties.as_ref().map(|p| p.victim.clone()),
                    data: inc.data,
                    ..Incident::default()
                }))
            }
            W::LagSwitch { .. } | W::ConnectionQuality { .. } | W::Other(_) | W::Unknown { .. } => {
                if kinds::c2h_definition(kind).is_some() {
                    logged_value(line);
                }
                ClientMsg::Other { kind }
            }
            W::SenseUpdate(bytes) => {
                *hex_limit = 64;
                let dumps = &ctx.dumps;
                match sense::decode_sense_update(ctx.schema, &bytes, |s| dumps.sense_of(s)) {
                    Ok(u) => {
                        let rows: Vec<SenseRow> = u
                            .rows
                            .iter()
                            // only the rows that changed, with their values (the Python skipped `changed: 0`; V5-7)
                            .filter(|r| r.changed == Some(true))
                            .filter_map(|r| {
                                Some(SenseRow {
                                    slot: slot_key(r.slot),
                                    value: record_of(r.value.as_ref()?),
                                })
                            })
                            .collect();
                        // ServerRE-log (Y8): the Python's ah_sense_log "auto" - the decoded rows {bundle, type, index, changed, value}
                        // when they fit ah_max_log_value JSON characters (plan_pt8t2c looks for a row's "index"), else the slot list
                        let full: Vec<J> = u
                            .rows
                            .iter()
                            .map(|r| {
                                let mut o = json!({"bundle": format!("{:08X}", r.slot.bundle), "type": r.slot.slot_type,
                                                   "index": r.slot.index, "changed": r.changed.map(i64::from)});
                                if let Some(v) = &r.value {
                                    o["value"] = logform::log_json(v);
                                }
                                if let Some(q) = r.sequence {
                                    o["sequence"] = J::from(q);
                                }
                                o
                            })
                            .collect();
                        let mut sense = json!({"first": i64::from(u.first), "epoch": u.epoch, "flag": i64::from(u.flag),
                                               "rows": full, "stopped": u.stopped});
                        let text_len =
                            serde_json::to_string(&sense).map_or(usize::MAX, |t| t.len());
                        if text_len > ctx.max_log_value {
                            sense["rows"] = J::Null;
                            if let Some(o) = sense.as_object_mut() {
                                o.remove("rows");
                            }
                            sense["row_slots"] = u
                                .rows
                                .iter()
                                .map(|r| {
                                    json!([
                                        format!("{:08X}", r.slot.bundle),
                                        r.slot.slot_type,
                                        r.slot.index,
                                        r.changed.map(i64::from)
                                    ])
                                })
                                .collect::<Vec<_>>()
                                .into();
                            line.fields.push((
                                "sense_omitted",
                                J::from(format!("{text_len} characters of JSON")),
                            ));
                        }
                        line.fields.push(("sense", sense));
                        ClientMsg::Sense(Arc::new(SenseUpdate { rows }))
                    }
                    Err(e) => {
                        line.fields
                            .push(("sense_undecodable", J::from(e.to_string())));
                        ClientMsg::Other { kind }
                    }
                }
            }
        })
    }
}

/// One encoded host message.
#[derive(Debug, Clone)]
pub struct Encoded {
    pub kind: u32,
    pub step: &'static str,
    pub body: Arc<Vec<u8>>,
    /// the step's own ah_send fields (after the envelope fields)
    pub fields: Vec<(&'static str, J)>,
}

/// Why a host message was not sent (logged as ah_send sent=false, as the Python's).
#[derive(Debug, Clone)]
pub struct NotSent {
    pub step: &'static str,
    pub reason: String,
}

/// Builds the bodies of one instance (the schema and the scenario's dumps); keeps the last membership it encoded, because the
/// same body goes to every member when no per-receiver part differs (one encode per transfer ack instead of one per member).
#[derive(Default)]
pub struct Encoder {
    last_membership: Option<(Box<frontier_instance::Membership>, Arc<Vec<u8>>)>,
}

fn table_of(states: usize, t: &AuthTable) -> AuthorityTable {
    // activityhost Instance.table_entries: a released row names no machine = 8 zero bytes; a real release (heir guard) is no
    // machine with the release bool set
    AuthorityTable {
        bubble_count: Some(states as i32),
        entries: t
            .iter()
            .map(|(b, r)| {
                let machine = match (r.machine, r.release) {
                    (Some(m), _) => Some(m.0),
                    (None, false) => Some([0u8; 8]),
                    (None, true) => None,
                };
                (
                    *b,
                    AuthorityEntry {
                        machine,
                        sequence: Some(r.sequence),
                        flag: r.release,
                    },
                )
            })
            .collect(),
    }
}

fn authority_json(t: &AuthTable) -> J {
    J::Object(
        t.iter()
            .map(|(b, r)| (b.to_string(), J::from(r.sequence)))
            .collect::<Map<_, _>>(),
    )
}

fn lifetime_value(l: &LifetimeRow) -> Value {
    let mut b = LifetimeBody::new(l.state as i8);
    b.flag = l.joinable as u8;
    b.time_of_day = l.time_of_day.map(|t| t as f64);
    if let Some((h, z)) = l.spawn_override {
        b.spawn_bubble = h;
        b.spawn_zone = z;
    }
    b.value()
}

impl Encoder {
    fn row(ctx: &AdapterCtx, r: &SensorRow) -> Result<WireRow, String> {
        let slot = slot_ref(r.slot);
        // the Sense bit: the scenario's dumps when they know the slot (the client's truth: the Python's defend HUD rows set it
        // wrong before FR23-J and shifted every later row of a snapshot, NOTES_V2 V2-4), else the feature's SensorRow.sense
        let has_sense = match ctx.dumps.defs_of(slot) {
            Some((_, s)) => s.is_some(),
            None => r.sense,
        };
        let sense = if has_sense {
            SensePart::Absent
        } else {
            SensePart::NoSense
        };
        let value = match &r.body {
            RowBody::Reset => None,
            RowBody::Value(v) => Some(value_of(v)),
        };
        let payload = sensor::auth_payload(
            ctx.schema,
            Some(Handle(r.auth)),
            value.as_ref(),
            r.reset,
            &sense,
        )
        .map_err(|e| {
            format!(
                "row {:08X}/{}/{}: {e}",
                r.slot.bundle, r.slot.kind, r.slot.index
            )
        })?;
        Ok(WireRow { slot, payload })
    }

    fn lifetime_row(
        ctx: &AdapterCtx,
        bubble: Option<i32>,
        l: &LifetimeRow,
    ) -> Result<Option<(WireRow, SlotRef)>, String> {
        let Some(life) = ctx.dumps.lifetime() else {
            return Ok(None);
        };
        let mut bodies = BTreeMap::new();
        bodies.insert(life.slot, lifetime_value(l));
        let rows = sensor::snapshot_rows(ctx.schema, std::slice::from_ref(life), bubble, &bodies)
            .map_err(|e| e.to_string())?;
        Ok(rows.into_iter().next().map(|r| (r, life.slot)))
    }

    /// One host message for one member -> its body, or why it is not sent.
    pub fn encode(
        &mut self,
        ctx: &AdapterCtx,
        link: &LinkAdapter,
        msg: &HostMsg,
    ) -> Result<Encoded, NotSent> {
        let s = ctx.schema;
        let fail = |step: &'static str| {
            move |e: frontier_ah::AhError| NotSent {
                step,
                reason: e.to_string(),
            }
        };
        let enc = |kind, step, body: Vec<u8>, fields| {
            Ok(Encoded {
                kind,
                step,
                body: Arc::new(body),
                fields,
            })
        };
        match msg {
            HostMsg::JoinResult {
                result,
                epoch,
                keepalive_ms,
                host_name_from_config,
            } => {
                let name: &[u8] = if *host_name_from_config {
                    &ctx.host_name
                } else {
                    b""
                };
                let p = ahh::JoinResult::new(*result as u8, *epoch, *keepalive_ms as u16, name);
                let body = ahh::join_result(s, &link.join_body, &p).map_err(fail("join_result"))?;
                enc(
                    4,
                    "join_result",
                    body,
                    vec![
                        ("result", J::from(*result)),
                        ("accepted", J::from(*result == 0)),
                        ("epoch", J::from(*epoch)),
                        ("keepalive_ms", J::from(*keepalive_ms)),
                    ],
                )
            }
            HostMsg::EntitySlots { indices, why } => {
                let body = ahh::entity_slots_from_mask(s, &wire_mask(indices))
                    .map_err(fail("entity_slots"))?;
                let step = if *why == SlotsWhy::Join {
                    "entity_slots"
                } else {
                    "entity_indices"
                };
                let ranges = indices.ranges();
                enc(
                    0,
                    step,
                    body,
                    vec![
                        ("slots", J::from(indices.count())),
                        (
                            "indices",
                            J::from(ranges.chars().take(400).collect::<String>()),
                        ),
                    ],
                )
            }
            HostMsg::Membership(m) if m.boot.is_some() => {
                // join_watchdog_x360 boot_body: {+0 generation, +4 1, the receiver's own entry +0x248 = reason} (FR23-J)
                let (index, reason) = m.boot.unwrap_or_default();
                let v = frontier_codec::Value::st([
                    (0, frontier_codec::Value::Int(m.generation as i128)),
                    (4, frontier_codec::Value::Int(1)),
                    (
                        8,
                        frontier_codec::Value::st([(
                            u32::from(index) * 0x250,
                            frontier_codec::Value::st([(
                                0x248,
                                frontier_codec::Value::Int(reason as i128),
                            )]),
                        )]),
                    ),
                ]);
                let img = s
                    .value_to_image(frontier_ah::kinds::def::MEMBERSHIP.into(), &v)
                    .map_err(frontier_ah::AhError::from)
                    .map_err(fail("join_watchdog_boot"))?;
                let body = frontier_ah::host::encode_h2c(s, 11, &img)
                    .map_err(fail("join_watchdog_boot"))?;
                Ok(Encoded {
                    kind: 11,
                    step: "join_watchdog_boot",
                    body: Arc::new(body),
                    fields: vec![
                        ("generation", J::from(m.generation)),
                        ("boot_reason", J::from(reason)),
                        ("member_index", J::from(index)),
                    ],
                })
            }
            HostMsg::Membership(m) => {
                let body = match &self.last_membership {
                    Some((prev, b)) if **prev == **m => b.clone(),
                    _ => {
                        let wire = ahh::Membership {
                            generation: m.generation,
                            second: 1,
                            members: m
                                .members
                                .iter()
                                .map(|(i, id)| (*i, Identity(id.to_image())))
                                .collect(),
                            client_data: m
                                .client_data
                                .iter()
                                .map(|c| MemberRecord {
                                    index: c.index,
                                    record: value_of(&c.record),
                                    sync_override: c.sync_override,
                                })
                                .collect(),
                            masks: Some(m.masks),
                            block: m.epoch.map(|epoch| MembershipBlock {
                                epoch,
                                rows: m
                                    .rows
                                    .iter()
                                    .map(|r| WireAckRow::new(r.handle, r.acks.clone()))
                                    .collect(),
                                block_byte: m.spawn_block,
                                transfer: m.order.map(|o| TransferOrder {
                                    state: o.state as i8,
                                    sync: o.sync,
                                    handle: o.handle,
                                    zone: o.zone.unwrap_or(NO_HASH),
                                }),
                                mm_host: m.mm_host.map(|x| x.0),
                            }),
                        };
                        let b = Arc::new(wire.encode(s).map_err(fail("membership"))?);
                        self.last_membership = Some((m.clone(), b.clone()));
                        b
                    }
                };
                let rows: Vec<J> = m
                    .rows
                    .iter()
                    .map(|r| {
                        json!({"id": r.handle, "ack": J::Object(r.acks.iter().map(|(k, v)| (k.to_string(), J::from(*v))).collect())})
                    })
                    .collect();
                Ok(Encoded {
                    kind: 11,
                    step: "membership",
                    body,
                    fields: vec![
                        ("generation", J::from(m.generation)),
                        ("delta", J::from(m.epoch.is_none())),
                        ("epoch", m.epoch.map_or(J::Null, J::from)),
                        (
                            "transfer_order",
                            m.order.map_or(J::Null, |o| json!({"state": o.state, "sync": o.sync, "handle": o.handle, "zone": o.zone})),
                        ),
                        ("members", J::from(m.members.len())),
                        ("rows", if rows.is_empty() { J::Null } else { J::Array(rows) }),
                        ("client_data_relayed", J::from(!m.client_data.is_empty())),
                        ("reason", J::from(format!("{:?}", m.reason))),
                        ("spawn_block", m.spawn_block.map_or(J::Null, J::from)),
                    ],
                })
            }
            HostMsg::ActivityState => {
                let sc = &ctx.scenario;
                let mut g = GlobalActivityState::new(
                    sc.name.as_bytes(),
                    sc.bubble_states.iter().map(|x| *x as i8).collect(),
                );
                g.activity_index = sc.activity_index as i16;
                g.s32_54 = sc.start_bubble;
                g.family_checksum = sc.family_checksum;
                g.activity_checksum = sc.activity_checksum;
                if let Some(t) = sc.server_time {
                    g.server_time = t;
                }
                g.settings = ctx.settings.clone();
                let body = g.encode(s).map_err(fail("activity_state"))?;
                enc(
                    1,
                    "activity_state",
                    body,
                    vec![
                        ("scenario", J::from(sc.name.clone())),
                        ("bubble_count", J::from(sc.bubble_states.len())),
                        ("bubble_states", J::from(sc.bubble_states.clone())),
                        ("server_time", sc.server_time.map_or(J::Null, J::from)),
                        ("scenario_how", ctx.scenario_how.map_or(J::Null, J::from)),
                        ("activity_index", J::from(sc.activity_index)),
                        ("start_bubble", J::from(sc.start_bubble)),
                        (
                            "activity_checksum",
                            J::from(format!("0x{:08X}", sc.activity_checksum)),
                        ),
                    ],
                )
            }
            HostMsg::WorldGlobals { tick_ms } => {
                let body = ahh::world_globals_state(s, *tick_ms as f64, true)
                    .map_err(fail("world_globals"))?;
                enc(
                    2,
                    "world_globals",
                    body,
                    vec![("tick_ms", J::from(*tick_ms as f64))],
                )
            }
            HostMsg::Snapshot(sn) => {
                let bubble = sn.bubble.map(i32::from);
                let dump_bubble = bubble
                    .or(link.refresh_bubble)
                    .unwrap_or(ctx.scenario.start_bubble >> 3);
                let Some(dump) = ctx.dumps.for_bubble(dump_bubble) else {
                    return Err(NotSent {
                        step: "snapshot",
                        reason: format!(
                            "no sensor dump for bubble {dump_bubble} ({}): the scenario's sensor slots are not known",
                            ctx.dumps.pattern.as_deref().unwrap_or("no ah_sensors_file")
                        ),
                    });
                };
                let mut bodies = BTreeMap::new();
                if let Some(life) = &dump.lifetime {
                    bodies.insert(life.slot, lifetime_value(&sn.lifetime));
                }
                let mut rows = sensor::snapshot_rows(s, &dump.slots, bubble, &bodies)
                    .map_err(fail("snapshot"))?;
                // the features' rows lie over the dump's reset rows (a slot not in this bubble's dump is appended: V5's rule 1)
                let mut pos: BTreeMap<SlotRef, usize> =
                    rows.iter().enumerate().map(|(i, r)| (r.slot, i)).collect();
                for r in &sn.rows {
                    let w = Self::row(ctx, r).map_err(|reason| NotSent {
                        step: "snapshot",
                        reason,
                    })?;
                    match pos.get(&w.slot) {
                        Some(&i) => rows[i] = w,
                        None => {
                            pos.insert(w.slot, rows.len());
                            rows.push(w);
                        }
                    }
                }
                let n = rows.len();
                let table = table_of(ctx.scenario.bubble_states.len(), &sn.table);
                let u = SensorAuthUpdate {
                    epoch: sn.epoch,
                    activity_time: sn.activity_time,
                    authority: Some(sensor::AuthorityPart {
                        promote: sensor::promote_mask(sn.promote.iter().copied()),
                        table: Some(table.image(s).map_err(fail("snapshot"))?),
                    }),
                    snapshot: true,
                    rows,
                };
                let body = u.encode(s).map_err(fail("snapshot"))?;
                enc(
                    5,
                    "snapshot",
                    body,
                    vec![
                        ("epoch", J::from(sn.epoch)),
                        ("activity_time", J::from(sn.activity_time)),
                        ("bubble", bubble.map_or(J::from(-1), J::from)),
                        ("rows", J::from(n)),
                        ("slots_in_dump", J::from(dump.slots.len())),
                        ("promote", J::from(sn.promote.clone())),
                        ("authority", authority_json(&sn.table)),
                        (
                            "authority_changed",
                            if sn.authority_changed.is_empty() {
                                J::Null
                            } else {
                                J::from(sn.authority_changed.clone())
                            },
                        ),
                        (
                            "released",
                            if sn.released.is_empty() {
                                J::Null
                            } else {
                                J::Object(
                                    sn.released
                                        .iter()
                                        .map(|(b, q)| (b.to_string(), J::from(*q)))
                                        .collect(),
                                )
                            },
                        ),
                        (
                            "lifetime_slot",
                            dump.lifetime.as_ref().map_or(J::Null, |l| {
                                json!([l.slot.bundle, l.slot.slot_type, l.slot.index])
                            }),
                        ),
                        ("lifetime_state", J::from(sn.lifetime.state)),
                        (
                            "time_of_day",
                            sn.lifetime
                                .time_of_day
                                .map_or(J::Null, |t| J::from(t as f64)),
                        ),
                    ],
                )
            }
            HostMsg::Authority(a) => {
                let table = table_of(ctx.scenario.bubble_states.len(), &a.table);
                let u = SensorAuthUpdate::authority(
                    s,
                    a.epoch,
                    a.activity_time,
                    &table,
                    sensor::promote_mask(a.promote.iter().copied()),
                )
                .map_err(fail("authority_update"))?;
                let body = u.encode(s).map_err(fail("authority_update"))?;
                let step = match a.why {
                    AuthorityWhy::Entry | AuthorityWhy::MemberLeft => "authority_update",
                    AuthorityWhy::RegrantAfterEntry if ctx.shared => "authority_update",
                    AuthorityWhy::RegrantAfterEntry => "regrant_after_entry",
                    AuthorityWhy::AbdicateRelease => "abdicate_release",
                    AuthorityWhy::AbdicateRegrant => "abdicate_regrant",
                };
                enc(
                    5,
                    step,
                    body,
                    vec![
                        ("epoch", J::from(a.epoch)),
                        ("activity_time", J::from(a.activity_time)),
                        ("changed", J::from(a.changed.clone())),
                        ("rows", J::from(0)),
                        ("promote", J::from(a.promote.clone())),
                        ("authority", authority_json(&a.table)),
                        ("reason", J::from(format!("{:?}", a.why))),
                    ],
                )
            }
            HostMsg::Rows(r) => {
                let step = match r.why {
                    RowsWhy::Spawn => "spawn",
                    RowsWhy::TimeOfDay => "time_of_day",
                    RowsWhy::SpawnZone => "beat",
                    RowsWhy::Feature => "beat",
                };
                let mut rows = Vec::with_capacity(r.rows.len() + 1);
                let mut life_slot = None;
                // ServerRE-log (Y8): `_describe_rows` of the beat's ah_send line - with_body [{slot, bundle, type, index, auth,
                // payload_bits}], reset_only [[bundle, type, index]] (the plans read bundle / type / index; no slot numbers here)
                let (mut with_body, mut reset_only) = (Vec::new(), Vec::new());
                if let Some(l) = &r.lifetime {
                    let bubble = link.refresh_bubble;
                    if let Some((row, slot)) = Self::lifetime_row(ctx, bubble, l)
                        .map_err(|reason| NotSent { step, reason })?
                    {
                        let auth = ctx.dumps.lifetime().and_then(|i| i.auth);
                        with_body.push(
                            json!({"slot": J::Null, "bundle": format!("{:08X}", slot.bundle),
                            "type": slot.slot_type, "index": slot.index,
                            "auth": auth.map_or(J::Null, |h| J::from(format!("{:08X}", h.0))),
                            "payload_bits": row.payload.bit_len()}),
                        );
                        rows.push(row);
                        life_slot = Some(slot);
                    }
                }
                for x in &r.rows {
                    let w = Self::row(ctx, x).map_err(|reason| NotSent { step, reason })?;
                    match x.body {
                        RowBody::Reset => {
                            reset_only.push(json!([x.slot.bundle, x.slot.kind, x.slot.index]))
                        }
                        RowBody::Value(_) => with_body.push(json!({"slot": J::Null,
                            "bundle": format!("{:08X}", x.slot.bundle), "type": x.slot.kind, "index": x.slot.index,
                            "auth": format!("{:08X}", x.auth), "payload_bits": w.payload.bit_len()})),
                    }
                    rows.push(w);
                }
                if rows.is_empty() {
                    return Err(NotSent {
                        step,
                        reason:
                            "no Lifetime slot (type 16) in the sensor dump and no row for this step"
                                .into(),
                    });
                }
                let n = rows.len();
                let u = SensorAuthUpdate {
                    epoch: r.epoch,
                    activity_time: r.activity_time,
                    authority: None,
                    snapshot: false,
                    rows,
                };
                let body = u.encode(s).map_err(fail("rows"))?;
                let mut fields = vec![
                    ("epoch", J::from(r.epoch)),
                    ("activity_time", J::from(r.activity_time)),
                    ("rows", J::from(n)),
                    (
                        "lifetime_slot",
                        life_slot.map_or(J::Null, |l| json!([l.bundle, l.slot_type, l.index])),
                    ),
                    (
                        "lifetime_state",
                        r.lifetime.as_ref().map_or(J::Null, |l| J::from(l.state)),
                    ),
                    (
                        "time_of_day",
                        r.lifetime
                            .as_ref()
                            .and_then(|l| l.time_of_day)
                            .map_or(J::Null, |t| J::from(t as f64)),
                    ),
                ];
                if step == "beat" {
                    fields.push(("with_body", J::Array(with_body)));
                    fields.push(("reset_only", J::Array(reset_only)));
                }
                enc(5, step, body, fields)
            }
            HostMsg::Idle {
                epoch,
                activity_time,
            } => {
                let body = SensorAuthUpdate::idle(*epoch, *activity_time)
                    .encode(s)
                    .map_err(fail("tick"))?;
                enc(
                    5,
                    "tick",
                    body,
                    vec![
                        ("epoch", J::from(*epoch)),
                        ("activity_time", J::from(*activity_time)),
                    ],
                )
            }
            HostMsg::Claim {
                epoch,
                mask,
                owner,
                why,
            } => {
                let body =
                    ahh::claim(s, *epoch, &wire_mask(mask), *owner).map_err(fail("claim"))?;
                let step = match why {
                    ClaimWhy::Abandoned => "claim_abandoned",
                    ClaimWhy::Leaver { .. } => "claim_leaver",
                };
                enc(
                    23,
                    step,
                    body,
                    vec![
                        ("epoch", J::from(*epoch)),
                        ("owner", J::from(*owner)),
                        ("count", J::from(mask.count())),
                        (
                            "indices",
                            J::from(mask.ranges().chars().take(400).collect::<String>()),
                        ),
                    ],
                )
            }
            HostMsg::Purge {
                owner,
                sequence,
                mask,
                why,
            } => {
                let body =
                    ahh::purge(s, *owner, *sequence, &wire_mask(mask)).map_err(fail("purge"))?;
                let step = match why {
                    PurgeWhy::Requested => "purge_abandoned",
                    PurgeWhy::Handoff => "purge_handoff",
                    PurgeWhy::Leaver { .. } => "purge_leaver",
                    PurgeWhy::Lockstep => "purge_lockstep",
                };
                enc(
                    24,
                    step,
                    body,
                    vec![
                        ("sequence", J::from(*sequence)),
                        ("owner", J::from(*owner)),
                        ("count", J::from(mask.count())),
                        (
                            "indices",
                            J::from(mask.ranges().chars().take(400).collect::<String>()),
                        ),
                    ],
                )
            }
            HostMsg::AdvanceEpoch { sequence } => {
                let body =
                    ahh::advance_replication_epoch(s, *sequence).map_err(fail("advance_epoch"))?;
                enc(
                    42,
                    "advance_epoch",
                    body,
                    vec![("sequence", J::from(*sequence))],
                )
            }
        }
    }

    /// The ah_send line of an encoded message (activityhost `_notify`).
    pub fn send_line(
        ctx: &AdapterCtx,
        link: &LinkAdapter,
        e: &Encoded,
        payload_len: usize,
        broadcast: bool,
    ) -> Line {
        let mut l = Line::new("ah_send")
            .f("step", e.step)
            .f("kind", e.kind)
            .opt("kind_name", kinds::name(e.kind))
            .f("bap", "0x09")
            .f("push_id", link.push_id)
            .f("session_id", host_hex(link.session))
            .f("size", payload_len)
            .f("body_size", e.body.len())
            .f("member_index", link.member_index.map_or(J::Null, J::from));
        if broadcast {
            l = l.f("shared", true);
        }
        if ctx.log_hex {
            l = l.f("body_hex", hex_cut(&e.body, 512));
        }
        l.fields.extend(e.fields.iter().cloned());
        l
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontier_instance::{AuthRow, MachineId};

    #[test]
    fn released_rows_are_eight_zero_bytes_and_releases_name_no_machine() {
        let t: AuthTable = vec![
            (
                3,
                AuthRow {
                    machine: Some(MachineId([1; 8])),
                    sequence: 2,
                    release: false,
                },
            ),
            (
                4,
                AuthRow {
                    machine: None,
                    sequence: 5,
                    release: false,
                },
            ),
            (
                5,
                AuthRow {
                    machine: None,
                    sequence: 6,
                    release: true,
                },
            ),
        ];
        let w = table_of(22, &t);
        assert_eq!(w.bubble_count, Some(22));
        assert_eq!(w.entries[&3].machine, Some([1; 8]));
        assert_eq!(
            w.entries[&4],
            AuthorityEntry {
                machine: Some([0; 8]),
                sequence: Some(5),
                flag: false
            }
        );
        assert_eq!(
            w.entries[&5],
            AuthorityEntry {
                machine: None,
                sequence: Some(6),
                flag: true
            }
        );
    }
}
