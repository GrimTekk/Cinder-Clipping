//! The replay buffer: a ring of encoded packets indexed by keyframe.
//!
//! Packets from every stream (video and each audio track) are pushed in
//! decode order. Old data leaves one whole group of pictures (GOP) at a time
//! so the buffer always starts on a video keyframe and a saved clip can be
//! muxed by stream copy with no re-encode.
//!
//! Two tiers: the newest footage stays in RAM up to the memory limit, and
//! older GOPs spill to segment files on disk instead of being dropped, so a
//! long buffer at a high bitrate needs no more RAM than the user allows.
//! The time limit applies across both tiers, oldest first.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// One encoded packet. `pts_us` is presentation time in microseconds on a
/// clock shared by all streams.
#[derive(Debug, Clone, PartialEq)]
pub struct Packet {
    pub stream: u8,
    pub pts_us: i64,
    pub dts_us: i64,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

impl Packet {
    fn is_video_keyframe(&self) -> bool {
        self.stream == PacketRing::VIDEO_STREAM && self.keyframe
    }
}

/// Memory a packet costs besides its data: the `Packet` itself in the deque
/// plus the allocator's header for its data. Counted so the RAM figure and
/// the RAM limit reflect what the buffer really uses.
pub const PACKET_OVERHEAD: u64 = std::mem::size_of::<Packet>() as u64 + 16;

fn cost(p: &Packet) -> u64 {
    p.data.len() as u64 + PACKET_OVERHEAD
}

/// A new segment file starts once the current one passes this size.
const SEGMENT_BYTES: u64 = 256 * 1024 * 1024;
/// Per-packet header on disk: stream, keyframe, pts, dts, length.
const HEADER: usize = 1 + 1 + 8 + 8 + 4;

#[derive(Debug, Clone, Copy)]
struct SpilledGop {
    segment: u64,
    offset: u64,
    len: u64,
    first_pts: i64,
}

/// GOPs moved out of RAM, oldest first, in append-only segment files.
#[derive(Debug)]
struct Spill {
    dir: PathBuf,
    gops: VecDeque<SpilledGop>,
    bytes: u64,
    segment: u64,
    file: Option<File>,
    file_len: u64,
}

impl Spill {
    fn new(dir: PathBuf) -> io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        // Leftovers from a run that did not exit cleanly.
        for entry in std::fs::read_dir(&dir)?.flatten() {
            if entry.path().extension().is_some_and(|e| e == "seg") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Ok(Self { dir, gops: VecDeque::new(), bytes: 0, segment: 0, file: None, file_len: 0 })
    }

    fn path(&self, segment: u64) -> PathBuf {
        self.dir.join(format!("{segment:08}.seg"))
    }

    fn push(&mut self, gop: &[Packet]) -> io::Result<()> {
        let Some(first) = gop.first() else { return Ok(()) };
        if self.file.is_none() || self.file_len >= SEGMENT_BYTES {
            self.segment += 1;
            self.file = Some(File::create(self.path(self.segment))?);
            self.file_len = 0;
        }
        let mut buf = Vec::with_capacity(gop.iter().map(|p| HEADER + p.data.len()).sum());
        for p in gop {
            buf.push(p.stream);
            buf.push(p.keyframe as u8);
            buf.extend_from_slice(&p.pts_us.to_le_bytes());
            buf.extend_from_slice(&p.dts_us.to_le_bytes());
            buf.extend_from_slice(&(p.data.len() as u32).to_le_bytes());
            buf.extend_from_slice(&p.data);
        }
        self.file.as_mut().expect("opened above").write_all(&buf)?;
        self.gops.push_back(SpilledGop { segment: self.segment, offset: self.file_len, len: buf.len() as u64, first_pts: first.pts_us });
        self.file_len += buf.len() as u64;
        self.bytes += buf.len() as u64;
        Ok(())
    }

    fn pop_front(&mut self) {
        let Some(g) = self.gops.pop_front() else { return };
        self.bytes -= g.len;
        let still_used = self.gops.front().is_some_and(|n| n.segment == g.segment) || g.segment == self.segment;
        if !still_used {
            let _ = std::fs::remove_file(self.path(g.segment));
        }
    }

