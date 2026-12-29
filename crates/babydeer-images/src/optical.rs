//! Images of optical discs, whatever program made them.
//!
//! For the user there is only one thing, the image of a disc. What is really in the
//! file decides, not its name:
//!
//! 1. The sectors are found. An ISO file has nothing but the user data, 2048 bytes for
//!    each of them. Other programs store complete sectors, see [`sectors`].
//! 2. The file system is found in the last session of the disc, [UDF](crate::udf) or
//!    [ISO 9660](crate::iso). If a disc has both, UDF is the better one: installation
//!    discs of Windows have only a text file in the other one, asking for a newer system.

mod daa;
mod isz;
mod lcd;
mod nrg;
mod sectors;
mod sheets;
mod split;
mod volumes;

use std::{path::PathBuf, sync::Arc};

use babydeer_core::{
    Ctx, EntryKind, Error, Result,
    entry::ArchiveInfo,
    format::{
        Confidence, ExtraInfo, FormatHandler, FormatInfo, Input, MethodInfo, OpenOptions, Probe,
        WriteCaps,
    },
    output::Output,
    reader::ArchiveReader,
    source::{ConcatSource, SharedSource, SourceExt},
    writer::{ArchiveWriter, CreateOptions},
};

use self::sectors::View;
pub(crate) use self::sectors::{Mode, Part, Run};
use crate::{
    fields::Fields,
    iso::{self, SECTOR, rock_ridge, write::IsoWriter},
    udf,
    volume::{Content, Files, Name, Node, Volume},
};

/// Images of optical discs.
#[derive(Debug)]
pub(crate) struct Optical;

static FORMATS: [FormatInfo; 5] = [
    FormatInfo {
        id: "iso",
        name: "ISO",
        extensions: &["iso"],
        mime_types: &["application/vnd.efi.iso", "application/x-iso9660-image"],
        write: Some(WriteCaps {
            methods: &[MethodInfo {
                id: "store",
                name: "Store",
                levels: false,
            }],
            volumes: true,
            symlinks: true,
            hardlinks: true,
            extra: &[ExtraInfo {
                key: "label",
                values: "NAME",
                description: "name of the disc, at most 32 characters, of which Windows shows 16",
            }],
            ..WriteCaps::NONE
        }),
    },
    FormatInfo {
        id: "disc",
        name: "Disc image",
        extensions: &[
            "bin", "img", "cue", "ccd", "mdf", "mds", "nrg", "udf", "i00",
        ],
        mime_types: &[
            "application/x-cd-image",
            "application/x-cue",
            "application/x-nrg",
        ],
        write: None,
    },
    FormatInfo {
        id: "isz",
        name: "ISZ",
        extensions: &["isz"],
        mime_types: &["application/x-isz"],
        write: None,
    },
    FormatInfo {
        id: "daa",
        name: "DAA",
        extensions: &["daa"],
        mime_types: &["application/x-daa"],
        write: None,
    },
    FormatInfo {
        id: "lcd",
        name: "CDSpace LCD",
        extensions: &["lcd"],
        mime_types: &["application/x-cdspace-lcd"],
        write: None,
    },
];

const ISO: &FormatInfo = &FORMATS[0];
const DISC: &FormatInfo = &FORMATS[1];
const ISZ: &FormatInfo = &FORMATS[2];
const DAA: &FormatInfo = &FORMATS[3];
const LCD: &FormatInfo = &FORMATS[4];

/// How far into a file sectors are looked for if its name says that it is an image.
const REACH: usize = 1 << 20;

/// The kinds of sectors a file can consist of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sectors {
    /// Only 2048 bytes of each sector are in the image, or it never had more.
    Plain,
    Form1,
    Form2,
}

/// The tracks of a disc.
#[derive(Clone)]
pub(crate) struct Disc {
    /// The user data, 2048 bytes for each sector, by the numbers the sectors have on
    /// the disc.
    pub data: SharedSource,
    /// Where complete sectors with data are, if the image has them.
    runs: Arc<[Run]>,
    /// Tracks with music.
    music: Vec<Run>,
    /// The files of the image, if it is more than one.
    files: Vec<PathBuf>,
    /// Some tracks are missing.
    damaged: bool,
}

impl Disc {
    fn plain(image: SharedSource) -> Self {
        Disc {
            data: image,
            runs: Arc::default(),
            music: Vec::new(),
            files: Vec::new(),
            damaged: false,
        }
    }

