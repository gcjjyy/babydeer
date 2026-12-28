//! What a window shows of single files: previews, and the pictures, sounds and films in
//! them, which the web view asks for on its own.
//!
//! Their addresses are `<archive>/full/<entry>` and, for a small picture,
//! `<archive>/<size>/<entry>`, after the address given to [`Desktop::new`]. `size` is the
//! longer side in pixels. Everything is percent-encoded, slashes may be.

mod documents;
mod psd;

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs::File,
    io::{Cursor, Read, Seek, SeekFrom},
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, PoisonError},
};

use babydeer_core::{
    Archive, Ctx, Entry, Error, ErrorCode, Result,
    ctx::OutputMeter,
    reader::{Flow, MeteredReader, Selection},
};
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageReader, codecs};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde::Serialize;

use super::{Desktop, archives::Loaded, last_part, locked};
use crate::contents::{Found, SearchRequest, file_row};
use crate::{kinds::Kind, text};
use documents::{Document, MAX_DOCUMENT};

/// A file as it can be shown without unpacking the archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Preview {
    Text {
        text: String,
        /// There is more in the file.
        truncated: bool,
    },
    Image {
        url: String,
    },
    Audio {
        url: String,
    },
    Video {
        url: String,
    },
    None {
        reason: NoPreview,
    },
}

/// Why there is nothing to see.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NoPreview {
    /// It is no file, or not there.
    Folder,
    TooBig,
    UnknownType,
    /// The password is missing.
    Encrypted,
    /// Too much would have to be unpacked before it.
    Solid,
}

/// Answer to a request of the web view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaResponse {
    /// Status code of HTTP.
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

const MAX_TEXT: u64 = 512 << 10;
const MAX_PICTURE: u64 = 64 << 20;
const MAX_FILE: u64 = 1 << 30;
/// What may be unpacked for nothing on the way to a file. Takes about a second.
const MAX_ON_THE_WAY: u64 = 256 << 20;
/// Players ask for the rest of a film, but take a part of it.
const MAX_PART: u64 = 1 << 20;
/// Side of the pictures made from formats the web view does not know.
const LARGE: u32 = 2048;
/// Pictures up to this size are not worth being made smaller.
const SMALL_FILE: usize = 64 << 10;
/// Memory for decoding a picture.
const MAX_DECODED: u64 = 512 << 20;

/// Media the web view can show, with their types.
fn media_type(name: &str) -> Option<(Kind, &'static str)> {
    let (_, extension) = name.rsplit_once('.')?;
    let kind = Kind::of(name);
    Some(match extension.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" => (Kind::Image, "image/jpeg"),
        "png" => (Kind::Image, "image/png"),
        "apng" => (Kind::Image, "image/apng"),
        "gif" => (Kind::Image, "image/gif"),
        "webp" => (Kind::Image, "image/webp"),
        "avif" => (Kind::Image, "image/avif"),
        "bmp" => (Kind::Image, "image/bmp"),
        "ico" => (Kind::Image, "image/x-icon"),
        "svg" => (Kind::Image, "image/svg+xml"),
        "psd" => (Kind::Image, "image/vnd.adobe.photoshop"),
        "tif" | "tiff" => (Kind::Image, "image/tiff"),
        "heic" | "heif" if cfg!(target_os = "macos") => (Kind::Image, "image/heic"),
        "mp3" => (kind, "audio/mpeg"),
        "m4a" => (kind, "audio/mp4"),
        "aac" => (kind, "audio/aac"),
        "flac" => (kind, "audio/flac"),
        "wav" => (kind, "audio/wav"),
        "ogg" | "oga" | "opus" => (kind, "audio/ogg"),
        "mp4" | "m4v" => (kind, "video/mp4"),
        "webm" => (kind, "video/webm"),
        "ogv" => (kind, "video/ogg"),
        "mov" => (kind, "video/quicktime"),
        "mkv" => (kind, "video/x-matroska"),
        _ => return None,
    })
}

