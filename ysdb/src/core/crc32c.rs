static TABLE: [u32; 256] = build_table();

pub fn crc32c(data: &[u8]) -> u32 {
    update(0xFFFF_FFFF, data) ^ 0xFFFF_FFFF
}

pub fn crc32c_extend(prev: u32, data: &[u8]) -> u32 {
    update(prev ^ 0xFFFF_FFFF, data) ^ 0xFFFF_FFFF
}

const fn build_table() -> [u32; 256] {
    let mut table = [0_u32; 256];
    let mut i: u32 = 0;
    while i < 256 {
        table[i as usize] = crc(i);
        i += 1;
    }
    table
}

const fn crc(mut c: u32) -> u32 {
    let mut i = 0;
    while i < 8 {
        if (c & 1) == 1 {
            c = (c >> 1) ^ 0x82F63B78;
        } else {
            c = c >> 1;
        }

        i += 1;
    }
    c
}

fn update(mut state: u32, data: &[u8]) -> u32 {
    for &b in data {
        state = TABLE[((state ^ b as u32) & 0xFF) as usize] ^ (state >> 8);
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_entries() {
        let table = build_table();
        assert_eq!(table[0], 0);
        assert_eq!(table[1], 0xF26B8303);
        assert_eq!(table[2], 0xE13B70F7);
        assert_eq!(table[255], 0xAD7D5351);
    }

    #[test]
    fn crc32c_vectors() {
        assert_eq!(crc32c(b""), 0);
        assert_eq!(crc32c(b"a"), 0xC1D04330);
        assert_eq!(crc32c(b"abc"), 0x364B3FB7);
        assert_eq!(crc32c(b"123456789"), 0xE3069283);
    }

    #[test]
    fn crc32c_extend_vectors() {
        let first = crc32c(b"1234");
        assert_eq!(crc32c_extend(first, b"56789"), 0xE3069283);
        assert_eq!(crc32c_extend(first, b""), first);
        assert_eq!(crc32c_extend(0, b"123456789"), crc32c(b"123456789"));
    }
}
