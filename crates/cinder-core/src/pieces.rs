//! Pieces of sound: what is kept of each audio track under a clip.
//!
//! A clip carries one sound per audio lane. Untouched, that is one whole
//! piece, which isn't stored anywhere. Cutting, trimming, muting or deleting
//! a lane's sound stores its pieces in the clip; what no piece covers is
//! silent. The picture is never changed by any of it.
//!
//! Pieces are ranges of the file's own time, so trimming, moving, slowing or
//! splitting the clip never moves a cut against the sound.

use crate::timeline::{Clip, Timeline, MIN_CLIP};
use serde::{Deserialize, Serialize};

/// The id of a lane's sound while it is still whole (see [`whole_id`]).
const WHOLE: u64 = 1 << 63;
/// Edges that don't touch another piece fade over this long, so a cut in
/// the middle of a sound doesn't click.
const DECLICK: f64 = 0.004;
/// The longest a piece's own fade can be, in timeline seconds.
pub const MAX_FADE: f64 = 5.0;

/// The id that stands for the uncut sound of lane `lane` in clip `clip`.
/// Nothing is stored for it, so it is made from the two.
pub fn whole_id(clip: u64, lane: usize) -> u64 {
    WHOLE | clip << 8 | lane as u64 & 0xff
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Piece {
    pub id: u64,
    /// The range kept, in seconds of the file. 0 and the file's length
    /// stand for "from the very start" and "to the very end".
    pub from: f64,
    pub to: f64,
    pub gain_db: f32,
    pub muted: bool,
    /// In timeline seconds.
    pub fade_in: f64,
    pub fade_out: f64,
}

impl Default for Piece {
    fn default() -> Self {
        Self { id: 0, from: 0.0, to: 0.0, gain_db: 0.0, muted: false, fade_in: 0.0, fade_out: 0.0 }
    }
}

impl Piece {
    fn plain(&self) -> bool {
        !self.muted && self.gain_db.abs() < 0.01 && self.fade_in < 1e-6 && self.fade_out < 1e-6
    }
}

/// A piece as it shows on the timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct PieceView {
    pub id: u64,
    pub clip: u64,
    pub lane: usize,
    /// Where it is on the timeline.
    pub start: f64,
    pub end: f64,
    /// The same in seconds of the file.
    pub from: f64,
    pub to: f64,
    pub gain_db: f32,
    pub muted: bool,
    pub fade_in: f64,
    pub fade_out: f64,
}

/// How loud a stretch of a lane's sound is, in seconds of the file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Env {
    pub from: f64,
    pub to: f64,
    pub gain: f32,
    /// Seconds of the file; 0 is a hard edge.
    pub fade_in: f64,
    pub fade_out: f64,
}

impl Env {
    pub fn at(&self, t: f64) -> f32 {
        if t < self.from || t >= self.to {
            return 0.0;
        }
        let up = if self.fade_in > 0.0 { ((t - self.from) / self.fade_in).min(1.0) } else { 1.0 };
        let down = if self.fade_out > 0.0 { ((self.to - t) / self.fade_out).min(1.0) } else { 1.0 };
        self.gain * (up * down) as f32
    }
}

impl Clip {
    /// The stored pieces of a lane, or its whole sound as one.
    fn pieces(&self, lane: usize) -> Vec<Piece> {
        match self.pieces.get(&lane) {
            Some(p) => p.clone(),
            None => vec![Piece { id: whole_id(self.id, lane), to: self.source_duration, ..Piece::default() }],
        }
    }

    /// Whether anything was done to a lane's sound here.
    pub fn sound_edited(&self, lane: usize) -> bool {
        self.envelope(lane).is_some()
    }

