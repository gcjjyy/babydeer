//! Read-only IStream for large files. Explorer may query the size or rewind
//! before it starts copying. Only a read actually starts the decoder.
//! <https://learn.microsoft.com/windows/win32/api/objidl/nn-objidl-istream>
use std::{
    ffi::c_void,
    io::{self, Read},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use windows::{
    Win32::{
        Foundation::{
            E_NOTIMPL, E_POINTER, S_FALSE, S_OK, STG_E_INVALIDFUNCTION, STG_E_READFAULT,
            STG_E_WRITEFAULT,
        },
        System::Com::{
            ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC,
            STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET,
        },
    },
    core::{HRESULT, Ref, Result, implement},
};

pub type Open = Arc<dyn Fn() -> Option<Box<dyn Read + Send>> + Send + Sync>;

#[derive(Default)]
struct State {
    input: Option<Box<dyn Read + Send>>,
    at: u64,
}
#[implement(IStream)]
struct Stream {
    open: Open,
    size: u64,
    state: Mutex<State>,
    failed: Arc<AtomicBool>,
}

pub fn new(open: Open, size: u64, failed: Arc<AtomicBool>) -> IStream {
    Stream {
        open,
        size,
        state: Mutex::default(),
        failed,
    }
    .into()
}

impl Stream {
    fn read(&self, buf: &mut [u8]) -> Result<usize> {
        let mut state = self.state.lock().map_err(|_| STG_E_READFAULT)?;
        let count = (buf.len() as u64).min(self.size - state.at) as usize;
        if count == 0 {
            return Ok(0);
        }
        if state.input.is_none() {
            state.input = (self.open)();
        }
        let read = state
            .input
            .as_mut()
            .ok_or(io::ErrorKind::UnexpectedEof)
            .and_then(|reader| reader.read_exact(&mut buf[..count]).map_err(|e| e.kind()));
        if read.is_err() {
            self.failed.store(true, Ordering::Relaxed);
            return Err(STG_E_READFAULT.into());
        }
        state.at += count as u64;
        Ok(count)
    }
}

impl ISequentialStream_Impl for Stream_Impl {
    fn Read(&self, pv: *mut c_void, cb: u32, count: *mut u32) -> HRESULT {
        if pv.is_null() && cb != 0 {
            return E_POINTER;
        }
        let mut written = 0usize;
        let mut buf = vec![0u8; (cb as usize).min(128 << 10)];
        while written < cb as usize {
            let wanted = buf.len().min(cb as usize - written);
            match self.read(&mut buf[..wanted]) {
                Ok(0) => break,
                Ok(n) => {
                    // SAFETY: COM provides cb writable bytes for this call.
                    // Only the n initialized bytes that fit are copied.
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            buf.as_ptr(),
                            pv.cast::<u8>().add(written),
                            n,
                        );
                    }
                    written += n;
                }
                Err(error) => return error.code(),
            }
        }
        // SAFETY: optional output slot from the caller.
        if !count.is_null() {
            unsafe {
                count.write(written as u32);
            }
        }
        if written == cb as usize {
            S_OK
        } else {
            S_FALSE
        }
    }
    fn Write(&self, _: *const c_void, _: u32, _: *mut u32) -> HRESULT {
        STG_E_INVALIDFUNCTION
    }
}

impl IStream_Impl for Stream_Impl {
    fn Seek(&self, offset: i64, origin: STREAM_SEEK, out: *mut u64) -> Result<()> {
        let mut state = self.state.lock().map_err(|_| STG_E_READFAULT)?;
        let base = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => state.at,
            STREAM_SEEK_END => self.size,
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        let pos = base
            .checked_add_signed(offset)
            .ok_or(STG_E_INVALIDFUNCTION)?;
        if pos != state.at {
            if pos != 0 && pos != self.size {
                return Err(STG_E_INVALIDFUNCTION.into());
            }
            state.input = None;
            state.at = pos;
        }
        // SAFETY: optional output slot supplied by COM.
        if !out.is_null() {
            unsafe {
                out.write(pos);
            }
        }
        Ok(())
    }
    fn Stat(&self, out: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        if out.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: the caller supplies storage for one STATSTG.
        unsafe {
            out.write(STATSTG {
                r#type: STGTY_STREAM.0 as u32,
                cbSize: self.size,
                ..Default::default()
            });
        }
        Ok(())
    }
    fn CopyTo(
        &self,
        target: Ref<IStream>,
        count: u64,
        read: *mut u64,
        written: *mut u64,
    ) -> Result<()> {
        let target = target.ok()?;
        let mut buf = vec![0u8; 128 << 10];
        let mut total = 0;
        while total < count {
            let length = (count - total).min(buf.len() as u64) as usize;
            let n = self.read(&mut buf[..length])?;
            if n == 0 {
                break;
            }
            let mut sent = 0;
            // SAFETY: this call borrows n initialized bytes and an output count.
            unsafe {
                target
                    .Write(buf.as_ptr().cast(), n as u32, Some(&mut sent))
                    .ok()?;
            }
            if sent as usize != n {
                return Err(STG_E_WRITEFAULT.into());
            }
            total += n as u64;
        }
        for ptr in [read, written] {
            // SAFETY: optional output slots supplied by COM.
            if !ptr.is_null() {
                unsafe {
                    ptr.write(total);
                }
            }
        }
        Ok(())
    }
    fn SetSize(&self, _: u64) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }
    fn Commit(&self, _: &STGC) -> Result<()> {
        Ok(())
    }
    fn Revert(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Clone(&self) -> Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rewind_and_short_read() {
        let stream = new(
            Arc::new(|| Some(Box::new(io::Cursor::new(b"abc")))),
            3,
            Arc::default(),
        );
        let mut out = [0u8; 4];
        let mut n = 0;
        // SAFETY: the array and optional output slots live through these calls.
        unsafe {
            assert_eq!(
                stream.Read(out.as_mut_ptr().cast(), 4, Some(&mut n)),
                S_FALSE
            );
            assert_eq!(n, 3);
            assert_eq!(&out, b"abc\0");
            stream.Seek(0, STREAM_SEEK_SET, None).unwrap();
            assert_eq!(stream.Read(out.as_mut_ptr().cast(), 2, Some(&mut n)), S_OK);
            assert_eq!(n, 2);
        }
    }
}
