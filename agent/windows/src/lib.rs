//! The few Windows calls the agent needs (ARC-10): key protection with DPAPI
//! (ID-2, SEC-5) and making sure the voice server stops with the agent.
#![cfg(windows)]

use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

/// HST-3: whether the PC runs on its battery just now.
pub fn on_battery() -> bool {
    let mut status = SYSTEM_POWER_STATUS {
        ACLineStatus: 255,
        BatteryFlag: 255,
        BatteryLifePercent: 255,
        SystemStatusFlag: 0,
        BatteryLifeTime: 0,
        BatteryFullLifeTime: 0,
    };
    // SAFETY: `status` is ours and large enough.
    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    // 0 is "not on mains"; unknown is not counted against anyone.
    ok != 0 && status.ACLineStatus == 0
}

fn blob(data: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len()).map_err(|_| io::ErrorKind::InvalidInput)?,
        pbData: data.as_ptr().cast_mut(),
    })
}

/// Copy a DPAPI result and release its memory.
///
/// # Safety
/// `out` must have been filled by a successful DPAPI call.
unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let data = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
    // Plain keys must not stay in memory that we hand back to the system.
    std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
    LocalFree(out.pbData.cast());
    data
}

/// Encrypt so that only this Windows user on this PC can read it.
pub fn protect(plain: &[u8]) -> io::Result<Vec<u8>> {
    let input = blob(plain)?;
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: `input` borrows `plain` for the call, which only reads it, and
    // `out` is ours.
    unsafe {
        let ok = CryptProtectData(
            &input,
            null(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        );
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(take(out))
    }
}

pub fn unprotect(stored: &[u8]) -> io::Result<Vec<u8>> {
    let input = blob(stored)?;
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: as in `protect`.
    unsafe {
        let ok = CryptUnprotectData(
            &input,
            null_mut(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        );
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(take(out))
    }
}

/// Processes put in this group are ended by Windows when it is dropped, or
/// when this process dies for any reason.
pub struct KillTogether(OwnedHandle);

impl KillTogether {
    pub fn new() -> io::Result<Self> {
        // SAFETY: the handle is new and owned by the result; the limits struct
        // is valid for the length given.
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(job);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                size_of_val(&limits) as u32,
            );
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(job))
        }
    }

    pub fn add(&self, process: BorrowedHandle<'_>) -> io::Result<()> {
        // SAFETY: both handles are valid for the call.
        let ok =
            unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process.as_raw_handle()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sec5_id2_protected_data_round_trips_and_is_not_plain() {
        let stored = protect(b"a secret key").unwrap();
        assert!(!stored.windows(6).any(|w| w == b"secret"));
        assert_eq!(unprotect(&stored).unwrap(), b"a secret key");
        assert!(unprotect(b"junk").is_err());
    }
}