/// Whether it is worth looking for text in a file.
fn may_be_text(name: &str) -> bool {
    const DOCUMENTS: [&str; 6] = ["txt", "md", "csv", "tsv", "tex", "log"];
    match Kind::of(name) {
        Kind::Code | Kind::Other => true,
        Kind::Document => {
            let extension = name.rsplit('.').next().unwrap_or_default();
            DOCUMENTS.iter().any(|e| e.eq_ignore_ascii_case(extension))
        }
        _ => false,
    }
}

fn is_password_error(error: &Error) -> bool {
    matches!(
        error.code(),
        ErrorCode::PasswordRequired | ErrorCode::WrongPassword
    )
}

/// What the web view keeps as it is in the path of an address.
const ENCODED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b'/');

/// What an address leads to.
#[derive(Debug, PartialEq, Eq)]
struct Address {
    archive: u64,
    /// `None` for the file as it is.
    size: Option<u32>,
    entry: String,
}

impl Address {
    fn parse(path: &str) -> Option<Self> {
        let path = path.strip_prefix('/').unwrap_or(path);
        let path = percent_decode_str(path).decode_utf8().ok()?;
        let mut parts = path.splitn(3, '/');
        Some(Address {
            archive: parts.next()?.parse().ok()?,
            size: match parts.next()? {
                "full" => None,
                size => Some(
                    size.parse()
                        .ok()
                        .filter(|size| (1..=LARGE).contains(size))?,
                ),
            },
            entry: parts.next()?.to_owned(),
        })
    }
}

impl Desktop {
    /// Where the web view gets an entry: as it is, or as a picture whose longer side has
    /// this many pixels.
    pub fn media_url(&self, archive: u64, entry: &str, size: Option<u32>) -> String {
        let media = &self.shared.media;
        let size = size.map_or_else(|| "full".to_owned(), |size| size.to_string());
        let entry = utf8_percent_encode(entry, ENCODED);
        format!("{media}{archive}/{size}/{entry}")
    }

    /// What the window shows of an entry. Pictures, sound and films are an address for
    /// the web view.
    pub fn preview(&self, archive: u64, entry: &str) -> Result<Preview> {
        let loaded = self.archive(archive)?;
        let none = |reason| Ok(Preview::None { reason });
        let Some(file) = loaded.file(entry) else {
            return none(NoPreview::Folder);
        };
        let name = last_part(entry);
        let media = media_type(name);
        let document = Document::of(name);
        if matches!(file.meta.kind, babydeer_core::EntryKind::Symlink { .. })
            || (media.is_none() && document.is_none() && !may_be_text(name))
        {
            return none(NoPreview::UnknownType);
        }
        let is_picture = matches!(media, Some((Kind::Image, _)));
        let most = if is_picture {
            MAX_PICTURE
        } else if document.is_some() {
            MAX_DOCUMENT
        } else {
            MAX_FILE
        };
        if file.size.is_some_and(|size| size > most) {
            return none(NoPreview::TooBig);
        }
        if self.on_the_way(&loaded, &file)? > MAX_ON_THE_WAY {
            return none(NoPreview::Solid);
        }
        if file.encrypted {
            match self.unlock(&loaded) {
                Err(e) if is_password_error(&e) => return none(NoPreview::Encrypted),
                other => other?,
            }
        }
        let url = |size| self.media_url(archive, entry, size);
        Ok(match media {
            Some((Kind::Image, "image/vnd.adobe.photoshop")) => Preview::Image {
                url: url(Some(LARGE)),
            },
            Some((Kind::Image, "image/tiff")) if !cfg!(target_os = "macos") => Preview::Image {
                url: url(Some(LARGE)),
            },
            Some((Kind::Image, _)) => Preview::Image { url: url(None) },
            Some((Kind::Audio, _)) => Preview::Audio { url: url(None) },
            Some(_) => Preview::Video { url: url(None) },
            None => {
                let app = &self.shared.app;
                let ctx = self.context();
                let limit = if document.is_some() {
                    MAX_DOCUMENT
                } else {
                    MAX_TEXT
                };
                let read = |archive: &mut Archive| archive.read_to_vec(file.index, limit, &ctx);
                let (data, truncated) = loaded.read(app, &self.control(), read)?;
                if let Some(doc) = document {
                    if truncated {
                        return none(NoPreview::TooBig);
                    }
                    return match doc.text(
                        &app.engine,
                        data,
                        self.window.closing.clone(),
                        MAX_TEXT as usize,
                    ) {
                        Some((text, truncated)) => Ok(Preview::Text { text, truncated }),
                        None => none(NoPreview::UnknownType),
                    };
                }
                match text::decode(&data, app.locale.as_deref()) {
                    Some(text) => Preview::Text {
                        text: text.text,
                        truncated,
                    },
                    None => return none(NoPreview::UnknownType),
                }
            }
        })
    }

