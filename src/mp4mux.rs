//! Pure-Rust ISO-BMFF (MP4) remuxer combining separate YouTube adaptive H.264 video
//! (`ftyp`+`moov`+`moof`/`mdat`) and AAC audio (`moof`/`mdat` or classic `stbl`) streams
//! into a single faststart standard `.mp4` playable in any desktop or mobile player.

use std::borrow::Cow;

use anyhow::{Context, anyhow, bail};

#[derive(Clone, Copy)]
struct Sample {
    offset: usize,
    size: u32,
    duration: u32,
    cts: i32,
    is_sync: bool,
}

#[derive(Default)]
struct ParsedTrack {
    track_id: u32,
    handler: [u8; 4],
    timescale: u32,
    width_16_16: u32,
    height_16_16: u32,
    volume_8_8: u16,
    stsd_body: Vec<u8>,
    trex_dur: u32,
    trex_size: u32,
    trex_flags: u32,
    samples: Vec<Sample>,
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn be64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

fn i32be(b: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

struct BoxSlice<'a> {
    kind: [u8; 4],
    start: usize,
    payload: &'a [u8],
}

fn iter_boxes<'a>(data: &'a [u8], base_offset: usize) -> Vec<BoxSlice<'a>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size32 = be32(data, pos).unwrap_or(0);
        let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().unwrap();
        let (hdr_len, total_len) = if size32 == 1 {
            let Some(s64) = be64(data, pos + 8) else { break };
            if s64 < 16 {
                break;
            }
            (16usize, usize::try_from(s64).unwrap_or(data.len() - pos))
        } else if size32 == 0 {
            (8usize, data.len() - pos)
        } else if size32 < 8 {
            break;
        } else {
            (8usize, size32 as usize)
        };
        let Some(end) = pos.checked_add(total_len) else { break };
        if end > data.len() || pos + hdr_len > end {
            break;
        }
        out.push(BoxSlice {
            kind,
            start: base_offset + pos,
            payload: &data[pos + hdr_len..end],
        });
        pos = end;
    }
    out
}

fn find_box<'a>(data: &'a [u8], kind: &[u8; 4]) -> Option<BoxSlice<'a>> {
    iter_boxes(data, 0).into_iter().find(|b| &b.kind == kind)
}

fn parse_mdhd_timescale(mdhd: &[u8]) -> Option<u32> {
    let ver = *mdhd.first()?;
    if ver == 0 {
        be32(mdhd, 12)
    } else if ver == 1 {
        be32(mdhd, 20)
    } else {
        None
    }
}

fn parse_tkhd_dims(tkhd: &[u8]) -> (u32, u32, u32, u16) {
    let ver = tkhd.first().copied().unwrap_or(0);
    if ver == 1 && tkhd.len() >= 96 {
        let tid = be32(tkhd, 20).unwrap_or(1);
        let vol = be16(tkhd, 44).unwrap_or(0);
        let w = be32(tkhd, tkhd.len() - 8).unwrap_or(0);
        let h = be32(tkhd, tkhd.len() - 4).unwrap_or(0);
        (tid, w, h, vol)
    } else if tkhd.len() >= 84 {
        let tid = be32(tkhd, 12).unwrap_or(1);
        let vol = be16(tkhd, 36).unwrap_or(0);
        let w = be32(tkhd, tkhd.len() - 8).unwrap_or(0);
        let h = be32(tkhd, tkhd.len() - 4).unwrap_or(0);
        (tid, w, h, vol)
    } else {
        (1, 0, 0, 0)
    }
}

