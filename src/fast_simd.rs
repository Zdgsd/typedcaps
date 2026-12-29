//! 16-byte SIMD kernels for the targets AVX2 does not cover:
//! WebAssembly `simd128` (compile-time feature; the site demo
//! ships scalar + simd128 builds and probe-selects at runtime)
//! and aarch64 NEON (always present where `target_feature =
//! "neon"` is enabled, i.e. the usual Linux/Android/Apple
//! aarch64 targets, so no runtime detection is needed).
//!
//! This module is only compiled on those two configurations
//! (see the `#[cfg]` at the inclusion site in `fast.rs`); every
//! public scan in `fast` / `fast::regex` dispatches here before
//! its SWAR/scalar fallback, mirroring the AVX2 paths.
//!
//! Lane masks use a per-arch representation behind [`Mask`]:
//! wasm `u8x16_bitmask` gives one bit per lane, NEON has no
//! movemask so `vshrn` packs each matched lane into a `0xF`
//! nibble of a `u64`. Callers only use the `Mask` methods.

#[cfg(target_arch = "wasm32")]
pub(crate) type V = core::arch::wasm32::v128;
#[cfg(target_arch = "aarch64")]
pub(crate) type V = core::arch::aarch64::uint8x16_t;

/// Candidate lanes of one 16-byte block.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mask {
    #[cfg(target_arch = "wasm32")]
    bits: u32,
    #[cfg(target_arch = "aarch64")]
    bits: u64, // 0xF nibble per matched lane
}

impl Mask {
    pub(crate) const EMPTY: Mask = Mask { bits: 0 };

    #[inline(always)]
    pub(crate) fn is_empty(self) -> bool {
        self.bits == 0
    }

    /// Lowest set lane. Caller guarantees non-empty.
    #[inline(always)]
    pub(crate) fn first(self) -> usize {
        #[cfg(target_arch = "wasm32")]
        {
            self.bits.trailing_zeros() as usize
        }
        #[cfg(target_arch = "aarch64")]
        {
            (self.bits.trailing_zeros() / 4) as usize
        }
    }

    /// Remove and return the lowest set lane.
    #[inline(always)]
    pub(crate) fn pop_first(&mut self) -> usize {
        let lane = self.first();
        #[cfg(target_arch = "wasm32")]
        {
            self.bits &= self.bits - 1;
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.bits &= !(0xfu64 << (lane * 4));
        }
        lane
    }

    /// Drop lanes below `k` (resume-position filtering).
    #[inline(always)]
    pub(crate) fn drop_below(&mut self, k: usize) {
        if k >= 16 {
            self.bits = 0;
            return;
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.bits &= u32::MAX << k;
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.bits &= u64::MAX << (k * 4);
        }
    }

    #[inline(always)]
    pub(crate) fn count(self) -> u32 {
        #[cfg(target_arch = "wasm32")]
        {
            self.bits.count_ones()
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.bits.count_ones() / 4
        }
    }
}

impl core::ops::BitOr for Mask {
    type Output = Mask;
    #[inline(always)]
    fn bitor(self, rhs: Mask) -> Mask {
        Mask {
            bits: self.bits | rhs.bits,
        }
    }
}

/// Load 16 bytes. Caller guarantees `ptr..ptr+16` is in-bounds.
#[inline(always)]
pub(crate) unsafe fn load(ptr: *const u8) -> V {
    #[cfg(target_arch = "wasm32")]
    {
        use core::arch::wasm32::v128_load;
        // SAFETY: caller bounds.
        unsafe { v128_load(ptr as *const core::arch::wasm32::v128) }
    }
    #[cfg(target_arch = "aarch64")]
    {
        use core::arch::aarch64::vld1q_u8;
        // SAFETY: caller bounds; NEON enabled at compile time
        // (module cfg requires target_feature = "neon").
        unsafe { vld1q_u8(ptr) }
    }
}

#[inline(always)]
pub(crate) fn splat(b: u8) -> V {
    #[cfg(target_arch = "wasm32")]
    {
        core::arch::wasm32::u8x16_splat(b)
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON enabled at compile time (module cfg).
        unsafe { core::arch::aarch64::vdupq_n_u8(b) }
    }
}

