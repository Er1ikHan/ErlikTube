//! Music videos as moving pictures: YouTube's H.264 in fragmented MP4, decoded on the CPU
//! with OpenH264 and handed to the UI in time with the audio.
//!
//! The audio engine stays the clock: a thread here fetches one fragment at a time from
//! where the song is, decodes it, and keeps a few frames ready. The UI takes whichever frame
//! is due. Nothing runs unless the listener turned video on.

use std::cell::RefCell;
use std::collections::{BinaryHeap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use openh264::OpenH264API;
use openh264::decoder::{Decoder, DecoderConfig, Flush};
use openh264::formats::YUVSource;

use crate::audio::AudioStatus;
use crate::innertube::VideoStream;

/// Frames kept ready: 1.2s at 30fps (0.6s at 60fps) so high-bitrate gaming scenes never starve playback.
const READY: usize = 36;
/// Decoded this far behind the clock, a frame isn't worth converting: it would never show.
const LATE: f64 = 0.10;
/// The clock this far before what's waiting to show is a seek back.
const SEEK_BACK: f64 = 0.5;

// ---------------------------------------------------------------------------- MP4

pub(crate) fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn be64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// The complete boxes in `b`: type, contents.
pub(crate) fn boxes(b: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let size = be32(b, at)? as usize;
        let body = b.get(at + 8..at + size).filter(|_| size >= 8)?;
        let kind = &b[at + 4..at + 8];
        at += size;
        Some((kind, body))
    })
}

/// The first box along `path`.
pub(crate) fn find<'a>(b: &'a [u8], path: &[&str]) -> Option<&'a [u8]> {
    let (head, rest) = path.split_first()?;
    let body = boxes(b).find(|(kind, _)| *kind == head.as_bytes())?.1;
    if rest.is_empty() { Some(body) } else { find(body, rest) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Av1,
    Vp9,
}

/// What the start of the file says about all of it.
#[derive(Debug, PartialEq)]
pub struct Track {
    codec: VideoCodec,
    /// The decoder's setup, as length-prefixed-free NAL units with start codes.
    params: Vec<u8>,
    /// Bytes in each NAL unit's length prefix.
    nal_len: usize,
    timescale: u32,
    default_duration: u32,
    /// The presentation time of the first sample, in timescale units.
    start: i64,
    colors: Colors,
}

/// How a picture's numbers turn into colours, as its stream's header says: the range black
/// and white are at, and the matrix. A stream that doesn't say gets YouTube's own: TV range
/// (black at 16, white at 235) and BT.709, which its H.264 is at every size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Colors {
    full_range: bool,
    /// BT.601's matrix, as SD broadcasts have, rather than BT.709's.
    bt601: bool,
}

/// [`Colors`] as L1-cache-resident lookup tables in 65536ths: avoids per-pixel multiplies
/// during 60fps 1080p/1440p/4K NV12/YUV -> RGBA conversion.
struct ToRgb {
    y_lut: [i32; 256],
    rv_lut: [i32; 256],
    gu_lut: [i32; 256],
    gv_lut: [i32; 256],
    bu_lut: [i32; 256],
}

impl Colors {
    fn to_rgb(self) -> ToRgb {
        let (kr, kb) = if self.bt601 { (0.299, 0.114) } else { (0.2126, 0.0722) };
        let kg = 1.0 - kr - kb;
        // TV range spreads 16..=235 (and colour's ±112) out over all of 0..=255.
        let (black, y_scale, c_scale) = if self.full_range { (0, 1.0, 1.0) } else { (16, 255.0 / 219.0, 255.0 / 224.0) };
        let f = |x: f64| (x * 65536.0).round() as i32;
        let (y_k, rv_k, gu_k, gv_k, bu_k) = (
            f(y_scale),
            f(2.0 * (1.0 - kr) * c_scale),
            f(2.0 * (1.0 - kb) * kb / kg * c_scale),
            f(2.0 * (1.0 - kr) * kr / kg * c_scale),
            f(2.0 * (1.0 - kb) * c_scale),
        );
        let mut y_lut = [0i32; 256];
        let mut rv_lut = [0i32; 256];
        let mut gu_lut = [0i32; 256];
        let mut gv_lut = [0i32; 256];
        let mut bu_lut = [0i32; 256];
        for i in 0..256 {
            let v = i as i32;
            y_lut[i] = (v - black) * y_k + 32768;
            let c = v - 128;
            rv_lut[i] = rv_k * c;
            gu_lut[i] = gu_k * c;
            gv_lut[i] = gv_k * c;
            bu_lut[i] = bu_k * c;
        }
        ToRgb { y_lut, rv_lut, gu_lut, gv_lut, bu_lut }
    }
}

impl ToRgb {
    #[inline(always)]
    fn chroma(&self, u: u8, v: u8) -> (i32, i32, i32) {
        let (ui, vi) = (u as usize, v as usize);
        (self.rv_lut[vi], self.gu_lut[ui] + self.gv_lut[vi], self.bu_lut[ui])
    }

    #[inline(always)]
    fn rgb(&self, y: u8, u: u8, v: u8) -> egui::Color32 {
        let (rv, guv, bu) = self.chroma(u, v);
        self.rgb_with_chroma(y, rv, guv, bu)
    }

    #[inline(always)]
    fn rgb_with_chroma(&self, y: u8, rv: i32, guv: i32, bu: i32) -> egui::Color32 {
        let l = self.y_lut[y as usize];
        let c = |x: i32| (x >> 16).clamp(0, 255) as u8;
        egui::Color32::from_rgb(c(l + rv), c(l - guv), c(l + bu))
    }
}

/// What a sequence parameter set (an SPS NAL unit, header byte and all) says of colours, from
/// its video usability information; `None` if it's cut short.
fn sps_colors(nal: &[u8]) -> Option<Colors> {
    if nal.first()? & 0x1f != 7 {
        return None;
    }
    // Without the bytes that keep start codes out of it: a 3 after two zeros.
    let mut rbsp = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal.get(1..)? {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        rbsp.push(b);
    }
    let mut r = Bits { b: &rbsp, at: 0 };
    let profile = r.bits(8)?;
    r.bits(16)?; // constraint flags, level
    r.ue()?; // id
    if matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        let chroma = r.ue()?;
        if chroma == 3 {
            r.bit()?;
        }
        r.ue()?; // bit depths
        r.ue()?;
        r.bit()?;
        if r.bit()? == 1 {
            // Scaling lists: read through for their length.
            for i in 0..if chroma == 3 { 12 } else { 8 } {
                if r.bit()? == 1 {
                    let (mut last, mut next) = (8, 8);
                    for _ in 0..if i < 6 { 16 } else { 64 } {
                        if next != 0 {
                            next = (last + r.se()? + 256) % 256;
                        }
                        if next != 0 {
                            last = next;
                        }
                    }
                }
            }
        }
    }
    r.ue()?; // frame number size
    match r.ue()? {
        0 => {
            r.ue()?;
        }
        1 => {
            r.bit()?;
            r.se()?;
            r.se()?;
            for _ in 0..r.ue()? {
                r.se()?;
            }
        }
        _ => {}
    }
    r.ue()?; // reference frames
    r.bit()?;
    r.ue()?; // size in macroblocks
    r.ue()?;
    if r.bit()? == 0 {
        r.bit()?;
    }
    r.bit()?;
    if r.bit()? == 1 {
        // Cropping.
        for _ in 0..4 {
            r.ue()?;
        }
    }
    // No VUI, or no video signal type in it: nothing said.
    if r.bit()? == 0 {
        return Some(Colors::default());
    }
    if r.bit()? == 1 && r.bits(8)? == 255 {
        r.bits(32)?; // the pixels' own aspect ratio
    }
    if r.bit()? == 1 {
        r.bit()?; // overscan
    }
    if r.bit()? == 0 {
        return Some(Colors::default());
    }
    r.bits(3)?; // video format
    let full_range = r.bit()? == 1;
    // Primaries and transfer, then the matrix: 5 and 6 are BT.601's, 1 (and unsaid) BT.709's.
    let matrix = if r.bit()? == 1 { r.bits(24)? & 0xff } else { 2 };
    Some(Colors { full_range, bt601: matches!(matrix, 5 | 6) })
}

/// Reads an SPS bit by bit.
struct Bits<'a> {
    b: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<u32> {
        let byte = *self.b.get(self.at / 8)?;
        let bit = byte >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(bit as u32)
    }

    fn bits(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0, |v, _| Some(v << 1 | self.bit()?))
    }

    /// Exp-Golomb: as many zeros as bits to follow, a one, then those bits.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some(((1u64 << zeros) - 1 + self.bits(zeros)? as u64).min(u32::MAX as u64) as u32)
    }

    fn se(&mut self) -> Option<i32> {
        let k = self.ue()? as i64;
        Some(if k & 1 == 1 { (k + 1) / 2 } else { -(k / 2) } as i32)
    }
}

fn parse_colr_box(stsd: &[u8]) -> Option<Colors> {
    let pos = stsd.windows(4).position(|w| w == b"colr")?;
    let payload = stsd.get(pos + 4..)?;
    if payload.get(..4) != Some(b"nclx") || payload.len() < 11 {
        return None;
    }
    let matrix = u16::from_be_bytes([payload[8], payload[9]]);
    let full_range = (payload[10] & 0x80) != 0;
    Some(Colors { full_range, bt601: matches!(matrix, 5 | 6) })
}

fn parse_track(moov: &[u8]) -> Option<Track> {
    let mdia = ["trak", "mdia"];
    let mdhd = find(moov, &[mdia[0], mdia[1], "mdhd"])?;
    let timescale = if mdhd[0] == 1 { be32(mdhd, 20)? } else { be32(mdhd, 12)? };
    let stsd = find(moov, &["trak", "mdia", "minf", "stbl", "stsd"])?;
    let (codec, params, nal_len, colors) = if let Some(avcc_pos) = stsd.windows(4).position(|w| w == b"avcC") {
        let c = stsd.get(avcc_pos + 4..)?;
        let nal_len = (*c.get(4)? & 3) as usize + 1;
        // The first SPS's: the one a stream starts with.
        let colors = c.get(6..8).and_then(|n| c.get(8..8 + u16::from_be_bytes([n[0], n[1]]) as usize)).and_then(sps_colors).unwrap_or_default();
        let mut params = Vec::new();
        let mut o = 6;
        let mut copy = |count: usize, o: &mut usize| -> Option<()> {
            for _ in 0..count {
                let n = u16::from_be_bytes([*c.get(*o)?, *c.get(*o + 1)?]) as usize;
                params.extend_from_slice(&[0, 0, 0, 1]);
                params.extend_from_slice(c.get(*o + 2..*o + 2 + n)?);
                *o += 2 + n;
            }
            Some(())
        };
        copy((*c.get(5)? & 31) as usize, &mut o)?;
        let pps = *c.get(o)? as usize;
        o += 1;
        copy(pps, &mut o)?;
        (VideoCodec::H264, params, nal_len, colors)
    } else if stsd.windows(4).any(|w| w == b"av1C") {
        (VideoCodec::Av1, Vec::new(), 0, parse_colr_box(stsd).unwrap_or_default())
    } else if stsd.windows(4).any(|w| w == b"vpcC") {
        (VideoCodec::Vp9, Vec::new(), 0, parse_colr_box(stsd).unwrap_or_default())
    } else {
        return None;
    };
    let default_duration = find(moov, &["mvex", "trex"]).and_then(|t| be32(t, 12)).unwrap_or(0);
    // With B-frames the first frame shows late; the edit list takes that back out.
    let start = find(moov, &["trak", "edts", "elst"]).and_then(|e| if e[0] == 1 { be64(e, 16).map(|v| v as i64) } else { be32(e, 12).map(|v| v as i32 as i64) }).filter(|v| *v > 0).unwrap_or(0);
    Some(Track { codec, params, nal_len, timescale, default_duration, start, colors })
}

/// One piece of the file, from its index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fragment {
    offset: u64,
    size: u32,
    /// Seconds.
    start: f64,
}

