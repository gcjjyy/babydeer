//! Making a new archive from the entries of another one: converting, splitting,
//! joining, repairing.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
};

use super::{
    CreateReport, capabilities, copy::Transfer, lost, mark_origin, settle_comment, warn_incomplete,
    warn_no_links,
};
use crate::{
    ctx::Ctx,
    engine::{Archive, Engine},
    entry::{Entry, EntryKind},
    error::{Error, Result, ResultExt},
    folders::Folders,
    format::FormatInfo,
    output::{check_program_size, check_room},
    reader::Selection,
    sanitize::{Platform, SafePath, folded, sanitize},
    writer::CreateOptions,
};

/// What [`Engine::repack`] should do.
#[derive(Debug, Clone, Default)]
pub struct RepackRequest {
    /// The archive to write. Its extension decides about the format unless
    /// `format` is given.
    pub output: PathBuf,
    /// Format id, e.g. `"7z"`.
    pub format: Option<String>,
    /// The entries to take over.
    pub selection: Selection,
    /// The comment of the source is kept unless there is a new one; an empty
    /// one removes it.
    pub options: CreateOptions,
    /// Take over compressed data as it is if the format stays the same. Method
    /// and level then only apply to what cannot be taken over. Encrypted data
    /// also keeps its password, unless there is a new one in the options.
    pub raw: bool,
    /// Without this it is an error if an encrypted archive would become a
    /// readable one.
    pub remove_encryption: bool,
    /// Replace an existing file.
    pub overwrite: bool,
}

impl Engine {
    /// Write a new archive with entries of another one.
    ///
    /// Fails if one of them cannot be read. [`Archive::salvage`] finds out which
    /// ones can. What the new format cannot store causes a warning.
    pub fn repack(
        &self,
        source: &mut Archive,
        request: &RepackRequest,
        ctx: &Ctx,
    ) -> Result<CreateReport> {
        let RepackRequest {
            output, overwrite, ..
        } = request;
        let format_id = request.format.as_deref();
        let (_, format) = self.writable_format(output, format_id)?;
        let mut options = request.options.clone();

        source.passwords.begin_operation();
        source.list(ctx)?;
        let info = source.info();
        if info.damaged {
            warn_incomplete(ctx);
        }
        let caps = capabilities(format);
        let mut names = portable_names(source, &request.selection, format, ctx);
        if !caps.multiple_entries {
            names.retain(|&index, _| !source.entries()[index].is_dir());
        }
        let transfer = Transfer::new(source, names, caps.hardlinks);
        let only_a_file = transfer.len() == 1 && transfer.sources(source).all(Entry::is_file);
        if !caps.multiple_entries && !only_a_file {
            return Err(Error::unsupported_operation(format!(
                "{} can only hold a single file",
                format.name
            )));
        }
        settle_comment(&mut options, info.comment, format, ctx);
        let raw = settle_password(source, request, &transfer, format, &mut options, ctx)?;

        let bytes = transfer.bytes(source);
        // Without compression the size is known.
        let stored = bytes.filter(|_| options.level == 0).unwrap_or(0);
        let packed = transfer.packed(source, &raw);
        check_room(output, stored.max(packed), options.volume_size)?;
        check_program_size(&options, stored.max(packed))?;
        ctx.set_totals(bytes, Some(transfer.len() as u64));
        let mut own_files = info.volumes;
        own_files.extend(source.path().map(Into::into));
        let mut writer =
            self.create_protecting(output, format_id, &options, *overwrite, &own_files, ctx)?;
        transfer.run(source, &raw, &mut *writer, &mut |_, _| Ok(()), ctx)?;
        let mut summary = writer.finish(ctx).at_path(output)?;
        if let Some(failure) = summary.failures.pop() {
            return Err(lost(failure).with_path(output));
        }
        if let Some(mark) = source.origin() {
            for file in &summary.files {
                mark_origin(mark, file, ctx);
            }
        }
        ctx.emit();
        let folders = transfer.sources(source).filter(|e| e.is_dir()).count();
        Ok(CreateReport {
            summary,
            folders: folders as u64,
            packed_files: (transfer.len() - folders) as u64,
            unreadable: Vec::new(),
        })
    }
}

/// Decide how the new archive is encrypted. Returns the entries that may be
/// taken over in compressed form.
fn settle_password(
    source: &mut Archive,
    request: &RepackRequest,
    transfer: &Transfer,
    format: &FormatInfo,
    options: &mut CreateOptions,
    ctx: &Ctx,
) -> Result<Selection> {
    let raw = request.raw && source.format().id == format.id;
    let info = source.info();
    if !info.names_encrypted && !transfer.sources(source).any(|e| e.encrypted) {
        // With a password, nothing must stay readable.
        let raw = raw && options.password.is_none();
        return Ok(transfer.raw(source, |_| raw));
    }
    if request.remove_encryption {
        if options.password.is_some() {
            return Err(Error::invalid_argument(
                "the encryption cannot be removed and get a password at the same time",
            ));
        }
        return Ok(transfer.raw(source, |e| raw && !e.encrypted));
    }
    let raw = match &options.password {
        Some(new) => {
            let is_old = raw && source.find_password(ctx)?.as_ref() == Some(new);
            transfer.raw(source, |e| is_old && (e.encrypted || e.is_dir()))
        }
        None if raw => {
            let raw = transfer.raw(source, |_| true);
            if info.names_encrypted || transfer.decrypts(source, &raw, ctx)? {
                options.password = Some(source.own_password(None, ctx)?);
            }
            raw
        }
        None => {
            return Err(Error::invalid_argument(
                "the archive is encrypted; the new one needs a password as well, \
                 unless its encryption is to be removed",
            ));
        }
    };
    if info.names_encrypted {
        if capabilities(format).encrypt_names {
            options.encrypt_names = true;
        } else {
            let message = format!("{} archives do not hide file names", format.name);
            ctx.warn("names_not_encrypted", message, None);
        }
    }
    Ok(raw)
}

