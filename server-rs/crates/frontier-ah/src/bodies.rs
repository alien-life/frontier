//! Values of the sensors' Auth states (the payload of a sensor row in sensor_auth_update), one builder per sensor class.
//!
//! Each mirrors one `ah_ref.Host.*_body` builder of `destiny_re/tools/ah_ref.py` member for member; what the client does with
//! each member is said there (and in game/ACTIVITY.md). The result is a codec [`Value`] of the sensor's Auth definition
//! ([`crate::kinds::def`]), handed to [`crate::sensor::auth_payload`].

use frontier_codec::Value;

use crate::kinds::NO_HASH;

/// A slot reference value (definition 0x808004B1): `{+0 u32 bundle, +4 s8 type, +6 s16 index}` (ah_ref.slot_reference).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SlotRef {
    pub bundle: u32,
    pub slot_type: i8,
    pub index: i16,
}

impl SlotRef {
    pub const fn new(bundle: u32, slot_type: i8, index: i16) -> SlotRef {
        SlotRef {
            bundle,
            slot_type,
            index,
        }
    }

    /// The client's "no slot" reference (sub_1486A4): the FNV basis, type -1, index -1 (ah_ref.no_slot). An all-zero
    /// reference counts as SET (bundle 0 / type 0 / index 0), so a reference that is always on the wire carries this.
    pub const NONE: SlotRef = SlotRef {
        bundle: NO_HASH,
        slot_type: -1,
        index: -1,
    };

    pub fn value(&self) -> Value {
        st([
            (0, int(self.bundle)),
            (4, int(self.slot_type)),
            (6, int(self.index)),
        ])
    }
}

pub(crate) fn st<const N: usize>(members: [(u32, Value); N]) -> Value {
    Value::st(members)
}

pub(crate) fn int<T: Into<i128>>(v: T) -> Value {
    Value::Int(v.into())
}

/// `{0: 0}`: an empty counted list (its count member at +0 is 0).
fn empty_list() -> Value {
    st([(0, int(0))])
}

/// A run of bytes as the struct-of-u8 value the codec expects for an n-byte array member (ah_ref.byte_array).
pub fn byte_array(data: &[u8]) -> Value {
    Value::st(data.iter().enumerate().map(|(i, b)| (i as u32, int(*b))))
}

/// A `size`-character array member (struct {struct {size x s8}}) holding `text` (ah_ref.chars): None when it does not fit
/// with its terminator.
pub fn chars(text: &[u8], size: usize) -> Option<Value> {
    if text.len() >= size {
        return None;
    }
    Some(st([(
        0,
        Value::st(
            text.iter()
                .enumerate()
                .map(|(i, c)| (i as u32, int(*c as i8))),
        ),
    )]))
}

/// The LIFETIME sensor's Auth state, definition 0x808008A3 (slot type 16): `ah_ref.lifetime_body`.
/// +0 s8:4 `state` = the activity state the client acts on (!= 0 ends connect state 0x21's hold, 3 = the player may spawn,
/// 7 = post game, 8 = leave); +1 bool `flag` (activityhost `ah_lifetime_joinable`); +0x984 / +0x988 the spawn override (bubble
/// handle + spawn zone name hash; -1 / no name = the client chooses); `time_of_day` (0..1) sets +0x98C = 1 and +0x990 and PAUSES
/// the client's day clock.
#[derive(Debug, Clone, PartialEq)]
pub struct LifetimeBody {
    pub state: i8,
    pub flag: u8,
    pub s32_4: i32,
    pub u32_8: u32,
    pub s32_c: i32,
    /// +0x984: the bubble handle the spawn zone override applies to (-1 = none)
    pub spawn_bubble: i32,
    /// +0x988: the spawn zone's name hash (NO_HASH = none)
    pub spawn_zone: u32,
    pub time_of_day: Option<f64>,
    /// further members by offset (the Python's `**tail`), applied last
    pub extra: Vec<(u32, Value)>,
}

impl LifetimeBody {
    pub fn new(state: i8) -> LifetimeBody {
        LifetimeBody {
            state,
            flag: 0,
            s32_4: 0,
            u32_8: 0,
            s32_c: 0,
            spawn_bubble: -1,
            spawn_zone: NO_HASH,
            time_of_day: None,
            extra: Vec::new(),
        }
    }