/// The `sidx` box's fragments. `after`: the byte right after the box, where offsets count from.
fn parse_index(sidx: &[u8], after: u64) -> Option<Vec<Fragment>> {
    let v1 = *sidx.first()? == 1;
    let timescale = be32(sidx, 8)? as f64;
    let (mut time, first, mut at) = if v1 { (be64(sidx, 12)?, be64(sidx, 20)?, 28) } else { (be32(sidx, 12)? as u64, be32(sidx, 16)? as u64, 20) };
    let count = u16::from_be_bytes(sidx.get(at + 2..at + 4)?.try_into().ok()?) as usize;
    at += 4;
    let mut offset = after + first;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let size = be32(sidx, at)? & 0x7fff_ffff;
        if size == 0 { return None; }
        out.push(Fragment { offset, size, start: time as f64 / timescale });
        offset += size as u64;
        time += be32(sidx, at + 4)? as u64;
        at += 12;
    }
    Some(out)
}

/// The fragment holding `secs`.
fn fragment_at(fragments: &[Fragment], secs: f64) -> usize {
    fragments.partition_point(|f| f.start <= secs).saturating_sub(1)
}

/// A frame's bytes in the fragment, and when it shows.
#[derive(Debug, PartialEq)]
struct Sample {
    at: usize,
    size: usize,
    /// Seconds.
    pts: f64,
}

/// The samples of a whole fragment (`moof` and `mdat` pairs), in decode order.
fn parse_fragment(b: &[u8], track: &Track) -> Vec<Sample> {
    let mut out = Vec::new();
    let mut start = 0;
    while let Some(size) = be32(b, start).map(|s| s as usize) {
        if size < 8 || start + size > b.len() {
            break;
        }
        if &b[start + 4..start + 8] == b"moof" {
            parse_moof(&b[start + 8..start + size], start, track, &mut out);
        }
        start += size;
    }
    out
}

fn parse_moof(moof: &[u8], moof_at: usize, track: &Track, out: &mut Vec<Sample>) -> Option<()> {
    let traf = find(moof, &["traf"])?;
    let tfhd = find(traf, &["tfhd"])?;
    let flags = be32(tfhd, 0)? & 0xff_ffff;
    let mut o = 8;
    if flags & 0x1 != 0 {
        o += 8;
    }
    if flags & 0x2 != 0 {
        o += 4;
    }
    let default_duration = if flags & 0x8 != 0 {
        o += 4;
        be32(tfhd, o - 4)?
    } else {
        track.default_duration
    };
    let default_size = if flags & 0x10 != 0 { be32(tfhd, o)? } else { 0 };
    let tfdt = find(traf, &["tfdt"])?;
    let mut time = if tfdt[0] == 1 { be64(tfdt, 4)? as i64 } else { be32(tfdt, 4)? as i64 };
    let scale = track.timescale.max(1) as f64;
    // Counted from the start of the `moof`, as YouTube's and Apple's files say to.
    let mut at = moof_at;
    // Every run of samples: Apple's clips have two in each fragment, and a run without
    // an offset of its own carries on from the one before.
    for trun in boxes(traf).filter(|(kind, _)| *kind == b"trun").map(|(_, body)| body) {
        let flags = be32(trun, 0)? & 0xff_ffff;
        let count = be32(trun, 4)? as usize;
        let mut o = 8;
        if flags & 0x1 != 0 {
            at = (moof_at as i64 + be32(trun, o)? as i32 as i64) as usize;
            o += 4;
        }
        if flags & 0x4 != 0 {
            o += 4;
        }
        for _ in 0..count {
            let duration = if flags & 0x100 != 0 {
                o += 4;
                be32(trun, o - 4)?
            } else {
                default_duration
            };
            let size = if flags & 0x200 != 0 {
                o += 4;
                be32(trun, o - 4)?
            } else {
                default_size
            } as usize;
            if flags & 0x400 != 0 {
                o += 4;
            }
            let offset = if flags & 0x800 != 0 {
                o += 4;
                be32(trun, o - 4)? as i32 as i64
            } else {
                0
            };
            out.push(Sample { at, size, pts: (time + offset - track.start) as f64 / scale });
            at += size;
            time += duration as i64;
        }
    }
    Some(())
}

/// A sample's length-prefixed NAL units with start codes, written into a reusable buffer.
fn annex_b_into(sample: &[u8], nal_len: usize, out: &mut Vec<u8>) {
    out.clear();
    out.reserve(sample.len() + 16);
    let mut i = 0;
    while i + nal_len <= sample.len() {
        let len = sample[i..i + nal_len].iter().fold(0usize, |n, b| n << 8 | *b as usize);
        i += nal_len;
        let Some(nal) = sample.get(i..i + len) else { break };
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
        i += len;
    }
}

/// A sample's length-prefixed NAL units with start codes, as the decoder takes them.
fn annex_b(sample: &[u8], nal_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(sample.len() + 16);
    annex_b_into(sample, nal_len, &mut out);
    out
}

// ---------------------------------------------------------------------------- player

pub struct Frame {
    pub pts: f64,
    pub image: egui::ColorImage,
}

/// The glow's size: stretched across the window it's soft on its own.
pub const GLOW_SIZE: [usize; 2] = [32, 18];

/// The frame's colours at [`GLOW_SIZE`], as averages of a few pixels from each block.
pub fn glow_colors(frame: &egui::ColorImage) -> Vec<[f32; 3]> {
    let ([w, h], [gw, gh]) = (frame.size, GLOW_SIZE);
    let mut out = Vec::with_capacity(gw * gh);
    if w == 0 || h == 0 {
        return vec![[0.0; 3]; gw * gh];
    }
    for gy in 0..gh {
        for gx in 0..gw {
            let mut sum = [0.0f32; 3];
            for (ox, oy) in [(1, 1), (3, 1), (1, 3), (3, 3)] {
                let (x, y) = ((gx * 4 + ox) * w / (gw * 4), (gy * 4 + oy) * h / (gh * 4));
                let c = frame.pixels[y * w + x];
                sum[0] += c.r() as f32 / 4.0;
                sum[1] += c.g() as f32 / 4.0;
                sum[2] += c.b() as f32 / 4.0;
            }
            out.push(sum);
        }
    }
    out
}

/// The part of a frame inside black bars that came with the video (a 4:3 video sent as 16:9,
/// a film letterboxed in it), as a fraction of the frame. `None` when the frame is too dark
/// at its edges to tell. Bars count only as wide on both sides, so a dark scene at one edge
/// doesn't crop the picture.
pub fn content_uv(frame: &egui::ColorImage) -> Option<egui::Rect> {
    let [w, h] = frame.size;
    if w < 32 || h < 32 || frame.pixels.len() < w * h {
        return None;
    }
    let dark = |c: egui::Color32| c.r().max(c.g()).max(c.b()) < 28;
    let col = |x: usize| (0..h).step_by((h / 48).max(1)).all(|y| dark(frame.pixels[y * w + x]));
    let row = |y: usize| (0..w).step_by((w / 64).max(1)).all(|x| dark(frame.pixels[y * w + x]));
    let (cap_x, cap_y) = (w / 4, h / 4);
    let left = (0..cap_x).take_while(|&x| col(x)).count();
    let right = (0..cap_x).take_while(|&x| col(w - 1 - x)).count();
    let top = (0..cap_y).take_while(|&y| row(y)).count();
    let bottom = (0..cap_y).take_while(|&y| row(h - 1 - y)).count();
    // Dark right across: a dark scene, not bars.
    if (left == cap_x && right == cap_x) || (top == cap_y && bottom == cap_y) {
        return None;
    }
    // A bar under 1% is the encoder's edge, not a bar. Past one, 2 px more for its soft edge.
    let bar = |a: usize, b: usize, size: usize| match a.min(b) {
        n if n * 100 < size => 0,
        n => (n + 2).min(size / 4),
    };
    let (x, y) = (bar(left, right, w), bar(top, bottom, h));
    Some(egui::Rect::from_min_max(
        egui::pos2(x as f32 / w as f32, y as f32 / h as f32),
        egui::pos2(1.0 - x as f32 / w as f32, 1.0 - y as f32 / h as f32),
    ))
}

#[derive(Default)]
struct Shared {
    frames: Mutex<VecDeque<Frame>>,
    space: Condvar,
    stop: AtomicBool,
    failed: AtomicBool,
    refused: AtomicBool,
    first_frame_ready: AtomicBool,
}

/// A video being decoded along with the audio. Stops when dropped.
pub struct Player {
    shared: Arc<Shared>,
    status: Arc<AudioStatus>,
    height: u32,
    source: crate::innertube::VideoSource,
}

/// The clock video aligns with: heard audio (smooth position minus speaker latency).
#[inline]
fn video_clock(status: &AudioStatus) -> f64 {
    let waiting = status.video_wait_gen.load(Ordering::Acquire);
    if waiting != 0 && waiting == status.wanted_gen.load(Ordering::Acquire) {
        return status.video_start_ms.load(Ordering::Relaxed) as f64 / 1000.0;
    }
    status.position_smooth().saturating_sub(status.lyric_latency()).as_secs_f64()
}

impl Player {
    pub fn start(stream: VideoStream, http: reqwest::Client, status: Arc<AudioStatus>) -> Self {
        let height = stream.height;
        let source = stream.source;
        let shared = Arc::new(Shared::default());
        let (s, clock) = (shared.clone(), status.clone());
        std::thread::Builder::new()
            .name("video".into())
            .spawn(move || {
                if let Err(e) = run(&stream, &http, &clock, &s) {
                    let is_refused = e.downcast_ref::<reqwest::Error>()
                        .and_then(reqwest::Error::status)
                        .is_some_and(|st| matches!(st.as_u16(), 403 | 410));
                    if is_refused {
                        s.refused.store(true, Ordering::Relaxed);
                    }
                    log::warn!("video ({source:?}): {e:#}");
                    s.failed.store(true, Ordering::Relaxed);
                }
            })
            .expect("a thread for the video");
        Self { shared, status, height, source }
    }

    pub fn source(&self) -> crate::innertube::VideoSource {
        self.source
    }

    pub fn refused(&self) -> bool {
        self.shared.refused.load(Ordering::Relaxed)
    }

    /// How tall the stream it plays is: the quality it plays at.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The frame to show now, if a newer one than the last is due.
    /// Small 8ms lead aligns with half a 60Hz vsync interval for smooth cadence.
    pub fn take_due(&self) -> Option<Frame> {
        let now = video_clock(&self.status) + 0.008;
        let mut frames = self.shared.frames.lock().unwrap();
        let mut due = None;
        while frames.front().is_some_and(|f| f.pts <= now) {
            due = frames.pop_front();
        }
        drop(frames);
        if due.is_some() {
            self.shared.space.notify_one();
        }
        due
    }

    /// Time until the next buffered frame is due on the audio clock (`None` if buffer is empty).
    pub fn next_due_in(&self) -> Option<Duration> {
        let now = video_clock(&self.status) + 0.008;
        let pts = self.shared.frames.lock().unwrap().front().map(|f| f.pts)?;
        let delta = (pts - now).max(0.0);
        Some(Duration::from_secs_f64(delta))
    }

    /// A first picture has been decoded, even if it is not yet due on the audio clock.
    pub fn first_frame_ready(&self) -> bool {
        self.shared.first_frame_ready.load(Ordering::Acquire)
    }

    /// It can't play: the picture stays.
    pub fn failed(&self) -> bool {
        self.shared.failed.load(Ordering::Relaxed)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.space.notify_all();
    }
}

fn new_decoder(track: &Track) -> anyhow::Result<Decoder> {
    // YouTube's H.264 has B-frames: flushing after every sample runs the decoder out of
    // picture buffers within a few frames.
    let config = DecoderConfig::new().flush_after_decode(Flush::NoFlush);
    let mut decoder = Decoder::with_api_config(OpenH264API::from_source(), config)?;
    for nal in openh264::nal_units(&track.params) {
        decoder.decode(nal)?;
    }
    Ok(decoder)
}

/// Times as sorted on the way out of the decoder, which returns frames in display order.
#[derive(PartialEq)]
struct Pts(f64);
impl Eq for Pts {}
impl PartialOrd for Pts {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Pts {
    // Smallest first out of the heap.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.0.total_cmp(&self.0)
    }
}

