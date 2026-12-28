//! Boot images of a disc, as specified by "El Torito" (Phoenix and IBM, 1995).
//!
//! A volume descriptor of type 0 names the sector of the *boot catalog*, a list of
//! records of 32 bytes. Numbers are little-endian. The first record is a header, the
//! second describes the image that is used by default:
//!
//! | Header | | Image | |
//! |---|---|---|---|
//! | 0 u8 | 1 | 0 u8 | 0x88 if one can boot from it |
//! | 1 u8 | platform: 0 BIOS, 1 PowerPC, 2 Mac, 0xEF UEFI | 1 u8 | what it pretends to be: 0 nothing, 1 to 3 a floppy disk, 4 a hard disk |
//! | 28 u16 | makes the sum of all words zero | 6 u16 | sectors of 512 bytes to load |
//! | 30 | `55 AA` | 8 u32 | first sector of the image |
//!
//! Then there can be sections for other platforms: a header (0x90, or 0x91 for the last
//! one, platform, u16 number of images) followed by its images.
//!
//! The catalog does not tell how long an image is, only how much of it the computer
//! loads at first. We show the images in a folder of their own, as they are often not
//! among the files of the disc.

use babydeer_core::{
    EntryKind, Error, Result,
    source::{SharedSource, SourceExt},
};

use super::SECTOR;
use crate::{
    fields::Fields,
    volume::{Content, Name, Node},
};

const FOLDER: &str = "[BOOT]";

const RECORD: usize = 32;

/// An image and the platform it is for.
struct Image<'a> {
    platform: u8,
    record: &'a [u8],
}

/// The nodes for the boot images, to be appended to those of the other files.
pub(crate) fn images(disc: &SharedSource, catalog: u64, files: &[Node]) -> Result<Vec<Node>> {
    let catalog = disc.read_up_to_at(catalog, SECTOR as usize)?;
    let sum = catalog
        .part(0, RECORD)
        .as_chunks::<2>()
        .0
        .iter()
        .fold(0u16, |sum, word| sum.wrapping_add(word.u16_le(0)));
    if sum != 0 || catalog.part(30, 2) != [0x55, 0xaa] {
        return Err(Error::corrupt("the list of boot images is damaged"));
    }
    let mut nodes = vec![Node::new(None, text(FOLDER), EntryKind::Directory)];
    let mut names: Vec<String> = Vec::new();
    for image in listed(&catalog) {
        let at = u64::from(image.record.u32_le(8)) * SECTOR;
        let left = disc.size().saturating_sub(at);
        if at == 0 || left == 0 {
            continue;
        }
        let platform = match image.platform {
            0 => "BIOS".to_owned(),
            1 => "PowerPC".to_owned(),
            2 => "Mac".to_owned(),
            0xef => "UEFI".to_owned(),
            other => format!("Platform {other}"),
        };
        let count = names.iter().filter(|name| **name == platform).count();
        let name = match count {
            0 => format!("{platform}.img"),
            _ => format!("{platform}-{}.img", count + 1),
        };
        names.push(platform);
        let len = length(disc, &image, at, files)?.min(left);
        let mut node = Node::new(Some(files.len()), text(&name), EntryKind::File);
        node.size = Some(len);
        node.method = Some("Store");
        node.content = Content::Piece { at, len };
        nodes.push(node);
    }
    if nodes.len() == 1 {
        nodes.clear();
    }
    Ok(nodes)
}

fn text(name: &str) -> Name {
    Name::Text(name.to_owned())
}

/// The images in the catalog, which has been read as far as its first sector.
fn listed(catalog: &[u8]) -> Vec<Image<'_>> {
    const HEADER: u8 = 0x90;
    const LAST_HEADER: u8 = 0x91;
    const EXTENSION: u8 = 0x44;
    let mut records = catalog.as_chunks::<RECORD>().0.iter();
    let mut platform = records.next().map_or(0, |header| header.byte(1));
    let mut images = Vec::new();
    // One without a header, then as many as the headers say.
    let mut expected = 1;
    let mut is_last = false;
    for record in records {
        match record[0] {
            EXTENSION => {}
            _ if expected > 0 => {
                expected -= 1;
                images.push(Image { platform, record });
            }
            HEADER | LAST_HEADER if !is_last => {
                is_last = record[0] == LAST_HEADER;
                platform = record[1];
                expected = record.u16_le(2);
            }
            _ => break,
        }
    }
    images
}

/// The best guess of how long an image is.
fn length(disc: &SharedSource, image: &Image<'_>, at: u64, files: &[Node]) -> Result<u64> {
    const LOADED_SECTOR: u64 = 512;
    match image.record.byte(1) & 0x0f {
        1 => return Ok(1200 << 10),
        2 => return Ok(1440 << 10),
        3 => return Ok(2880 << 10),
        _ => {}
    }
    // Often it is one of the files on the disc.
    let file = files.iter().find_map(|node| match node.content {
        Content::Piece { at: start, len } if start == at => Some(len),
        _ => None,
    });
    if let Some(len) = file {
        return Ok(len);
    }
    let start = disc.read_up_to_at(at, 512)?;
    let is_hard_disk = image.record.byte(1) & 0x0f == 4;
    if is_hard_disk && start.part(510, 2) == [0x55, 0xaa] {
        let sectors = u64::from(start.u32_le(446 + 8)) + u64::from(start.u32_le(446 + 12));
        return Ok(sectors * LOADED_SECTOR);
    }
    // Others contain a small FAT file system, which knows its size.
    let sector_len = u64::from(start.u16_le(11));
    if matches!(start.byte(0), 0xeb | 0xe9) && sector_len == LOADED_SECTOR {
        let sectors = match start.u16_le(19) {
            0 => start.u32_le(32),
            sectors => sectors.into(),
        };
        if sectors > 0 {
            return Ok(u64::from(sectors) * sector_len);
        }
    }
    Ok(match image.record.u16_le(6) {
        // "Everything up to the end of the disc" for UEFI.
        0 | 1 if image.platform == 0xef => u64::MAX,
        sectors => u64::from(sectors.max(1)) * LOADED_SECTOR,
    })
}
