use crate::core::compress::{compress, decompress};
use crate::core::crc32c::crc32c;
use crate::core::error::{Err, ErrCode};
use crate::core::fs::{FileOps, FileSystem};
use crate::core::types::MemEntry;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Mutex;

const SST_MAGIC: &[u8; 8] = b"YSSST001";
const SST_VERSION: u32 = 4;
const FOOTER_BYTES: usize = 40;
const BLOCK_HEADER_BYTES: usize = 8;
const BLOCK_DATA: u8 = 1;
const BLOCK_INDEX: u8 = 2;
const BLOCK_BLOOM: u8 = 3;
const BLOCK_META: u8 = 4;
const BLOCK_DATA_LZ: u8 = 5;
const TARGET_BLOCK_BYTES: usize = 4096;
const RESTART_INTERVAL: usize = 16;
const MAX_BLOCK_BYTES: usize = 64 * 1024 * 1024;

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_bytes(out: &mut Vec<u8>, data: &[u8]) -> Result<(), Err> {
    if data.len() > u32::MAX as usize {
        return Err(Err::new(ErrCode::InvalidArg, "field too large for sstable"));
    }
    put_u32(out, data.len() as u32);
    out.extend_from_slice(data);
    Ok(())
}

struct Cur<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cur<'a> {
    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], Err> {
        if self.pos > self.data.len() || n > self.remaining() {
            return Err(Err::new(ErrCode::Corrupt, "truncated sstable block"));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, Err> {
        Ok(self.take(1)?[0])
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
}

fn encode_entry(key: &[u8], entry: &MemEntry, out: &mut Vec<u8>) {
    put_u32(out, key.len() as u32);
    out.extend_from_slice(key);
    match &entry.value {
        Some(v) => {
            out.push(1);
            put_u32(out, v.len() as u32);
            out.extend_from_slice(v);
        }
        None => out.push(0),
    }
}

fn make_entry(key: &[u8], value: Option<Vec<u8>>) -> Result<MemEntry, Err> {
    let n = key.len();
    if n < 16 {
        return Err(Err::new(ErrCode::Corrupt, "sstable key too short"));
    }
    let raw_seq = u64::from_be_bytes(key[n - 8..n].try_into().unwrap());
    let raw_ts = u64::from_be_bytes(key[n - 16..n - 8].try_into().unwrap());
    Ok(MemEntry {
        ts: !raw_ts,
        seq: !raw_seq,
        value,
    })
}

struct BlockLayout {
    count: usize,
    slots_start: usize,
    slot_count: usize,
    entries_start: usize,
}

fn block_layout(payload: &[u8]) -> Result<BlockLayout, Err> {
    if payload.len() < 12 {
        return Err(Err::new(ErrCode::Corrupt, "truncated sstable block header"));
    }
    let count = u32::from_le_bytes(payload[0..4].try_into().unwrap()) as usize;
    let slot_count = u32::from_le_bytes(payload[4..8].try_into().unwrap()) as usize;
    if count > 10_000_000 || slot_count > 10_000_000 {
        return Err(Err::new(ErrCode::Corrupt, "sstable block too large"));
    }
    let slots_start = 8usize;
    let after_slots = slots_start + slot_count * 4;
    if after_slots + 4 > payload.len() {
        return Err(Err::new(ErrCode::Corrupt, "truncated sstable hash table"));
    }
    let restarts =
        u32::from_le_bytes(payload[after_slots..after_slots + 4].try_into().unwrap()) as usize;
    let entries_start = after_slots + 4 + restarts * 4;
    if entries_start > payload.len() {
        return Err(Err::new(ErrCode::Corrupt, "bad sstable restart table"));
    }
    Ok(BlockLayout {
        count,
        slots_start,
        slot_count,
        entries_start,
    })
}

fn decode_entries(payload: &[u8]) -> Result<Vec<(Vec<u8>, MemEntry)>, Err> {
    let layout = block_layout(payload)?;
    let mut cur = Cur {
        data: payload,
        pos: layout.entries_start,
    };
    let mut out = Vec::with_capacity(layout.count.min(1024));
    for _ in 0..layout.count {
        let klen = cur.u32()? as usize;
        let key = cur.take(klen)?.to_vec();
        let kind = cur.u8()?;
        let value = match kind {
            0 => None,
            1 => {
                let vlen = cur.u32()? as usize;
                Some(cur.take(vlen)?.to_vec())
            }
            _ => return Err(Err::new(ErrCode::Corrupt, "bad sstable entry kind")),
        };
        out.push((key.clone(), make_entry(&key, value)?));
    }
    if cur.remaining() != 0 {
        return Err(Err::new(ErrCode::Corrupt, "trailing bytes in data block"));
    }
    Ok(out)
}

fn block_hash_get(payload: &[u8], key: &[u8]) -> Result<Option<MemEntry>, Err> {
    let layout = block_layout(payload)?;
    if layout.slot_count == 0 {
        return Ok(None);
    }
    let mask = layout.slot_count - 1;
    let mut idx = (hash64(key) as usize) & mask;
    for _ in 0..layout.slot_count {
        let slot_pos = layout.slots_start + idx * 4;
        let off = u32::from_le_bytes(payload[slot_pos..slot_pos + 4].try_into().unwrap()) as usize;
        if off == u32::MAX as usize {
            return Ok(None);
        }
        let mut cur = Cur {
            data: payload,
            pos: layout.entries_start + off,
        };
        let klen = cur.u32()? as usize;
        let found_key = cur.take(klen)?;
        if found_key == key {
            let kind = cur.u8()?;
            let value = match kind {
                0 => None,
                1 => {
                    let vlen = cur.u32()? as usize;
                    Some(cur.take(vlen)?.to_vec())
                }
                _ => return Err(Err::new(ErrCode::Corrupt, "bad sstable entry kind")),
            };
            return Ok(Some(make_entry(key, value)?));
        }
        idx = (idx + 1) & mask;
    }
    Ok(None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BloomFilter {
    pub bits: Vec<u8>,
    pub bit_count: u64,
    pub k: u32,
}

impl BloomFilter {
    pub fn build(keys: impl Iterator<Item = Vec<u8>>, bits_per_key: u32) -> Self {
        let all: Vec<Vec<u8>> = keys.collect();
        let bit_count = ((all.len() as u64).max(1) * bits_per_key.max(1) as u64).max(64);
        let k = 7u32.min(((bits_per_key as f64) * 0.69).round().max(1.0) as u32);
        let mut bits = vec![0u8; bit_count.div_ceil(8) as usize];
        for key in &all {
            for i in 0..k {
                let idx = bloom_hash(key, i) % bit_count;
                bits[(idx / 8) as usize] |= 1u8 << (idx % 8);
            }
        }
        Self { bits, bit_count, k }
    }

    pub fn may_contain(&self, key: &[u8]) -> bool {
        if self.bit_count == 0 {
            return true;
        }
        for i in 0..self.k {
            let idx = bloom_hash(key, i) % self.bit_count;
            if (self.bits[(idx / 8) as usize] & (1u8 << (idx % 8))) == 0 {
                return false;
            }
        }
        true
    }
}

fn hash64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    h
}

fn bloom_hash(key: &[u8], i: u32) -> u64 {
    let h1 = hash64(key);
    let h2 = hash64(key).rotate_left(17) | 1;
    h1.wrapping_add((i as u64).wrapping_mul(h2))
}

#[derive(Debug, Clone)]
struct IndexEntry {
    max_key: Vec<u8>,
    offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsTableMeta {
    pub table: String,
    pub cf_id: u32,
    pub level: u32,
    pub entry_count: u64,
    pub seq_min: u64,
    pub seq_max: u64,
    pub min_key: Vec<u8>,
    pub max_key: Vec<u8>,
}

pub struct SsTable {
    file: Box<dyn FileOps>,
    cache: Mutex<HashMap<u64, Vec<u8>>>,
    index: Vec<IndexEntry>,
    bloom: BloomFilter,
    meta: SsTableMeta,
    pub verify_all: bool,
}

fn encode_block(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(BLOCK_HEADER_BYTES + 1 + payload.len());
    put_u32(&mut out, (payload.len() + 1) as u32);
    put_u32(&mut out, crc32c(payload));
    out.push(kind);
    out.extend_from_slice(payload);
    out
}

fn read_block(file: &dyn FileOps, offset: u64, expect_kind: u8) -> Result<Vec<u8>, Err> {
    let mut header = [0u8; BLOCK_HEADER_BYTES];
    if file.read_at(offset, &mut header)? != BLOCK_HEADER_BYTES {
        return Err(Err::new(ErrCode::Corrupt, "truncated sstable block header"));
    }
    let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let stored_crc = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if len == 0 || len - 1 > MAX_BLOCK_BYTES {
        return Err(Err::new(ErrCode::Corrupt, "bad sstable block length"));
    }
    let mut body = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        let pos = offset
            .checked_add(BLOCK_HEADER_BYTES as u64)
            .and_then(|base| base.checked_add(filled as u64))
            .ok_or_else(|| Err::new(ErrCode::Corrupt, "sstable block offset overflow"))?;
        let n = file.read_at(pos, &mut body[filled..])?;
        if n == 0 {
            return Err(Err::new(ErrCode::Corrupt, "truncated sstable block body"));
        }
        filled += n;
    }
    let kind = body[0];
    let compressed = expect_kind == BLOCK_DATA && kind == BLOCK_DATA_LZ;
    if kind != expect_kind && !compressed {
        return Err(Err::new(ErrCode::Corrupt, "unexpected sstable block kind"));
    }
    let payload = &body[1..];
    let actual_crc = crc32c(payload);
    if actual_crc != stored_crc {
        return Err(Err::new(
            ErrCode::Corrupt,
            format!("sstable block crc mismatch at {offset}"),
        ));
    }
    if compressed {
        decompress(payload, MAX_BLOCK_BYTES)
    } else {
        Ok(payload.to_vec())
    }
}

pub fn write_sstable(
    fs: &dyn FileSystem,
    path: &Path,
    table: &str,
    cf_id: u32,
    level: u32,
    entries: &BTreeMap<Vec<u8>, MemEntry>,
) -> Result<SsTableMeta, Err> {
    let mut out = Vec::new();
    let mut index = Vec::new();
    let mut block_buf = Vec::new();
    let mut block_entries = 0usize;
    let mut restart_offsets = Vec::new();
    let mut block_entry_offsets: Vec<u32> = Vec::new();
    let mut block_hashes: Vec<u64> = Vec::new();
    let mut max_key = Vec::new();
    let mut meta = SsTableMeta {
        table: table.to_string(),
        cf_id,
        level,
        entry_count: 0,
        seq_min: u64::MAX,
        seq_max: 0,
        min_key: Vec::new(),
        max_key: Vec::new(),
    };

    let flush_block = |out: &mut Vec<u8>,
                       block_buf: &mut Vec<u8>,
                       block_entries: &mut usize,
                       restart_offsets: &mut Vec<u32>,
                       block_entry_offsets: &mut Vec<u32>,
                       block_hashes: &mut Vec<u64>,
                       max_key: &mut Vec<u8>,
                       index: &mut Vec<IndexEntry>|
     -> Result<(), Err> {
        if *block_entries == 0 {
            return Ok(());
        }
        let slot_count = if *block_entries == 0 {
            0
        } else {
            (*block_entries * 2).next_power_of_two().max(8)
        };
        let mask = slot_count - 1;
        let mut slots = vec![u32::MAX; slot_count];
        for (i, off) in block_entry_offsets.iter().enumerate() {
            let mut idx = (block_hashes[i] as usize) & mask;
            while slots[idx] != u32::MAX {
                idx = (idx + 1) & mask;
            }
            slots[idx] = *off;
        }
        let payload_est = 12 + slots.len() * 4 + restart_offsets.len() * 4 + block_buf.len();
        if payload_est + 1 > MAX_BLOCK_BYTES {
            return Err(Err::new(
                ErrCode::InvalidArg,
                "sstable block exceeds maximum size",
            ));
        }
        let mut payload = Vec::with_capacity(payload_est);
        put_u32(&mut payload, *block_entries as u32);
        put_u32(&mut payload, slot_count as u32);
        for s in &slots {
            put_u32(&mut payload, *s);
        }
        put_u32(&mut payload, restart_offsets.len() as u32);
        for o in restart_offsets.iter() {
            put_u32(&mut payload, *o);
        }
        payload.extend_from_slice(block_buf);
        let offset = out.len() as u64;
        let block = if let Some(compressed) = compress(&payload) {
            encode_block(BLOCK_DATA_LZ, &compressed)
        } else {
            encode_block(BLOCK_DATA, &payload)
        };
        out.extend_from_slice(&block);
        index.push(IndexEntry {
            max_key: std::mem::take(max_key),
            offset,
        });
        block_buf.clear();
        *block_entries = 0;
        restart_offsets.clear();
        block_entry_offsets.clear();
        block_hashes.clear();
        Ok(())
    };

    for (key, entry) in entries {
        if entries.is_empty() {
            break;
        }
        if block_entries == 0 {
            meta.min_key = key.clone();
        }
        if block_entries > 0 && block_buf.len() >= TARGET_BLOCK_BYTES {
            flush_block(
                &mut out,
                &mut block_buf,
                &mut block_entries,
                &mut restart_offsets,
                &mut block_entry_offsets,
                &mut block_hashes,
                &mut max_key,
                &mut index,
            )?;
        }
        if block_entries.is_multiple_of(RESTART_INTERVAL) {
            restart_offsets.push(block_buf.len() as u32);
        }
        block_entry_offsets.push(block_buf.len() as u32);
        block_hashes.push(hash64(key));
        encode_entry(key, entry, &mut block_buf);
        block_entries += 1;
        max_key = key.clone();
        meta.entry_count += 1;
        meta.seq_min = meta.seq_min.min(entry.seq);
        meta.seq_max = meta.seq_max.max(entry.seq);
        meta.max_key = key.clone();
    }
    flush_block(
        &mut out,
        &mut block_buf,
        &mut block_entries,
        &mut restart_offsets,
        &mut block_entry_offsets,
        &mut block_hashes,
        &mut max_key,
        &mut index,
    )?;
    if entries.is_empty() {
        meta.seq_min = 0;
    }

    let mut index_payload = Vec::new();
    put_u32(&mut index_payload, index.len() as u32);
    for e in &index {
        put_bytes(&mut index_payload, &e.max_key)?;
        put_u64(&mut index_payload, e.offset);
    }
    let index_off = out.len() as u64;
    out.extend_from_slice(&encode_block(BLOCK_INDEX, &index_payload));

    let bloom = BloomFilter::build(entries.keys().cloned(), 10);
    let mut bloom_payload = Vec::new();
    put_u32(&mut bloom_payload, bloom.k);
    put_u64(&mut bloom_payload, bloom.bit_count);
    put_u32(&mut bloom_payload, bloom.bits.len() as u32);
    bloom_payload.extend_from_slice(&bloom.bits);
    let bloom_off = out.len() as u64;
    out.extend_from_slice(&encode_block(BLOCK_BLOOM, &bloom_payload));

    let mut meta_payload = Vec::new();
    put_bytes(&mut meta_payload, meta.table.as_bytes())?;
    put_u32(&mut meta_payload, meta.cf_id);
    put_u32(&mut meta_payload, meta.level);
    put_u64(&mut meta_payload, meta.entry_count);
    put_u64(&mut meta_payload, meta.seq_min);
    put_u64(&mut meta_payload, meta.seq_max);
    put_bytes(&mut meta_payload, &meta.min_key)?;
    put_bytes(&mut meta_payload, &meta.max_key)?;
    let meta_off = out.len() as u64;
    out.extend_from_slice(&encode_block(BLOCK_META, &meta_payload));

    let mut footer = Vec::new();
    footer.extend_from_slice(SST_MAGIC);
    put_u32(&mut footer, SST_VERSION);
    put_u64(&mut footer, index_off);
    put_u64(&mut footer, bloom_off);
    put_u64(&mut footer, meta_off);
    let fcrc = crc32c(&footer);
    put_u32(&mut footer, fcrc);
    out.extend_from_slice(&footer);

    let mut f = fs.create_new(path)?;
    f.write_at(0, &out)?;
    f.sync()?;
    Ok(meta)
}

impl SsTable {
    pub fn open(fs: &dyn FileSystem, path: &Path, verify_all: bool) -> Result<Self, Err> {
        let file = fs.open_read(path)?;
        let len = file.len()?;
        if len < FOOTER_BYTES as u64 {
            return Err(Err::new(ErrCode::Corrupt, "sstable too short"));
        }
        let mut footer = [0u8; FOOTER_BYTES];
        if file.read_at(len - FOOTER_BYTES as u64, &mut footer)? != FOOTER_BYTES {
            return Err(Err::new(ErrCode::Corrupt, "truncated sstable footer"));
        }
        if &footer[0..8] != SST_MAGIC {
            return Err(Err::new(ErrCode::Corrupt, "bad sstable magic"));
        }
        let version = u32::from_le_bytes([footer[8], footer[9], footer[10], footer[11]]);
        let stored_crc = u32::from_le_bytes([footer[36], footer[37], footer[38], footer[39]]);
        if crc32c(&footer[0..36]) != stored_crc {
            return Err(Err::new(ErrCode::Corrupt, "sstable footer crc mismatch"));
        }
        if version != 3 && version != SST_VERSION {
            return Err(Err::new(
                ErrCode::Corrupt,
                format!("unsupported sstable version {version}"),
            ));
        }
        let index_off = u64::from_le_bytes(footer[12..20].try_into().unwrap());
        let bloom_off = u64::from_le_bytes(footer[20..28].try_into().unwrap());
        let meta_off = u64::from_le_bytes(footer[28..36].try_into().unwrap());
        let data_end = len - FOOTER_BYTES as u64;
        for off in [index_off, bloom_off, meta_off] {
            if off > data_end || off.checked_add(BLOCK_HEADER_BYTES as u64).is_none() {
                return Err(Err::new(
                    ErrCode::Corrupt,
                    "sstable block offset out of range",
                ));
            }
        }

        let index_payload = read_block(&*file, index_off, BLOCK_INDEX)?;
        let mut cur = Cur {
            data: &index_payload,
            pos: 0,
        };
        let n = cur.u32()? as usize;
        if n > 1_000_000 {
            return Err(Err::new(ErrCode::Corrupt, "too many index entries"));
        }
        let mut index = Vec::with_capacity(n);
        for _ in 0..n {
            let max_key = cur.bytes()?;
            let offset = cur.u64()?;
            if offset > data_end || offset.checked_add(BLOCK_HEADER_BYTES as u64).is_none() {
                return Err(Err::new(
                    ErrCode::Corrupt,
                    "sstable data block offset out of range",
                ));
            }
            index.push(IndexEntry { max_key, offset });
        }
        if cur.remaining() != 0 {
            return Err(Err::new(ErrCode::Corrupt, "trailing bytes in index block"));
        }

        let bloom_payload = read_block(&*file, bloom_off, BLOCK_BLOOM)?;
        let mut cur = Cur {
            data: &bloom_payload,
            pos: 0,
        };
        let k = cur.u32()?;
        let bit_count = cur.u64()?;
        let bit_len = cur.u32()? as usize;
        let bits = cur.take(bit_len)?.to_vec();
        if cur.remaining() != 0
            || bit_len * 8 < bit_count as usize
            || k == 0
            || k > 64
            || bit_count == 0
        {
            return Err(Err::new(ErrCode::Corrupt, "bad bloom block"));
        }
        let bloom = BloomFilter { bits, bit_count, k };

        let meta_payload = read_block(&*file, meta_off, BLOCK_META)?;
        let mut cur = Cur {
            data: &meta_payload,
            pos: 0,
        };
        let meta = SsTableMeta {
            table: String::from_utf8(cur.bytes()?)
                .map_err(|_| Err::new(ErrCode::Corrupt, "bad sstable table name"))?,
            cf_id: cur.u32()?,
            level: cur.u32()?,
            entry_count: cur.u64()?,
            seq_min: cur.u64()?,
            seq_max: cur.u64()?,
            min_key: cur.bytes()?,
            max_key: cur.bytes()?,
        };
        if cur.remaining() != 0 {
            return Err(Err::new(ErrCode::Corrupt, "trailing bytes in meta block"));
        }

        if verify_all {
            for e in &index {
                let payload = read_block(&*file, e.offset, BLOCK_DATA)?;
                decode_entries(&payload)?;
            }
        }
        Ok(Self {
            file,
            cache: Mutex::new(HashMap::new()),
            index,
            bloom,
            meta,
            verify_all,
        })
    }

    pub fn meta(&self) -> &SsTableMeta {
        &self.meta
    }

    fn read_block_cached(&self, offset: u64) -> Result<Vec<u8>, Err> {
        if let Some(v) = self.cache.lock().unwrap().get(&offset) {
            return Ok(v.clone());
        }
        let payload = read_block(&*self.file, offset, BLOCK_DATA)?;
        let mut c = self.cache.lock().unwrap();
        if c.len() >= 64 {
            c.clear();
        }
        c.insert(offset, payload.clone());
        Ok(payload)
    }

    fn read_block_entries(&self, index_pos: usize) -> Result<Vec<(Vec<u8>, MemEntry)>, Err> {
        let off = self.index[index_pos].offset;
        let payload = self.read_block_cached(off)?;
        decode_entries(&payload)
    }

    pub fn get(&self, key: &[u8]) -> Result<Option<MemEntry>, Err> {
        if self.index.is_empty() || !self.bloom.may_contain(key) {
            return Ok(None);
        }
        if key < self.meta.min_key.as_slice() || key > self.meta.max_key.as_slice() {
            return Ok(None);
        }
        let mut lo = 0usize;
        let mut hi = self.index.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.index[mid].max_key.as_slice() < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo >= self.index.len() {
            return Ok(None);
        }
        let off = self.index[lo].offset;
        let payload = self.read_block_cached(off)?;
        block_hash_get(&payload, key)
    }

    pub fn entries(&self) -> Result<Vec<(Vec<u8>, MemEntry)>, Err> {
        let mut out = Vec::new();
        for i in 0..self.index.len() {
            out.extend(self.read_block_entries(i)?);
        }
        Ok(out)
    }

    pub fn scan(&self, start: &[u8], end: &[u8]) -> Result<Vec<(Vec<u8>, MemEntry)>, Err> {
        self.scan_from(start, Some(end))
    }

    pub fn scan_from(
        &self,
        start: &[u8],
        end: Option<&[u8]>,
    ) -> Result<Vec<(Vec<u8>, MemEntry)>, Err> {
        let mut out = Vec::new();
        if self.index.is_empty() {
            return Ok(out);
        }
        // Whole-file range skip plus binary search for the first candidate
        // block keeps narrow cell reads O(log blocks) instead of walking the
        // complete block index for every SST.
        if self.meta.max_key.as_slice() < start {
            return Ok(out);
        }
        if let Some(e) = end
            && self.meta.min_key.as_slice() >= e
        {
            return Ok(out);
        }
        let mut lo = 0usize;
        let mut hi = self.index.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.index[mid].max_key.as_slice() < start {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        for i in lo..self.index.len() {
            if let Some(e) = end
                && i > 0
                && self.index[i - 1].max_key.as_slice() >= e
            {
                break;
            }
            let entries = self.read_block_entries(i)?;
            for (k, e) in entries {
                if k.as_slice() >= start && end.is_none_or(|end_key| k.as_slice() < end_key) {
                    out.push((k, e));
                }
            }
            if let Some(e) = end
                && self.index[i].max_key.as_slice() >= e
            {
                break;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::fs::{StdFs, temp_test_dir};
    use crate::core::keys::{InternalKey, encode_key};
    use crate::core::types::MemEntry;

    fn make_key(row: &str, cf: u32, q: &str, ts: u64, seq: u64) -> Vec<u8> {
        encode_key(&InternalKey {
            row_key: row.as_bytes().to_vec(),
            cf_id: cf,
            qualifier: q.as_bytes().to_vec(),
            ts,
            seq,
        })
    }

    fn sample_entries(n: usize) -> BTreeMap<Vec<u8>, MemEntry> {
        let mut m = BTreeMap::new();
        for i in 0..n {
            let row = format!("row-{i:04}");
            for v in 0..3u64 {
                let ts = 1000 + v;
                let seq = i as u64 * 10 + v;
                m.insert(
                    make_key(&row, 1, "col", ts, seq),
                    MemEntry {
                        ts,
                        seq,
                        value: if v == 2 {
                            None
                        } else {
                            Some(format!("v-{i}-{v}").into_bytes())
                        },
                    },
                );
            }
        }
        m
    }

    #[test]
    fn write_open_get_scan() {
        let dir = temp_test_dir("sst_basic");
        let path = dir.join("1.sst");
        let fs = StdFs::new();
        let entries = sample_entries(50);
        let meta = write_sstable(&fs, &path, "t", 1, 0, &entries).unwrap();
        assert_eq!(meta.entry_count, 150);
        assert_eq!(meta.cf_id, 1);
        let t = SsTable::open(&fs, &path, true).unwrap();
        assert_eq!(t.meta().entry_count, 150);
        for (k, e) in entries.iter().take(5) {
            assert_eq!(t.get(k).unwrap().as_ref(), Some(e));
        }
        let missing = make_key("row-9999", 1, "col", 1, 1);
        assert_eq!(t.get(&missing).unwrap(), None);
        let start = make_key("row-0010", 1, "col", u64::MAX, u64::MAX);
        let end = b"row-0020\x00\x00".to_vec();
        let got = t.scan(&start, &end).unwrap();
        assert_eq!(got.len(), 30);
        assert!(got.windows(2).all(|w| w[0].0 < w[1].0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn empty_table_roundtrip() {
        let dir = temp_test_dir("sst_empty");
        let path = dir.join("empty.sst");
        let fs = StdFs::new();
        let entries = BTreeMap::new();
        let meta = write_sstable(&fs, &path, "t", 1, 0, &entries).unwrap();
        assert_eq!(meta.entry_count, 0);
        let t = SsTable::open(&fs, &path, true).unwrap();
        assert_eq!(t.get(b"anything").unwrap(), None);
        assert!(t.scan(b"a", b"z").unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn corruption_is_reported() {
        let dir = temp_test_dir("sst_corrupt");
        let path = dir.join("bad.sst");
        let fs = StdFs::new();
        let entries = sample_entries(10);
        write_sstable(&fs, &path, "t", 1, 0, &entries).unwrap();
        let good = fs.read_all(&path).unwrap();
        for pos in [0usize, 10, good.len() / 2, good.len() - 41, good.len() - 1] {
            let mut bad = good.clone();
            bad[pos] ^= 0x5A;
            let p = dir.join(format!("bad_{pos}.sst"));
            std::fs::write(&p, &bad).unwrap();
            assert!(
                SsTable::open(&fs, &p, true).is_err(),
                "pos {pos} should fail"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bloom_filter_behavior() {
        let keys: Vec<Vec<u8>> = (0..100).map(|i| format!("key-{i}").into_bytes()).collect();
        let bloom = BloomFilter::build(keys.clone().into_iter(), 10);
        for k in &keys {
            assert!(bloom.may_contain(k));
        }
        let mut false_positives = 0;
        for i in 1000..1100 {
            let k = format!("absent-{i}").into_bytes();
            if bloom.may_contain(&k) {
                false_positives += 1;
            }
        }
        assert!(false_positives < 20);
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

    #[test]
    fn deterministic_fuzz_sst_block_decode_no_panic() {
        let mut rng = FuzzRng(0x0bad_f00d_1234_5678);
        for _ in 0..3000 {
            let payload = rng.bytes(220);
            let _ = block_layout(&payload);
            let _ = decode_entries(&payload);
            let _ = block_hash_get(&payload, b"some-key");
        }
    }

    #[test]
    fn deterministic_differential_random_sst_against_btreemap() {
        let mut rng = FuzzRng(0x9988_7766_5544_3322);
        for seed in 0..12 {
            let dir = temp_test_dir(&format!("sst_diff_{seed}"));
            let path = dir.join("x.sst");
            let fs = StdFs::new();
            let mut map = BTreeMap::new();
            for _ in 0..(30 + rng.next() % 80) {
                let row = format!("row-{:03}", rng.next() % 60).into_bytes();
                let qual = format!("q{}", rng.next() % 3).into_bytes();
                let ts = rng.next() % 1000;
                let seq = rng.next() % 10_000;
                let key = encode_key(&InternalKey {
                    row_key: row,
                    cf_id: 1,
                    qualifier: qual,
                    ts,
                    seq,
                });
                let entry = MemEntry {
                    ts,
                    seq,
                    value: if rng.next().is_multiple_of(5) {
                        None
                    } else {
                        Some(rng.bytes(32))
                    },
                };
                map.insert(key, entry);
            }
            write_sstable(&fs, &path, "t", 1, 0, &map).unwrap();
            let sst = SsTable::open(&fs, &path, true).unwrap();
            let entries = sst.entries().unwrap();
            let expected: Vec<(Vec<u8>, MemEntry)> =
                map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            assert_eq!(entries, expected, "seed {seed}");
            for (k, v) in &map {
                assert_eq!(sst.get(k).unwrap().as_ref(), Some(v));
            }
            for _ in 0..20 {
                let missing = encode_key(&InternalKey {
                    row_key: format!("missing-{}", rng.next() % 10).into_bytes(),
                    cf_id: 1,
                    qualifier: b"q0".to_vec(),
                    ts: rng.next(),
                    seq: rng.next(),
                });
                assert_eq!(sst.get(&missing).unwrap(), None);
            }
            let start_key = encode_key(&InternalKey {
                row_key: b"row-010".to_vec(),
                cf_id: 0,
                qualifier: Vec::new(),
                ts: u64::MAX,
                seq: u64::MAX,
            });
            let end_key = encode_key(&InternalKey {
                row_key: b"row-040".to_vec(),
                cf_id: 0,
                qualifier: Vec::new(),
                ts: u64::MAX,
                seq: u64::MAX,
            });
            let got = sst.scan(&start_key, &end_key).unwrap();
            let want: Vec<(Vec<u8>, MemEntry)> = map
                .range(start_key.clone()..end_key.clone())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            assert_eq!(got, want, "seed {seed}");
            drop(sst);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn deterministic_fuzz_sst_corruption_never_panics() {
        let dir = temp_test_dir("sst_corrupt_fuzz");
        let path = dir.join("base.sst");
        let fs = StdFs::new();
        let entries = sample_entries(30);
        write_sstable(&fs, &path, "t", 1, 0, &entries).unwrap();
        let good = fs.read_all(&path).unwrap();
        let mut rng = FuzzRng(0x1111_2222_3333_4444);
        for i in 0..80 {
            let mut bad = good.clone();
            let pos = (rng.next() as usize) % bad.len();
            bad[pos] ^= (rng.next() as u8) | 1;
            let p = dir.join(format!("mut_{i}.sst"));
            std::fs::write(&p, &bad).unwrap();
            if let Ok(t) = SsTable::open(&fs, &p, false) {
                let _ = t.entries();
                let _ = t.scan(b"", b"\xff\xff");
                let _ = t.get(&encode_key(&InternalKey {
                    row_key: b"row-0001".to_vec(),
                    cf_id: 1,
                    qualifier: b"col".to_vec(),
                    ts: 1001,
                    seq: 1,
                }));
            }
            let _ = SsTable::open(&fs, &p, true);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod compression_tests {
    use super::*;
    use crate::core::keys::{InternalKey, encode_key};

    #[test]
    fn lz_roundtrip_patterns_random_and_corrupt_inputs() {
        let mut cases: Vec<Vec<u8>> = vec![
            vec![0u8; 4096],
            b"abcabcabcabcabcabcabcabcabcabc".repeat(64),
            (0..4096u32).map(|i| (i % 251) as u8).collect(),
            vec![0xFF; 8192],
        ];
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut random = vec![0u8; 8192];
        for b in &mut random {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = x as u8;
        }
        cases.push(random);
        for data in cases {
            if let Some(comp) = compress(&data) {
                assert!(comp.len() < data.len());
                assert_eq!(decompress(&comp, MAX_BLOCK_BYTES).unwrap(), data);
            }
        }
        // Overlapping backreferences and max-length token edge cases.
        for len in [4usize, 129, 130, 131, 260, 261, 1000] {
            let data = vec![b'x'; len];
            if let Some(comp) = compress(&data) {
                assert_eq!(decompress(&comp, MAX_BLOCK_BYTES).unwrap(), data);
            } else {
                assert!(len < 32, "compressible len={len} should shrink");
            }
        }
        // Any corrupted/truncated compressed stream returns Err, never panics.
        let src = b"ab".repeat(500);
        let comp = compress(&src).unwrap();
        for cut in 0..comp.len() {
            let _ = decompress(&comp[..cut], MAX_BLOCK_BYTES);
        }
        let mut rng = 0x1234_5678_9abc_def0u64;
        for _ in 0..2000 {
            let n = (rng as usize) % 96;
            let mut raw = vec![0u8; n];
            for b in &mut raw {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                *b = rng as u8;
            }
            let _ = decompress(&raw, 1 << 20);
        }
    }

    #[test]
    fn repetitive_sst_uses_compressed_data_blocks() {
        let dir = crate::core::fs::temp_test_dir("sst_compress");
        let path = dir.join("c.sst");
        let mut entries = BTreeMap::new();
        for i in 0..4000u64 {
            let key = encode_key(&InternalKey {
                row_key: format!("device-{i:06}").into_bytes(),
                cf_id: 1,
                qualifier: b"temperature".to_vec(),
                ts: 1_000_000 + i,
                seq: i,
            });
            entries.insert(
                key,
                MemEntry {
                    ts: 1_000_000 + i,
                    seq: i,
                    value: Some(format!("payload-value-{}", i % 17).into_bytes()),
                },
            );
        }
        let meta =
            write_sstable(&crate::core::fs::StdFs::new(), &path, "t", 1, 0, &entries).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(
            bytes.windows(1).any(|w| w[0] == BLOCK_DATA_LZ),
            "expected at least one compressed data block"
        );
        assert_eq!(meta.entry_count, 4000);
        let sst = SsTable::open(&crate::core::fs::StdFs::new(), &path, true).unwrap();
        assert_eq!(sst.entries().unwrap().len(), 4000);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
