//! Vanilla-compatible exclusive world-directory ownership.

use std::{
    fs::{self, File, OpenOptions},
    io::{Seek, SeekFrom, Write},
    path::PathBuf,
};

use super::atomic_file::{io_error, open_file_matches_path};
use bbb_server_types::save::{SaveError, SaveResult, WorldSavePaths};

const VANILLA_LOCK_MARKER: &[u8] = "☃".as_bytes();

#[derive(Debug)]
pub struct WorldSessionLock {
    file: Option<File>,
    path: PathBuf,
    #[cfg(unix)]
    unix_inode: Option<(u64, u64)>,
}

impl WorldSessionLock {
    /// Acquires `session.lock` exclusively (`DirectoryLock.java:22-27`).
    ///
    /// On Unix, OpenJDK implements `FileChannel.tryLock` with `fcntl(F_SETLK)`
    /// rather than `flock`, and Linux does not check conflicts between the two
    /// APIs; acquire a POSIX `fcntl(F_SETLK)` whole-file write lock so BBB and
    /// Vanilla exclude each other on the same world directory.
    pub fn acquire(paths: &WorldSavePaths) -> SaveResult<Self> {
        fs::create_dir_all(paths.root())
            .map_err(|source| io_error("creating world directory", paths.root(), source))?;
        let path = paths.session_lock();
        #[cfg(unix)]
        let mut lock = {
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

            let mut held = unix_lock::held_inodes()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(metadata) = existing_lock_metadata(&path)? {
                let inode = (metadata.dev(), metadata.ino());
                if held.contains(&inode) {
                    return Err(SaveError::Io {
                        operation: "acquiring world session lock",
                        path,
                        source: std::io::Error::new(
                            std::io::ErrorKind::WouldBlock,
                            "world session lock is already held by this process",
                        ),
                    });
                }
            }
            let mut options = OpenOptions::new();
            options
                .read(true)
                .write(true)
                .create(true)
                .custom_flags(libc::O_NOFOLLOW);
            let file = options
                .open(&path)
                .map_err(|source| io_error("opening world session lock", &path, source))?;
            if !open_file_matches_path(&file, &path) {
                return Err(SaveError::InvalidPath {
                    path,
                    detail: "world session lock changed or became a symbolic link while opening",
                });
            }
            let metadata = file
                .metadata()
                .map_err(|source| io_error("reading world session lock metadata", &path, source))?;
            let inode = (metadata.dev(), metadata.ino());
            if held.contains(&inode) {
                return Err(SaveError::Io {
                    operation: "acquiring world session lock",
                    path,
                    source: std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        "world session lock is already held by this process",
                    ),
                });
            }
            unix_lock::fcntl_setlk(&file, true).map_err(|source| SaveError::Io {
                operation: "acquiring world session lock",
                path: path.clone(),
                source,
            })?;
            held.insert(inode);
            drop(held);
            Self {
                file: Some(file),
                path: path.clone(),
                unix_inode: Some(inode),
            }
        };

        #[cfg(not(unix))]
        let mut lock = {
            let _ = existing_lock_metadata(&path)?;
            let mut options = OpenOptions::new();
            options.read(true).write(true).create(true);
            let file = options
                .open(&path)
                .map_err(|source| io_error("opening world session lock", &path, source))?;
            if !open_file_matches_path(&file, &path) {
                return Err(SaveError::InvalidPath {
                    path,
                    detail: "world session lock changed or became a symbolic link while opening",
                });
            }
            file.try_lock().map_err(|source| SaveError::Io {
                operation: "acquiring world session lock",
                path: path.clone(),
                source: source.into(),
            })?;
            Self {
                file: Some(file),
                path: path.clone(),
            }
        };

