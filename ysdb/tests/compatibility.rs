use std::path::PathBuf;
use ysdb::core::catalog::TableSchema;
use ysdb::core::crc32c::crc32c;
use ysdb::core::db::Database;
use ysdb::core::error::ErrCode;
use ysdb::core::fs::temp_test_dir;
use ysdb::core::keys::{InternalKey, encode_key};
use ysdb::core::log::{LogBatch, LogOp, decode_record, encode_record};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn version_strings_match_version_file() {
    let version = std::fs::read_to_string(repo_root().join("VERSION")).unwrap();
    assert_eq!(version.trim(), env!("CARGO_PKG_VERSION"));
    let cver = unsafe { std::ffi::CStr::from_ptr(ysdb::ffi::ysdb_version()) }
        .to_string_lossy()
        .into_owned();
    assert_eq!(cver, version.trim());
    assert_eq!(ysdb::ffi::ysdb_version_str(), version.trim());
    let err = ysdb::core::error::Err::new(ErrCode::Corrupt, "x").to_string();
    assert_eq!(err, "CORRUPT: x");
}

#[test]
fn c_header_error_codes_are_abi_stable() {
    let header = std::fs::read_to_string(repo_root().join("include/ysdb.h")).unwrap();
    assert!(!header.starts_with('\u{feff}'));
    let expected = [
        (0, "YSDB_OK"),
        (1, "YSDB_ERR_IO"),
        (2, "YSDB_ERR_CORRUPT"),
        (3, "YSDB_ERR_INVALID_ARG"),
        (4, "YSDB_ERR_NOT_FOUND"),
        (5, "YSDB_ERR_EXISTS"),
        (6, "YSDB_ERR_UNSUPPORTED"),
        (7, "YSDB_ERR_SQL_SYNTAX"),
        (8, "YSDB_ERR_SQL_SEMANTIC"),
        (9, "YSDB_ERR_TYPE"),
        (10, "YSDB_ERR_BUSY"),
        (11, "YSDB_ERR_NOMEM"),
        (12, "YSDB_ERR_INTERNAL"),
        (13, "YSDB_ERR_RANGE"),
        (14, "YSDB_ERR_READ_ONLY"),
    ];
    for (code, name) in expected {
        let needle = format!("#define {name} {code}");
        assert!(header.contains(&needle), "missing {needle}");
    }
    // Rust ErrCode discriminants match the C header numeric values.
    let codes = [
        ErrCode::Ok,
        ErrCode::Io,
        ErrCode::Corrupt,
        ErrCode::InvalidArg,
        ErrCode::NotFound,
        ErrCode::Exists,
        ErrCode::Unsupported,
        ErrCode::SqlSyntax,
        ErrCode::SqlSemantic,
        ErrCode::TypeMismatch,
        ErrCode::Busy,
        ErrCode::NoMem,
        ErrCode::Internal,
        ErrCode::Range,
        ErrCode::ReadOnly,
    ];
    for (i, code) in codes.iter().enumerate() {
        assert_eq!(*code as i32, i as i32);
    }
    for sym in [
        "ysdb_version",
        "ysdb_open",
        "ysdb_config_default",
        "ysdb_open_with_config",
        "ysdb_close",
        "ysdb_errmsg",
        "ysdb_exec",
        "ysdb_query",
        "ysdb_exec_params",
        "ysdb_put",
        "ysdb_get",
        "ysdb_delete",
        "ysdb_prepare",
        "ysdb_step",
        "ysdb_column_count",
        "ysdb_column_name",
        "ysdb_column_text",
        "ysdb_column_is_null",
        "ysdb_column_int64",
        "ysdb_column_double",
        "ysdb_finalize",
        "ysdb_flush",
        "ysdb_sync",
        "ysdb_begin",
        "ysdb_commit",
        "ysdb_rollback",
        "ysdb_in_transaction",
        "ysdb_savepoint",
        "ysdb_rollback_to_savepoint",
        "ysdb_release_savepoint",
        "ysdb_get_stats",
        "ysdb_verify",
        "ysdb_set_topology_bytes",
        "ysdb_topology_get_bytes",
        "ysdb_partition_for_key",
    ] {
        assert!(header.contains(sym), "header missing symbol {sym}");
    }
}

