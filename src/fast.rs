//! Fast helpers — part of the same single `typedcaps` crate.
//!
//! There are not two versions of typedcaps. The crate is one package:
//! the capability/verification core plus this `fast` module, always
//! included, no feature flag and no extra dependency. If you never
//! call anything here, the linker discards it (dead-code elimination),
//! so unused helpers cost no binary size or runtime.
//!
//! These exist because Blood's stdlib ships fast `find_from` and a
//! JSON derive; a capability layer that forces naive loops would lose
//! on real workloads. The helpers are plain functions — wrap them in
//! [`needs!`](crate::needs) at your call site to gate them behind a
//! capability token. Zero dependencies: AVX2 memchr where the CPU
//! supports it (runtime-detected), SWAR fallback elsewhere.
//!
//! ```
//! assert_eq!(typedcaps::fast::count_substring(b"ERROR x ERROR", b"ERROR"), 2);
//! assert_eq!(typedcaps::fast::fnv1a(b"", 0xcbf29ce484222325), 0xcbf29ce484222325);
//! ```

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

/// Count non-overlapping occurrences of `pattern` in a stream,
/// reading in `chunk_size` blocks and searching each block while it
/// is still cache-hot. This avoids materializing the whole input
/// (the read-then-search two-pass over 50MB is what made naive Rust
/// lose to Blood; streaming ties/beats it — see BENCHMARKS.md).
/// Matches spanning chunk boundaries are counted exactly once;
/// semantics match [`count_substring`] on the full contents.
///
/// ```
/// let n = typedcaps::fast::count_substring_reader(
///     &b"xxERRORyyERROR"[..], b"ERROR", 4).unwrap();
/// assert_eq!(n, 2);
/// ```
pub fn count_substring_reader<R: std::io::Read>(
    mut reader: R,
    pattern: &[u8],
    chunk_size: usize,
) -> std::io::Result<u64> {
    if pattern.is_empty() {
        return Ok(0);
    }
    let chunk_size = chunk_size.max(pattern.len());
    let mut buf: Vec<u8> = Vec::with_capacity(chunk_size + pattern.len());
    let mut chunk = vec![0u8; chunk_size];
    let mut total = 0u64;
    loop {
        let read = reader.read(&mut chunk)?;
        let eof = read == 0;
        if !eof {
            buf.extend_from_slice(&chunk[..read]);
        }
        // Greedy non-overlapping scan. A match fully inside `buf` is
        // definite; only the last `pattern.len()-1` bytes can hold a
        // match that future bytes might complete, so carry those.
        let mut pos = 0usize;
        while let Some(hit) = memchr(pattern[0], &buf, pos) {
            if hit + pattern.len() > buf.len() {
                break; // possible partial match at the tail
            }
            if &buf[hit..hit + pattern.len()] == pattern {
                total += 1;
                pos = hit + pattern.len();
            } else {
                pos = hit + 1;
            }
        }
        if eof {
            return Ok(total);
        }
        let keep_from = pos.max(buf.len().saturating_sub(pattern.len() - 1));
        buf.drain(..keep_from);
    }
}

/// Count occurrences of `pattern` in a file, streaming (see
/// [`count_substring_reader`]). 1MiB chunks.
pub fn count_substring_file(path: &std::path::Path, pattern: &[u8]) -> std::io::Result<u64> {
    let file = std::fs::File::open(path)?;
    count_substring_reader(
        std::io::BufReader::with_capacity(1 << 20, file),
        pattern,
        1 << 20,
    )
}

/// FNV-1a 64-bit, continuing from `seed` (use
/// `0xcbf29ce484222325` for a fresh hash). Same output as the naive
/// byte loop — FNV is a serial dependency chain, so no honest
/// speedup exists without changing the hash; this is here so the
/// capability-gated call site has a named helper.
#[inline]
pub fn fnv1a(data: &[u8], mut hash: u64) -> u64 {
    for &b in data {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Fast non-cryptographic hash (wyhash-inspired mum mixing over
/// 16-byte lanes). NOT FNV: output differs. Use when you need a
/// hash, not a specific hash. Several times faster than FNV-1a on
/// large inputs because lanes break the serial dependency chain.
pub fn fast_hash(data: &[u8], seed: u64) -> u64 {
    #[inline]
    fn mum(a: u64, b: u64) -> u64 {
        let r = (a as u128).wrapping_mul(b as u128);
        (r as u64) ^ ((r >> 64) as u64)
    }
    const P: u64 = 0xa0761d6478bd642f;
    let mut h = seed ^ P ^ (data.len() as u64).wrapping_mul(0x9e3779b97f4a7c15);
    let mut chunks = data.chunks_exact(16);
    for c in &mut chunks {
        let a = u64::from_le_bytes(c[..8].try_into().unwrap());
        let b = u64::from_le_bytes(c[8..].try_into().unwrap());
        h = mum(a ^ h, b ^ P);
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut tail = [0u8; 16];
        tail[..rem.len()].copy_from_slice(rem);
        let a = u64::from_le_bytes(tail[..8].try_into().unwrap());
        let b = u64::from_le_bytes(tail[8..].try_into().unwrap());
        h = mum(a ^ h, b ^ P);
    }
    mum(h, P)
}

/// Count files and total bytes under `root` (recursive). Uses
/// `DirEntry::file_type` (no stat for the dir/file decision on
/// Linux) and only stats regular files for their length.
pub fn walk_count_size(root: &std::path::Path) -> std::io::Result<(u64, u64)> {
    let (mut count, mut size) = (0u64, 0u64);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let ft = entry.file_type()?;
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                count += 1;
                size += entry.metadata()?.len();
            }
        }
    }
    Ok((count, size))
}

