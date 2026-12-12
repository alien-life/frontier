//! X1's requests to X3 (board 2026-10-28 05:10Z): (1) `InstanceApi::boot_member` (join_watchdog_x360 `fire`: generation + 1, a
//! membership to the booted member alone carrying its index and the boot reason, `Membership.boot`); (3) the notice event
//! (`WorldEvent::notice` / `as_notice`).

mod common;
use common::*;
use frontier_instance::*;

struct Booter;

impl Feature for Booter {
    fn name(&self) -> &'static str {
        "booter"
    }
    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        if let InstanceEvent::Command { name, args } = ev {
            if name == "boot" {
                let l = LinkId(args[0].parse().unwrap());
                assert!(api.boot_member(l, 7));
                api.publish(WorldEvent::notice(Notice {
                    account_id: 21,
                    nid: "join_watchdog".into(),
                    title: "T".into(),
                    sub: "S".into(),
                    countdown_s: None,
                    ttl_s: 8.0,
                    cls: Some("world".into()),
                    cancel: false,
                }));
            }
        }
    }
}

#[test]
fn boot_member_sends_the_boot_membership_to_that_member_only() {
    let mut s = Scene::new(InstanceConfig::default()).with_feature(Box::new(Booter));
    s.enter1("A", 7);
    s.enter1("F", 7);
    let gen0 = s.inst.view().generation();
    let (ma, mf) = (s.mark(), s.mark());
    let a = link("A");
    s.input(Input::Command(Command::Feature {
        name: "boot".into(),
        args: vec![a.0.to_string()],
    }));
    let to_a = memberships(&s.sent("A", ma));
    assert_eq!(to_a.len(), 1);
    let index = s.inst.view().member(a).unwrap().index;
    assert_eq!(to_a[0].boot, Some((index, 7)));
    assert_eq!(to_a[0].generation, gen0 + 1);
    assert_eq!(to_a[0].reason, MembershipReason::Boot);
    assert!(to_a[0].members.is_empty() && to_a[0].rows.is_empty());
    assert!(memberships(&s.sent("F", mf)).is_empty(), "nobody else");
    assert!(s.is_member("A"), "booted, not removed");
    let n: Vec<Notice> = s
        .out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(e) => e.as_notice().cloned(),
            _ => None,
        })
        .collect();
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].nid, "join_watchdog");
}

/// X1's request (board 06:31Z): `InstanceView::reserved()` lists the reservations (R216 kind 12) with their identities, and a
/// reservation the reserved console fills by joining is gone from it.
#[test]
fn reserved_lists_the_reservations() {
    let mut s = Scene::new(InstanceConfig::default());
    s.enter1("A", 7);
    let g = JoinIdentity::new(MG, 33, 303);
    s.send(
        "A",
        ClientMsg::ReservePeers {
            identities: vec![g],
        },
    );
    let r = s.inst.view().reserved();
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0].1, g);
    assert!(r[0].0 > 0);
    s.join("G", MG, 33, 303);
    assert!(s.inst.view().reserved().is_empty());
}
