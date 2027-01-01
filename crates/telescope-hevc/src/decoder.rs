// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! HEVC decoding through libavcodec, using NVDEC (CUDA) or VAAPI when available and falling back
//! to the software decoder.
//!
//! All tiles go through one decoder context: tiles are separate pictures in one coded sequence and
//! reference each other. Output frames are mapped back to tiles by PTS.

use std::ffi::CStr;
use std::ptr;

use crate::ffi::{self, AVPixelFormat as PixFmt};

/// Owns a reference to a decoded (or downloaded) frame so its planes can be
/// read without copying. The buffer is recycled once the last reference drops.
pub struct FrameRef(pub(crate) *mut ffi::AVFrame);

// The frame is refcounted and never written once decoded.
unsafe impl Send for FrameRef {}

impl Drop for FrameRef {
    fn drop(&mut self) {
        unsafe { ffi::av_frame_free(&mut self.0) };
    }
}

/// How a picture's samples are laid out in its planes. The renderer uploads
/// each plane as one texture and picks the channels apart in the shader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Y, U (Cb) and V (Cr) planes of one byte per sample.
    Planar,
    /// A Y plane and an interleaved U/V plane (NV12, NV24).
    SemiPlanar,
    /// One plane of V, U, Y, X/A bytes per pixel (VUYX, VUYA).
    Vuyx,
}

/// A decoded picture. It stays valid until dropped, also after its decoder is gone.
pub struct Picture {
    pub pts: i64,
    pub width: u32,
    pub height: u32,
    pub chroma_width: u32,
    pub chroma_height: u32,
    pub layout: Layout,
    pub frame: FrameRef,
    /// The decoder flagged concealment or a reference error in this frame.
    pub damaged: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Cuda,
    Vaapi,
    Software,
}

impl Backend {
    pub fn is_hw(self) -> bool {
        self != Backend::Software
    }
}

/// GPU frame downloads that may fail in a row while concealing before the
/// backend counts as broken.
const LENIENT_TRANSFER_FAILURES: u32 = 8;

pub struct Decoder {
    ctx: *mut ffi::AVCodecContext,
    pkt: *mut ffi::AVPacket,
    frame: *mut ffi::AVFrame,
    backend: Backend,
    /// Pixel format of hardware frames, for hardware backends.
    hw_fmt: Option<PixFmt::Type>,
    broken: bool,
    /// See [`Decoder::set_lenient`].
    lenient: bool,
    /// GPU frame downloads failed in a row.
    transfer_failures: u32,
}

// The decoder is used from a single thread at a time; the raw pointers are
// owned exclusively by this struct.
unsafe impl Send for Decoder {}

fn av_err(code: i32) -> String {
    let mut buf = [0 as std::os::raw::c_char; 128];
    unsafe {
        ffi::av_strerror(code, buf.as_mut_ptr(), buf.len());
        CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    }
}

const EAGAIN: i32 = -(libc::EAGAIN);

/// Takes the hardware format `HW` if libavcodec offers it. Otherwise the
/// default is software decoding, which `extract` notices and reports.
unsafe extern "C" fn pick_format<const HW: PixFmt::Type>(
    ctx: *mut ffi::AVCodecContext,
    fmts: *const PixFmt::Type,
) -> PixFmt::Type {
    unsafe {
        let mut p = fmts;
        while *p != PixFmt::AV_PIX_FMT_NONE {
            if *p == HW {
                return HW;
            }
            p = p.add(1);
        }
        ffi::avcodec_default_get_format(ctx, fmts)
    }
}

impl Decoder {
    /// The hardware backend can't show this stream: frame download failed,
    /// the downloaded format is unsupported, or libavcodec quietly decoded
    /// in software. Reopen with the next backend.
    pub fn broken(&self) -> bool {
        self.broken
    }

    /// While set, a failed GPU frame download drops the picture instead of
    /// marking the backend broken, up to LENIENT_TRANSFER_FAILURES in a
    /// row: set while decoding concealed pictures.
    pub fn set_lenient(&mut self, lenient: bool) {
        self.lenient = lenient;
    }

