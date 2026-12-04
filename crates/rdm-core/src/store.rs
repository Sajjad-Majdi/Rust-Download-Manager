use std::path::{Path, PathBuf};

use serde::{Serialize, de::DeserializeOwned};

/// Saves engine state as small JSON files. Writes go to a temp file first and
/// are then renamed over the old file, so a crash never leaves half a file.
#[derive(Debug, Clone)]
pub(crate) struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> std::io::Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(Store { dir })
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    pub fn load<T: DeserializeOwned>(&self, name: &str) -> Option<T> {
        let p = self.path(name);
        let bytes = std::fs::read(&p).ok()?;
        match serde_json::from_slice(&bytes) {
            Ok(v) => Some(v),
            Err(_) => {
                // Keep the broken file for inspection, start fresh.
                let _ = std::fs::rename(&p, p.with_extension("broken.json"));
                None
            }
        }
    }

    pub fn save<T: Serialize>(&self, name: &str, value: &T) -> std::io::Result<()> {
        let data = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
        write_atomic(&self.path(name), &data)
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
