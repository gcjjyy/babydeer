//! Disc and disk images, and the file systems inside.

use std::sync::Arc;

use babydeer_core::format::FormatHandler;

mod apfs;
mod decmpfs;
mod disk;
mod dmg;
mod fat;
mod fields;
mod folders;
mod hfs;
mod inflate;
mod iso;
mod optical;
mod partitions;
mod squashfs;
mod udf;
mod vhd;
mod volume;
mod wim;

/// All formats implemented by this crate.
pub fn handlers() -> Vec<Arc<dyn FormatHandler>> {
    vec![
        // Outer containers come first, since the disk can have its own signature.
        Arc::new(vhd::Vhd),
        Arc::new(dmg::Disk),
        Arc::new(optical::Optical),
        Arc::new(fat::Fat),
        Arc::new(wim::Wim),
        Arc::new(squashfs::SquashFs),
    ]
}
