//! V2's requests (NOTES_V2 "What others need"): a refresh into a bubble without a sensor dump gets no snapshot and changes no
//! authority (Instance::set_dumped_bubbles); log lines carry the member link they are about (LogNote.link).

mod common;
use common::*;
use frontier_instance::*;

#[test]
fn undumped_bubble_refused_before_authority() {
    let mut s = Scene::new(InstanceConfig::default());
    s.inst.set_dumped_bubbles(Some(vec![7]));
    s.enter1("A", 7);
    let before = s.rows();
    let m = s.mark();
    s.enter("A", 13, Some(7), 3, None);
    assert!(
        snapshots(&s.sent("A", m)).is_empty(),
        "no snapshot of an undumped bubble"
    );
    assert_eq!(s.rows(), before, "no authority change");
    let refused = s.logs("ah_send");
    assert!(refused
        .iter()
        .any(|n| n.get("reason").is_some() && n.link == Some(link("A"))));
    // a dumped bubble still gets its snapshot
    let m = s.mark();
    s.enter("A", 7, Some(13), 4, None);
    assert_eq!(snapshots(&s.sent("A", m)).len(), 1);
}

#[test]
fn log_lines_name_their_link() {
    let mut s = Scene::new(InstanceConfig::default());
    s.enter1("F", 7);
    let notes: Vec<LogNote> = s
        .out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Log(n) => Some(n.clone()),
            _ => None,
        })
        .collect();
    assert!(!notes.is_empty());
    assert!(
        notes.iter().all(|n| n.link.is_some()),
        "every core line of a member's input names a link"
    );
    assert!(notes.iter().any(|n| n.link == Some(link("F"))));
}

/// V4's request: the activity a member launched rides on MemberJoined (both the feature event and the world event): its link's
/// own 0x06 (`set_join_activity`), else the instance's activity (a follower).
#[test]
fn member_joined_carries_the_activity_index() {
    let mut s = Scene::bare(InstanceConfig::default());
    s.inst.set_join_activity(link("A"), 427);
    s.join("A", MA, 21, 22);
    s.join("F", MF, 23, 24);
    let joined: Vec<(i64, i32)> = s
        .out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(WorldEvent::MemberJoined {
                character_id,
                activity_index,
                ..
            }) => Some((*character_id, *activity_index)),
            _ => None,
        })
        .collect();
    let own = s.inst.view().scenario().activity_index;
    assert_eq!(joined, vec![(22, 427), (24, own)]);
    assert_eq!(s.inst.view().member(link("A")).unwrap().activity_index, 427);
}