    /// Packets of GOPs `from..`, in order.
    fn read_from(&self, from: usize) -> io::Result<Vec<Packet>> {
        let mut out = Vec::new();
        let mut open: Option<(u64, File)> = None;
        for g in self.gops.iter().skip(from) {
            if open.as_ref().map(|(s, _)| *s) != Some(g.segment) {
                open = Some((g.segment, File::open(self.path(g.segment))?));
            }
            let f = &mut open.as_mut().expect("opened above").1;
            f.seek(SeekFrom::Start(g.offset))?;
            let mut buf = vec![0u8; g.len as usize];
            f.read_exact(&mut buf)?;
            let mut at = 0;
            while at + HEADER <= buf.len() {
                let h = &buf[at..at + HEADER];
                let len = u32::from_le_bytes(h[18..22].try_into().expect("4 bytes")) as usize;
                let start = at + HEADER;
                let data = buf.get(start..start + len).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated spill segment"))?.to_vec();
                out.push(Packet {
                    stream: h[0],
                    keyframe: h[1] != 0,
                    pts_us: i64::from_le_bytes(h[2..10].try_into().expect("8 bytes")),
                    dts_us: i64::from_le_bytes(h[10..18].try_into().expect("8 bytes")),
                    data,
                });
                at = start + len;
            }
        }
        Ok(out)
    }

    fn clear(&mut self) {
        self.file = None;
        let segments: Vec<u64> = (1..=self.segment).collect();
        for s in segments {
            let _ = std::fs::remove_file(self.path(s));
        }
        self.gops.clear();
        self.bytes = 0;
        self.file_len = 0;
    }
}

impl Drop for Spill {
    fn drop(&mut self) {
        self.clear();
        let _ = std::fs::remove_dir(&self.dir);
    }
}

#[derive(Debug)]
pub struct PacketRing {
    packets: VecDeque<Packet>,
    /// Indexes into `packets` of every video keyframe, ascending.
    keyframes: VecDeque<usize>,
    /// Number of packets popped from the front so far, so `keyframes` can
    /// hold absolute positions.
    popped: usize,
    bytes: u64,
    max_duration_us: i64,
    max_bytes: u64,
    spill: Option<Spill>,
    max_disk_bytes: u64,
    /// The time limit has been reached: from now on the buffer slides
    /// (old footage leaves as new arrives) instead of growing.
    full: bool,
}

impl PacketRing {
    pub const VIDEO_STREAM: u8 = 0;

    pub fn new(max_duration_us: i64, max_bytes: u64) -> Self {
        Self {
            packets: VecDeque::new(),
            keyframes: VecDeque::new(),
            popped: 0,
            bytes: 0,
            max_duration_us,
            max_bytes,
            spill: None,
            max_disk_bytes: u64::MAX,
            full: false,
        }
    }

    pub fn set_limits(&mut self, max_duration_us: i64, max_bytes: u64) {
        self.max_duration_us = max_duration_us;
        self.max_bytes = max_bytes;
        self.trim();
    }

    /// Spill GOPs past the memory limit into `dir` (at most `max_disk_bytes`)
    /// instead of dropping them. `None` turns spilling off and deletes what
    /// was spilled.
    pub fn set_spill(&mut self, dir: Option<&Path>, max_disk_bytes: u64) {
        self.max_disk_bytes = max_disk_bytes;
        match (dir, &self.spill) {
            (Some(d), Some(s)) if s.dir == d => {}
            (Some(d), _) => {
                self.spill = None;
                match Spill::new(d.to_path_buf()) {
                    Ok(s) => self.spill = Some(s),
                    Err(err) => tracing::warn!(%err, dir = %d.display(), "replay buffer cannot spill to disk"),
                }
            }
            (None, _) => self.spill = None,
        }
        self.trim();
    }

    pub fn clear(&mut self) {
        self.popped += self.packets.len();
        self.packets.clear();
        self.keyframes.clear();
        self.bytes = 0;
        self.full = false;
        if let Some(s) = &mut self.spill {
            s.clear();
        }
    }

    /// True once the buffer holds its full length and is sliding.
    pub fn is_full(&self) -> bool {
        self.full
    }

    /// Bytes held in RAM, packet bookkeeping included.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Bytes spilled to disk.
    pub fn disk_bytes(&self) -> u64 {
        self.spill.as_ref().map(|s| s.bytes).unwrap_or(0)
    }

