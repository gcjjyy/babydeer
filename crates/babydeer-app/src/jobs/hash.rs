//! Checksums of files and of what is in archives.

use std::{
    fmt,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    str::FromStr,
    sync::Arc,
};

use babydeer_core::{Ctx, Entry, Error, ErrorCode, Result, ResultExt, reader::Flow};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use walkdir::WalkDir;

use super::{Access, Control, Report, Run, Stop, Work, access::How};
use crate::{App, names::file_name, paths, problem::Problem, select::Filter, store::MAX_LEN};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Algorithm {
    #[serde(rename = "crc32")]
    Crc32,
    #[serde(rename = "md5")]
    Md5,
    #[serde(rename = "sha1")]
    Sha1,
    #[serde(rename = "sha256")]
    Sha256,
    #[serde(rename = "sha512")]
    Sha512,
    #[serde(rename = "sha3-256")]
    Sha3_256,
    #[serde(rename = "blake3")]
    Blake3,
    #[serde(rename = "xxh3")]
    Xxh3,
}

impl Algorithm {
    pub const ALL: [Algorithm; 8] = [
        Algorithm::Crc32,
        Algorithm::Md5,
        Algorithm::Sha1,
        Algorithm::Sha256,
        Algorithm::Sha512,
        Algorithm::Sha3_256,
        Algorithm::Blake3,
        Algorithm::Xxh3,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Algorithm::Crc32 => "crc32",
            Algorithm::Md5 => "md5",
            Algorithm::Sha1 => "sha1",
            Algorithm::Sha256 => "sha256",
            Algorithm::Sha512 => "sha512",
            Algorithm::Sha3_256 => "sha3-256",
            Algorithm::Blake3 => "blake3",
            Algorithm::Xxh3 => "xxh3",
        }
    }

    /// Hexadecimal digits of a checksum.
    fn digits(self) -> usize {
        match self {
            Algorithm::Crc32 => 8,
            Algorithm::Xxh3 => 16,
            Algorithm::Md5 => 32,
            Algorithm::Sha1 => 40,
            Algorithm::Sha256 | Algorithm::Sha3_256 | Algorithm::Blake3 => 64,
            Algorithm::Sha512 => 128,
        }
    }

    fn hasher(self) -> Hasher {
        match self {
            Algorithm::Crc32 => Hasher::Crc32(crc32fast::Hasher::new()),
            Algorithm::Md5 => Hasher::Md5(md5::Md5::new()),
            Algorithm::Sha1 => Hasher::Sha1(sha1::Sha1::new()),
            Algorithm::Sha256 => Hasher::Sha256(sha2::Sha256::new()),
            Algorithm::Sha512 => Hasher::Sha512(sha2::Sha512::new()),
            Algorithm::Sha3_256 => Hasher::Sha3(sha3::Sha3_256::new()),
            Algorithm::Blake3 => Hasher::Blake3(Box::default()),
            Algorithm::Xxh3 => Hasher::Xxh3(Box::default()),
        }
    }
}

impl fmt::Display for Algorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

impl FromStr for Algorithm {
    type Err = Error;

    /// Also takes the ways other programs write them, such as `SHA-256`.
    fn from_str(text: &str) -> Result<Self> {
        let plain = |s: &str| s.to_ascii_lowercase().replace(['-', '_'], "");
        let wanted = plain(text);
        let found = Self::ALL.into_iter().find(|a| plain(a.id()) == wanted);
        found.ok_or_else(|| {
            let known = Self::ALL.map(Algorithm::id).join(", ");
            Error::invalid_argument(format!("unknown algorithm {text:?}; choose from {known}"))
        })
    }
}

enum Hasher {
    Crc32(crc32fast::Hasher),
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha512(sha2::Sha512),
    Sha3(sha3::Sha3_256),
    Blake3(Box<blake3::Hasher>),
    Xxh3(Box<xxhash_rust::xxh3::Xxh3>),
}

impl Hasher {
    fn update(&mut self, data: &[u8]) {
        match self {
            Hasher::Crc32(h) => h.update(data),
            Hasher::Md5(h) => h.update(data),
            Hasher::Sha1(h) => h.update(data),
            Hasher::Sha256(h) => h.update(data),
            Hasher::Sha512(h) => h.update(data),
            Hasher::Sha3(h) => h.update(data),
            Hasher::Blake3(h) => {
                h.update(data);
            }
            Hasher::Xxh3(h) => h.update(data),
        }
    }

