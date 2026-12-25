//! The system's file dialogs: `rfd` on the desktops, the document picker and
//! the Download folder on Android.

#[cfg(target_os = "android")]
pub use crate::android::dialog::FileDialog;
#[cfg(not(target_os = "android"))]
pub use rfd::FileDialog;