    /// Packets held in RAM.
    pub fn len(&self) -> usize {
        self.packets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packets.is_empty() && self.spill.as_ref().is_none_or(|s| s.gops.is_empty())
    }

    /// Span of buffered footage in microseconds, from the oldest keyframe
    /// (on disk or in RAM) to the newest packet.
    pub fn duration_us(&self) -> i64 {
        match (self.oldest_pts(), self.packets.back()) {
            (Some(start), Some(last)) => (last.pts_us - start).max(0),
            _ => 0,
        }
    }

    /// Timestamp of the newest packet: "now" on the buffer's clock.
    pub fn newest_pts(&self) -> Option<i64> {
        self.packets.back().map(|p| p.pts_us)
    }

    /// Timestamp of the oldest footage still held (RAM or disk).
    pub fn oldest_footage_pts(&self) -> Option<i64> {
        self.oldest_pts()
    }

    fn first_keyframe_pts(&self) -> Option<i64> {
        let idx = *self.keyframes.front()? - self.popped;
        Some(self.packets[idx].pts_us)
    }

    fn oldest_pts(&self) -> Option<i64> {
        self.spill.as_ref().and_then(|s| s.gops.front()).map(|g| g.first_pts).or_else(|| self.first_keyframe_pts())
    }

    pub fn push(&mut self, packet: Packet) {
        // Drop anything before the first keyframe: it can't be decoded.
        if self.keyframes.is_empty() && !packet.is_video_keyframe() {
            return;
        }
        if packet.is_video_keyframe() {
            self.keyframes.push_back(self.popped + self.packets.len());
        }
        self.bytes += cost(&packet);
        self.packets.push_back(packet);
        self.trim();
    }

    /// Remove the oldest in-memory GOP and return its packets.
    fn take_front_gop(&mut self) -> Vec<Packet> {
        let second = self.keyframes[1] - self.popped;
        let gop: Vec<Packet> = self.packets.drain(..second).collect();
        self.popped += second;
        self.bytes -= gop.iter().map(cost).sum::<u64>();
        self.keyframes.pop_front();
        gop
    }

    /// Keep within the limits, oldest footage first:
    ///
    /// - Time: whole GOPs leave the front (disk tier first) until the span
    ///   from the oldest keyframe to the newest packet is no longer than the
    ///   limit. The buffer is therefore always between one keyframe interval
    ///   short of the limit and exactly the limit; it never runs over.
    /// - Memory: GOPs past the RAM limit move to disk (or are dropped when
    ///   spilling is off), always keeping the newest GOP in RAM.
    /// - Disk: the oldest spilled GOPs are deleted past the disk limit.
    fn trim(&mut self) {
        loop {
            if self.packets.is_empty() {
                return;
            }
            let over_time = self.duration_us() > self.max_duration_us;
            let spilled = self.spill.as_ref().is_some_and(|s| !s.gops.is_empty());

            if spilled {
                let sp = self.spill.as_mut().expect("checked above");
                if over_time || sp.bytes > self.max_disk_bytes {
                    sp.pop_front();
                    self.full |= over_time;
                    continue;
                }
            } else if over_time && self.keyframes.len() > 1 {
                self.take_front_gop();
                self.full = true;
                continue;
            }

            if self.bytes > self.max_bytes && self.keyframes.len() > 1 {
                let gop = self.take_front_gop();
                if let Some(sp) = &mut self.spill
                    && let Err(err) = sp.push(&gop) {
                        tracing::warn!(%err, "spilling the replay buffer failed; dropping old footage instead");
                        self.spill = None;
                    }
                continue;
            }
            break;
        }
    }