fn parse_classic_stbl(stbl: &[u8], file_len: usize) -> anyhow::Result<Vec<Sample>> {
    let stsz = find_box(stbl, b"stsz").context("stbl missing stsz")?.payload;
    if stsz.len() < 12 {
        bail!("invalid stsz");
    }
    let sample_size = be32(stsz, 4).unwrap_or(0);
    let sample_count = be32(stsz, 8).unwrap_or(0) as usize;
    let mut sizes = Vec::with_capacity(sample_count);
    if sample_size > 0 {
        sizes.resize(sample_count, sample_size);
    } else {
        for i in 0..sample_count {
            sizes.push(be32(stsz, 12 + i * 4).context("truncated stsz")?);
        }
    }

    let stts = find_box(stbl, b"stts").context("stbl missing stts")?.payload;
    let stts_n = be32(stts, 4).unwrap_or(0) as usize;
    let mut durations = Vec::with_capacity(sample_count);
    for i in 0..stts_n {
        let cnt = be32(stts, 8 + i * 8).context("truncated stts")? as usize;
        let dur = be32(stts, 12 + i * 8).context("truncated stts")?;
        for _ in 0..cnt {
            if durations.len() < sample_count {
                durations.push(dur);
            }
        }
    }
    while durations.len() < sample_count {
        durations.push(1);
    }

    let mut cts_list = vec![0i32; sample_count];
    if let Some(ctts) = find_box(stbl, b"ctts") {
        let ver = *ctts.payload.first().unwrap_or(&0);
        let n = be32(ctts.payload, 4).unwrap_or(0) as usize;
        let mut idx = 0usize;
        for i in 0..n {
            let cnt = be32(ctts.payload, 8 + i * 8).unwrap_or(0) as usize;
            let raw = be32(ctts.payload, 12 + i * 8).unwrap_or(0);
            let val = if ver == 1 { raw as i32 } else { raw as i32 };
            for _ in 0..cnt {
                if idx < sample_count {
                    cts_list[idx] = val;
                    idx += 1;
                }
            }
        }
    }

    let mut sync_set = None;
    if let Some(stss) = find_box(stbl, b"stss") {
        let n = be32(stss.payload, 4).unwrap_or(0) as usize;
        let mut s = vec![false; sample_count];
        for i in 0..n {
            if let Some(num) = be32(stss.payload, 8 + i * 4) {
                let idx = num.saturating_sub(1) as usize;
                if idx < sample_count {
                    s[idx] = true;
                }
            }
        }
        sync_set = Some(s);
    }

    let mut chunk_offsets = Vec::new();
    if let Some(co64) = find_box(stbl, b"co64") {
        let n = be32(co64.payload, 4).unwrap_or(0) as usize;
        for i in 0..n {
            chunk_offsets.push(usize::try_from(be64(co64.payload, 8 + i * 8).unwrap_or(0)).unwrap_or(0));
        }
    } else if let Some(stco) = find_box(stbl, b"stco") {
        let n = be32(stco.payload, 4).unwrap_or(0) as usize;
        for i in 0..n {
            chunk_offsets.push(be32(stco.payload, 8 + i * 4).unwrap_or(0) as usize);
        }
    } else {
        bail!("stbl missing stco/co64");
    }

    let stsc = find_box(stbl, b"stsc").context("stbl missing stsc")?.payload;
    let stsc_n = be32(stsc, 4).unwrap_or(0) as usize;
    let mut stsc_entries = Vec::with_capacity(stsc_n);
    for i in 0..stsc_n {
        let first_chunk = be32(stsc, 8 + i * 12).context("truncated stsc")? as usize;
        let spc = be32(stsc, 12 + i * 12).context("truncated stsc")? as usize;
        stsc_entries.push((first_chunk, spc));
    }

    let mut samples = Vec::with_capacity(sample_count);
    let mut sample_idx = 0usize;
    for (ci, &chunk_off) in chunk_offsets.iter().enumerate() {
        let chunk_num = ci + 1;
        let spc = stsc_entries
            .iter()
            .rev()
            .find(|(fc, _)| *fc <= chunk_num)
            .map(|(_, s)| *s)
            .unwrap_or(sample_count);
        let mut cur = chunk_off;
        for _ in 0..spc {
            if sample_idx >= sample_count {
                break;
            }
            let sz = sizes[sample_idx];
            let end = cur.saturating_add(sz as usize);
            if end > file_len {
                bail!("sample out of bounds in classic stbl");
            }
            let is_sync = sync_set.as_ref().is_none_or(|s| s[sample_idx]);
            samples.push(Sample {
                offset: cur,
                size: sz,
                duration: durations[sample_idx],
                cts: cts_list[sample_idx],
                is_sync,
            });
            cur = end;
            sample_idx += 1;
        }
    }
    Ok(samples)
}

