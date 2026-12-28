use std::{collections::BTreeMap, io, path::PathBuf};

use babydeer_app::{Filter, text};
use babydeer_core::{Entry, EntryKind};
use clap::{Args, ValueEnum};
use schemars::JsonSchema;
use serde::Serialize;

use super::{Command, archive::look_into};
use crate::{
    env::Env,
    options::OpenOptions,
    outcome::Outcome,
    text::{Align, Table, visible},
    ui::{Style, Ui},
};

#[derive(Debug, Clone, Args)]
pub struct List {
    /// The archive, or - for standard input
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
    /// Paths, folders or patterns to list; everything if not given
    #[arg(value_name = "ENTRY")]
    pub entries: Vec<String>,
    /// Leave out what matches this pattern. Can be repeated
    #[arg(short = 'x', long, value_name = "PATTERN")]
    pub exclude: Vec<String>,
    /// Show folders as a tree
    #[arg(long)]
    pub tree: bool,
    /// Only this many levels; deeper folders are summed up
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub depth: Option<u32>,
    /// Print only paths, one per line
    #[arg(long, conflicts_with = "tree")]
    pub names: bool,
    /// With --names, end each path with a NUL character instead of a new line
    #[arg(short = '0', long, requires = "names")]
    pub null: bool,
    /// Order of the entries; archive means as they are stored
    #[arg(long, value_name = "BY", default_value = "archive")]
    pub sort: Sort,
    /// Reverse the order
    #[arg(long)]
    pub reverse: bool,
    /// Print at most this many entries
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,
    /// Leave out this many entries at the beginning
    #[arg(long, value_name = "N", default_value_t = 0)]
    pub offset: usize,
    #[command(flatten)]
    pub open: OpenOptions,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum Sort {
    #[default]
    Archive,
    Name,
    Size,
    Packed,
    Date,
    Type,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Listing {
    pub archive: String,
    pub format: String,
    /// Entries that match, of which `entries` may be only a part.
    pub total: u64,
    /// Files and links among all entries that match.
    pub files: u64,
    pub folders: u64,
    /// Absent if the archive does not say it for every file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packed_size: Option<u64>,
    /// Number of entries left out at the beginning.
    pub offset: u64,
    /// For --offset, to see what follows. Absent at the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
    pub entries: Vec<ListedEntry>,
}

#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct ListedEntry {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: EntryType,
    /// Bytes. For folders only with --depth.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packed_size: Option<u64>,
    /// Number of files in a folder that is summed up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<u64>,
    /// RFC 3339, UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Present if it is encrypted.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub encrypted: bool,
    /// Hexadecimal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crc32: Option<String>,
    /// Unix permissions, octal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum EntryType {
    Folder,
    #[default]
    File,
    Symlink,
    Hardlink,
    /// Device, pipe or socket.
    Special,
}

impl From<&Entry> for ListedEntry {
    fn from(entry: &Entry) -> Self {
        let (kind, target) = match &entry.meta.kind {
            EntryKind::File => (EntryType::File, None),
            EntryKind::Directory => (EntryType::Folder, None),
            EntryKind::Symlink { target } => (EntryType::Symlink, Some(target.clone())),
            EntryKind::Hardlink { target } => (EntryType::Hardlink, Some(target.clone())),
            // For everybody but the archive this is an ordinary file.
            EntryKind::Copy { .. } => (EntryType::File, None),
            _ => (EntryType::Special, None),
        };
        ListedEntry {
            path: entry.path.clone(),
            kind,
            size: entry.size.filter(|_| kind != EntryType::Folder),
            packed_size: entry.packed_size.filter(|_| kind != EntryType::Folder),
            files: None,
            modified: entry.meta.modified.map(|t| t.to_string()),
            method: entry.method.clone(),
            encrypted: entry.encrypted,
            crc32: entry.crc32.map(|crc| format!("{crc:08x}")),
            mode: entry
                .meta
                .unix_mode
                .map(|mode| format!("{:04o}", mode & 0o7777)),
            target,
            comment: entry.meta.comment.clone(),
        }
    }
}

/// Sum up what is deeper than this many levels.
fn fold(entries: Vec<ListedEntry>, depth: u32) -> Vec<ListedEntry> {
    let mut folded: Vec<ListedEntry> = Vec::new();
    let mut folders: BTreeMap<String, usize> = BTreeMap::new();
    for entry in entries {
        let end = entry
            .path
            .match_indices('/')
            .nth(depth as usize - 1)
            .map(|(i, _)| i);
        let Some(end) = end else {
            if entry.kind == EntryType::Folder {
                let at = *folders.entry(entry.path.clone()).or_insert(folded.len());
                if let Some(known) = folded.get_mut(at) {
                    known.modified = entry.modified;
                    continue;
                }
            }
            folded.push(entry);
            continue;
        };
        let folder = &entry.path[..end];
        let at = *folders.entry(folder.to_owned()).or_insert_with(|| {
            folded.push(ListedEntry {
                path: folder.to_owned(),
                kind: EntryType::Folder,
                ..ListedEntry::default()
            });
            folded.len() - 1
        });
        let sum = &mut folded[at];
        if entry.kind != EntryType::Folder {
            *sum.files.get_or_insert(0) += 1;
            let size = entry.size.filter(|_| entry.kind == EntryType::File);
            *sum.size.get_or_insert(0) += size.unwrap_or(0);
            sum.encrypted |= entry.encrypted;
        }
    }
    folded
}

fn sort(entries: &mut [ListedEntry], by: Sort) {
    let name = |e: &ListedEntry| e.path.to_lowercase();
    let extension = |e: &ListedEntry| {
        let file = e.path.rsplit('/').next().unwrap_or_default();
        file.rsplit_once('.').map(|(_, ext)| ext.to_lowercase())
    };
    match by {
        Sort::Archive => {}
        Sort::Name => entries.sort_by_cached_key(name),
        // The largest and the latest are what people look for.
        Sort::Size => entries.sort_by_key(|e| std::cmp::Reverse(e.size)),
        Sort::Packed => entries.sort_by_key(|e| std::cmp::Reverse(e.packed_size)),
        Sort::Date => entries.sort_by(|a, b| b.modified.cmp(&a.modified)),
        Sort::Type => entries.sort_by_cached_key(|e| (e.kind, extension(e), name(e))),
    }
}

impl Command for List {
    type Output = Listing;

