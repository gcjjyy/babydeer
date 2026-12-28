//! Installer and package formats.

use std::sync::Arc;

use babydeer_core::format::FormatHandler;

mod asar;
mod cab;
mod chm;
mod compound;
mod fields;
mod msi;
mod nsis;
mod xar;

/// All formats implemented by this crate.
pub fn handlers() -> Vec<Arc<dyn FormatHandler>> {
    vec![
        Arc::new(cab::Cab),
        Arc::new(msi::Msi),
        Arc::new(chm::Chm),
        Arc::new(xar::Xar),
        Arc::new(nsis::Nsis),
        Arc::new(asar::Asar),
    ]
}
