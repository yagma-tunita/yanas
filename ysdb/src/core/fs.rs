use crate::core::error::{Err, ErrCode};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub trait FileOps: Send + Sync {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, Err>;
    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), Err>;
    fn append(&mut self, data: &[u8]) -> Result<(), Err>;
    fn sync(&mut self) -> Result<(), Err>;
    fn len(&self) -> Result<u64, Err>;
    fn is_empty(&self) -> Result<bool, Err> {
        Ok(self.len()? == 0)
    }
    fn truncate(&mut self, len: u64) -> Result<(), Err>;
    fn try_lock(&mut self) -> Result<bool, Err>;
    fn try_lock_shared(&mut self) -> Result<bool, Err> {
        self.try_lock()
    }
    fn unlock(&mut self) -> Result<(), Err>;
}

pub trait FileSystem: Send + Sync {
    fn open_rw(&self, path: &Path) -> Result<Box<dyn FileOps>, Err>;
    fn open_read(&self, path: &Path) -> Result<Box<dyn FileOps>, Err>;
    fn create_new(&self, path: &Path) -> Result<Box<dyn FileOps>, Err>;
    fn rename_replace(&self, from: &Path, to: &Path) -> Result<(), Err>;
    fn remove_file(&self, path: &Path) -> Result<(), Err>;
    fn exists(&self, path: &Path) -> bool;
    fn list_dir(&self, dir: &Path) -> Result<Vec<String>, Err>;
    fn read_all(&self, path: &Path) -> Result<Vec<u8>, Err>;
    /// Best-effort directory fsync after creating, renaming or removing files.
    /// Platforms without directory fsync semantics keep the default no-op.
    fn sync_dir(&self, _dir: &Path) -> Result<(), Err> {
        Ok(())
    }
}

fn io_err(context: &str, e: std::io::Error) -> Err {
    Err::new(ErrCode::Io, format!("{context}: {e}"))
}

struct StdFile {
    file: Mutex<File>,
}

impl FileOps for StdFile {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, Err> {
        let mut file = self.file.lock().unwrap();
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| io_err("seek", e))?;
        file.read(buf).map_err(|e| io_err("read", e))
    }

    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), Err> {
        let mut file = self.file.lock().unwrap();
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| io_err("seek", e))?;
        file.write_all(data).map_err(|e| io_err("write", e))
    }

    fn append(&mut self, data: &[u8]) -> Result<(), Err> {
        let mut file = self.file.lock().unwrap();
        file.seek(SeekFrom::End(0))
            .map_err(|e| io_err("seek end", e))?;
        file.write_all(data).map_err(|e| io_err("append", e))
    }

    fn sync(&mut self) -> Result<(), Err> {
        self.file
            .lock()
            .unwrap()
            .sync_all()
            .map_err(|e| io_err("sync", e))
    }

    fn len(&self) -> Result<u64, Err> {
        self.file
            .lock()
            .unwrap()
            .metadata()
            .map(|m| m.len())
            .map_err(|e| io_err("metadata", e))
    }

    fn truncate(&mut self, len: u64) -> Result<(), Err> {
        let file = self.file.lock().unwrap();
        file.set_len(len).map_err(|e| io_err("truncate", e))?;
        file.sync_all()
            .map_err(|e| io_err("sync after truncate", e))
    }

    fn try_lock(&mut self) -> Result<bool, Err> {
        let file = self.file.lock().unwrap();
        match file.try_lock() {
            Ok(()) => Ok(true),
            Err(std::fs::TryLockError::WouldBlock) => Ok(false),
            Err(std::fs::TryLockError::Error(e)) => Err(io_err("lock", e)),
        }
    }

    fn try_lock_shared(&mut self) -> Result<bool, Err> {
        let file = self.file.lock().unwrap();
        match file.try_lock_shared() {
            Ok(()) => Ok(true),
            Err(std::fs::TryLockError::WouldBlock) => Ok(false),
            Err(std::fs::TryLockError::Error(e)) => Err(io_err("shared lock", e)),
        }
    }

    fn unlock(&mut self) -> Result<(), Err> {
        self.file
            .lock()
            .unwrap()
            .unlock()
            .map_err(|e| io_err("unlock", e))
    }
}

#[derive(Debug, Default, Clone)]
pub struct StdFs;

impl StdFs {
    pub fn new() -> Self {
        Self
    }

    fn open(
        path: &Path,
        read: bool,
        write: bool,
        create: bool,
        create_new: bool,
    ) -> Result<File, Err> {
        OpenOptions::new()
            .read(read)
            .write(write)
            .create(create)
            .create_new(create_new)
            .open(path)
            .map_err(|e| io_err(&format!("open '{}'", path.display()), e))
    }
}

impl FileSystem for StdFs {
    fn open_rw(&self, path: &Path) -> Result<Box<dyn FileOps>, Err> {
        Ok(Box::new(StdFile {
            file: Mutex::new(Self::open(path, true, true, true, false)?),
        }))
    }

    fn open_read(&self, path: &Path) -> Result<Box<dyn FileOps>, Err> {
        Ok(Box::new(StdFile {
            file: Mutex::new(Self::open(path, true, false, false, false)?),
        }))
    }