    fn finish(self) -> String {
        match self {
            Hasher::Crc32(h) => hex(&h.finalize().to_be_bytes()),
            Hasher::Md5(h) => hex(&h.finalize()),
            Hasher::Sha1(h) => hex(&h.finalize()),
            Hasher::Sha256(h) => hex(&h.finalize()),
            Hasher::Sha512(h) => hex(&h.finalize()),
            Hasher::Sha3(h) => hex(&h.finalize()),
            Hasher::Blake3(h) => hex(h.finalize().as_bytes()),
            Hasher::Xxh3(h) => hex(&h.digest().to_be_bytes()),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, Default)]
pub struct HashRequest {
    /// Folders stand for all files in them.
    pub files: Vec<PathBuf>,
    pub algorithms: Vec<Algorithm>,
    /// Look into the files as archives and take the checksums of their entries.
    pub entries: Option<Filter>,
    pub access: Access,
    /// The file the checksums are being written to. It is left out, because it changes
    /// with every line.
    pub list: Option<Arc<same_file::Handle>>,
}

/// One checksum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Sum {
    /// A file, or a path in an archive.
    pub path: String,
    pub algorithm: Algorithm,
    pub value: String,
}

/// The checksums of a file, or of all files in a folder or an archive.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hashed {
    pub sums: Vec<Sum>,
    pub files: u64,
    pub bytes: u64,
    /// Files that could not be read.
    pub failures: Vec<Problem>,
}

impl Work for Hashed {
    fn files(&self) -> u64 {
        self.files
    }

    fn bytes(&self) -> u64 {
        self.bytes
    }

    fn failures(&self) -> &[Problem] {
        &self.failures
    }
}

impl App {
    pub fn hash(&self, request: &HashRequest, control: &Control) -> Report<Hashed> {
        let run = Run::new(self, control);
        run.each(&request.files, |path| match &request.entries {
            Some(filter) => run.hash_entries(request, filter, path),
            None => run.hash_files(request, path),
        })
    }

    /// Compare files with a list made by `sha256sum` or a similar program.
    /// Relative names are looked up in `folder`.
    pub fn check_sums(
        &self,
        lines: &[SumLine],
        folder: &Path,
        control: &Control,
    ) -> Report<Checked> {
        let run = Run::new(self, control);
        let paths = lines.iter().map(|l| folder.join(paths::from_text(&l.path)));
        let paths: Vec<PathBuf> = paths.collect();
        let mut lines = lines.iter();
        run.each(&paths, |path| {
            let line = lines.next().ok_or_else(|| Error::internal("no line"))?;
            let ctx = run.step(1.0);
            let (mut sums, bytes) = hash_file(path, &line.algorithms, &ctx)?;
            let right = sums.iter().position(|sum| sum.value == line.value);
            if sums.is_empty() {
                return Err(Error::internal("a checksum without an algorithm").into());
            }
            let mismatch = || {
                let e = Error::new(ErrorCode::ChecksumMismatch, "the file has changed");
                Problem::from(e.with_path(path))
            };
            Ok(Checked {
                sum: sums.swap_remove(right.unwrap_or(0)),
                bytes,
                failures: right.is_none().then(mismatch).into_iter().collect(),
            })
        })
    }
}

impl Run<'_> {
    fn hash_files(&self, request: &HashRequest, path: &Path) -> Result<Hashed, Stop> {
        let ctx = self.step(1.0);
        let mut result = Hashed::default();
        let single = !std::fs::metadata(path).at_path(path)?.is_dir();
        let mut files = Vec::new();
        for found in WalkDir::new(path).follow_links(false).sort_by_file_name() {
            ctx.check_cancelled()?;
            match found {
                Ok(f) if request.list.is_some() && is_list(request, f.path()) => {}
                Ok(f) if single || f.file_type().is_file() => files.push(f.into_path()),
                Ok(_) => {}
                Err(e) => {
                    let file = e.path().map(Path::to_path_buf);
                    let e = Error::from(io::Error::from(e));
                    let e = if let Some(file) = file {
                        e.with_path(file)
                    } else {
                        e
                    };
                    result.failures.push(Problem::from(e));
                }
            }
        }
        let sizes = files.iter().filter_map(|f| Some(f.metadata().ok()?.len()));
        ctx.set_totals(Some(sizes.sum()), Some(files.len() as u64));
        for file in files {
            match hash_file(&file, &request.algorithms, &ctx) {
                Ok((mut sums, bytes)) => {
                    result.sums.append(&mut sums);
                    result.files += 1;
                    result.bytes += bytes;
                }
                Err(e) if e.is_fatal() || single => return Err(e.into()),
                Err(e) => result.failures.push(Problem::from(e)),
            }
        }
        Ok(result)
    }

    fn hash_entries(
        &self,
        request: &HashRequest,
        filter: &Filter,
        path: &Path,
    ) -> Result<Hashed, Stop> {
        let mut opened = self.open(&request.access, path, How::default(), &self.opening())?;
        let selection = filter.select(&opened.archive)?;
        let selection = self.unlock(&mut opened, &request.access, selection)?;
        let ctx = self.step(1.0);
        ctx.set_totals(opened.archive.unpacked_size(&selection), None);
        let mut result = Hashed::default();
        opened.archive.read_entries(
            &selection,
            &ctx,
            &mut |entry: &Entry, data: &mut dyn Read| {
                if entry.is_dir()
                    || matches!(entry.meta.kind, babydeer_core::EntryKind::Symlink { .. })
                {
                    return Ok(Flow::Continue);
                }
                match hash(&entry.path, data, &request.algorithms, &ctx) {
                    Ok((mut sums, bytes)) => {
                        result.sums.append(&mut sums);
                        result.files += 1;
                        result.bytes += bytes;
                    }
                    Err(e) if e.is_fatal() => return Err(e),
                    Err(e) => result
                        .failures
                        .push(Problem::from(e.with_entry(&entry.path))),
                }
                Ok(Flow::Continue)
            },
        )?;
        self.remember_password(&opened);
        Ok(result)
    }
}

