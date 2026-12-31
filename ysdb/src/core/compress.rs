use crate::core::error::{Err, ErrCode};

fn lz_hash4(data: &[u8], i: usize) -> usize {
    let v = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
    ((v.wrapping_mul(0x9E37_79B1) >> 16) as usize) & 0xFFFF
}

/// Greedy LZ block compression: literal runs (1..128 bytes) and
/// back-references (length 3..130, distance 1..65535). Returns None when the
/// input is too small or does not shrink.
pub(crate) fn compress(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 32 {
        return None;
    }
    let mut out = Vec::with_capacity(data.len());
    let mut table = vec![usize::MAX; 1 << 16];
    let mut i = 0usize;
    let mut lit_start = 0usize;
    while i + 4 <= data.len() {
        let h = lz_hash4(data, i);
        let prev = table[h];
        table[h] = i;
        let mut match_len = 0usize;
        if prev != usize::MAX && i > prev && i - prev <= 65535 {
            let max_len = (data.len() - i).min(130);
            while match_len < max_len && data[prev + match_len] == data[i + match_len] {
                match_len += 1;
            }
        }
        if match_len >= 4 {
            let mut remaining_lit = i - lit_start;
            let mut p = lit_start;
            while remaining_lit > 0 {
                let chunk = remaining_lit.min(128);
                out.push((chunk - 1) as u8);
                out.extend_from_slice(&data[p..p + chunk]);
                p += chunk;
                remaining_lit -= chunk;
            }
            let dist = (i - prev) as u16;
            let mut rem = match_len;
            while rem > 0 {
                let mut chunk = rem.min(130);
                if rem > chunk && rem - chunk < 3 {
                    chunk = rem - 3;
                }
                out.push((chunk + 125) as u8);
                out.extend_from_slice(&dist.to_le_bytes());
                rem -= chunk;
            }
            for j in (i + 1)..(i + match_len) {
                if j + 4 <= data.len() {
                    table[lz_hash4(data, j)] = j;
                }
            }
            i += match_len;
            lit_start = i;
        } else {
            i += 1;
        }
    }
    let mut remaining_lit = data.len() - lit_start;
    let mut p = lit_start;
    while remaining_lit > 0 {
        let chunk = remaining_lit.min(128);
        out.push((chunk - 1) as u8);
        out.extend_from_slice(&data[p..p + chunk]);
        p += chunk;
        remaining_lit -= chunk;
    }
    if out.len() < data.len() {
        Some(out)
    } else {
        None
    }
}

pub(crate) fn decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>, Err> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let tag = data[pos];
        pos += 1;
        if tag < 128 {
            let len = tag as usize + 1;
            if pos + len > data.len() {
                return Err(Err::new(ErrCode::Corrupt, "truncated lz literal"));
            }
            if out.len() + len > max_out {
                return Err(Err::new(ErrCode::Corrupt, "lz output exceeds limit"));
            }
            out.extend_from_slice(&data[pos..pos + len]);
            pos += len;
        } else {
            let len = tag as usize - 128 + 3;
            if pos + 2 > data.len() {
                return Err(Err::new(ErrCode::Corrupt, "truncated lz distance"));
            }
            let dist = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
            pos += 2;
            if dist == 0 || dist > out.len() {
                return Err(Err::new(ErrCode::Corrupt, "bad lz distance"));
            }
            if out.len() + len > max_out {
                return Err(Err::new(ErrCode::Corrupt, "lz output exceeds limit"));
            }
            for _ in 0..len {
                let b = out[out.len() - dist];
                out.push(b);
            }
        }
    }
    Ok(out)
}
