//! The engines: everything that loads a model, runs a helper process or makes HTTP requests.
//! No Tauri types, so the `utter` command and examples can use it too.

pub mod aec;
pub mod asr;
pub mod calendar;
pub mod cleanup;
pub mod cleanup_model;
pub mod diarizer;
pub mod helper;
pub mod models;
pub mod process_tree;
pub mod qwen_words;
pub mod release;
pub mod summary_model;
pub mod vad;

/// Ends the process now, without running C++ static destructors. `exit` would destroy the statics
/// of sherpa-onnx (ONNX Runtime) and WebRTC AEC3 while another thread may still be inside them,
/// which crashes the process. Write anything that must be kept before calling this.
pub fn exit_now(code: i32) -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    #[cfg(unix)]
    {
        // SAFETY: `_exit` ends the process with `code` at once; nothing of ours runs after it.
        unsafe { libc::_exit(code) }
    }
    // `ExitProcess` ends every other thread before any library's destructors run.
    #[cfg(not(unix))]
    std::process::exit(code)
}
