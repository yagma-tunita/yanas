use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use ysdb::core::catalog::TableSchema;
use ysdb::core::clock::SystemClock;
use ysdb::core::db::{Database, Options};
use ysdb::core::error::Err;
use ysdb::core::fs::{FileOps, FileSystem, StdFs};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    SstWritePartial,
    BgWritePartial,
    SstSync,
    SstRenameBefore,
    SstRenameAfter,
    ManifestWritePartial,
    ManifestSync,
    LogRotate,
    AppendPartial,
}

#[derive(Default)]
struct Control {
    armed: std::sync::Mutex<Option<Action>>,
    triggered: AtomicBool,
}

struct Handle {
    ctl: Arc<Control>,
}

impl Handle {
    fn arm(&self, action: Action) {
        *self.ctl.armed.lock().unwrap() = Some(action);
    }
}

struct CrashFs {
    inner: StdFs,
    ctl: Arc<Control>,
}

impl CrashFs {
    fn new() -> (Self, Handle) {
        let ctl = Arc::new(Control::default());
        (
            Self {
                inner: StdFs::new(),
                ctl: ctl.clone(),
            },
            Handle { ctl },
        )
    }

    fn wrap(&self, path: &Path, inner: Box<dyn FileOps>) -> Box<dyn FileOps> {
        Box::new(CrashFile {
            inner,
            path: path.to_path_buf(),
            ctl: self.ctl.clone(),
        })
    }

    fn matched(&self, action: Action) -> bool {
        if *self.ctl.armed.lock().unwrap() != Some(action) {
            return false;
        }
        self.ctl
            .triggered
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }
}

struct CrashFile {
    inner: Box<dyn FileOps>,
    path: PathBuf,
    ctl: Arc<Control>,
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl CrashFile {
    fn matched(&self, action: Action) -> bool {
        let armed = *self.ctl.armed.lock().unwrap();
        if armed != Some(action) {
            return false;
        }
        self.ctl
            .triggered
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }
}

impl FileOps for CrashFile {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, Err> {
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), Err> {
        let p = path_text(&self.path);
        if p.contains(".sst.") && p.contains(".tmp") && self.matched(Action::SstWritePartial) {
            let n = (data.len() / 2).max(1).min(data.len());
            let _ = self.inner.write_at(offset, &data[..n]);
            std::process::abort();
        }
        if p.contains(".sst.") && p.contains(".bg") && self.matched(Action::BgWritePartial) {
            let n = (data.len() / 2).max(1).min(data.len());
            let _ = self.inner.write_at(offset, &data[..n]);
            std::process::abort();
        }
        if p.ends_with(".manifest") && self.matched(Action::ManifestWritePartial) {
            let n = (data.len() / 2).max(1).min(data.len());
            let _ = self.inner.write_at(offset, &data[..n]);
            std::process::abort();
        }
        self.inner.write_at(offset, data)
    }

    fn append(&mut self, data: &[u8]) -> Result<(), Err> {
        let p = path_text(&self.path);
        if p.contains(".log") && self.matched(Action::AppendPartial) {
            let n = (data.len() / 2).max(1).min(data.len());
            let _ = self.inner.append(&data[..n]);
            std::process::abort();
        }
        self.inner.append(data)
    }

