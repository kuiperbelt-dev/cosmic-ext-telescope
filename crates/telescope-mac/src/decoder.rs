//! The HEVC decoder library (`telescope-hevc`), opened at run time. The app runs without it, and
//! without FFmpeg.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use libloading::Library;
use telescope_session::{Layout, Plane, Planes};

/// Must match `telescope_hevc_version`.
const VERSION: u32 = 1;
const FILE: &str = "libtelescope_hevc.so";
const INSTALLED: &str = "/usr/lib/cosmic-ext-telescope";
/// The versions of FFmpeg's libavcodec that a package can carry a library for, newest first. Only the one for the
/// system's own FFmpeg loads.
const FFMPEG: [u32; 3] = [62, 61, 60];
/// No picture is wider or taller.
const MOST_SIDE: u32 = 8192;

#[repr(C)]
struct CPicture {
    pts: i64,
    width: u32,
    height: u32,
    chroma_width: u32,
    chroma_height: u32,
    layout: u32,
    damaged: u32,
    planes: [*const u8; 3],
    strides: [u32; 3],
    frame: *mut c_void,
}

struct Functions {
    open: unsafe extern "C" fn(u32, u32) -> *mut c_void,
    feed: unsafe extern "C" fn(*mut c_void, *const u8, usize, i64, u32) -> u32,
    take: unsafe extern "C" fn(*mut c_void, *mut CPicture) -> u32,
    release: unsafe extern "C" fn(*mut c_void),
    close: unsafe extern "C" fn(*mut c_void),
    /// Keeps the functions above loaded.
    _library: Library,
}

fn places() -> Vec<PathBuf> {
    let mut places = Vec::new();
    // A build that is being worked on finds the library next to the program.
    if cfg!(debug_assertions)
        && let Ok(program) = std::env::current_exe()
    {
        let folders = program.ancestors().skip(1).take(2);
        places.extend(folders.map(|folder| folder.join(FILE)));
    }
    let installed = PathBuf::from(INSTALLED);
    places.push(installed.join(FILE));
    places.extend(FFMPEG.map(|version| installed.join(format!("libtelescope_hevc-{version}.so"))));
    places
}

fn load(path: &PathBuf) -> Result<Functions, String> {
    // SAFETY: our own library, from the program's folder or the system's.
    unsafe {
        let library = Library::new(path).map_err(|e| e.to_string())?;
        let version: unsafe extern "C" fn() -> u32 = *library
            .get(b"telescope_hevc_version\0")
            .map_err(|e| e.to_string())?;
        let found = version();
        if found != VERSION {
            return Err(format!(
                "version {found} of the decoder, {VERSION} is needed"
            ));
        }
        macro_rules! symbol {
            ($name:literal) => {
                *library.get($name).map_err(|e| e.to_string())?
            };
        }
        Ok(Functions {
            open: symbol!(b"telescope_hevc_open\0"),
            feed: symbol!(b"telescope_hevc_feed\0"),
            take: symbol!(b"telescope_hevc_take\0"),
            release: symbol!(b"telescope_hevc_release\0"),
            close: symbol!(b"telescope_hevc_close\0"),
            _library: library,
        })
    }
}

fn functions() -> Result<&'static Functions, &'static str> {
    static LOADED: OnceLock<Result<Functions, String>> = OnceLock::new();
    LOADED
        .get_or_init(|| {
            let mut why = String::from("the decoder library is not installed");
            for path in places().iter().filter(|p| p.is_file()) {
                match load(path) {
                    Ok(functions) => return Ok(functions),
                    Err(error) => why = error,
                }
            }
            Err(why)
        })
        .as_ref()
        .map_err(String::as_str)
}

/// Whether pictures of the fast mode can be decoded here; the reason when not.
pub fn available() -> Result<(), &'static str> {
    functions()?;
    // The library loads with any FFmpeg of its version; a build of it without HEVC does not open.
    Decoder::open(Backend::Software)
        .map(drop)
        .ok_or("FFmpeg here cannot decode HEVC")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Cuda = 1,
    Vaapi = 2,
    Software = 3,
}

pub const BACKENDS: [Backend; 3] = [Backend::Cuda, Backend::Vaapi, Backend::Software];

/// Hardware backends that could not show a stream, as `1 << Backend`. Kept for the process, so
/// that reconnects do not spend a keyframe on each.
static BROKEN: AtomicU8 = AtomicU8::new(0);

/// Threads for software decoding. Apple's stream allows splitting a picture by rows; more threads
/// than this no longer help with its small tiles.
const THREADS: u32 = 4;

pub struct Decoder {
    functions: &'static Functions,
    handle: *mut c_void,
    pub backend: Backend,
}