    /// One bounded pass through the requested files, including solid archives.
    pub(super) fn search_content(
        &self,
        loaded: &Loaded,
        request: &SearchRequest,
        limit: usize,
    ) -> Result<Found> {
        const BATCH_BYTES: u64 = 128 << 20;
        let app = &self.shared.app;
        let matcher = regex::RegexBuilder::new(&regex::escape(&request.content))
            .case_insensitive(true)
            .size_limit(4 << 20)
            .build()
            .map_err(|_| Error::invalid_argument("search text is too long"))?;
        let ctx = Ctx::builder()
            .cancel(self.window.closing.clone())
            .limits(babydeer_core::Limits {
                max_total_bytes: Some(BATCH_BYTES),
                ..Default::default()
            })
            .build();
        loaded.read(app, &self.control(), |archive| {
            let mut found = Found::default();
            let mut remaining = BATCH_BYTES;
            let mut indices = Vec::new();
            for entry in request.matching(archive.entries()) {
                ctx.check_cancelled()?;
                let size = entry.size.unwrap_or(MAX_DOCUMENT);
                let document = Document::of(entry.name()).is_some();
                if !entry.is_file()
                    || size > MAX_DOCUMENT
                    || (!document && !may_be_text(entry.name()))
                {
                    found.skipped += 1;
                    continue;
                }
                // A small document can contain many MiB of compressed XML or PDF streams.
                let cost = if document {
                    size.saturating_add(documents::MAX_EXPANDED as u64)
                } else {
                    size
                };
                if indices.len() == limit || remaining < cost {
                    found.truncated = true;
                    found.next = Some(entry.index);
                    break;
                }
                indices.push(entry.index);
                remaining -= cost;
            }
            let selection: Selection = indices.into_iter().collect();
            if selection.is_empty() {
                return Ok(found);
            }
            let meter = OutputMeter::new(archive.packed_size());
            let mut read = |entry: &Entry, data: &mut dyn Read| {
                let mut bytes = Vec::new();
                let mut data = MeteredReader::new(data, &meter, &ctx).take(MAX_DOCUMENT + 1);
                let content = match data.read_to_end(&mut bytes).map_err(Error::from) {
                    Err(e) if e.is_fatal() || is_password_error(&e) => return Err(e),
                    Err(_) => None,
                    Ok(_) if bytes.len() as u64 > MAX_DOCUMENT => None,
                    Ok(_) => {
                        if let Some(doc) = Document::of(entry.name()) {
                            doc.text(
                                &app.engine,
                                bytes,
                                self.window.closing.clone(),
                                MAX_DOCUMENT as usize,
                            )
                        } else {
                            text::decode(&bytes, app.locale.as_deref()).map(|t| (t.text, false))
                        }
                    }
                };
                match content {
                    Some((value, _)) if matcher.is_match(&value) => {
                        found.rows.push(file_row(entry))
                    }
                    Some((_, false)) => {}
                    _ => found.skipped += 1,
                }
                Ok(Flow::Continue)
            };
            archive.read_entries(&selection, &ctx, &mut read)?;
            Ok(found)
        })
    }

    fn context(&self) -> Ctx {
        Ctx::builder().cancel(self.window.closing.clone()).build()
    }

    /// Make sure that the encrypted files can be read.
    pub(super) fn unlock(&self, loaded: &Loaded) -> Result<()> {
        let (app, control, ctx) = (&self.shared.app, self.control(), self.context());
        let find = |archive: &mut Archive| archive.find_password(&ctx).map(drop);
        match loaded.read(app, &control, find) {
            Err(e) if is_password_error(&e) && app.memory.password(loaded.path()).is_some() => {
                // A job has asked for it in the meantime.
                loaded.close_file();
                loaded.read(app, &control, find)
            }
            other => other,
        }
    }