    /// How a lane's sound is shaped; `None` when it plays as recorded.
    /// (Empty: all of it was removed or muted.)
    pub fn envelope(&self, lane: usize) -> Option<Vec<Env>> {
        let list = self.pieces.get(&lane)?;
        let last = self.source_duration - 1e-6;
        let mut out: Vec<(Env, bool)> = Vec::new();
        for p in list.iter().filter(|p| !p.muted) {
            // The outer edges of the file are open: nothing is cut there.
            let from = if p.from <= 1e-6 { f64::NEG_INFINITY } else { p.from };
            let to = if p.to >= last { f64::INFINITY } else { p.to };
            // Pieces that only a split separates are one again.
            if let Some((e, plain)) = out.last_mut()
                && *plain
                && p.plain()
                && (e.to - from).abs() < 1e-6
            {
                e.to = to;
                continue;
            }
            out.push((Env { from, to, gain: 10f32.powf(p.gain_db / 20.0), fade_in: p.fade_in * self.speed, fade_out: p.fade_out * self.speed }, p.plain()));
        }
        if let [(e, true)] = out.as_slice()
            && e.from == f64::NEG_INFINITY
            && e.to == f64::INFINITY
        {
            return None;
        }
        let mut out: Vec<Env> = out.into_iter().map(|e| e.0).collect();
        for i in 0..out.len() {
            let meets = |a: f64, b: Option<f64>| b.is_some_and(|b| (a - b).abs() < 1e-6);
            let before = meets(out[i].from, i.checked_sub(1).map(|j| out[j].to));
            let after = meets(out[i].to, out.get(i + 1).map(|n| n.from));
            let e = &mut out[i];
            // An open edge fades where the clip begins or ends.
            if e.from == f64::NEG_INFINITY && e.fade_in > 0.0 || e.from < self.in_s && e.fade_in > 0.0 {
                e.from = self.in_s;
            } else if e.from.is_finite() && !before {
                e.fade_in = e.fade_in.max(DECLICK);
            }
            if e.to == f64::INFINITY && e.fade_out > 0.0 || e.to > self.out_s && e.fade_out > 0.0 {
                e.to = self.out_s;
            } else if e.to.is_finite() && !after {
                e.fade_out = e.fade_out.max(DECLICK);
            }
            // Two fades longer than the piece share it.
            let len = e.to - e.from;
            let both = e.fade_in + e.fade_out;
            if len.is_finite() && both > len && both > 0.0 {
                let k = (len / both).max(0.0);
                (e.fade_in, e.fade_out) = (e.fade_in * k, e.fade_out * k);
            }
        }
        out.retain(|e| e.to > e.from);
        Some(out)
    }
}

/// Where a piece is kept: clip, lane, and its place in the lane's list.
type Place = (usize, usize, usize);

impl Timeline {
    /// How much later (in seconds of the file) lane `lane` plays under clip
    /// `clip` than it was recorded.
    fn lane_shift(&self, clip: usize, lane: usize) -> f64 {
        self.lanes.get(lane).map_or(0.0, |l| l.offset_ms as f64 / 1000.0) * self.clips[clip].speed
    }

    /// The pieces of a lane under a clip, as far as the clip shows them.
    pub fn piece_views(&self, clip: usize, lane: usize) -> Vec<PieceView> {
        let c = &self.clips[clip];
        if lane as u32 >= c.audio_tracks {
            return Vec::new();
        }
        let at = self.start_of(clip);
        let shift = self.lane_shift(clip, lane);
        let last = c.source_duration - 1e-6;
        c.pieces(lane)
            .into_iter()
            .filter_map(|p| {
                let a = if p.from <= 1e-6 { c.in_s } else { (p.from + shift).max(c.in_s) };
                let b = if p.to >= last { c.out_s } else { (p.to + shift).min(c.out_s) };
                (b - a > 1e-3).then(|| PieceView {
                    id: p.id,
                    clip: c.id,
                    lane,
                    start: at + (a - c.in_s) / c.speed,
                    end: at + (b - c.in_s) / c.speed,
                    from: a - shift,
                    to: b - shift,
                    gain_db: p.gain_db,
                    muted: p.muted,
                    fade_in: p.fade_in,
                    fade_out: p.fade_out,
                })
            })
            .collect()
    }

    fn place_of(&self, id: u64) -> Option<Place> {
        if id & WHOLE != 0 {
            let (clip, lane) = ((id & !WHOLE) >> 8, (id & 0xff) as usize);
            let i = self.index_of(clip)?;
            if (lane as u32) < self.clips[i].audio_tracks && !self.clips[i].pieces.contains_key(&lane) {
                return Some((i, lane, 0));
            }
        }
        self.clips.iter().enumerate().find_map(|(i, c)| c.pieces.iter().find_map(|(lane, l)| l.iter().position(|p| p.id == id).map(|n| (i, *lane, n))))
    }

    /// A piece of sound by its id.
    pub fn piece(&self, id: u64) -> Option<PieceView> {
        let (i, lane, _) = self.place_of(id)?;
        self.piece_views(i, lane).into_iter().find(|p| p.id == id)
    }

    /// The piece of lane `lane` that plays at `t`.
    pub fn piece_at(&self, lane: usize, t: f64) -> Option<PieceView> {
        let hit = self.locate(t)?;
        self.piece_views(hit.index, lane).into_iter().find(|p| t >= p.start && t < p.end)
    }

    /// A piece to change; the lane's pieces are stored from here on.
    fn piece_mut(&mut self, id: u64) -> Option<&mut Piece> {
        let (i, lane, n) = self.place_of(id)?;
        let c = &mut self.clips[i];
        if !c.pieces.contains_key(&lane) {
            let whole = c.pieces(lane);
            c.pieces.insert(lane, whole);
        }
        c.pieces.get_mut(&lane)?.get_mut(n)
    }