    fn new(mut runs: Vec<Run>) -> Result<Self> {
        for run in &mut runs {
            run.check()?;
        }
        let (music, mut runs): (Vec<Run>, Vec<Run>) =
            runs.into_iter().partition(|run| run.mode == Mode::Audio);
        runs.sort_by_key(|run| run.first);
        for index in 1..runs.len() {
            // The next one begins too early if the description is wrong.
            let most = runs[index].first - runs[index - 1].first;
            let run = &mut runs[index - 1];
            run.count = run.count.min(most);
        }
        let runs: Arc<[Run]> = runs.into();
        let view = View {
            runs: Arc::clone(&runs),
            part: Part::Data,
        };
        Ok(Disc {
            data: Arc::new(view),
            runs,
            music,
            files: Vec::new(),
            damaged: false,
        })
    }

    fn described(layout: sheets::Layout) -> Result<Self> {
        let disc = Disc::new(layout.runs)?;
        Ok(Disc {
            files: layout.files,
            damaged: layout.damaged,
            ..disc
        })
    }

    /// Find the sectors in an image that is not compressed.
    fn find(input: &Input, options: &OpenOptions) -> Result<Self> {
        let head = input.source.read_up_to_at(0, HEAD)?;
        if head.starts_with(lcd::MAGIC) {
            let runs = lcd::tracks(&input.source, &head)?;
            if matches!(
                &runs[..],
                [Run {
                    mode: Mode::Data,
                    ..
                }]
            ) && let Some(layout) = sheets::beside(input, options)
            {
                return Disc::described(layout);
            }
            return Disc::new(runs);
        }
        if let Some(kind) = sheets::Kind::of(&head, &input.name) {
            let layout = sheets::read(kind, input, options)?;
            return Disc::described(layout);
        }
        if let Some(chunks) = nrg::chunks_at(&input.source)? {
            return Disc::new(nrg::read(&input.source, chunks)?);
        }
        if let Some(layout) = sheets::beside(input, options) {
            return Disc::described(layout);
        }
        if is_plain(&head) {
            return Ok(Disc::plain(Arc::clone(&input.source)));
        }
        match sectors::tracks(&input.source, REACH)? {
            runs if runs.is_empty() => Ok(Disc::plain(Arc::clone(&input.source))),
            runs => Disc::new(runs),
        }
    }

    pub fn view(&self, part: Part) -> SharedSource {
        Arc::new(View {
            runs: Arc::clone(&self.runs),
            part,
        })
    }

    /// What the given sector looks like.
    pub fn kind(&self, sector: u64) -> Sectors {
        let run = self
            .runs
            .iter()
            .find(|run| (run.first..run.first + run.count).contains(&sector));
        let Some(run) = run.filter(|run| run.mode == Mode::Mode2) else {
            return Sectors::Plain;
        };
        let subheader = run.at + (sector - run.first) * run.sector_len + run.data_at - 8;
        match run.file.read_up_to_at(subheader, 8) {
            Ok(subheader) if subheader.byte(2) & 0x20 != 0 => Sectors::Form2,
            _ => Sectors::Form1,
        }
    }

    /// The first sector of the last session that has files. Each session has a complete
    /// list, also of the files that were there before.
    fn last_session(&self, lenient: bool) -> Result<u64> {
        /// The end of a session and the beginning of the next one take that much on a CD.
        const LARGEST_GAP: u64 = 11_400 + 600;
        let last = self.runs.iter().map(|run| run.session).max();
        let in_last = |run: &&Run| Some(run.session) == last;
        let mut session = self.runs.iter().find(in_last).map_or(0, |run| run.first);
        // Without a description of the tracks another session can only be found by
        // looking for it. Its root folder tells that it belongs to this disc and is not
        // the image of another one.
        let sectors = self.data.size() / SECTOR;
        while let Some(descriptors) = iso::Descriptors::read(&self.data, session, lenient)? {
            let end = descriptors.end().max(session + 32);
            let is_next = |&start: &u64| {
                let at = (start + iso::FIRST_DESCRIPTOR) * SECTOR;
                let is_found = |id: &[u8]| id == b"\x01CD001";
                self.data.read_up_to_at(at, 6).is_ok_and(|id| is_found(&id))
                    && matches!(iso::Descriptors::read(&self.data, start, true),
                        Ok(Some(next)) if next.root() >= start)
            };
            let last = end.saturating_add(LARGEST_GAP).min(sectors);
            match (end..last).find(is_next) {
                Some(next) => session = next,
                None => break,
            }
        }
        Ok(session)
    }