    fn run(&self, env: &Env) -> Outcome<Listing> {
        look_into(env, &self.archive, &self.open, |opened, name| {
            let archive = &opened.archive;
            let filter = Filter {
                entries: self.entries.clone(),
                exclude: self.exclude.clone(),
                ..Filter::default()
            };
            let selection = filter.select(archive)?;
            let chosen = archive
                .entries()
                .iter()
                .filter(|e| selection.contains(e.index));
            let mut entries: Vec<ListedEntry> = chosen.map(ListedEntry::from).collect();
            let is_folder = |e: &&ListedEntry| e.kind == EntryType::Folder;
            let folders = entries.iter().filter(is_folder).count() as u64;
            let files = entries.len() as u64 - folders;
            let known = |e: &&ListedEntry| e.kind == EntryType::File;
            let size = entries.iter().filter(known).map(|e| e.size).sum();
            // Links and empty files take no space.
            let nothing = |e: &ListedEntry| (e.size.unwrap_or(0) == 0).then_some(0);
            let packed = entries.iter().map(|e| e.packed_size.or_else(|| nothing(e)));
            let packed_size = packed.sum::<Option<u64>>();
            if let Some(depth) = self.depth {
                entries = fold(entries, depth);
            }
            sort(&mut entries, self.sort);
            if self.reverse {
                entries.reverse();
            }
            let total = entries.len() as u64;
            let limit = self.limit.unwrap_or(usize::MAX);
            let end = self.offset.saturating_add(limit) as u64;
            Ok(Listing {
                archive: name,
                format: archive.format().id.to_owned(),
                total,
                files,
                folders,
                size,
                packed_size,
                offset: self.offset as u64,
                next_offset: Some(end).filter(|end| *end < total),
                entries: entries.into_iter().skip(self.offset).take(limit).collect(),
            })
        })
    }

