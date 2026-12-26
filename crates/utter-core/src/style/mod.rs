//! Cleanup prompts and checks: building the system prompt for a cleanup level and kind of app,
//! the Hindi script policy, the cloud request, structured output, and the checks a reply must
//! pass. The prompt texts themselves live in `crate::prompts`.

pub mod cleanup_check;
pub mod cleanup_request;
pub mod prompt_echo;
pub mod prompts;
pub mod script_policy;
pub mod structured_output;
pub mod style_prompt;
pub mod style_resolution;

pub use script_policy::ScriptPolicy;
pub use style_prompt::{AppCategory, CleanupLevel, base_system_prompt};
