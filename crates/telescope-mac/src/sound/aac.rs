// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! AAC-ELD with SBR, decoded by libfdk-aac, loaded at run time. FFmpeg has no decoder
//! for it, and builds of libfdk-aac with SBR taken out (Ubuntu's `libfdk-aac2`, Fedora's
//! `fdk-aac-free`) refuse the format when it is set up. The package cosmic-ext-telescope-mac-sound compiles a
//! full one into Telescope's own folder.
//!
//! The Mac sends one access unit per packet: 48 kHz stereo, 480 frames (10 ms). Silence is four
//! zero bytes.

use std::ffi::{c_int, c_uint, c_void};
use std::sync::OnceLock;

/// The AudioSpecificConfig of the Mac's encoder: object type 39 (ELD), 48 kHz, stereo, 480-sample
/// frames, low-delay SBR.
const CONFIG: [u8; 6] = [0xf8, 0xe6, 0x51, 0x32, 0xe0, 0x00];
pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
const TT_MP4_RAW: c_int = 0;
/// Makes up a frame for a lost one.
const CONCEAL: c_uint = 1;
/// Room for the largest frame fdk makes (2048 samples of 8 channels).
const OUT: usize = 2048 * 8;

type Handle = *mut c_void;

struct Lib {
    open: unsafe extern "C" fn(c_int, c_uint) -> Handle,
    config_raw: unsafe extern "C" fn(Handle, *mut *mut u8, *const c_uint) -> c_uint,
    fill: unsafe extern "C" fn(Handle, *mut *mut u8, *const c_uint, *mut c_uint) -> c_uint,
    decode_frame: unsafe extern "C" fn(Handle, *mut i16, c_int, c_uint) -> c_uint,
    stream_info: unsafe extern "C" fn(Handle) -> *const StreamInfo,
    close: unsafe extern "C" fn(Handle),
    _lib: libloading::Library,
}

/// The first fields of fdk's `CStreamInfo`; only these are read.
#[repr(C)]
struct StreamInfo {
    sample_rate: c_int,
    frame_size: c_int,
    channels: c_int,
}

fn load() -> Result<Lib, libloading::Error> {
    // SAFETY: a well-known system library, whose initializers have no preconditions, and the
    // signatures of its public header.
    unsafe {
        // One beside Telescope's own libraries comes first, since the system's may lack SBR.
        let lib = libloading::Library::new("/usr/lib/cosmic-ext-telescope/libfdk-aac.so.2")
            .or_else(|_| libloading::Library::new("libfdk-aac.so.2"))?;
        Ok(Lib {
            open: *lib.get(b"aacDecoder_Open\0")?,
            config_raw: *lib.get(b"aacDecoder_ConfigRaw\0")?,
            fill: *lib.get(b"aacDecoder_Fill\0")?,
            decode_frame: *lib.get(b"aacDecoder_DecodeFrame\0")?,
            stream_info: *lib.get(b"aacDecoder_GetStreamInfo\0")?,
            close: *lib.get(b"aacDecoder_Close\0")?,
            _lib: lib,
        })
    }
}

fn lib() -> Result<&'static Lib, &'static str> {
    static LIB: OnceLock<Result<Lib, String>> = OnceLock::new();
    LIB.get_or_init(|| load().map_err(|e| format!("libfdk-aac cannot be loaded ({e})")))
        .as_ref()
        .map_err(String::as_str)
}

pub struct Decoder {
    lib: &'static Lib,
    handle: Handle,
    out: Vec<i16>,
}

// SAFETY: the handle has one owner and is used only through `&mut self`.
unsafe impl Send for Decoder {}

impl Decoder {
    /// Fails where there is no library, or one that does not take the Mac's format.
    pub fn new() -> Result<Self, &'static str> {
        let lib = lib()?;
        // SAFETY: the configuration is copied by the call; a failed handle is closed once.
        unsafe {
            let handle = (lib.open)(TT_MP4_RAW, 1);
            if handle.is_null() {
                return Err("libfdk-aac gives no decoder");
            }
            let mut config = CONFIG;
            let mut at = config.as_mut_ptr();
            let length = config.len() as c_uint;
            if (lib.config_raw)(handle, &mut at, &length) != 0 {
                (lib.close)(handle);
                return Err(
                    "this libfdk-aac does not take the Mac's sound format (AAC-ELD with SBR)",
                );
            }
            Ok(Self {
                lib,
                handle,
                out: vec![0; OUT],
            })
        }
    }

    /// Decodes one access unit into interleaved stereo.
    pub fn decode(&mut self, unit: &[u8]) -> Option<&[i16]> {
        let mut at = unit.as_ptr().cast_mut();
        let length = c_uint::try_from(unit.len()).ok()?;
        let mut left = length;
        // SAFETY: fdk reads `length` bytes and copies them before it returns.
        if unsafe { (self.lib.fill)(self.handle, &mut at, &length, &mut left) } != 0 {
            return None;
        }
        self.frame(0)
    }

    /// Makes up a replacement for a lost access unit.
    pub fn conceal(&mut self) -> Option<&[i16]> {
        self.frame(CONCEAL)
    }

    fn frame(&mut self, flags: c_uint) -> Option<&[i16]> {
        // SAFETY: the output holds as many samples as said; the information stays valid until the
        // next call on this handle.
        let info = unsafe {
            let size = OUT as c_int;
            if (self.lib.decode_frame)(self.handle, self.out.as_mut_ptr(), size, flags) != 0 {
                return None;
            }
            (self.lib.stream_info)(self.handle).as_ref()?
        };
        if info.sample_rate != RATE as c_int || info.channels != CHANNELS as c_int {
            return None;
        }
        let n = usize::try_from(info.frame_size)
            .ok()?
            .checked_mul(CHANNELS)?;
        self.out.get(..n)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: the handle came from `aacDecoder_Open` and is closed once.
        unsafe { (self.lib.close)(self.handle) }
    }
}
