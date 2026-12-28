//! Unix formats: tar and friends, packages and single-file compressors.

use std::sync::Arc;

use babydeer_core::format::FormatHandler;

mod ar;
mod codec;
mod cpio;
mod deb;
mod formats;
mod rpm;
mod sequence;
mod single;
mod tar;
#[cfg(test)]
mod tests;

/// All formats implemented by this crate.
pub fn handlers() -> Vec<Arc<dyn FormatHandler>> {
    vec![Arc::new(formats::Unix)]
}