    /// How much has to be unpacked before a file, because it shares a block with others.
    fn on_the_way(&self, loaded: &Loaded, file: &Entry) -> Result<u64> {
        if !loaded.view.details.solid {
            return Ok(0);
        }
        loaded.read(&self.shared.app, &self.control(), |archive| {
            let blocks: Vec<usize> = {
                let reader = archive.reader();
                (0..=file.index).map(|index| reader.block(index)).collect()
            };
            let Some(own) = blocks.last() else {
                return Ok(0);
            };
            let before = archive.entries().iter().zip(&blocks);
            let same = before.filter(|(entry, block)| *block == own && entry.index != file.index);
            let sizes = same.map(|(entry, _)| entry.size.unwrap_or(0));
            Ok(sizes.fold(0, u64::saturating_add))
        })
    }

    /// Answer a request of the web view. `path` is what follows the address given to
    /// [`Desktop::new`], and `range` the header of this name.
    pub fn serve(&self, path: &str, range: Option<&str>) -> MediaResponse {
        self.try_to_serve(path, range).unwrap_or_else(|e| {
            let status = match e.code() {
                ErrorCode::NotFound | ErrorCode::InvalidArgument => 404,
                ErrorCode::PasswordRequired | ErrorCode::WrongPassword => 403,
                _ => 500,
            };
            let body = e.message().to_owned().into_bytes();
            MediaResponse::new(status, "text/plain; charset=utf-8", body)
        })
    }

    fn try_to_serve(&self, path: &str, range: Option<&str>) -> Result<MediaResponse> {
        let not_found = || Error::new(ErrorCode::NotFound, "there is no such file");
        let address = Address::parse(path).ok_or_else(not_found)?;
        let loaded = self.archive(address.archive)?;
        let file = loaded.file(&address.entry).ok_or_else(not_found)?;
        let (kind, media_type) = media_type(&address.entry).ok_or_else(not_found)?;
        if kind != Kind::Image {
            let path = loaded.pictures.film(file.index, || {
                let folder = self.shared.outside.new_folder()?;
                let entries = [address.entry.clone()];
                let done = self.unpack_into(&folder, &loaded, &entries, &self.control());
                match done.outputs.into_iter().next() {
                    Some(file) => Ok(file),
                    None => Err(Error::new(ErrorCode::Io, "the file could not be unpacked")),
                }
            })?;
            return part_of(File::open(path)?, media_type, range);
        }
        let picture = |media_type, data: &[u8]| MediaResponse::new(200, media_type, data.to_vec());
        let Some(size) = address.size else {
            return Ok(picture(media_type, &self.content(&loaded, &file)?));
        };
        let key = (file.index, size);
        if let Some(small) = loaded.pictures.cached(key) {
            return Ok(picture(small.media_type, &small.data));
        }
        let data = self.content(&loaded, &file)?;
        let small = if media_type == "image/vnd.adobe.photoshop" {
            let image = psd::composite(&data).ok_or_else(not_found)?;
            Some(encode_picture(image, size, None, None).ok_or_else(not_found)?)
        } else {
            smaller(&data, size)
        };
        let small = Arc::new(small.unwrap_or_else(|| Small {
            media_type,
            data: data.to_vec(),
        }));
        loaded.pictures.keep(key, &small);
        Ok(picture(small.media_type, &small.data))
    }

    /// The content of a file that fits into memory. Requests that come at the same time
    /// are answered with one pass over the archive.
    fn content(&self, loaded: &Loaded, file: &Entry) -> Result<Arc<Vec<u8>>> {
        let ctx = self.context();
        let size_of = |index: usize| {
            let size = loaded.entries(|all| all.get(index).and_then(|e| e.size));
            size.unwrap_or(MAX_PICTURE)
        };
        loaded.pictures.queue.get(file.index, size_of, |batch| {
            let mut found = HashMap::new();
            let result = loaded.read(&self.shared.app, &self.control(), |archive| {
                read_all(archive, batch, &ctx, &mut found)
            });
            (found, result.err())
        })
    }
}

