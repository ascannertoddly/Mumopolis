//! SEC-4: invite links come from anywhere.
#![no_main]
use libfuzzer_sys::fuzz_target;
use mumo_core::invite::{Invite, PREFIX};

fuzz_target!(|data: &str| {
    let _ = Invite::parse(data);
    let _ = Invite::parse(&format!("{PREFIX}{data}"));
});
