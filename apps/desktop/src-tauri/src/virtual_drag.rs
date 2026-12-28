//! Windows virtual files. Explorer sees descriptors while the mouse is held
//! down. It requests each stream by index when accepting a copy. No path or
//! archive handle is passed across processes.
//! <https://learn.microsoft.com/windows/win32/shell/clipboard>
//! <https://learn.microsoft.com/windows/win32/shell/datascenarios>

#![allow(unsafe_code, reason = "OLE data transfer and global memory handles")]

use std::{
    collections::HashSet,
    mem::ManuallyDrop,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
};

use babydeer_core::sanitize::{Platform, sanitize};
use windows::{
    Win32::{
        Foundation::{
            DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
            DV_E_LINDEX, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, GlobalFree,
            OLE_E_ADVISENOTSUPPORTED, S_OK, STG_E_READFAULT,
        },
        System::{
            Com::{
                DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject,
                IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0,
                TYMED_HGLOBAL, TYMED_ISTREAM,
            },
            DataExchange::RegisterClipboardFormatW,
            Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::{
                DROPEFFECT, DROPEFFECT_COPY, DoDragDrop, IDropSource, IDropSource_Impl,
                OleInitialize, OleUninitialize,
            },
            SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS},
        },
        UI::Shell::{
            CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, FD_FILESIZE, FD_UNICODE, FILEDESCRIPTORW,
            SHCreateMemStream, SHCreateStdEnumFmtEtc,
        },
    },
    core::{BOOL, HRESULT, Ref, Result as ComResult, implement},
};

use crate::promises::Promise;
mod stream;

pub enum Source {
    Buffered(Box<dyn Fn() -> Option<Vec<u8>> + Send + Sync>),
    Streaming(stream::Open),
}

const FILE_LIMIT: u64 = 16 << 20;
const TOTAL_LIMIT: u64 = 32 << 20;

/// Called on the UI thread. The lifetime of the OLE drag bounds the callbacks.
pub fn start(files: Vec<Promise>, done: Sender<Result<(), String>>) -> Result<(), String> {
    drag(files).map_err(|error| error.to_string())?;
    let _ = done.send(Ok(()));
    Ok(())
}

fn drag(files: Vec<Promise>) -> ComResult<()> {
    let failed = Arc::new(AtomicBool::new(false));
    let data: IDataObject = Files::new(files, failed.clone())?.into();
    let source: IDropSource = DropSource.into();
    let mut effect = DROPEFFECT::default();
    // SAFETY: Tauri's UI thread is an STA. This extra initialization is
    // balanced on this thread even if the operation is cancelled or fails.
    unsafe {
        OleInitialize(None)?;
        let status = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
        OleUninitialize();
        status.ok()?;
    }
    if failed.load(Ordering::Relaxed) {
        return Err(STG_E_READFAULT.into());
    }
    Ok(())
}

#[implement(IDropSource)]
struct DropSource;

