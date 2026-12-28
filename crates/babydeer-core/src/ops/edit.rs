//! Changing an existing archive.

use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use tempfile::TempPath;

use super::{
    CreateReport, Inputs, capabilities, collecting_for, copy::Transfer, mark_origin, plan::Plan,
    settle_comment, warn_incomplete,
};
use crate::{
    collect::{CollectOptions, Collected, Item, collect_beside},
    ctx::Ctx,
    engine::{Archive, Engine},
    entry::{EntryKind, Metadata},
    error::{Error, ErrorCode, Result, ResultExt},
    fsutil,
    output::{check_room, folder_of},
    sanitize::folded,
    source::is_same_file,
    stamp::Stamp,
    time::Timestamp,
    writer::{ArchiveWriter, CreateOptions, EntryData, NewEntry},
};

/// Changes to an existing archive, applied all at once by [`Engine::edit`].
#[derive(Debug, Clone, Default)]
pub struct EditRequest {
    /// Entries to remove. Removing a folder removes its content.
    pub delete: BTreeSet<usize>,
    /// New full paths. Renaming a folder moves its content.
    pub rename: BTreeMap<usize, String>,
    /// Files and folders to add. A file replaces the one with the same path, a
    /// folder is merged with it.
    pub add: Vec<PathBuf>,
    pub collect: CollectOptions,
    /// The same for files that have been collected already, see
    /// [`Archive::collect_additions`].
    pub items: Vec<Item>,
    /// Folders to create, unless they exist.
    pub new_folders: Vec<String>,
    /// How to pack new files. An encrypted archive stays encrypted with its
    /// password whether it is repeated here or not. The comment is kept unless
    /// there is a new one; an empty one removes it.
    pub options: CreateOptions,
    /// Write the result to this file and leave the original alone.
    pub output: Option<PathBuf>,
    /// Replace an existing `output`.
    pub overwrite: bool,
    /// Keep the original somewhere instead of replacing it.
    pub set_aside: Option<SetAside>,
}

/// Moves the original of an archive away, to the trash for example, right before its new
/// version takes its place. If it fails, everything stays as it was.
#[derive(Clone)]
pub struct SetAside(pub Arc<Move>);

type Move = dyn Fn(&Path) -> Result<()> + Send + Sync;

impl fmt::Debug for SetAside {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SetAside")
    }
}

impl Archive {
    /// Collect files that are to be added to this archive.
    ///
    /// If several of them have the same name, all but one get another name,
    /// which is not in use in the archive either.
    pub fn collect_additions(
        &self,
        inputs: &[PathBuf],
        options: &CollectOptions,
        ctx: &Ctx,
    ) -> Result<Collected> {
        if inputs.is_empty() {
            return Ok(Collected::default());
        }
        let own_file: Vec<PathBuf> = self.path().map(Path::to_path_buf).into_iter().collect();
        let names: OnceCell<Vec<String>> = OnceCell::new();
        let is_taken = |name: &str| {
            let names = names.get_or_init(|| {
                let names = self.entries().iter().map(|e| folded(&e.path));
                let mut names: Vec<String> = names.collect();
                names.sort_unstable();
                names
            });
            let name = folded(name);
            // Not every folder has an entry of its own.
            let folder = format!("{name}/");
            let inside = names.partition_point(|n| *n < folder);
            names.binary_search(&name).is_ok()
                || names.get(inside).is_some_and(|n| n.starts_with(&folder))
        };
        let options = collecting_for(self.format(), options);
        collect_beside(inputs, &options, &own_file, &is_taken, ctx)
    }
}