    /// Entries for the tracks with music.
    fn songs(&self, folder: Option<usize>) -> impl Iterator<Item = Node> {
        self.music.iter().map(move |run| {
            let name = Name::Text(format!("Track {:02}.wav", run.track));
            let mut node = Node::new(folder, name, EntryKind::File);
            let run = run.clone();
            let len = run.count * Part::Audio.len();
            node.size = Some(len + WAV_HEADER as u64);
            node.method = Some("Store");
            node.content = Content::made(run.first * SECTOR, move || {
                let header: SharedSource = Arc::new(wav_header(len));
                Ok(Arc::new(ConcatSource::new(vec![header, run.sound()])))
            });
            node
        })
    }
}

const WAV_HEADER: usize = 44;

/// What precedes the sound of a CD in a WAV file.
fn wav_header(len: u64) -> Vec<u8> {
    const CHANNELS: u16 = 2;
    const SAMPLES_PER_SECOND: u32 = 44_100;
    const BYTES: u16 = 2 * CHANNELS;
    let len = u32::try_from(len).unwrap_or(u32::MAX - WAV_HEADER as u32);
    let mut header = Vec::with_capacity(WAV_HEADER);
    header.extend(b"RIFF");
    header.extend((len + WAV_HEADER as u32 - 8).to_le_bytes());
    header.extend(b"WAVEfmt ");
    header.extend(16u32.to_le_bytes());
    // Not compressed.
    header.extend(1u16.to_le_bytes());
    header.extend(CHANNELS.to_le_bytes());
    header.extend(SAMPLES_PER_SECOND.to_le_bytes());
    header.extend((SAMPLES_PER_SECOND * u32::from(BYTES)).to_le_bytes());
    header.extend(BYTES.to_le_bytes());
    header.extend(16u16.to_le_bytes());
    header.extend(b"data");
    header.extend(len.to_le_bytes());
    header
}

/// How much of a file is needed to find a file system at its beginning.
const HEAD: usize = 0x8800;

/// Whether the image has nothing but the user data of the sectors.
pub(crate) fn is_plain(head: &[u8]) -> bool {
    // UDF has another list of descriptors, which begins at the same place.
    let id = head.part(0x8001, 5);
    let is_iso = id == b"CD001" && head.byte(0x8000) != 255;
    is_iso || matches!(id, b"BEA01" | b"NSR02" | b"NSR03")
}

impl FormatHandler for Optical {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let head = probe.head;
        let is_part = split::number(std::path::Path::new(probe.name)).is_some();
        if probe.starts_with(lcd::MAGIC) {
            return Some((LCD, Confidence::CERTAIN));
        }
        if probe.starts_with(isz::MAGIC) && (!is_part || isz::is_header(head)) {
            return Some((ISZ, Confidence::STRONG));
        }
        if daa::is_daa(head) {
            return Some((DAA, Confidence::STRONG));
        }
        let is_nrg = nrg::chunks_at(probe.source).is_ok_and(|at| at.is_some());
        if is_nrg || sheets::Kind::of(head, probe.name).is_some() {
            return Some((DISC, Confidence::STRONG));
        }
        if is_plain(head) {
            return Some((if is_part { DISC } else { ISO }, Confidence::CERTAIN));
        }
        let has_sync = |at| probe.has_at(at, &sectors::SYNC);
        if has_sync(0) && (has_sync(2352) || has_sync(2448) || has_sync(2368)) {
            return Some((DISC, Confidence::CERTAIN));
        }
        if probe.has_extension(ISO.extensions) {
            return Some((ISO, Confidence::NAME_ONLY));
        }
        let is_named = is_part || probe.has_extension(DISC.extensions);
        is_named.then_some((DISC, Confidence::NAME_ONLY))
    }

    fn open(
        &self,
        format: &'static FormatInfo,
        mut input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let head = input.source.read_up_to_at(0, 16)?;
        let part = input
            .path
            .as_deref()
            .filter(|path| format.id == DISC.id && split::number(path).is_some());
        let is_part = part.is_some();
        let unpacked = if format.id == ISZ.id {
            Some(isz::open(&input, ctx)?)
        } else if daa::is_daa(&head) {
            Some(daa::open(&input, ctx)?)
        } else if let Some(path) = part {
            Some(split::open(path, Some(&input.source), None)?)
        } else {
            None
        };
        let mut files = Vec::new();
        if let Some(unpacked) = unpacked {
            (input.source, files) = unpacked;
            // What is next to it belongs to another image.
            input.path = None;
        }
        let extension = input.path.as_deref().and_then(|path| path.extension());
        let is_split = is_part
            || extension.is_some_and(|extension| {
                let extension = extension.as_encoded_bytes();
                !extension.is_empty() && extension.iter().all(u8::is_ascii_digit)
            });
        let mut disc = Disc::find(&input, options)?;
        if disc.files.is_empty() {
            disc.files = files;
        }
        let mut volume = open_volume(&disc, is_split, options, ctx)?;
        volume.info.format = format.id.to_owned();
        volume.info.volumes = std::mem::take(&mut disc.files);
        Ok(volume.into_reader(disc.data))
    }

    fn create(
        &self,
        _format: &'static FormatInfo,
        output: Output,
        options: &CreateOptions,
        _ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        Ok(Box::new(IsoWriter::new(output, options)?))
    }

    fn first_volume(&self, path: &std::path::Path) -> Option<PathBuf> {
        isz::first_volume(path).or_else(|| daa::first_volume(path))
    }
}