fn parse_mp4_track(data: &[u8], expected_handler: &[u8; 4]) -> anyhow::Result<ParsedTrack> {
    let top = iter_boxes(data, 0);
    let moov = top.iter().find(|b| &b.kind == b"moov").context("MP4 missing moov")?.payload;

    let mut trex_defaults: Vec<(u32, u32, u32, u32)> = Vec::new();
    if let Some(mvex) = find_box(moov, b"mvex") {
        for b in iter_boxes(mvex.payload, 0) {
            if &b.kind == b"trex" && b.payload.len() >= 24 {
                trex_defaults.push((
                    be32(b.payload, 4).unwrap_or(1),
                    be32(b.payload, 12).unwrap_or(0),
                    be32(b.payload, 16).unwrap_or(0),
                    be32(b.payload, 20).unwrap_or(0),
                ));
            }
        }
    }

    let mut chosen: Option<ParsedTrack> = None;
    let mut stbl_classic: Option<Vec<Sample>> = None;

    for b in iter_boxes(moov, 0) {
        if &b.kind != b"trak" {
            continue;
        }
        let trak = b.payload;
        let tkhd = find_box(trak, b"tkhd").context("trak missing tkhd")?.payload;
        let (track_id, width_16_16, height_16_16, volume_8_8) = parse_tkhd_dims(tkhd);
        let mdia = find_box(trak, b"mdia").context("trak missing mdia")?.payload;
        let hdlr = find_box(mdia, b"hdlr").context("mdia missing hdlr")?.payload;
        let handler: [u8; 4] = hdlr.get(8..12).context("short hdlr")?.try_into()?;
        if &handler != expected_handler {
            continue;
        }
        let mdhd = find_box(mdia, b"mdhd").context("mdia missing mdhd")?.payload;
        let timescale = parse_mdhd_timescale(mdhd).filter(|&t| t > 0).context("invalid timescale")?;
        let minf = find_box(mdia, b"minf").context("mdia missing minf")?.payload;
        let stbl = find_box(minf, b"stbl").context("minf missing stbl")?.payload;
        let stsd_body = find_box(stbl, b"stsd").context("stbl missing stsd")?.payload.to_vec();

        let (trex_dur, trex_size, trex_flags) = trex_defaults
            .iter()
            .find(|(tid, ..)| *tid == track_id)
            .map(|(_, d, s, f)| (*d, *s, *f))
            .unwrap_or((0, 0, 0));

        if let Ok(classic) = parse_classic_stbl(stbl, data.len())
            && !classic.is_empty()
        {
            stbl_classic = Some(classic);
        }

        chosen = Some(ParsedTrack {
            track_id,
            handler,
            timescale,
            width_16_16,
            height_16_16,
            volume_8_8,
            stsd_body,
            trex_dur,
            trex_size,
            trex_flags,
            samples: Vec::new(),
        });
        break;
    }

    let mut track = chosen.with_context(|| {
        format!(
            "missing {:?} track in MP4",
            std::str::from_utf8(expected_handler).unwrap_or("?")
        )
    })?;

    if let Some(classic) = stbl_classic {
        track.samples = classic;
        return Ok(track);
    }

    // Fragmented MP4: walk all moof + mdat sequences
    let mut ti = 0usize;
    while ti < top.len() {
        if &top[ti].kind != b"moof" {
            ti += 1;
            continue;
        }
        let moof_start = top[ti].start;
        let moof_payload = top[ti].payload;
        let fallback_mdat_payload_start = top
            .get(ti + 1)
            .filter(|n| &n.kind == b"mdat")
            .map(|n| {
                let mdat_hdr = n.payload.as_ptr() as usize - data.as_ptr() as usize;
                mdat_hdr
            });

        for child in iter_boxes(moof_payload, 0) {
            if &child.kind != b"traf" {
                continue;
            }
            let traf = child.payload;
            let Some(tfhd) = find_box(traf, b"tfhd") else { continue };
            let tf = tfhd.payload;
            if tf.len() < 8 {
                continue;
            }
            let tf_flags = be32(tf, 0).unwrap_or(0) & 0x00ff_ffff;
            let tid = be32(tf, 4).unwrap_or(0);
            if tid != track.track_id {
                continue;
            }
            let mut pos = 8usize;
            let mut base_data_offset = if tf_flags & 0x0000_01 != 0 {
                let bdo = be64(tf, pos).unwrap_or(moof_start as u64) as usize;
                pos += 8;
                Some(bdo)
            } else {
                None
            };
            if tf_flags & 0x0000_02 != 0 {
                pos += 4; // sample_description_index
            }
            let def_dur = if tf_flags & 0x0000_08 != 0 {
                let d = be32(tf, pos).unwrap_or(track.trex_dur);
                pos += 4;
                d
            } else {
                track.trex_dur
            };
            let def_size = if tf_flags & 0x0000_10 != 0 {
                let s = be32(tf, pos).unwrap_or(track.trex_size);
                pos += 4;
                s
            } else {
                track.trex_size
            };
            let def_flags = if tf_flags & 0x0000_20 != 0 {
                be32(tf, pos).unwrap_or(track.trex_flags)
            } else {
                track.trex_flags
            };
            if base_data_offset.is_none() && (tf_flags & 0x02_0000 != 0) {
                base_data_offset = Some(moof_start);
            }

            for tbox in iter_boxes(traf, 0) {
                if &tbox.kind != b"trun" {
                    continue;
                }
                let tr = tbox.payload;
                if tr.len() < 8 {
                    continue;
                }
                let ver = tr[0];
                let flags = be32(tr, 0).unwrap_or(0) & 0x00ff_ffff;
                let count = be32(tr, 4).unwrap_or(0) as usize;
                let mut tpos = 8usize;
                let data_offset = if flags & 0x0000_01 != 0 {
                    let off = i32be(tr, tpos).unwrap_or(0);
                    tpos += 4;
                    Some(off)
                } else {
                    None
                };
                let first_flags = if flags & 0x0000_04 != 0 {
                    let f = be32(tr, tpos).unwrap_or(def_flags);
                    tpos += 4;
                    Some(f)
                } else {
                    None
                };

                let mut cur_offset = match (base_data_offset, data_offset, fallback_mdat_payload_start) {
                    (Some(bdo), Some(doff), _) => (bdo as isize + doff as isize).max(0) as usize,
                    (None, Some(doff), _) => (moof_start as isize + doff as isize).max(0) as usize,
                    (Some(bdo), None, _) => bdo,
                    (None, None, Some(mstart)) => mstart,
                    _ => bail!("trun has no resolvable mdat data offset"),
                };

                for idx in 0..count {
                    let dur = if flags & 0x0001_00 != 0 {
                        let d = be32(tr, tpos).context("truncated trun dur")?;
                        tpos += 4;
                        d
                    } else {
                        def_dur.max(1)
                    };
                    let size = if flags & 0x0002_00 != 0 {
                        let s = be32(tr, tpos).context("truncated trun size")?;
                        tpos += 4;
                        s
                    } else {
                        def_size
                    };
                    let sflags = if flags & 0x0004_00 != 0 {
                        let f = be32(tr, tpos).context("truncated trun flags")?;
                        tpos += 4;
                        f
                    } else if idx == 0 {
                        first_flags.unwrap_or(def_flags)
                    } else {
                        def_flags
                    };
                    let cts = if flags & 0x0008_00 != 0 {
                        let raw = be32(tr, tpos).context("truncated trun cts")?;
                        tpos += 4;
                        if ver == 0 { raw as i32 } else { raw as i32 }
                    } else {
                        0
                    };
                    let end = cur_offset.saturating_add(size as usize);
                    if end > data.len() {
                        bail!("fragmented sample exceeds buffer ({end} > {})", data.len());
                    }
                    // ISO-BMFF sample_flags bit 16 (0x0001_0000): sample_is_non_sync_sample
                    let is_sync = (sflags & 0x0001_0000) == 0;
                    track.samples.push(Sample {
                        offset: cur_offset,
                        size,
                        duration: dur,
                        cts,
                        is_sync,
                    });
                    cur_offset = end;
                }
            }
        }
        ti += 1;
    }

    if track.samples.is_empty() {
        bail!("no media samples extracted from track");
    }
    Ok(track)
}