type Content = Result<Arc<Vec<u8>>>;

/// Read several files into memory. One that is damaged does not stop the others.
fn read_all(
    archive: &mut Archive,
    batch: &[usize],
    ctx: &Ctx,
    found: &mut HashMap<usize, Content>,
) -> Result<()> {
    // Hard links have no content of their own.
    let is_link = |index: &usize| {
        let entry = archive.entries().get(*index);
        entry.is_some_and(|e| e.meta.kind.data_source().is_some())
    };
    let links = if batch.iter().any(is_link) {
        archive.link_targets()
    } else {
        HashMap::new()
    };
    let source = |index: &usize| links.get(index).copied().unwrap_or(*index);
    let selection: Selection = batch.iter().map(source).collect();
    let meter = OutputMeter::new(archive.packed_size());
    let mut read = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        let data = MeteredReader::new(data, &meter, ctx);
        let result = match data.take(MAX_PICTURE + 1).read_to_end(&mut content) {
            Ok(_) if content.len() as u64 <= MAX_PICTURE => Ok(Arc::new(content)),
            Ok(_) => Err(Error::invalid_argument("the file is too big to be shown")),
            Err(e) => Err(Error::from(e)),
        };
        if let Err(e) = &result
            && e.is_fatal()
        {
            return Err(e.clone());
        }
        for index in batch.iter().filter(|i| source(i) == entry.index) {
            found.insert(*index, result.clone());
        }
        Ok(Flow::Continue)
    };
    archive.read_entries(&selection, ctx, &mut read)
}

/// The pictures of an archive that somebody looks at.
#[derive(Default)]
pub(super) struct Pictures {
    queue: Queue,
    small: Mutex<Cache>,
    /// Sounds and films that have been unpacked.
    films: Mutex<HashMap<usize, PathBuf>>,
}

impl Pictures {
    fn cached(&self, key: (usize, u32)) -> Option<Arc<Small>> {
        locked(&self.small).get(key)
    }

    fn keep(&self, key: (usize, u32), small: &Arc<Small>) {
        locked(&self.small).insert(key, small);
    }

    /// The file for a film. Players send several requests at once, of which the first
    /// one unpacks it.
    fn film(&self, index: usize, unpack: impl FnOnce() -> Result<PathBuf>) -> Result<PathBuf> {
        let mut films = locked(&self.films);
        if let Some(path) = films.get(&index).filter(|path| path.exists()) {
            return Ok(path.clone());
        }
        let path = unpack()?;
        films.insert(index, path.clone());
        Ok(path)
    }

    /// Forget everything, and remove the films from the disk.
    pub fn clear(&self) {
        *locked(&self.small) = Cache::default();
        for (_, film) in locked(&self.films).drain() {
            if let Some(folder) = film.parent() {
                let _ = std::fs::remove_dir_all(folder);
            }
        }
    }
}

/// Collects the requests that come while the archive is busy.
#[derive(Default)]
struct Queue {
    state: Mutex<Waiting>,
    changed: Condvar,
}

#[derive(Default)]
struct Waiting {
    /// How many requests there are for each file.
    wanted: BTreeMap<usize, usize>,
    ready: HashMap<usize, Content>,
    /// Somebody is reading.
    busy: bool,
}

/// The one who reads. Whatever happens to it, the others must not wait forever.
struct Turn<'a>(&'a Queue);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        locked(&self.0.state).busy = false;
        self.0.changed.notify_all();
    }
}

impl Queue {
    /// Bytes to unpack in one pass, during which nobody else can use the archive.
    const MAX_PASS: u64 = 32 << 20;

