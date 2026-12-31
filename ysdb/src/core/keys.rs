use crate::core::error::{Err, ErrCode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalKey {
    pub row_key: Vec<u8>,
    pub cf_id: u32,
    pub qualifier: Vec<u8>,
    pub ts: u64,
    pub seq: u64,
}

fn push_escaped(out: &mut Vec<u8>, data: &[u8]) {
    for &b in data {
        if b == 0 {
            out.push(0);
            out.push(1);
        } else {
            out.push(b);
        }
    }
    out.push(0);
    out.push(0);
}

fn read_escaped(bytes: &[u8], pos: &mut usize, what: &str) -> Result<Vec<u8>, Err> {
    let mut out = Vec::new();
    loop {
        if *pos >= bytes.len() {
            return Err(Err::new(
                ErrCode::Corrupt,
                format!("truncated {what}: missing terminator"),
            ));
        }
        let b = bytes[*pos];
        *pos += 1;
        if b != 0 {
            out.push(b);
            continue;
        }
        if *pos >= bytes.len() {
            return Err(Err::new(
                ErrCode::Corrupt,
                format!("truncated {what}: incomplete escape"),
            ));
        }
        let next = bytes[*pos];
        *pos += 1;
        match next {
            0 => return Ok(out),
            1 => out.push(0),
            other => {
                return Err(Err::new(
                    ErrCode::Corrupt,
                    format!("bad {what} escape 00 {other:02x}"),
                ));
            }
        }
    }
}

pub fn encode_key(key: &InternalKey) -> Vec<u8> {
    let mut out = Vec::with_capacity(key.row_key.len() + key.qualifier.len() + 4 + 8 + 8 + 4);
    push_escaped(&mut out, &key.row_key);
    out.extend_from_slice(&key.cf_id.to_be_bytes());
    push_escaped(&mut out, &key.qualifier);
    out.extend_from_slice(&(!key.ts).to_be_bytes());
    out.extend_from_slice(&(!key.seq).to_be_bytes());
    out
}

fn corrupt(msg: impl Into<String>) -> Err {
    Err::new(ErrCode::Corrupt, msg)
}

pub fn decode_key(bytes: &[u8]) -> Result<InternalKey, Err> {
    if bytes.is_empty() {
        return Err(corrupt("empty key"));
    }
    let mut pos = 0;
    let row_key = read_escaped(bytes, &mut pos, "row key")?;
    if bytes.len() - pos < 4 {
        return Err(corrupt("truncated cfId"));
    }
    let cf_id = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
    pos += 4;
    let qualifier = read_escaped(bytes, &mut pos, "qualifier")?;
    if bytes.len() - pos != 16 {
        return Err(corrupt("key must end with 16-byte ts/seq"));
    }
    let raw_ts = u64::from_be_bytes(bytes[pos..pos + 8].try_into().unwrap());
    let raw_seq = u64::from_be_bytes(bytes[pos + 8..pos + 16].try_into().unwrap());
    Ok(InternalKey {
        row_key,
        cf_id,
        qualifier,
        ts: !raw_ts,
        seq: !raw_seq,
    })
}

pub fn row_range(row_key: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut start = Vec::new();
    push_escaped(&mut start, row_key);
    let mut end = start.clone();
    let last = end.len() - 1;
    end[last] = 1;
    (start, end)
}

fn escape_content(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for &b in data {
        if b == 0 {
            out.push(0);
            out.push(1);
        } else {
            out.push(b);
        }
    }
    out
}

fn lexicographic_successor(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = bytes.to_vec();
    for i in (0..out.len()).rev() {
        if out[i] != 0xFF {
            out[i] += 1;
            out.truncate(i + 1);
            return Some(out);
        }
    }
    None
}

pub fn row_prefix_range(prefix: &[u8]) -> (Vec<u8>, Option<Vec<u8>>) {
    let content = escape_content(prefix);
    let mut start = content.clone();
    start.push(0);
    start.push(0);
    let end = lexicographic_successor(&content);
    (start, end)
}

pub fn cell_start(row_key: &[u8], cf_id: u32, qualifier: &[u8], as_of: Option<u64>) -> Vec<u8> {
    let mut out = Vec::new();
    push_escaped(&mut out, row_key);
    out.extend_from_slice(&cf_id.to_be_bytes());
    push_escaped(&mut out, qualifier);
    let raw_ts = match as_of {
        Some(t) => !t,
        None => 0,
    };
    out.extend_from_slice(&raw_ts.to_be_bytes());
    out.extend_from_slice(&0u64.to_be_bytes());
    out
}

pub fn cell_end(row_key: &[u8], cf_id: u32, qualifier: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    push_escaped(&mut out, row_key);
    out.extend_from_slice(&cf_id.to_be_bytes());
    push_escaped(&mut out, qualifier);
    let last = out.len() - 1;
    out[last] = 1;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(row: &[u8], cf: u32, q: &[u8], ts: u64, seq: u64) -> InternalKey {
        InternalKey {
            row_key: row.to_vec(),
            cf_id: cf,
            qualifier: q.to_vec(),
            ts,
            seq,
        }
    }

    #[test]
    fn encode_design_example() {
        let k = key(b"dev-01", 1, b"temperature", 16, 1);
        let expected = [
            0x64, 0x65, 0x76, 0x2d, 0x30, 0x31, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x74, 0x65,
            0x6d, 0x70, 0x65, 0x72, 0x61, 0x74, 0x75, 0x72, 0x65, 0x00, 0x00, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xef, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe,
        ];
        assert_eq!(encode_key(&k), expected);
        assert_eq!(decode_key(&expected).unwrap(), k);
    }

    #[test]
    fn roundtrip_escapes() {
        let cases = [
            key(b"", 1, b"", 0, 0),
            key(b"a\0b", 0x01020304, b"\0", u64::MAX, u64::MAX),
            key(b"\0\0\0", 7, b"x\0y\0z", 42, 99),
            key(&[0xff; 64], u32::MAX, &[0xff, 0, 0x01], 123, 456),
        ];
        for k in cases {
            let enc = encode_key(&k);
            assert_eq!(decode_key(&enc).unwrap(), k);
        }
    }

    #[test]
    fn byte_order_matches_logical_order() {
        let mut keys = [
            key(b"b", 1, b"x", 1, 1),
            key(b"a", 2, b"x", 5, 9),
            key(b"a", 1, b"y", 5, 9),
            key(b"a", 1, b"x", 5, 9),
            key(b"a", 1, b"x", 5, 8),
            key(b"a", 1, b"x", 6, 1),
            key(b"a\0", 1, b"x", 1, 1),
            key(b"a", 1, b"", 1, 1),
        ];
        keys.sort_by(|a, b| {
            a.row_key
                .cmp(&b.row_key)
                .then(a.cf_id.cmp(&b.cf_id))
                .then(a.qualifier.cmp(&b.qualifier))
                .then(b.ts.cmp(&a.ts))
                .then(b.seq.cmp(&a.seq))
        });
        let mut encoded: Vec<Vec<u8>> = keys.iter().map(encode_key).collect();
        let expected = encoded.clone();
        encoded.sort();
        assert_eq!(encoded, expected);
    }

    #[test]
    fn ranges_bound_row_and_prefix() {
        let (rs, re) = row_range(b"dev-01");
        assert_eq!(rs, b"dev-01\x00\x00");
        assert_eq!(re, b"dev-01\x00\x01");
        assert!(encode_key(&key(b"dev-01", 1, b"x", 1, 1)) >= rs);
        assert!(encode_key(&key(b"dev-01", 1, b"x", 1, 1)) < re);
        assert!(encode_key(&key(b"dev-02", 1, b"x", 1, 1)) >= re);

        let (ps, pe) = row_prefix_range(b"dev");
        assert_eq!(ps, b"dev\x00\x00");
        assert_eq!(pe.as_deref(), Some(b"dew".as_slice()));
        let pe = pe.unwrap();
        for r in [b"dev".as_slice(), b"dev-01", b"devA", b"dev\0"] {
            let e = encode_key(&key(r, 1, b"q", 1, 1));
            assert!(e >= ps && e < pe, "row={r:?}");
        }
        let other = encode_key(&key(b"dex", 1, b"q", 1, 1));
        assert!(other >= pe);
        let other2 = encode_key(&key(b"de", 1, b"q", 1, 1));
        assert!(other2 < ps);
        let (eps, epe) = row_prefix_range(b"");
        assert_eq!(eps, [0, 0]);
        assert!(epe.is_none());
        let (ffs, ffe) = row_prefix_range(b"\xff");
        assert_eq!(ffs, [0xFF, 0, 0]);
        assert!(ffe.is_none());
    }

    #[test]
    fn cell_range_bounds_versions() {
        let s = cell_start(b"r", 2, b"q", None);
        let e = cell_end(b"r", 2, b"q");
        assert!(s < e);
        for ts in [0u64, 1, 100] {
            for seq in [0u64, 5] {
                let k = encode_key(&key(b"r", 2, b"q", ts, seq));
                assert!(k >= s && k < e, "ts={ts} seq={seq}");
            }
        }
        let other_q = encode_key(&key(b"r", 2, b"q1", 1, 1));
        assert!(other_q >= e);
        let other_cf = encode_key(&key(b"r", 3, b"q", 1, 1));
        assert!(other_cf >= e);

        let as_of = cell_start(b"r", 2, b"q", Some(50));
        let newer = encode_key(&key(b"r", 2, b"q", 60, 1));
        let exact = encode_key(&key(b"r", 2, b"q", 50, 1));
        let older = encode_key(&key(b"r", 2, b"q", 40, 1));
        assert!(newer < as_of);
        assert!(exact >= as_of);
        assert!(older >= as_of);
        assert!(older < e);
    }

    #[test]
    fn decode_rejects_corrupt() {
        let good = encode_key(&key(b"r", 1, b"q", 1, 1));
        assert_eq!(decode_key(b"").unwrap_err().read_code(), ErrCode::Corrupt);
        for cut in 0..good.len() {
            assert_eq!(
                decode_key(&good[..cut]).unwrap_err().read_code(),
                ErrCode::Corrupt,
                "cut={cut}"
            );
        }
        let mut extra = good.clone();
        extra.push(0);
        assert_eq!(
            decode_key(&extra).unwrap_err().read_code(),
            ErrCode::Corrupt
        );
        assert_eq!(
            decode_key(&[
                0, 2, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ])
            .unwrap_err()
            .read_code(),
            ErrCode::Corrupt
        );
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
    fn deterministic_fuzz_key_codec_roundtrip_and_order() {
        let mut rng = FuzzRng(0x1234_5678_9abc_def1);
        let mut keys = Vec::new();
        for _ in 0..1000 {
            let k = InternalKey {
                row_key: rng.bytes(12),
                cf_id: rng.next() as u32,
                qualifier: rng.bytes(12),
                ts: rng.next(),
                seq: rng.next(),
            };
            let enc = encode_key(&k);
            assert_eq!(decode_key(&enc).unwrap(), k);
            keys.push(k);
        }
        let logical_before: Vec<Vec<u8>> = {
            let mut sorted = keys.clone();
            sorted.sort_by(|a, b| {
                a.row_key
                    .cmp(&b.row_key)
                    .then(a.cf_id.cmp(&b.cf_id))
                    .then(a.qualifier.cmp(&b.qualifier))
                    .then(b.ts.cmp(&a.ts))
                    .then(b.seq.cmp(&a.seq))
            });
            sorted.iter().map(encode_key).collect()
        };
        let mut encoded: Vec<Vec<u8>> = keys.iter().map(encode_key).collect();
        encoded.sort();
        assert_eq!(encoded, logical_before);
        for _ in 0..3000 {
            let raw = rng.bytes(48);
            if let Ok(k) = decode_key(&raw) {
                assert_eq!(encode_key(&k), raw);
            }
        }
    }
}