/// The selected entries with names that are safe on every system. Whatever could
/// do harm there is left out, so that converting an archive never spreads it.
fn portable_names(
    source: &Archive,
    selection: &Selection,
    format: &FormatInfo,
    ctx: &Ctx,
) -> BTreeMap<usize, String> {
    let data = source.link_targets();
    let mut names = BTreeMap::new();
    let selected = |e: &&Entry| selection.contains(e.index);
    for entry in source.entries().iter().filter(selected) {
        let warn = |code, message: &str| ctx.warn(code, message, Some(&entry.path));
        let is_link = matches!(entry.meta.kind, EntryKind::Symlink { .. });
        if is_link && !capabilities(format).symlinks {
            warn_no_links(format, &entry.path, ctx);
            continue;
        }
        if entry.meta.kind.data_source().is_some() && !data.contains_key(&entry.index) {
            warn("skipped_link", "the link leads to no file in the archive");
            continue;
        }
        match portable_name(&entry.path) {
            // "./" stands for the folder that everything is extracted to.
            Ok(path) if path.is_root() && entry.is_dir() => {}
            Ok(path) if path.is_root() => warn("skipped_unsafe_path", "the entry has no name"),
            Ok(path) => {
                let name = path.components().join("/");
                if path.changed() {
                    let message = format!("stored as {name:?}");
                    warn("renamed_unsafe_name", &message);
                }
                names.insert(entry.index, name);
            }
            Err(e) => warn("skipped_unsafe_path", e.message()),
        }
    }
    drop_links_in_the_way(source, &mut names, ctx);
    names
}

/// Clean a name so that it stays inside the destination folder on every system.
fn portable_name(name: &str) -> Result<SafePath> {
    let path = sanitize(name, Platform::Unix)?;
    // Also refuses what only Windows takes for a way out of the folder.
    let on_windows = sanitize(name, Platform::Windows)?;
    // Other names that Windows does not like do no harm and mean something
    // elsewhere, such as a time with colons.
    let is_absolute_there = path.components().first().is_some_and(|first| {
        first.starts_with('\\')
            || matches!(first.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
    });
    Ok(if is_absolute_there { on_windows } else { path })
}

/// Leave out symbolic links that a careless program would follow when it extracts
/// other entries: those with something below them, and those followed by a file of
/// the same name. All other links are content like any other, wherever they lead.
fn drop_links_in_the_way(source: &Archive, names: &mut BTreeMap<usize, String>, ctx: &Ctx) {
    let is_link = |index: &usize| {
        let kind = &source.entries()[*index].meta.kind;
        matches!(kind, EntryKind::Symlink { .. })
    };
    // Some systems do not distinguish names as strictly as others.
    let mut links: HashMap<String, usize> = HashMap::new();
    for (index, name) in names.iter().filter(|(index, _)| is_link(index)) {
        links.entry(folded(name)).or_insert(*index);
    }
    if links.is_empty() {
        return;
    }
    let below = Folders::new(links.keys().map(|link| (link, link)));
    let mut in_the_way: HashSet<&str> = HashSet::new();
    for (index, name) in &*names {
        let name = folded(name);
        in_the_way.extend(below.around(&name).map(|(link, _)| link.as_str()));
        if !is_link(index)
            && let Some((link, first)) = links.get_key_value(&name)
            && first < index
        {
            in_the_way.insert(link);
        }
    }
    names.retain(|index, name| {
        let keep = !is_link(index) || !in_the_way.contains(&*folded(name));
        if !keep {
            let message = "other entries would end up where this link leads to";
            ctx.warn("skipped_link", message, Some(name));
        }
        keep
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_on_every_system() {
        for (name, expected) in [
            ("a/b.txt", Some("a/b.txt")),
            ("/etc/passwd", Some("etc/passwd")),
            ("C:/Windows/x.dll", Some("Windows/x.dll")),
            (r"C:\Windows\x.dll", Some("Windows/x.dll")),
            ("/C:/x", Some("C_/x")),
            ("C:x", Some("C_x")),
            (r"\\server\share\x", Some("server/share/x")),
            // Harmless, and other systems store it as it is.
            ("log 10:30:00.txt", Some("log 10:30:00.txt")),
            (r"a\b", Some(r"a\b")),
            ("con", Some("con")),
            ("../x", None),
            (r"..\..\evil.exe", None),
            (r"a\..\..\evil.exe", None),
            (r"a/..\b", None),
        ] {
            let path = portable_name(name);
            let path = path.ok().map(|p| p.components().join("/"));
            assert_eq!(path.as_deref(), expected, "{name}");
        }
        assert!(portable_name("./").unwrap().is_root());
    }
}