    pub fn value(&self) -> Value {
        let mut v = st([
            (0, int(self.state)),
            (1, int(self.flag)),
            (4, int(self.s32_4)),
            (8, int(self.u32_8)),
            (0xC, int(self.s32_c)),
            (0x10, empty_list()),
            (0x984, int(self.spawn_bubble)),
            (0x988, int(self.spawn_zone)),
        ]);
        if let Some(t) = self.time_of_day {
            v.set(0x98C, int(1));
            v.set(0x990, Value::Real(t as f32));
        }
        for (k, x) in &self.extra {
            v.set(*k, x.clone());
        }
        v
    }
}

/// The PLAYER sensor's Auth state, definition 0x808022A5 (slot type 12): `ah_ref.player_sensor_body`. +0x18 the 8-byte player
/// id (the member's CHARACTER id = identity bytes 0x18..0x20, [`player_id_of_identity`]) binds the sensor to that player; +0x21
/// s8 faction (-1 = no spawn); +0x48 bool faction assigned; +0 block {s32 bubble, u32, bool in a bubble, bool ready, bool has a
/// player object}.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerSensorBody {
    pub player_id: u64,
    pub faction: i8,
    pub assigned: bool,
    pub bubble: i32,
    pub ready: bool,
    pub has_object: bool,
    pub u32_4: u32,
    pub u8_20: u8,
    pub extra: Vec<(u32, Value)>,
}

impl PlayerSensorBody {
    pub fn new(player_id: u64) -> PlayerSensorBody {
        PlayerSensorBody {
            player_id,
            faction: 0,
            assigned: true,
            bubble: -1,
            ready: true,
            has_object: false,
            u32_4: 0,
            u8_20: 0,
            extra: Vec::new(),
        }
    }

    pub fn value(&self) -> Value {
        let r = int(self.ready as u8);
        let mut v = st([
            (
                0,
                st([
                    (0, int(self.bubble)),
                    (4, int(self.u32_4)),
                    (8, r.clone()),
                    (9, r),
                    (0xA, int(self.has_object as u8)),
                ]),
            ),
            (0x10, st([(0, Value::Real(0.0))])),
            (
                0x18,
                st([
                    (0, int(self.player_id)),
                    (8, int(self.u8_20)),
                    (9, int(self.faction)),
                    (0xC, empty_list()),
                ]),
            ),
            (0x48, int(self.assigned as u8)),
            (0x4C, int(-1)),
        ]);
        for (k, x) in &self.extra {
            v.set(*k, x.clone());
        }
        v
    }
}

/// The 8 bytes a player sensor's Auth state must carry for the member with this 0x28-byte identity: bytes 0x18..0x20, the
/// character id (ah_ref.player_id_of_identity; live, run H23b).
pub fn player_id_of_identity(identity: &[u8; 0x28]) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&identity[0x18..0x20]);
    u64::from_be_bytes(a)
}

/// The SQUAD sensor's Auth state, definition 0x8080071E: `ah_ref.squad_body`. +0x2C up to 8 s16 WANTED counts per cell;
/// +0x44 placement generation (a new value = drop and place again); +0x5D `hold` (1 / 3 = do not spawn); +0x5C `mode`; +0x40
/// AI setting; +0 / +0x54 / +0x58 location; +0x10 up to 6 name hashes; +0x48 seed; +0x4C.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SquadBody {
    pub counts: Option<Vec<i16>>,
    pub generation: Option<i32>,
    pub mode: i8,
    pub hold: i8,
    pub ai_setting: Option<i8>,
    /// (slot reference or None, +0x54, +0x58)
    pub location: Option<(Option<SlotRef>, i32, i32)>,
    pub hashes: Option<Vec<u32>>,
    pub seed: Option<u32>,
    pub x4c: Option<i32>,
    pub extra: Vec<(u32, Value)>,
}

impl SquadBody {
    /// ah_ref's defaults: `generation=1`.
    pub fn new(counts: Option<Vec<i16>>) -> SquadBody {
        SquadBody {
            counts,
            generation: Some(1),
            ..SquadBody::default()
        }
    }

