//! HEVC decoding on the system's FFmpeg behind a C interface of our own, so that the app can open
//! it at run time and works without FFmpeg. `telescope-mac` holds the other side; the two agree on
//! [`VERSION`].
//!
//! One decoder is used from one thread at a time. A picture taken from it stays valid until it is
//! given back with [`telescope_hevc_release`], also after the decoder is closed.

mod decoder;
mod ffi;

use std::collections::VecDeque;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

use decoder::{Backend, Decoder, FrameRef, Layout, Picture};

/// Changes with every change to the functions or to [`CPicture`].
pub const VERSION: u32 = 1;

/// A decoded picture as it crosses the interface.
#[repr(C)]
pub struct CPicture {
    pub pts: i64,
    pub width: u32,
    pub height: u32,
    pub chroma_width: u32,
    pub chroma_height: u32,
    /// 0 three planes, 1 luma and interleaved chroma, 2 one plane of V, U, Y, X.
    pub layout: u32,
    pub damaged: u32,
    pub planes: [*const u8; 3],
    pub strides: [u32; 3],
    /// What [`telescope_hevc_release`] takes.
    pub frame: *mut c_void,
}

pub struct Handle {
    decoder: Decoder,
    ready: VecDeque<Picture>,
}

#[unsafe(no_mangle)]
pub extern "C" fn telescope_hevc_version() -> u32 {
    VERSION
}

/// Opens one kind of decoder: 1 NVDEC, 2 VAAPI, 3 software with `threads`. Null when that kind
/// does not work here.
#[unsafe(no_mangle)]
pub extern "C" fn telescope_hevc_open(backend: u32, threads: u32) -> *mut Handle {
    let backend = match backend {
        1 => Backend::Cuda,
        2 => Backend::Vaapi,
        3 => Backend::Software,
        _ => return std::ptr::null_mut(),
    };
    catch_unwind(|| {
        // SAFETY: sets a global level of libavutil.
        unsafe { ffi::av_log_set_level(ffi::AV_LOG_QUIET) };
        match Decoder::open(backend, threads) {
            Ok(decoder) => Box::into_raw(Box::new(Handle {
                decoder,
                ready: VecDeque::new(),
            })),
            Err(_) => std::ptr::null_mut(),
        }
    })
    .unwrap_or(std::ptr::null_mut())
}

/// Feeds one access unit in Annex B form. Bit 0 of the answer: the data was rejected. Bit 1: this
/// kind of decoder cannot show the stream and another should be opened.
///
/// # Safety
/// `handle` comes from [`telescope_hevc_open`] and `data` holds `length` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn telescope_hevc_feed(
    handle: *mut Handle,
    data: *const u8,
    length: usize,
    pts: i64,
    lenient: u32,
) -> u32 {
    // SAFETY: as the caller promises.
    let (handle, data) = unsafe { (&mut *handle, std::slice::from_raw_parts(data, length)) };
    let run = AssertUnwindSafe(|| {
        handle.decoder.set_lenient(lenient != 0);
        let ready = &mut handle.ready;
        let ok = handle
            .decoder
            .decode(data, pts, &mut |p| ready.push_back(p));
        u32::from(!ok) | u32::from(handle.decoder.broken()) << 1
    });
    catch_unwind(run).unwrap_or(3)
}

/// Writes the next decoded picture to `out` and returns 1, or returns 0 when there is none.
///
/// # Safety
/// `handle` comes from [`telescope_hevc_open`] and `out` may be written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn telescope_hevc_take(handle: *mut Handle, out: *mut CPicture) -> u32 {
    // SAFETY: as the caller promises.
    let handle = unsafe { &mut *handle };
    let Some(picture) = handle.ready.pop_front() else {
        return 0;
    };
    let layout = match picture.layout {
        Layout::Planar => 0,
        Layout::SemiPlanar => 1,
        Layout::Vuyx => 2,
    };
    let count = [3, 2, 1][layout as usize];
    let mut planes = [std::ptr::null(); 3];
    let mut strides = [0; 3];
    for i in 0..count {
        // SAFETY: the frame holds this many planes.
        unsafe {
            let frame = picture.frame.0;
            planes[i] = (*frame).data[i].cast_const();
            strides[i] = u32::try_from((*frame).linesize[i]).unwrap_or(0);
        }
    }
    let frame: Box<FrameRef> = Box::new(picture.frame);
    let c = CPicture {
        pts: picture.pts,
        width: picture.width,
        height: picture.height,
        chroma_width: picture.chroma_width,
        chroma_height: picture.chroma_height,
        layout,
        damaged: u32::from(picture.damaged),
        planes,
        strides,
        frame: Box::into_raw(frame).cast(),
    };
    // SAFETY: as the caller promises.
    unsafe { out.write(c) };
    1
}

/// Gives a picture's memory back.
///
/// # Safety
/// `frame` is the field of a [`CPicture`] that was not given back before.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn telescope_hevc_release(frame: *mut c_void) {
    if !frame.is_null() {
        // SAFETY: made by Box::into_raw in telescope_hevc_take.
        drop(unsafe { Box::from_raw(frame.cast::<FrameRef>()) });
    }
}

/// # Safety
/// `handle` comes from [`telescope_hevc_open`] and is not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn telescope_hevc_close(handle: *mut Handle) {
    if !handle.is_null() {
        // SAFETY: made by Box::into_raw in telescope_hevc_open.
        drop(unsafe { Box::from_raw(handle) });
    }
}
