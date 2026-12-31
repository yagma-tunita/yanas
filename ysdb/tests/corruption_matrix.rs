use ysdb::core::catalog::TableSchema;
use ysdb::core::crc32c::crc32c;
use ysdb::core::db::{Database, Options};
use ysdb::core::error::ErrCode;
use ysdb::core::fs::temp_test_dir;
use ysdb::core::log::ReplayMode;

type ByteMutator = Box<dyn Fn(&mut Vec<u8>)>;

fn copy_db_files(src_dir: &std::path::Path, dst_dir: &std::path::Path) {
    std::fs::create_dir_all(dst_dir).unwrap();
    for entry in std::fs::read_dir(src_dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "db.yb.lock" {
            continue;
        }
        std::fs::copy(entry.path(), dst_dir.join(name)).unwrap();
    }
}

fn case_dir(root: &std::path::Path, name: &str) -> std::path::PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn find_file(dir: &std::path::Path, pred: impl Fn(&str) -> bool) -> std::path::PathBuf {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        if pred(&name) {
            return entry.path();
        }
    }
    panic!("no matching file in {}", dir.display());
}

fn open_strict(path: &std::path::Path) -> Result<Database, ysdb::core::error::Err> {
    Database::open_with(
        path,
        Box::new(ysdb::core::fs::StdFs::new()),
        Box::new(ysdb::core::clock::SystemClock),
        Options {
            replay_mode: ReplayMode::Strict,
            ..Options::default()
        },
    )
}

fn wal_fixture(root: &std::path::Path) -> std::path::PathBuf {
    let dir = case_dir(root, "wal_base");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    db.create_table(TableSchema::simple("t")).unwrap();
    db.put("t", b"r1", "cf_default", b"c", b"v1").unwrap();
    db.put("t", b"r2", "cf_default", b"c", b"v2").unwrap();
    db.put("t", b"r3", "cf_default", b"c", b"v3").unwrap();
    drop(db);
    dir
}

fn first_record_len(bytes: &[u8]) -> usize {
    u32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]) as usize
}

fn recompute_record_crc(record: &mut [u8]) {
    let len = first_record_len(record);
    let mut body = Vec::with_capacity(5 + len);
    body.extend_from_slice(&record[0..5]);
    body.extend_from_slice(&record[9..9 + len]);
    let crc = crc32c(&body);
    record[5..9].copy_from_slice(&crc.to_le_bytes());
}

