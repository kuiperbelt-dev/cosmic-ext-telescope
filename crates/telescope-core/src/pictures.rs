//! The last picture of each computer, small, in the cache folder.

use std::fs;
use std::io;
use std::path::PathBuf;

use telescope_session::Picture;

use crate::computers::Id;
use crate::store::{Store, StoreError, private_folder, write_private};

/// The widest a saved picture is.
const WIDTH: u32 = 480;

impl Store {
    fn pictures(&self) -> PathBuf {
        self.cache.join("pictures")
    }

    fn picture_file(&self, id: &Id) -> PathBuf {
        self.pictures().join(format!("{}.png", id.as_str()))
    }

    /// The saved PNG of a computer, if there is one.
    pub fn picture(&self, id: &Id) -> Option<PathBuf> {
        Some(self.picture_file(id)).filter(|p| p.is_file())
    }

    /// Saves a small copy. Nothing happens when pictures are off or the computer is not saved.
    ///
    /// Takes the picture by itself: copy it out of the session's [`telescope_session::Screen`] first.
    pub fn save_picture(&self, id: &Id, picture: &Picture) -> Result<(), StoreError> {
        let Some(png) = small_png(picture)? else {
            return Ok(());
        };
        let _lock = self.lock()?;
        let computers = self.read()?;
        if computers.keeps_pictures() && computers.get(id).is_some() {
            private_folder(&self.pictures())?;
            write_private(&self.picture_file(id), &png)?;
        }
        Ok(())
    }

    /// Turns saved pictures on or off. Off removes them.
    pub fn keep_pictures(&self, keep: bool) -> Result<(), StoreError> {
        self.update(|c| c.keep_pictures = keep)?;
        if !keep {
            let _lock = self.lock()?;
            match fs::remove_dir_all(self.pictures()) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn remove_picture(&self, id: &Id) -> io::Result<()> {
        match fs::remove_file(self.picture_file(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// The picture as a PNG no wider than [`WIDTH`], each pixel the mean of those it stands for. `None`
/// when there is no picture yet, or only black, as while the computer turns itself off.
fn small_png(picture: &Picture) -> io::Result<Option<Vec<u8>>> {
    let (width, height) = (picture.width as usize, picture.height as usize);
    if !picture.has_pixels() {
        return Ok(None);
    }
    let step = width.div_ceil(WIDTH as usize);
    let (small_width, small_height) = ((width / step).max(1), (height / step).max(1));
    let mut rgb = Vec::with_capacity(small_width * small_height * 3);
    for y in 0..small_height {
        for x in 0..small_width {
            let mut sum = [0usize; 3];
            let mut count = 0;
            for row in y * step..((y + 1) * step).min(height) {
                for column in x * step..((x + 1) * step).min(width) {
                    let pixel = picture.rgb(column as u32, row as u32);
                    for (sum, value) in sum.iter_mut().zip(pixel) {
                        *sum += usize::from(value);
                    }
                    count += 1;
                }
            }
            rgb.extend(sum.map(|s| (s / count.max(1)) as u8));
        }
    }
    if rgb.iter().all(|v| *v == 0) {
        return Ok(None);
    }
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, small_width as u32, small_height as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    writer.write_image_data(&rgb).map_err(io::Error::other)?;
    writer.finish().map_err(io::Error::other)?;
    Ok(Some(png))
}