fn push_box(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    let total = (8usize + payload.len()) as u32;
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
}

fn write_full_box_hdr(buf: &mut Vec<u8>, ver: u8, flags: u32) {
    buf.push(ver);
    buf.extend_from_slice(&flags.to_be_bytes()[1..4]);
}

fn encode_trak(track: &ParsedTrack, new_track_id: u32, is_video: bool, mvhd_timescale: u32, chunk_offset: u64) -> Vec<u8> {
    let track_dur_ts: u64 = track.samples.iter().map(|s| s.duration as u64).sum();
    let track_dur_mvhd = (track_dur_ts.saturating_mul(mvhd_timescale as u64) + (track.timescale as u64 / 2)) / track.timescale as u64;

    // tkhd v1 (flags = 3: enabled + in movie)
    let mut tkhd = Vec::with_capacity(96);
    write_full_box_hdr(&mut tkhd, 1, 3);
    tkhd.extend_from_slice(&0u64.to_be_bytes()); // creation_time
    tkhd.extend_from_slice(&0u64.to_be_bytes()); // modification_time
    tkhd.extend_from_slice(&new_track_id.to_be_bytes());
    tkhd.extend_from_slice(&0u32.to_be_bytes()); // reserved
    tkhd.extend_from_slice(&track_dur_mvhd.to_be_bytes());
    tkhd.extend_from_slice(&[0u8; 8]); // reserved[2]
    tkhd.extend_from_slice(&0i16.to_be_bytes()); // layer
    tkhd.extend_from_slice(&(if is_video { 0i16 } else { 1i16 }).to_be_bytes()); // alternate_group
    let vol: u16 = if is_video { 0 } else if track.volume_8_8 > 0 { track.volume_8_8 } else { 0x0100 };
    tkhd.extend_from_slice(&vol.to_be_bytes());
    tkhd.extend_from_slice(&0u16.to_be_bytes()); // reserved
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        tkhd.extend_from_slice(&v.to_be_bytes());
    }
    tkhd.extend_from_slice(&(if is_video { track.width_16_16 } else { 0 }).to_be_bytes());
    tkhd.extend_from_slice(&(if is_video { track.height_16_16 } else { 0 }).to_be_bytes());

    // mdhd v1
    let mut mdhd = Vec::with_capacity(40);
    write_full_box_hdr(&mut mdhd, 1, 0);
    mdhd.extend_from_slice(&0u64.to_be_bytes());
    mdhd.extend_from_slice(&0u64.to_be_bytes());
    mdhd.extend_from_slice(&track.timescale.to_be_bytes());
    mdhd.extend_from_slice(&track_dur_ts.to_be_bytes());
    mdhd.extend_from_slice(&0x55c4u16.to_be_bytes()); // "und"
    mdhd.extend_from_slice(&0u16.to_be_bytes());

    // hdlr
    let mut hdlr = Vec::with_capacity(40);
    write_full_box_hdr(&mut hdlr, 0, 0);
    hdlr.extend_from_slice(&0u32.to_be_bytes());
    hdlr.extend_from_slice(&track.handler);
    hdlr.extend_from_slice(&[0u8; 12]);
    let cname: &[u8] = if is_video { b"VideoHandler\0" } else { b"SoundHandler\0" };
    hdlr.extend_from_slice(cname);

    // vmhd / smhd
    let media_hdr_box = {
        let mut b = Vec::new();
        if is_video {
            let mut p = Vec::new();
            write_full_box_hdr(&mut p, 0, 1);
            p.extend_from_slice(&[0u8; 8]);
            push_box(&mut b, b"vmhd", &p);
        } else {
            let mut p = Vec::new();
            write_full_box_hdr(&mut p, 0, 0);
            p.extend_from_slice(&[0u8; 4]);
            push_box(&mut b, b"smhd", &p);
        }
        b
    };

    // dinf -> dref -> url
    let dinf = {
        let mut url_p = Vec::new();
        write_full_box_hdr(&mut url_p, 0, 1);
        let mut url_b = Vec::new();
        push_box(&mut url_b, b"url ", &url_p);
        let mut dref_p = Vec::new();
        write_full_box_hdr(&mut dref_p, 0, 0);
        dref_p.extend_from_slice(&1u32.to_be_bytes());
        dref_p.extend_from_slice(&url_b);
        let mut dinf_p = Vec::new();
        push_box(&mut dinf_p, b"dref", &dref_p);
        let mut out = Vec::new();
        push_box(&mut out, b"dinf", &dinf_p);
        out
    };

    // stts (RLE)
    let stts = {
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for s in &track.samples {
            if let Some(last) = runs.last_mut().filter(|r| r.1 == s.duration) {
                last.0 += 1;
            } else {
                runs.push((1, s.duration));
            }
        }
        let mut p = Vec::with_capacity(8 + runs.len() * 8);
        write_full_box_hdr(&mut p, 0, 0);
        p.extend_from_slice(&(runs.len() as u32).to_be_bytes());
        for (c, d) in runs {
            p.extend_from_slice(&c.to_be_bytes());
            p.extend_from_slice(&d.to_be_bytes());
        }
        p
    };

    // optional ctts
    let ctts_box = if track.samples.iter().any(|s| s.cts != 0) {
        let mut runs: Vec<(u32, i32)> = Vec::new();
        for s in &track.samples {
            if let Some(last) = runs.last_mut().filter(|r| r.1 == s.cts) {
                last.0 += 1;
            } else {
                runs.push((1, s.cts));
            }
        }
        let mut p = Vec::with_capacity(8 + runs.len() * 8);
        write_full_box_hdr(&mut p, 1, 0);
        p.extend_from_slice(&(runs.len() as u32).to_be_bytes());
        for (c, off) in runs {
            p.extend_from_slice(&c.to_be_bytes());
            p.extend_from_slice(&off.to_be_bytes());
        }
        let mut b = Vec::new();
        push_box(&mut b, b"ctts", &p);
        b
    } else {
        Vec::new()
    };

    // optional stss (for video sync frames)
    let stss_box = if is_video {
        let syncs: Vec<u32> = track
            .samples
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.is_sync.then_some((i + 1) as u32))
            .collect();
        if !syncs.is_empty() && syncs.len() < track.samples.len() {
            let mut p = Vec::with_capacity(8 + syncs.len() * 4);
            write_full_box_hdr(&mut p, 0, 0);
            p.extend_from_slice(&(syncs.len() as u32).to_be_bytes());
            for idx in syncs {
                p.extend_from_slice(&idx.to_be_bytes());
            }
            let mut b = Vec::new();
            push_box(&mut b, b"stss", &p);
            b
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    // stsc: 1 single contiguous chunk holding all samples of this track
    let stsc = {
        let mut p = Vec::with_capacity(20);
        write_full_box_hdr(&mut p, 0, 0);
        p.extend_from_slice(&1u32.to_be_bytes());
        p.extend_from_slice(&1u32.to_be_bytes());
        p.extend_from_slice(&(track.samples.len() as u32).to_be_bytes());
        p.extend_from_slice(&1u32.to_be_bytes());
        p
    };

    // stsz
    let stsz = {
        let mut p = Vec::with_capacity(12 + track.samples.len() * 4);
        write_full_box_hdr(&mut p, 0, 0);
        p.extend_from_slice(&0u32.to_be_bytes()); // variable sizes
        p.extend_from_slice(&(track.samples.len() as u32).to_be_bytes());
        for s in &track.samples {
            p.extend_from_slice(&s.size.to_be_bytes());
        }
        p
    };

    // co64 (fixed 16-byte payload -> stable size across passes!)
    let co64 = {
        let mut p = Vec::with_capacity(16);
        write_full_box_hdr(&mut p, 0, 0);
        p.extend_from_slice(&1u32.to_be_bytes());
        p.extend_from_slice(&chunk_offset.to_be_bytes());
        p
    };

    let mut stbl_p = Vec::new();
    push_box(&mut stbl_p, b"stsd", &track.stsd_body);
    push_box(&mut stbl_p, b"stts", &stts);
    stbl_p.extend_from_slice(&ctts_box);
    stbl_p.extend_from_slice(&stss_box);
    push_box(&mut stbl_p, b"stsc", &stsc);
    push_box(&mut stbl_p, b"stsz", &stsz);
    push_box(&mut stbl_p, b"co64", &co64);

    let mut minf_p = Vec::new();
    minf_p.extend_from_slice(&media_hdr_box);
    minf_p.extend_from_slice(&dinf);
    push_box(&mut minf_p, b"stbl", &stbl_p);

    let mut mdia_p = Vec::new();
    push_box(&mut mdia_p, b"mdhd", &mdhd);
    push_box(&mut mdia_p, b"hdlr", &hdlr);
    push_box(&mut mdia_p, b"minf", &minf_p);

    let mut trak_p = Vec::new();
    push_box(&mut trak_p, b"tkhd", &tkhd);
    push_box(&mut trak_p, b"mdia", &mdia_p);

    let mut trak_box = Vec::new();
    push_box(&mut trak_box, b"trak", &trak_p);
    trak_box
}