#[test]
fn wal_corruption_matrix_reports_corrupt_never_panics() {
    let root = temp_test_dir("corrupt_wal");
    let base = wal_fixture(&root);
    let log_name = "db.yb.log";
    let cases: Vec<(&str, ByteMutator)> = vec![
        (
            "bad_type",
            Box::new(|b| {
                b[0] = 9;
            }),
        ),
        (
            "corrupt_middle",
            Box::new(|b| {
                b[12] ^= 0xFF;
            }),
        ),
        (
            "oversized_len",
            Box::new(|b| {
                b[1..5].copy_from_slice(&(64u32 * 1024 * 1024 + 1).to_le_bytes());
            }),
        ),
        (
            "bad_op_kind_valid_crc",
            Box::new(|b| {
                let rlen = first_record_len(b);
                let end = 9 + rlen;
                b[9 + 12] = 99;
                recompute_record_crc(&mut b[..end]);
            }),
        ),
        (
            "invalid_utf8_table_valid_crc",
            Box::new(|b| {
                let rlen = first_record_len(b);
                let end = 9 + rlen;
                b[9 + 15] = 0xFF;
                recompute_record_crc(&mut b[..end]);
            }),
        ),
        (
            "corrupt_last_record",
            Box::new(|b| {
                let mut pos = 0usize;
                let mut last = 0usize;
                while pos + 9 <= b.len() {
                    let len = u32::from_le_bytes([b[pos + 1], b[pos + 2], b[pos + 3], b[pos + 4]])
                        as usize;
                    last = pos;
                    pos += 9 + len;
                }
                let last_len = first_record_len(&b[last..]);
                b[last + 9 + last_len - 1] ^= 0x5A;
            }),
        ),
        (
            "truncated_second_record",
            Box::new(|b| {
                let rlen = first_record_len(b);
                let keep = 9 + rlen + 5;
                b.truncate(keep);
            }),
        ),
        (
            "short_trailing_garbage",
            Box::new(|b| {
                b.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
            }),
        ),
    ];
    for (name, mutate) in cases {
        let dir = case_dir(&root, name);
        copy_db_files(&base, &dir);
        let log = dir.join(log_name);
        let mut bytes = std::fs::read(&log).unwrap();
        mutate(&mut bytes);
        std::fs::write(&log, &bytes).unwrap();
        let path = dir.join("db.yb");
        let res = if name == "corrupt_last_record"
            || name == "truncated_second_record"
            || name == "short_trailing_garbage"
        {
            open_strict(&path)
        } else {
            Database::open(&path)
        };
        let err = res
            .err()
            .unwrap_or_else(|| panic!("{name}: expected error"));
        assert_eq!(err.read_code(), ErrCode::Corrupt, "{name}: {err}");
    }

    // Torn-tail lenient mode keeps committed prefix and truncates only the tail.
    let dir = case_dir(&root, "lenient_torn_tail");
    copy_db_files(&base, &dir);
    let log = dir.join(log_name);
    let mut bytes = std::fs::read(&log).unwrap();
    bytes.extend_from_slice(&[0xAB, 0xCD]);
    std::fs::write(&log, &bytes).unwrap();
    let db = Database::open(dir.join("db.yb")).unwrap();
    assert_eq!(
        db.get("t", b"r3", "cf_default", b"c").unwrap(),
        Some(b"v3".to_vec())
    );
    db.verify_integrity().unwrap();
    drop(db);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn log_reader_is_read_only_on_torn_tail() {
    let root = temp_test_dir("corrupt_wal_readonly");
    let base = wal_fixture(&root);
    let db = Database::open(base.join("db.yb")).unwrap();
    let active = db.log_path();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&active)
        .unwrap();
    use std::io::Write;
    file.write_all(&[0xAB, 0xCD, 0xEF]).unwrap();
    drop(file);
    let before = std::fs::metadata(&active).unwrap().len();
    let changes = db.log_changes_since(0).unwrap();
    assert_eq!(changes.len(), 3);
    let after = std::fs::metadata(&active).unwrap().len();
    assert_eq!(before, after, "log reader must not truncate source");
    drop(db);
    // Opening the database itself truncates the torn tail.
    let db = Database::open(base.join("db.yb")).unwrap();
    assert_eq!(
        db.get("t", b"r3", "cf_default", b"c").unwrap(),
        Some(b"v3".to_vec())
    );
    drop(db);
    let _ = std::fs::remove_dir_all(&root);
}

fn sst_fixture(root: &std::path::Path) -> std::path::PathBuf {
    let dir = case_dir(root, "sst_base");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    db.create_table(TableSchema::simple("t")).unwrap();
    for i in 0..120 {
        let key = format!("row-{i:04}");
        let value = vec![b'x'; 96];
        db.put("t", key.as_bytes(), "cf_default", b"c", &value)
            .unwrap();
    }
    db.flush().unwrap();
    db.verify_integrity().unwrap();
    drop(db);
    dir
}

fn u64_at(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap())
}