/// The picture in `colors`. Not openh264's own `write_rgba8`, which takes every stream for
/// full range and BT.601: on YouTube's that lifts black to grey.
/// Processes 2x2 pixel blocks per chroma sample to minimize CPU overhead at 1080p.
fn to_image(yuv: &openh264::decoder::DecodedYUV, colors: Colors) -> egui::ColorImage {
    let (w, h) = yuv.dimensions();
    let (ys, us, vs) = yuv.strides();
    let (y, u, v) = (yuv.y(), yuv.u(), yuv.v());
    let m = colors.to_rgb();
    let total = w * h;
    let mut pixels: Vec<egui::Color32> = Vec::with_capacity(total);
    let spare = &mut pixels.spare_capacity_mut()[..total];
    let pairs = w / 2;
    let mut row = 0;
    while row + 1 < h {
        let crow = row >> 1;
        let yr0 = &y[row * ys..row * ys + w];
        let yr1 = &y[(row + 1) * ys..(row + 1) * ys + w];
        let ur = &u[crow * us..crow * us + w.div_ceil(2)];
        let vr = &v[crow * vs..crow * vs + w.div_ceil(2)];
        let (out0, out1) = spare[row * w..(row + 2) * w].split_at_mut(w);
        for ((((&u_val, &v_val), y0p), y1p), (o0p, o1p)) in ur[..pairs]
            .iter()
            .zip(&vr[..pairs])
            .zip(yr0.chunks_exact(2))
            .zip(yr1.chunks_exact(2))
            .zip(out0.chunks_exact_mut(2).zip(out1.chunks_exact_mut(2)))
        {
            let (rv, guv, bu) = m.chroma(u_val, v_val);
            o0p[0].write(m.rgb_with_chroma(y0p[0], rv, guv, bu));
            o0p[1].write(m.rgb_with_chroma(y0p[1], rv, guv, bu));
            o1p[0].write(m.rgb_with_chroma(y1p[0], rv, guv, bu));
            o1p[1].write(m.rgb_with_chroma(y1p[1], rv, guv, bu));
        }
        if w & 1 != 0 {
            let x = w - 1;
            let cx = x >> 1;
            out0[x].write(m.rgb(yr0[x], ur[cx], vr[cx]));
            out1[x].write(m.rgb(yr1[x], ur[cx], vr[cx]));
        }
        row += 2;
    }
    if row < h {
        let crow = row >> 1;
        let yr = &y[row * ys..row * ys + w];
        let ur = &u[crow * us..crow * us + w.div_ceil(2)];
        let vr = &v[crow * vs..crow * vs + w.div_ceil(2)];
        let out = &mut spare[row * w..(row + 1) * w];
        for x in 0..w {
            out[x].write(m.rgb(yr[x], ur[x >> 1], vr[x >> 1]));
        }
    }
    // SAFETY: every element in `0..total` was written above.
    unsafe { pixels.set_len(total) };
    egui::ColorImage { size: [w, h], source_size: egui::vec2(w as f32, h as f32), pixels }
}

/// Convert NV12 (`Y` plane of height `coded_h` * `stride`, interleaved `UV` plane) into `ColorImage`
/// cropped to visible `w x h`, using fast 2x2 luma/chroma blocks without redundant zero-init.
fn nv12_to_image(buf: &[u8], stride: usize, coded_h: usize, w: usize, h: usize, colors: Colors) -> egui::ColorImage {
    let m = colors.to_rgb();
    let uv_base = stride.saturating_mul(coded_h);
    let total = w * h;
    let mut pixels: Vec<egui::Color32> = Vec::with_capacity(total);
    let spare = &mut pixels.spare_capacity_mut()[..total];
    let pairs = w / 2;
    let mut row = 0;
    while row + 1 < h {
        let crow = row >> 1;
        let y0_off = row * stride;
        let y1_off = (row + 1) * stride;
        let uv_off = uv_base + crow * stride;
        let uv_need = pairs * 2;
        if y1_off + w > buf.len() || uv_off + uv_need > buf.len() {
            for slot in &mut spare[row * w..] {
                slot.write(egui::Color32::BLACK);
            }
            // SAFETY: all rows before `row` were written in the loop and the rest filled above.
            unsafe { pixels.set_len(total) };
            return egui::ColorImage { size: [w, h], source_size: egui::vec2(w as f32, h as f32), pixels };
        }
        let yr0 = &buf[y0_off..y0_off + w];
        let yr1 = &buf[y1_off..y1_off + w];
        let uv_row = &buf[uv_off..uv_off + uv_need];
        let (out0, out1) = spare[row * w..(row + 2) * w].split_at_mut(w);
        for (((uv, y0p), y1p), (o0p, o1p)) in uv_row
            .chunks_exact(2)
            .zip(yr0.chunks_exact(2))
            .zip(yr1.chunks_exact(2))
            .zip(out0.chunks_exact_mut(2).zip(out1.chunks_exact_mut(2)))
        {
            let (rv, guv, bu) = m.chroma(uv[0], uv[1]);
            o0p[0].write(m.rgb_with_chroma(y0p[0], rv, guv, bu));
            o0p[1].write(m.rgb_with_chroma(y0p[1], rv, guv, bu));
            o1p[0].write(m.rgb_with_chroma(y1p[0], rv, guv, bu));
            o1p[1].write(m.rgb_with_chroma(y1p[1], rv, guv, bu));
        }
        if w & 1 != 0 {
            let x = w - 1;
            if uv_off + x + 1 < buf.len() {
                let (rv, guv, bu) = m.chroma(buf[uv_off + x], buf[uv_off + x + 1]);
                out0[x].write(m.rgb_with_chroma(yr0[x], rv, guv, bu));
                out1[x].write(m.rgb_with_chroma(yr1[x], rv, guv, bu));
            } else {
                out0[x].write(egui::Color32::BLACK);
                out1[x].write(egui::Color32::BLACK);
            }
        }
        row += 2;
    }
    if row < h {
        let out = &mut spare[row * w..(row + 1) * w];
        let crow = row >> 1;
        let uv_off = uv_base + crow * stride;
        if row * stride + w <= buf.len() && uv_off < buf.len() {
            let yr = &buf[row * stride..row * stride + w];
            let uv_row = &buf[uv_off..];
            for (x, slot) in out.iter_mut().enumerate() {
                let cx = x & !1;
                if cx + 1 < uv_row.len() {
                    slot.write(m.rgb(yr[x], uv_row[cx], uv_row[cx + 1]));
                } else {
                    slot.write(egui::Color32::BLACK);
                }
            }
        } else {
            for slot in out {
                slot.write(egui::Color32::BLACK);
            }
        }
    }
    // SAFETY: every element in `0..total` was initialized above.
    unsafe { pixels.set_len(total) };
    egui::ColorImage { size: [w, h], source_size: egui::vec2(w as f32, h as f32), pixels }
}

#[cfg(windows)]
mod mf {
    use core::mem::ManuallyDrop;
    use std::ptr::read_unaligned;

    use windows::Win32::Media::MediaFoundation::{
        IMFActivate, IMFMediaType, IMFSample, IMFTransform, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video,
        MFShutdown, MFStartup, MFTEnumEx, MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SORTANDFILTER,
        MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
        MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFVideoArea,
        MFVideoFormat_H264, MFVideoFormat_NV12, MFSTARTUP_LITE, MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT,
        MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_GEOMETRIC_APERTURE,
        MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_VERSION,
    };
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
    use windows::core::GUID;

    use super::{Colors, VideoCodec, nv12_to_image};

    const CLSID_CMS_H264_DECODER_MFT: GUID = GUID::from_u128(0x62ce7e72_4c71_4d20_b15d_452831a87d9d);
    const MFVIDEOFORMAT_AV1: GUID = GUID::from_u128(0x31305641_0000_0010_8000_00aa00389b71);
    const MFVIDEOFORMAT_VP90: GUID = GUID::from_u128(0x30395056_0000_0010_8000_00aa00389b71);

    fn subtype_for(codec: VideoCodec) -> GUID {
        match codec {
            VideoCodec::H264 => MFVideoFormat_H264,
            VideoCodec::Av1 => MFVIDEOFORMAT_AV1,
            VideoCodec::Vp9 => MFVIDEOFORMAT_VP90,
        }
    }