    fn get(
        &self,
        index: usize,
        size_of: impl Fn(usize) -> u64,
        read: impl Fn(&[usize]) -> (HashMap<usize, Content>, Option<Error>),
    ) -> Content {
        let mut state = locked(&self.state);
        *state.wanted.entry(index).or_default() += 1;
        loop {
            if let Some(content) = state.ready.get(&index).cloned() {
                let left = state.wanted.get_mut(&index).map_or(0, |waiting| {
                    *waiting -= 1;
                    *waiting
                });
                if left == 0 {
                    state.wanted.remove(&index);
                    state.ready.remove(&index);
                }
                return content;
            }
            if state.busy {
                let woken = self.changed.wait(state);
                state = woken.unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            state.busy = true;
            let mut batch = vec![index];
            let mut size = size_of(index);
            for &other in state.wanted.keys().filter(|i| **i != index) {
                size = size.saturating_add(size_of(other));
                if size <= Self::MAX_PASS && !state.ready.contains_key(&other) {
                    batch.push(other);
                }
            }
            drop(state);
            let turn = Turn(self);
            let (mut found, error) = read(&batch);
            let mut results = locked(&self.state);
            for index in batch {
                let missing = || {
                    let e = Error::new(ErrorCode::NotFound, "there is no such file");
                    Err(error.clone().unwrap_or(e))
                };
                let content = found.remove(&index).unwrap_or_else(missing);
                results.ready.insert(index, content);
            }
            drop(results);
            drop(turn);
            state = locked(&self.state);
        }
    }
}

/// A picture made for the grid.
struct Small {
    media_type: &'static str,
    data: Vec<u8>,
}

/// The small pictures that were asked for last.
#[derive(Default)]
struct Cache {
    pictures: VecDeque<((usize, u32), Arc<Small>)>,
    size: usize,
}

impl Cache {
    const MAX_SIZE: usize = 32 << 20;

    fn get(&mut self, key: (usize, u32)) -> Option<Arc<Small>> {
        let at = self.pictures.iter().position(|(k, _)| *k == key)?;
        let found = self.pictures.remove(at)?;
        let picture = Arc::clone(&found.1);
        self.pictures.push_back(found);
        Some(picture)
    }

    fn insert(&mut self, key: (usize, u32), picture: &Arc<Small>) {
        self.size += picture.data.len();
        self.pictures.push_back((key, Arc::clone(picture)));
        while self.size > Self::MAX_SIZE
            && let Some((_, old)) = self.pictures.pop_front()
        {
            self.size -= old.data.len();
        }
    }
}

/// A picture whose longer side has at most `size` pixels, or `None` if it should be shown
/// as it is: because it is small already, or because only the web view can read it.
fn smaller(data: &[u8], size: u32) -> Option<Small> {
    let mut reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODED);
    reader.limits(limits);
    let is_known = reader.format() != Some(image::ImageFormat::Tiff);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if is_known && data.len() <= SMALL_FILE && width.max(height) <= size.saturating_mul(2) {
        return None;
    }
    let orientation = decoder.orientation().ok();
    // Without it, the colours of most phones would look pale.
    let profile = decoder.icc_profile().ok().flatten();
    let profile = profile.filter(|p| p.get(16..20) == Some(&b"RGB "[..]));
    encode_picture(
        DynamicImage::from_decoder(decoder).ok()?,
        size,
        orientation,
        profile,
    )
}

fn encode_picture(
    mut picture: DynamicImage,
    size: u32,
    orientation: Option<image::metadata::Orientation>,
    profile: Option<Vec<u8>>,
) -> Option<Small> {
    let (width, height) = (picture.width(), picture.height());
    if width.max(height) > size {
        picture = picture.thumbnail(size, size);
    }
    if let Some(orientation) = orientation {
        picture.apply_orientation(orientation);
    }
    let mut out = Vec::new();
    let media_type = if picture.color().has_alpha() {
        let mut encoder = codecs::png::PngEncoder::new(&mut out);
        if let Some(profile) = profile {
            let _ = encoder.set_icc_profile(profile);
        }
        DynamicImage::from(picture.into_rgba8())
            .write_with_encoder(encoder)
            .ok()?;
        "image/png"
    } else {
        let mut encoder = codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82);
        if let Some(profile) = profile {
            let _ = encoder.set_icc_profile(profile);
        }
        DynamicImage::from(picture.into_rgb8())
            .write_with_encoder(encoder)
            .ok()?;
        "image/jpeg"
    };
    Some(Small {
        media_type,
        data: out,
    })
}