impl Engine {
    /// Rewrite an archive with the given changes. The original is replaced only
    /// after the new version is complete, and only if nothing has been lost.
    ///
    /// Consumes the archive, since its entries are not up to date afterwards and
    /// Windows does not replace files that are open.
    pub fn edit(
        &self,
        mut archive: Archive,
        request: &EditRequest,
        ctx: &Ctx,
    ) -> Result<CreateReport> {
        archive.list(ctx)?;
        let destination = Destination::new(&archive, request)?;
        check_editable(&archive, &destination).at_path(&destination.path)?;
        destination.check_writable()?;
        let format = archive.format();
        let info = archive.info();
        if info.damaged {
            warn_incomplete(ctx);
        }

        let mut collected = archive.collect_additions(&request.add, &request.collect, ctx)?;
        collected.items.extend(request.items.iter().cloned());
        let mut inputs = Inputs::new(collected, format, ctx);
        let plan = Plan::new(&archive, request, &inputs.items)?;
        inputs.replace(plan.replaced);

        let mut options = request.options.clone();
        if options.volume_size.is_some() {
            return Err(Error::unsupported_operation(
                "an archive cannot be modified and split at the same time",
            ));
        }
        settle_comment(&mut options, info.comment, format, ctx);
        let transfer = Transfer::new(&archive, plan.kept, capabilities(format).hardlinks);
        let raw = transfer.raw(&archive, |_| true);
        if info.encrypted || info.names_encrypted {
            let has_new_data = inputs.items.iter().any(|item| !item.meta.kind.is_dir());
            if options.password.is_some()
                || info.names_encrypted
                || has_new_data
                || transfer.decrypts(&mut archive, &raw, ctx)?
            {
                let password = archive.own_password(options.password.as_ref(), ctx);
                options.password = Some(password.at_path(&destination.path)?);
            }
            options.encrypt_names |= info.names_encrypted;
        }

        check_room(&destination.real, transfer.packed(&archive, &raw), None)?;
        let old_bytes = transfer.bytes(&archive);
        ctx.set_totals(
            old_bytes.map(|bytes| bytes.saturating_add(inputs.bytes)),
            Some((transfer.len() + inputs.items.len() + plan.new_folders.len()) as u64),
        );
        let folder = folder_of(&destination.real);
        let (_, draft) = fsutil::create_temp(folder).at_path(folder)?;
        // An output with this name has the same permissions while it is being written.
        if let Ok(old) = fs::metadata(&destination.real) {
            let _ = fsutil::keep_private(&old, &draft);
        }
        let ctx = &inputs.watch(ctx);
        let mut writer = self.create(&draft, Some(format.id), &options, true, ctx)?;
        let mut before = |index: usize, writer: &mut dyn ArchiveWriter| {
            inputs.add_until(Some(index), writer, ctx)
        };
        transfer.run(&mut archive, &raw, &mut *writer, &mut before, ctx)?;
        before(usize::MAX, &mut *writer)?;
        for folder in &plan.new_folders {
            writer.add(new_folder(folder), ctx).at_entry(folder)?;
        }
        inputs.add_to(&mut *writer, ctx)?;
        let summary = writer.finish(ctx).at_path(&destination.path)?;
        // This fails if anything is missing that must not get lost.
        let mut report = inputs.report(summary)?;
        ctx.check_cancelled()?;
        destination.place(draft, archive, request.set_aside.as_ref(), ctx)?;
        report.summary.files = vec![destination.path];
        report.folders += plan.new_folders.len() as u64;
        ctx.emit();
        Ok(report)
    }
}

/// Where the new version of an archive goes.
struct Destination {
    /// As the user knows it.
    path: PathBuf,
    /// With links resolved, so that a link to an archive stays one.
    real: PathBuf,
    /// The original gets replaced.
    in_place: bool,
    overwrite: bool,
}

impl Destination {
    fn new(archive: &Archive, request: &EditRequest) -> Result<Self> {
        let Some(original) = archive.path() else {
            return Err(Error::unsupported_operation(
                "only archives in files of their own can be modified",
            ));
        };
        let path = request.output.as_deref().unwrap_or(original);
        let overwrite = request.overwrite || request.output.is_none();
        if !overwrite && fs::symlink_metadata(path).is_ok() {
            return Err(
                Error::new(ErrorCode::AlreadyExists, "the file already exists").with_path(path),
            );
        }
        Ok(Destination {
            path: path.to_path_buf(),
            real: fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
            in_place: is_same_file(path, original),
            overwrite,
        })
    }

