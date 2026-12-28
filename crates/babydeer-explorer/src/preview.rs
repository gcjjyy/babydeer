//! File Explorer's read-only Preview pane, hosted at low integrity in Prevhost.
//! <https://learn.microsoft.com/windows/win32/shell/preview-handlers>

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{E_FAIL, E_NOTIMPL, E_POINTER, HWND, RECT, S_FALSE},
        System::{
            Com::IStream,
            Ole::{IObjectWithSite, IObjectWithSite_Impl, IOleWindow, IOleWindow_Impl},
        },
        UI::{
            Input::KeyboardAndMouse::{GetFocus, SetFocus},
            Shell::{
                IPreviewHandler, IPreviewHandler_Impl, IPreviewHandlerFrame,
                PropertiesSystem::{IInitializeWithStream, IInitializeWithStream_Impl},
            },
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, MSG,
                MoveWindow, WINDOW_STYLE, WS_CHILD, WS_VISIBLE, WS_VSCROLL,
            },
        },
    },
    core::{BOOL, GUID, HSTRING, IUnknown, Interface, Ref, Result, implement, w},
};

use crate::{command::Lifetime, listing};

pub const CLASS: GUID = GUID::from_u128(0xc413129f_b980_4785_bcdc_73411f8903b9);

/// Read bounded chunks without trusting a declared file length. A stream that
/// returns many tiny fragments or repeatedly stalls is unsuitable for preview.
fn bytes(stream: &IStream) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let start = Instant::now();
    for _ in 0..4096 {
        if start.elapsed() > Duration::from_secs(2) {
            break;
        }
        let mut count = 0;
        // SAFETY: COM receives an initialized writable buffer and its actual
        // capacity, plus a valid output count that is checked before use.
        let read = unsafe {
            stream.Read(
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                Some(&mut count),
            )
        };
        read.ok()?;
        let data = chunk.get(..count as usize).ok_or(E_FAIL)?;
        if data.len() > listing::MAX_INPUT.saturating_sub(bytes.len()) {
            break;
        }
        bytes.extend_from_slice(data);
        if read == S_FALSE || count == 0 {
            return Ok(bytes);
        }
    }
    Err(E_FAIL.into())
}

pub fn handler() -> IUnknown {
    Preview {
        stream: RefCell::default(),
        site: RefCell::default(),
        parent: Cell::default(),
        child: Cell::default(),
        rect: Cell::default(),
        _lifetime: Lifetime::new(),
    }
    .into()
}

#[implement(IPreviewHandler, IInitializeWithStream, IObjectWithSite, IOleWindow)]
struct Preview {
    stream: RefCell<Option<IStream>>,
    site: RefCell<Option<IUnknown>>,
    parent: Cell<HWND>,
    child: Cell<HWND>,
    rect: Cell<RECT>,
    _lifetime: Lifetime,
}

impl Preview {
    fn close(&self) {
        let child = self.child.take();
        if !child.is_invalid() {
            // SAFETY: this is the child created in DoPreview on the same STA.
            let _ = unsafe { DestroyWindow(child) };
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.close();
    }
}

impl IInitializeWithStream_Impl for Preview_Impl {
    fn Initialize(&self, stream: Ref<IStream>, _: u32) -> Result<()> {
        if self.stream.borrow().is_some() || !self.child.get().is_invalid() {
            return Err(E_FAIL.into());
        }
        self.stream.replace(Some(stream.ok()?.clone()));
        Ok(())
    }
}

impl IObjectWithSite_Impl for Preview_Impl {
    fn SetSite(&self, site: Ref<IUnknown>) -> Result<()> {
        self.site.replace(site.cloned());
        Ok(())
    }

    fn GetSite(&self, interface: *const GUID, object: *mut *mut c_void) -> Result<()> {
        if interface.is_null() || object.is_null() {
            return Err(E_POINTER.into());
        }
        let site = self.site.borrow().clone().ok_or(E_FAIL)?;
        // SAFETY: both pointers are valid under the caller's COM contract.
        unsafe { site.query(interface, object).ok() }
    }
}

impl IOleWindow_Impl for Preview_Impl {
    fn GetWindow(&self) -> Result<HWND> {
        Ok(self.child.get())
    }