fn encode_moov(video: &ParsedTrack, audio: &ParsedTrack, video_off: u64, audio_off: u64) -> Vec<u8> {
    let mvhd_timescale = 1000u32;
    let vid_ms = video
        .samples
        .iter()
        .map(|s| s.duration as u64)
        .sum::<u64>()
        .saturating_mul(1000)
        / video.timescale.max(1) as u64;
    let aud_ms = audio
        .samples
        .iter()
        .map(|s| s.duration as u64)
        .sum::<u64>()
        .saturating_mul(1000)
        / audio.timescale.max(1) as u64;
    let dur_ms = vid_ms.max(aud_ms);

    let mut mvhd = Vec::with_capacity(112);
    write_full_box_hdr(&mut mvhd, 1, 0);
    mvhd.extend_from_slice(&0u64.to_be_bytes());
    mvhd.extend_from_slice(&0u64.to_be_bytes());
    mvhd.extend_from_slice(&mvhd_timescale.to_be_bytes());
    mvhd.extend_from_slice(&dur_ms.to_be_bytes());
    mvhd.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate = 1.0
    mvhd.extend_from_slice(&0x0100u16.to_be_bytes()); // volume = 1.0
    mvhd.extend_from_slice(&[0u8; 10]); // reserved
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        mvhd.extend_from_slice(&v.to_be_bytes());
    }
    mvhd.extend_from_slice(&[0u8; 24]); // pre_defined
    mvhd.extend_from_slice(&3u32.to_be_bytes()); // next_track_ID

    let mut moov_p = Vec::new();
    push_box(&mut moov_p, b"mvhd", &mvhd);
    moov_p.extend_from_slice(&encode_trak(video, 1, true, mvhd_timescale, video_off));
    moov_p.extend_from_slice(&encode_trak(audio, 2, false, mvhd_timescale, audio_off));

    let mut moov = Vec::new();
    push_box(&mut moov, b"moov", &moov_p);
    moov
}

