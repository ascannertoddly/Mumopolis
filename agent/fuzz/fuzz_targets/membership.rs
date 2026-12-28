//! Membership operations from another agent, merged into a real group.
#![no_main]
use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use mumo_core::crypto::decode;
use mumo_core::identity::Identity;
use mumo_core::membership::{Log, SignedOp};

fuzz_target!(|data: &[u8]| {
    static GROUP: OnceLock<([u8; 32], Vec<SignedOp>)> = OnceLock::new();
    let (id, ops) = GROUP.get_or_init(|| {
        let (log, _) = Log::create(&Identity::generate(), "g", "a").expect("a new group");
        (log.group(), log.ops())
    });
    let Ok(received) = decode::<Vec<SignedOp>>(data, 64 * 1024) else {
        return;
    };
    let mut log = Log::load(*id, ops.clone()).expect("our own group");
    if log.merge(received).is_ok() {
        let _ = log.state();
    }
});