// SAFETY: the handle is owned here and used only through &mut self.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn open(backend: Backend) -> Option<Decoder> {
        let functions = functions().ok()?;
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
        // SAFETY: no pointers go in.
        let handle = unsafe { (functions.open)(backend as u32, threads.min(THREADS)) };
        (!handle.is_null()).then_some(Decoder {
            functions,
            handle,
            backend,
        })
    }

    /// The first backend that opens, starting at `from`, without those that failed before.
    pub fn open_first(from: Backend) -> Option<Decoder> {
        let broken = BROKEN.load(Ordering::Relaxed);
        BACKENDS
            .into_iter()
            .filter(|&b| b as u32 >= from as u32)
            .filter(|&b| b == Backend::Software || broken & (1 << b as u8) == 0)
            .find_map(Decoder::open)
    }

    pub fn remember_broken(&self) {
        if self.backend != Backend::Software {
            BROKEN.fetch_or(1 << self.backend as u8, Ordering::Relaxed);
        }
    }

    /// Decodes one access unit. The first of the answer: it was accepted. The second: this backend
    /// cannot show the stream.
    pub fn feed(&mut self, annexb: &[u8], pts: i64, lenient: bool) -> (bool, bool) {
        // SAFETY: the handle is open and the slice is readable for its length.
        let flags = unsafe {
            (self.functions.feed)(
                self.handle,
                annexb.as_ptr(),
                annexb.len(),
                pts,
                u32::from(lenient),
            )
        };
        (flags & 1 == 0, flags & 2 != 0)
    }

    pub fn take(&mut self) -> Option<Frame> {
        let mut picture = std::mem::MaybeUninit::<CPicture>::uninit();
        // SAFETY: the handle is open, and the picture is read only after a 1.
        let picture = unsafe {
            if (self.functions.take)(self.handle, picture.as_mut_ptr()) != 1 {
                return None;
            }
            picture.assume_init()
        };
        let frame = Frame {
            functions: self.functions,
            picture,
        };
        frame.sound().then_some(frame)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: the handle is open and not used again.
        unsafe { (self.functions.close)(self.handle) }
    }
}

/// A decoded picture, in the memory the decoder put it in.
pub struct Frame {
    functions: &'static Functions,
    picture: CPicture,
}

// SAFETY: the memory is not written after decoding, and releasing it works from any thread.
unsafe impl Send for Frame {}
// SAFETY: as above.
unsafe impl Sync for Frame {}

impl Frame {
    pub fn pts(&self) -> i64 {
        self.picture.pts
    }

    pub fn damaged(&self) -> bool {
        self.picture.damaged != 0
    }

    pub fn size(&self) -> (u32, u32) {
        (self.picture.width, self.picture.height)
    }

    fn layout_of(&self) -> Layout {
        match self.picture.layout {
            0 => Layout::Planar,
            1 => Layout::SemiPlanar,
            _ => Layout::Vuyx,
        }
    }

    fn planes(&self) -> usize {
        match self.layout_of() {
            Layout::Planar => 3,
            Layout::SemiPlanar => 2,
            Layout::Vuyx => 1,
        }
    }

    /// Plane `i`'s size in texels and the bytes of one texel.
    fn shape(&self, i: usize) -> (u32, u32, u32) {
        let p = &self.picture;
        match (self.layout_of(), i) {
            (Layout::Vuyx, _) => (p.width, p.height, 4),
            (_, 0) => (p.width, p.height, 1),
            (Layout::SemiPlanar, _) => (p.chroma_width, p.chroma_height, 2),
            _ => (p.chroma_width, p.chroma_height, 1),
        }
    }

    fn sound(&self) -> bool {
        (0..self.planes()).all(|i| {
            let (w, h, texel) = self.shape(i);
            (1..=MOST_SIDE).contains(&w)
                && (1..=MOST_SIDE).contains(&h)
                && !self.picture.planes[i].is_null()
                && self.picture.strides[i] >= w * texel
        })
    }
}

impl Planes for Frame {
    fn layout(&self) -> Layout {
        self.layout_of()
    }

    fn plane(&self, i: usize) -> Option<Plane<'_>> {
        if i >= self.planes() {
            return None;
        }
        let (width, height, texel) = self.shape(i);
        let stride = self.picture.strides[i];
        let length = (height - 1) as usize * stride as usize + (width * texel) as usize;
        // SAFETY: checked in `sound`; the decoder's rows are this long and this far apart.
        let data = unsafe { std::slice::from_raw_parts(self.picture.planes[i], length) };
        Some(Plane {
            data,
            stride,
            width,
            height,
        })
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: released once.
        unsafe { (self.functions.release)(self.picture.frame) }
    }
}
