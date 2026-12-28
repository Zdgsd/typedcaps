//! Optional fast helpers (zero-dependency, pure Rust).
//!
//! These exist because Blood's stdlib ships fast `find_from` and a
//! JSON derive; a capability layer that forces naive loops would lose
//! on real workloads. The helpers are plain functions — wrap them in
//! [`needs!`](crate::needs) at your call site to gate them behind a
//! capability token. No SIMD intrinsics, no dependencies: SWAR
//! (SIMD-within-a-register) byte search over `u64` chunks.

/// Index of first occurrence of `needle` byte at/after `from`.
/// AVX2 (runtime-detected, x86_64) with SWAR fallback elsewhere.
#[inline]
pub fn memchr(needle: u8, haystack: &[u8], from: usize) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    {
        if haystack.len().saturating_sub(from) >= 32 && is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 checked at runtime; reads stay in-bounds
            // (only full 32-byte chunks inside the slice are loaded).
            return unsafe { memchr_avx2(needle, haystack, from) };
        }
    }
    memchr_swar(needle, haystack, from)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn memchr_avx2(needle: u8, haystack: &[u8], from: usize) -> Option<usize> {
    use core::arch::x86_64::*;
    let pat = _mm256_set1_epi8(needle as i8);
    let mut i = from;
    while i + 64 <= haystack.len() {
        // SAFETY: i+64 <= len, two in-bounds unaligned loads.
        let a = unsafe { _mm256_loadu_si256(haystack.as_ptr().add(i) as *const __m256i) };
        let b = unsafe { _mm256_loadu_si256(haystack.as_ptr().add(i + 32) as *const __m256i) };
        let ma = _mm256_movemask_epi8(_mm256_cmpeq_epi8(a, pat)) as u32;
        let mb = _mm256_movemask_epi8(_mm256_cmpeq_epi8(b, pat)) as u32;
        if ma != 0 {
            return Some(i + ma.trailing_zeros() as usize);
        }
        if mb != 0 {
            return Some(i + 32 + mb.trailing_zeros() as usize);
        }
        i += 64;
    }
    while i + 32 <= haystack.len() {
        // SAFETY: i+32 <= len, unaligned load of 32 in-bounds bytes.
        let chunk = unsafe { _mm256_loadu_si256(haystack.as_ptr().add(i) as *const __m256i) };
        let eq = _mm256_cmpeq_epi8(chunk, pat);
        let mask = _mm256_movemask_epi8(eq) as u32;
        if mask != 0 {
            return Some(i + mask.trailing_zeros() as usize);
        }
        i += 32;
    }
    memchr_swar(needle, haystack, i)
}

/// SWAR fallback: 8 bytes at a time, no intrinsics.
#[inline]
fn memchr_swar(needle: u8, haystack: &[u8], from: usize) -> Option<usize> {
    if from >= haystack.len() {
        return None;
    }
    let hay = &haystack[from..];
    let broadcast = u64::from_ne_bytes([needle; 8]);
    let mut i = 0usize;
    // Main SWAR loop: 8 bytes at a time.
    while i + 8 <= hay.len() {
        let chunk = u64::from_le_bytes(hay[i..i + 8].try_into().unwrap());
        let x = chunk ^ broadcast;
        // Classic zero-byte detection.
        let found = x.wrapping_sub(0x0101_0101_0101_0101) & !x & 0x8080_8080_8080_8080;
        if found != 0 {
            return Some(from + i + (found.trailing_zeros() / 8) as usize);
        }
        i += 8;
    }
    while i < hay.len() {
        if hay[i] == needle {
            return Some(from + i);
        }
        i += 1;
    }
    None
}

/// Count non-overlapping occurrences of `pattern` (memchr on the
/// first byte — AVX2/SWAR — then verify). Empty pattern counts 0.
pub fn count_substring(haystack: &[u8], pattern: &[u8]) -> u64 {
    if pattern.is_empty() || haystack.len() < pattern.len() {
        return 0;
    }
    let last_start = haystack.len() - pattern.len();
    let (mut n, mut pos) = (0u64, 0usize);
    while let Some(hit) = memchr(pattern[0], haystack, pos) {
        if hit > last_start {
            break;
        }
        if &haystack[hit..hit + pattern.len()] == pattern {
            n += 1;
            pos = hit + pattern.len();
        } else {
            pos = hit + 1;
        }
    }
    n
}

/// Write `{"id":N,"name":"itemN","price":M}` into a reusable buffer
/// (no allocation after warm-up). Returns the written slice length.
pub fn write_item_json(buf: &mut String, id: u64, price: u64) -> usize {
    buf.clear();
    buf.push_str("{\"id\":");
    push_u64(buf, id);
    buf.push_str(",\"name\":\"item");
    push_u64(buf, id);
    buf.push_str("\",\"price\":");
    push_u64(buf, price);
    buf.push('}');
    buf.len()
}

#[inline]
fn push_u64(buf: &mut String, mut v: u64) {
    if v == 0 {
        buf.push('0');
        return;
    }
    let mut tmp = [0u8; 20];
    let mut i = 20;
    while v > 0 {
        i -= 1;
        tmp[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    // SAFETY-free: tmp[i..] is ASCII digits.
    buf.push_str(core::str::from_utf8(&tmp[i..]).unwrap());
}

/// Parse the `"id":` value out of an item JSON object without
/// allocating. Returns `None` if absent/malformed.
pub fn parse_item_id(s: &str) -> Option<u64> {
    let start = s.find("\"id\":")? + 5;
    let mut v: u64 = 0;
    let mut any = false;
    for &b in &s.as_bytes()[start..] {
        if b.is_ascii_digit() {
            v = v.checked_mul(10)?.checked_add((b - b'0') as u64)?;
            any = true;
        } else {
            break;
        }
    }
    any.then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn naive_count(hay: &[u8], pat: &[u8]) -> u64 {
        if pat.is_empty() || hay.len() < pat.len() {
            return 0;
        }
        let (mut n, mut i) = (0u64, 0usize);
        while i + pat.len() <= hay.len() {
            if &hay[i..i + pat.len()] == pat {
                n += 1;
                i += pat.len();
            } else {
                i += 1;
            }
        }
        n
    }

    #[test]
    fn count_matches_naive() {
        // Deterministic pseudo-random haystacks incl. edge alignments.
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut rnd = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for len in [0usize, 1, 7, 8, 9, 63, 64, 65, 1000, 100_003] {
            let hay: Vec<u8> = (0..len)
                .map(|_| b"ERRORxyz "[(rnd() % 9) as usize])
                .collect();
            for pat in [&b"ERROR"[..], b"E", b"xyz", b"notpresent", b""] {
                assert_eq!(
                    count_substring(&hay, pat),
                    naive_count(&hay, pat),
                    "len={len} pat={pat:?}"
                );
            }
        }
        assert_eq!(count_substring(b"ERRORERROR", b"ERROR"), 2);
        assert_eq!(count_substring(b"ERR", b"ERROR"), 0);
    }

    #[test]
    fn json_roundtrip_reuse() {
        let mut buf = String::new();
        for id in [0u64, 1, 42, 99_999, u64::MAX / 3] {
            let len = write_item_json(&mut buf, id, id * 3);
            assert_eq!(len, buf.len());
            assert_eq!(parse_item_id(&buf), Some(id));
            assert!(buf.starts_with("{\"id\":"));
        }
        assert_eq!(parse_item_id("{}"), None);
        assert_eq!(parse_item_id("{\"id\":}"), None);
    }
}