        let file = lock.file.as_mut().expect("acquired lock holds open file");
        file.seek(SeekFrom::Start(0))
            .map_err(|source| io_error("seeking world session lock", &path, source))?;
        file.write_all(VANILLA_LOCK_MARKER)
            .map_err(|source| io_error("writing world session lock", &path, source))?;
        file.set_len(VANILLA_LOCK_MARKER.len() as u64)
            .map_err(|source| io_error("truncating world session lock", &path, source))?;
        file.sync_all()
            .map_err(|source| io_error("syncing world session lock", &path, source))?;
        Ok(lock)
    }

    pub fn is_valid(&self) -> bool {
        let Some(file) = &self.file else {
            return false;
        };
        open_file_matches_path(file, &self.path)
    }

    pub fn release(mut self) -> SaveResult<()> {
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        #[cfg(unix)]
        {
            let inode = self.unix_inode.take();
            unix_lock::release_file(file, inode).map_err(|source| SaveError::Io {
                operation: "releasing world session lock",
                path: self.path.clone(),
                source,
            })
        }
        #[cfg(not(unix))]
        {
            file.unlock().map_err(|source| SaveError::Io {
                operation: "releasing world session lock",
                path: self.path.clone(),
                source,
            })
        }
    }
}

fn existing_lock_metadata(path: &std::path::Path) -> SaveResult<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(SaveError::InvalidPath {
            path: path.to_path_buf(),
            detail: "world session lock must not be a symbolic link",
        }),
        Ok(metadata) => Ok(Some(metadata)),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(io_error(
            "reading world session lock metadata",
            path,
            source,
        )),
    }
}

impl Drop for WorldSessionLock {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            #[cfg(unix)]
            {
                let inode = self.unix_inode.take();
                let _ = unix_lock::release_file(file, inode);
            }
            #[cfg(not(unix))]
            {
                let _ = file.unlock();
            }
        }
    }
}

#[cfg(unix)]
mod unix_lock {
    use std::{
        collections::HashSet,
        fs::File,
        io,
        os::fd::AsRawFd,
        sync::{Mutex, OnceLock, PoisonError},
    };

    static HELD_INODES: OnceLock<Mutex<HashSet<(u64, u64)>>> = OnceLock::new();

    pub(super) fn held_inodes() -> &'static Mutex<HashSet<(u64, u64)>> {
        HELD_INODES.get_or_init(|| Mutex::new(HashSet::new()))
    }

    /// Releases the `F_SETLK` lock and closes the descriptor while holding the
    /// in-process inode table so closing an old fd cannot race with and drop a
    /// fresh `F_SETLK` lock acquired on another thread.
    pub(super) fn release_file(file: File, inode: Option<(u64, u64)>) -> io::Result<()> {
        let mut held = held_inodes().lock().unwrap_or_else(PoisonError::into_inner);
        let result = fcntl_setlk(&file, false);
        drop(file);
        if let Some(inode) = inode {
            held.remove(&inode);
        }
        result
    }

    pub(super) fn fcntl_setlk(file: &File, exclusive: bool) -> io::Result<()> {
        let mut flock: libc::flock = unsafe { std::mem::zeroed() };
        flock.l_type = if exclusive {
            libc::F_WRLCK as _
        } else {
            libc::F_UNLCK as _
        };
        flock.l_whence = libc::SEEK_SET as _;
        flock.l_start = 0;
        flock.l_len = 0;
        loop {
            let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &flock) };
            if rc == 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if matches!(error.raw_os_error(), Some(libc::EACCES | libc::EAGAIN)) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "world session lock is already held",
                ));
            }
            return Err(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    use super::*;

    static NEXT_DIR: AtomicU64 = AtomicU64::new(1);

    fn paths() -> WorldSavePaths {
        WorldSavePaths::new(std::env::temp_dir().join(format!(
            "bbb-client-world-session-lock-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        )))
        .unwrap()
    }

    #[test]
    fn writes_vanilla_marker_and_excludes_a_second_owner() {
        let paths = paths();
        let lock = WorldSessionLock::acquire(&paths).unwrap();
        assert!(lock.is_valid());
        assert!(matches!(
            WorldSessionLock::acquire(&paths),
            Err(SaveError::Io {
                operation: "acquiring world session lock",
                ..
            })
        ));
        lock.release().unwrap();
        assert_eq!(fs::read(paths.session_lock()).unwrap(), VANILLA_LOCK_MARKER);
        let reacquired = WorldSessionLock::acquire(&paths).unwrap();
        assert!(reacquired.is_valid());
        reacquired.release().unwrap();
        fs::remove_dir_all(paths.root()).unwrap();
    }
}
