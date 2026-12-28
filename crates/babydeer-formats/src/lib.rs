//! Every format Baby Deer supports, combined in one [`Engine`].

use std::sync::Arc;

use babydeer_core::{Engine, format::FormatHandler};

/// The engine used by the command line and the desktop app.
pub fn engine() -> Engine {
    Engine::new(handlers())
}

/// When two formats claim a file with the same confidence, the first one wins.
pub fn handlers() -> Vec<Arc<dyn FormatHandler>> {
    [
        babydeer_zip::handlers(),
        babydeer_7z::handlers(),
        babydeer_egg::handlers(),
        babydeer_alz::handlers(),
        babydeer_rar::handlers(),
        babydeer_unix::handlers(),
        babydeer_legacy::handlers(),
        babydeer_images::handlers(),
        babydeer_packages::handlers(),
    ]
    .into_iter()
    .flatten()
    .collect()
}
