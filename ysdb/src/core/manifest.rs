use crate::core::catalog::{Catalog, TableSchema};
use crate::core::crc32c::crc32c;
use crate::core::error::{Err, ErrCode};
use crate::core::fs::{FileOps, FileSystem};
use std::path::Path;

const SLOT_BYTES: usize = 64 * 1024;
const SLOT_HEADER_BYTES: usize = 16;
const MANIFEST_HEADER_MAGIC: &[u8; 4] = b"MAN1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SstRef {
    pub table: String,
    pub cf_id: u32,
    pub file_id: u64,
    pub level: u32,
    pub entry_count: u64,
    pub seq_min: u64,
    pub seq_max: u64,
    pub min_key: Vec<u8>,
    pub max_key: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct ManifestData {
    pub generation: u64,
    pub next_file_id: u64,
    pub last_seq: u64,
    pub catalog: Catalog,
    pub ssts: Vec<SstRef>,
    pub snapshots: std::collections::BTreeMap<String, u64>,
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
fn put_str(out: &mut Vec<u8>, s: &str) -> Result<(), Err> {
    if s.len() > u16::MAX as usize {
        return Err(Err::new(ErrCode::InvalidArg, "string too long in manifest"));
    }
    put_u16(out, s.len() as u16);
    out.extend_from_slice(s.as_bytes());
    Ok(())
}
fn put_bytes(out: &mut Vec<u8>, b: &[u8]) -> Result<(), Err> {
    if b.len() > u32::MAX as usize {
        return Err(Err::new(ErrCode::InvalidArg, "blob too long in manifest"));
    }
    put_u32(out, b.len() as u32);
    out.extend_from_slice(b);
    Ok(())
}

struct Cur<'a> {
    data: &'a [u8],
    pos: usize,
}
impl<'a> Cur<'a> {
    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], Err> {
        if n > self.remaining() {
            return Err(Err::new(ErrCode::Corrupt, "truncated manifest"));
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
    fn str(&mut self) -> Result<String, Err> {
        let n = self.u16()? as usize;
        let b = self.take(n)?;
        String::from_utf8(b.to_vec())
            .map_err(|_| Err::new(ErrCode::Corrupt, "invalid utf-8 in manifest"))
    }
    fn bytes(&mut self) -> Result<Vec<u8>, Err> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
}

fn encode_payload(data: &ManifestData) -> Result<Vec<u8>, Err> {
    let mut out = Vec::new();
    out.push(2);
    put_u64(&mut out, data.next_file_id);
    put_u64(&mut out, data.last_seq);
    put_u32(&mut out, data.catalog.tables.len() as u32);
    for schema in data.catalog.tables.values() {
        let enc = schema.encode()?;
        put_bytes(&mut out, &enc)?;
    }
    put_u32(&mut out, data.ssts.len() as u32);
    for s in &data.ssts {
        put_str(&mut out, &s.table)?;
        put_u32(&mut out, s.cf_id);
        put_u64(&mut out, s.file_id);
        put_u32(&mut out, s.level);
        put_u64(&mut out, s.entry_count);
        put_u64(&mut out, s.seq_min);
        put_u64(&mut out, s.seq_max);
        put_bytes(&mut out, &s.min_key)?;
        put_bytes(&mut out, &s.max_key)?;
    }
    put_u32(&mut out, data.snapshots.len() as u32);
    for (name, seq) in &data.snapshots {
        put_str(&mut out, name)?;
        put_u64(&mut out, *seq);
    }
    Ok(out)
}

fn decode_payload(payload: &[u8]) -> Result<ManifestData, Err> {
    let mut cur = Cur {
        data: payload,
        pos: 0,
    };
    let version = cur.u8()?;
    if version != 1 && version != 2 {
        return Err(Err::new(
            ErrCode::Corrupt,
            format!("unsupported manifest version {version}"),
        ));
    }
    let next_file_id = cur.u64()?;
    let last_seq = cur.u64()?;
    let ntables = cur.u32()? as usize;
    if ntables > 100_000 {
        return Err(Err::new(ErrCode::Corrupt, "too many tables in manifest"));
    }
    let mut catalog = Catalog::new();
    for _ in 0..ntables {
        let enc = cur.bytes()?;
        let schema = TableSchema::decode(&enc)?;
        catalog.tables.insert(schema.name.clone(), schema);
    }
    let nsst = cur.u32()? as usize;
    if nsst > 1_000_000 {
        return Err(Err::new(ErrCode::Corrupt, "too many ssts in manifest"));
    }
    let mut ssts = Vec::with_capacity(nsst);
    for _ in 0..nsst {
        ssts.push(SstRef {
            table: cur.str()?,
            cf_id: cur.u32()?,
            file_id: cur.u64()?,
            level: cur.u32()?,
            entry_count: cur.u64()?,
            seq_min: cur.u64()?,
            seq_max: cur.u64()?,
            min_key: cur.bytes()?,
            max_key: cur.bytes()?,
        });
    }
    let mut snapshots = std::collections::BTreeMap::new();
    if version >= 2 {
        let nsnap = cur.u32()? as usize;
        if nsnap > 100_000 {
            return Err(Err::new(ErrCode::Corrupt, "too many snapshots in manifest"));
        }
        for _ in 0..nsnap {
            let name = cur.str()?;
            let seq = cur.u64()?;
            if snapshots.insert(name, seq).is_some() {
                return Err(Err::new(
                    ErrCode::Corrupt,
                    "duplicate snapshot name in manifest",
                ));
            }
        }
    }
    if cur.remaining() != 0 {
        return Err(Err::new(ErrCode::Corrupt, "trailing bytes in manifest"));
    }
    Ok(ManifestData {
        generation: 0,
        next_file_id,
        last_seq,
        catalog,
        ssts,
        snapshots,
    })
}

fn encode_slot(data: &ManifestData) -> Result<Vec<u8>, Err> {
    let payload = encode_payload(data)?;
    if payload.len() + SLOT_HEADER_BYTES > SLOT_BYTES {
        return Err(Err::new(
            ErrCode::InvalidArg,
            "manifest payload exceeds 64 KiB slot",
        ));
    }
    let mut out = Vec::with_capacity(SLOT_HEADER_BYTES + 4 + payload.len());
    out.extend_from_slice(MANIFEST_HEADER_MAGIC);
    out.extend_from_slice(&data.generation.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    let crc = crc32c(&payload);
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

fn read_slot(file: &mut dyn FileOps, offset: u64) -> Result<Option<ManifestData>, Err> {
    let len = file.len()?;
    if len < offset + SLOT_HEADER_BYTES as u64 {
        return Ok(None);
    }
    let mut head = [0u8; SLOT_HEADER_BYTES];
    if file.read_at(offset, &mut head)? != SLOT_HEADER_BYTES {
        return Ok(None);
    }
    if &head[0..4] != MANIFEST_HEADER_MAGIC {
        return Ok(None);
    }
    let generation = u64::from_le_bytes(head[4..12].try_into().unwrap());
    let payload_len = u32::from_le_bytes([head[12], head[13], head[14], head[15]]) as usize;
    if payload_len + SLOT_HEADER_BYTES > SLOT_BYTES {
        return Ok(None);
    }
    let mut body = vec![0u8; 4 + payload_len];
    let mut filled = 0;
    while filled < body.len() {
        let n = file.read_at(
            offset + SLOT_HEADER_BYTES as u64 + filled as u64,
            &mut body[filled..],
        )?;
        if n == 0 {
            return Ok(None);
        }
        filled += n;
    }
    let crc = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
    let payload = &body[4..];
    if crc32c(payload) != crc {
        return Ok(None);
    }
    match decode_payload(payload) {
        Ok(mut d) => {
            d.generation = generation;
            Ok(Some(d))
        }
        Err(_) => Ok(None),
    }
}

/// Load both manifest generations as `(older, newer)`. A single valid slot is
/// returned as `(None, Some(slot))`. Both generations must be retained so a
/// fallback after corruption of the newest slot still has its files and logs.
pub fn load_manifest_generations_status(
    fs: &dyn FileSystem,
    path: &Path,
) -> Result<(Option<ManifestData>, Option<ManifestData>, bool), Err> {
    if !fs.exists(path) {
        return Ok((None, None, false));
    }
    let mut file = fs.open_read(path)?;
    let len = file.len()?;
    if len == 0 {
        return Err(Err::new(
            ErrCode::Corrupt,
            "manifest file exists but is empty",
        ));
    }
    let a = read_slot(&mut *file, 0)?;
    let b = read_slot(&mut *file, SLOT_BYTES as u64)?;
    let corrupt = a.is_none() || (b.is_none() && len > SLOT_BYTES as u64);
    match (a, b) {
        (None, None) => Err(Err::new(
            ErrCode::Corrupt,
            "manifest slots are both invalid",
        )),
        (Some(a), None) => Ok((None, Some(a), corrupt)),
        (None, Some(b)) => Ok((None, Some(b), corrupt)),
        (Some(a), Some(b)) => {
            let (older, newer) = if a.generation >= b.generation {
                (Some(b), Some(a))
            } else {
                (Some(a), Some(b))
            };
            Ok((older, newer, corrupt))
        }
    }
}

pub fn load_manifest_generations(
    fs: &dyn FileSystem,
    path: &Path,
) -> Result<(Option<ManifestData>, Option<ManifestData>), Err> {
    let (older, newer, _) = load_manifest_generations_status(fs, path)?;
    Ok((older, newer))
}

pub fn load_manifest(fs: &dyn FileSystem, path: &Path) -> Result<Option<ManifestData>, Err> {
    Ok(load_manifest_generations(fs, path)?.1)
}

pub fn save_manifest(fs: &dyn FileSystem, path: &Path, data: &mut ManifestData) -> Result<(), Err> {
    let mut file = fs.open_rw(path)?;
    let existing_a = read_slot(&mut *file, 0)?;
    let existing_b = read_slot(&mut *file, SLOT_BYTES as u64)?;
    let gen_a = existing_a.as_ref().map(|d| d.generation);
    let gen_b = existing_b.as_ref().map(|d| d.generation);
    let max_gen = gen_a.unwrap_or(0).max(gen_b.unwrap_or(0));
    // Always overwrite the older (or invalid) slot so the newest valid
    // generation survives a crash during the next manifest write.
    let target_slot = match (gen_a, gen_b) {
        (None, None) => 0,
        (None, Some(_)) => 0,
        (Some(_), None) => 1,
        (Some(a), Some(b)) if a < b => 0,
        (Some(_), Some(_)) => 1,
    };
    let new_gen = max_gen + 1;
    data.generation = new_gen;
    let slot = encode_slot(data)?;
    file.write_at((target_slot * SLOT_BYTES) as u64, &slot)?;
    file.sync()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::catalog::TableSchema;
    use crate::core::fs::{StdFs, temp_test_dir};

    #[test]
    fn dual_slot_roundtrip_and_pick_latest() {
        let dir = temp_test_dir("manifest");
        let path = dir.join("m");
        let fs = StdFs::new();
        let mut d = ManifestData {
            generation: 0,
            next_file_id: 1,
            last_seq: 5,
            catalog: Catalog::new(),
            snapshots: std::collections::BTreeMap::new(),
            ssts: vec![SstRef {
                table: "t".into(),
                cf_id: 1,
                file_id: 1,
                level: 0,
                entry_count: 10,
                seq_min: 1,
                seq_max: 5,
                min_key: b"a".to_vec(),
                max_key: b"z".to_vec(),
            }],
        };
        d.catalog.create_table(TableSchema::simple("t")).unwrap();
        save_manifest(&fs, &path, &mut d).unwrap();
        assert_eq!(d.generation, 1);
        let loaded = load_manifest(&fs, &path).unwrap().unwrap();
        assert_eq!(loaded.generation, 1);
        assert_eq!(loaded.ssts, d.ssts);
        d.last_seq = 50;
        d.ssts.clear();
        save_manifest(&fs, &path, &mut d).unwrap();
        assert_eq!(d.generation, 2);
        let loaded = load_manifest(&fs, &path).unwrap().unwrap();
        assert_eq!(loaded.generation, 2);
        assert_eq!(loaded.last_seq, 50);
        assert!(loaded.ssts.is_empty());

        // Third save must return to slot A so the previous generation (slot B)
        // remains readable if slot A is torn.
        d.last_seq = 60;
        save_manifest(&fs, &path, &mut d).unwrap();
        assert_eq!(d.generation, 3);
        let bytes = fs.read_all(&path).unwrap();
        assert_eq!(u64::from_le_bytes(bytes[4..12].try_into().unwrap()), 3);
        assert_eq!(
            u64::from_le_bytes(bytes[SLOT_BYTES + 4..SLOT_BYTES + 12].try_into().unwrap()),
            2
        );
        let mut bad_new = bytes.clone();
        bad_new[0] = b'X';
        std::fs::write(&path, &bad_new).unwrap();
        let loaded = load_manifest(&fs, &path).unwrap().unwrap();
        assert_eq!(loaded.generation, 2);
        assert_eq!(loaded.last_seq, 50);

        let mut bad_old = bytes.clone();
        bad_old[SLOT_BYTES] = b'X';
        std::fs::write(&path, &bad_old).unwrap();
        let loaded = load_manifest(&fs, &path).unwrap().unwrap();
        assert_eq!(loaded.generation, 3);
        assert_eq!(loaded.last_seq, 60);

        let mut both_bad = bytes;
        both_bad[0] = b'X';
        both_bad[SLOT_BYTES] = b'X';
        std::fs::write(&path, &both_bad).unwrap();
        assert_eq!(
            load_manifest(&fs, &path).unwrap_err().read_code(),
            ErrCode::Corrupt
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
