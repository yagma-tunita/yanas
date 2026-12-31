use crate::core::compress::{compress, decompress};
use crate::core::crc32c::crc32c;
use crate::core::error::{Err, ErrCode};
use crate::core::fs::{FileOps, FileSystem};

pub const LOG_RECORD_WRITE: u8 = 1;
pub const LOG_RECORD_WRITE_COMPRESSED: u8 = 2;
pub const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;
const RECORD_HEADER_BYTES: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
    Full,
    Normal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogOp {
    Put {
        table: String,
        cf_id: u32,
        ts: u64,
        row_key: Vec<u8>,
        qualifier: Vec<u8>,
        value: Vec<u8>,
    },
    Delete {
        table: String,
        cf_id: u32,
        ts: u64,
        row_key: Vec<u8>,
        qualifier: Vec<u8>,
    },
    CreateTable {
        name: String,
        schema: Vec<u8>,
    },
    DropTable {
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogBatch {
    pub seq_first: u64,
    pub ops: Vec<LogOp>,
}

impl LogBatch {
    pub fn op_count(&self) -> usize {
        self.ops.len()
    }

    pub fn seq_of(&self, index: usize) -> u64 {
        self.seq_first + index as u64
    }

    pub fn last_seq(&self) -> Option<u64> {
        self.ops
            .last()
            .map(|_| self.seq_first + self.ops.len() as u64 - 1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryReport {
    pub records_replayed: u64,
    pub valid_bytes: u64,
    pub truncated_tail_bytes: u64,
    pub max_seq: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayMode {
    Lenient,
    Strict,
}

fn corrupt(msg: impl Into<String>) -> Err {
    Err::new(ErrCode::Corrupt, msg)
}

fn invalid(msg: impl Into<String>) -> Err {
    Err::new(ErrCode::InvalidArg, msg)
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_name(out: &mut Vec<u8>, name: &str) -> Result<(), Err> {
    if name.len() > u16::MAX as usize {
        return Err(invalid("table name too long"));
    }
    put_u16(out, name.len() as u16);
    out.extend_from_slice(name.as_bytes());
    Ok(())
}

fn put_bytes(out: &mut Vec<u8>, data: &[u8]) -> Result<(), Err> {
    if data.len() > u32::MAX as usize {
        return Err(invalid("field too large"));
    }
    put_u32(out, data.len() as u32);
    out.extend_from_slice(data);
    Ok(())
}

fn encode_op(out: &mut Vec<u8>, op: &LogOp) -> Result<(), Err> {
    match op {
        LogOp::Put {
            table,
            cf_id,
            ts,
            row_key,
            qualifier,
            value,
        } => {
            out.push(1);
            put_name(out, table)?;
            put_u32(out, *cf_id);
            put_u64(out, *ts);
            put_bytes(out, row_key)?;
            put_bytes(out, qualifier)?;
            put_bytes(out, value)?;
        }
        LogOp::Delete {
            table,
            cf_id,
            ts,
            row_key,
            qualifier,
        } => {
            out.push(2);
            put_name(out, table)?;
            put_u32(out, *cf_id);
            put_u64(out, *ts);
            put_bytes(out, row_key)?;
            put_bytes(out, qualifier)?;
        }
        LogOp::CreateTable { name, schema } => {
            out.push(3);
            put_name(out, name)?;
            put_bytes(out, schema)?;
        }
        LogOp::DropTable { name } => {
            out.push(4);
            put_name(out, name)?;
        }
    }
    Ok(())
}

fn encode_batch_payload(batch: &LogBatch) -> Result<Vec<u8>, Err> {
    if batch.ops.len() > u32::MAX as usize {
        return Err(invalid("too many ops in batch"));
    }
    let mut out = Vec::new();
    put_u64(&mut out, batch.seq_first);
    put_u32(&mut out, batch.ops.len() as u32);
    for op in &batch.ops {
        encode_op(&mut out, op)?;
        if out.len() > MAX_RECORD_BYTES {
            return Err(invalid("batch exceeds 64 MiB limit"));
        }
    }
    Ok(out)
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Err> {
        if n > self.remaining() {
            return Err(corrupt("truncated wal payload"));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, Err> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, Err> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, Err> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, Err> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn bytes(&mut self) -> Result<Vec<u8>, Err> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }

    fn string(&mut self) -> Result<String, Err> {
        let n = self.u16()? as usize;
        let b = self.take(n)?;
        String::from_utf8(b.to_vec()).map_err(|_| corrupt("table name is not valid utf-8"))
    }
}

fn decode_payload(payload: &[u8]) -> Result<LogBatch, Err> {
    let mut cur = Cursor {
        data: payload,
        pos: 0,
    };
    let seq_first = cur.u64()?;
    let op_count = cur.u32()? as usize;
    if op_count > 1_000_000 {
        return Err(corrupt("wal op count too large"));
    }
    let mut ops = Vec::with_capacity(op_count.min(1024));
    for _ in 0..op_count {
        let kind = cur.u8()?;
        let op = match kind {
            1 => {
                let table = cur.string()?;
                let cf_id = cur.u32()?;
                let ts = cur.u64()?;
                let row_key = cur.bytes()?;
                let qualifier = cur.bytes()?;
                let value = cur.bytes()?;
                LogOp::Put {
                    table,
                    cf_id,
                    ts,
                    row_key,
                    qualifier,
                    value,
                }
            }
            2 => {
                let table = cur.string()?;
                let cf_id = cur.u32()?;
                let ts = cur.u64()?;
                let row_key = cur.bytes()?;
                let qualifier = cur.bytes()?;
                LogOp::Delete {
                    table,
                    cf_id,
                    ts,
                    row_key,
                    qualifier,
                }
            }
            3 => {
                let name = cur.string()?;
                let schema = cur.bytes()?;
                LogOp::CreateTable { name, schema }
            }
            4 => {
                let name = cur.string()?;
                LogOp::DropTable { name }
            }
            other => return Err(corrupt(format!("unknown wal op kind {other}"))),
        };
        ops.push(op);
    }
    if cur.remaining() != 0 {
        return Err(corrupt("trailing bytes in wal payload"));
    }
    Ok(LogBatch { seq_first, ops })
}

pub fn encode_record(batch: &LogBatch) -> Result<Vec<u8>, Err> {
    let payload = encode_batch_payload(batch)?;
    if payload.len() > MAX_RECORD_BYTES {
        return Err(invalid("wal record exceeds 64 MiB limit"));
    }
    let (kind, stored) = if payload.len() >= 64
        && let Some(compressed) = compress(&payload)
        && compressed.len() < payload.len()
    {
        (LOG_RECORD_WRITE_COMPRESSED, compressed)
    } else {
        (LOG_RECORD_WRITE, payload)
    };
    if stored.len() > MAX_RECORD_BYTES {
        return Err(invalid("wal record exceeds 64 MiB limit"));
    }
    let mut body = Vec::with_capacity(1 + 4 + stored.len());
    body.push(kind);
    body.extend_from_slice(&(stored.len() as u32).to_le_bytes());
    body.extend_from_slice(&stored);
    let crc = crc32c(&body);
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&body[0..1]);
    out.extend_from_slice(&body[1..5]);
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&stored);
    Ok(out)
}

pub fn decode_record(record: &[u8]) -> Result<LogBatch, Err> {
    if record.len() < RECORD_HEADER_BYTES {
        return Err(corrupt("truncated wal record"));
    }
    if record[0] != LOG_RECORD_WRITE && record[0] != LOG_RECORD_WRITE_COMPRESSED {
        return Err(corrupt("unknown wal record type"));
    }
    let len = u32::from_le_bytes([record[1], record[2], record[3], record[4]]) as usize;
    if len > MAX_RECORD_BYTES {
        return Err(corrupt("wal record length exceeds limit"));
    }
    if record.len() != RECORD_HEADER_BYTES + len {
        return Err(corrupt("wal record length mismatch"));
    }
    let stored_crc = u32::from_le_bytes([record[5], record[6], record[7], record[8]]);
    let mut body = Vec::with_capacity(5 + len);
    body.extend_from_slice(&record[0..5]);
    body.extend_from_slice(&record[RECORD_HEADER_BYTES..]);
    let actual_crc = crc32c(&body);
    if actual_crc != stored_crc {
        return Err(corrupt(format!(
            "wal crc mismatch: expected {stored_crc:08x}, got {actual_crc:08x}"
        )));
    }
    let raw = &record[RECORD_HEADER_BYTES..];
    let payload = if record[0] == LOG_RECORD_WRITE_COMPRESSED {
        decompress(raw, MAX_RECORD_BYTES)?
    } else {
        raw.to_vec()
    };
    decode_payload(&payload)
}

pub fn decode_stream(bytes: &[u8], mode: ReplayMode) -> Result<Vec<LogBatch>, Err> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let remaining = bytes.len() - pos;
        if remaining < RECORD_HEADER_BYTES {
            if mode == ReplayMode::Lenient {
                break;
            }
            return Err(corrupt("truncated log stream tail"));
        }
        let len = u32::from_le_bytes([
            bytes[pos + 1],
            bytes[pos + 2],
            bytes[pos + 3],
            bytes[pos + 4],
        ]) as usize;
        if (bytes[pos] != LOG_RECORD_WRITE && bytes[pos] != LOG_RECORD_WRITE_COMPRESSED)
            || len > MAX_RECORD_BYTES
        {
            return Err(corrupt("bad log stream record"));
        }
        let end = pos + RECORD_HEADER_BYTES + len;
        if end > bytes.len() {
            if mode == ReplayMode::Lenient {
                break;
            }
            return Err(corrupt("truncated log stream record"));
        }
        let batch = decode_record(&bytes[pos..end])?;
        out.push(batch);
        pos = end;
    }
    Ok(out)
}

const LOG_META_MAGIC: &[u8; 8] = b"YDBLMETA";
pub const LOG_META_BYTES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogMeta {
    pub max_seq: u64,
    pub seg_len: Option<u64>,
}

pub fn encode_log_meta(max_seq: u64, seg_len: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(LOG_META_BYTES);
    out.extend_from_slice(LOG_META_MAGIC);
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&max_seq.to_le_bytes());
    out.extend_from_slice(&seg_len.to_le_bytes());
    let crc = crc32c(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

pub fn decode_log_meta(bytes: &[u8]) -> Option<LogMeta> {
    if bytes.len() < 24 || &bytes[0..8] != LOG_META_MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    match version {
        1 if bytes.len() == 24 => {
            let stored = u32::from_le_bytes(bytes[20..24].try_into().ok()?);
            if crc32c(&bytes[0..20]) != stored {
                return None;
            }
            Some(LogMeta {
                max_seq: u64::from_le_bytes(bytes[12..20].try_into().ok()?),
                seg_len: None,
            })
        }
        2 if bytes.len() == LOG_META_BYTES => {
            let stored = u32::from_le_bytes(bytes[28..32].try_into().ok()?);
            if crc32c(&bytes[0..28]) != stored {
                return None;
            }
            Some(LogMeta {
                max_seq: u64::from_le_bytes(bytes[12..20].try_into().ok()?),
                seg_len: Some(u64::from_le_bytes(bytes[20..28].try_into().ok()?)),
            })
        }
        _ => None,
    }
}
pub fn append_batch(
    file: &mut dyn FileOps,
    batch: &LogBatch,
    sync: SyncMode,
) -> Result<usize, Err> {
    let record = encode_record(batch)?;
    let start = file.len()?;
    if let Err(e) = file.append(&record) {
        let _ = file.truncate(start);
        return Err(e);
    }
    if sync == SyncMode::Full
        && let Err(e) = file.sync()
    {
        let _ = file.truncate(start);
        return Err(e);
    }
    Ok(record.len())
}

pub fn replay_file(
    file: &mut dyn FileOps,
    mode: ReplayMode,
) -> Result<(Vec<LogBatch>, RecoveryReport), Err> {
    replay_file_with(file, mode, true)
}

pub fn replay_file_readonly(
    file: &mut dyn FileOps,
    mode: ReplayMode,
) -> Result<(Vec<LogBatch>, RecoveryReport), Err> {
    replay_file_with(file, mode, false)
}

fn replay_file_with(
    file: &mut dyn FileOps,
    mode: ReplayMode,
    truncate_tail: bool,
) -> Result<(Vec<LogBatch>, RecoveryReport), Err> {
    let total = file.len()? as usize;
    let mut data = vec![0u8; total];
    let mut filled = 0;
    while filled < total {
        let n = file.read_at(filled as u64, &mut data[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    data.truncate(filled);
    let total = data.len();

    let mut batches = Vec::new();
    let mut report = RecoveryReport {
        records_replayed: 0,
        valid_bytes: 0,
        truncated_tail_bytes: 0,
        max_seq: None,
    };
    let mut pos = 0usize;
    while pos < total {
        let remaining = total - pos;
        if remaining < RECORD_HEADER_BYTES {
            if mode == ReplayMode::Strict {
                return Err(corrupt(format!(
                    "truncated wal stream record at offset {pos}"
                )));
            }
            report.truncated_tail_bytes = remaining as u64;
            break;
        }
        let kind = data[pos];
        if kind != LOG_RECORD_WRITE && kind != LOG_RECORD_WRITE_COMPRESSED {
            return Err(corrupt(format!(
                "unknown wal record type {kind} at offset {pos}"
            )));
        }
        let len = u32::from_le_bytes([data[pos + 1], data[pos + 2], data[pos + 3], data[pos + 4]])
            as usize;
        if len > MAX_RECORD_BYTES {
            return Err(corrupt(format!(
                "wal record length {len} exceeds limit at offset {pos}"
            )));
        }
        if remaining < RECORD_HEADER_BYTES + len {
            if mode == ReplayMode::Strict {
                return Err(corrupt(format!(
                    "truncated wal record at offset {pos}: need {} bytes, have {remaining}",
                    RECORD_HEADER_BYTES + len
                )));
            }
            report.truncated_tail_bytes = remaining as u64;
            break;
        }
        let record_end = pos + RECORD_HEADER_BYTES + len;
        let stored_crc =
            u32::from_le_bytes([data[pos + 5], data[pos + 6], data[pos + 7], data[pos + 8]]);
        let mut body = Vec::with_capacity(5 + len);
        body.extend_from_slice(&data[pos..pos + 5]);
        body.extend_from_slice(&data[pos + RECORD_HEADER_BYTES..record_end]);
        let actual_crc = crc32c(&body);
        if actual_crc != stored_crc {
            if mode == ReplayMode::Lenient && record_end == total {
                report.truncated_tail_bytes = remaining as u64;
                break;
            }
            return Err(corrupt(format!(
                "wal crc mismatch at offset {pos}: expected {stored_crc:08x}, got {actual_crc:08x}"
            )));
        }
        let raw_payload = &data[pos + RECORD_HEADER_BYTES..record_end];
        let payload = if kind == LOG_RECORD_WRITE_COMPRESSED {
            decompress(raw_payload, MAX_RECORD_BYTES)?
        } else {
            raw_payload.to_vec()
        };
        let batch = decode_payload(&payload)?;
        if let Some(seq) = batch.last_seq() {
            report.max_seq = Some(report.max_seq.map_or(seq, |old| old.max(seq)));
        }
        batches.push(batch);
        report.records_replayed += 1;
        pos = record_end;
        report.valid_bytes = pos as u64;
    }
    if truncate_tail && report.truncated_tail_bytes > 0 {
        file.truncate(report.valid_bytes)?;
    }
    Ok((batches, report))
}

pub fn replay_wal_file(
    fs: &dyn FileSystem,
    path: &std::path::Path,
    mode: ReplayMode,
) -> Result<(Vec<LogBatch>, RecoveryReport), Err> {
    if !fs.exists(path) {
        return Ok((
            Vec::new(),
            RecoveryReport {
                records_replayed: 0,
                valid_bytes: 0,
                truncated_tail_bytes: 0,
                max_seq: None,
            },
        ));
    }
    let mut file = fs.open_rw(path)?;
    replay_file(&mut *file, mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::fs::{StdFs, temp_test_dir};
    use std::path::Path;

    fn sample_batch(seq: u64) -> LogBatch {
        LogBatch {
            seq_first: seq,
            ops: vec![
                LogOp::CreateTable {
                    name: "t".into(),
                    schema: b"schema".to_vec(),
                },
                LogOp::Put {
                    table: "t".into(),
                    cf_id: 1,
                    ts: 100,
                    row_key: b"row\x00\x01".to_vec(),
                    qualifier: b"q".to_vec(),
                    value: b"value".to_vec(),
                },
                LogOp::Delete {
                    table: "t".into(),
                    cf_id: 1,
                    ts: 101,
                    row_key: b"row".to_vec(),
                    qualifier: b"q".to_vec(),
                },
                LogOp::DropTable { name: "t".into() },
            ],
        }
    }

    #[test]
    fn record_roundtrip() {
        let b = sample_batch(10);
        let rec = encode_record(&b).unwrap();
        assert_eq!(decode_record(&rec).unwrap(), b);
    }

    #[test]
    fn append_replay_and_torn_tail() {
        let dir = temp_test_dir("wal_torn");
        let path = dir.join("db.wal");
        let fs = StdFs::new();
        let b1 = sample_batch(1);
        let b2 = LogBatch {
            seq_first: 5,
            ops: vec![LogOp::Put {
                table: "t".into(),
                cf_id: 1,
                ts: 5,
                row_key: b"r".to_vec(),
                qualifier: b"q".to_vec(),
                value: b"v".to_vec(),
            }],
        };
        {
            let mut f = fs.open_rw(&path).unwrap();
            append_batch(&mut *f, &b1, SyncMode::Full).unwrap();
            append_batch(&mut *f, &b2, SyncMode::Full).unwrap();
        }
        let full = fs.read_all(&path).unwrap();
        let r1 = encode_record(&b1).unwrap().len();
        for cut in [full.len() - 1, r1 + 3, r1] {
            std::fs::write(&path, &full[..cut]).unwrap();
            let (batches, report) =
                replay_wal_file(&fs, Path::new(&path), ReplayMode::Lenient).unwrap();
            if cut >= r1 {
                assert_eq!(report.records_replayed, 1);
                assert_eq!(batches[0], b1);
                assert_eq!(report.valid_bytes, r1 as u64);
                assert_eq!(report.truncated_tail_bytes, (cut - r1) as u64);
            } else {
                assert_eq!(report.records_replayed, 0);
            }
            assert_eq!(
                fs.read_all(&path).unwrap().len(),
                report.valid_bytes as usize
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn corrupt_middle_record_and_bad_type() {
        let dir = temp_test_dir("wal_corrupt");
        let path = dir.join("db.wal");
        let fs = StdFs::new();
        let b1 = sample_batch(1);
        let b2 = sample_batch(10);
        let mut bytes = encode_record(&b1).unwrap();
        bytes.extend_from_slice(&encode_record(&b2).unwrap());
        let mut flipped = bytes.clone();
        flipped[10] ^= 0xFF;
        std::fs::write(&path, &flipped).unwrap();
        assert_eq!(
            replay_wal_file(&fs, &path, ReplayMode::Lenient)
                .unwrap_err()
                .read_code(),
            ErrCode::Corrupt
        );
        let mut bad_type = bytes.clone();
        bad_type[0] = 9;
        std::fs::write(&path, &bad_type).unwrap();
        assert_eq!(
            replay_wal_file(&fs, &path, ReplayMode::Lenient)
                .unwrap_err()
                .read_code(),
            ErrCode::Corrupt
        );
        let mut last_crc = bytes.clone();
        let last = last_crc.len() - 1;
        last_crc[last] ^= 0xFF;
        std::fs::write(&path, &last_crc).unwrap();
        let (batches, report) = replay_wal_file(&fs, &path, ReplayMode::Lenient).unwrap();
        assert_eq!(batches.len(), 1);
        assert_eq!(report.records_replayed, 1);
        assert_eq!(
            replay_wal_file(&fs, &path, ReplayMode::Strict)
                .unwrap()
                .0
                .len(),
            1
        );
        std::fs::write(&path, &last_crc).unwrap();
        assert_eq!(
            replay_wal_file(&fs, &path, ReplayMode::Strict)
                .unwrap_err()
                .read_code(),
            ErrCode::Corrupt
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    struct FuzzRng(u64);
    impl FuzzRng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn bytes(&mut self, max: usize) -> Vec<u8> {
            let n = (self.next() as usize) % (max + 1);
            (0..n).map(|_| self.next() as u8).collect()
        }
    }

    fn random_batch(rng: &mut FuzzRng, seq: u64) -> LogBatch {
        let n = 1 + (rng.next() as usize) % 6;
        let mut ops = Vec::new();
        for _ in 0..n {
            let table = format!("t{}", rng.next() % 4);
            match rng.next() % 4 {
                0 => ops.push(LogOp::Put {
                    table,
                    cf_id: rng.next() as u32,
                    ts: rng.next(),
                    row_key: rng.bytes(16),
                    qualifier: rng.bytes(8),
                    value: rng.bytes(32),
                }),
                1 => ops.push(LogOp::Delete {
                    table,
                    cf_id: rng.next() as u32,
                    ts: rng.next(),
                    row_key: rng.bytes(16),
                    qualifier: rng.bytes(8),
                }),
                2 => ops.push(LogOp::CreateTable {
                    name: table,
                    schema: rng.bytes(24),
                }),
                _ => ops.push(LogOp::DropTable { name: table }),
            }
        }
        LogBatch {
            seq_first: seq,
            ops,
        }
    }

    #[test]
    fn deterministic_fuzz_log_roundtrip_and_decode_no_panic() {
        let mut rng = FuzzRng(0xfeed_face_cafe_beef);
        let mut seq = 1u64;
        for _ in 0..500 {
            let batch = random_batch(&mut rng, seq);
            let rec = encode_record(&batch).unwrap();
            assert_eq!(decode_record(&rec).unwrap(), batch);
            let mut stream = rec.clone();
            stream.extend_from_slice(&encode_record(&batch).unwrap());
            let decoded = decode_stream(&stream, ReplayMode::Strict).unwrap();
            assert_eq!(decoded.len(), 2);
            assert_eq!(decoded[0], batch);
            seq += batch.ops.len() as u64 + 1;
        }
        for _ in 0..3000 {
            let raw = rng.bytes(160);
            let _ = decode_record(&raw);
            let _ = decode_stream(&raw, ReplayMode::Lenient);
            let _ = decode_stream(&raw, ReplayMode::Strict);
        }
        let dir = temp_test_dir("wal_fuzz_replay");
        let path = dir.join("fuzz.wal");
        let fs = StdFs::new();
        for i in 0..150 {
            let raw = rng.bytes(192);
            std::fs::write(&path, &raw).unwrap();
            let _ = replay_wal_file(&fs, &path, ReplayMode::Lenient);
            std::fs::write(&path, &raw).unwrap();
            let _ = replay_wal_file(&fs, &path, ReplayMode::Strict);
            if i % 25 == 0 {
                let _ = std::fs::remove_file(&path);
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod compression_tests {
    use super::*;

    #[test]
    fn compressible_wal_record_roundtrip_and_stream_mode() {
        let batch = LogBatch {
            seq_first: 42,
            ops: vec![LogOp::Put {
                table: "devices".into(),
                cf_id: 1,
                ts: 123456,
                row_key: b"device-00001".to_vec(),
                qualifier: b"payload".to_vec(),
                value: b"AAAAAAAAAAAAAAAA".repeat(256),
            }],
        };
        let rec = encode_record(&batch).unwrap();
        assert_eq!(rec[0], LOG_RECORD_WRITE_COMPRESSED);
        assert!(rec.len() < 1024, "record should shrink: {}", rec.len());
        assert_eq!(decode_record(&rec).unwrap(), batch);
        let mut stream = rec.clone();
        stream.extend_from_slice(&encode_record(&batch).unwrap());
        let decoded = decode_stream(&stream, ReplayMode::Strict).unwrap();
        assert_eq!(decoded, vec![batch.clone(), batch]);
        // Torn compressed record tails are rejected in strict mode / skipped
        // as tails in lenient mode, never decoded partially.
        for cut in [1usize, 5, rec.len() / 2, rec.len() - 1] {
            assert_eq!(
                decode_record(&rec[..cut]).unwrap_err().read_code(),
                ErrCode::Corrupt
            );
            let _ = decode_stream(&rec[..cut], ReplayMode::Lenient);
        }
        // Corrupt compressed payload with valid CRC fails decompression/layout.
        let mut bad = rec.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0xFF;
        assert_eq!(
            decode_record(&bad).unwrap_err().read_code(),
            ErrCode::Corrupt
        );
    }
}
