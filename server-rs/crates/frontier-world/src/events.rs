//! Events of the bus (frontier_instance::WorldEvent) as the WorldServer reads them: whose they are. The content events
//! (V5's ContentEvent: loot, kills, deaths, activity completion, chains) name a CHARACTER; the service finds its account in
//! the book and forwards the event to that player's actor.

use frontier_instance::{ContentEvent, WorldEvent};

/// The character an event concerns, if any.
pub fn character_of(e: &WorldEvent) -> Option<i64> {
    match e {
        WorldEvent::MemberJoined { character_id, .. }
        | WorldEvent::MemberLeft { character_id, .. } => Some(*character_id),
        WorldEvent::Content(c) => match c {
            ContentEvent::Loot(l) => Some(l.character_id),
            ContentEvent::UnitKill { character_id, .. }
            | ContentEvent::PlayerDeath { character_id, .. }
            | ContentEvent::ActivityComplete { character_id, .. }
            | ContentEvent::Chain { character_id, .. }
            | ContentEvent::MissionEnd { character_id, .. } => Some(*character_id),
            _ => None,
        },
        // (econ_income _owner: character_id, else the first of character_ids: a public event names its participants)
        WorldEvent::Custom { data, .. } => {
            let f = custom_fields(data)?;
            f.get("character_id")
                .and_then(serde_json::Value::as_i64)
                .or_else(|| f.get("character_ids")?.as_array()?.first()?.as_i64())
        }
    }
}

/// The named fields of a `WorldEvent::Custom` (frontier_features::cosmo::custom_event: xdr_events.emit(topic, **fields)).
pub fn custom_fields(data: &frontier_instance::Record) -> Option<&serde_json::Value> {
    match data {
        frontier_instance::Record::Other(o) => o.0.downcast_ref::<serde_json::Value>(),
        _ => None,
    }
}

/// The account an event names directly (membership events).
pub fn account_of(e: &WorldEvent) -> Option<u64> {
    match e {
        WorldEvent::MemberJoined { account_id, .. } | WorldEvent::MemberLeft { account_id, .. } => {
            Some(*account_id as u64)
        }
        _ => None,
    }
}
