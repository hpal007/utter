//! The `hw.perflevel0.physicalcpu` sysctl.

use std::ffi::CStr;

/// Apple silicon's performance cores; an Intel Mac has no perflevels, so its physical cores.
pub(super) fn performance_cores() -> Option<usize> {
    sysctl_count(c"hw.perflevel0.physicalcpu").or_else(|| sysctl_count(c"hw.physicalcpu"))
}

/// An integer sysctl; `None` when this Mac has no such name.
fn sysctl_count(name: &CStr) -> Option<usize> {
    let mut value: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: `name` ends in NUL; `value` and `size` are live locals, `size` being `value`'s.
    let status = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&raw mut value).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return None;
    }
    usize::try_from(value).ok()
}
