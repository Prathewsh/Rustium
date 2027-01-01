#[cfg(target_os = "macos")]
pub fn apply_renderer_sandbox() -> Result<(), String> {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int};
    use std::ptr;

    extern "C" {
        fn sandbox_init(profile: *const c_char, flags: u64, errorbuf: *mut *mut c_char) -> c_int;
        fn sandbox_free_error(errorbuf: *mut c_char);
    }

    let profile = CString::new(
        "(version 1)\
         (deny default)\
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
    use seccompiler::{
        BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
        SeccompRule, TargetArch,
    };

    let target = TargetArch::try_from(std::env::consts::ARCH).map_err(|error| error.to_string())?;
    let allowed = [
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_readv,
        libc::SYS_writev,
        libc::SYS_close,
        libc::SYS_fstat,
        libc::SYS_lseek,
        libc::SYS_brk,
        libc::SYS_munmap,
        libc::SYS_mremap,
        libc::SYS_madvise,
        libc::SYS_getrandom,
        libc::SYS_getpid,
        libc::SYS_gettid,
        libc::SYS_clock_gettime,
        libc::SYS_sched_getaffinity,
        libc::SYS_futex,
        libc::SYS_rt_sigaction,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigreturn,
        libc::SYS_sigaltstack,
        libc::SYS_exit,
        libc::SYS_exit_group,
    ];
    let mut rules: std::collections::BTreeMap<_, _> = allowed
        .into_iter()
        .map(|syscall| (syscall as i64, Vec::new()))
        .collect();
    let no_executable_memory = SeccompCondition::new(
        2,
        SeccompCmpArgLen::Dword,
        SeccompCmpOp::MaskedEq(libc::PROT_EXEC as u64),
        0,
    )
    .map_err(|error| error.to_string())?;
    let anonymous_memory = SeccompCondition::new(
        3,
        SeccompCmpArgLen::Dword,
        SeccompCmpOp::MaskedEq(libc::MAP_ANONYMOUS as u64),
        libc::MAP_ANONYMOUS as u64,
    )
    .map_err(|error| error.to_string())?;
    rules.insert(
        libc::SYS_mmap as i64,
        vec![
            SeccompRule::new(vec![no_executable_memory.clone(), anonymous_memory])
                .map_err(|error| error.to_string())?,
        ],
    );
    rules.insert(
        libc::SYS_mprotect as i64,
        vec![SeccompRule::new(vec![no_executable_memory]).map_err(|error| error.to_string())?],
    );
    let filter = SeccompFilter::new(
        rules,
        SeccompAction::Errno(libc::EPERM as u32),
        SeccompAction::Allow,
        target,
    )
    .map_err(|error| error.to_string())?;
    let program: BpfProgram = filter
        .try_into()
        .map_err(|error: seccompiler::BackendError| error.to_string())?;

    // The stdio renderer installs the filter before it parses input or starts a runtime.
    let mut limits = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    if unsafe { libc::getrlimit(libc::RLIMIT_AS, &mut limits) } != 0 {
        return Err(format!(
            "getrlimit(RLIMIT_AS): {}",
            std::io::Error::last_os_error()
        ));
    }
    limits.rlim_cur = limits.rlim_cur.min(768 * 1024 * 1024);
    limits.rlim_max = limits.rlim_max.min(768 * 1024 * 1024);
    if unsafe { libc::setrlimit(libc::RLIMIT_AS, &limits) } != 0 {
        return Err(format!(
            "setrlimit(RLIMIT_AS): {}",
            std::io::Error::last_os_error()
        ));
    }
    seccompiler::apply_filter_all_threads(&program).map_err(|error| error.to_string())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn apply_renderer_sandbox() -> Result<(), String> {
    Err("renderer sandbox is unavailable on this platform".into())
}
