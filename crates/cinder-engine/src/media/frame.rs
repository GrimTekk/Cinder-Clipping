//! Frame memory: recycled buffers and the GPU-ready frames the UI draws.
//!
//! Capture, encode and preview all move full-size frames around many times a
//! second. Allocating a fresh `Vec` for each one churns the allocator and,
//! with a slow consumer, lets memory grow. A [`BufPool`] keeps a small,
//! bounded set of buffers that are handed out with [`BufPool::get`] and come
//! back on their own when the last user drops them.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// A bounded free list of byte buffers.
#[derive(Debug)]
pub struct BufPool {
    free: Mutex<Vec<Vec<u8>>>,
    /// At most this many idle buffers are kept; extras are freed.
    keep: usize,
}

impl BufPool {
    pub fn new(keep: usize) -> Arc<Self> {
        Arc::new(Self { free: Mutex::new(Vec::with_capacity(keep)), keep })
    }

    /// A buffer of exactly `len` bytes. Its contents are unspecified (it may
    /// hold an older frame), so callers overwrite all of it.
    pub fn get(self: &Arc<Self>, len: usize) -> FrameBuf {
        let mut data = {
            let mut free = self.free.lock().expect("buffer pool poisoned");
            // Prefer a buffer that already has room, so sizes settle quickly.
            match free.iter().position(|b| b.capacity() >= len) {
                Some(i) => free.swap_remove(i),
                None => free.pop().unwrap_or_default(),
            }
        };
        if data.capacity() < len {
            data = Vec::with_capacity(len);
        }
        // Returned buffers keep their length, so a same-size reuse costs
        // nothing; only bytes never written before are zero-filled.
        if data.len() >= len {
            data.truncate(len);
        } else {
            data.resize(len, 0);
        }
        FrameBuf { data, pool: Some(self.clone()) }
    }

    /// Drop every idle buffer (e.g. when a view closes).
    pub fn shrink(&self) {
        self.free.lock().expect("buffer pool poisoned").clear();
    }

    /// Idle buffers held right now (for tests and diagnostics).
    pub fn idle(&self) -> usize {
        self.free.lock().expect("buffer pool poisoned").len()
    }

    fn give_back(&self, data: Vec<u8>) {
        let mut free = self.free.lock().expect("buffer pool poisoned");
        if free.len() < self.keep {
            free.push(data);
        }
    }
}

/// Bytes that return to their pool when dropped.
pub struct FrameBuf {
    data: Vec<u8>,
    pool: Option<Arc<BufPool>>,
}

impl FrameBuf {
    /// A buffer that is not pooled (tests, one-off frames).
    pub fn owned(data: Vec<u8>) -> Self {
        Self { data, pool: None }
    }
}

impl std::ops::Deref for FrameBuf {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.data
    }
}

impl std::ops::DerefMut for FrameBuf {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }
}

impl AsRef<[u8]> for FrameBuf {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

impl Clone for FrameBuf {
    /// A copy is a plain, unpooled buffer: clones are rare (screenshots).
    fn clone(&self) -> Self {
        Self::owned(self.data.clone())
    }
}

impl std::fmt::Debug for FrameBuf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FrameBuf({} bytes)", self.data.len())
    }
}

impl Drop for FrameBuf {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.take() {
            pool.give_back(std::mem::take(&mut self.data));
        }
    }
}

/// How a [`VideoFrame`]'s planes are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// One plane, 4 bytes per pixel, B G R then padding (alpha ignored).
    Bgrx,
    /// Two planes: full-size 8-bit luma, then half-size interleaved U/V.
    Nv12(Yuv),
    /// Like NV12 with 16-bit little-endian samples, the value in the top
    /// bits (10-bit video as decoders hand it out).
    P010(Yuv),
}

