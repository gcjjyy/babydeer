//! SquashFS, the compressed file system of live systems, routers, snaps and AppImages.
//!
//! Sources: the description of the format by the authors of squashfs-tools-ng
//! (<https://github.com/AgentD/squashfs-tools-ng/blob/master/doc/format.adoc>) and for AppImages
//! <https://github.com/AppImage/AppImageSpec/blob/master/draft.md>.
//!
//! # Layout
//!
//! All numbers are little-endian, all positions count from the beginning of the image.
//!
//! | Superblock, 96 bytes | |
//! |---|---|
//! | 0 | `hsqs`; `sqsh` in old images with the most significant byte first |
//! | 12 u32 | size of a data block, a power of two from 4 KiB to 1 MiB |
//! | 16 u32 | number of fragment blocks |
//! | 20 u16 | compression: 1 zlib, 2 LZMA, 3 LZO, 4 XZ, 5 LZ4, 6 Zstandard |
//! | 26 u16 | number of owners |
//! | 28 u16, u16 | version, 4 and 0 |
//! | 32 u64 | reference to the inode of the top folder |
//! | 40 u64 | length of the image |
//! | 48 u64 | position of the table of owners |
//! | 64 u64, u64, u64 | positions of the inodes, the folders and the table of fragment blocks |
//!
//! **Metadata** is packed in blocks of 8 KiB that follow each other. Each begins with its
//! length in the image (u16); the highest bit is set if it is not compressed. Records go on
//! from one block to the next. A *reference* has the position of a block, counted from the
//! beginning of its table, in the upper 48 bits, and the place in the unpacked block in the
//! lower 16 bits.
//!
//! A **table** consists of the absolute positions (u64) of the metadata blocks with its
//! records. Those of owners are u32, a user or group. Those of fragment blocks are u64
//! position, u32 length and u32 0.
//!
//! | Inode | |
//! |---|---|
//! | 0 u16 | kind: 1 folder, 2 file, 3 symbolic link, 4 to 7 devices, pipes and sockets; 7 more for the extended form |
//! | 2 u16 | permissions |
//! | 4 u16, u16 | numbers of user and group in the table of owners |
//! | 8 u32 | time of the last change, in seconds since 1970 |
//! | 12 u32 | number of the inode |
//!
//! | | What follows |
//! |---|---|
//! | 1 | u32 block, u32, u16 size, u16 place in the block, u32 |
//! | 8 | u32, u32 size, u32 block, u32, u16, u16 place in the block, u32 |
//! | 2 | u32 position, u32 fragment block, u32 place in it, u32 size, lengths of the blocks |
//! | 9 | u64 position, u64 size, u64, u32, u32 fragment block, u32 place in it, u32, lengths of the blocks |
//! | 3, 10 | u32, u32 length of the target, target |
//!
//! The *blocks* of a file follow each other. Their lengths are u32: bit 24 is set for
//! those that are not compressed, and a length of 0 stands for zeros. What is left over at the
//! end can be in a *fragment block* together with the ends of other files. Without one
//! (FFFFFFFF), the last block is shorter.
//!
//! A **folder** is a list in the table of folders. Its size is 3 less than stated. It consists
//! of groups with the same inode block: u32 number of names less 1, u32 position of the inode
//! block, u32. Each name follows with u16 place of the inode in its block, u16, u16 kind, u16
//! length less 1, and the name. Names of the same file have the same inode.
//!
//! The compressed blocks are complete streams of their kind, with these peculiarities: LZMA has
//! the header of `.lzma` files with the size, LZ4 and LZO have no header.
//!
//! An **AppImage** is a program for Linux with `AI\x02` at position 8 and the image behind it.
//! The older kind, `AI\x01`, is a disc image as well.

mod compression;
mod image;
mod metadata;
mod reader;

use babydeer_core::{
    Ctx, Result,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::ArchiveReader,
};

/// SquashFS images and AppImages.
#[derive(Debug)]
pub(crate) struct SquashFs;

static FORMATS: [FormatInfo; 2] = [
    FormatInfo {
        id: "squashfs",
        name: "SquashFS image",
        extensions: &["squashfs", "sqfs", "sfs", "sqsh", "snap"],
        mime_types: &["application/vnd.squashfs", "application/vnd.snap"],
        write: None,
    },
    FormatInfo {
        id: "appimage",
        name: "AppImage",
        extensions: &["appimage"],
        mime_types: &["application/vnd.appimage"],
        write: None,
    },
];

impl FormatHandler for SquashFs {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        if probe.starts_with(b"\x7fELF") && probe.has_at(8, b"AI\x02") {
            return Some((&FORMATS[1], Confidence::CERTAIN));
        }
        let confidence = image::recognise(probe.head)?;
        Some((&FORMATS[0], confidence))
    }

    fn open(
        &self,
        format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let reader = reader::SquashReader::open(format.id, &input.source, options, ctx)?;
        Ok(Box::new(reader))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[image::MAGIC]
    }
}