    fn create_mft(codec: VideoCodec) -> anyhow::Result<IMFTransform> {
        if codec == VideoCodec::H264 {
            return Ok(unsafe { CoCreateInstance(&CLSID_CMS_H264_DECODER_MFT, None, CLSCTX_INPROC_SERVER)? });
        }
        let info = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype_for(codec) };
        let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&info),
                None,
                &mut activates,
                &mut count,
            )?;
        }
        if activates.is_null() || count == 0 {
            anyhow::bail!("no MFT decoder found for {codec:?}");
        }
        let slice = unsafe { std::slice::from_raw_parts_mut(activates, count as usize) };
        let mut picked: Option<IMFTransform> = None;
        for act in slice.iter().flatten() {
            if picked.is_none()
                && let Ok(mft) = unsafe { act.ActivateObject::<IMFTransform>() }
            {
                picked = Some(mft);
            }
        }
        for slot in slice.iter_mut() {
            drop(slot.take());
        }
        unsafe { CoTaskMemFree(Some(activates as *const _)) };
        picked.ok_or_else(|| anyhow::anyhow!("failed to activate {codec:?} MFT decoder"))
    }

    pub fn probe_codec(codec: VideoCodec) -> bool {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if MFStartup(MF_VERSION, MFSTARTUP_LITE).is_err() {
                return false;
            }
        }
        let ok = create_mft(codec).is_ok();
        unsafe {
            let _ = MFShutdown();
        }
        ok
    }

    pub struct MfDecoder {
        mft: IMFTransform,
        params: Vec<u8>,
        need_params: bool,
        stream_w: u32,
        stream_h: u32,
        coded_w: u32,
        coded_h: u32,
        display_w: u32,
        display_h: u32,
        stride: usize,
        out_buf_bytes: u32,
        provides_samples: bool,
        out_sample: Option<IMFSample>,
    }

    impl MfDecoder {
        #[allow(dead_code)]
        pub fn new(params: &[u8], width: u32, height: u32) -> anyhow::Result<Self> {
            Self::new_for_codec(VideoCodec::H264, params, width, height)
        }

        pub fn new_for_codec(codec: VideoCodec, params: &[u8], width: u32, height: u32) -> anyhow::Result<Self> {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
            }
            let init = (|| -> anyhow::Result<Self> {
                let mft = create_mft(codec)?;
                unsafe {
                    // Keep default multi-threaded frame decoding enabled (do not set MF_LOW_LATENCY=1,
                    // which forces single-threaded decode and causes stutters on 60fps high-bitrate gaming videos).
                    let in_mt: IMFMediaType = MFCreateMediaType()?;
                    in_mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                    in_mt.SetGUID(&MF_MT_SUBTYPE, &subtype_for(codec))?;
                    in_mt.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(width.max(16)) << 32) | u64::from(height.max(16)))?;
                    mft.SetInputType(0, &in_mt, 0)?;
                }
                let mut dec = Self {
                    mft,
                    params: if codec == VideoCodec::H264 { params.to_vec() } else { Vec::new() },
                    need_params: codec == VideoCodec::H264,
                    stream_w: width.max(16),
                    stream_h: height.max(16),
                    coded_w: width.max(16),
                    coded_h: height.max(16),
                    display_w: width.max(16),
                    display_h: height.max(16),
                    stride: width.max(16) as usize,
                    out_buf_bytes: width.max(16) * height.max(16) * 2,
                    provides_samples: false,
                    out_sample: None,
                };
                dec.select_nv12_output()?;
                unsafe {
                    dec.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
                    dec.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
                }
                Ok(dec)
            })();
            if init.is_err() {
                unsafe {
                    let _ = MFShutdown();
                }
            }
            init
        }

        fn select_nv12_output(&mut self) -> anyhow::Result<()> {
            unsafe {
                let mut idx = 0u32;
                let mut picked = None;
                while let Ok(mt) = self.mft.GetOutputAvailableType(0, idx) {
                    if mt.GetGUID(&MF_MT_SUBTYPE).is_ok_and(|g| g == MFVideoFormat_NV12) {
                        picked = Some(mt);
                        break;
                    }
                    idx += 1;
                }
                let mt = picked.ok_or_else(|| anyhow::anyhow!("MF H264 decoder did not offer NV12"))?;
                self.mft.SetOutputType(0, &mt, 0)?;
                let cur = self.mft.GetOutputCurrentType(0).unwrap_or(mt);
                if let Ok(fs) = cur.GetUINT64(&MF_MT_FRAME_SIZE) {
                    self.coded_w = ((fs >> 32) as u32).max(16);
                    self.coded_h = (fs as u32).max(16);
                }
                let raw_stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|v| v as i32).unwrap_or(self.coded_w as i32);
                self.stride = raw_stride.unsigned_abs().max(self.coded_w) as usize;

                let mut area_bytes = [0u8; std::mem::size_of::<MFVideoArea>()];
                let got_area = cur
                    .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area_bytes, None)
                    .or_else(|_| cur.GetBlob(&MF_MT_GEOMETRIC_APERTURE, &mut area_bytes, None));
                if got_area.is_ok() {
                    let area: MFVideoArea = read_unaligned(area_bytes.as_ptr() as *const MFVideoArea);
                    self.display_w = (area.Area.cx.max(1) as u32).min(self.coded_w);
                    self.display_h = (area.Area.cy.max(1) as u32).min(self.coded_h);
                } else {
                    self.display_w = self.coded_w.min(self.stream_w);
                    self.display_h = self.coded_h.min(self.stream_h);
                }

                let info = self.mft.GetOutputStreamInfo(0)?;
                let prov_mask = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
                self.provides_samples = (info.dwFlags & prov_mask) != 0;
                let min_nv12 = (self.stride * self.coded_h as usize * 3 / 2 + 4096) as u32;
                self.out_buf_bytes = info.cbSize.max(min_nv12);
                self.out_sample = None;
            }
            Ok(())
        }

        pub fn flush(&mut self) {
            unsafe {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            }
            self.need_params = true;
        }

        #[cfg(test)]
        pub fn command_drain(
            &mut self,
            colors: Colors,
            drop_before: Option<f64>,
            out: &mut Vec<(f64, Option<egui::ColorImage>)>,
        ) -> anyhow::Result<()> {
            use windows::Win32::Media::MediaFoundation::MFT_MESSAGE_COMMAND_DRAIN;
            unsafe {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
            }
            self.drain(colors, drop_before, out)
        }

        pub fn decode(
            &mut self,
            annex_b: &[u8],
            pts: f64,
            colors: Colors,
            drop_before: Option<f64>,
            out: &mut Vec<(f64, Option<egui::ColorImage>)>,
        ) -> anyhow::Result<()> {
            let prefix = if self.need_params && !self.params.is_empty() {
                self.params.as_slice()
            } else {
                &[]
            };
            let total = prefix.len() + annex_b.len();
            if total == 0 {
                return Ok(());
            }
            let sample = unsafe {
                let buf = MFCreateMemoryBuffer(total as u32)?;
                let mut ptr = std::ptr::null_mut();
                buf.Lock(&mut ptr, None, None)?;
                if !prefix.is_empty() {
                    std::ptr::copy_nonoverlapping(prefix.as_ptr(), ptr, prefix.len());
                }
                std::ptr::copy_nonoverlapping(annex_b.as_ptr(), ptr.add(prefix.len()), annex_b.len());
                buf.Unlock()?;
                buf.SetCurrentLength(total as u32)?;
                let sample: IMFSample = MFCreateSample()?;
                sample.AddBuffer(&buf)?;
                sample.SetSampleTime((pts * 10_000_000.0).round() as i64)?;
                sample
            };
            self.need_params = false;

            let mut fed = unsafe { self.mft.ProcessInput(0, &sample, 0) };
            if let Err(ref e) = fed
                && e.code() == MF_E_NOTACCEPTING
            {
                self.drain(colors, drop_before, out)?;
                fed = unsafe { self.mft.ProcessInput(0, &sample, 0) };
            }
            fed?;
            self.drain(colors, drop_before, out)
        }

        fn take_reusable_sample(&mut self) -> anyhow::Result<IMFSample> {
            if let Some(s) = self.out_sample.take() {
                if let Ok(buf) = unsafe { s.GetBufferByIndex(0) } {
                    let _ = unsafe { buf.SetCurrentLength(0) };
                }
                return Ok(s);
            }
            unsafe {
                let buf = MFCreateMemoryBuffer(self.out_buf_bytes)?;
                let s = MFCreateSample()?;
                s.AddBuffer(&buf)?;
                Ok(s)
            }
        }

        fn drain(
            &mut self,
            colors: Colors,
            drop_before: Option<f64>,
            out: &mut Vec<(f64, Option<egui::ColorImage>)>,
        ) -> anyhow::Result<()> {
            loop {
                let alloc_sample = if self.provides_samples {
                    None
                } else {
                    Some(self.take_reusable_sample()?)
                };
                let mut out_buf = MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(alloc_sample),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                };
                let mut status = 0u32;
                let hr = unsafe { self.mft.ProcessOutput(0, std::slice::from_mut(&mut out_buf), &mut status) };
                let returned_sample = ManuallyDrop::into_inner(out_buf.pSample);
                let _events = ManuallyDrop::into_inner(out_buf.pEvents);
                match hr {
                    Ok(()) => {
                        if let Some(s) = returned_sample {
                            let out_pts = unsafe { s.GetSampleTime().unwrap_or(0) } as f64 / 10_000_000.0;
                            if drop_before.is_some_and(|cut| out_pts < cut) {
                                // Skip locking and NV12->RGBA conversion for frames already behind the clock.
                                out.push((out_pts, None));
                            } else {
                                let buf = unsafe { s.ConvertToContiguousBuffer()? };
                                unsafe {
                                    let mut ptr = std::ptr::null_mut();
                                    let mut len = 0u32;
                                    buf.Lock(&mut ptr, None, Some(&mut len))?;
                                    let slice = std::slice::from_raw_parts(ptr, len as usize);
                                    let img = nv12_to_image(slice, self.stride, self.coded_h as usize, self.display_w as usize, self.display_h as usize, colors);
                                    let _ = buf.Unlock();
                                    out.push((out_pts, Some(img)));
                                }
                            }
                            if !self.provides_samples {
                                self.out_sample = Some(s);
                            }
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.select_nv12_output()?;
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                        if !self.provides_samples && let Some(s) = returned_sample {
                            self.out_sample = Some(s);
                        }
                        break;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(())
        }
    }

    impl Drop for MfDecoder {
        fn drop(&mut self) {
            unsafe {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                let _ = MFShutdown();
            }
        }
    }
}

pub fn supports_av1() -> bool {
    static AV1_OK: OnceLock<bool> = OnceLock::new();
    *AV1_OK.get_or_init(|| {
        #[cfg(windows)]
        {
            mf::probe_codec(VideoCodec::Av1)
        }
        #[cfg(not(windows))]
        {
            false
        }
    })
}

pub fn supports_vp9() -> bool {
    static VP9_OK: OnceLock<bool> = OnceLock::new();
    *VP9_OK.get_or_init(|| {
        #[cfg(windows)]
        {
            mf::probe_codec(VideoCodec::Vp9)
        }
        #[cfg(not(windows))]
        {
            false
        }
    })
}

enum VideoDecoder {
    #[cfg(windows)]
    Mf(mf::MfDecoder),
    OpenH264 {
        dec: Decoder,
        pending: BinaryHeap<Pts>,
    },
}

impl VideoDecoder {
    fn open(track: &Track, width: u32, height: u32) -> anyhow::Result<Self> {
        #[cfg(windows)]
        {
            match mf::MfDecoder::new_for_codec(track.codec, &track.params, width, height) {
                Ok(d) => {
                    log::info!("video: Windows Media Foundation {:?} decoder active ({width}x{height})", track.codec);
                    return Ok(Self::Mf(d));
                }
                Err(e) => {
                    if track.codec != VideoCodec::H264 {
                        anyhow::bail!("MF {:?} decoder init failed ({e:#})", track.codec);
                    }
                    log::warn!("video: MF decoder init failed ({e:#}); falling back to OpenH264");
                }
            }
        }
        #[cfg(not(windows))]
        let _ = (width, height);
        anyhow::ensure!(track.codec == VideoCodec::H264, "{:?} decoding requires Windows Media Foundation", track.codec);
        Ok(Self::OpenH264 { dec: new_decoder(track)?, pending: BinaryHeap::new() })
    }

    fn reset(&mut self, track: &Track) -> anyhow::Result<()> {
        match self {
            #[cfg(windows)]
            Self::Mf(d) => {
                d.flush();
                Ok(())
            }
            Self::OpenH264 { dec, pending } => {
                *dec = new_decoder(track)?;
                pending.clear();
                Ok(())
            }
        }
    }

    fn decode(
        &mut self,
        annex_b: &[u8],
        sample_pts: f64,
        colors: Colors,
        drop_before: Option<f64>,
        out: &mut Vec<(f64, Option<egui::ColorImage>)>,
    ) {
        out.clear();
        match self {
            #[cfg(windows)]
            Self::Mf(d) => {
                let _ = d.decode(annex_b, sample_pts, colors, drop_before, out);
            }
            Self::OpenH264 { dec, pending } => {
                let Ok(decoded) = dec.decode(annex_b) else { return };
                pending.push(Pts(sample_pts));
                while pending.len() > 8 {
                    pending.pop();
                }
                if let (Some(yuv), Some(Pts(pts))) = (decoded, pending.pop()) {
                    if drop_before.is_some_and(|cut| pts < cut) {
                        out.push((pts, None));
                    } else {
                        out.push((pts, Some(to_image(&yuv, colors))));
                    }
                }
            }
        }
    }
}

// Bound memory by splitting response chunks: up to 32 MiB of compressed video can
// be fetched ahead while the decoder works, so high-bitrate 60fps gaming fragments never stall.
const PREFETCH_PART_BYTES: usize = 64 * 1024;
const PREFETCH_PARTS: usize = 512;

enum FragmentPart {
    Data(Vec<u8>),
    End,
}

type FragmentMessage = (usize, u64, anyhow::Result<FragmentPart>);

fn send_fragment_part(
    tx: &crossbeam_channel::Sender<FragmentMessage>,
    mut item: FragmentMessage,
    stop: &AtomicBool,
    seek_req: &Mutex<(u64, usize)>,
    epoch: u64,
) -> bool {
    loop {
        if stop.load(Ordering::Relaxed) || seek_req.lock().unwrap().0 != epoch {
            return false;
        }
        match tx.send_timeout(item, Duration::from_millis(20)) {
            Ok(()) => return true,
            Err(crossbeam_channel::SendTimeoutError::Timeout(back)) => item = back,
            Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => return false,
        }
    }
}

fn spawn_fragment_prefetcher(
    fragments: Vec<Fragment>,
    url: String,
    http: reqwest::Client,
    user_agent: &'static str,
    stop: Arc<AtomicBool>,
    seek_req: Arc<Mutex<(u64, usize)>>,
) -> crossbeam_channel::Receiver<FragmentMessage> {
    let (tx, rx) = crossbeam_channel::bounded(PREFETCH_PARTS);
    std::thread::Builder::new()
        .name("video-dl".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            let url = RefCell::new(url);
            let mut epoch = 0u64;
            let mut cursor = fragments.len();
            while !stop.load(Ordering::Relaxed) {
                let (want_gen, want_start) = *seek_req.lock().unwrap();
                if want_gen != epoch {
                    epoch = want_gen;
                    cursor = want_start;
                }
                if cursor >= fragments.len() {
                    std::thread::sleep(Duration::from_millis(12));
                    continue;
                }
                let f = fragments[cursor];
                let mut dl = Download { rt: &rt, http: &http, url: &url, user_agent, from: f.offset, to: f.offset + f.size as u64 - 1, resp: None, tries: 0 };
                let mut bytes = Vec::new();
                let res = loop {
                    if stop.load(Ordering::Relaxed) || seek_req.lock().unwrap().0 != epoch {
                        break None;
                    }
                    match dl.more(&mut bytes) {
                        Ok(true) => {
                            let part = std::mem::take(&mut bytes);
                            dl.from += part.len() as u64;
                            let mut accepted = true;
                            for chunk in part.chunks(PREFETCH_PART_BYTES) {
                                if !send_fragment_part(&tx, (cursor, epoch, Ok(FragmentPart::Data(chunk.to_vec()))), &stop, &seek_req, epoch) {
                                    accepted = false;
                                    break;
                                }
                            }
                            if !accepted { break None; }
                        }
                        Ok(false) => break Some(Ok(FragmentPart::End)),
                        Err(e) => break Some(Err(e)),
                    }
                };
                if let Some(res) = res {
                    let is_err = res.is_err();
                    if send_fragment_part(&tx, (cursor, epoch, res), &stop, &seek_req, epoch) {
                        if is_err { cursor = fragments.len(); } else { cursor += 1; }
                    }
                }
            }
        })
        .expect("a thread for video download");
    rx
}