    /// Cut only this piece at `t`; the picture and the other tracks stay
    /// whole. Returns the right half's id.
    pub fn split_piece(&mut self, id: u64, t: f64) -> Option<u64> {
        let v = self.piece(id)?;
        let (i, lane, n) = self.place_of(id)?;
        let speed = self.clips[i].speed;
        let cut = v.from + (t - v.start) * speed;
        if cut - v.from < MIN_CLIP || v.to - cut < MIN_CLIP {
            return None;
        }
        let new = self.id();
        let left = self.piece_mut(id)?;
        let mut right = left.clone();
        right.id = new;
        right.from = cut;
        right.fade_in = 0.0;
        left.to = cut;
        left.fade_out = 0.0;
        self.clips[i].pieces.get_mut(&lane)?.insert(n + 1, right);
        Some(new)
    }

    /// Take a piece out, leaving silence.
    pub(crate) fn remove_piece(&mut self, id: u64) -> bool {
        let Some((i, lane, n)) = self.place_of(id) else { return false };
        if self.piece_mut(id).is_none() {
            return false;
        }
        if let Some(l) = self.clips[i].pieces.get_mut(&lane) {
            l.remove(n);
        }
        true
    }

    /// Move a piece's start or end to `at` (seconds of the file), up to its
    /// neighbours and the clip.
    pub(crate) fn trim_piece(&mut self, id: u64, at: f64, head: bool) {
        let Some((i, lane, n)) = self.place_of(id) else { return };
        let Some(v) = self.piece(id) else { return };
        let shift = self.lane_shift(i, lane);
        let c = &self.clips[i];
        let list = c.pieces(lane);
        let (first, last) = (c.in_s - shift, c.out_s - shift);
        let len = c.source_duration;
        if head {
            let before = n.checked_sub(1).map(|j| list[j].to);
            let low = before.unwrap_or(0.0).max(0.0);
            let mut to = at.max(low).min((v.to - MIN_CLIP).max(low));
            // Pulled out all the way: open again, so it follows the clip.
            if before.is_none() && to <= first + 1e-6 {
                to = 0.0;
            }
            if let Some(p) = self.piece_mut(id) {
                p.from = to;
            }
        } else {
            let after = list.get(n + 1).map(|p| p.from);
            let high = after.unwrap_or(len).min(len);
            let mut to = at.min(high).max((v.from + MIN_CLIP).min(high));
            if after.is_none() && to >= last - 1e-6 {
                to = len;
            }
            if let Some(p) = self.piece_mut(id) {
                p.to = to;
            }
        }
    }

    pub fn set_piece_gain(&mut self, id: u64, gain_db: f32) {
        if let Some(p) = self.piece_mut(id) {
            p.gain_db = gain_db.clamp(-40.0, 12.0);
        }
    }

    pub fn set_piece_muted(&mut self, id: u64, muted: bool) {
        if let Some(p) = self.piece_mut(id) {
            p.muted = muted;
        }
    }

    /// Set a piece's fade in (`head`) or fade out, in timeline seconds.
    pub fn set_piece_fade(&mut self, id: u64, head: bool, len: f64) {
        let Some(room) = self.piece(id).map(|v| v.end - v.start) else { return };
        if let Some(p) = self.piece_mut(id) {
            let other = if head { p.fade_out } else { p.fade_in };
            let len = len.clamp(0.0, MAX_FADE).min((room - other).max(0.0));
            *(if head { &mut p.fade_in } else { &mut p.fade_out }) = len;
        }
    }

    /// Put a lane's sound under a clip back as it was recorded.
    pub fn restore_sound(&mut self, clip: u64, lane: usize) {
        if let Some(i) = self.index_of(clip) {
            self.clips[i].pieces.remove(&lane);
        }
    }