/// Remux an adaptive video MP4 stream and adaptive audio MP4 stream into one standard `.mp4`.
pub fn mux_mp4(video_mp4: &[u8], audio_mp4: &[u8]) -> anyhow::Result<Vec<u8>> {
    let video = parse_mp4_track(video_mp4, b"vide").context("parse video MP4")?;
    let audio = parse_mp4_track(audio_mp4, b"soun").context("parse audio MP4")?;

    let video_payload_bytes: u64 = video.samples.iter().map(|s| s.size as u64).sum();
    let audio_payload_bytes: u64 = audio.samples.iter().map(|s| s.size as u64).sum();

    let mut ftyp = Vec::new();
    let mut ftyp_p = Vec::new();
    ftyp_p.extend_from_slice(b"isom");
    ftyp_p.extend_from_slice(&512u32.to_be_bytes());
    for brand in [b"isom", b"iso2", b"avc1", b"mp41"] {
        ftyp_p.extend_from_slice(brand);
    }
    push_box(&mut ftyp, b"ftyp", &ftyp_p);

    // Two-pass moov so exact 64-bit mdat offsets are known before writing
    let dummy_moov = encode_moov(&video, &audio, 0, 0);
    let mdat_total = 16u64 + video_payload_bytes + audio_payload_bytes;
    let mdat_hdr_len = if mdat_total > u32::MAX as u64 { 16u64 } else { 8u64 };
    let video_off = ftyp.len() as u64 + dummy_moov.len() as u64 + mdat_hdr_len;
    let audio_off = video_off + video_payload_bytes;

    let moov = encode_moov(&video, &audio, video_off, audio_off);
    debug_assert_eq!(moov.len(), dummy_moov.len());

    let total_size = usize::try_from(ftyp.len() as u64 + moov.len() as u64 + mdat_hdr_len + video_payload_bytes + audio_payload_bytes)
        .context("MP4 output exceeds memory limit")?;
    let mut out = Vec::with_capacity(total_size);
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&moov);

    let mdat_box_len = mdat_hdr_len + video_payload_bytes + audio_payload_bytes;
    if mdat_hdr_len == 16 {
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(b"mdat");
        out.extend_from_slice(&mdat_box_len.to_be_bytes());
    } else {
        out.extend_from_slice(&(mdat_box_len as u32).to_be_bytes());
        out.extend_from_slice(b"mdat");
    }

    for s in &video.samples {
        out.extend_from_slice(&video_mp4[s.offset..s.offset + s.size as usize]);
    }
    for s in &audio.samples {
        out.extend_from_slice(&audio_mp4[s.offset..s.offset + s.size as usize]);
    }
    Ok(out)
}