/// Scan top-level MP4 boxes in `buf` to locate `(moov_end, sidx_start, sidx_end)` when
/// a stream source (like yt-dlp) did not supply explicit `initRange`/`indexRange`.
fn scan_header_boxes(buf: &[u8]) -> Option<(usize, usize, usize)> {
    let mut off = 0usize;
    let mut moov_end = None;
    let mut sidx_span = None;
    while off + 8 <= buf.len() {
        let size32 = be32(buf, off)? as usize;
        let kind = &buf[off + 4..off + 8];
        let (size, hdr) = if size32 == 1 {
            let s64 = be64(buf, off + 8)? as usize;
            (s64, 16)
        } else {
            (size32, 8)
        };
        if size < hdr || off.checked_add(size).is_none_or(|end| end > buf.len()) {
            break;
        }
        let end = off + size;
        if kind == b"moov" {
            moov_end = Some(end);
        } else if kind == b"sidx" {
            sidx_span = Some((off, end));
            break;
        }
        off = end;
    }
    let (sidx_start, sidx_end) = sidx_span?;
    Some((moov_end.unwrap_or(sidx_start), sidx_start, sidx_end))
}

fn run(stream: &VideoStream, http: &reqwest::Client, status: &AudioStatus, shared: &Shared) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    // One for all of the video's requests: skip any recently stalled host immediately.
    let url = RefCell::new(crate::stream::prefer_healthy_host(stream.url.clone()));
    // The header and the index after it, in one request (or scan the first 64 KiB when unknown).
    let (start, init_end, index_start, index_end) = if stream.index.1 == 0 {
        let probe = Download { rt: &rt, http, url: &url, user_agent: stream.user_agent, from: 0, to: 65_535, resp: None, tries: 0 }.all()?;
        let (m_end, s_start, s_end) = scan_header_boxes(&probe).ok_or_else(|| anyhow::anyhow!("no sidx in video header"))?;
        (probe, m_end.saturating_sub(1), s_start, s_end - 1)
    } else {
        let start = Download { rt: &rt, http, url: &url, user_agent: stream.user_agent, from: 0, to: stream.index.1, resp: None, tries: 0 }.all()?;
        (start, stream.init_end as usize, stream.index.0 as usize, stream.index.1 as usize)
    };
    let head = start.get(..=init_end).ok_or_else(|| anyhow::anyhow!("short header"))?;
    let index = start.get(index_start..=index_end).ok_or_else(|| anyhow::anyhow!("short index"))?;
    let track = parse_track(find(head, &["moov"]).ok_or_else(|| anyhow::anyhow!("no moov"))?).ok_or_else(|| anyhow::anyhow!("not H.264 in MP4"))?;
    let fragments = find(index, &["sidx"]).and_then(|s| parse_index(s, index_end as u64 + 1)).filter(|f| !f.is_empty()).ok_or_else(|| anyhow::anyhow!("no index"))?;
    log::info!("video ({:?}): {}x{}, {} fragments", stream.source, stream.width, stream.height, fragments.len());

    let mut decoder = VideoDecoder::open(&track, stream.width, stream.height)?;
    let start_frag = fragment_at(&fragments, video_clock(status));
    let mut dl_gen = 1u64;
    let seek_req = Arc::new(Mutex::new((dl_gen, start_frag)));
    let dl_stop = Arc::new(AtomicBool::new(false));
    struct StopGuard(Arc<AtomicBool>);
    impl Drop for StopGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let _dl_guard = StopGuard(dl_stop.clone());
    let rx = spawn_fragment_prefetcher(fragments.clone(), url.into_inner(), http.clone(), stream.user_agent, dl_stop, seek_req.clone());

    let ready_cap = if stream.height >= 2160 { 10 } else if stream.height >= 1440 { 20 } else { READY };
    let mut next = start_frag;
    let mut last_out = fragments[next].start;
    let mut restart = None;
    let mut consecutive_late: u32 = 0;
    let mut waiting_since = Some((std::time::Instant::now(), fragments[next].start));
    let mut decoded_batch: Vec<(f64, Option<egui::ColorImage>)> = Vec::new();
    let mut annex_b_buf: Vec<u8> = Vec::new();
    let showing_from = |last_out: f64| shared.frames.lock().unwrap().front().map_or(last_out, |f| f.pts);
    'play: while !shared.stop.load(Ordering::Relaxed) {
        let clock = video_clock(status);
        if let Some(at) = restart.take().or_else(|| seek_target(&fragments, next, clock, showing_from(last_out), last_out)) {
            next = at;
            last_out = fragments[at].start;
            consecutive_late = 0;
            waiting_since = Some((std::time::Instant::now(), clock));
            decoder.reset(&track)?;
            shared.frames.lock().unwrap().clear();
            dl_gen += 1;
            *seek_req.lock().unwrap() = (dl_gen, at);
            while rx.try_recv().is_ok() {}
        }
        {
            let frames = shared.frames.lock().unwrap();
            if frames.len() >= ready_cap || next >= fragments.len() {
                let _ = shared.space.wait_timeout(frames, Duration::from_millis(8)).unwrap();
                continue;
            }
        }
        let idx = next;
        next += 1;
        let mut bytes = Vec::with_capacity(fragments[idx].size as usize);
        let mut samples: Vec<Sample> = Vec::new();
        let mut decoded = 0usize;
        let mut finished = false;
        loop {
            if shared.stop.load(Ordering::Relaxed) {
                break 'play;
            }
            let clock = video_clock(status);
            if let Some(at) = seek_target(&fragments, idx, clock, showing_from(last_out), last_out) {
                restart = Some(at);
                continue 'play;
            }
            if decoded == samples.len() {
                let parsed = parse_fragment(&bytes, &track);
                if parsed.len() > samples.len() { samples = parsed; }
            }
            let sample = samples.get(decoded);
            let data = sample.and_then(|s| s.at.checked_add(s.size).and_then(|end| bytes.get(s.at..end)));
            let (sample, data) = if let (Some(sample), Some(data)) = (sample, data) {
                decoded += 1;
                (sample, data)
            } else {
                if finished {
                    anyhow::ensure!(!samples.is_empty() && decoded == samples.len(), "video fragment is incomplete or contains no frames");
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(8)) {
                    Ok((i, g, res)) if g == dl_gen && i == idx => match res? {
                        FragmentPart::Data(part) => {
                            bytes.extend_from_slice(&part);
                            // Drain any already-buffered chunks for this fragment without re-looping.
                            while !finished {
                                match rx.try_recv() {
                                    Ok((ii, gg, Ok(FragmentPart::Data(p)))) if gg == dl_gen && ii == idx => bytes.extend_from_slice(&p),
                                    Ok((ii, gg, Ok(FragmentPart::End))) if gg == dl_gen && ii == idx => finished = true,
                                    Ok((ii, gg, Err(e))) if gg == dl_gen && ii == idx => return Err(e),
                                    Ok(_) => {},
                                    Err(_) => break,
                                }
                            }
                        }
                        FragmentPart::End => finished = true,
                    },
                    Ok(_) | Err(crossbeam_channel::RecvTimeoutError::Timeout) => {},
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break 'play,
                }
                continue;
            };
            if waiting_since.is_none() && track.codec == VideoCodec::H264 && sample.pts < clock - LATE && disposable(data, track.nal_len) {
                continue;
            }
            let raw_input: &[u8] = if track.codec == VideoCodec::H264 {
                annex_b_into(data, track.nal_len, &mut annex_b_buf);
                &annex_b_buf
            } else {
                data
            };
            let drop_before = waiting_since.is_none().then_some(clock - LATE);
            decoder.decode(raw_input, sample.pts, track.colors, drop_before, &mut decoded_batch);
            for (pts, image) in decoded_batch.drain(..) {
                last_out = pts;
                let clock = video_clock(status);
                let first_frame = waiting_since.is_some();
                let Some(image) = image.filter(|_| first_frame || pts >= clock - LATE) else {
                    if pts < clock - 0.6 {
                        consecutive_late += 1;
                        if consecutive_late >= 30 {
                            let target = fragment_at(&fragments, clock);
                            if target >= next {
                                restart = Some(target);
                                continue 'play;
                            }
                        }
                    }
                    continue;
                };
                consecutive_late = 0;
                let frame = Frame { pts, image };
                loop {
                    if shared.stop.load(Ordering::Relaxed) {
                        break 'play;
                    }
                    let now = video_clock(status);
                    if let Some(at) = seek_target(&fragments, next - 1, now, showing_from(pts).min(pts), pts.max(last_out)) {
                        restart = Some(at);
                        continue 'play;
                    }
                    let mut frames = shared.frames.lock().unwrap();
                    if frames.len() < ready_cap {
                        frames.push_back(frame);
                        break;
                    }
                    let _ = shared.space.wait_timeout(frames, Duration::from_millis(8)).unwrap();
                }
                shared.first_frame_ready.store(true, Ordering::Release);
                if let Some((since, from)) = waiting_since.take() {
                    log::info!("video: picture {:.0} ms after starting at {from:.1} s", since.elapsed().as_secs_f64() * 1000.0);
                }
            }
        }
    }
    Ok(())
}

/// Where to start decoding over when the clock has jumped: back before what's waiting to
/// show, or ahead on a true seek / severe decode stall, without restarting at normal
/// fragment boundaries when decoded frames are current or ahead.
fn seek_target(fragments: &[Fragment], current: usize, clock: f64, showing_from: f64, decoded_to: f64) -> Option<usize> {
    let at = fragment_at(fragments, clock);
    if clock < showing_from - SEEK_BACK {
        return Some(at);
    }
    if current < fragments.len() && (at > current + 1 || (at > current && clock > decoded_to + 1.5)) {
        return Some(at);
    }
    None
}

/// Whether nothing is decoded from this sample's picture (`nal_ref_idc` 0 on all of its
/// slices): it can be left out when it wouldn't show anyway.
fn disposable(sample: &[u8], nal_len: usize) -> bool {
    let (mut i, mut slices) = (0, 0);
    while i + nal_len <= sample.len() {
        let len = sample[i..i + nal_len].iter().fold(0usize, |n, b| n << 8 | *b as usize);
        i += nal_len;
        let Some(&header) = sample.get(i) else { break };
        // Coded slices: 1, and 5 for the pictures everything after starts from.
        if matches!(header & 0x1f, 1 | 5) {
            if header >> 5 & 3 != 0 {
                return false;
            }
            slices += 1;
        }
        i += len;
    }
    slices > 0
}

/// A range of the video, read as it arrives. One that breaks off goes on from where it got
/// to, three times. A host that can't be reached or answers nothing passes it to the
/// second host the URL names, as the audio does (#372).
struct Download<'a> {
    rt: &'a tokio::runtime::Runtime,
    http: &'a reqwest::Client,
    url: &'a RefCell<String>,
    user_agent: &'static str,
    from: u64,
    to: u64,
    resp: Option<reqwest::Response>,
    tries: u32,
}