fn is_list(request: &HashRequest, path: &Path) -> bool {
    let file = same_file::Handle::from_path(path).ok();
    file.is_some() && request.list.as_deref() == file.as_ref()
}

fn hash_file(path: &Path, algorithms: &[Algorithm], ctx: &Ctx) -> Result<(Vec<Sum>, u64)> {
    let mut file = File::open(path).at_path(path)?;
    hash(&paths::to_text(path), &mut file, algorithms, ctx).at_path(path)
}

/// All checksums of some data, read once.
fn hash(
    path: &str,
    data: &mut dyn Read,
    algorithms: &[Algorithm],
    ctx: &Ctx,
) -> Result<(Vec<Sum>, u64)> {
    ctx.start_entry(path);
    let mut hashers: Vec<_> = algorithms.iter().map(|&a| (a, a.hasher())).collect();
    let mut buffer = vec![0; 256 * 1024];
    let mut len = 0;
    loop {
        ctx.check_cancelled()?;
        match data.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                for (_, hasher) in &mut hashers {
                    hasher.update(&buffer[..n]);
                }
                len += n as u64;
                ctx.advance(n as u64);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                let e = Error::from(e);
                ctx.finish_entry(path, Err(&e));
                return Err(e);
            }
        }
    }
    ctx.finish_entry(path, Ok(()));
    let sums = hashers.into_iter().map(|(algorithm, hasher)| Sum {
        path: path.to_owned(),
        algorithm,
        value: hasher.finish(),
    });
    Ok((sums.collect(), len))
}

/// A line of a list of checksums.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SumLine {
    pub path: String,
    /// Lower case.
    pub value: String,
    /// Those the value may come from. Lists rarely say which one they use.
    pub algorithms: Vec<Algorithm>,
}

/// A file whose checksum was compared with the one it should have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// The checksum it really has.
    pub sum: Sum,
    pub bytes: u64,
    /// That the two are not the same, or nothing.
    pub failures: Vec<Problem>,
}

impl Work for Checked {
    fn files(&self) -> u64 {
        u64::from(self.failures.is_empty())
    }

    fn bytes(&self) -> u64 {
        self.bytes
    }

    fn failures(&self) -> &[Problem] {
        &self.failures
    }
}

/// Which algorithm a list uses according to its name, or `None` if it is not the
/// name of a list. `SHA256SUMS`, `photos.zip.md5` and `checksums.txt` are some.
fn algorithm_of_list(name: &str) -> Option<Option<Algorithm>> {
    let name = name.to_ascii_lowercase();
    let stem = name.strip_suffix(".txt").unwrap_or(&name);
    if matches!(stem, "checksum" | "checksums") {
        return Some(None);
    }
    let last = |separators: &[char]| stem.rsplit(separators).next().unwrap_or(stem);
    let named = |text: &str| match text {
        "sfv" => Some(Algorithm::Crc32),
        "b3" => Some(Algorithm::Blake3),
        _ => text.parse().ok(),
    };
    let sums = |text: &str| named(text.strip_suffix("sums").or(text.strip_suffix("sum"))?);
    // "photos.zip.md5", "SHA3-256SUMS" and "babydeer-1.0-sha256sums.txt"
    let found = named(last(&['.']))
        .or_else(|| sums(last(&['.', '_'])))
        .or_else(|| sums(last(&['.', '_', '-'])));
    found.map(Some)
}

