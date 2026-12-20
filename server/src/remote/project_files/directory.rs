//! Opens project children without following links or resolving a preview through a replaced folder.

use std::{fs::File, io, path::Path};

pub(super) use platform::Directory;

pub(super) struct Entry {
    pub name: String,
    pub directory: bool,
}

#[cfg(unix)]
mod platform {
    use rustix::fs::{open, openat, statat, AtFlags, Dir, FileType, Mode, OFlags};

    use super::*;

    pub(crate) struct Directory(File);

    // NONBLOCK prevents a FIFO substituted in place of a regular file from holding a worker.
    fn flags() -> OFlags {
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK
    }

    impl Directory {
        pub fn root(path: &Path) -> io::Result<Self> {
            let root = "/";
            // macOS exposes the physical /private/{tmp,var,etc} through system links.
            // Start there directly without granting any project path a link exception.
            #[cfg(target_os = "macos")]
            let root = if ["/var", "/tmp", "/etc"]
                .iter()
                .any(|prefix| path.starts_with(prefix))
            {
                "/private"
            } else {
                root
            };
            let mut fd = open(root, flags() | OFlags::DIRECTORY, Mode::empty())?;
            for part in path.components() {
                if let std::path::Component::Normal(name) = part {
                    fd = openat(&fd, name, flags() | OFlags::DIRECTORY, Mode::empty())?;
                }
            }
            Ok(Self(File::from(fd)))
        }

        pub fn child(&self, name: &str) -> io::Result<Self> {
            let fd = openat(&self.0, name, flags() | OFlags::DIRECTORY, Mode::empty())?;
            Ok(Self(File::from(fd)))
        }

        pub fn file(&self, name: &str) -> io::Result<File> {
            let file = File::from(openat(&self.0, name, flags(), Mode::empty())?);
            if !file.metadata()?.is_file() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Ok(file)
        }

        pub fn entries(&self) -> io::Result<impl Iterator<Item = io::Result<Option<Entry>>> + '_> {
            Ok(Dir::read_from(&self.0)?.map(|entry| {
                let entry = entry?;
                let Ok(name) = entry.file_name().to_str() else {
                    return Ok(None);
                };
                if matches!(name, "." | "..") {
                    return Ok(None);
                }
                let kind = match entry.file_type() {
                    FileType::Unknown => FileType::from_raw_mode(
                        statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode,
                    ),
                    kind => kind,
                };
                let directory = match kind {
                    FileType::Directory => true,
                    FileType::RegularFile => false,
                    _ => return Ok(None),
                };
                Ok(Some(Entry {
                    name: name.to_owned(),
                    directory,
                }))
            }))
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::{
        fs::{self, OpenOptions},
        os::windows::fs::{MetadataExt, OpenOptionsExt},
        path::{Component, PathBuf, Prefix},
    };

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    use super::*;

    pub(crate) struct Directory {
        path: PathBuf,
        _handles: Vec<File>,
    }

    // Deny delete sharing while walking a folder so another process cannot rename it
    // and install a junction between our check and the next open.
    fn open(path: &Path, directory: bool) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let meta = file.metadata()?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (directory && !meta.is_dir())
            || (!directory && !meta.is_file())
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(file)
    }

    impl Directory {
        pub fn root(path: &Path) -> io::Result<Self> {
            if !matches!(path.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let mut absolute = PathBuf::new();
            let mut handles = Vec::new();
            for part in path.components() {
                absolute.push(part);
                if matches!(part, Component::Normal(_)) {
                    handles.push(open(&absolute, true)?);
                }
            }
            Ok(Self {
                path: absolute,
                _handles: handles,
            })
        }

        pub fn child(&self, name: &str) -> io::Result<Self> {
            let path = self.path.join(name);
            let handle = open(&path, true)?;
            Ok(Self {
                path,
                _handles: vec![handle],
            })
        }

        pub fn file(&self, name: &str) -> io::Result<File> {
            open(&self.path.join(name), false)
        }

        pub fn entries(&self) -> io::Result<impl Iterator<Item = io::Result<Option<Entry>>> + '_> {
            Ok(fs::read_dir(&self.path)?.map(|entry| {
                let entry = entry?;
                let Ok(name) = entry.file_name().into_string() else {
                    return Ok(None);
                };
                let metadata = entry.metadata()?;
                if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                    || !(metadata.is_file() || metadata.is_dir())
                {
                    return Ok(None);
                }
                Ok(Some(Entry {
                    name,
                    directory: metadata.is_dir(),
                }))
            }))
        }
    }
}