/// Everything on the disc.
fn open_volume(disc: &Disc, is_split: bool, options: &OpenOptions, ctx: &Ctx) -> Result<Volume> {
    let files = match disc.data.size() {
        0 => None,
        _ => best_files(disc, is_split, options.lenient, ctx)?,
    };
    let mut files = match files {
        Some(files) => files,
        None if disc.music.is_empty() => {
            let error = "there is no file system on the disc that is known here";
            return Err(Error::unsupported_format(error));
        }
        None => Files {
            nodes: Vec::new(),
            label: None,
            variant: "Audio CD".to_owned(),
            damaged: false,
        },
    };
    if files.nodes.is_empty() {
        files.nodes.extend(disc.songs(None));
    } else if !disc.music.is_empty() {
        let name = Name::Text("[AUDIO]".to_owned());
        let folder = files.nodes.len();
        files
            .nodes
            .push(Node::new(None, name, EntryKind::Directory));
        files.nodes.extend(disc.songs(Some(folder)));
    }
    ctx.limits().check_entries(files.nodes.len() as u64)?;
    let info = ArchiveInfo {
        variant: Some(files.variant),
        comment: files.label,
        damaged: files.damaged || disc.damaged,
        ..ArchiveInfo::default()
    };
    Volume::new(info, files.nodes, options, ctx)
}

/// The files of a disc that is a plain image, `None` if it is something else.
pub(crate) fn read(image: &SharedSource, lenient: bool, ctx: &Ctx) -> Result<Option<Files>> {
    best_files(&Disc::plain(Arc::clone(image)), false, lenient, ctx)
}

/// The files of the last session, from the file system that knows most about them.
fn best_files(disc: &Disc, is_split: bool, lenient: bool, ctx: &Ctx) -> Result<Option<Files>> {
    let size = disc.data.size();
    let session = disc.last_session(lenient)?;
    let descriptors = iso::Descriptors::read(&disc.data, session, lenient)?;
    let udf = match udf::read(&disc.data, session, lenient, ctx) {
        // There is something else to show.
        Err(e) if lenient && !e.is_fatal() && descriptors.is_some() => None,
        udf => udf?,
    };
    let is_damaged_udf = udf.is_none() && udf::is_announced(&disc.data, session);
    let Some(descriptors) = descriptors else {
        return Ok(udf);
    };
    let mut files = iso::read(disc, &descriptors, lenient, ctx)?;
    files.damaged |= is_damaged_udf;
    let mut claimed = descriptors.end() * SECTOR;
    if let Some(udf) = udf {
        // Rock Ridge has links and permissions, which programs for discs with both file
        // systems do not write into UDF.
        let has_more = files.variant == rock_ridge::NAME && files.nodes.len() >= udf.nodes.len();
        if !has_more {
            files = udf;
            claimed = 0;
        }
    }
    if let Some(catalog) = descriptors.boot_catalog {
        match iso::boot::images(&disc.data, catalog, &files.nodes) {
            Ok(images) => files.nodes.extend(images),
            // They are an extra, and everything else is there.
            Err(e) if !e.is_fatal() => files.damaged |= lenient,
            Err(e) => return Err(e),
        }
    }
    // Many images lack a few empty sectors at the end, which is no loss. If the image
    // was split, however, a volume is missing.
    let last = files.nodes.iter().map(|node| node.content.end()).max();
    let has_loss = last.unwrap_or(0) > size;
    if has_loss && (claimed == 0 || claimed > size) || is_split && claimed > size {
        if !lenient {
            return Err(Error::truncated(format!(
                "the image is cut off, it has {size} of {} bytes",
                claimed.max(last.unwrap_or(0))
            )));
        }
        files.damaged = true;
    }
    Ok(Some(files))
}
