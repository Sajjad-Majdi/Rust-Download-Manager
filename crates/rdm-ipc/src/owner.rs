//! Whose pipe it is. The pipe's name can be taken by any user of the PC, so the app makes its pipe for the user alone
//! and owned by the user (also when it runs as administrator), and a client sends nothing to a pipe of anyone else.

use std::io::{Error, Result};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// The SID of the user this process runs as, inside its TOKEN_USER.
struct User(Vec<u64>);

impl User {
    fn current() -> Result<User> {
        let mut token: HANDLE = null_mut();
        // SAFETY: the token is closed here; the buffer is aligned and passed with its length.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(Error::last_os_error());
            }
            let mut buf = vec![0u64; 32];
            let mut len = 0u32;
            let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut len);
            let err = Error::last_os_error();
            CloseHandle(token);
            if ok == 0 { Err(err) } else { Ok(User(buf)) }
        }
    }

    fn sid(&self) -> PSID {
        // SAFETY: filled by GetTokenInformation(TokenUser); the SID points into the same buffer.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
}

/// The object behind `handle` is owned by the current user. Any doubt is a "no".
pub(crate) fn mine(handle: HANDLE) -> bool {
    let Ok(user) = User::current() else { return false };
    let mut owner: PSID = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `owner` points into `sd`, which is freed after the comparison.
    unsafe {
        let err = GetSecurityInfo(handle, SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, &mut owner, null_mut(), null_mut(), null_mut(), &mut sd);
        if err != 0 {
            return false;
        }
        let same = !owner.is_null() && EqualSid(owner, user.sid()) != 0;
        LocalFree(sd);
        same
    }
}

/// A security descriptor: owner and full access for the current user, full access for SYSTEM, nobody else.
#[cfg(feature = "server")]
pub(crate) struct OnlyMe(pub PSECURITY_DESCRIPTOR);

#[cfg(feature = "server")]
impl OnlyMe {
    pub fn new() -> Result<OnlyMe> {
        let user = User::current()?;
        // SAFETY: both strings are null-terminated; what the system allocates is freed with LocalFree.
        unsafe {
            let mut text: *mut u16 = null_mut();
            if ConvertSidToStringSidW(user.sid(), &mut text) == 0 {
                return Err(Error::last_os_error());
            }
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            let sddl: Vec<u16> = format!("O:{sid}D:P(A;;GA;;;{sid})(A;;GA;;;SY)").encode_utf16().chain(Some(0)).collect();
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut sd, null_mut()) == 0 {
                return Err(Error::last_os_error());
            }
            Ok(OnlyMe(sd))
        }
    }
}

#[cfg(feature = "server")]
impl Drop for OnlyMe {
    fn drop(&mut self) {
        // SAFETY: allocated by the system in `new`.
        unsafe { LocalFree(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::io::AsRawHandle;

    #[test]
    fn a_thing_of_someone_else_is_not_mine() {
        // Windows' own files belong to TrustedInstaller
        let root = std::env::var_os("SystemRoot").unwrap();
        let theirs = std::fs::File::open(std::path::Path::new(&root).join("System32").join("kernel32.dll")).unwrap();
        assert!(!super::mine(theirs.as_raw_handle().cast()));
    }

    #[cfg(feature = "server")]
    #[test]
    fn my_pipe_is_mine_and_answers() {
        use std::os::windows::fs::OpenOptionsExt;
        let name = format!(r"\\.\pipe\rdm-owner-test-{}", std::process::id());
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let _calls = crate::server::serve(std::path::Path::new(&name), crate::server::Limits::default()).unwrap();
            let client = std::fs::OpenOptions::new().read(true).write(true).security_qos_flags(0x0001_0000).open(&name).unwrap();
            assert!(super::mine(client.as_raw_handle().cast()));
        });
    }
}