    pub fn open(backend: Backend, threads: u32) -> Result<Self, String> {
        unsafe {
            let codec = ffi::avcodec_find_decoder(ffi::AVCodecID::AV_CODEC_ID_HEVC);
            if codec.is_null() {
                return Err("libavcodec has no HEVC decoder".into());
            }
            let ctx = ffi::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err("no decoder context".into());
            }
            let mut dec = Decoder {
                ctx,
                pkt: ffi::av_packet_alloc(),
                frame: ffi::av_frame_alloc(),
                backend,
                hw_fmt: None,
                broken: false,
                lenient: false,
                transfer_failures: 0,
            };
            if dec.pkt.is_null() || dec.frame.is_null() {
                return Err("no packet or frame".into());
            }
            (*ctx).flags |= ffi::AV_CODEC_FLAG_LOW_DELAY as i32;
            (*ctx).flags2 |= ffi::AV_CODEC_FLAG2_FAST as i32;
            let hw = match backend {
                Backend::Cuda => Some((
                    ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA,
                    PixFmt::AV_PIX_FMT_CUDA,
                )),
                Backend::Vaapi => Some((
                    ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
                    PixFmt::AV_PIX_FMT_VAAPI,
                )),
                Backend::Software => None,
            };
            if let Some((ty, fmt)) = hw {
                let mut dev = ptr::null_mut();
                // No timeout: a driver that hangs here, or later inside a hardware decode, stalls
                // the picture and no fallback runs.
                let r = ffi::av_hwdevice_ctx_create(&mut dev, ty, ptr::null(), ptr::null_mut(), 0);
                if r < 0 {
                    return Err(format!("device: {}", av_err(r)));
                }
                (*ctx).hw_device_ctx = dev;
                (*ctx).get_format = Some(if fmt == PixFmt::AV_PIX_FMT_CUDA {
                    pick_format::<{ PixFmt::AV_PIX_FMT_CUDA }>
                } else {
                    pick_format::<{ PixFmt::AV_PIX_FMT_VAAPI }>
                });
                dec.hw_fmt = Some(fmt);
            } else {
                // Not 0 (auto): that picks one thread per core plus one, and
                // on Apple Silicon the extra efficiency-core threads make
                // decoding nearly twice as slow as 4.
                (*ctx).thread_type = ffi::FF_THREAD_SLICE as i32;
                (*ctx).thread_count = threads.clamp(1, 16) as i32;
            }
            let r = ffi::avcodec_open2(ctx, codec, ptr::null_mut());
            if r < 0 {
                return Err(format!("avcodec_open2: {}", av_err(r)));
            }
            Ok(dec)
        }
    }

    /// Decodes one access unit (Annex B). Calls `out` for every picture the
    /// decoder emits. Returns false if libavcodec rejected the data.
    pub fn decode(&mut self, annexb: &[u8], pts: i64, out: &mut impl FnMut(Picture)) -> bool {
        let mut ok = true;
        unsafe {
            let pad = ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize;
            let Ok(size) = i32::try_from(annexb.len()) else {
                return false;
            };
            if ffi::av_new_packet(self.pkt, size) < 0 {
                return false;
            }
            ptr::copy_nonoverlapping(annexb.as_ptr(), (*self.pkt).data, annexb.len());
            ptr::write_bytes((*self.pkt).data.add(annexb.len()), 0, pad);
            (*self.pkt).pts = pts;
            (*self.pkt).dts = pts;
            let r = ffi::avcodec_send_packet(self.ctx, self.pkt);
            ffi::av_packet_unref(self.pkt);
            if r < 0 && r != EAGAIN {
                ok = false;
            }
            loop {
                let r = ffi::avcodec_receive_frame(self.ctx, self.frame);
                if r < 0 {
                    break;
                }
                if let Some(p) = self.extract() {
                    out(p);
                }
                ffi::av_frame_unref(self.frame);
            }
        }
        ok
    }

    /// Wraps the received frame as a Picture, downloading it first if it's
    /// in GPU memory. No plane is copied on the CPU.
    unsafe fn extract(&mut self) -> Option<Picture> {
        unsafe {
            let f = self.frame;
            let damaged = (*f).decode_error_flags != 0
                || ((*f).flags & ffi::AV_FRAME_FLAG_CORRUPT as i32) != 0;
            let pts = (*f).pts;
            // For hardware frames: whether the stream is 4:4:4. Drivers may
            // download other bit depths under an 8-bit format, so only
            // streams software decoding could show are accepted.
            let mut full_chroma = None;
            let frame = if Some((*f).format) == self.hw_fmt {
                let stream = (*self.ctx).sw_pix_fmt;
                full_chroma = match stream {
                    x if x == PixFmt::AV_PIX_FMT_YUV444P || x == PixFmt::AV_PIX_FMT_YUVJ444P => {
                        Some(true)
                    }
                    x if x == PixFmt::AV_PIX_FMT_YUV420P || x == PixFmt::AV_PIX_FMT_YUVJ420P => {
                        Some(false)
                    }
                    _ => return self.unsupported(),
                };
                // Downloads in the first format the driver offers.
                let mut sw = ffi::av_frame_alloc();
                if sw.is_null() {
                    return None;
                }
                let r = ffi::av_hwframe_transfer_data(sw, f, 0);
                if r < 0 {
                    ffi::av_frame_free(&mut sw);
                    self.transfer_failures += 1;
                    if self.lenient && self.transfer_failures < LENIENT_TRANSFER_FAILURES {
                        // Likely a concealed picture the driver choked on:
                        // drop it rather than give up on the backend.
                        return None;
                    }
                    self.broken = true;
                    return None;
                }
                self.transfer_failures = 0;
                FrameRef(sw)
            } else {
                if self.backend.is_hw() {
                    // libavcodec fell back to software by itself.
                    self.broken = true;
                }
                let r = ffi::av_frame_clone(f);
                if r.is_null() {
                    return None;
                }
                FrameRef(r)
            };
            let (w, h) = ((*frame.0).width as u32, (*frame.0).height as u32);
            let half = (w.div_ceil(2), h.div_ceil(2));
            let (layout, (cw, ch)) = match (*frame.0).format {
                x if x == PixFmt::AV_PIX_FMT_YUV444P || x == PixFmt::AV_PIX_FMT_YUVJ444P => {
                    (Layout::Planar, (w, h))
                }
                x if x == PixFmt::AV_PIX_FMT_YUV420P || x == PixFmt::AV_PIX_FMT_YUVJ420P => {
                    (Layout::Planar, half)
                }
                x if x == PixFmt::AV_PIX_FMT_NV12 => (Layout::SemiPlanar, half),
                x if x == PixFmt::AV_PIX_FMT_NV24 => (Layout::SemiPlanar, (w, h)),
                x if x == PixFmt::AV_PIX_FMT_VUYX || x == PixFmt::AV_PIX_FMT_VUYA => {
                    (Layout::Vuyx, (w, h))
                }
                _ => return self.unsupported(),
            };
            if full_chroma.is_some_and(|full| full != (cw == w)) {
                return self.unsupported();
            }
            Some(Picture {
                pts,
                width: w,
                height: h,
                chroma_width: cw,
                chroma_height: ch,
                layout,
                frame,
                damaged,
            })
        }
    }

    /// A hardware backend that gives a layout that cannot be shown is broken: software decoding
    /// may give one that can.
    fn unsupported(&mut self) -> Option<Picture> {
        self.broken |= self.backend.is_hw();
        None
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            ffi::av_frame_free(&mut self.frame);
            ffi::av_packet_free(&mut self.pkt);
            ffi::avcodec_free_context(&mut self.ctx);
        }
    }
}