    /// New ids for a copied clip's pieces.
    pub(crate) fn renew_pieces(&mut self, c: &mut Clip) {
        for p in c.pieces.values_mut().flatten() {
            p.id = self.id();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// One 10 s clip with Master, Game and Mic, used from 2 s to 8 s.
    fn tl() -> (Timeline, u64) {
        let mut t = Timeline::default();
        let id = t.add_clip(PathBuf::from("a.mkv"), 10.0, 1920, 1080, 60.0, 3);
        t.set_audio_names(id, ["Master", "Game", "Mic"].map(String::from).to_vec());
        t.set_in(id, 2.0);
        t.set_out(id, 8.0);
        (t, id)
    }

    #[test]
    fn untouched_sound_is_one_piece_and_stores_nothing() {
        let (t, id) = tl();
        let v = t.piece_views(0, 2);
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].id, v[0].start, v[0].end, v[0].from, v[0].to), (whole_id(id, 2), 0.0, 6.0, 2.0, 8.0));
        assert!(t.has(v[0].id) && t.clips[0].envelope(2).is_none() && !serde_json::to_string(&t).unwrap().contains("pieces"));
        assert!(t.piece_views(0, 3).is_empty(), "the file has no such track");
    }

    #[test]
    fn splitting_and_deleting_touch_one_track_only() {
        let (mut t, id) = tl();
        let right = t.split_piece(whole_id(id, 2), 2.0).unwrap();
        assert_eq!(t.clips.len(), 1);
        assert_eq!(t.piece_views(0, 1).len(), 1);
        assert!(t.clips[0].envelope(2).is_none(), "a cut alone changes no sound");
        let mid_end = t.split_piece(right, 4.0).unwrap();
        assert!(t.remove(right));
        let v = t.piece_views(0, 2);
        assert_eq!(v.iter().map(|p| (p.start, p.end)).collect::<Vec<_>>(), vec![(0.0, 2.0), (4.0, 6.0)]);
        assert!(!t.has(right) && t.has(mid_end) && t.has(whole_id(id, 2)));
        let e = t.clips[0].envelope(2).unwrap();
        let at = |s: f64| e.iter().map(|p| p.at(s)).sum::<f32>();
        assert_eq!((at(3.0), at(5.0), at(7.0)), (1.0, 0.0, 1.0));
        assert!(at(4.0 - 0.002) < 0.9, "the cut edge fades instead of clicking");
        assert!(t.split_piece(mid_end, 4.05).is_none(), "too short");
        // The rest goes too: silence, not the whole sound again.
        t.remove(whole_id(id, 2));
        t.remove(mid_end);
        assert_eq!(t.clips[0].envelope(2), Some(vec![]));
        assert_eq!(t.duration(), 6.0);
        t.restore_sound(id, 2);
        assert!(t.has(whole_id(id, 2)));
    }

    #[test]
    fn pieces_trim_within_their_neighbours_and_open_again() {
        let (mut t, id) = tl();
        let left = whole_id(id, 1);
        let right = t.split_piece(left, 3.0).unwrap();
        t.set_out(left, 4.0);
        assert_eq!(t.piece(left).unwrap().end, 2.0);
        t.set_in(right, 1.0);
        assert_eq!(t.piece(right).unwrap().start, 2.0, "stops at the piece before");
        t.set_in(left, 3.5);
        assert_eq!(t.piece(left).unwrap().start, 1.5);
        t.set_in(left, 0.5);
        // Pulled past the clip's start: it follows when the clip is let out.
        t.set_in(id, 0.0);
        assert_eq!(t.piece(left).unwrap().start, 0.0);
        assert!(t.clips[0].envelope(1).is_none());
    }

    #[test]
    fn splitting_and_copying_clips_keeps_their_cuts() {
        let (mut t, id) = tl();
        let r = t.split_piece(whole_id(id, 1), 1.0).unwrap();
        let r2 = t.split_piece(r, 5.0).unwrap();
        t.remove(r);
        let half = t.split_at(3.0).unwrap();
        let ids: Vec<u64> = (0..2).flat_map(|c| t.piece_views(c, 1)).map(|p| p.id).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids[0] == whole_id(id, 1) && ids[1] != r2);
        assert_eq!(t.piece_views(1, 1)[0].start, 5.0);
        let copy = t.duplicate(half).unwrap();
        let i = t.index_of(copy).unwrap();
        assert_ne!(t.piece_views(i, 1)[0].id, ids[1]);
    }

    #[test]
    fn levels_mutes_and_fades_shape_the_sound() {
        let (mut t, id) = tl();
        let g = whole_id(id, 1);
        t.set_piece_gain(g, -6.0);
        t.set_piece_fade(g, true, 1.0);
        let e = t.clips[0].envelope(1).unwrap();
        assert!((e[0].at(2.5) - 0.2506).abs() < 0.01, "half way up the fade");
        assert!((e[0].at(5.0) - 0.501).abs() < 0.01);
        t.set_piece_fade(g, false, 60.0);
        assert_eq!(t.piece(g).unwrap().fade_out, 5.0, "fades share the piece");
        t.set_piece_muted(g, true);
        assert_eq!(t.clips[0].envelope(1), Some(vec![]));
        assert!(!t.can_stream_copy() || t.lanes[1].muted);
    }

    #[test]
    fn a_shifted_lane_is_cut_where_it_shows() {
        let (mut t, id) = tl();
        t.lanes[2].offset_ms = 500;
        let r = t.split_piece(whole_id(id, 2), 3.0).unwrap();
        let v = t.piece(r).unwrap();
        assert_eq!((v.start, v.from), (3.0, 4.5));
        let back: Timeline = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(back, t);
    }
}