#[test]
fn sst_corruption_matrix_reports_corrupt_never_panics() {
    let root = temp_test_dir("corrupt_sst");
    let base = sst_fixture(&root);
    let sst_name = find_file(&base, |n| n.contains(".sst.") && !n.ends_with(".tmp"))
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let original = std::fs::read(base.join(&sst_name)).unwrap();
    let len = original.len();
    let footer = len - 40;
    let index_off = u64_at(&original, footer + 12) as usize;
    let bloom_off = u64_at(&original, footer + 20) as usize;
    let meta_off = u64_at(&original, footer + 28) as usize;

    let cases: Vec<(&str, ByteMutator)> = vec![
        ("footer_magic", Box::new(move |b| b[len - 40] ^= 0xFF)),
        (
            "footer_version_valid_crc",
            Box::new(move |b| {
                b[footer + 8..footer + 12].copy_from_slice(&99u32.to_le_bytes());
                let crc = crc32c(&b[footer..footer + 36]);
                b[footer + 36..footer + 40].copy_from_slice(&crc.to_le_bytes());
            }),
        ),
        ("footer_crc", Box::new(move |b| b[len - 1] ^= 0xFF)),
        ("index_block", Box::new(move |b| b[index_off + 9] ^= 0xFF)),
        ("bloom_block", Box::new(move |b| b[bloom_off + 9] ^= 0xFF)),
        ("meta_block", Box::new(move |b| b[meta_off + 9] ^= 0xFF)),
        ("data_block", Box::new(|b| b[20] ^= 0xFF)),
        (
            "data_block_kind_huge",
            Box::new(|b| b[0..4].copy_from_slice(&u32::MAX.to_le_bytes())),
        ),
        (
            "data_entry_kind_valid_crc",
            Box::new(|b| {
                let block_len = u32::from_le_bytes(b[0..4].try_into().unwrap()) as usize;
                if b[8] == 5 {
                    // Compressed data block: force an uncompressed block with an
                    // invalid layout and a valid CRC.
                    b[8] = 1;
                    for x in &mut b[9..17] {
                        *x = 0xFF;
                    }
                    let new_crc = crc32c(&b[9..8 + block_len]);
                    b[4..8].copy_from_slice(&new_crc.to_le_bytes());
                    return;
                }
                let payload = &b[9..8 + block_len];
                let slot_count = u32::from_le_bytes(payload[4..8].try_into().unwrap()) as usize;
                let after_slots = 8 + slot_count * 4;
                let restarts =
                    u32::from_le_bytes(payload[after_slots..after_slots + 4].try_into().unwrap())
                        as usize;
                let entries_start = after_slots + 4 + restarts * 4;
                let klen = u32::from_le_bytes(
                    payload[entries_start..entries_start + 4]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let kind_pos = 9 + entries_start + 4 + klen;
                b[kind_pos] = 9;
                let new_crc = crc32c(&b[9..8 + block_len]);
                b[4..8].copy_from_slice(&new_crc.to_le_bytes());
            }),
        ),
    ];
    for (name, mutate) in cases {
        let dir = case_dir(&root, name);
        copy_db_files(&base, &dir);
        let mut bytes = original.clone();
        mutate(&mut bytes);
        std::fs::write(dir.join(&sst_name), &bytes).unwrap();
        let err = Database::open(dir.join("db.yb"))
            .err()
            .unwrap_or_else(|| panic!("{name}: expected corrupt error"));
        assert_eq!(err.read_code(), ErrCode::Corrupt, "{name}: {err}");
    }

    // Truncation at multiple boundaries must be reported as Corrupt.
    for cut in [0usize, 1, 7, 20, 39, len / 2, len - 41] {
        let name = format!("trunc_{cut}");
        let dir = case_dir(&root, &name);
        copy_db_files(&base, &dir);
        std::fs::write(dir.join(&sst_name), &original[..cut]).unwrap();
        let err = Database::open(dir.join("db.yb"))
            .err()
            .unwrap_or_else(|| panic!("{name}: expected corrupt error"));
        assert_eq!(err.read_code(), ErrCode::Corrupt, "{name}: {err}");
    }

    // With full verification disabled, block corruption must still surface on
    // read/scan rather than returning a silent empty result.
    let dir = case_dir(&root, "lazy_open_data_block");
    copy_db_files(&base, &dir);
    let mut bytes = original.clone();
    bytes[20] ^= 0xFF;
    std::fs::write(dir.join(&sst_name), &bytes).unwrap();
    let db = Database::open_with(
        dir.join("db.yb"),
        Box::new(ysdb::core::fs::StdFs::new()),
        Box::new(ysdb::core::clock::SystemClock),
        Options {
            verify_on_open: false,
            ..Options::default()
        },
    )
    .unwrap();
    assert_eq!(
        db.scan("t", b"row-", None, None, None)
            .err()
            .unwrap()
            .read_code(),
        ErrCode::Corrupt
    );
    assert_eq!(
        db.verify_integrity().err().unwrap().read_code(),
        ErrCode::Corrupt
    );
    drop(db);
    let _ = std::fs::remove_dir_all(&root);
}

fn manifest_fixture(root: &std::path::Path) -> std::path::PathBuf {
    let dir = case_dir(root, "manifest_base");
    let path = dir.join("db.yb");
    let mut db = Database::open(&path).unwrap();
    db.create_table(TableSchema::simple("t")).unwrap();
    db.put("t", b"r1", "cf_default", b"c", b"v1").unwrap();
    db.flush().unwrap();
    db.create_snapshot("snap").unwrap();
    drop(db);
    dir
}

fn slot_crc_fix(slot: &mut [u8]) {
    let payload_len = u32::from_le_bytes(slot[12..16].try_into().unwrap()) as usize;
    let crc = crc32c(&slot[20..20 + payload_len]);
    slot[16..20].copy_from_slice(&crc.to_le_bytes());
}

#[test]
fn manifest_and_checkpoint_metadata_corruption_matrix() {
    let root = temp_test_dir("corrupt_manifest");
    let base = manifest_fixture(&root);
    let slot_size = 64 * 1024usize;
    let original = std::fs::read(base.join("db.yb.manifest")).unwrap();

    // Zero-length manifest must be Corrupt, never a silent empty database.
    let dir = case_dir(&root, "zero_len");
    copy_db_files(&base, &dir);
    std::fs::write(dir.join("db.yb.manifest"), []).unwrap();
    assert_eq!(
        Database::open(dir.join("db.yb")).err().unwrap().read_code(),
        ErrCode::Corrupt
    );

    for cut in [1usize, 16, 100] {
        let name = format!("trunc_{cut}");
        let dir = case_dir(&root, &name);
        copy_db_files(&base, &dir);
        std::fs::write(
            dir.join("db.yb.manifest"),
            &original[..cut.min(original.len())],
        )
        .unwrap();
        assert_eq!(
            Database::open(dir.join("db.yb"))
                .err()
                .unwrap_or_else(|| panic!("{name}: expected error"))
                .read_code(),
            ErrCode::Corrupt,
            "{name}"
        );
    }
    // Truncating away the older slot still leaves the newest slot readable.
    let dir = case_dir(&root, "trunc_older_slot");
    copy_db_files(&base, &dir);
    std::fs::write(dir.join("db.yb.manifest"), &original[..slot_size - 1]).unwrap();
    {
        let db = Database::open(dir.join("db.yb")).unwrap();
        assert!(db.snapshot_seq("snap").is_some());
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v1".to_vec())
        );
    }

    // Corrupting only the newest slot falls back to the older valid generation.
    let dir = case_dir(&root, "newest_slot_bad");
    copy_db_files(&base, &dir);
    let mut bytes = original.clone();
    bytes[0] = b'X';
    std::fs::write(dir.join("db.yb.manifest"), &bytes).unwrap();
    {
        let db = Database::open(dir.join("db.yb")).unwrap();
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v1".to_vec())
        );
        assert!(db.snapshot_seq("snap").is_none());
        db.verify_integrity().unwrap();
    }
    // Corrupting the other slot as well must report Corrupt.
    bytes[slot_size] = b'X';
    std::fs::write(dir.join("db.yb.manifest"), &bytes).unwrap();
    assert_eq!(
        Database::open(dir.join("db.yb")).err().unwrap().read_code(),
        ErrCode::Corrupt
    );

    // Corrupt older slot: newest snapshot metadata survives.
    let dir = case_dir(&root, "older_slot_bad");
    copy_db_files(&base, &dir);
    let mut bytes = original.clone();
    bytes[slot_size] = b'X';
    std::fs::write(dir.join("db.yb.manifest"), &bytes).unwrap();
    let db = Database::open(dir.join("db.yb")).unwrap();
    assert!(db.snapshot_seq("snap").is_some());
    assert_eq!(
        db.get("t", b"r1", "cf_default", b"c").unwrap(),
        Some(b"v1".to_vec())
    );
    drop(db);

    // Both slots CRC-corrupt.
    let dir = case_dir(&root, "both_crc_bad");
    copy_db_files(&base, &dir);
    let mut bytes = original.clone();
    let new_payload_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    bytes[20 + new_payload_len - 1] ^= 0xFF;
    let other = slot_size;
    let other_len = u32::from_le_bytes(bytes[other + 12..other + 16].try_into().unwrap()) as usize;
    bytes[other + 20 + other_len - 1] ^= 0xFF;
    std::fs::write(dir.join("db.yb.manifest"), &bytes).unwrap();
    assert_eq!(
        Database::open(dir.join("db.yb")).err().unwrap().read_code(),
        ErrCode::Corrupt
    );

    // Oversized slot payload lengths in both slots.
    let dir = case_dir(&root, "oversized_slot");
    copy_db_files(&base, &dir);
    let mut bytes = original.clone();
    bytes[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    bytes[other + 12..other + 16].copy_from_slice(&u32::MAX.to_le_bytes());
    std::fs::write(dir.join("db.yb.manifest"), &bytes).unwrap();
    assert_eq!(
        Database::open(dir.join("db.yb")).err().unwrap().read_code(),
        ErrCode::Corrupt
    );

    // Unsupported manifest payload version with valid slot CRCs in both slots.
    let dir = case_dir(&root, "bad_version");
    copy_db_files(&base, &dir);
    let mut bytes = original.clone();
    bytes[20] = 99;
    let mut s0 = bytes[..slot_size].to_vec();
    slot_crc_fix(&mut s0);
    bytes[..slot_size].copy_from_slice(&s0);
    let mut s1 = bytes[slot_size..].to_vec();
    s1[20] = 99;
    slot_crc_fix(&mut s1);
    bytes[slot_size..slot_size + s1.len()].copy_from_slice(&s1);
    std::fs::write(dir.join("db.yb.manifest"), &bytes).unwrap();
    assert_eq!(
        Database::open(dir.join("db.yb")).err().unwrap().read_code(),
        ErrCode::Corrupt
    );

    // Checkpoint/snapshot metadata corruption in the newest slot: the older
    // slot recovers; corrupting both slots reports Corrupt.
    let dir = case_dir(&root, "checkpoint_meta_bad");
    copy_db_files(&base, &dir);
    let mut bytes = original.clone();
    let pos = bytes[..slot_size]
        .windows(4)
        .position(|w| w == b"snap")
        .unwrap();
    bytes[pos] = 0xFF;
    let mut s0 = bytes[..slot_size].to_vec();
    slot_crc_fix(&mut s0);
    bytes[..slot_size].copy_from_slice(&s0);
    std::fs::write(dir.join("db.yb.manifest"), &bytes).unwrap();
    {
        let db = Database::open(dir.join("db.yb")).unwrap();
        assert_eq!(
            db.get("t", b"r1", "cf_default", b"c").unwrap(),
            Some(b"v1".to_vec())
        );
        assert!(db.snapshot_seq("snap").is_none());
    }
    bytes[slot_size] = b'X';
    std::fs::write(dir.join("db.yb.manifest"), &bytes).unwrap();
    assert_eq!(
        Database::open(dir.join("db.yb")).err().unwrap().read_code(),
        ErrCode::Corrupt
    );

    // Manifest referencing a missing SST is Corrupt.
    let dir = case_dir(&root, "missing_sst");
    copy_db_files(&base, &dir);
    let sst = find_file(&dir, |n| n.contains(".sst.") && !n.ends_with(".tmp"));
    std::fs::remove_file(sst).unwrap();
    assert_eq!(
        Database::open(dir.join("db.yb")).err().unwrap().read_code(),
        ErrCode::Corrupt
    );

    let _ = std::fs::remove_dir_all(&root);
}
