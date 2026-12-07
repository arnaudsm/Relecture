pub mod startup;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{REVIEW_SELECTION_ARGUMENT, SHORTCUT_RELEASE_DELAY, run};

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{DEFAULT_SHORTCUT, run};

#[cfg(target_os = "windows")]
mod windows_review;
#[cfg(target_os = "windows")]
pub use windows_review::{ReviewPlacement, activate_review};

pub enum Action {
    #[cfg(target_os = "linux")]
    Enable(Option<String>),
    #[cfg(target_os = "windows")]
    Enable,
    #[cfg(target_os = "linux")]
    ConfigureShortcut(Option<String>),
    Capture(Option<String>),
    Apply {
        original: String,
        replacement: String,
    },
    #[cfg(target_os = "windows")]
    SetShortcut(String),
}

pub enum Permission {
    #[cfg(target_os = "linux")]
    Waiting,
    Granted,
    Unavailable(String),
}
