//! SEC-4: the handshake and everything after it, as received.
#![no_main]
use libfuzzer_sys::fuzz_target;
use mumo_core::crypto::decode;
use mumo_core::wire::{ToHost, ToMember, MAX_MEMBER_FRAME, MAX_STRANGER_FRAME};

fuzz_target!(|data: &[u8]| {
    if let Ok(ToHost::Hello { device, .. }) = decode::<ToHost>(data, MAX_STRANGER_FRAME) {
        let _ = device.verify();
    }
    let _ = decode::<ToHost>(data, MAX_MEMBER_FRAME);
    let _ = decode::<ToMember>(data, MAX_MEMBER_FRAME);
});