/// Read a file with a list of checksums. Without an algorithm, its name has to be one
/// that such lists have. The names in the list are relative to its folder.
pub fn read_sums(list: &Path, algorithm: Option<Algorithm>) -> Result<Vec<SumLine>> {
    let name = file_name(list);
    let by_name = algorithm_of_list(&name);
    if algorithm.is_none() && by_name.is_none() {
        let e = Error::invalid_argument("this is not a list of checksums");
        return Err(e.with_path(list));
    }
    let algorithm = algorithm.or(by_name.flatten());
    let mut text = Vec::new();
    let file = File::open(list).at_path(list)?;
    file.take(MAX_LEN).read_to_end(&mut text).at_path(list)?;
    let text = String::from_utf8_lossy(&text);
    // Many projects publish a file with nothing but the checksum next to the other.
    let only = text.trim_start_matches('\u{feff}').trim();
    if let (Some(algorithm), Some((file, _))) = (algorithm, name.rsplit_once('.'))
        && only.len() == algorithm.digits()
        && only.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Ok(vec![SumLine {
            path: file.to_owned(),
            value: only.to_ascii_lowercase(),
            algorithms: vec![algorithm],
        }]);
    }
    parse_sums(&text, algorithm).map_err(|e| e.with_path(list))
}

/// One line of a list as `sha256sum` writes it, or with `tagged` as `sha256sum --tag`.
/// A line break in a name must not look like the beginning of another line, and a list
/// from Windows has to be of use on other systems.
pub fn sum_line(name: &str, algorithm: &str, value: &str, tagged: bool) -> String {
    let (sign, name) = if cfg!(windows) {
        ("", name.replace('\\', "/"))
    } else if name.contains(['\n', '\r']) {
        let name = name.replace('\\', "\\\\");
        ("\\", name.replace('\n', "\\n").replace('\r', "\\r"))
    } else {
        ("", name.to_owned())
    };
    if tagged {
        let algorithm = algorithm.to_ascii_uppercase();
        format!("{sign}{algorithm} ({name}) = {value}")
    } else {
        format!("{sign}{value}  {name}")
    }
}

fn unescape(name: &str) -> String {
    let mut plain = String::with_capacity(name.len());
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => plain.push('\n'),
                Some('r') => plain.push('\r'),
                Some(other) => plain.push(other),
                None => plain.push(c),
            },
            c => plain.push(c),
        }
    }
    plain
}

/// Read a list in one of the usual forms:
///
/// ```text
/// d41d8cd98f00b204e9800998ecf8427e  file            md5sum and its relatives
/// d41d8cd98f00b204e9800998ecf8427e *file            the same, "binary"
/// MD5 (file) = d41d8cd98f00b204e9800998ecf8427e     BSD, md5sum --tag
/// file 00000000                                     SFV, always CRC-32
/// ```
pub fn parse_sums(text: &str, algorithm: Option<Algorithm>) -> Result<Vec<SumLine>> {
    let mut lines = Vec::new();
    for (number, line) in (1..).zip(text.trim_start_matches('\u{feff}').lines()) {
        if line.trim().is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        let parsed = parse_line(line, algorithm).ok_or_else(|| {
            Error::invalid_argument(format!("line {number} is not a checksum and a file name"))
        })?;
        lines.push(parsed);
    }
    if lines.is_empty() {
        return Err(Error::invalid_argument(
            "there are no checksums in the file",
        ));
    }
    Ok(lines)
}

