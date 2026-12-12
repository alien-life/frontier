//! Y11: frontier-features' instance command (defend_feature `instance_command`, the Steppes defend's `after.form`) is the same event
//! as this crate's raid.rs `loopback`, so the host actor (actor.rs: `loopback_command` -> Input::Command) runs it.

use frontier_features::defend_feature::{instance_command, INSTANCE_COMMAND};
use frontier_host::raid::{loopback_command, LOOPBACK};
use frontier_instance::Command;

#[test]
fn the_features_instance_command_is_the_hosts_loopback() {
    assert_eq!(INSTANCE_COMMAND, LOOPBACK);
    let ev = instance_command(Command::Feature {
        name: "sandbox_ctl".into(),
        args: vec![
            "101".into(),
            "spawn".into(),
            "7".into(),
            "pm_cordon_start".into(),
        ],
    });
    match loopback_command(&ev) {
        Some(Command::Feature { name, args }) => {
            assert_eq!(name, "sandbox_ctl");
            assert_eq!(args, ["101", "spawn", "7", "pm_cordon_start"]);
        }
        other => panic!("{other:?}"),
    }
}