    fn print(&self, data: &Listing, ui: &Ui) -> io::Result<()> {
        if self.names {
            return self.print_names(data, ui);
        }
        if self.tree {
            ui.lines(tree(&data.entries, ui))?;
        } else {
            ui.lines(table(data, ui))?;
        }
        let texts = &ui.texts;
        let mut sums = vec![ui.files(data.files)];
        if data.folders > 0 {
            sums.push(ui.folders(data.folders));
        }
        sums.extend(data.size.map(|size| ui.sizes(size, data.packed_size)));
        ui.line(&ui.out.paint(Style::Dim, &sums.join(", ")))?;
        if let Some(next) = data.next_offset {
            ui.note(&text!(
                texts,
                "cli.listedPart",
                shown = data.entries.len(),
                total = data.total,
                next = next
            ));
        }
        Ok(())
    }
}

impl List {
    /// For scripts: exactly the names, unless they are shown at a terminal.
    fn print_names(&self, data: &Listing, ui: &Ui) -> io::Result<()> {
        use io::Write;
        ui.status.clear();
        let mut out = io::BufWriter::new(io::stdout().lock());
        let mut escaped = false;
        for entry in &data.entries {
            let slash = if entry.kind == EntryType::Folder {
                "/"
            } else {
                ""
            };
            // One name in two lines would be taken for two names.
            let breaks = !self.null && entry.path.contains(['\n', '\r']);
            escaped |= breaks;
            if ui.out.terminal || breaks {
                write!(out, "{}{slash}", visible(&entry.path))?;
            } else {
                write!(out, "{}{slash}", entry.path)?;
            }
            out.write_all(if self.null { b"\0" } else { b"\n" })?;
        }
        out.flush()?;
        if escaped && !ui.out.terminal && !ui.quiet {
            ui.note(&text!(ui.texts, "cli.namesEscaped"));
        }
        Ok(())
    }
}

fn shown_name(entry: &ListedEntry, name: &str, ui: &Ui) -> String {
    let mut shown = visible(name).into_owned();
    if entry.kind == EntryType::Folder {
        shown = ui.out.paint(Style::Bold, &format!("{shown}/"));
    }
    if let Some(files) = entry.files {
        shown = format!("{shown}  ({})", ui.files(files));
    }
    match &entry.target {
        Some(target) => format!("{shown} -> {}", visible(target)),
        None => shown,
    }
}

fn table(data: &Listing, ui: &Ui) -> Vec<String> {
    let texts = &ui.texts;
    // What is less important makes room for the names.
    let columns = ui.columns().unwrap_or(usize::MAX);
    let packed = columns >= 72 && data.entries.iter().any(|e| e.packed_size.is_some());
    let dates = columns >= 48;
    let locks = data.entries.iter().any(|e| e.encrypted);
    let shown = [
        (true, Align::Right),
        (packed, Align::Right),
        (dates, Align::Left),
        (locks, Align::Left),
        (true, Align::Left),
    ];
    let align = shown.iter().filter(|(wanted, _)| *wanted).map(|(_, a)| *a);
    let mut table = Table::new(align.collect::<Vec<_>>());
    let mut row = |cells: [String; 5]| {
        let cells = cells.into_iter().zip(&shown);
        table.row(
            cells
                .filter(|(_, (wanted, _))| *wanted)
                .map(|(cell, _)| cell),
        );
    };
    let title = |key: &str| ui.out.paint(Style::Dim, &texts.text(key, &[]));
    row([
        title("cli.columnSize"),
        title("cli.columnPacked"),
        title("cli.columnModified"),
        String::new(),
        title("cli.columnName"),
    ]);
    for entry in &data.entries {
        let time = entry.modified.as_ref().and_then(|t| t.parse().ok());
        row([
            entry.size.map(|s| texts.size(s)).unwrap_or_default(),
            entry.packed_size.map(|s| texts.size(s)).unwrap_or_default(),
            time.map(|t| texts.date_time(t)).unwrap_or_default(),
            if entry.encrypted { "*" } else { "" }.to_owned(),
            shown_name(entry, &entry.path, ui),
        ]);
    }
    table.lines().collect()
}

/// Folders with their content below them, like the program `tree`.
fn tree(entries: &[ListedEntry], ui: &Ui) -> Vec<String> {
    #[derive(Default)]
    struct Node<'a> {
        entry: Option<&'a ListedEntry>,
        children: Vec<(&'a str, usize)>,
        by_name: BTreeMap<&'a str, usize>,
    }
    let mut nodes = vec![Node::default()];
    for entry in entries {
        let mut at = 0;
        for name in entry.path.split('/').filter(|n| !n.is_empty()) {
            at = match nodes[at].by_name.get(name) {
                Some(&next) => next,
                None => {
                    let next = nodes.len();
                    nodes.push(Node::default());
                    nodes[at].by_name.insert(name, next);
                    nodes[at].children.push((name, next));
                    next
                }
            };
        }
        nodes[at].entry = Some(entry);
    }
    let folder = ListedEntry {
        kind: EntryType::Folder,
        ..ListedEntry::default()
    };
    let mut lines = Vec::new();
    // Not recursive, because hostile archives nest thousands of folders.
    let mut stack = vec![(0, 0)];
    let mut indent: Vec<&str> = Vec::new();
    while let Some((node, child)) = stack.pop() {
        let Some(&(name, next)) = nodes[node].children.get(child) else {
            indent.pop();
            continue;
        };
        let last = child + 1 == nodes[node].children.len();
        stack.push((node, child + 1));
        let entry = nodes[next].entry.unwrap_or(&folder);
        let branch = if last { "`-- " } else { "|-- " };
        let mut line = format!("{}{branch}{}", indent.concat(), shown_name(entry, name, ui));
        if let Some(size) = entry.size.filter(|_| entry.kind == EntryType::File) {
            let size = ui.out.paint(Style::Dim, &ui.texts.size(size));
            line = format!("{line}  {size}");
        }
        lines.push(line);
        if !nodes[next].children.is_empty() {
            indent.push(if last { "    " } else { "|   " });
            stack.push((next, 0));
        }
    }
    lines
}
