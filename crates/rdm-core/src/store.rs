use std::path::{Path, PathBuf};

use serde::{Serialize, de::DeserializeOwned};

/// Saves engine state as small JSON files. Writes go to a temp file first and
/// are then renamed over the old file, so a crash never leaves half a file.
#[derive(Debug, Clone)]
pub(crate) struct Store {
    dir: PathBuf,
}

/// What reading a saved file gave.
pub(crate) enum Read {
    /// No such file (first start).
    Missing,
    Bytes(Vec<u8>),
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> std::io::Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(Store { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Reads a file. Any error other than "not there" is returned, so the
    /// caller never mistakes a locked or unreadable file for an empty list.
    pub fn read(&self, name: &str) -> std::io::Result<Read> {
        match std::fs::read(self.path(name)) {
            Ok(b) => Ok(Read::Bytes(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Read::Missing),
            Err(e) => Err(e),
        }
    }

    /// Settings-style load: a broken file is kept aside and defaults are used.
    pub fn load<T: DeserializeOwned>(&self, name: &str) -> Option<T> {
        let p = self.path(name);
        let bytes = std::fs::read(&p).ok()?;
        match serde_json::from_slice(&bytes) {
            Ok(v) => Some(v),
            Err(_) => {
                self.keep_broken(name, &bytes);
                None
            }
        }
    }

    /// Keeps a copy of a file that could not be read, with a time stamp, so
    /// nothing is ever thrown away.
    pub fn keep_broken(&self, name: &str, bytes: &[u8]) {
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let stem = name.trim_end_matches(".json");
        let _ = std::fs::write(self.path(&format!("{stem}.broken-{stamp}.json")), bytes);
    }

    pub fn save<T: Serialize>(&self, name: &str, value: &T) -> std::io::Result<()> {
        let data = serde_json::to_vec(value).map_err(std::io::Error::other)?;
        write_atomic(&self.path(name), &data)
    }

    /// Copies a good file to `<name>.bak` (done once per start).
    pub fn backup(&self, name: &str) {
        let p = self.path(name);
        if p.exists() {
            let _ = std::fs::copy(&p, p.with_extension("json.bak"));
        }
    }

    pub fn read_backup(&self, name: &str) -> Option<Vec<u8>> {
        std::fs::read(self.path(name).with_extension("json.bak")).ok()
    }
}

pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}