impl Download<'_> {
    /// Add what has arrived since to `buf`: false once all of it has.
    fn more(&mut self, buf: &mut Vec<u8>) -> anyhow::Result<bool> {
        loop {
            let at = self.from + buf.len() as u64;
            if at > self.to {
                return Ok(false);
            }
            let cur_url = self.url.borrow().clone();
            let has_backup = crate::stream::second_host(&cur_url).is_some();
            let first_wait = if has_backup { Duration::from_secs(4) } else { Duration::from_secs(15) };
            let chunk_wait = if has_backup && buf.is_empty() { Duration::from_secs(4) } else { Duration::from_secs(15) };
            let got = self.rt.block_on(async {
                if self.resp.is_none() {
                    let url = format!("{cur_url}&range={at}-{}", self.to);
                    let resp = tokio::time::timeout(
                        first_wait,
                        self.http.get(&url).header("User-Agent", self.user_agent).send(),
                    )
                    .await
                    .map_err(|_| anyhow::Error::new(VideoStalled))?
                    .map_err(reqwest::Error::without_url)?
                    .error_for_status()
                    .map_err(reqwest::Error::without_url)?;
                    self.resp = Some(resp);
                }
                let chunk = tokio::time::timeout(chunk_wait, self.resp.as_mut().expect("just set").chunk())
                    .await
                    .map_err(|_| anyhow::Error::new(VideoStalled))?
                    .map_err(reqwest::Error::without_url)?;
                anyhow::Ok(chunk)
            });
            match got {
                Ok(Some(chunk)) => {
                    anyhow::ensure!(chunk.len() as u64 <= self.to - at + 1, "video range returned too many bytes");
                    buf.extend_from_slice(&chunk);
                    return Ok(true);
                }
                // Ended short: ask for the rest.
                Ok(None) => {
                    self.resp = None;
                    self.tries += 1;
                    if self.tries >= 3 {
                        anyhow::bail!("video range ended before all bytes arrived");
                    }
                },
                Err(e) => {
                    self.resp = None;
                    if e.downcast_ref::<reqwest::Error>().and_then(|e| e.status()).is_some_and(|s| matches!(s.as_u16(), 403 | 410)) {
                        return Err(e);
                    }
                    // Not a try lost: the first host was never going to answer.
                    let next = unresponsive(&e).then(|| crate::stream::second_host(&self.url.borrow())).flatten();
                    if let Some(next) = next {
                        crate::stream::mark_host_bad(&self.url.borrow());
                        log::warn!("video host unreachable or not answering, trying the other one YouTube named");
                        *self.url.borrow_mut() = next;
                        continue;
                    }
                    self.tries += 1;
                    if self.tries >= 3 {
                        return Err(e);
                    }
                }
            }
        }
    }

    fn all(mut self) -> anyhow::Result<Vec<u8>> {
        let mut buf = Vec::new();
        while self.more(&mut buf)? {}
        Ok(buf)
    }
}

#[derive(Debug)]
struct VideoStalled;

impl std::fmt::Display for VideoStalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("video host stalled")
    }
}

impl std::error::Error for VideoStalled {}

/// Refused, stalled, or timed out: worth the second host. A status (a 403 for
/// an expired URL) isn't the host's doing.
fn unresponsive(e: &anyhow::Error) -> bool {
    e.is::<VideoStalled>()
        || e.downcast_ref::<reqwest::Error>().is_some_and(|e| e.is_connect() || e.is_timeout())
}

// ---------------------------------------------------------------------------- looping clips

/// Frames of an animated cover kept ready: it needn't keep time with anything, and each is
/// a few MB.
const LOOP_READY: usize = 3;

/// `yuv` at 1/`step` of its size, as [`to_image`] has its colours. Smaller in the
/// conversion itself: it costs as much as decoding at full size, and the cover shows no
/// more than its own size. Each pixel's light is the average of the 2×2 it starts.
fn scaled_image(yuv: &openh264::decoder::DecodedYUV, step: usize, colors: Colors) -> egui::ColorImage {
    let (w, h) = yuv.dimensions();
    let step = step.max(1);
    let m = colors.to_rgb();
    let (ow, oh) = (w / step, h / step);
    let (ys, us, vs) = yuv.strides();
    let (y, u, v) = (yuv.y(), yuv.u(), yuv.v());
    let mut pixels = Vec::with_capacity(ow * oh);
    for oy in 0..oh {
        let sy = oy * step;
        let (row, below) = (&y[sy * ys..], &y[(sy + (step > 1) as usize) * ys..]);
        let (ur, vr) = (&u[sy / 2 * us..], &v[sy / 2 * vs..]);
        for ox in 0..ow {
            let sx = ox * step;
            let l = if step > 1 { ((row[sx] as u16 + row[sx + 1] as u16 + below[sx] as u16 + below[sx + 1] as u16 + 2) >> 2) as u8 } else { row[sx] };
            pixels.push(m.rgb(l, ur[sx / 2], vr[sx / 2]));
        }
    }
    egui::ColorImage { size: [ow, oh], source_size: egui::vec2(ow as f32, oh as f32), pixels }
}

/// An animated cover: a clip looping on its own clock, which only runs while the music
/// plays. Stops when dropped.
pub struct Loop {
    shared: Arc<Shared>,
    /// Seconds of the clip shown, all laps together.
    clock: f64,
    last: Option<f64>,
    started: bool,
}

impl Loop {
    /// `side`: the cover's size in px, which picks the rendition and the frames' size.
    pub fn start(url: String, http: reqwest::Client, side: u32) -> Self {
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        std::thread::Builder::new()
            .name("cover clip".into())
            .spawn(move || {
                if let Err(e) = run_loop(&url, &http, side.max(64), &s) {
                    log::warn!("animated cover: {e:#}");
                    s.failed.store(true, Ordering::Relaxed);
                }
            })
            .expect("a thread for the cover clip");
        Self { shared, clock: 0.0, last: None, started: false }
    }

    /// The frame to show at `now` (s), if a newer one is due. Paused, the clip holds.
    pub fn take_due(&mut self, now: f64, playing: bool) -> Option<Frame> {
        let dt = self.last.map_or(0.0, |l| (now - l).clamp(0.0, 0.1));
        self.last = Some(now);
        let mut frames = self.shared.frames.lock().unwrap();
        // The first frame starts the clock, so a slow start doesn't skip the clip's opening.
        if playing && self.started {
            self.clock += dt;
        }
        let mut due = None;
        while frames.front().is_some_and(|f| f.pts <= self.clock || !self.started) {
            due = frames.pop_front();
            self.started = true;
        }
        // Decoding fell behind: carry on from where it is rather than racing to catch up.
        if let Some(f) = frames.front().filter(|f| self.clock - f.pts > 0.25) {
            self.clock = f.pts;
        }
        due
    }

    pub fn failed(&self) -> bool {
        self.shared.failed.load(Ordering::Relaxed)
    }

}

impl Drop for Loop {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

/// A clip's frame times from its first frame, and how long one lap lasts: up to the last
/// frame's end, a frame's usual step after it.
fn loop_times(pts: &[f64]) -> (Vec<f64>, f64) {
    let mut sorted = pts.to_vec();
    sorted.sort_by(f64::total_cmp);
    let (Some(first), Some(last)) = (sorted.first().copied(), sorted.last().copied()) else { return (Vec::new(), 0.0) };
    // The step most frames are apart, counted by whole milliseconds and averaged.
    let mut counts: std::collections::HashMap<i64, (usize, f64)> = std::collections::HashMap::new();
    for w in sorted.windows(2) {
        let d = w[1] - w[0];
        let ms = (d * 1000.0).round() as i64;
        if ms > 0 {
            let c = counts.entry(ms).or_default();
            *c = (c.0 + 1, c.1 + d);
        }
    }
    let step = counts.into_values().max_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1))).map_or(1.0 / 30.0, |(n, sum)| sum / n as f64);
    (pts.iter().map(|p| p - first).collect(), last - first + step)
}