impl IDropSource_Impl for DropSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            DRAGDROP_S_CANCEL
        } else if !keys.contains(MK_LBUTTON) {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

fn descriptors(files: &[Promise]) -> ComResult<Vec<FILEDESCRIPTORW>> {
    let mut names = HashSet::new();
    let mut total = 0u64;
    let mut entries = Vec::new();
    if files.is_empty() || files.len() > 256 {
        return Err(E_INVALIDARG.into());
    }
    for file in files {
        let safe = sanitize(&file.name, Platform::Windows).map_err(|_| E_INVALIDARG)?;
        if safe.changed()
            || !matches!(safe.components(), [one] if *one == file.name)
            || !names.insert(file.name.to_lowercase())
        {
            return Err(E_INVALIDARG.into());
        }
        let size = file.size.ok_or(E_INVALIDARG)?;
        if matches!(file.read, Source::Buffered(_)) {
            total = total.checked_add(size).ok_or(E_INVALIDARG)?;
            if size > FILE_LIMIT || total > TOTAL_LIMIT {
                return Err(E_INVALIDARG.into());
            }
        } else if size > i64::MAX as u64 {
            return Err(E_INVALIDARG.into());
        }

        let mut name = [0u16; 260];
        let encoded = file.name.encode_utf16();
        if encoded.clone().count() >= name.len() {
            return Err(E_INVALIDARG.into());
        }
        for (to, unit) in name.iter_mut().zip(encoded) {
            *to = unit;
        }
        entries.push(FILEDESCRIPTORW {
            dwFlags: (FD_FILESIZE.0 | FD_UNICODE.0) as u32,
            nFileSizeLow: size as u32,
            nFileSizeHigh: (size >> 32) as u32,
            cFileName: name,
            ..Default::default()
        });
    }
    Ok(entries)
}

/// FILEGROUPDESCRIPTORW is the count followed by exactly that many packed
/// descriptors. Windows frees the handle when it releases the STGMEDIUM.
fn file_group(entries: &[FILEDESCRIPTORW]) -> ComResult<STGMEDIUM> {
    let count = u32::try_from(entries.len()).map_err(|_| E_INVALIDARG)?;
    let size = size_of::<u32>()
        .checked_add(size_of_val(entries))
        .ok_or(E_OUTOFMEMORY)?;
    // SAFETY: the newly allocated block is writable while locked. Both writes
    // fit by construction. FILEDESCRIPTORW is packed and has no padding.
    let handle = unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size)?;
        let block = GlobalLock(handle).cast::<u32>();
        if block.is_null() {
            let _ = GlobalFree(Some(handle));
            return Err(E_OUTOFMEMORY.into());
        }
        block.write(count);
        block
            .add(1)
            .cast::<FILEDESCRIPTORW>()
            .copy_from_nonoverlapping(entries.as_ptr(), entries.len());
        let _ = GlobalUnlock(handle);
        handle
    };
    Ok(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: handle },
        ..Default::default()
    })
}

#[implement(IDataObject)]
struct Files {
    files: Vec<Promise>,
    entries: Vec<FILEDESCRIPTORW>,
    descriptor: u16,
    contents: u16,
    failed: Arc<AtomicBool>,
}

impl Files {
    fn new(files: Vec<Promise>, failed: Arc<AtomicBool>) -> ComResult<Self> {
        let entries = descriptors(&files)?;
        // SAFETY: both names are static, NUL-terminated strings from the SDK.
        let (descriptor, contents) = unsafe {
            (
                RegisterClipboardFormatW(CFSTR_FILEDESCRIPTORW),
                RegisterClipboardFormatW(CFSTR_FILECONTENTS),
            )
        };
        if descriptor == 0 || contents == 0 {
            return Err(E_FAIL.into());
        }
        Ok(Self {
            files,
            entries,
            descriptor: descriptor as u16,
            contents: contents as u16,
            failed,
        })
    }

    fn accepts(&self, format: &FORMATETC) -> bool {
        if format.dwAspect != DVASPECT_CONTENT.0 {
            return false;
        }
        if format.cfFormat == self.descriptor {
            return format.tymed & TYMED_HGLOBAL.0 as u32 != 0;
        }
        format.cfFormat == self.contents
            && format.tymed & TYMED_ISTREAM.0 as u32 != 0
            && (format.lindex == -1 || (format.lindex as usize) < self.files.len())
    }

    fn stream(&self, index: i32) -> ComResult<STGMEDIUM> {
        let file = self.files.get(index as usize).ok_or(DV_E_LINDEX)?;
        let stream = match &file.read {
            Source::Streaming(open) => stream::new(
                open.clone(),
                file.size.ok_or(E_INVALIDARG)?,
                self.failed.clone(),
            ),
            Source::Buffered(read) => {
                let Some(bytes) = read().filter(|data| Some(data.len() as u64) == file.size) else {
                    self.failed.store(true, Ordering::Relaxed);
                    return Err(STG_E_READFAULT.into());
                };
                // SAFETY: the descriptor caps the size. The shell copies the slice.
                unsafe { SHCreateMemStream(Some(&bytes)) }.ok_or(E_OUTOFMEMORY)?
            }
        };
        Ok(STGMEDIUM {
            tymed: TYMED_ISTREAM.0 as u32,
            u: STGMEDIUM_0 {
                pstm: ManuallyDrop::new(Some(stream)),
            },
            ..Default::default()
        })
    }
}