    /// Replacing a file can succeed even if the file itself is read-only.
    fn check_writable(&self) -> Result<()> {
        if self.in_place
            && fs::metadata(&self.real)
                .at_path(&self.path)?
                .permissions()
                .readonly()
        {
            return Err(Error::new(
                ErrorCode::PermissionDenied,
                "the archive is read-only; save the changes to a new file",
            )
            .with_path(&self.path));
        }
        Ok(())
    }

    /// Give the finished archive its name.
    fn place(
        &self,
        mut draft: TempPath,
        archive: Archive,
        set_aside: Option<&SetAside>,
        ctx: &Ctx,
    ) -> Result<()> {
        let current = archive.path().and_then(Stamp::of);
        if self.in_place && current != archive.stamp {
            return Err(Error::new(
                ErrorCode::AlreadyExists,
                "the archive was changed by another program in the meantime",
            )
            .with_path(&self.path));
        }
        self.check_writable()?;
        if let Some(mark) = archive.origin() {
            mark_origin(mark, &draft, ctx);
        }
        // Closes the original.
        drop(archive);
        // Not every file system has owners and permissions.
        if let Ok(old) = fs::symlink_metadata(&self.real)
            && old.is_file()
        {
            let _ = fsutil::inherit_access(&self.real, &old, &draft);
        }
        let set_aside = set_aside.filter(|_| self.in_place);
        if let Some(SetAside(set_aside)) = set_aside {
            set_aside(&self.real)?;
        }
        let result = if self.overwrite && set_aside.is_none() {
            fsutil::replace_archive(&draft, &self.real)
        } else {
            fsutil::rename_new(&draft, &self.real)
        };
        if let Err(e) = result {
            let e = Error::from(e).with_path(&self.path);
            if set_aside.is_none() {
                return Err(e);
            }
            // The old version has gone already, so nobody should have to look for both.
            draft.disable_cleanup(true);
            let message = format!(
                "{}; the previous version has been moved away, and the new one has been left in {}",
                e.message(),
                draft.display()
            );
            return Err(Error::new(e.code(), message).with_path(&self.path));
        }
        fsutil::sync_folder(folder_of(&self.real));
        Ok(())
    }
}

/// Whether nothing would be lost by writing the archive anew.
fn check_editable(archive: &Archive, destination: &Destination) -> Result<()> {
    let format = archive.format();
    let info = archive.info();
    let is_whole_file = archive
        .stamp
        .as_ref()
        .is_some_and(|s| s.len == archive.packed_size());
    let refuse = |why: String| Err(Error::unsupported_operation(why));
    if !capabilities(format).edit {
        return refuse(format!("{} archives cannot be modified", format.name));
    }
    if info.volumes.len() > 1 {
        return refuse("split archives cannot be modified; join the parts first".into());
    }
    if info.sfx_offset > 0 {
        return refuse("self-extracting archives cannot be modified".into());
    }
    if !is_whole_file {
        return refuse("an archive inside another file cannot be modified".into());
    }
    if info.damaged && destination.in_place {
        return refuse("the archive is damaged; repair it into a new file first".into());
    }
    if info.trailing_data && destination.in_place {
        return refuse(
            "there is other data behind the end of the archive, which would be lost; \
             convert the archive into a new file first"
                .into(),
        );
    }
    Ok(())
}

fn new_folder(path: &str) -> NewEntry<'static> {
    NewEntry {
        path: path.to_owned(),
        meta: Metadata {
            kind: EntryKind::Directory,
            modified: Some(Timestamp::now()),
            unix_mode: Some(0o755),
            ..Metadata::default()
        },
        data: EntryData::Empty,
    }
}