    fn create_new(&self, path: &Path) -> Result<Box<dyn FileOps>, Err> {
        Ok(Box::new(StdFile {
            file: Mutex::new(Self::open(path, true, true, false, true)?),
        }))
    }

    fn rename_replace(&self, from: &Path, to: &Path) -> Result<(), Err> {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            unsafe extern "system" {
                fn MoveFileExW(
                    lp_existing_file_name: *const u16,
                    lp_new_file_name: *const u16,
                    dw_flags: u32,
                ) -> i32;
            }
            const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
            const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
            let from_w: Vec<u16> = from
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let to_w: Vec<u16> = to
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let ok = unsafe {
                MoveFileExW(
                    from_w.as_ptr(),
                    to_w.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if ok == 0 {
                return Err(io_err(
                    &format!("rename '{}' -> '{}'", from.display(), to.display()),
                    std::io::Error::last_os_error(),
                ));
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            std::fs::rename(from, to).map_err(|e| {
                io_err(
                    &format!("rename '{}' -> '{}'", from.display(), to.display()),
                    e,
                )
            })
        }
    }

    fn remove_file(&self, path: &Path) -> Result<(), Err> {
        std::fs::remove_file(path).map_err(|e| io_err(&format!("remove '{}'", path.display()), e))
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn list_dir(&self, dir: &Path) -> Result<Vec<String>, Err> {
        let mut names = Vec::new();
        let entries =
            std::fs::read_dir(dir).map_err(|e| io_err(&format!("list '{}'", dir.display()), e))?;
        for entry in entries {
            let entry = entry.map_err(|e| io_err("dir entry", e))?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }

    fn read_all(&self, path: &Path) -> Result<Vec<u8>, Err> {
        std::fs::read(path).map_err(|e| io_err(&format!("read '{}'", path.display()), e))
    }

    #[cfg(unix)]
    fn sync_dir(&self, dir: &Path) -> Result<(), Err> {
        let f = File::open(dir).map_err(|e| io_err(&format!("open dir '{}'", dir.display()), e))?;
        f.sync_all()
            .map_err(|e| io_err(&format!("sync dir '{}'", dir.display()), e))
    }
}

#[derive(Debug, Clone, Default)]
pub struct FaultPlan {
    pub fail_write_at: Option<u64>,
    pub short_write_bytes: Option<usize>,
    pub fail_sync_at: Option<u64>,
}

#[derive(Default)]
struct FaultState {
    writes: u64,
    syncs: u64,
}

pub struct FaultFs {
    inner: StdFs,
    plan: FaultPlan,
    state: Arc<Mutex<FaultState>>,
}

impl FaultFs {
    pub fn new(plan: FaultPlan) -> Self {
        Self {
            inner: StdFs::new(),
            plan,
            state: Arc::new(Mutex::new(FaultState::default())),
        }
    }

    fn wrap(&self, file: Box<dyn FileOps>) -> Box<dyn FileOps> {
        Box::new(FaultFile {
            inner: file,
            plan: self.plan.clone(),
            state: self.state.clone(),
        })
    }
}

struct FaultFile {
    inner: Box<dyn FileOps>,
    plan: FaultPlan,
    state: Arc<Mutex<FaultState>>,
}

impl FileOps for FaultFile {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, Err> {
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), Err> {
        self.count_write(data, Some(offset))?;
        self.inner.write_at(offset, data)
    }

    fn append(&mut self, data: &[u8]) -> Result<(), Err> {
        self.count_write(data, None)?;
        self.inner.append(data)
    }

    fn sync(&mut self) -> Result<(), Err> {
        let fail = {
            let mut st = self.state.lock().unwrap();
            st.syncs += 1;
            self.plan.fail_sync_at == Some(st.syncs)
        };
        if fail {
            return Err(Err::new(ErrCode::Io, "injected sync failure"));
        }
        self.inner.sync()
    }

    fn len(&self) -> Result<u64, Err> {
        self.inner.len()
    }

    fn truncate(&mut self, len: u64) -> Result<(), Err> {
        self.inner.truncate(len)
    }

    fn try_lock(&mut self) -> Result<bool, Err> {
        self.inner.try_lock()
    }

    fn try_lock_shared(&mut self) -> Result<bool, Err> {
        self.inner.try_lock_shared()
    }

    fn unlock(&mut self) -> Result<(), Err> {
        self.inner.unlock()
    }
}

impl FaultFile {
    fn count_write(&mut self, data: &[u8], write_offset: Option<u64>) -> Result<(), Err> {
        let n = {
            let mut st = self.state.lock().unwrap();
            st.writes += 1;
            st.writes
        };
        if self.plan.fail_write_at == Some(n) {
            return Err(Err::new(ErrCode::Io, "injected write failure"));
        }
        if let Some(limit) = self.plan.short_write_bytes
            && data.len() > limit
        {
            if limit > 0 {
                match write_offset {
                    Some(offset) => self.inner.write_at(offset, &data[..limit])?,
                    None => self.inner.append(&data[..limit])?,
                }
            }
            return Err(Err::new(ErrCode::Io, "injected short write"));
        }
        Ok(())
    }
}

impl FileSystem for FaultFs {
    fn open_rw(&self, path: &Path) -> Result<Box<dyn FileOps>, Err> {
        Ok(self.wrap(self.inner.open_rw(path)?))
    }

    fn open_read(&self, path: &Path) -> Result<Box<dyn FileOps>, Err> {
        Ok(self.wrap(self.inner.open_read(path)?))
    }

    fn create_new(&self, path: &Path) -> Result<Box<dyn FileOps>, Err> {
        Ok(self.wrap(self.inner.create_new(path)?))
    }

    fn rename_replace(&self, from: &Path, to: &Path) -> Result<(), Err> {
        self.inner.rename_replace(from, to)
    }

    fn remove_file(&self, path: &Path) -> Result<(), Err> {
        self.inner.remove_file(path)
    }

    fn exists(&self, path: &Path) -> bool {
        self.inner.exists(path)
    }

    fn list_dir(&self, dir: &Path) -> Result<Vec<String>, Err> {
        self.inner.list_dir(dir)
    }

    fn read_all(&self, path: &Path) -> Result<Vec<u8>, Err> {
        self.inner.read_all(path)
    }
}

pub fn temp_test_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("ysdb_{tag}_{}_{}", std::process::id(), n));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_read_append_truncate() {
        let dir = temp_test_dir("fs_basic");
        let path = dir.join("a.bin");
        let fs = StdFs::new();
        {
            let mut f = fs.open_rw(&path).unwrap();
            f.write_at(0, b"hello").unwrap();
            f.append(b" world").unwrap();
            f.sync().unwrap();
            assert_eq!(f.len().unwrap(), 11);
            let mut buf = [0u8; 5];
            assert_eq!(f.read_at(6, &mut buf).unwrap(), 5);
            assert_eq!(&buf, b"world");
            f.truncate(5).unwrap();
            assert_eq!(f.len().unwrap(), 5);
        }
        assert_eq!(fs.read_all(&path).unwrap(), b"hello");
        assert_eq!(fs.list_dir(&dir).unwrap(), vec!["a.bin".to_string()]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn create_new_and_rename_and_remove() {
        let dir = temp_test_dir("fs_rename");
        let fs = StdFs::new();
        let a = dir.join("a.tmp");
        let b = dir.join("b.sst");
        {
            let mut f = fs.create_new(&a).unwrap();
            f.write_at(0, b"data").unwrap();
            f.sync().unwrap();
        }
        assert!(fs.create_new(&a).is_err());
        fs.rename_replace(&a, &b).unwrap();
        assert!(!fs.exists(&a));
        assert_eq!(fs.read_all(&b).unwrap(), b"data");
        fs.remove_file(&b).unwrap();
        assert!(!fs.exists(&b));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn exclusive_lock_is_exclusive() {
        let dir = temp_test_dir("fs_lock");
        let path = dir.join("db.lock");
        let fs = StdFs::new();
        let mut a = fs.open_rw(&path).unwrap();
        let mut b = fs.open_rw(&path).unwrap();
        assert!(a.try_lock().unwrap());
        assert!(!b.try_lock().unwrap());
        a.unlock().unwrap();
        assert!(b.try_lock().unwrap());
        b.unlock().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fault_injection_fails_writes_and_sync() {
        let dir = temp_test_dir("fs_fault");
        let path = dir.join("wal");
        let fs = FaultFs::new(FaultPlan {
            fail_write_at: Some(2),
            short_write_bytes: None,
            fail_sync_at: Some(1),
        });
        let mut f = fs.open_rw(&path).unwrap();
        f.append(b"first").unwrap();
        assert_eq!(f.sync().unwrap_err().read_code(), ErrCode::Io);
        assert_eq!(f.append(b"second").unwrap_err().read_code(), ErrCode::Io);
        assert_eq!(fs.read_all(&path).unwrap(), b"first");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fault_injection_short_write() {
        let dir = temp_test_dir("fs_short");
        let path = dir.join("wal");
        let fs = FaultFs::new(FaultPlan {
            fail_write_at: None,
            short_write_bytes: Some(3),
            fail_sync_at: None,
        });
        let mut f = fs.open_rw(&path).unwrap();
        assert_eq!(f.append(b"abcdef").unwrap_err().read_code(), ErrCode::Io);
        assert_eq!(fs.read_all(&path).unwrap(), b"abc");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod rename_tests {
    use super::*;

    #[test]
    fn rename_replace_overwrites_and_reports_missing_source() {
        let dir = temp_test_dir("fs_rename_wt");
        let from = dir.join("from.tmp");
        let to = dir.join("to.bin");
        std::fs::write(&from, b"new").unwrap();
        std::fs::write(&to, b"old").unwrap();
        let fs = StdFs::new();
        fs.rename_replace(&from, &to).unwrap();
        assert!(!from.exists());
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
        assert_eq!(
            fs.rename_replace(&dir.join("missing"), &to)
                .unwrap_err()
                .read_code(),
            ErrCode::Io
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