fn run_loop(url: &str, http: &reqwest::Client, side: u32, shared: &Shared) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let clip = rt.block_on(crate::canvas::load(http, url, side))?;
    let track = parse_track(find(&clip.init, &["moov"]).ok_or_else(|| anyhow::anyhow!("no moov"))?).ok_or_else(|| anyhow::anyhow!("not H.264 in MP4"))?;
    // Every frame of the clip, as the decoder takes it: a cover's clip is short, and this
    // is a few MB at most.
    let samples: Vec<(Vec<u8>, f64)> = clip
        .segments
        .iter()
        .flat_map(|seg| parse_fragment(seg, &track).into_iter().filter_map(move |s| Some((annex_b(seg.get(s.at..s.at + s.size)?, track.nal_len), s.pts))))
        .collect();
    if samples.is_empty() {
        anyhow::bail!("no frames");
    }
    let (times, length) = loop_times(&samples.iter().map(|s| s.1).collect::<Vec<_>>());
    let samples: Vec<(Vec<u8>, f64)> = samples.into_iter().zip(times).map(|((data, _), t)| (data, t)).collect();
    log::info!("animated cover: {} frames, {length:.1} s", samples.len());
    // Waits for room for a frame; false once stopped.
    let room = || loop {
        if shared.stop.load(Ordering::Relaxed) {
            return false;
        }
        if shared.frames.lock().unwrap().len() < LOOP_READY {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    for lap in 0u64.. {
        // A fresh decoder each lap: the clip starts on a key frame, with nothing held over.
        let mut decoder = new_decoder(&track)?;
        let mut pending: BinaryHeap<Pts> = BinaryHeap::new();
        let at = |pts: f64| lap as f64 * length + pts;
        for (data, pts) in &samples {
            pending.push(Pts(*pts));
            let Ok(Some(yuv)) = decoder.decode(data) else { continue };
            let Some(Pts(pts)) = pending.pop() else { continue };
            let image = scaled_image(&yuv, (yuv.dimensions().0 / side as usize).max(1), track.colors);
            if !room() {
                return Ok(());
            }
            shared.frames.lock().unwrap().push_back(Frame { pts: at(pts), image });
        }
        // The last few, which the decoder holds back for reordering.
        let rest: Vec<egui::ColorImage> = decoder.flush_remaining().unwrap_or_default().iter().map(|yuv| scaled_image(yuv, (yuv.dimensions().0 / side as usize).max(1), track.colors)).collect();
        for image in rest {
            let Some(Pts(pts)) = pending.pop() else { break };
            if !room() {
                return Ok(());
            }
            shared.frames.lock().unwrap().push_back(Frame { pts: at(pts), image });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v
    }

    fn u32s(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    /// A video host that refuses the connection: the range comes from the URL's second
    /// host (#372), and so do the requests after it. Retried on the first, it never would.
    #[test]
    fn an_unreachable_host_falls_back_to_the_second_one() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let Ok(mut socket) = socket else { return };
                let _ = socket.read(&mut [0; 4096]);
                let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc");
            }
        });
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        // The first host's address listens on nothing; the second's is the server.
        let http = reqwest::Client::builder()
            .no_proxy()
            .resolve("rr4---sn-first.googlevideo.com", "[::1]:0".parse().unwrap())
            .resolve("rr2---sn-second.googlevideo.com", "127.0.0.1:0".parse().unwrap())
            .build()
            .unwrap();
        let url = RefCell::new(format!("http://rr4---sn-first.googlevideo.com:{port}/videoplayback?mn=sn-first,sn-second&fvip=2"));
        let download = || Download { rt: &rt, http: &http, url: &url, user_agent: crate::innertube::UA, from: 0, to: 2, resp: None, tries: 0 };
        assert_eq!(download().all().unwrap(), b"abc");
        assert!(url.borrow().contains("//rr2---sn-second.googlevideo.com:"));
        assert_eq!(download().all().unwrap(), b"abc");
    }

    #[test]
    fn prefetch_delivers_data_before_the_fragment_finishes() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.read(&mut [0; 4096]).unwrap();
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabc").unwrap();
            socket.flush().unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            socket.write_all(b"def").unwrap();
        });
        let stop = Arc::new(AtomicBool::new(false));
        let seek = Arc::new(Mutex::new((1, 0)));
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let rx = spawn_fragment_prefetcher(vec![Fragment { offset: 0, size: 6, start: 0.0 }], format!("http://{addr}/video?x=1"), http, crate::innertube::UA, stop.clone(), seek);
        let first = rx.recv_timeout(Duration::from_secs(3)).expect("first bytes should arrive before the server sends the rest");
        match first { (0, 1, Ok(FragmentPart::Data(bytes))) => assert_eq!(bytes, b"abc"), _ => panic!("expected first data"), }
        release.send(()).unwrap();
        let second = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        match second { (0, 1, Ok(FragmentPart::Data(bytes))) => assert_eq!(bytes, b"def"), _ => panic!("expected remaining data"), }
        assert!(matches!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), (0, 1, Ok(FragmentPart::End))));
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
    }

    #[test]
    fn prefetch_continues_downloading_when_frames_are_not_yet_consumed() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (observed, arrivals) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            for _ in 0..8 {
                let (mut socket, _) = listener.accept().unwrap();
                let received = socket.read(&mut [0; 4096]).unwrap();
                assert!(received > 0, "request was empty");
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc").unwrap();
                observed.send(()).unwrap();
            }
        });
        let stop = Arc::new(AtomicBool::new(false));
        let seek = Arc::new(Mutex::new((1, 0)));
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let fragments = (0..8).map(|i| Fragment { offset: i * 3, size: 3, start: i as f64 }).collect();
        let _rx = spawn_fragment_prefetcher(fragments, format!("http://{addr}/video?x=1"), http, crate::innertube::UA, stop.clone(), seek);
        for _ in 0..8 {
            arrivals.recv_timeout(Duration::from_secs(5)).expect("prefetch stopped before it could buffer several fragments");
        }
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
    }

    #[test]
    fn an_empty_video_range_stops_retrying() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().unwrap();
                let _ = socket.read(&mut [0; 4096]);
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            }
        });
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = RefCell::new(format!("http://{addr}/video?x=1"));
        let download = Download { rt: &rt, http: &http, url: &url, user_agent: crate::innertube::UA, from: 0, to: 2, resp: None, tries: 0 };
        assert!(download.all().unwrap_err().to_string().contains("ended before all bytes arrived"));
        server.join().unwrap();
    }

    #[test]
    fn video_clock_waits_at_the_requested_start_until_audio_is_released() {
        let status = AudioStatus::default();
        status.wanted_gen.store(4, Ordering::Release);
        status.position_ms.store(90_000, Ordering::Relaxed);
        status.video_start_ms.store(12_000, Ordering::Relaxed);
        status.video_wait_gen.store(4, Ordering::Release);
        assert_eq!(video_clock(&status), 12.0);
        status.video_wait_gen.store(0, Ordering::Release);
        assert_eq!(video_clock(&status), 90.0);
    }

    fn track() -> Track {
        Track { codec: VideoCodec::H264, params: vec![], nal_len: 4, timescale: 1000, default_duration: 40, start: 80, colors: Colors::default() }
    }

    #[test]
    fn the_glow_follows_the_colours_where_they_are() {
        let (w, h) = (64, 36);
        let pixels = (0..w * h).map(|i| if i % w < w / 2 { egui::Color32::from_rgb(200, 0, 0) } else { egui::Color32::from_rgb(0, 0, 200) }).collect();
        let glow = glow_colors(&egui::ColorImage { size: [w, h], source_size: egui::vec2(w as f32, h as f32), pixels });
        assert_eq!(glow.len(), GLOW_SIZE[0] * GLOW_SIZE[1]);
        assert_eq!(glow[0], [200.0, 0.0, 0.0]);
        assert_eq!(glow[GLOW_SIZE[0] - 1], [0.0, 0.0, 200.0]);
    }

    /// `YTM_CLIP=<HLS URL> cargo test --release -- --ignored clip_timing_live --nocapture`:
    /// a clip's frame times, fragment by fragment.
    #[tokio::test]
    #[ignore]
    async fn clip_timing_live() {
        let url = std::env::var("YTM_CLIP").expect("YTM_CLIP");
        let clip = crate::canvas::load(&reqwest::Client::new(), &url, 400).await.unwrap();
        if let Ok(out) = std::env::var("YTM_CLIP_OUT") {
            std::fs::write(out, clip.segments.concat()).unwrap();
        }
        let track = parse_track(find(&clip.init, &["moov"]).unwrap()).unwrap();
        println!("timescale {} default_duration {} start {}", track.timescale, track.default_duration, track.start);
        let mvhd = find(&clip.init, &["moov", "mvhd"]).unwrap();
        println!("mvhd v{} timescale {} duration {}", mvhd[0], be32(mvhd, 12).unwrap(), be32(mvhd, 16).unwrap());
        if let Some(e) = find(&clip.init, &["moov", "trak", "edts", "elst"]) {
            println!("elst {:?}", &e[..e.len().min(40)]);
        }
        let mut all = Vec::new();
        for seg in &clip.segments {
            let mut start = 0;
            while let Some(size) = be32(seg, start).map(|s| s as usize) {
                if size < 8 || start + size > seg.len() {
                    break;
                }
                let kind = std::str::from_utf8(&seg[start + 4..start + 8]).unwrap_or("?").to_owned();
                if kind == "moof" {
                    let mut s = Vec::new();
                    parse_moof(&seg[start + 8..start + size], start, &track, &mut s);
                    let traf = find(&seg[start + 8..start + size], &["traf"]).unwrap();
                    let tfhd = find(traf, &["tfhd"]).unwrap();
                    let trun = find(traf, &["trun"]).unwrap();
                    let tfdt = find(traf, &["tfdt"]).unwrap();
                    let mut pts: Vec<f64> = s.iter().map(|x| x.pts).collect();
                    pts.sort_by(f64::total_cmp);
                    println!("moof: tfhd flags {:#x} trun flags {:#x} tfdt v{} {:?}  {} samples, pts {:.3}..{:.3}", be32(tfhd, 0).unwrap() & 0xffffff, be32(trun, 0).unwrap() & 0xffffff, tfdt[0], &tfdt[4..], s.len(), pts.first().unwrap_or(&0.0), pts.last().unwrap_or(&0.0));
                    all.extend(s);
                } else {
                    println!("box {kind} {size}");
                }
                start += size;
            }
        }
        let mut pts: Vec<f64> = all.iter().map(|s| s.pts).collect();
        pts.sort_by(f64::total_cmp);
        let gaps: Vec<f64> = pts.windows(2).map(|w| w[1] - w[0]).collect();
        let big: Vec<(usize, f64)> = gaps.iter().copied().enumerate().filter(|(_, g)| *g > 0.06).collect();
        let (times, length) = loop_times(&pts);
        println!("played: {:.3}..{:.3}, loops every {length:.3} s", times.iter().cloned().fold(f64::MAX, f64::min), times.iter().cloned().fold(0.0, f64::max));
        println!("{} frames, pts {:.3}..{:.3}; step min {:.4} max {:.4}; big steps {:?}", pts.len(), pts[0], pts[pts.len() - 1], gaps.iter().cloned().fold(f64::MAX, f64::min), gaps.iter().cloned().fold(0.0, f64::max), big);
    }

    /// `YTM_CLIP_FILE=<saved clip> YTM_CLIP_SIG=<out> cargo test --release -- --ignored clip_order_live --nocapture`:
    /// each frame the clip player would show, in order, as 16×16 averages of its light
    /// (one byte each), to match against ffmpeg's decode of the same file.
    #[test]
    #[ignore]
    fn clip_order_live() {
        let file = std::fs::read(std::env::var("YTM_CLIP_FILE").unwrap()).unwrap();
        let track = parse_track(find(&file, &["moov"]).unwrap()).unwrap();
        let samples: Vec<(Vec<u8>, f64)> = parse_fragment(&file, &track).into_iter().map(|s| (annex_b(&file[s.at..s.at + s.size], track.nal_len), s.pts)).collect();
        let (times, _) = loop_times(&samples.iter().map(|s| s.1).collect::<Vec<_>>());
        let mut decoder = new_decoder(&track).unwrap();
        let mut pending: BinaryHeap<Pts> = BinaryHeap::new();
        let mut out = Vec::new();
        let mut shown = Vec::new();
        let sig = |yuv: &openh264::decoder::DecodedYUV, out: &mut Vec<u8>| {
            let (w, h) = yuv.dimensions();
            let ys = yuv.strides().0;
            for by in 0..16 {
                for bx in 0..16 {
                    let (x0, x1, y0, y1) = (bx * w / 16, (bx + 1) * w / 16, by * h / 16, (by + 1) * h / 16);
                    let mut sum = 0u64;
                    for y in y0..y1 {
                        for x in x0..x1 {
                            sum += yuv.y()[y * ys + x] as u64;
                        }
                    }
                    out.push((sum / ((x1 - x0) * (y1 - y0)) as u64) as u8);
                }
            }
        };
        for ((data, _), t) in samples.iter().zip(&times) {
            pending.push(Pts(*t));
            let Ok(Some(yuv)) = decoder.decode(data) else { continue };
            let Some(Pts(t)) = pending.pop() else { continue };
            sig(&yuv, &mut out);
            shown.push(t);
        }
        for yuv in decoder.flush_remaining().unwrap_or_default() {
            let Some(Pts(t)) = pending.pop() else { break };
            sig(&yuv, &mut out);
            shown.push(t);
        }
        std::fs::write(std::env::var("YTM_CLIP_SIG").unwrap(), &out).unwrap();
        let backwards = shown.windows(2).filter(|w| w[1] < w[0]).count();
        println!("{} samples in, {} frames out; times going backwards {backwards}; first {:?}", samples.len(), shown.len(), &shown[..shown.len().min(6)]);
    }

    #[test]
    fn a_clip_keeps_its_own_times_and_loops_after_its_last_frame() {
        // Decode order, B-frames shown out of it, starting late as Apple's do.
        let frame = 1.0 / 30.0;
        let pts = [10.0, 13.0, 11.0, 12.0].map(|n| n * frame);
        let (times, length) = loop_times(&pts);
        for (t, w) in times.iter().zip([0.0, 3.0, 1.0, 2.0].map(|n| n * frame)) {
            assert!((t - w).abs() < 1e-9, "{times:?}");
        }
        assert!((length - 4.0 * frame).abs() < 1e-9);
        assert_eq!(loop_times(&[]).0, Vec::<f64>::new());
    }

    #[test]
    fn every_run_of_a_fragment_is_read() {
        // Two runs in one track fragment, as in Apple's clips: the second has no data
        // offset of its own and carries on in time and in the file from the first.
        let tfhd = boxed(b"tfhd", &u32s(&[0x8 | 0x10, 1, 1, 10]));
        let tfdt = boxed(b"tfdt", &u32s(&[0, 0]));
        let first = boxed(b"trun", &u32s(&[0x1, 2, 200]));
        let second = boxed(b"trun", &u32s(&[0, 3]));
        let traf = boxed(b"traf", &[tfhd, tfdt, first, second].concat());
        let moof = boxed(b"moof", &traf);
        let track = Track { codec: VideoCodec::H264, params: vec![], nal_len: 4, timescale: 30, default_duration: 0, start: 0, colors: Colors::default() };
        let samples = parse_fragment(&moof, &track);
        assert_eq!(samples.len(), 5);
        assert_eq!(samples.iter().map(|s| s.at).collect::<Vec<_>>(), [200, 210, 220, 230, 240]);
        assert!((samples[4].pts - 4.0 / 30.0).abs() < 1e-9);
    }

    #[test]
    fn a_clip_frame_shrinks_with_the_colours_of_the_full_one() {
        // A 4×4 frame through the real decoder would need a whole H.264 stream; the
        // conversion is checked on its own against the full-size one instead.
        let (w, h) = (64usize, 32usize);
        let mut enc = openh264::encoder::Encoder::with_api_config(OpenH264API::from_source(), openh264::encoder::EncoderConfig::new()).unwrap();
        let rgb: Vec<u8> = (0..w * h).flat_map(|i| if i % w < w / 2 { [220u8, 40, 30] } else { [30, 60, 200] }).collect();
        let yuv = openh264::formats::YUVBuffer::from_rgb_source(openh264::formats::RgbSliceU8::new(&rgb, (w, h)));
        let stream = enc.encode(&yuv).unwrap().to_vec();
        let mut dec = Decoder::new().unwrap();
        let frame = dec.decode(&stream).unwrap().expect("a frame");
        let full = to_image(&frame, Colors::default());
        let half = scaled_image(&frame, 2, Colors::default());
        assert_eq!(half.size, [w / 2, h / 2]);
        assert_eq!(scaled_image(&frame, 1, Colors::default()).size, [w, h]);
        let near = |a: egui::Color32, b: egui::Color32| a.to_array().iter().zip(b.to_array()).all(|(x, y)| (*x as i32 - y as i32).abs() <= 4);
        for (x, y) in [(4, 4), (28, 10), (40, 12), (60, 28)] {
            assert!(near(half.pixels[(y / 2) * (w / 2) + x / 2], full.pixels[y * w + x]), "at {x},{y}");
        }
    }

    // SPS NAL units from YouTube's H.264 (a 360p Main and a 1080p High stream), which say
    // TV range and BT.709.
    const SPS_360: [u8; 29] = [0x67, 0x4d, 0x40, 0x1e, 0xe8, 0x80, 0x50, 0x17, 0xfc, 0xb8, 0x0b, 0x50, 0x10, 0x10, 0x14, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x3c, 0x58, 0xb4, 0x48];
    const SPS_1080: [u8; 30] = [0x67, 0x64, 0x00, 0x28, 0xac, 0xd1, 0x00, 0x78, 0x02, 0x27, 0xe5, 0xc0, 0x5a, 0x80, 0x80, 0x80, 0xa0, 0x00, 0x00, 0x03, 0x00, 0x20, 0x00, 0x00, 0x06, 0x41, 0xe3, 0x06, 0x22, 0x40];

    #[test]
    fn a_streams_header_says_what_range_and_matrix_its_colours_are_in() {
        let tv_709 = Colors { full_range: false, bt601: false };
        assert_eq!(sps_colors(&SPS_360), Some(tv_709));
        assert_eq!(sps_colors(&SPS_1080), Some(tv_709));
        // The same header with its full-range bit set.
        let mut full = SPS_360;
        full[11] |= 0x20;
        assert_eq!(sps_colors(&full), Some(Colors { full_range: true, bt601: false }));
        // Cut off before it gets there; not an SPS at all.
        assert_eq!(sps_colors(&SPS_360[..8]), None);
        assert_eq!(sps_colors(&[0x68, 0xee, 0x3c, 0x80]), None);
    }

    #[test]
    fn tv_range_black_and_white_are_black_and_white() {
        let tv = Colors::default().to_rgb();
        assert_eq!(tv.rgb(16, 128, 128), egui::Color32::BLACK);
        assert_eq!(tv.rgb(235, 128, 128), egui::Color32::WHITE);
        assert_eq!(tv.rgb(126, 128, 128), egui::Color32::from_gray(128));
        // BT.709's pure red: Y 63, U 102, V 240.
        let [r, g, b, _] = tv.rgb(63, 102, 240).to_array();
        assert!(r >= 253 && g <= 2 && b <= 2, "{r} {g} {b}");
        // Full range is as it was.
        let full = Colors { full_range: true, bt601: true }.to_rgb();
        assert_eq!(full.rgb(0, 128, 128), egui::Color32::BLACK);
        assert_eq!(full.rgb(255, 128, 128), egui::Color32::WHITE);
    }

    #[test]
    fn nal_units_get_start_codes() {
        let sample = [0, 0, 0, 2, 9, 9, 0, 0, 0, 1, 7];
        assert_eq!(annex_b(&sample, 4), [0, 0, 0, 1, 9, 9, 0, 0, 0, 1, 7]);
        // Cut off: what's whole stays.
        assert_eq!(annex_b(&sample[..9], 4), [0, 0, 0, 1, 9, 9]);
    }

    #[test]
    fn any_jump_outside_whats_decoded_starts_over_where_the_clock_is() {
        let fragments: Vec<Fragment> = (0..5).map(|i| Fragment { offset: i * 100, size: 100, start: i as f64 * 6.0 }).collect();
        // Playing along in fragment 1, frames ready from 7 s, decoded up to 7.2 s.
        assert_eq!(seek_target(&fragments, 1, 7.0, 7.0, 7.2), None);
        // Crossing fragment 1 -> 2 naturally while decoded frames cover the clock must NOT restart.
        assert_eq!(seek_target(&fragments, 1, 12.1, 7.0, 12.4), None);
        // Falling severely behind (> 1.5s) past a fragment boundary or seeking across a fragment jumps ahead.
        assert_eq!(seek_target(&fragments, 1, 12.5, 7.0, 10.5), Some(2));
        assert_eq!(seek_target(&fragments, 1, 18.5, 7.0, 18.5), Some(3));
        // A few seconds back, inside what was decoded: over from that fragment.
        assert_eq!(seek_target(&fragments, 1, 4.0, 7.0, 7.2), Some(0));
        // Just behind what's ready is no seek.
        assert_eq!(seek_target(&fragments, 1, 6.8, 7.0, 7.2), None);
        // Past the last fragment, there's nothing further to go to.
        assert_eq!(seek_target(&fragments, 5, 29.0, 28.0, 29.0), None);
    }

    #[test]
    fn only_pictures_nothing_is_made_from_can_be_left_out() {
        // Length-prefixed NAL units: a header byte each (ref_idc in bits 5-6, type below).
        let sample = |headers: &[u8]| headers.iter().flat_map(|&h| [0, 0, 0, 2, h, 0xAA]).collect::<Vec<u8>>();
        assert!(disposable(&sample(&[0x01]), 4)); // a B slice nothing refers to
        assert!(!disposable(&sample(&[0x21]), 4)); // a slice that's referred to
        assert!(!disposable(&sample(&[0x65]), 4)); // the picture a fragment starts from
        assert!(!disposable(&sample(&[0x06, 0x09]), 4)); // no picture at all
        assert!(!disposable(&sample(&[0x01, 0x41]), 4)); // one slice referred to
    }

    #[test]
    fn the_index_lists_fragments_from_after_itself() {
        // Version 0: id, timescale 1000, first pts 0, first offset 10, reserved, 2 references.
        let mut sidx = u32s(&[0, 1, 1000, 0, 10]);
        sidx.extend_from_slice(&[0, 0, 0, 2]);
        sidx.extend(u32s(&[500, 5000, 0, 700, 4000, 0]));
        let f = parse_index(&sidx, 100).unwrap();
        assert_eq!(f, [Fragment { offset: 110, size: 500, start: 0.0 }, Fragment { offset: 610, size: 700, start: 5.0 }]);
        assert_eq!(fragment_at(&f, 0.0), 0);
        assert_eq!(fragment_at(&f, 4.9), 0);
        assert_eq!(fragment_at(&f, 5.0), 1);
        assert_eq!(fragment_at(&f, 99.0), 1);
    }

    #[test]
    fn samples_show_in_display_order_with_the_first_at_zero() {
        // tfhd: no defaults. tfdt v0: base 0. trun: data offset, size and composition offset per sample.
        let tfhd = boxed(b"tfhd", &u32s(&[0, 1]));
        let tfdt = boxed(b"tfdt", &u32s(&[0, 0]));
        let flags = 0x1 | 0x200 | 0x800;
        let trun = boxed(b"trun", &u32s(&[flags, 2, 500, 10, 80, 20, 120]));
        let traf = boxed(b"traf", &[tfhd, tfdt, trun].concat());
        let moof = boxed(b"moof", &traf);
        let samples = parse_fragment(&moof, &track());
        // First: decode time 0 + 80 - start 80. Second: decode time 40 + 120 - 80.
        assert_eq!(samples, [Sample { at: 500, size: 10, pts: 0.0 }, Sample { at: 510, size: 20, pts: 0.08 }]);
    }

    #[test]
    fn a_fragment_cut_short_has_no_made_up_samples() {
        let moof = boxed(b"moof", &[0; 40]);
        assert!(parse_fragment(&moof[..20], &track()).is_empty());
        assert!(parse_fragment(&moof, &track()).is_empty());
    }

    #[test]
    fn frames_leave_the_decoder_soonest_first() {
        let mut heap = BinaryHeap::new();
        for p in [0.2, 0.0, 0.1] {
            heap.push(Pts(p));
        }
        assert_eq!([heap.pop().unwrap().0, heap.pop().unwrap().0, heap.pop().unwrap().0], [0.0, 0.1, 0.2]);
    }

    /// A 160×90 frame, grey inside `inner` (in pixels) and black around it.
    fn framed(inner: egui::Rect) -> egui::ColorImage {
        let (w, h) = (160, 90);
        let pixels = (0..w * h).map(|i| if inner.contains(egui::pos2((i % w) as f32 + 0.5, (i / w) as f32 + 0.5)) { egui::Color32::from_gray(120) } else { egui::Color32::BLACK }).collect();
        egui::ColorImage { size: [w, h], source_size: egui::vec2(w as f32, h as f32), pixels }
    }

    #[test]
    fn a_4_3_video_sent_as_16_9_has_its_side_bars_found() {
        // 120 of 160 wide: 20 px bars each side, plus 2 for their edge.
        let uv = content_uv(&framed(egui::Rect::from_min_max(egui::pos2(20.0, 0.0), egui::pos2(140.0, 90.0)))).unwrap();
        assert!((uv.left() - 22.0 / 160.0).abs() < 1e-4 && (uv.right() - 138.0 / 160.0).abs() < 1e-4, "{uv:?}");
        assert_eq!((uv.top(), uv.bottom()), (0.0, 1.0));
    }

    #[test]
    fn darkness_at_one_edge_or_all_over_isnt_bars() {
        // Dark down the left only: a dark scene, so nothing is cut.
        let uv = content_uv(&framed(egui::Rect::from_min_max(egui::pos2(30.0, 0.0), egui::pos2(160.0, 90.0)))).unwrap();
        assert_eq!(uv, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)));
        // All black: can't tell.
        assert_eq!(content_uv(&framed(egui::Rect::NOTHING)), None);
    }

    #[test]
    fn nv12_to_image_matches_bt709_tv_range_colors() {
        // 4x4 NV12: top 2 rows Y=16 (black), bottom 2 rows Y=235 (white), neutral UV=128.
        let mut buf = vec![16u8; 4 * 2];
        buf.extend(vec![235u8; 4 * 2]);
        buf.extend(vec![128u8; 4 * 2]);
        let img = nv12_to_image(&buf, 4, 4, 4, 4, Colors::default());
        assert_eq!(img.size, [4, 4]);
        assert_eq!(img.pixels[0], egui::Color32::BLACK);
        assert_eq!(img.pixels[3 * 4 + 3], egui::Color32::WHITE);
    }

    #[cfg(windows)]
    #[test]
    fn mf_decoder_decodes_encoded_h264_frame() {
        let (w, h) = (64usize, 32usize);
        let mut enc = openh264::encoder::Encoder::with_api_config(OpenH264API::from_source(), openh264::encoder::EncoderConfig::new()).unwrap();
        let rgb: Vec<u8> = (0..w * h).flat_map(|i| if i % w < w / 2 { [220u8, 40, 30] } else { [30, 60, 200] }).collect();
        let yuv = openh264::formats::YUVBuffer::from_rgb_source(openh264::formats::RgbSliceU8::new(&rgb, (w, h)));
        let stream = enc.encode(&yuv).unwrap().to_vec();

        let mut mf = super::mf::MfDecoder::new(&[], w as u32, h as u32).unwrap();
        let mut out = Vec::new();
        mf.decode(&stream, 1.25, Colors::default(), None, &mut out).unwrap();
        if out.is_empty() {
            // Without MF_LOW_LATENCY, Windows MFT pipelines frames until more arrive or drain is signaled.
            mf.command_drain(Colors::default(), None, &mut out).unwrap();
        }
        assert!(!out.is_empty(), "MF H.264 decoder returned no frames");
        let (pts, img) = &out[0];
        let img = img.as_ref().expect("frame should be converted when not dropped");
        assert!((*pts - 1.25).abs() < 0.01, "pts={pts}");
        assert_eq!(img.size, [w, h]);
        assert!(img.pixels[4 * w + 4].r() > 170, "left pixel={:?}", img.pixels[4 * w + 4]);
        assert!(img.pixels[4 * w + w - 4].b() > 150, "right pixel={:?}", img.pixels[4 * w + w - 4]);

        // Late frames must skip NV12->RGBA conversion and return None for the image.
        out.clear();
        let stream3 = enc.encode(&yuv).unwrap().to_vec();
        mf.decode(&stream3, 1.33, Colors::default(), Some(2.0), &mut out).unwrap();
        assert!(out.iter().all(|(_, img)| img.is_none()), "late frames should skip conversion");
    }

    #[cfg(windows)]
    #[test]
    fn windows_mf_probes_av1_and_vp9_decoders() {
        // Must execute cleanly without panicking; if MS Store extensions are installed, verify activation.
        let av1 = supports_av1();
        let vp9 = supports_vp9();
        if av1 {
            let dec = super::mf::MfDecoder::new_for_codec(VideoCodec::Av1, &[], 1280, 720);
            assert!(dec.is_ok(), "AV1 probe true but init failed: {:?}", dec.err());
        }
        if vp9 {
            let dec = super::mf::MfDecoder::new_for_codec(VideoCodec::Vp9, &[], 1280, 720);
            assert!(dec.is_ok(), "VP9 probe true but init failed: {:?}", dec.err());
        }
    }

    #[test]
    fn scan_header_boxes_finds_moov_and_sidx_offsets() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&12u32.to_be_bytes());
        buf.extend_from_slice(b"ftyp");
        buf.extend_from_slice(b"dash");
        buf.extend_from_slice(&16u32.to_be_bytes());
        buf.extend_from_slice(b"moov");
        buf.extend_from_slice(&[0u8; 8]);
        buf.extend_from_slice(&20u32.to_be_bytes());
        buf.extend_from_slice(b"sidx");
        buf.extend_from_slice(&[0u8; 12]);
        assert_eq!(super::scan_header_boxes(&buf), Some((28, 28, 48)));
    }
}