/// How a YUV frame's numbers turn into colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Yuv {
    /// Full (0-255) rather than limited (16-235) range.
    pub full_range: bool,
    pub matrix: Matrix,
    pub transfer: Transfer,
    /// BT.2020 primaries (a wider gamut than the screen's BT.709/sRGB).
    pub wide_gamut: bool,
    /// Chroma samples sit on the left luma sample of each pair (MPEG-2,
    /// H.264, HEVC and AV1 default) rather than between the two.
    pub chroma_left: bool,
}

impl Yuv {
    /// Standard-range BT.709 SDR with left-sited chroma: what nearly every
    /// HD file is.
    pub const HD: Yuv = Yuv { full_range: false, matrix: Matrix::Bt709, transfer: Transfer::Sdr, wide_gamut: false, chroma_left: true };
}

/// The YUV to RGB matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matrix {
    Bt601,
    Bt709,
    Bt2020,
}

/// How the RGB values map to light.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    /// Ordinary video gamma (BT.709, sRGB, BT.2020 SDR).
    Sdr,
    /// HDR10 (SMPTE ST 2084).
    Pq,
    /// Hybrid log-gamma HDR.
    Hlg,
}

/// A frame ready to be drawn by the GPU: either straight from the screen
/// (BGRx) or from a decoder (NV12 or P010). The UI uploads it into textures it
/// reuses, so frames are cheap to pass around behind an `Arc`.
pub struct VideoFrame {
    /// Unique per frame, so a renderer can skip re-uploading the same one.
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub layout: Layout,
    /// Plane 0 (BGRx or Y) and, for NV12 and P010, plane 1 (UV).
    pub planes: Vec<FrameBuf>,
    /// Bytes per row of each plane.
    pub strides: Vec<usize>,
    /// Timeline or capture time of this frame, in seconds.
    pub at: f64,
    /// Two pictures part way through a transition, instead of `planes`.
    pub mix: Option<Mix>,
}

/// A moment of a transition between two clips.
#[derive(Debug, Clone)]
pub struct Mix {
    pub from: Arc<VideoFrame>,
    pub to: Arc<VideoFrame>,
    pub kind: cinder_core::timeline::TransitionKind,
    /// 0 is all `from`, 1 all `to`.
    pub progress: f32,
}

impl std::fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VideoFrame#{} {}x{} {:?}", self.id, self.width, self.height, self.layout)
    }
}

impl VideoFrame {
    pub fn next_id() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    /// Two pictures in one of `size` (the exported picture's shape).
    pub fn mixed(mix: Mix, size: (u32, u32), at: f64) -> Self {
        Self { id: Self::next_id(), width: size.0, height: size.1, layout: mix.from.layout, planes: Vec::new(), strides: Vec::new(), at, mix: Some(mix) }
    }

    /// Bytes held by the planes.
    pub fn bytes(&self) -> usize {
        self.planes.iter().map(|p| p.len()).sum::<usize>() + self.mix.as_ref().map_or(0, |m| m.from.bytes() + m.to.bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffers_come_back_and_are_reused() {
        let pool = BufPool::new(2);
        let a = pool.get(100);
        let ptr = a.as_ptr();
        drop(a);
        assert_eq!(pool.idle(), 1);
        let b = pool.get(80);
        assert_eq!(b.len(), 80);
        assert_eq!(b.as_ptr(), ptr, "the same allocation is reused");
        assert_eq!(pool.idle(), 0);
    }

    #[test]
    fn pool_keeps_at_most_its_limit() {
        let pool = BufPool::new(2);
        let bufs: Vec<_> = (0..5).map(|_| pool.get(10)).collect();
        drop(bufs);
        assert_eq!(pool.idle(), 2);
        pool.shrink();
        assert_eq!(pool.idle(), 0);
    }

    #[test]
    fn clones_are_independent() {
        let pool = BufPool::new(1);
        let mut a = pool.get(4);
        a.copy_from_slice(&[1, 2, 3, 4]);
        let b = a.clone();
        drop(a);
        assert_eq!(&*b, &[1, 2, 3, 4]);
        assert_eq!(pool.idle(), 1);
    }
}