    fn sync(&mut self) -> Result<(), Err> {
        let p = path_text(&self.path);
        if p.contains(".sst.") && p.contains(".tmp") && self.matched(Action::SstSync) {
            std::process::abort();
        }
        if p.ends_with(".manifest") && self.matched(Action::ManifestSync) {
            std::process::abort();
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

impl FileSystem for CrashFs {
    fn open_rw(&self, path: &Path) -> Result<Box<dyn FileOps>, Err> {
        let p = path_text(path);
        if p.contains(".log.")
            && *self.ctl.armed.lock().unwrap() == Some(Action::LogRotate)
            && self
                .ctl
                .triggered
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            std::process::abort();
        }
        let f = self.inner.open_rw(path)?;
        Ok(self.wrap(path, f))
    }

    fn open_read(&self, path: &Path) -> Result<Box<dyn FileOps>, Err> {
        let f = self.inner.open_read(path)?;
        Ok(self.wrap(path, f))
    }

    fn create_new(&self, path: &Path) -> Result<Box<dyn FileOps>, Err> {
        let f = self.inner.create_new(path)?;
        Ok(self.wrap(path, f))
    }

    fn rename_replace(&self, from: &Path, to: &Path) -> Result<(), Err> {
        if path_text(from).contains(".sst.") {
            if self.matched(Action::SstRenameBefore) {
                std::process::abort();
            }
            if self.matched(Action::SstRenameAfter) {
                self.inner.rename_replace(from, to)?;
                std::process::abort();
            }
        }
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

fn open_crash_with(path: &Path, options: Options) -> (Database, Handle) {
    let (fs, handle) = CrashFs::new();
    let db = Database::open_with(path, Box::new(fs), Box::new(SystemClock), options)
        .expect("open crash db");
    (db, handle)
}

fn open_crash(path: &Path) -> (Database, Handle) {
    open_crash_with(path, Options::default())
}

fn seed_table(db: &mut Database, rows: usize) {
    db.create_table(TableSchema::simple("t"))
        .expect("create table");
    for i in 0..rows {
        let key = format!("r{i:02}");
        db.put("t", key.as_bytes(), "cf_default", b"c", b"value")
            .expect("put row");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: ysdb_crash_child <db_path> <scenario>");
        std::process::exit(2);
    }
    let path = PathBuf::from(&args[0]);
    let scenario = args[1].as_str();
    match scenario {
        "wal_only" => {
            let mut db = Database::open(&path).expect("open");
            seed_table(&mut db, 20);
        }
        "mid_wal_append" => {
            let (mut db, handle) = open_crash(&path);
            db.create_table(TableSchema::simple("t")).expect("create");
            db.put("t", b"r00", "cf_default", b"c", b"seed")
                .expect("seed");
            db.flush().expect("flush seed");
            handle.arm(Action::AppendPartial);
            let _ = db.put("t", b"r01", "cf_default", b"c", b"partial");
        }
        "flush_complete_then_abort" => {
            let mut db = Database::open(&path).expect("open");
            db.create_table(TableSchema::simple("t")).expect("create");
            for i in 0..10 {
                let key = format!("r{i:02}");
                db.put("t", key.as_bytes(), "cf_default", b"c", b"value")
                    .expect("put");
            }
            db.flush().expect("flush");
            db.put("t", b"after", "cf_default", b"c", b"value")
                .expect("put after");
        }
        "flush_sst_write"
        | "flush_sst_sync"
        | "flush_sst_rename_before"
        | "flush_sst_rename_after"
        | "flush_manifest_write"
        | "flush_manifest_sync"
        | "flush_log_rotate" => {
            let (mut db, handle) = open_crash(&path);
            seed_table(&mut db, 20);
            let action = match scenario {
                "flush_sst_write" => Action::SstWritePartial,
                "flush_sst_sync" => Action::SstSync,
                "flush_sst_rename_before" => Action::SstRenameBefore,
                "flush_sst_rename_after" => Action::SstRenameAfter,
                "flush_manifest_write" => Action::ManifestWritePartial,
                "flush_manifest_sync" => Action::ManifestSync,
                _ => Action::LogRotate,
            };
            handle.arm(action);
            let _ = db.flush();
        }
        "compact_sst_write" | "compact_manifest_write" => {
            let (mut db, handle) = open_crash(&path);
            let mut schema = TableSchema::simple("t");
            schema.versions = 2;
            db.create_table(schema).expect("create");
            db.put_versioned("t", b"r", "cf_default", b"c", 10, b"v1")
                .expect("put v1");
            db.flush().expect("flush v1");
            db.create_snapshot("s1").expect("snapshot");
            db.put_versioned("t", b"r", "cf_default", b"c", 20, b"v2")
                .expect("put v2");
            db.flush().expect("flush v2");
            db.put_versioned("t", b"r", "cf_default", b"c", 30, b"v3")
                .expect("put v3");
            db.flush().expect("flush v3");
            handle.arm(if scenario == "compact_sst_write" {
                Action::SstWritePartial
            } else {
                Action::ManifestWritePartial
            });
            let _ = db.compact();
        }
        "snapshot_manifest_write" => {
            let (mut db, handle) = open_crash(&path);
            seed_table(&mut db, 5);
            db.flush().expect("flush");
            handle.arm(Action::ManifestWritePartial);
            let _ = db.create_snapshot("s1");
        }
        "bg_compaction_write" => {
            let options = Options {
                auto_flush_entries: 0,
                compaction_fanout: 2,
                ..Options::default()
            };
            let (mut db, handle) = open_crash_with(&path, options);
            db.create_table(TableSchema::simple("t")).expect("create");
            for i in 0..20 {
                let key = format!("r{i:02}");
                db.put("t", key.as_bytes(), "cf_default", b"c", b"first")
                    .expect("put first");
            }
            db.flush().expect("flush first");
            handle.arm(Action::BgWritePartial);
            for i in 20..40 {
                let key = format!("r{i:02}");
                db.put("t", key.as_bytes(), "cf_default", b"c", b"second")
                    .expect("put second");
            }
            db.flush().expect("flush second");
            // The worker thread aborts the process while writing the .bg file.
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        "tx_commit_partial" => {
            let (mut db, handle) = open_crash(&path);
            db.create_table(TableSchema::simple("t")).expect("create");
            db.put("t", b"base", "cf_default", b"c", b"committed")
                .expect("base");
            db.flush().expect("flush base");
            handle.arm(Action::AppendPartial);
            db.begin_transaction().expect("begin");
            db.put("t", b"tx", "cf_default", b"c", b"uncommitted")
                .expect("tx put");
            let _ = db.commit_transaction();
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        "manifest_heal_write" => {
            let (fs, handle) = CrashFs::new();
            handle.arm(Action::ManifestWritePartial);
            let _ = Database::open_with(
                &path,
                Box::new(fs),
                Box::new(SystemClock),
                Options::default(),
            );
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        other => {
            eprintln!("unknown crash scenario: {other}");
            std::process::exit(2);
        }
    }
    // Any scenario reaching here should still simulate an abrupt process abort.
    std::process::abort();
}
