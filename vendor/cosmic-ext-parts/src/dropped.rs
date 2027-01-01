//! What was dragged onto a window from another program: files of the file manager, a picture from a browser, or text.
//!
//! A drop target asks for [`formats`] and hands what arrives to [`read`]. The toolkit reads one format per drop and
//! picks it by the order of that list, before anything has been read.
//!
//! A browser of the Chromium kind hands a dragged picture over as `application/octet-stream;name="..."`, a format
//! whose name changes with the file. Asking for it takes the app's copy of `smithay-clipboard` that matches `;*`.

use std::borrow::Cow;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

/// A file the browser hands over with its name.
const NAMED: &str = "application/octet-stream;*";
const URI_LIST: &str = "text/uri-list";
/// The format to add to [`formats`] where dropped text is wanted.
pub const TEXT: &str = "text/plain;charset=utf-8";
const IMAGES: [&str; 5] = [
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/gif",
    "image/bmp",
];

/// The most a dropped file or picture may hold.
pub const MAX_BYTES: usize = 100 << 20;

/// The formats a drop target asks for, the most wanted first. The file manager offers only the list of files; a
/// browser that offers a list too means web addresses by it, so the picture itself comes before the list.
pub fn formats() -> Vec<Cow<'static, str>> {
    [NAMED]
        .into_iter()
        .chain(IMAGES)
        .chain([URI_LIST])
        .map(Cow::Borrowed)
        .collect()
}

/// What a drop holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dropped {
    /// Files on this computer that exist.
    Files(Vec<PathBuf>),
    /// A file's contents. `stem` is the name it came with, safe to use in a folder, without its ending; `ext` is what
    /// the contents are.
    File {
        stem: Option<String>,
        ext: &'static str,
        bytes: Vec<u8>,
    },
    Text(String),
}

/// What arrived as the format `mime`. `None`: nothing that can be used, such as a web address, which is never
/// fetched.
pub fn read(mime: &str, bytes: Vec<u8>) -> Option<Dropped> {
    if mime == URI_LIST {
        let mut paths = paths_of_uri_list(&bytes);
        paths.retain(|p| p.exists());
        return (!paths.is_empty()).then_some(Dropped::Files(paths));
    }
    if mime == TEXT {
        return String::from_utf8(bytes)
            .ok()
            .filter(|t| !t.is_empty())
            .map(Dropped::Text);
    }
    let name = mime.strip_prefix("application/octet-stream;name=");
    if name.is_none() && !IMAGES.contains(&mime) || bytes.len() > MAX_BYTES {
        return None;
    }
    let ext = kind(&bytes)?;
    let stem =
        name.and_then(|n| safe_name(n.trim_matches('"')))
            .map(|n| match n.rsplit_once('.') {
                Some((stem, _)) if !stem.is_empty() => stem.to_string(),
                _ => n,
            });
    Some(Dropped::File { stem, ext, bytes })
}

/// The ending that fits the contents, for the pictures and documents the apps take.
fn kind(b: &[u8]) -> Option<&'static str> {
    match b {
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [b'G', b'I', b'F', b'8', ..] => Some("gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("webp"),
        [b'B', b'M', ..] => Some("bmp"),
        [b'%', b'P', b'D', b'F', b'-', ..] => Some("pdf"),
        _ => None,
    }
}

/// The last part of a name a stranger chose, as a file name: no folders, no control characters, no leading dots, at
/// most 120 bytes. `None` where nothing is left.
pub fn safe_name(name: &str) -> Option<String> {
    let last = name.rsplit(['/', '\\']).next()?;
    let clean: String = last.chars().filter(|c| !c.is_control()).collect();
    let mut clean = clean
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end();
    while clean.len() > 120 {
        let mut chars = clean.chars();
        chars.next_back();
        clean = chars.as_str();
    }
    (!clean.is_empty()).then(|| clean.to_string())
}

/// Writes a new file into `folder`, named after `stem` (else "Picture") with a number where the name is taken. No
/// file is ever written over.
pub fn save(folder: &Path, stem: Option<&str>, ext: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let stem = stem
        .and_then(safe_name)
        .unwrap_or_else(|| "Picture".to_string());
    for n in 0.. {
        let name = if n == 0 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem} ({n}).{ext}")
        };
        let path = folder.join(name);
        match fs::File::create_new(&path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes) {
                    let _ = fs::remove_file(&path);
                    return Err(e);
                }
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!("the numbers do not end")
}

/// The files a `text/uri-list` names, as paths.
pub fn paths_of_uri_list(data: &[u8]) -> Vec<PathBuf> {
    String::from_utf8_lossy(data)
        .lines()
        .filter_map(|l| l.trim().strip_prefix("file://"))
        .map(|p| percent_decode(p.strip_prefix("localhost").unwrap_or(p)))
        .collect()
}

fn percent_decode(s: &str) -> PathBuf {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |x: u8| (x as char).to_digit(16);
        match (
            b[i],
            b.get(i + 1).and_then(|c| hex(*c)),
            b.get(i + 2).and_then(|c| hex(*c)),
        ) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, _, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    OsString::from_vec(out).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hostile_name_never_leaves_the_folder_or_writes_over_a_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("x.png"), "mine").unwrap();
        for (offered, saved) in [
            ("../../.bashrc", "bashrc.png"),
            ("/etc/x", "x (1).png"),
            ("", "Picture.png"),
            ("..", "Picture (1).png"),
        ] {
            let mime = format!("application/octet-stream;name=\"{offered}\"");
            let Some(Dropped::File { stem, ext, bytes }) = read(&mime, b"\x89PNG".to_vec()) else {
                panic!("not taken as a picture: {offered}");
            };
            let path = save(dir.path(), stem.as_deref(), ext, &bytes).unwrap();
            assert_eq!(path, dir.path().join(saved));
        }
        assert_eq!(
            fs::read_to_string(dir.path().join("x.png")).unwrap(),
            "mine"
        );
    }
}
