//! What the user wants a new archive to be like.

use std::{path::Path, sync::Arc};

use babydeer_codecs::deflate::Compressors;
use babydeer_core::{
    Ctx, Error, Result,
    writer::{CreateOptions, is_incompressible_name},
};
use zeroize::Zeroizing;

use crate::{
    crypt::bytes_for_writing,
    pack::{DICTIONARY, Packing},
    record::{Cipher, Method},
};

#[derive(Debug)]
pub struct Settings {
    pub method: Method,
    level: u8,
    dictionary: u32,
    store_incompressible: bool,
    pub encryption: Option<(Cipher, Zeroizing<Vec<u8>>)>,
    /// Also store what Unix knows about a file.
    pub posix: bool,
    pub compressors: Compressors,
    /// The folder of the archive, for temporary files.
    pub folder: Arc<Path>,
}

impl Settings {
    pub fn new(options: &CreateOptions, folder: &Path, ctx: &Ctx) -> Result<Self> {
        let unknown = |what: &str, name: &str| {
            Error::invalid_argument(format!("EGG archives have no {what} {name:?}"))
        };
        let encryption = match &options.password {
            None => None,
            Some(password) => {
                let cipher = match options.encryption.as_deref() {
                    None => Cipher::Aes256,
                    Some(name) => Cipher::for_label(name).ok_or_else(|| unknown("cipher", name))?,
                };
                let (bytes, common) = bytes_for_writing(password);
                if !common {
                    ctx.warn(
                        "password_encoding",
                        "ALZip may not accept this password, because it converts passwords to \
                         the code page of Windows, which lacks some of the characters",
                        None,
                    );
                }
                Some((cipher, bytes))
            }
        };
        let method = match options.method.as_deref() {
            _ if options.level == 0 => Method::Store,
            Some(name) => Method::for_label(name).ok_or_else(|| unknown("method", name))?,
            // ESTsoft's program for other systems than Windows cannot unpack encrypted
            // LZMA data.
            None if encryption.is_some() || options.level < 5 => Method::Deflate,
            None => Method::Lzma,
        };
        let extra = |key: &str| options.extra.get(key).map(String::as_str);
        Ok(Settings {
            method,
            level: options.level,
            dictionary: extra("dictionary").map_or(Ok(DICTIONARY), parse_dictionary)?,
            store_incompressible: options.store_incompressible,
            encryption,
            posix: match extra("posix") {
                None | Some("no") => false,
                Some("yes") => true,
                Some(_) => return Err(Error::invalid_argument("posix has to be yes or no")),
            },
            compressors: Compressors::new(options.level),
            folder: folder.into(),
        })
    }

    pub fn packing(&self, path: &str) -> Packing {
        if self.store_incompressible && is_incompressible_name(path) {
            return Packing::STORE;
        }
        self.solid_packing()
    }

    /// In a solid archive all files are packed the same way.
    pub fn solid_packing(&self) -> Packing {
        Packing {
            method: self.method,
            level: self.level,
            dictionary: self.dictionary,
            skip_incompressible: self.store_incompressible,
            is_part: false,
        }
    }

    /// Whether files can be packed together. Nothing is gained if they are not packed at
    /// all, and Bandizip cannot open such archives with BZip2.
    pub fn can_be_solid(&self) -> bool {
        matches!(self.method, Method::Deflate | Method::Lzma)
    }

    /// How much of a large file to put into each block, `None` for as much as possible.
    pub fn part_len(&self, packing: &Packing) -> Option<u64> {
        // Bandizip cannot decrypt LEA in more than one block.
        let is_lea = matches!(self.encryption, Some((Cipher::Lea128 | Cipher::Lea256, _)));
        packing.part_len().filter(|_| !is_lea)
    }
}

fn parse_dictionary(text: &str) -> Result<u32> {
    let text = text.trim().to_ascii_lowercase();
    let text = text.strip_suffix('b').unwrap_or(&text);
    let digits = text.trim_end_matches(['k', 'm']);
    let shift = match &text[digits.len()..] {
        "" => 0,
        "k" => 10,
        "m" => 20,
        _ => 64,
    };
    let size = digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_shl(shift));
    size.and_then(|size| u32::try_from(size).ok())
        .filter(|size| (64 << 10..=256 << 20).contains(size))
        .ok_or_else(|| {
            Error::invalid_argument("the dictionary must have a size between 64K and 256M")
        })
}