    fn ContextSensitiveHelp(&self, _: BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

impl IPreviewHandler_Impl for Preview_Impl {
    fn SetWindow(&self, parent: HWND, bounds: *const RECT) -> Result<()> {
        if parent.is_invalid() || bounds.is_null() {
            return Err(E_POINTER.into());
        }
        self.parent.set(parent);
        self.SetRect(bounds)
    }

    fn SetRect(&self, bounds: *const RECT) -> Result<()> {
        // SAFETY: the host passes its current rectangle for the call only.
        let rect = unsafe { bounds.as_ref() }.copied().ok_or(E_POINTER)?;
        self.rect.set(rect);
        let child = self.child.get();
        if !child.is_invalid() {
            // SAFETY: the window was created on this STA and is still ours.
            unsafe {
                MoveWindow(
                    child,
                    rect.left,
                    rect.top,
                    rect.right.saturating_sub(rect.left),
                    rect.bottom.saturating_sub(rect.top),
                    true,
                )?;
            }
        }
        Ok(())
    }

    fn DoPreview(&self) -> Result<()> {
        let parent = self.parent.get();
        if parent.is_invalid() || !self.child.get().is_invalid() {
            return Err(E_FAIL.into());
        }
        let stream = self.stream.take().ok_or(E_FAIL)?;
        let content = listing::preview(bytes(&stream)?).ok_or(E_FAIL)?;
        let style = WS_CHILD
            | WS_VISIBLE
            | WS_VSCROLL
            | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32);
        let rect = self.rect.get();
        // SAFETY: the standard read-only Edit control copies the terminated,
        // plain text. All handles are confined to the preview host apartment.
        let child = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                &HSTRING::from(content),
                style,
                rect.left,
                rect.top,
                rect.right.saturating_sub(rect.left),
                rect.bottom.saturating_sub(rect.top),
                Some(parent),
                None,
                None,
                None,
            )?
        };
        self.child.set(child);
        Ok(())
    }

    fn Unload(&self) -> Result<()> {
        self.stream.take();
        self.close();
        self.parent.take();
        Ok(())
    }

    fn SetFocus(&self) -> Result<()> {
        let child = self.child.get();
        if child.is_invalid() {
            return Err(E_FAIL.into());
        }
        // SAFETY: the child is ours. A null previous focus is allowed.
        let _ = unsafe { SetFocus(Some(child)) };
        Ok(())
    }

    fn QueryFocus(&self) -> Result<HWND> {
        // SAFETY: this only returns focus on the current thread.
        Ok(unsafe { GetFocus() })
    }

    fn TranslateAccelerator(&self, message: *const MSG) -> Result<()> {
        if message.is_null() {
            return Err(E_POINTER.into());
        }
        let site = self.site.borrow().clone().ok_or(S_FALSE)?;
        let frame: IPreviewHandlerFrame = site.cast()?;
        // SAFETY: the host owns this message for the duration of the call.
        unsafe { frame.TranslateAccelerator(message) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::SHCreateMemStream;

    #[test]
    fn previews_receive_a_bounded_stream_and_release_it_on_unload() {
        let handler = handler();
        let init: IInitializeWithStream = handler.cast().unwrap();
        let preview: IPreviewHandler = handler.cast().unwrap();
        // SAFETY: these are direct calls to our in-process objects. The shell
        // helper makes an independent copy of the static bytes.
        unsafe {
            let stream = SHCreateMemStream(Some(b"archive")).unwrap();
            init.Initialize(&stream, 0).unwrap();
            assert!(init.Initialize(&stream, 0).is_err());
            preview.Unload().unwrap();
            assert_eq!(bytes(&stream).unwrap(), b"archive");
            init.Initialize(&stream, 0).unwrap();
            preview.Unload().unwrap();
        }
    }
}