/// Load a 16-entry nibble table.
#[inline(always)]
pub(crate) fn load_table(t: &[u8; 16]) -> V {
    // SAFETY: table is exactly 16 bytes.
    unsafe { load(t.as_ptr()) }
}

#[inline(always)]
pub(crate) fn and(a: V, b: V) -> V {
    #[cfg(target_arch = "wasm32")]
    {
        core::arch::wasm32::v128_and(a, b)
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON enabled at compile time (module cfg).
        unsafe { core::arch::aarch64::vandq_u8(a, b) }
    }
}

#[inline(always)]
pub(crate) fn or(a: V, b: V) -> V {
    #[cfg(target_arch = "wasm32")]
    {
        core::arch::wasm32::v128_or(a, b)
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON enabled at compile time (module cfg).
        unsafe { core::arch::aarch64::vorrq_u8(a, b) }
    }
}

/// Lane mask of `chunk == splat` lanes (0xFF where equal).
#[inline(always)]
pub(crate) fn eq_mask(chunk: V, splat: V) -> Mask {
    #[cfg(target_arch = "wasm32")]
    {
        use core::arch::wasm32::{u8x16_bitmask, u8x16_eq};
        Mask {
            bits: u8x16_bitmask(u8x16_eq(chunk, splat)) as u32,
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON enabled at compile time (module cfg).
        unsafe { mask_of(core::arch::aarch64::vceqq_u8(chunk, splat)) }
    }
}

/// Lane mask where the vector lane has its high bit set
/// (equality results are 0xFF, Teddy candidates carry 0x80).
#[inline(always)]
pub(crate) fn mask_of(v: V) -> Mask {
    #[cfg(target_arch = "wasm32")]
    {
        Mask {
            bits: core::arch::wasm32::u8x16_bitmask(v) as u32,
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        use core::arch::aarch64::*;
        // SAFETY: NEON enabled at compile time (module cfg).
        // Normalize flagged lanes (0x80 or 0xFF) to 0xFF first:
        // arithmetic shift right by 7 broadcasts the sign bit.
        // Then vshrn packs each lane pair into two 0xF nibbles.
        unsafe {
            let full = vreinterpretq_u8_s8(vshrq_n_s8::<7>(vreinterpretq_s8_u8(v)));
            let packed = vshrn_n_u16::<4>(vreinterpretq_u16_u8(full));
            Mask {
                bits: vget_lane_u64::<0>(vreinterpret_u64_u8(packed)),
            }
        }
    }
}

/// Teddy/class-set candidate mask for one block: byte `b` is a
/// candidate iff `lo[b & 15] & hi[b >> 4]` has the 0x80 flag.
/// Tables are the first 16 entries of the AVX2 32-byte tables
/// (the AVX2 layout duplicates them per 128-bit lane).
#[inline(always)]
pub(crate) fn nibble_mask(chunk: V, lo_t: V, hi_t: V) -> Mask {
    mask_of(nibble_mask_vec(chunk, lo_t, hi_t))
}

/// Vector form of [`nibble_mask`]: lanes carry the AND of the
/// lo/hi table entries (0x80 flag = candidate), so multi-position
/// Teddy scans can AND positions before extracting the mask.
#[inline(always)]
pub(crate) fn nibble_mask_vec(chunk: V, lo_t: V, hi_t: V) -> V {
    #[cfg(target_arch = "wasm32")]
    {
        use core::arch::wasm32::*;
        let nib = u8x16_splat(0x0f);
        let lo = i8x16_swizzle(lo_t, v128_and(chunk, nib));
        let hi = i8x16_swizzle(hi_t, v128_and(u16x8_shr(chunk, 4), nib));
        v128_and(lo, hi)
    }
    #[cfg(target_arch = "aarch64")]
    {
        use core::arch::aarch64::*;
        // SAFETY: NEON enabled at compile time (module cfg).
        unsafe {
            let nib = vdupq_n_u8(0x0f);
            let lo = vqtbl1q_u8(lo_t, vandq_u8(chunk, nib));
            let hi_idx = vandq_u8(
                vreinterpretq_u8_u16(vshrq_n_u16::<4>(vreinterpretq_u16_u8(chunk))),
                nib,
            );
            let hi = vqtbl1q_u8(hi_t, hi_idx);
            vandq_u8(lo, hi)
        }
    }
}

/// First index >= `from` with `hay[i] == needle`, or `None`.
/// Tail (< 16 bytes) is left to the caller's scalar fallback:
/// returns `None` only after scanning whole blocks; callers
/// that need the tail pass `from` adjusted... in practice every
/// caller here wants a complete answer, so the tail is scanned
/// scalar-ly inside.
pub(crate) fn memchr(needle: u8, hay: &[u8], from: usize) -> Option<usize> {
    let pat = splat(needle);
    let mut i = from;
    // 64-byte unrolled absent scan (independent blocks).
    while i + 64 <= hay.len() {
        // SAFETY: i+64 <= len; four in-bounds loads.
        let masks = unsafe {
            [
                eq_mask(load(hay.as_ptr().add(i)), pat),
                eq_mask(load(hay.as_ptr().add(i + 16)), pat),
                eq_mask(load(hay.as_ptr().add(i + 32)), pat),
                eq_mask(load(hay.as_ptr().add(i + 48)), pat),
            ]
        };
        if !(masks[0] | masks[1] | masks[2] | masks[3]).is_empty() {
            for (k, m) in masks.iter().enumerate() {
                if !m.is_empty() {
                    return Some(i + k * 16 + m.first());
                }
            }
        }
        i += 64;
    }
    while i + 16 <= hay.len() {
        // SAFETY: i+16 <= len.
        let m = unsafe { eq_mask(load(hay.as_ptr().add(i)), pat) };
        if !m.is_empty() {
            return Some(i + m.first());
        }
        i += 16;
    }
    hay[i.min(hay.len())..]
        .iter()
        .position(|&b| b == needle)
        .map(|o| i + o)
}

/// First index >= `from` with `hay[i] == a || hay[i] == b`.
pub(crate) fn memchr2(a: u8, b: u8, hay: &[u8], from: usize) -> Option<usize> {
    let (pa, pb) = (splat(a), splat(b));
    let mut i = from;
    while i + 64 <= hay.len() {
        // SAFETY: i+64 <= len.
        let masks = unsafe {
            let mut ms = [Mask::EMPTY; 4];
            for (k, m) in ms.iter_mut().enumerate() {
                let chunk = load(hay.as_ptr().add(i + k * 16));
                *m = eq_mask(chunk, pa) | eq_mask(chunk, pb);
            }
            ms
        };
        if !(masks[0] | masks[1] | masks[2] | masks[3]).is_empty() {
            for (k, m) in masks.iter().enumerate() {
                if !m.is_empty() {
                    return Some(i + k * 16 + m.first());
                }
            }
        }
        i += 64;
    }
    while i + 16 <= hay.len() {
        // SAFETY: i+16 <= len.
        let m = unsafe {
            let chunk = load(hay.as_ptr().add(i));
            eq_mask(chunk, pa) | eq_mask(chunk, pb)
        };
        if !m.is_empty() {
            return Some(i + m.first());
        }
        i += 16;
    }
    hay[i.min(hay.len())..]
        .iter()
        .position(|&x| x == a || x == b)
        .map(|o| i + o)
}

/// First index >= `from` with `hay[i]` in {a, b, c}.
pub(crate) fn memchr3(a: u8, b: u8, c: u8, hay: &[u8], from: usize) -> Option<usize> {
    let (pa, pb, pc) = (splat(a), splat(b), splat(c));
    let mut i = from;
    while i + 64 <= hay.len() {
        // SAFETY: i+64 <= len; four in-bounds loads.
        let masks = unsafe {
            let mut ms = [Mask::EMPTY; 4];
            for (k, m) in ms.iter_mut().enumerate() {
                let chunk = load(hay.as_ptr().add(i + k * 16));
                *m = eq_mask(chunk, pa) | eq_mask(chunk, pb) | eq_mask(chunk, pc);
            }
            ms
        };
        if !(masks[0] | masks[1] | masks[2] | masks[3]).is_empty() {
            for (k, m) in masks.iter().enumerate() {
                if !m.is_empty() {
                    return Some(i + k * 16 + m.first());
                }
            }
        }
        i += 64;
    }
    while i + 16 <= hay.len() {
        // SAFETY: i+16 <= len.
        let m = unsafe {
            let chunk = load(hay.as_ptr().add(i));
            eq_mask(chunk, pa) | eq_mask(chunk, pb) | eq_mask(chunk, pc)
        };
        if !m.is_empty() {
            return Some(i + m.first());
        }
        i += 16;
    }
    hay[i.min(hay.len())..]
        .iter()
        .position(|&x| x == a || x == b || x == c)
        .map(|o| i + o)
}

/// First index >= `from` where `hay[i] == a && hay[i+1] == b`
/// (shifted-load compare; the overlapping load is the point).
pub(crate) fn memchr_pair(a: u8, b: u8, hay: &[u8], from: usize) -> Option<usize> {
    let (pa, pb) = (splat(a), splat(b));
    let mut i = from;
    while i + 17 <= hay.len() {
        // SAFETY: i+17 <= len; both 16-byte loads in-bounds.
        let m = unsafe {
            let x = load(hay.as_ptr().add(i));
            let y = load(hay.as_ptr().add(i + 1));
            mask_of(and(eq_vec(x, pa), eq_vec(y, pb)))
        };
        if !m.is_empty() {
            return Some(i + m.first());
        }
        i += 16;
    }
    let mut pos = i;
    while pos + 1 < hay.len() {
        if hay[pos] == a && hay[pos + 1] == b {
            return Some(pos);
        }
        pos += 1;
    }
    None
}

/// First index >= `from` where `hay[i..i+3] == [a, b, c]`.
pub(crate) fn memchr_triple(a: u8, b: u8, c: u8, hay: &[u8], from: usize) -> Option<usize> {
    let (pa, pb, pc) = (splat(a), splat(b), splat(c));
    let mut i = from;
    while i + 18 <= hay.len() {
        // SAFETY: i+18 <= len; all three loads in-bounds.
        let m = unsafe {
            let x = load(hay.as_ptr().add(i));
            let y = load(hay.as_ptr().add(i + 1));
            let z = load(hay.as_ptr().add(i + 2));
            mask_of(and(and(eq_vec(x, pa), eq_vec(y, pb)), eq_vec(z, pc)))
        };
        if !m.is_empty() {
            return Some(i + m.first());
        }
        i += 16;
    }
    let mut pos = i;
    while pos + 2 < hay.len() {
        if hay[pos] == a && hay[pos + 1] == b && hay[pos + 2] == c {
            return Some(pos);
        }
        pos += 1;
    }
    None
}

/// 0xFF lanes where `chunk == splat`.
#[inline(always)]
pub(crate) fn eq_vec(chunk: V, splat: V) -> V {
    #[cfg(target_arch = "wasm32")]
    {
        core::arch::wasm32::u8x16_eq(chunk, splat)
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON enabled at compile time (module cfg).
        unsafe { core::arch::aarch64::vceqq_u8(chunk, splat) }
    }
}

/// Count occurrences of `needle` (mask popcount per block).
pub(crate) fn count_byte(hay: &[u8], needle: u8) -> u64 {
    let pat = splat(needle);
    let mut n = 0u64;
    let mut i = 0usize;
    while i + 64 <= hay.len() {
        // SAFETY: i+64 <= len.
        unsafe {
            for k in 0..4 {
                n += eq_mask(load(hay.as_ptr().add(i + k * 16)), pat).count() as u64;
            }
        }
        i += 64;
    }
    while i + 16 <= hay.len() {
        // SAFETY: i+16 <= len.
        n += unsafe { eq_mask(load(hay.as_ptr().add(i)), pat) }.count() as u64;
        i += 16;
    }
    n + hay[i..].iter().filter(|&&b| b == needle).count() as u64
}
