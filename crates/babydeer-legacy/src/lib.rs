//! Formats of the DOS and early Internet era.

mod ace;
mod aescrypt;
mod arc;
mod arj;
mod bh;
mod fields;
mod ha;
mod lzh;
mod members;
mod parts;
mod pea;
mod peek;
mod sample;
mod scan;
mod text;
mod unpack;
mod zoo;
mod zpaq;

use std::sync::Arc;

use babydeer_core::format::FormatHandler;

/// All formats implemented by this crate.
pub fn handlers() -> Vec<Arc<dyn FormatHandler>> {
    vec![
        Arc::new(lzh::Lzh),
        Arc::new(arj::Arj),
        Arc::new(ace::Ace),
        Arc::new(zpaq::Zpaq),
        Arc::new(arc::ArcFormat),
        Arc::new(zoo::Zoo),
        Arc::new(bh::Bh),
        Arc::new(ha::Ha),
        Arc::new(aescrypt::AesCrypt),
        Arc::new(pea::Pea),
        Arc::new(text::Text),
    ]
}
