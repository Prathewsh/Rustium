#[cfg(target_os = "macos")]
pub fn apply_renderer_sandbox() -> Result<(), String> {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int};
    use std::ptr;

    extern "C" {
        fn sandbox_init(
            profile: *const c_char,
            flags: u64,
            errorbuf: *mut *mut c_char,
        ) -> c_int;
        fn sandbox_free_error(errorbuf: *mut c_char);
    }

    let profile = CString::new(
        "(version 1)\
         (deny default)\
         (allow process-fork)\
         (allow sysctl-read)\
         (allow file-read* (subpath \"/System\") (subpath \"/usr/lib\") (subpath \"/Library/Fonts\"))\
         (deny network*)\
         (deny file-write*)",
    )
    .map_err(|e| e.to_string())?;

    let mut err_buf: *mut c_char = ptr::null_mut();
    let rc = unsafe { sandbox_init(profile.as_ptr(), 0, &mut err_buf) };
    if rc != 0 {
        let msg = if err_buf.is_null() {
            format!("sandbox_init failed with code {rc}")
        } else {
            let s = unsafe { CStr::from_ptr(err_buf).to_string_lossy().into_owned() };
            unsafe { sandbox_free_error(err_buf) };
            s
        };
        return Err(msg);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn apply_renderer_sandbox() -> Result<(), String> {
    use std::os::raw::{c_int, c_ulong};

    const PR_SET_NO_NEW_PRIVS: c_int = 38;

    extern "C" {
        fn prctl(option: c_int, arg2: c_ulong, arg3: c_ulong, arg4: c_ulong, arg5: c_ulong)
            -> c_int;
    }

    let rc = unsafe { prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) };
    if rc != 0 {
        return Err(format!("prctl(PR_SET_NO_NEW_PRIVS) failed with code {rc}"));
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn apply_renderer_sandbox() -> Result<(), String> {
    Ok(())
}