    /// Packets for a clip of (at least) the last `duration_us`, starting at the
    /// newest keyframe at or before `now - duration_us`, reading spilled
    /// footage back from disk when the clip reaches that far. Returns an
    /// empty vec if there is no keyframe yet.
    pub fn snapshot(&self, duration_us: i64) -> Vec<Packet> {
        let Some(last) = self.packets.back() else { return Vec::new() };
        let cutoff = last.pts_us - duration_us;
        let in_ram = self.keyframes.iter().rev().map(|abs| abs - self.popped).find(|&idx| self.packets[idx].pts_us <= cutoff);
        if let Some(idx) = in_ram {
            return self.packets.range(idx..).cloned().collect();
        }
        let from_disk = self.spill.as_ref().filter(|s| !s.gops.is_empty()).map(|s| {
            let i = s.gops.iter().rposition(|g| g.first_pts <= cutoff).unwrap_or(0);
            (s, i)
        });
        if let Some((s, i)) = from_disk {
            match s.read_from(i) {
                Ok(mut out) => {
                    out.extend(self.packets.iter().cloned());
                    return out;
                }
                Err(err) => tracing::warn!(%err, "could not read spilled footage; saving what is in memory"),
            }
        }
        match self.keyframes.front() {
            Some(abs) => self.packets.range(abs - self.popped..).cloned().collect(),
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: i64 = 1_000_000;

    /// Push `secs` seconds of 10 fps video (keyframe every second, 100 bytes
    /// per frame) plus one audio packet per frame (10 bytes).
    fn fill(ring: &mut PacketRing, from_s: i64, secs: i64) {
        for f in 0..secs * 10 {
            let pts = from_s * SEC + f * SEC / 10;
            ring.push(Packet { stream: 0, pts_us: pts, dts_us: pts, keyframe: f % 10 == 0, data: vec![0; 100] });
            ring.push(Packet { stream: 1, pts_us: pts, dts_us: pts, keyframe: true, data: vec![0; 10] });
        }
    }

    #[test]
    fn ignores_packets_before_first_keyframe() {
        let mut ring = PacketRing::new(10 * SEC, u64::MAX);
        ring.push(Packet { stream: 1, pts_us: 0, dts_us: 0, keyframe: true, data: vec![1] });
        ring.push(Packet { stream: 0, pts_us: 0, dts_us: 0, keyframe: false, data: vec![1] });
        assert!(ring.is_empty());
    }

    #[test]
    fn trims_to_duration_on_gop_boundaries() {
        let mut ring = PacketRing::new(5 * SEC, u64::MAX);
        fill(&mut ring, 0, 20);
        let d = ring.duration_us();
        // Never over the limit, and at most one keyframe interval under it.
        assert!((4 * SEC..=5 * SEC).contains(&d), "duration {d}");
        assert!(ring.packets.front().unwrap().is_video_keyframe());
        assert_eq!(ring.bytes(), ring.packets.iter().map(|p| p.data.len() as u64 + PACKET_OVERHEAD).sum::<u64>());
        assert!(ring.is_full(), "sliding once the limit is reached");
        ring.clear();
        assert!(!ring.is_full());
    }

    #[test]
    fn trims_to_byte_cap() {
        let mut ring = PacketRing::new(1000 * SEC, 3_000);
        fill(&mut ring, 0, 20);
        assert!(ring.bytes() <= 3_000);
        assert!(ring.packets.front().unwrap().is_video_keyframe());
    }

    #[test]
    fn snapshot_starts_on_keyframe_covering_request() {
        let mut ring = PacketRing::new(30 * SEC, u64::MAX);
        fill(&mut ring, 0, 20);
        let clip = ring.snapshot(3 * SEC + SEC / 2);
        let first = clip.first().unwrap();
        assert!(first.is_video_keyframe());
        let last = clip.last().unwrap();
        assert!(last.pts_us - first.pts_us >= 3 * SEC + SEC / 2);
        assert!(last.pts_us - first.pts_us < 5 * SEC);
    }

    #[test]
    fn snapshot_longer_than_buffer_returns_everything() {
        let mut ring = PacketRing::new(30 * SEC, u64::MAX);
        fill(&mut ring, 0, 4);
        assert_eq!(ring.snapshot(60 * SEC).len(), ring.len());
    }

    fn spill_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("cinder-spill-{name}-{}", std::process::id()))
    }