    /// None when a list is longer than the definition holds (8 cells, 6 hashes), as the Python's ValueError.
    pub fn value(&self) -> Option<Value> {
        let mut v = st([(0x5C, int(self.mode)), (0x5D, int(self.hold))]);
        if let Some(c) = &self.counts {
            if c.len() > 8 {
                return None;
            }
            v.set(
                0x2C,
                st([
                    (0, int(c.len() as u32)),
                    (4, Value::List(c.iter().map(|x| Some(int(*x))).collect())),
                ]),
            );
        }
        if let Some(g) = self.generation {
            v.set(0x44, int(g));
        }
        if let Some(h) = &self.hashes {
            if h.len() > 6 {
                return None;
            }
            v.set(
                0x10,
                st([
                    (0, int(h.len() as u32)),
                    (4, Value::List(h.iter().map(|x| Some(int(*x))).collect())),
                ]),
            );
        }
        if let Some(s) = self.seed {
            v.set(0x48, int(s));
        }
        if let Some(x) = self.x4c {
            v.set(0x4C, int(x));
        }
        if let Some(a) = self.ai_setting {
            v.set(0x40, int(a));
        }
        if let Some((r, a, b)) = &self.location {
            if let Some(r) = r {
                v.set(0, r.value());
            }
            v.set(0x54, int(*a));
            v.set(0x58, int(*b));
        }
        for (k, x) in &self.extra {
            v.set(*k, x.clone());
        }
        Some(v)
    }
}

/// The ACTOR sensor's Auth state, definition 0x80800868 (slot type 2): `ah_ref.actor_body`. +6 bool spawn, +5 hold, +0 s32
/// generation, +4 mode; the command list (+0x90, codec type 38) goes in `extra`.
#[derive(Debug, Clone, PartialEq)]
pub struct ActorBody {
    pub spawn: bool,
    pub generation: i32,
    pub hold: i8,
    pub mode: i8,
    pub extra: Vec<(u32, Value)>,
}

impl ActorBody {
    pub fn new(spawn: bool) -> ActorBody {
        ActorBody {
            spawn,
            generation: 1,
            hold: 0,
            mode: 0,
            extra: Vec::new(),
        }
    }

    pub fn value(&self) -> Value {
        let mut v = st([
            (0, int(self.generation)),
            (4, int(self.mode)),
            (5, int(self.hold)),
            (6, int(self.spawn as u8)),
        ]);
        for (k, x) in &self.extra {
            v.set(*k, x.clone());
        }
        v
    }
}

/// One property record of a world object, definition 0x8080279A (the device component): three channels {s32 serial, s32 snap
/// serial, real32 value} at +0 / +0xC / +0x18 (`ah_ref.device_record`). `switch=None` = created with channel A = `a`, all
/// serials 0; `switch=Some(x)` = channel C serial `serial`, value x (snap serial too when `snap`).
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceRecord {
    pub switch: Option<f64>,
    pub serial: i32,
    pub snap: bool,
    pub a: f64,
    pub extra: Vec<(u32, Value)>,
}

impl DeviceRecord {
    pub fn new() -> DeviceRecord {
        DeviceRecord {
            switch: None,
            serial: 1,
            snap: false,
            a: 1.0,
            extra: Vec::new(),
        }
    }

    /// The polymorphic record value `{"definition": 0x8080279A, "body": ...}`.
    pub fn value(&self) -> Value {
        let on = self.switch.is_some();
        let mut body = st([
            (0, int(0)),
            (4, int(0)),
            (8, Value::Real(self.a as f32)),
            (0xC, int(0)),
            (0x10, int(0)),
            (0x14, Value::Real(0.0)),
            (0x18, int(if on { self.serial } else { 0 })),
            (0x1C, int(if self.snap && on { self.serial } else { 0 })),
            (0x20, Value::Real(self.switch.unwrap_or(0.0) as f32)),
        ]);
        for (k, x) in &self.extra {
            body.set(*k, x.clone());
        }
        Value::Poly {
            definition: Some(crate::kinds::def::DEVICE_RECORD.into()),
            body: Some(Box::new(body)),
        }
    }
}

impl Default for DeviceRecord {
    fn default() -> DeviceRecord {
        DeviceRecord::new()
    }
}

/// The WORLD-OBJECT sensor's Auth state, definition 0x808007D9 (slot type 4): `ah_ref.object_body`. +4 bool exists, +0 s32
/// generation, +8 slot reference (always on the wire; default "no slot"), +0x10 up to three property records.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectBody {
    pub exists: bool,
    pub generation: i32,
    pub reference: Option<SlotRef>,
    pub records: Vec<DeviceRecord>,
    pub extra: Vec<(u32, Value)>,
}

impl ObjectBody {
    pub fn new(exists: bool) -> ObjectBody {
        ObjectBody {
            exists,
            generation: 1,
            reference: None,
            records: Vec::new(),
            extra: Vec::new(),
        }
    }