impl MediaResponse {
    fn new(status: u16, media_type: &str, body: Vec<u8>) -> Self {
        MediaResponse {
            status,
            headers: vec![
                ("Content-Type", media_type.to_owned()),
                ("Content-Length", body.len().to_string()),
                // Files from archives are nothing for the cache of the web view, and a
                // drawing must not be able to do more than being seen.
                ("Cache-Control", "no-store".to_owned()),
                ("X-Content-Type-Options", "nosniff".to_owned()),
                (
                    "Content-Security-Policy",
                    "default-src 'none'; style-src 'unsafe-inline'; img-src data:; sandbox"
                        .to_owned(),
                ),
            ],
            body,
        }
    }
}

/// A part of a file, as players ask for it.
fn part_of(mut file: File, media_type: &str, range: Option<&str>) -> Result<MediaResponse> {
    let len = file.metadata()?.len();
    let Some((start, end)) = range.and_then(|range| parse_range(range, len)) else {
        if range.is_some() {
            let mut response = MediaResponse::new(416, media_type, Vec::new());
            let all = format!("bytes */{len}");
            response.headers.push(("Content-Range", all));
            return Ok(response);
        }
        let mut body = Vec::new();
        file.read_to_end(&mut body)?;
        let mut response = MediaResponse::new(200, media_type, body);
        response.headers.push(("Accept-Ranges", "bytes".to_owned()));
        return Ok(response);
    };
    let end = end.min(start.saturating_add(MAX_PART - 1));
    file.seek(SeekFrom::Start(start))?;
    let mut body = Vec::new();
    file.take(end - start + 1).read_to_end(&mut body)?;
    let mut response = MediaResponse::new(206, media_type, body);
    let part = format!("bytes {start}-{end}/{len}");
    response.headers.push(("Accept-Ranges", "bytes".to_owned()));
    response.headers.push(("Content-Range", part));
    Ok(response)
}