impl IDataObject_Impl for Files_Impl {
    fn GetData(&self, input: *const FORMATETC) -> ComResult<STGMEDIUM> {
        // SAFETY: OLE lends the requested format for this call only.
        let format = unsafe { input.as_ref() }.ok_or(E_POINTER)?;
        if !self.accepts(format) {
            return Err(DV_E_FORMATETC.into());
        }
        if format.cfFormat == self.descriptor {
            file_group(&self.entries)
        } else {
            self.stream(format.lindex)
        }
    }

    fn QueryGetData(&self, input: *const FORMATETC) -> HRESULT {
        // SAFETY: a non-null pointer identifies the caller's format.
        if unsafe { input.as_ref() }.is_some_and(|format| self.accepts(format)) {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn EnumFormatEtc(&self, direction: u32) -> ComResult<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let format = |id, medium, index| FORMATETC {
            cfFormat: id,
            tymed: medium,
            dwAspect: DVASPECT_CONTENT.0,
            lindex: index,
            ..Default::default()
        };
        let formats = [
            format(self.descriptor, TYMED_HGLOBAL.0 as u32, -1),
            format(self.contents, TYMED_ISTREAM.0 as u32, 0),
        ];
        // SAFETY: the shell makes a copy of these two initialized formats.
        unsafe { SHCreateStdEnumFmtEtc(&formats) }
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> ComResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, output: *mut FORMATETC) -> HRESULT {
        if !output.is_null() {
            // SAFETY: the caller provided one writable output slot.
            unsafe {
                output.write(FORMATETC::default());
            }
        }
        E_NOTIMPL
    }

    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> ComResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> ComResult<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> ComResult<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> ComResult<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Ole::ReleaseStgMedium;

    fn file(name: &str) -> Promise {
        Promise {
            name: name.into(),
            size: Some(2),
            read: Source::Buffered(Box::new(|| Some(vec![1, 2]))),
        }
    }

    #[test]
    fn descriptors_exclude_unsafe_duplicates_and_large_files() {
        assert!(descriptors(&[file("../x")]).is_err());
        assert!(descriptors(&[file("C:evil")]).is_err());
        assert!(descriptors(&[file("a"), file("A")]).is_err());
        let mut big = file("a");
        big.size = Some(FILE_LIMIT + 1);
        assert!(descriptors(std::slice::from_ref(&big)).is_err());
        big.size = Some((5u64 << 30) + 7);
        big.read = Source::Streaming(Arc::new(|| None));
        let descriptor = descriptors(&[big]).unwrap().remove(0);
        let words = (descriptor.nFileSizeHigh, descriptor.nFileSizeLow);
        assert_eq!(words, (1, (1 << 30) + 7));
    }

    #[test]
    fn streams_are_requested_lazily_and_length_mismatches_are_rejected() {
        let read = Arc::new(AtomicBool::new(false));
        let flag = read.clone();
        let mut one = file("a");
        one.read = Source::Buffered(Box::new(move || {
            flag.store(true, Ordering::Relaxed);
            Some(vec![1, 2])
        }));
        let mut short = file("b");
        short.size = Some(3);
        let failed = Arc::new(AtomicBool::default());
        let files = Files::new(vec![one, short], failed.clone()).unwrap();
        let mut names = file_group(&files.entries).unwrap();
        assert!(!read.load(Ordering::Relaxed));
        let mut stream = files.stream(0).unwrap();
        assert!(read.load(Ordering::Relaxed));
        assert!(files.stream(1).is_err());
        assert!(failed.load(Ordering::Relaxed));
        // SAFETY: both media came from successful requests and are released once.
        unsafe {
            ReleaseStgMedium(&mut names);
            ReleaseStgMedium(&mut stream);
        }
    }
}