    /// None with more than three records (the Python's ValueError).
    pub fn value(&self) -> Option<Value> {
        if self.records.len() > 3 {
            return None;
        }
        let mut plist = st([(0, int(self.records.len() as u32))]);
        if !self.records.is_empty() {
            plist.set(
                0x10,
                Value::List(self.records.iter().map(|r| Some(r.value())).collect()),
            );
        }
        let mut v = st([
            (0, int(self.generation)),
            (4, int(self.exists as u8)),
            (8, self.reference.unwrap_or(SlotRef::NONE).value()),
            (0x10, plist),
        ]);
        for (k, x) in &self.extra {
            v.set(*k, x.clone());
        }
        Some(v)
    }
}

/// The SEQUENCE sensor's Auth state, definition 0x808029A1 (slot type 5): `ah_ref.sequence_body`. +0 s32 start (activity
/// time), +4 u8 serial (a change plays; 0xFF stops), +8 up to three {u32 name hash, u32 bits} variants, +0x24 slot reference.
#[derive(Debug, Clone, PartialEq)]
pub struct SequenceBody {
    pub start: i32,
    pub serial: i64,
    pub variants: Vec<(u32, u32)>,
    pub reference: Option<SlotRef>,
    pub extra: Vec<(u32, Value)>,
}

impl SequenceBody {
    pub fn new(start: i32) -> SequenceBody {
        SequenceBody {
            start,
            serial: 1,
            variants: Vec::new(),
            reference: None,
            extra: Vec::new(),
        }
    }

    pub fn value(&self) -> Value {
        let variants = Value::List(
            self.variants
                .iter()
                .map(|(a, b)| Some(st([(0, int(*a)), (4, int(*b))])))
                .collect::<Vec<_>>(),
        );
        let mut v = st([
            (0, int(self.start)),
            (4, int(self.serial & 0xFF)),
            (8, st([(0, int(self.variants.len() as u32)), (4, variants)])),
            (0x24, self.reference.unwrap_or(SlotRef::NONE).value()),
        ]);
        for (k, x) in &self.extra {
            v.set(*k, x.clone());
        }
        v
    }
}

/// The PLAYER-OBJECTIVE sensor's Auth state, definition 0x80802A1B (slot type 32): `ah_ref.player_objective_body`. +0 s8 state,
/// +0x2C0 s32 player mask (-1 = everybody), +4 reference, +0x38 target, +0x2C4 progress.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerObjectiveBody {
    pub state: i8,
    pub players: i32,
    pub reference: Option<SlotRef>,
    pub target: Option<SlotRef>,
    pub progress: Option<i32>,
    pub extra: Vec<(u32, Value)>,
}

impl PlayerObjectiveBody {
    pub fn new(state: i8) -> PlayerObjectiveBody {
        PlayerObjectiveBody {
            state,
            players: -1,
            reference: None,
            target: None,
            progress: None,
            extra: Vec::new(),
        }
    }

    pub fn value(&self) -> Value {
        let mut v = st([(0, int(self.state)), (0x2C0, int(self.players))]);
        if let Some(r) = self.reference {
            v.set(4, r.value());
        }
        if let Some(t) = self.target {
            v.set(0x38, t.value());
        }
        if let Some(p) = self.progress {
            v.set(0x2C4, int(p));
        }
        for (k, x) in &self.extra {
            v.set(*k, x.clone());
        }
        v
    }
}

/// The PLAYER-TRIGGER sensor's Auth state, definition 0x80800463 (slot type 29): `ah_ref.trigger_body` {+0 bool armed,
/// +4 s32 since}.
pub fn trigger_body(armed: bool, since: i32) -> Value {
    st([(0, int(armed as u8)), (4, int(since))])
}

/// The CINEMATIC sensor's Auth state, definition 0x8080254D (slot type 6): `ah_ref.cinematic_body`.
#[derive(Debug, Clone, PartialEq)]
pub struct CinematicBody {
    pub start: i32,
    pub serial: u32,
    pub playing: bool,
    pub team: i8,
    pub extra: Vec<(u32, Value)>,
}

impl CinematicBody {
    pub fn new(start: i32) -> CinematicBody {
        CinematicBody {
            start,
            serial: 1,
            playing: true,
            team: -1,
            extra: Vec::new(),
        }
    }

    pub fn value(&self) -> Value {
        let mut v = st([
            (0, int(self.start)),
            (4, int(self.serial)),
            (8, int(self.playing as u8)),
            (9, int(0)),
            (0xC, SlotRef::NONE.value()),
            (0x14, int(self.team)),
            (0x18, empty_list()),
            (0x9C, empty_list()),
        ]);
        for (k, x) in &self.extra {
            v.set(*k, x.clone());
        }
        v
    }
}