/// The first and the last byte of a range, or `None` if there is no such part.
fn parse_range(range: &str, len: u64) -> Option<(u64, u64)> {
    let last = len.checked_sub(1)?;
    // Of several ranges the first one has to do.
    let range = range.trim().strip_prefix("bytes=")?.split(',').next()?;
    let (start, end) = range.trim().split_once('-')?;
    let (start, end) = match (start, end) {
        ("", count) => (len.saturating_sub(count.parse().ok()?), last),
        (start, "") => (start.parse().ok()?, last),
        (start, end) => (start.parse().ok()?, end.parse::<u64>().ok()?.min(last)),
    };
    (start <= end).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use std::{thread, time::Duration};

    use super::*;

    #[test]
    fn addresses_lead_to_entries() {
        let address = |archive, size, entry: &str| {
            Some(Address {
                archive,
                size,
                entry: entry.to_owned(),
            })
        };
        for (path, expected) in [
            ("/7/full/a/b%20c.png", address(7, None, "a/b c.png")),
            (
                "7%2F320%2Fa%2F100%25.png",
                address(7, Some(320), "a/100%.png"),
            ),
            (
                "/7/320/%EC%82%AC%EC%A7%84.jpg",
                address(7, Some(320), "사진.jpg"),
            ),
            ("/7/0/a.png", None),
            ("/7/99999/a.png", None),
            ("/x/full/a.png", None),
            ("/7/full", None),
            ("/7/full/%FF.png", None),
        ] {
            assert_eq!(Address::parse(path), expected, "{path}");
        }
    }

    #[test]
    fn ranges() {
        for (range, len, expected) in [
            ("bytes=0-", 10, Some((0, 9))),
            ("bytes=0-1", 10, Some((0, 1))),
            ("bytes=4-99", 10, Some((4, 9))),
            ("bytes=-3", 10, Some((7, 9))),
            ("bytes=-30", 10, Some((0, 9))),
            ("bytes=2-3,5-6", 10, Some((2, 3))),
            ("bytes=10-", 10, None),
            ("bytes=5-4", 10, None),
            ("bytes=-0", 10, None),
            ("bytes=0-", 0, None),
            ("lines=0-", 10, None),
            ("bytes=x", 10, None),
        ] {
            assert_eq!(parse_range(range, len), expected, "{range}");
        }
    }

    #[test]
    fn requests_at_the_same_time_share_a_pass() {
        let queue = Queue::default();
        let passes = Mutex::new(Vec::new());
        let read = |batch: &[usize]| {
            // The first pass takes until all others have queued up.
            while batch == [0] && locked(&queue.state).wanted.values().sum::<usize>() < 6 {
                thread::sleep(Duration::from_millis(1));
            }
            let mut batch = batch.to_vec();
            batch.sort_unstable();
            passes.lock().unwrap().push(batch.clone());
            let content = |i: &usize| (*i, Ok(Arc::new(vec![*i as u8])));
            let found = batch.iter().filter(|i| **i != 4).map(content);
            (found.collect(), None)
        };
        thread::scope(|scope| {
            for index in [0, 1, 2, 3, 3, 4] {
                let (queue, read) = (&queue, &read);
                scope.spawn(move || {
                    let content = queue.get(index, |_| 1, read);
                    match index {
                        4 => assert_eq!(content.unwrap_err().code(), ErrorCode::NotFound),
                        _ => assert_eq!(*content.unwrap(), [index as u8]),
                    }
                });
                while index == 0 && !locked(&queue.state).busy {
                    thread::sleep(Duration::from_millis(1));
                }
            }
        });
        assert_eq!(*passes.lock().unwrap(), [vec![0], vec![1, 2, 3, 4]]);
        let left = locked(&queue.state);
        assert!(left.ready.is_empty() && left.wanted.is_empty() && !left.busy);
    }

    #[test]
    fn a_crash_while_reading_does_not_stop_the_others() {
        let queue = Queue::default();
        let crash = |_: &[usize]| panic!("on purpose");
        let crashed = thread::scope(|scope| {
            let first = scope.spawn(|| queue.get(1, |_| 1, crash));
            first.join().is_err()
        });
        assert!(crashed);
        let content = queue.get(
            2,
            |_| 1,
            |batch| {
                let content = |i: &usize| (*i, Ok(Arc::new(Vec::new())));
                (batch.iter().map(content).collect(), None)
            },
        );
        assert!(content.unwrap().is_empty());
    }

    #[test]
    fn pictures_get_smaller() {
        let mut large = image::RgbImage::new(600, 300);
        for (x, y, pixel) in large.enumerate_pixels_mut() {
            *pixel = image::Rgb([x as u8, y as u8, (x ^ y) as u8]);
        }
        let mut png = Vec::new();
        let large = DynamicImage::from(large);
        large
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let small = smaller(&png, 100).unwrap();
        assert_eq!(small.media_type, "image/jpeg");
        let decoded = image::load_from_memory(&small.data).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (100, 50));

        // An icon stays as it is, and what cannot be read as well.
        let icon = DynamicImage::new_rgba8(32, 32);
        let mut png = Vec::new();
        icon.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert!(smaller(&png, 160).is_none());
        assert!(smaller(b"<svg/>", 160).is_none());

        // The web view knows nothing about TIFF, whatever its size.
        let mut tiff = Vec::new();
        icon.write_to(&mut Cursor::new(&mut tiff), image::ImageFormat::Tiff)
            .unwrap();
        assert_eq!(smaller(&tiff, 160).unwrap().media_type, "image/png");
    }

    #[test]
    fn the_cache_forgets_the_oldest() {
        let mut cache = Cache::default();
        let picture = |len: usize| {
            Arc::new(Small {
                media_type: "image/png",
                data: vec![0; len],
            })
        };
        let half = picture(Cache::MAX_SIZE / 2);
        cache.insert((1, 160), &half);
        cache.insert((2, 160), &half);
        assert!(cache.get((1, 160)).is_some());
        cache.insert((3, 160), &half);
        assert!(cache.get((2, 160)).is_none());
        assert!(cache.get((1, 160)).is_some() && cache.get((3, 160)).is_some());
        assert_eq!(cache.size, Cache::MAX_SIZE / 2 * 2);
    }
}