fn parse_line(line: &str, algorithm: Option<Algorithm>) -> Option<SumLine> {
    let is_sum = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
    let candidates = |value: &str, name: Option<Algorithm>| {
        let fits = |a: &Algorithm| {
            a.digits() == value.len() && name.or(algorithm).is_none_or(|wanted| wanted == *a)
        };
        let found: Vec<_> = Algorithm::ALL.into_iter().filter(fits).collect();
        (is_sum(value) && !found.is_empty()).then_some(found)
    };
    // Names with a line break are written with escapes.
    let (line, escaped) = match line.strip_prefix('\\') {
        Some(rest) => (rest, true),
        None => (line, false),
    };
    let name_of = |path: &str| {
        if escaped {
            unescape(path)
        } else {
            path.to_owned()
        }
    };
    if let Some((start, value)) = line.trim_end().rsplit_once(") = ")
        && let Some((name, path)) = start.split_once(" (")
        && let Ok(name) = name.parse()
    {
        return Some(SumLine {
            path: name_of(path),
            algorithms: candidates(value, Some(name))?,
            value: value.to_ascii_lowercase(),
        });
    }
    if let Some((value, path)) = line.split_once(' ')
        && let Some(algorithms) = candidates(value, None)
    {
        let path = path.strip_prefix([' ', '*']).unwrap_or(path);
        return (!path.is_empty()).then(|| SumLine {
            path: name_of(path),
            algorithms,
            value: value.to_ascii_lowercase(),
        });
    }
    let (path, value) = line.trim_end().rsplit_once(' ')?;
    (value.len() == 8 && is_sum(value) && !path.trim().is_empty()).then(|| SumLine {
        path: path.trim_end().to_owned(),
        value: value.to_ascii_lowercase(),
        algorithms: vec![Algorithm::Crc32],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values from coreutils, OpenSSL, b3sum and xxhsum for "abc".
    #[test]
    fn checksums_agree_with_other_programs() {
        let ctx = Ctx::default();
        let (sums, len) = hash("x", &mut &b"abc"[..], &Algorithm::ALL, &ctx).unwrap();
        assert_eq!(len, 3);
        let expected = [
            "352441c2",
            "900150983cd24fb0d6963f7d28e17f72",
            "a9993e364706816aba3e25717850c26c9cd0d89d",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532",
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85",
            "78af5f94892f3950",
        ];
        for (sum, expected) in sums.iter().zip(expected) {
            assert_eq!(sum.value, expected, "{}", sum.algorithm);
            assert_eq!(expected.len(), sum.algorithm.digits());
        }
    }

    #[test]
    fn lists_are_known_by_their_names() {
        use Algorithm::*;
        for (name, expected) in [
            ("SHA256SUMS", Some(Some(Sha256))),
            ("sha512sum.txt", Some(Some(Sha512))),
            ("photos.zip.md5", Some(Some(Md5))),
            ("a.tar.gz.SHA256", Some(Some(Sha256))),
            ("babydeer_0.1.0_SHA256SUMS", Some(Some(Sha256))),
            ("release.sha3-256", Some(Some(Sha3_256))),
            ("a.b3", Some(Some(Blake3))),
            ("movie.sfv", Some(Some(Crc32))),
            ("checksums.txt", Some(None)),
            ("readme.txt", None),
            ("babydeer-1.0-sha256sums.txt", Some(Some(Sha256))),
            ("summary.txt", None),
            ("report_md5.txt", None),
            ("holiday.jpg", None),
        ] {
            assert_eq!(algorithm_of_list(name), expected, "{name}");
        }
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("a.zip.md5");
        std::fs::write(&list, "900150983CD24FB0D6963F7D28E17F72\n").unwrap();
        let lines = read_sums(&list, None).unwrap();
        assert_eq!((lines[0].path.as_str(), lines.len()), ("a.zip", 1));
        std::fs::write(&list, "nothing").unwrap();
        assert_eq!(read_sums(&list, None).unwrap_err().path(), Some(&*list));
    }

    #[test]
    fn lists_of_all_kinds_are_understood() {
        let text = "\u{feff}# made by hand\n\
            900150983cd24fb0d6963f7d28e17f72  my file.txt\r\n\
            900150983CD24FB0D6963F7D28E17F72 *dir/b.bin\n\
            \n\
            SHA256 (a (1).txt) = ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n\
            \\900150983cd24fb0d6963f7d28e17f72  back\\\\slash\n\
            ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  c\n\
            movie file.avi 352441C2\n";
        let lines = parse_sums(text, None).unwrap();
        let read: Vec<_> = lines
            .iter()
            .map(|l| (l.path.as_str(), l.algorithms.as_slice()))
            .collect();
        use Algorithm::*;
        assert_eq!(
            read,
            [
                ("my file.txt", &[Md5][..]),
                ("dir/b.bin", &[Md5]),
                ("a (1).txt", &[Sha256]),
                ("back\\slash", &[Md5]),
                ("c", &[Sha256, Sha3_256, Blake3]),
                ("movie file.avi", &[Crc32]),
            ]
        );
        assert_eq!(lines[5].value, "352441c2");
        let sha3 = parse_sums(text.lines().nth(6).unwrap(), Some(Sha3_256)).unwrap();
        assert_eq!(sha3[0].algorithms, [Sha3_256]);
        for bad in [
            "",
            "hello world",
            "900150983cd24fb0d6963f7d28e17f72",
            "abc  file",
        ] {
            assert!(parse_sums(bad, None).is_err(), "{bad:?}");
        }
        assert!(parse_sums("352441c2  x", Some(Sha256)).is_err());
    }
}