#[test]
fn on_disk_formats_match_documented_versions() {
    // Key encoding golden vector from docs/DESIGN.md.
    let k = InternalKey {
        row_key: b"dev-01".to_vec(),
        cf_id: 1,
        qualifier: b"temperature".to_vec(),
        ts: 16,
        seq: 1,
    };
    let encoded = encode_key(&k);
    assert_eq!(
        encoded,
        vec![
            0x64, 0x65, 0x76, 0x2d, 0x30, 0x31, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x74, 0x65,
            0x6d, 0x70, 0x65, 0x72, 0x61, 0x74, 0x75, 0x72, 0x65, 0x00, 0x00, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xef, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe
        ]
    );

    // WAL record format: [type u8][len u32 LE][crc u32 LE][payload].
    let batch = LogBatch {
        seq_first: 7,
        ops: vec![LogOp::Put {
            table: "t".into(),
            cf_id: 1,
            ts: 42,
            row_key: b"row".to_vec(),
            qualifier: b"q".to_vec(),
            value: b"value".to_vec(),
        }],
    };
    let rec = encode_record(&batch).unwrap();
    assert_eq!(rec[0], 1);
    let len = u32::from_le_bytes(rec[1..5].try_into().unwrap()) as usize;
    assert_eq!(rec.len(), 9 + len);
    let crc = u32::from_le_bytes(rec[5..9].try_into().unwrap());
    let mut body = Vec::new();
    body.extend_from_slice(&rec[0..5]);
    body.extend_from_slice(&rec[9..]);
    assert_eq!(crc32c(&body), crc);
    assert_eq!(decode_record(&rec).unwrap(), batch);

    // Database header v1, manifest slot magic/gen/CRC, SST v3 footer magic.
    let dir = temp_test_dir("compat_formats");
    let path = dir.join("db.yb");
    {
        let mut db = Database::open(&path).unwrap();
        db.create_table(TableSchema::simple("t")).unwrap();
        db.put("t", b"r", "cf_default", b"c", b"v").unwrap();
        db.flush().unwrap();
        db.create_snapshot("s").unwrap();
    }
    let header = std::fs::read(&path).unwrap();
    assert_eq!(header.len(), 32);
    assert_eq!(&header[0..8], b"YANASDB\0");
    assert_eq!(u32::from_le_bytes(header[8..12].try_into().unwrap()), 1);
    assert_eq!(
        u32::from_le_bytes(header[28..32].try_into().unwrap()),
        crc32c(&header[0..28])
    );

    let manifest = std::fs::read(path.with_extension("yb.manifest")).unwrap_or_else(|_| {
        let mut p = path.as_os_str().to_os_string();
        p.push(".manifest");
        std::fs::read(PathBuf::from(p)).unwrap()
    });
    assert_eq!(&manifest[0..4], b"MAN1");
    assert!(manifest.len() >= 64 * 1024);
    assert_eq!(&manifest[64 * 1024..64 * 1024 + 4], b"MAN1");
    let gen0 = u64::from_le_bytes(manifest[4..12].try_into().unwrap());
    let gen1 = u64::from_le_bytes(manifest[64 * 1024 + 4..64 * 1024 + 12].try_into().unwrap());
    assert_eq!(gen1, 2);
    assert_eq!(gen0, 3);

    let sst = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().contains(".sst."))
                .unwrap_or(false)
        })
        .unwrap();
    let sst_bytes = std::fs::read(&sst).unwrap();
    let footer = &sst_bytes[sst_bytes.len() - 40..];
    assert_eq!(&footer[0..8], b"YSSST001");
    assert_eq!(u32::from_le_bytes(footer[8..12].try_into().unwrap()), 4);
    assert_eq!(
        u32::from_le_bytes(footer[36..40].try_into().unwrap()),
        crc32c(&footer[0..36])
    );
    let _ = std::fs::remove_dir_all(&dir);
}
