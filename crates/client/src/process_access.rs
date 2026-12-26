//! Lets games see that this app is running.
//!
//! A game's `steam_api` opens the process named in `ActiveProcess\pid` with
//! `PROCESS_QUERY_INFORMATION` and says "Steam is not running" when Windows
//! refuses. Normally every program of the same user may do that. When an
//! elevated program starts this app with the user's normal token (a shell
//! replacement or launcher running as administrator does), Windows gives our
//! process the elevated program's protection instead, and the games we start
//! are refused.

use std::ffi::c_void;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{EXPLICIT_ACCESS_W, GRANT_ACCESS, GetSecurityInfo, SE_KERNEL_OBJECT, SetEntriesInAclW, SetSecurityInfo, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W};
use windows_sys::Win32::Security::{ACL, ACL_REVISION, AddMandatoryAce, DACL_SECURITY_INFORMATION, GetTokenInformation, InitializeAcl, LABEL_SECURITY_INFORMATION, NO_INHERITANCE, PSID, SID_AND_ATTRIBUTES, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TokenIntegrityLevel, TokenUser};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE};

/// What Windows gives a process by default: programs of a lower integrity
/// level can't write to it or read it.
const NO_WRITE_UP_NO_READ_UP: u32 = 0x1 | 0x2;

/// Make sure the games we start can see this process, the way `steam_api`
/// looks. Does nothing when they already can (the usual case).
pub fn let_games_see_us() -> Result<(), String> {
    if visible() {
        return Ok(());
    }
    allow_query()?;
    if !visible() {
        reset_label()?;
    }
    if !visible() {
        return Err("Windows still refuses it".into());
    }
    tracing::info!("this process was closed to the user's other programs (started by an elevated one?); games can see it now");
    Ok(())
}

/// `steam_api`'s own check, on ourselves. Games run with our token, so they
/// get the same answer.
fn visible() -> bool {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_INFORMATION, 0, GetCurrentProcessId());
        if h.is_null() {
            return false;
        }
        CloseHandle(h);
        true
    }
}

/// Add the user to the list of who may ask about this process. Only asking:
/// no reading its memory, no changing it.
fn allow_query() -> Result<(), String> {
    let user = token_sid(TokenUser)?;
    unsafe {
        let me = GetCurrentProcess();
        let (mut old, mut sd): (*mut ACL, *mut c_void) = (std::ptr::null_mut(), std::ptr::null_mut());
        check("read access list", GetSecurityInfo(me, SE_KERNEL_OBJECT, DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), &mut old, std::ptr::null_mut(), &mut sd))?;
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: PROCESS_QUERY_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: NO_INHERITANCE,
            Trustee: TRUSTEE_W { TrusteeForm: TRUSTEE_IS_SID, TrusteeType: TRUSTEE_IS_USER, ptstrName: user.sid().cast(), ..Default::default() },
        };
        let mut new: *mut ACL = std::ptr::null_mut();
        let made = check("extend access list", SetEntriesInAclW(1, &entry, old, &mut new));
        let set = made.and_then(|_| check("set access list", SetSecurityInfo(me, SE_KERNEL_OBJECT, DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), new, std::ptr::null())));
        LocalFree(new.cast());
        LocalFree(sd);
        set
    }
}

/// Mark the process with the integrity level it really runs at, not the
/// elevated one of the program that started it.
fn reset_label() -> Result<(), String> {
    let level = token_sid(TokenIntegrityLevel)?;
    // Room for the list's header and one entry; u32s keep it aligned.
    let mut buf = [0u32; 32];
    let acl: *mut ACL = buf.as_mut_ptr().cast();
    unsafe {
        if InitializeAcl(acl, std::mem::size_of_val(&buf) as u32, ACL_REVISION) == 0 || AddMandatoryAce(acl, ACL_REVISION, NO_INHERITANCE, NO_WRITE_UP_NO_READ_UP, level.sid()) == 0 {
            return Err(format!("make integrity label: error {}", GetLastError()));
        }
        check("set integrity label", SetSecurityInfo(GetCurrentProcess(), SE_KERNEL_OBJECT, LABEL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(), acl))
    }
}

fn check(what: &str, code: u32) -> Result<(), String> {
    if code == 0 { Ok(()) } else { Err(format!("{what}: error {code}")) }
}

/// A token answer that starts with a SID (`TOKEN_USER`,
/// `TOKEN_MANDATORY_LABEL`): the SID points into the same buffer.
struct TokenSid(Vec<u64>);

impl TokenSid {
    fn sid(&self) -> PSID {
        unsafe { (*self.0.as_ptr().cast::<SID_AND_ATTRIBUTES>()).Sid }
    }
}

fn token_sid(class: TOKEN_INFORMATION_CLASS) -> Result<TokenSid, String> {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(format!("open token: error {}", GetLastError()));
        }
        // Bigger than the longest SID plus its header.
        let mut buf = vec![0u64; 32];
        let mut len = 0u32;
        let ok = GetTokenInformation(token, class, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut len) != 0;
        let error = GetLastError();
        CloseHandle(token);
        if ok { Ok(TokenSid(buf)) } else { Err(format!("read token: error {error}")) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::{AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_DEBUG_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES};

    /// GitHub's Windows runners have the debug privilege on, which opens any
    /// process whatever its access list says. Players don't have it.
    fn drop_debug_privilege() {
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            assert_ne!(OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token), 0);
            let mut off = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES::default()] };
            assert_ne!(LookupPrivilegeValueW(std::ptr::null(), SE_DEBUG_NAME, &mut off.Privileges[0].Luid), 0);
            // Attributes 0 turns it off; not having it at all is fine too.
            assert_ne!(AdjustTokenPrivileges(token, 0, &off, 0, std::ptr::null_mut(), std::ptr::null_mut()), 0);
            CloseHandle(token);
        }
    }

    /// Leave the user only what an elevated starter leaves: "is it there?",
    /// not the `PROCESS_QUERY_INFORMATION` that `steam_api` asks for.
    fn close_to_the_user() {
        let user = token_sid(TokenUser).unwrap();
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: NO_INHERITANCE,
            Trustee: TRUSTEE_W { TrusteeForm: TRUSTEE_IS_SID, TrusteeType: TRUSTEE_IS_USER, ptstrName: user.sid().cast(), ..Default::default() },
        };
        unsafe {
            let mut acl: *mut ACL = std::ptr::null_mut();
            check("make", SetEntriesInAclW(1, &entry, std::ptr::null(), &mut acl)).unwrap();
            check("set", SetSecurityInfo(GetCurrentProcess(), SE_KERNEL_OBJECT, DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), acl, std::ptr::null())).unwrap();
            LocalFree(acl.cast());
        }
    }

    /// Horizon Forbidden West said "Steam is not running" when an elevated
    /// shell had started SteamInRust.
    #[test]
    fn games_can_see_us_after_an_elevated_program_started_us() {
        drop_debug_privilege();
        close_to_the_user();
        assert!(!visible(), "the test couldn't close the process");
        let_games_see_us().unwrap();
        assert!(visible());
        // Again changes nothing.
        let_games_see_us().unwrap();
        // The label can be set too (to the level we already run at).
        reset_label().unwrap();
        assert!(visible());
    }
}