/// Parallel [`walk_count_size`] with `threads` workers sharing a
/// directory stack. Same result; helps on wide trees / slow
/// filesystems, roughly neutral on small trees. `threads == 0`
/// means available parallelism.
pub fn walk_count_size_parallel(
    root: &std::path::Path,
    threads: usize,
) -> std::io::Result<(u64, u64)> {
    use std::sync::{Arc, Condvar, Mutex};
    let threads = if threads == 0 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    } else {
        threads
    };
    if threads <= 1 {
        return walk_count_size(root);
    }
    // (pending dirs, active workers)
    let state = Arc::new((
        Mutex::new((vec![root.to_path_buf()], 0usize)),
        Condvar::new(),
    ));
    let mut handles = Vec::new();
    for _ in 0..threads {
        let state = Arc::clone(&state);
        handles.push(std::thread::spawn(
            move || -> std::io::Result<(u64, u64)> {
                let (mut count, mut size) = (0u64, 0u64);
                loop {
                    let dir = {
                        let (lock, cvar) = &*state;
                        let mut guard = lock.lock().unwrap();
                        loop {
                            if let Some(d) = guard.0.pop() {
                                guard.1 += 1;
                                break d;
                            }
                            if guard.1 == 0 {
                                cvar.notify_all();
                                return Ok((count, size));
                            }
                            guard = cvar.wait(guard).unwrap();
                        }
                    };
                    let mut subdirs = Vec::new();
                    let mut result = Ok(());
                    match std::fs::read_dir(&dir) {
                        Ok(entries) => {
                            for entry in entries {
                                match entry.and_then(|e| {
                                    let ft = e.file_type()?;
                                    Ok((e, ft))
                                }) {
                                    Ok((e, ft)) if ft.is_dir() => subdirs.push(e.path()),
                                    Ok((e, ft)) if ft.is_file() => match e.metadata() {
                                        Ok(m) => {
                                            count += 1;
                                            size += m.len();
                                        }
                                        Err(err) => result = Err(err),
                                    },
                                    Ok(_) => {}
                                    Err(err) => result = Err(err),
                                }
                            }
                        }
                        Err(err) => result = Err(err),
                    }
                    {
                        let (lock, cvar) = &*state;
                        let mut guard = lock.lock().unwrap();
                        guard.0.extend(subdirs);
                        guard.1 -= 1;
                        cvar.notify_all();
                    }
                    result?;
                }
            },
        ));
    }
    let (mut count, mut size) = (0u64, 0u64);
    for h in handles {
        let (c, s) = h.join().unwrap()?;
        count += c;
        size += s;
    }
    Ok((count, size))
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
    fn streaming_matches_in_memory() {
        // Boundary-spanning and self-overlapping patterns, tiny chunks.
        for (hay, pat) in [
            (&b"ERRORERROR"[..], &b"ERROR"[..]),
            (b"aaaaaa", b"aa"),
            (b"abababab", b"abab"),
            (b"no match here", b"ERROR"),
            (b"ERR", b"ERROR"),
            (b"", b"ERROR"),
            (b"ERROR", b"ERROR"),
        ] {
            for chunk in [1usize, 2, 3, 4, 5, 64] {
                assert_eq!(
                    count_substring_reader(hay, pat, chunk).unwrap(),
                    count_substring(hay, pat),
                    "hay={hay:?} pat={pat:?} chunk={chunk}"
                );
            }
        }
        // Random-ish larger input vs in-memory.
        let mut state = 0xdead_beefu64;
        let hay: Vec<u8> = (0..50_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                b"ERRORxyz "[(state % 9) as usize]
            })
            .collect();
        for chunk in [7usize, 100, 4096] {
            assert_eq!(
                count_substring_reader(&hay[..], b"ERROR", chunk).unwrap(),
                count_substring(&hay, b"ERROR")
            );
        }
    }

    #[test]
    fn hashes() {
        assert_eq!(fnv1a(b"", 0xcbf29ce484222325), 0xcbf29ce484222325);
        // Chunked FNV equals one-shot.
        let data = b"hello typedcaps world";
        assert_eq!(
            fnv1a(&data[6..], fnv1a(&data[..6], 0xcbf29ce484222325)),
            fnv1a(data, 0xcbf29ce484222325)
        );
        // fast_hash: deterministic, seed/length sensitive, no panics
        // on any length.
        for len in 0..=64usize {
            let d = vec![b'x'; len];
            assert_eq!(fast_hash(&d, 1), fast_hash(&d, 1));
            if len > 0 {
                assert_ne!(fast_hash(&d, 1), fast_hash(&d, 2));
            }
        }
        assert_ne!(fast_hash(b"abc", 0), fast_hash(b"abd", 0));
        assert_ne!(fast_hash(b"abc", 0), fast_hash(b"abcd", 0));
    }

    #[test]
    fn walk_counts() {
        let root = std::env::temp_dir().join(format!("typedcaps-walk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/f1"), b"12345").unwrap();
        std::fs::write(root.join("a/b/f2"), b"123").unwrap();
        std::fs::write(root.join("f3"), b"").unwrap();
        assert_eq!(walk_count_size(&root).unwrap(), (3, 8));
        assert_eq!(walk_count_size_parallel(&root, 4).unwrap(), (3, 8));
        assert_eq!(walk_count_size_parallel(&root, 1).unwrap(), (3, 8));
        let _ = std::fs::remove_dir_all(&root);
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
