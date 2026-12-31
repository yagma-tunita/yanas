static TABLE: [u32; 256] = build_table();

#[cfg(all(
    target_arch = "x86_64",
    any(target_os = "windows", target_os = "linux")
))]
mod x64 {
    use std::arch::global_asm;

    #[cfg(target_os = "windows")]
    global_asm!(
        ".text",
        ".p2align 4",
        ".globl ysdb_crc32c_x64",
        "ysdb_crc32c_x64:",
        "mov eax, ecx",
        "not eax",
        "test r8, r8",
        "je .Lysdb_crc_done",
        ".Lysdb_crc_loop8:",
        "cmp r8, 8",
        "jb .Lysdb_crc_tail",
        "crc32 rax, qword ptr [rdx]",
        "add rdx, 8",
        "sub r8, 8",
        "jmp .Lysdb_crc_loop8",
        ".Lysdb_crc_tail:",
        "test r8, r8",
        "je .Lysdb_crc_done",
        "crc32 eax, byte ptr [rdx]",
        "inc rdx",
        "dec r8",
        "jmp .Lysdb_crc_tail",
        ".Lysdb_crc_done:",
        "not eax",
        "ret",
    );

    #[cfg(target_os = "linux")]
    global_asm!(
        ".text",
        ".p2align 4",
        ".globl ysdb_crc32c_x64",
        "ysdb_crc32c_x64:",
        "mov eax, edi",
        "not eax",
        "test rdx, rdx",
        "je .Lysdb_crc_done",
        ".Lysdb_crc_loop8:",
        "cmp rdx, 8",
        "jb .Lysdb_crc_tail",
        "crc32 rax, qword ptr [rsi]",
        "add rsi, 8",
        "sub rdx, 8",
        "jmp .Lysdb_crc_loop8",
        ".Lysdb_crc_tail:",
        "test rdx, rdx",
        "je .Lysdb_crc_done",
        "crc32 eax, byte ptr [rsi]",
        "inc rsi",
        "dec rdx",
        "jmp .Lysdb_crc_tail",
        ".Lysdb_crc_done:",
        "not eax",
        "ret",
    );

    unsafe extern "C" {
        fn ysdb_crc32c_x64(seed: u32, data: *const u8, len: usize) -> u32;
    }

    #[inline]
    pub fn available() -> bool {
        std::is_x86_feature_detected!("sse4.2")
    }

    #[inline]
    pub fn crc(seed: u32, data: &[u8]) -> u32 {
        unsafe { ysdb_crc32c_x64(seed, data.as_ptr(), data.len()) }
    }
}

/// True when the x86_64 SSE4.2 CRC32 instruction path is present and enabled
/// on this CPU. Other architectures always use the portable scalar path.
pub fn hardware_accelerated() -> bool {
    #[cfg(all(
        target_arch = "x86_64",
        any(target_os = "windows", target_os = "linux")
    ))]
    {
        x64::available()
    }
    #[cfg(not(all(
        target_arch = "x86_64",
        any(target_os = "windows", target_os = "linux")
    )))]
    {
        false
    }
}

#[inline]
fn crc_extend(seed: u32, data: &[u8]) -> u32 {
    #[cfg(all(
        target_arch = "x86_64",
        any(target_os = "windows", target_os = "linux")
    ))]
    {
        if x64::available() {
            return x64::crc(seed, data);
        }
    }
    update(seed ^ 0xFFFF_FFFF, data) ^ 0xFFFF_FFFF
}

pub fn crc32c(data: &[u8]) -> u32 {
    crc_extend(0, data)
}

pub fn crc32c_extend(prev: u32, data: &[u8]) -> u32 {
    crc_extend(prev, data)
}

#[cfg(test)]
fn crc32c_scalar(data: &[u8]) -> u32 {
    update(0xFFFF_FFFF, data) ^ 0xFFFF_FFFF
}

#[cfg(test)]
fn crc32c_extend_scalar(prev: u32, data: &[u8]) -> u32 {
    update(prev ^ 0xFFFF_FFFF, data) ^ 0xFFFF_FFFF
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    #[test]
    fn hardware_dispatch_matches_scalar_for_all_lengths_and_alignment() {
        let mut data = vec![0u8; 4096];
        let mut x = 0x1234_5678_9abc_def0u64;
        for b in &mut data {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = x as u8;
        }
        assert_eq!(crc32c(b""), crc32c_scalar(b""));
        for len in 0..=data.len() {
            for offset in [0usize, 1, 3, 7, 8, 15] {
                if offset + len > data.len() {
                    continue;
                }
                let slice = &data[offset..offset + len];
                let hw = crc32c(slice);
                let sw = crc32c_scalar(slice);
                assert_eq!(hw, sw, "len={len} offset={offset}");
                let prev = sw.wrapping_mul(2654435761);
                assert_eq!(
                    crc32c_extend(prev, slice),
                    crc32c_extend_scalar(prev, slice)
                );
            }
        }
        assert_eq!(crc32c(b"123456789"), 0xE3069283);
        assert_eq!(crc32c_extend(crc32c(b"1234"), b"56789"), 0xE3069283);
        let _ = hardware_accelerated();
    }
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
            c >>= 1;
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
