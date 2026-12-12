//! Canonical path validation that keeps indexing inside an allowed source root.

use std::path::{Path, PathBuf};

use crate::{Error, Result};

pub fn canonical_source_root(path: &Path) -> Result<PathBuf> {
    if !path.exists() {
        return Err(Error::SourceMissing(path.to_path_buf()));
    }
    if !path.is_dir() {
        return Err(Error::SourceNotDirectory(path.to_path_buf()));
    }
    path.canonicalize().map_err(|error| Error::io(path, error))
}

/// Reads a discovered file again under the same root and size policy, even for a warm index.
#[derive(Clone, Copy)]
pub(crate) struct SourceReader<'a> {
    pub root: &'a Path,
    pub max_bytes: u64,
}

impl SourceReader<'_> {
    pub fn read(self, relative: &Path) -> Result<Vec<u8>> {
        use std::io::Read;

        let path = self.root.join(relative);
        let canonical = path
            .canonicalize()
            .map_err(|error| Error::io(&path, error))?;
        if !canonical.starts_with(self.root) {
            return Err(Error::UnsafePath(path));
        }
        let metadata = canonical
            .metadata()
            .map_err(|error| Error::io(&path, error))?;
        if !metadata.is_file() {
            return Err(Error::InvalidRequest(format!(
                "not a regular source file: {}",
                path.display()
            )));
        }
        let too_large = || {
            Error::InvalidRequest(format!(
                "source file exceeds {} bytes: {}",
                self.max_bytes,
                path.display()
            ))
        };
        if metadata.len() > self.max_bytes {
            return Err(too_large());
        }
        let file = std::fs::File::open(&canonical).map_err(|error| Error::io(&path, error))?;
        if canonical
            .canonicalize()
            .map_err(|error| Error::io(&path, error))?
            != canonical
        {
            return Err(Error::UnsafePath(path));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let opened = file.metadata().map_err(|error| Error::io(&path, error))?;
            if (opened.dev(), opened.ino()) != (metadata.dev(), metadata.ino()) {
                return Err(Error::UnsafePath(path));
            }
        }
        let mut bytes = Vec::new();
        file.take(self.max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| Error::io(&path, error))?;
        if bytes.len() as u64 > self.max_bytes {
            return Err(too_large());
        }
        Ok(bytes)
    }

    pub fn text(self, relative: &str) -> Result<String> {
        let bytes = self.read(Path::new(relative))?;
        Ok(match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
        })
    }
}
