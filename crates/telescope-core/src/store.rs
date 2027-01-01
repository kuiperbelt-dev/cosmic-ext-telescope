//! The settings file, `computers.ron`, and the folders beside it.
//!
//! Several copies of the app may run. A change reads the file, changes it and writes it anew while holding
//! a lock, so that no window writes over another's change.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::computers::{Computers, Id, VERSION};

const FOLDER: &str = "cosmic-ext-telescope";
const FILE: &str = "computers.ron";

#[derive(Debug)]
pub enum StoreError {
    /// A newer version of the app wrote the file. It is left alone.
    Newer,
    Io(io::Error),
}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        StoreError::Io(error)
    }
}

#[derive(Clone, Debug)]
pub struct Store {
    config: PathBuf,
    pub(crate) cache: PathBuf,
}

impl Store {
    pub fn new(config: impl Into<PathBuf>, cache: impl Into<PathBuf>) -> Store {
        Store {
            config: config.into(),
            cache: cache.into(),
        }
    }

    /// The person's own folders.
    pub fn user() -> Option<Store> {
        let dir = |variable: &str, fallback: &str| {
            std::env::var_os(variable)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(fallback)))
                .map(|p| p.join(FOLDER))
        };
        Some(Store::new(
            dir("XDG_CONFIG_HOME", ".config")?,
            dir("XDG_CACHE_HOME", ".cache")?,
        ))
    }

    pub fn load(&self) -> Result<Computers, StoreError> {
        let _lock = self.lock()?;
        self.read()
    }

    /// Changes the file as it is now and gives back what was written.
    pub fn update(&self, change: impl FnOnce(&mut Computers)) -> Result<Computers, StoreError> {
        let _lock = self.lock()?;
        let mut computers = self.read()?;
        change(&mut computers);
        self.write(&computers)?;
        Ok(computers)
    }

    /// Held until the file is dropped.
    pub(crate) fn lock(&self) -> io::Result<File> {
        private_folder(&self.config)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(self.config.join("lock"))?;
        file.lock()?;
        Ok(file)
    }

    /// Only with the lock held.
    pub(crate) fn read(&self) -> Result<Computers, StoreError> {
        let path = self.config.join(FILE);
        let text = match fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Computers::default()),
            Err(_) => None,
        };
        if let Some(text) = text {
            #[derive(Deserialize)]
            struct Version {
                version: u32,
            }
            if ron::from_str::<Version>(&text).is_ok_and(|v| v.version > VERSION) {
                return Err(StoreError::Newer);
            }
            if let Ok(computers) = ron::from_str::<Computers>(&text)
                && computers.list.iter().all(|c| c.id.is_valid())
            {
                return Ok(computers);
            }
        }
        Ok(Computers {
            set_aside: Some(set_aside(&path)?),
            ..Computers::default()
        })
    }

    fn write(&self, computers: &Computers) -> Result<(), StoreError> {
        let text = ron::ser::to_string_pretty(computers, ron::ser::PrettyConfig::default())
            .map_err(io::Error::other)?;
        write_private(&self.config.join(FILE), text.as_bytes())?;
        Ok(())
    }

    /// Forgets a computer and its picture. Its password is the keyring's: see [`crate::secrets`].
    pub fn remove(&self, id: &Id) -> Result<Computers, StoreError> {
        let computers = self.update(|c| c.list.retain(|computer| computer.id != *id))?;
        self.remove_picture(id)?;
        Ok(computers)
    }
}

pub(crate) fn private_folder(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// Writes a file only the person can read, through a new file renamed over the old one.
pub(crate) fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut new = path.as_os_str().to_owned();
    new.push(".new");
    let new = PathBuf::from(new);
    // A left-over file keeps its old permissions.
    match fs::remove_file(&new) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&new)?;
    file.write_all(contents)?;
    file.sync_all()?;
    fs::rename(&new, path)
}

/// Moves a file that cannot be read out of the way, under a name that is free.
fn set_aside(path: &Path) -> io::Result<PathBuf> {
    for n in 1..1000 {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".unreadable-{n}"));
        let target = PathBuf::from(name);
        if !target.try_exists()? {
            fs::rename(path, &target)?;
            return Ok(target);
        }
    }
    Err(io::Error::other("too many unreadable files"))
}
