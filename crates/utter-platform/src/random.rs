//! Bytes from the OS's cryptographic random source, for what a stranger must not guess: a
//! sign-in's PKCE verifier and its `state`. Windows: `BCryptGenRandom` with the system's
//! preferred generator; macOS: `arc4random_buf`.

/// `count` random bytes; `None` only if Windows' generator failed, which it does not in practice.
pub fn bytes(count: usize) -> Option<Vec<u8>> {
    let mut buffer = vec![0u8; count];
    #[cfg(windows)]
    {
        use windows::Win32::Security::Cryptography::{
            BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
        };
        // SAFETY: the buffer is a live, writable slice for the call's length; no algorithm
        // handle is given, as BCRYPT_USE_SYSTEM_PREFERRED_RNG requires.
        let status = unsafe { BCryptGenRandom(None, &mut buffer, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        if status.is_err() {
            return None;
        }
    }
    #[cfg(target_os = "macos")]
    // SAFETY: the pointer and length are the buffer's own, which lives through the call.
    unsafe {
        libc::arc4random_buf(buffer.as_mut_ptr().cast(), buffer.len());
    }
    Some(buffer)
}

#[cfg(test)]
mod tests {
    #[test]
    fn two_draws_differ() {
        let (a, b) = (super::bytes(32), super::bytes(32));
        assert_eq!(a.as_ref().map(Vec::len), Some(32));
        assert_ne!(a, b);
    }
}
