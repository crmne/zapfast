//! Systems with no screen capture: nothing can be chosen, so nothing is captured.

use std::sync::Arc;

use super::{PickError, Shared};

/// Nothing can be chosen here, so there is nothing to hold.
#[derive(Debug)]
pub struct Selection(());

pub async fn pick() -> Result<Selection, PickError> {
    Err(PickError::Failed(
        "sharing the screen is not available on this system".to_owned(),
    ))
}

/// No capture exists here: [`pick`] never gives a [`Selection`] to start one with.
pub(super) struct Capture(());

impl Capture {
    pub(super) fn start(_selection: Selection, _shared: Arc<Shared>) -> Result<Self, String> {
        Err("sharing the screen is not available on this system".to_owned())
    }

    pub(super) fn stop(&mut self) {}
}