/// Download a potentially throttled URL in 2 MiB ranged chunks (with full-GET fallback
/// when content length is unknown).
pub async fn fetch_chunked(http: &reqwest::Client, url: &str, known_size: u64, user_agent: &str) -> anyhow::Result<Vec<u8>> {
    const CHUNK: u64 = 2 * 1024 * 1024;
    if known_size == 0 {
        let resp = http
            .get(url)
            .header("User-Agent", user_agent)
            .timeout(std::time::Duration::from_secs(60))
            .send()
            .await?
            .error_for_status()?;
        return Ok(resp.bytes().await?.to_vec());
    }

    let mut out = Vec::with_capacity(usize::try_from(known_size).unwrap_or(0));
    let mut start = 0u64;
    while start < known_size {
        let end = (start + CHUNK - 1).min(known_size - 1);
        let range_url: Cow<'_, str> = if url.contains('?') {
            Cow::Owned(format!("{url}&range={start}-{end}"))
        } else {
            Cow::Owned(format!("{url}?range={start}-{end}"))
        };
        let mut last_err = None;
        let mut got = None;
        for _ in 0..3 {
            match http
                .get(range_url.as_ref())
                .header("User-Agent", user_agent)
                .timeout(std::time::Duration::from_secs(30))
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => match r.bytes().await {
                    Ok(b) => {
                        got = Some(b);
                        break;
                    }
                    Err(e) => last_err = Some(anyhow::Error::from(e)),
                },
                Ok(r) => last_err = Some(anyhow!("HTTP {}", r.status())),
                Err(e) => last_err = Some(anyhow::Error::from(e)),
            }
        }
        let bytes = got.ok_or_else(|| last_err.unwrap_or_else(|| anyhow!("chunk download failed")))?;
        if bytes.is_empty() {
            bail!("empty chunk at offset {start}");
        }
        out.extend_from_slice(&bytes);
        start += bytes.len() as u64;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_download_uses_the_resolving_clients_user_agent() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut bytes = [0; 4096];
            let n = socket.read(&mut bytes).unwrap();
            let request = String::from_utf8_lossy(&bytes[..n]).to_ascii_lowercase();
            assert!(request.contains("user-agent: resolving-client"));
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc").unwrap();
        });
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("http://{addr}/video?x=1");
        assert_eq!(rt.block_on(fetch_chunked(&http, &url, 3, "resolving-client")).unwrap(), b"abc");
        server.join().unwrap();
    }

    fn mk_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        push_box(&mut v, kind, body);
        v
    }

    fn mk_full_box(kind: &[u8; 4], ver: u8, flags: u32, body: &[u8]) -> Vec<u8> {
        let mut p = Vec::new();
        write_full_box_hdr(&mut p, ver, flags);
        p.extend_from_slice(body);
        mk_box(kind, &p)
    }

    fn synthetic_stsd(codec: &[u8; 4]) -> Vec<u8> {
        let mut stsd = Vec::new();
        write_full_box_hdr(&mut stsd, 0, 0);
        stsd.extend_from_slice(&1u32.to_be_bytes());
        stsd.extend_from_slice(&mk_box(codec, &[0u8; 24]));
        stsd
    }

    fn synthetic_tkhd(id: u32, w: u32, h: u32, vol: u16) -> Vec<u8> {
        let mut p = vec![0u8; 80];
        p[8..12].copy_from_slice(&id.to_be_bytes());
        p[32..34].copy_from_slice(&vol.to_be_bytes());
        p[72..76].copy_from_slice(&(w << 16).to_be_bytes());
        p[76..80].copy_from_slice(&(h << 16).to_be_bytes());
        mk_full_box(b"tkhd", 0, 3, &p)
    }

    fn synthetic_mdhd(ts: u32) -> Vec<u8> {
        let mut p = vec![0u8; 20];
        p[8..12].copy_from_slice(&ts.to_be_bytes());
        mk_full_box(b"mdhd", 0, 0, &p)
    }

    fn synthetic_hdlr(h: &[u8; 4]) -> Vec<u8> {
        let mut p = vec![0u8; 20];
        p[4..8].copy_from_slice(h);
        mk_full_box(b"hdlr", 0, 0, &p)
    }

    fn synthetic_fragmented_video(frames: &[&[u8]]) -> Vec<u8> {
        let stsd = mk_box(b"stsd", &synthetic_stsd(b"avc1"));
        let stts = mk_full_box(b"stts", 0, 0, &0u32.to_be_bytes());
        let stsc = mk_full_box(b"stsc", 0, 0, &0u32.to_be_bytes());
        let stsz = mk_full_box(b"stsz", 0, 0, &[0u8; 8]);
        let stco = mk_full_box(b"stco", 0, 0, &0u32.to_be_bytes());
        let stbl = mk_box(b"stbl", &[stsd, stts, stsc, stsz, stco].concat());
        let minf = mk_box(b"minf", &stbl);
        let mdia = mk_box(b"mdia", &[synthetic_mdhd(90000), synthetic_hdlr(b"vide"), minf].concat());
        let trak = mk_box(b"trak", &[synthetic_tkhd(1, 1280, 720, 0), mdia].concat());

        let mut trex_p = Vec::new();
        trex_p.extend_from_slice(&1u32.to_be_bytes());
        trex_p.extend_from_slice(&1u32.to_be_bytes());
        trex_p.extend_from_slice(&3000u32.to_be_bytes());
        trex_p.extend_from_slice(&0u32.to_be_bytes());
        trex_p.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        let trex = mk_full_box(b"trex", 0, 0, &trex_p);
        let mvex = mk_box(b"mvex", &trex);
        let moov = mk_box(b"moov", &[trak, mvex].concat());

        let mut mp4 = mk_box(b"ftyp", b"isom\0\0\x02\0isom");
        mp4.extend_from_slice(&moov);

        // Two fragments
        for (fi, frame) in frames.iter().enumerate() {
            let tfhd = mk_full_box(b"tfhd", 0, 0x02_0000, &1u32.to_be_bytes());
            let mut trun_p = Vec::new();
            trun_p.extend_from_slice(&1u32.to_be_bytes()); // count = 1
            let placeholder_off_pos = trun_p.len();
            trun_p.extend_from_slice(&0i32.to_be_bytes()); // data_offset
            trun_p.extend_from_slice(&3000u32.to_be_bytes()); // dur
            trun_p.extend_from_slice(&(frame.len() as u32).to_be_bytes()); // size
            trun_p.extend_from_slice(&(if fi == 0 { 0u32 } else { 0x0001_0000u32 }).to_be_bytes()); // flags
            trun_p.extend_from_slice(&1000i32.to_be_bytes()); // cts
            let trun_dummy = mk_full_box(b"trun", 0, 0x000f01, &trun_p);
            let traf_dummy = mk_box(b"traf", &[tfhd.clone(), trun_dummy].concat());
            let moof_dummy = mk_box(b"moof", &traf_dummy);
            let data_off = (moof_dummy.len() + 8) as i32;
            trun_p[placeholder_off_pos..placeholder_off_pos + 4].copy_from_slice(&data_off.to_be_bytes());
            let trun = mk_full_box(b"trun", 0, 0x000f01, &trun_p);
            let traf = mk_box(b"traf", &[tfhd, trun].concat());
            mp4.extend_from_slice(&mk_box(b"moof", &traf));
            mp4.extend_from_slice(&mk_box(b"mdat", frame));
        }
        mp4
    }

    fn synthetic_classic_audio(frames: &[&[u8]]) -> Vec<u8> {
        let ftyp = mk_box(b"ftyp", b"M4A \0\0\0\0M4A ");
        let mdat_payload: Vec<u8> = frames.iter().copied().flatten().copied().collect();
        let stsd = mk_box(b"stsd", &synthetic_stsd(b"mp4a"));
        let mut stts_p = Vec::new();
        stts_p.extend_from_slice(&1u32.to_be_bytes());
        stts_p.extend_from_slice(&(frames.len() as u32).to_be_bytes());
        stts_p.extend_from_slice(&1024u32.to_be_bytes());
        let stts = mk_full_box(b"stts", 0, 0, &stts_p);

        let mut stsc_p = Vec::new();
        stsc_p.extend_from_slice(&1u32.to_be_bytes());
        stsc_p.extend_from_slice(&1u32.to_be_bytes());
        stsc_p.extend_from_slice(&(frames.len() as u32).to_be_bytes());
        stsc_p.extend_from_slice(&1u32.to_be_bytes());
        let stsc = mk_full_box(b"stsc", 0, 0, &stsc_p);

        let mut stsz_p = Vec::new();
        stsz_p.extend_from_slice(&0u32.to_be_bytes());
        stsz_p.extend_from_slice(&(frames.len() as u32).to_be_bytes());
        for f in frames {
            stsz_p.extend_from_slice(&(f.len() as u32).to_be_bytes());
        }
        let stsz = mk_full_box(b"stsz", 0, 0, &stsz_p);

        let stco_dummy = mk_full_box(b"stco", 0, 0, &[&1u32.to_be_bytes()[..], &0u32.to_be_bytes()[..]].concat());
        let stbl_d = mk_box(b"stbl", &[stsd.clone(), stts.clone(), stsc.clone(), stsz.clone(), stco_dummy].concat());
        let moov_d = mk_box(b"moov", &mk_box(b"trak", &[synthetic_tkhd(2, 0, 0, 0x0100), mk_box(b"mdia", &[synthetic_mdhd(44100), synthetic_hdlr(b"soun"), mk_box(b"minf", &stbl_d)].concat())].concat()));
        let off = (ftyp.len() + moov_d.len() + 8) as u32;
        let stco = mk_full_box(b"stco", 0, 0, &[&1u32.to_be_bytes()[..], &off.to_be_bytes()[..]].concat());
        let stbl = mk_box(b"stbl", &[stsd, stts, stsc, stsz, stco].concat());
        let moov = mk_box(b"moov", &mk_box(b"trak", &[synthetic_tkhd(2, 0, 0, 0x0100), mk_box(b"mdia", &[synthetic_mdhd(44100), synthetic_hdlr(b"soun"), mk_box(b"minf", &stbl)].concat())].concat()));

        let mut mp4 = Vec::new();
        mp4.extend_from_slice(&ftyp);
        mp4.extend_from_slice(&moov);
        mp4.extend_from_slice(&mk_box(b"mdat", &mdat_payload));
        mp4
    }

    #[test]
    fn remuxes_fragmented_video_and_classic_audio_into_standard_mp4() {
        let vid = synthetic_fragmented_video(&[b"VIDEO_FRAME_1", b"VIDEO_FRAME_2"]);
        let aud = synthetic_classic_audio(&[b"AUD1", b"AUD2", b"AUD3"]);
        let muxed = mux_mp4(&vid, &aud).expect("mux should succeed");

        let vtrack = parse_mp4_track(&muxed, b"vide").expect("muxed MP4 has video track");
        let atrack = parse_mp4_track(&muxed, b"soun").expect("muxed MP4 has audio track");
        assert_eq!(vtrack.samples.len(), 2);
        assert_eq!(vtrack.width_16_16, 1280 << 16);
        assert_eq!(vtrack.height_16_16, 720 << 16);
        assert_eq!(&muxed[vtrack.samples[0].offset..vtrack.samples[0].offset + vtrack.samples[0].size as usize], b"VIDEO_FRAME_1");
        assert_eq!(&muxed[vtrack.samples[1].offset..vtrack.samples[1].offset + vtrack.samples[1].size as usize], b"VIDEO_FRAME_2");

        assert_eq!(atrack.samples.len(), 3);
        assert_eq!(&muxed[atrack.samples[0].offset..atrack.samples[0].offset + atrack.samples[0].size as usize], b"AUD1");
        assert_eq!(&muxed[atrack.samples[2].offset..atrack.samples[2].offset + atrack.samples[2].size as usize], b"AUD3");
    }
}