    #[test]
    fn spills_past_the_memory_limit_and_reads_back() {
        let dir = spill_dir("read");
        let mut ring = PacketRing::new(30 * SEC, 3_000);
        ring.set_spill(Some(&dir), u64::MAX);
        fill(&mut ring, 0, 20);
        assert!(ring.bytes() <= 3_000, "RAM {}", ring.bytes());
        assert!(ring.disk_bytes() > 0);
        // Nothing was lost: all 20 s are still there.
        assert!(ring.duration_us() >= 19 * SEC, "{}", ring.duration_us());
        let all = ring.snapshot(i64::MAX);
        assert_eq!(all.len(), 20 * 10 * 2);
        assert!(all.first().unwrap().is_video_keyframe());
        assert!(all.windows(2).all(|w| w[0].dts_us <= w[1].dts_us));
        // A short clip comes from RAM only and starts on a keyframe.
        let short = ring.snapshot(SEC);
        assert!(short.first().unwrap().is_video_keyframe() && short.len() < all.len());
        // A clip reaching into spilled footage starts on a spilled keyframe.
        let mid = ring.snapshot(12 * SEC);
        let span = mid.last().unwrap().pts_us - mid.first().unwrap().pts_us;
        assert!((12 * SEC..14 * SEC).contains(&span), "{span}");
        drop(ring);
        assert!(!dir.exists(), "spill files are removed");
    }

    #[test]
    fn time_limit_drops_spilled_footage_first() {
        let dir = spill_dir("time");
        let mut ring = PacketRing::new(8 * SEC, 2_000);
        ring.set_spill(Some(&dir), u64::MAX);
        fill(&mut ring, 0, 30);
        let d = ring.duration_us();
        assert!((7 * SEC..=8 * SEC).contains(&d), "duration {d}");
        assert_eq!(ring.snapshot(i64::MAX).first().unwrap().pts_us, 30 * SEC - d - SEC / 10);
        // Old segments are gone; with tiny GOPs everything fits one segment.
        let files = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(files, 1);
        ring.clear();
        assert!(ring.is_empty() && ring.disk_bytes() == 0);
    }

    #[test]
    fn disk_cap_drops_oldest() {
        let dir = spill_dir("cap");
        let mut ring = PacketRing::new(1000 * SEC, 2_000);
        ring.set_spill(Some(&dir), 5_000);
        fill(&mut ring, 0, 30);
        assert!(ring.disk_bytes() <= 5_000);
        assert!(ring.duration_us() < 10 * SEC);
        ring.set_spill(None, 0);
        assert!(!dir.exists());
    }

    #[test]
    fn clear_then_refill_keeps_indexes_valid() {
        let mut ring = PacketRing::new(3 * SEC, u64::MAX);
        fill(&mut ring, 0, 10);
        ring.clear();
        fill(&mut ring, 10, 10);
        assert!(!ring.snapshot(2 * SEC).is_empty());
        assert!(ring.duration_us() <= 3 * SEC);
    }

    /// The window slides continuously: at no point while filling does the
    /// buffer hold more than the limit, whatever the keyframe interval.
    #[test]
    fn never_overshoots_while_sliding() {
        for gop_frames in [10, 20, 60] {
            let mut ring = PacketRing::new(12 * SEC, u64::MAX);
            for f in 0..(60 * 10) {
                let pts = f * SEC / 10;
                ring.push(Packet { stream: 0, pts_us: pts, dts_us: pts, keyframe: f % gop_frames == 0, data: vec![0; 50] });
                ring.push(Packet { stream: 1, pts_us: pts, dts_us: pts, keyframe: true, data: vec![0; 5] });
                assert!(ring.duration_us() <= 12 * SEC, "gop {gop_frames}: {} at frame {f}", ring.duration_us());
            }
            let gop_us = gop_frames * SEC / 10;
            assert!(ring.duration_us() > 12 * SEC - gop_us, "gop {gop_frames}: {}", ring.duration_us());
            // A clip of the full length starts on a keyframe and fits the limit.
            let clip = ring.snapshot(12 * SEC);
            assert!(clip.first().unwrap().is_video_keyframe());
            assert!(clip.last().unwrap().pts_us - clip.first().unwrap().pts_us <= 12 * SEC);
        }
    }

    #[test]
    fn spilled_window_never_overshoots() {
        let dir = spill_dir("slide");
        let mut ring = PacketRing::new(6 * SEC, 1_500);
        ring.set_spill(Some(&dir), u64::MAX);
        for s in 0..40 {
            fill(&mut ring, s, 1);
            assert!(ring.duration_us() <= 6 * SEC, "{}", ring.duration_us());
        }
        assert!(ring.disk_bytes() > 0);
        assert!(ring.duration_us() >= 5 * SEC);
    }
}
