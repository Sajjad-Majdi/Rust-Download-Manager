//! Minimal MPEG-TS & ADTS-AAC to fragmented MP4 (fMP4) remuxer.
//!
//! Converts HLS MPEG-TS video (H.264/AVC or H.265/HEVC) and MPEG-TS / raw ADTS
//! AAC audio segments into standard fMP4 init (`ftyp`+`moov`) and media
//! fragments (`moof`+`mdat`), so separate HLS video + audio tracks can be
//! merged with `mp4::merge_inits` + `mp4::fix_fragment` into one playable MP4.

use std::collections::HashMap;

const TS_PACKET: usize = 188;
const TS_SYNC: u8 = 0x47;
const STREAM_H264: u8 = 0x1B;
const STREAM_H265: u8 = 0x24;
const STREAM_AAC: u8 = 0x0F;

#[derive(Debug, Clone)]
pub(crate) struct Sample {
    pub data: Vec<u8>,
    pub dts: u64,
    pub pts: u64,
    pub duration: u32,
    pub keyframe: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum TrackCodec {
    H264 {
        sps: Vec<u8>,
        pps: Vec<u8>,
        width: u32,
        height: u32,
    },
    H265 {
        vps: Vec<u8>,
        sps: Vec<u8>,
        pps: Vec<u8>,
        width: u32,
        height: u32,
    },
    Aac {
        asc: Vec<u8>,
        sample_rate: u32,
        channels: u16,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct DemuxedTrack {
    pub codec: Option<TrackCodec>,
    pub timescale: u32,
    pub samples: Vec<Sample>,
}

/// True if `data` looks like MPEG-TS (sync byte 0x47 at 0 and 188).
pub(crate) fn is_ts(data: &[u8]) -> bool {
    if data.len() < TS_PACKET {
        return false;
    }
    if data[0] == TS_SYNC && (data.len() < TS_PACKET * 2 || data[TS_PACKET] == TS_SYNC) {
        return true;
    }
    false
}

/// True if `data` looks like raw ADTS-AAC (optionally preceded by an ID3v2 tag).
pub(crate) fn is_adts(data: &[u8]) -> bool {
    let off = skip_id3(data).0;
    let rest = &data[off..];
    rest.len() >= 7 && rest[0] == 0xFF && (rest[1] & 0xF6) == 0xF0
}

/// Skips leading ID3v2 tags and extracts Apple's HLS 90 kHz timestamp if present.
fn skip_id3(data: &[u8]) -> (usize, Option<u64>) {
    let mut off = 0;
    let mut ts = None;
    while data.len() >= off + 10 && &data[off..off + 3] == b"ID3" {
        let size = (((data[off + 6] & 0x7F) as usize) << 21)
            | (((data[off + 7] & 0x7F) as usize) << 14)
            | (((data[off + 8] & 0x7F) as usize) << 7)
            | ((data[off + 9] & 0x7F) as usize);
        let end = (off + 10 + size).min(data.len());
        let tag = &data[off + 10..end];
        if let Some(pos) = find_bytes(tag, b"com.apple.streaming.transportStreamTimestamp\0") {
            let at = pos + b"com.apple.streaming.transportStreamTimestamp\0".len();
            if tag.len() >= at + 8 {
                let v = u64::from_be_bytes(tag[at..at + 8].try_into().unwrap());
                ts = Some(v & ((1u64 << 33) - 1));
            }
        }
        off = end;
    }
    (off, ts)
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Demuxes either the video (`want_video = true`) or audio (`want_video = false`)
/// elementary stream from an MPEG-TS segment (or raw ADTS audio segment).
pub(crate) fn demux_segment(
    data: &[u8],
    want_video: bool,
    fallback_dts: u64,
    known_sample_rate: Option<u32>,
) -> Result<DemuxedTrack, String> {
    if !want_video && !is_ts(data) && is_adts(data) {
        return demux_raw_adts(data, fallback_dts, known_sample_rate);
    }
    if !is_ts(data) {
        return Err("segment is neither MPEG-TS nor ADTS".into());
    }
    let mut pmt_pid: Option<u16> = None;
    let mut streams: HashMap<u16, u8> = HashMap::new();
    let mut pes_bufs: HashMap<u16, Vec<u8>> = HashMap::new();
    let mut pes_list: Vec<(u8, Vec<u8>)> = Vec::new();

    let mut pos = 0;
    while pos + TS_PACKET <= data.len() {
        if data[pos] != TS_SYNC {
            pos += 1;
            continue;
        }
        let pkt = &data[pos..pos + TS_PACKET];
        pos += TS_PACKET;

        let pusi = (pkt[1] & 0x40) != 0;
        let pid = (((pkt[1] & 0x1F) as u16) << 8) | (pkt[2] as u16);
        let afc = (pkt[3] >> 4) & 0x03;
        if (afc & 0x01) == 0 {
            continue; // no payload
        }
        let mut off = 4;
        if (afc & 0x02) != 0 {
            if off >= TS_PACKET {
                continue;
            }
            let alen = pkt[off] as usize;
            off += 1 + alen;
            if off >= TS_PACKET {
                continue;
            }
        }
        let payload = &pkt[off..];
        if pid == 0 {
            if let Some(p) = parse_pat(payload, pusi) {
                pmt_pid = Some(p);
            }
            continue;
        }
        if Some(pid) == pmt_pid {
            parse_pmt(payload, pusi, &mut streams);
            continue;
        }
        if let Some(&stype) = streams.get(&pid) {
            let wanted = if want_video {
                matches!(stype, STREAM_H264 | STREAM_H265)
            } else {
                stype == STREAM_AAC
            };
            if !wanted {
                continue;
            }
            if pusi {
                if let Some(prev) = pes_bufs.remove(&pid)
                    && !prev.is_empty()
                {
                    pes_list.push((stype, prev));
                }
                pes_bufs.insert(pid, payload.to_vec());
            } else if let Some(buf) = pes_bufs.get_mut(&pid) {
                buf.extend_from_slice(payload);
            }
        }
    }
    for (pid, buf) in pes_bufs {
        if let Some(&stype) = streams.get(&pid)
            && !buf.is_empty()
        {
            pes_list.push((stype, buf));
        }
    }

    if want_video {
        build_video_samples(&pes_list, fallback_dts)
    } else {
        build_audio_samples(&pes_list, fallback_dts, known_sample_rate)
    }
}

fn parse_pat(payload: &[u8], pusi: bool) -> Option<u16> {
    let mut off = 0;
    if pusi {
        let ptr = *payload.first()? as usize;
        off = 1 + ptr;
    }
    let s = payload.get(off..)?;
    if s.len() < 12 || s[0] != 0x00 {
        return None;
    }
    let sec_len = ((((s[1] & 0x0F) as usize) << 8) | (s[2] as usize)).min(s.len().saturating_sub(3));
    let mut i = 8;
    let end = (3 + sec_len).saturating_sub(4);
    while i + 4 <= end && i + 4 <= s.len() {
        let prog = ((s[i] as u16) << 8) | (s[i + 1] as u16);
        let pid = (((s[i + 2] & 0x1F) as u16) << 8) | (s[i + 3] as u16);
        if prog != 0 {
            return Some(pid);
        }
        i += 4;
    }
    None
}

fn parse_pmt(payload: &[u8], pusi: bool, out: &mut HashMap<u16, u8>) {
    let mut off = 0;
    if pusi {
        let Some(&ptr) = payload.first() else { return };
        off = 1 + ptr as usize;
    }
    let Some(s) = payload.get(off..) else { return };
    if s.len() < 12 || s[0] != 0x02 {
        return;
    }
    let sec_len = ((((s[1] & 0x0F) as usize) << 8) | (s[2] as usize)).min(s.len().saturating_sub(3));
    let prog_info_len = (((s[10] & 0x0F) as usize) << 8) | (s[11] as usize);
    let mut i = 12 + prog_info_len;
    let end = (3 + sec_len).saturating_sub(4);
    while i + 5 <= end && i + 5 <= s.len() {
        let stype = s[i];
        let ep_pid = (((s[i + 1] & 0x1F) as u16) << 8) | (s[i + 2] as u16);
        let es_info_len = (((s[i + 3] & 0x0F) as usize) << 8) | (s[i + 4] as usize);
        out.insert(ep_pid, stype);
        i += 5 + es_info_len;
    }
}

fn parse_pes(pes: &[u8]) -> Option<(Option<u64>, Option<u64>, &[u8])> {
    if pes.len() < 9 || pes[0] != 0 || pes[1] != 0 || pes[2] != 1 {
        return None;
    }
    let flags = pes[7];
    let hdr_len = pes[8] as usize;
    if pes.len() < 9 + hdr_len {
        return None;
    }
    let pts = if (flags & 0x80) != 0 && hdr_len >= 5 {
        Some(read_ts_33(&pes[9..14]))
    } else {
        None
    };
    let dts = if (flags & 0xC0) == 0xC0 && hdr_len >= 10 {
        Some(read_ts_33(&pes[14..19]))
    } else {
        pts
    };
    Some((pts, dts, &pes[9 + hdr_len..]))
}

fn read_ts_33(b: &[u8]) -> u64 {
    (((b[0] as u64 >> 1) & 0x07) << 30)
        | ((b[1] as u64) << 22)
        | (((b[2] as u64 >> 1) & 0x7F) << 15)
        | ((b[3] as u64) << 7)
        | ((b[4] as u64 >> 1) & 0x7F)
}

fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            } else if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    let mut nals = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let s = starts[idx].1;
        let e = if idx + 1 < starts.len() { starts[idx + 1].0 } else { data.len() };
        if s < e {
            nals.push(&data[s..e]);
        }
    }
    nals
}

fn build_video_samples(pes_list: &[(u8, Vec<u8>)], fallback_dts: u64) -> Result<DemuxedTrack, String> {
    let mut is_hevc = false;
    let mut vps: Option<Vec<u8>> = None;
    let mut sps: Option<Vec<u8>> = None;
    let mut pps: Option<Vec<u8>> = None;
    let mut samples: Vec<Sample> = Vec::new();

    for (stype, pes) in pes_list {
        let Some((pts, dts, body)) = parse_pes(pes) else { continue };
        let dts = dts.or(pts).unwrap_or(fallback_dts);
        let pts = pts.unwrap_or(dts);
        let hevc = *stype == STREAM_H265;
        if hevc {
            is_hevc = true;
        }
        let mut avcc = Vec::new();
        let mut keyframe = false;
        for nal in split_annex_b(body) {
            if nal.is_empty() {
                continue;
            }
            if hevc {
                let ntype = (nal[0] >> 1) & 0x3F;
                match ntype {
                    32 => {
                        if vps.is_none() {
                            vps = Some(nal.to_vec());
                        }
                        continue;
                    }
                    33 => {
                        if sps.is_none() {
                            sps = Some(nal.to_vec());
                        }
                        continue;
                    }
                    34 => {
                        if pps.is_none() {
                            pps = Some(nal.to_vec());
                        }
                        continue;
                    }
                    35 => continue, // AUD
                    19 | 20 | 21 => keyframe = true,
                    _ => {}
                }
            } else {
                let ntype = nal[0] & 0x1F;
                match ntype {
                    7 => {
                        if sps.is_none() {
                            sps = Some(nal.to_vec());
                        }
                        continue;
                    }
                    8 => {
                        if pps.is_none() {
                            pps = Some(nal.to_vec());
                        }
                        continue;
                    }
                    9 => continue, // AUD
                    5 => keyframe = true,
                    _ => {}
                }
            }
            avcc.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            avcc.extend_from_slice(nal);
        }
        if !avcc.is_empty() {
            samples.push(Sample { data: avcc, dts, pts, duration: 3000, keyframe });
        }
    }

    // Compute per-sample durations from adjacent DTS differences.
    let mut last_dur = 3000u32;
    for i in 0..samples.len() {
        if i + 1 < samples.len() {
            let diff = samples[i + 1].dts.saturating_sub(samples[i].dts);
            if diff > 0 && diff < 90_000 * 5 {
                last_dur = diff as u32;
            }
        }
        samples[i].duration = last_dur;
    }

    let codec = if is_hevc {
        match (vps, sps, pps) {
            (Some(v), Some(s), Some(p)) => Some(TrackCodec::H265 {
                vps: v,
                sps: s,
                pps: p,
                width: 1920,
                height: 1080,
            }),
            _ => None,
        }
    } else {
        match (sps, pps) {
            (Some(s), Some(p)) => {
                let (w, h) = parse_h264_sps_dims(&s).unwrap_or((1920, 1080));
                Some(TrackCodec::H264 { sps: s, pps: p, width: w, height: h })
            }
            _ => None,
        }
    };

    Ok(DemuxedTrack { codec, timescale: 90_000, samples })
}

const ADTS_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

fn parse_adts_frames(
    buf: &[u8],
    start_ts_90k: Option<u64>,
    fallback_samples: u64,
    known_rate: Option<u32>,
    out_codec: &mut Option<TrackCodec>,
    out_samples: &mut Vec<Sample>,
    cursor: &mut u64,
) {
    let mut i = 0;
    let mut initialized_cursor = false;
    while i + 7 <= buf.len() {
        if buf[i] != 0xFF || (buf[i + 1] & 0xF6) != 0xF0 {
            i += 1;
            continue;
        }
        let no_crc = (buf[i + 1] & 0x01) != 0;
        let hdr_len = if no_crc { 7 } else { 9 };
        let profile = ((buf[i + 2] >> 6) & 0x03) + 1; // AudioObjectType (LC = 2)
        let sr_idx = ((buf[i + 2] >> 2) & 0x0F) as usize;
        let ch = (((buf[i + 2] & 0x01) << 2) | ((buf[i + 3] >> 6) & 0x03)) as u16;
        let frame_len = ((((buf[i + 3] & 0x03) as usize) << 11)
            | ((buf[i + 4] as usize) << 3)
            | (((buf[i + 5] >> 5) as usize) & 0x07)) as usize;
        if frame_len < hdr_len || i + frame_len > buf.len() {
            break;
        }
        let sr = ADTS_RATES.get(sr_idx).copied().or(known_rate).unwrap_or(48000);
        if out_codec.is_none() {
            let asc0 = (profile << 3) | ((sr_idx as u8) >> 1);
            let asc1 = (((sr_idx as u8) & 1) << 7) | ((ch as u8) << 3);
            *out_codec = Some(TrackCodec::Aac {
                asc: vec![asc0, asc1],
                sample_rate: sr,
                channels: ch.max(1),
            });
        }
        if !initialized_cursor {
            if let Some(ts90) = start_ts_90k {
                let converted = ((ts90 as u128 * sr as u128) / 90_000) as u64;
                *cursor = converted;
            } else if *cursor == 0 {
                *cursor = fallback_samples;
            }
            initialized_cursor = true;
        }
        let payload = buf[i + hdr_len..i + frame_len].to_vec();
        let dts = *cursor;
        *cursor += 1024;
        out_samples.push(Sample { data: payload, dts, pts: dts, duration: 1024, keyframe: true });
        i += frame_len;
    }
}

fn demux_raw_adts(data: &[u8], fallback_samples: u64, known_rate: Option<u32>) -> Result<DemuxedTrack, String> {
    let (off, ts90) = skip_id3(data);
    let mut codec = None;
    let mut samples = Vec::new();
    let mut cursor = fallback_samples;
    parse_adts_frames(&data[off..], ts90, fallback_samples, known_rate, &mut codec, &mut samples, &mut cursor);
    let timescale = match &codec {
        Some(TrackCodec::Aac { sample_rate, .. }) => *sample_rate,
        _ => known_rate.unwrap_or(48000),
    };
    Ok(DemuxedTrack { codec, timescale, samples })
}

fn build_audio_samples(
    pes_list: &[(u8, Vec<u8>)],
    fallback_samples: u64,
    known_rate: Option<u32>,
) -> Result<DemuxedTrack, String> {
    let mut codec = None;
    let mut samples = Vec::new();
    let mut cursor = fallback_samples;
    for (_, pes) in pes_list {
        let Some((pts, dts, body)) = parse_pes(pes) else { continue };
        parse_adts_frames(body, pts.or(dts), fallback_samples, known_rate, &mut codec, &mut samples, &mut cursor);
    }
    let timescale = match &codec {
        Some(TrackCodec::Aac { sample_rate, .. }) => *sample_rate,
        _ => known_rate.unwrap_or(48000),
    };
    Ok(DemuxedTrack { codec, timescale, samples })
}

// ───── Minimal H.264 SPS dimension parser ─────

struct Bits<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> Bits<'a> {
    fn read(&mut self, n: usize) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            let byte = *self.data.get(self.bit / 8)?;
            let b = (byte >> (7 - (self.bit % 8))) & 1;
            v = (v << 1) | (b as u32);
            self.bit += 1;
        }
        Some(v)
    }
    fn ue(&mut self) -> Option<u32> {
        let mut z = 0;
        while self.read(1)? == 0 {
            z += 1;
            if z > 31 {
                return None;
            }
        }
        if z == 0 {
            return Some(0);
        }
        Some(((1u32 << z) - 1) + self.read(z)?)
    }
    fn se(&mut self) -> Option<i32> {
        let v = self.ue()?;
        Some(if v % 2 == 1 { ((v + 1) / 2) as i32 } else { -((v / 2) as i32) })
    }
}

fn rbsp_from_nal(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut i = 1;
    while i < nal.len() {
        if i + 2 < nal.len() && nal[i] == 0 && nal[i + 1] == 0 && nal[i + 2] == 3 {
            out.push(0);
            out.push(0);
            i += 3;
        } else {
            out.push(nal[i]);
            i += 1;
        }
    }
    out
}

fn parse_h264_sps_dims(sps: &[u8]) -> Option<(u32, u32)> {
    let rbsp = rbsp_from_nal(sps);
    let mut b = Bits { data: &rbsp, bit: 0 };
    let profile_idc = b.read(8)?;
    let _constraint = b.read(8)?;
    let _level_idc = b.read(8)?;
    let _sps_id = b.ue()?;
    let mut chroma_format_idc = 1u32;
    if matches!(profile_idc, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        chroma_format_idc = b.ue()?;
        if chroma_format_idc == 3 {
            b.read(1)?;
        }
        let _bit_depth_luma = b.ue()?;
        let _bit_depth_chroma = b.ue()?;
        b.read(1)?;
        if b.read(1)? != 0 {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..count {
                if b.read(1)? != 0 {
                    let size = if i < 6 { 16 } else { 64 };
                    let mut last = 8i32;
                    let mut next = 8i32;
                    for _ in 0..size {
                        if next != 0 {
                            next = (last as i64 + b.se()? as i64).rem_euclid(256) as i32;
                        }
                        last = if next == 0 { last } else { next };
                    }
                }
            }
        }
    }
    let _max_frame_num = b.ue()?;
    let poc_type = b.ue()?;
    if poc_type == 0 {
        let _ = b.ue()?;
    } else if poc_type == 1 {
        b.read(1)?;
        let _ = b.se()?;
        let _ = b.se()?;
        let n = b.ue()?;
        for _ in 0..n.min(256) {
            let _ = b.se()?;
        }
    }
    let _max_ref = b.ue()?;
    b.read(1)?;
    let pic_w_mbs = b.ue()?.checked_add(1)?;
    let pic_h_map_units = b.ue()?.checked_add(1)?;
    let frame_mbs_only = b.read(1)?;
    if frame_mbs_only == 0 {
        b.read(1)?;
    }
    b.read(1)?; // direct_8x8
    let mut crop_l = 0u32;
    let mut crop_r = 0u32;
    let mut crop_t = 0u32;
    let mut crop_b = 0u32;
    if b.read(1)? != 0 {
        crop_l = b.ue()?;
        crop_r = b.ue()?;
        crop_t = b.ue()?;
        crop_b = b.ue()?;
    }
    let sub_w = if chroma_format_idc == 1 || chroma_format_idc == 2 { 2u32 } else { 1u32 };
    let sub_h = if chroma_format_idc == 1 { 2u32 } else { 1u32 };
    let raw_w = pic_w_mbs.checked_mul(16)?;
    let cw = crop_l.checked_add(crop_r)?.checked_mul(sub_w)?;
    let mbs_factor = 2u32.checked_sub(frame_mbs_only)?;
    let raw_h = mbs_factor.checked_mul(pic_h_map_units)?.checked_mul(16)?;
    let ch = crop_t.checked_add(crop_b)?.checked_mul(sub_h)?.checked_mul(mbs_factor)?;
    let w = raw_w.saturating_sub(cw);
    let h = raw_h.saturating_sub(ch);
    (w > 0 && h > 0).then_some((w, h))
}

// ───── fMP4 init and fragment writers ─────

fn make_box(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(content.len() + 8);
    v.extend_from_slice(&((content.len() + 8) as u32).to_be_bytes());
    v.extend_from_slice(kind);
    v.extend_from_slice(content);
    v
}

fn full_box(kind: &[u8; 4], version: u8, flags: u32, rest: &[u8]) -> Vec<u8> {
    let mut c = Vec::with_capacity(4 + rest.len());
    c.push(version);
    c.extend_from_slice(&flags.to_be_bytes()[1..]);
    c.extend_from_slice(rest);
    make_box(kind, &c)
}

/// Builds a single-track fMP4 init (`ftyp` + `moov`) for a demuxed track.
pub(crate) fn build_init(codec: &TrackCodec, timescale: u32) -> Vec<u8> {
    let (is_video, width, height, stsd_entry) = match codec {
        TrackCodec::H264 { sps, pps, width, height } => {
            let mut avcc = Vec::new();
            avcc.push(1);
            avcc.push(*sps.get(1).unwrap_or(&0x64));
            avcc.push(*sps.get(2).unwrap_or(&0x00));
            avcc.push(*sps.get(3).unwrap_or(&0x28));
            avcc.push(0xFF); // 4-byte NAL length
            avcc.push(0xE1); // 1 SPS
            avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
            avcc.extend_from_slice(sps);
            avcc.push(1); // 1 PPS
            avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
            avcc.extend_from_slice(pps);
            let avcc_box = make_box(b"avcC", &avcc);

            let mut avc1 = Vec::new();
            avc1.extend_from_slice(&[0u8; 6]);
            avc1.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
            avc1.extend_from_slice(&[0u8; 16]);
            avc1.extend_from_slice(&(*width as u16).to_be_bytes());
            avc1.extend_from_slice(&(*height as u16).to_be_bytes());
            avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // horiz 72 dpi
            avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // vert 72 dpi
            avc1.extend_from_slice(&0u32.to_be_bytes());
            avc1.extend_from_slice(&1u16.to_be_bytes()); // frame_count
            avc1.extend_from_slice(&[0u8; 32]); // compressorname
            avc1.extend_from_slice(&0x0018u16.to_be_bytes()); // depth
            avc1.extend_from_slice(&(-1i16).to_be_bytes());
            avc1.extend_from_slice(&avcc_box);
            (true, *width, *height, make_box(b"avc1", &avc1))
        }
        TrackCodec::H265 { vps, sps, pps, width, height } => {
            let mut hvcc = Vec::new();
            hvcc.push(1); // configurationVersion
            hvcc.extend_from_slice(&[0x01, 0x60, 0x00, 0x00, 0x00, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00, 0x5D]);
            hvcc.extend_from_slice(&[0xF0, 0x00, 0xFC, 0xFD, 0xF8, 0xF8, 0x00, 0x00, 0x0F]);
            hvcc.push(3); // 3 arrays: VPS, SPS, PPS
            for (ntype, nal) in [(32u8, vps), (33u8, sps), (34u8, pps)] {
                hvcc.push(0x80 | ntype);
                hvcc.extend_from_slice(&1u16.to_be_bytes());
                hvcc.extend_from_slice(&(nal.len() as u16).to_be_bytes());
                hvcc.extend_from_slice(nal);
            }
            let hvcc_box = make_box(b"hvcC", &hvcc);
            let mut hvc1 = Vec::new();
            hvc1.extend_from_slice(&[0u8; 6]);
            hvc1.extend_from_slice(&1u16.to_be_bytes());
            hvc1.extend_from_slice(&[0u8; 16]);
            hvc1.extend_from_slice(&(*width as u16).to_be_bytes());
            hvc1.extend_from_slice(&(*height as u16).to_be_bytes());
            hvc1.extend_from_slice(&0x0048_0000u32.to_be_bytes());
            hvc1.extend_from_slice(&0x0048_0000u32.to_be_bytes());
            hvc1.extend_from_slice(&0u32.to_be_bytes());
            hvc1.extend_from_slice(&1u16.to_be_bytes());
            hvc1.extend_from_slice(&[0u8; 32]);
            hvc1.extend_from_slice(&0x0018u16.to_be_bytes());
            hvc1.extend_from_slice(&(-1i16).to_be_bytes());
            hvc1.extend_from_slice(&hvcc_box);
            (true, *width, *height, make_box(b"hvc1", &hvc1))
        }
        TrackCodec::Aac { asc, sample_rate, channels } => {
            // ES_Descriptor -> DecoderConfigDescriptor -> DecoderSpecificInfo(asc) + SLConfigDescriptor
            let mut dsi = vec![0x05, asc.len() as u8];
            dsi.extend_from_slice(asc);
            let mut dcd = vec![0x04, (13 + dsi.len()) as u8];
            dcd.push(0x40); // MPEG-4 Audio
            dcd.push(0x15); // streamType=audio (5<<2 | 1)
            dcd.extend_from_slice(&[0x00, 0x00, 0x00]); // bufferSizeDB
            dcd.extend_from_slice(&128_000u32.to_be_bytes()); // maxBitrate
            dcd.extend_from_slice(&128_000u32.to_be_bytes()); // avgBitrate
            dcd.extend_from_slice(&dsi);
            let sl = [0x06, 0x01, 0x02];
            let mut es = vec![0x03, (3 + dcd.len() + sl.len()) as u8, 0x00, 0x01, 0x00];
            es.extend_from_slice(&dcd);
            es.extend_from_slice(&sl);
            let esds_box = full_box(b"esds", 0, 0, &es);

            let mut mp4a = Vec::new();
            mp4a.extend_from_slice(&[0u8; 6]);
            mp4a.extend_from_slice(&1u16.to_be_bytes());
            mp4a.extend_from_slice(&[0u8; 8]);
            mp4a.extend_from_slice(&channels.to_be_bytes());
            mp4a.extend_from_slice(&16u16.to_be_bytes()); // sampleSize
            mp4a.extend_from_slice(&[0u8; 4]);
            mp4a.extend_from_slice(&((*sample_rate) << 16).to_be_bytes());
            mp4a.extend_from_slice(&esds_box);
            (false, 0, 0, make_box(b"mp4a", &mp4a))
        }
    };

    // mvhd (v0, 96 bytes body -> 108 bytes box)
    let mut mvhd = Vec::new();
    mvhd.extend_from_slice(&0u32.to_be_bytes()); // creation
    mvhd.extend_from_slice(&0u32.to_be_bytes()); // modification
    mvhd.extend_from_slice(&timescale.to_be_bytes());
    mvhd.extend_from_slice(&0u32.to_be_bytes()); // duration (fragmented)
    mvhd.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    mvhd.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    mvhd.extend_from_slice(&[0u8; 10]);
    // unity matrix
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        mvhd.extend_from_slice(&v.to_be_bytes());
    }
    mvhd.extend_from_slice(&[0u8; 24]);
    mvhd.extend_from_slice(&2u32.to_be_bytes()); // next_track_ID
    let mvhd_box = full_box(b"mvhd", 0, 0, &mvhd);

    // tkhd (v0)
    let mut tkhd = Vec::new();
    tkhd.extend_from_slice(&[0u8; 8]); // creation/mod
    tkhd.extend_from_slice(&1u32.to_be_bytes()); // track_ID
    tkhd.extend_from_slice(&0u32.to_be_bytes()); // reserved
    tkhd.extend_from_slice(&0u32.to_be_bytes()); // duration
    tkhd.extend_from_slice(&[0u8; 8]);
    tkhd.extend_from_slice(&0u16.to_be_bytes()); // layer
    tkhd.extend_from_slice(&0u16.to_be_bytes()); // alt_group
    tkhd.extend_from_slice(&(if is_video { 0u16 } else { 0x0100u16 }).to_be_bytes()); // volume
    tkhd.extend_from_slice(&0u16.to_be_bytes());
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        tkhd.extend_from_slice(&v.to_be_bytes());
    }
    tkhd.extend_from_slice(&(width << 16).to_be_bytes());
    tkhd.extend_from_slice(&(height << 16).to_be_bytes());
    let tkhd_box = full_box(b"tkhd", 0, 3, &tkhd);

    // mdhd (v0)
    let mut mdhd = Vec::new();
    mdhd.extend_from_slice(&[0u8; 8]);
    mdhd.extend_from_slice(&timescale.to_be_bytes());
    mdhd.extend_from_slice(&0u32.to_be_bytes()); // duration
    mdhd.extend_from_slice(&0x55C4u16.to_be_bytes()); // "und"
    mdhd.extend_from_slice(&0u16.to_be_bytes());
    let mdhd_box = full_box(b"mdhd", 0, 0, &mdhd);

    // hdlr
    let mut hdlr = vec![0u8; 4];
    hdlr.extend_from_slice(if is_video { b"vide" } else { b"soun" });
    hdlr.extend_from_slice(&[0u8; 12]);
    hdlr.extend_from_slice(if is_video { b"VideoHandler\0" } else { b"SoundHandler\0" });
    let hdlr_box = full_box(b"hdlr", 0, 0, &hdlr);

    let mhd = if is_video {
        full_box(b"vmhd", 0, 1, &[0u8; 8])
    } else {
        full_box(b"smhd", 0, 0, &[0u8; 4])
    };
    let url_box = full_box(b"url ", 0, 1, &[]);
    let mut dref_c = 1u32.to_be_bytes().to_vec();
    dref_c.extend_from_slice(&url_box);
    let dinf = make_box(b"dinf", &full_box(b"dref", 0, 0, &dref_c));

    let mut stsd_c = 1u32.to_be_bytes().to_vec();
    stsd_c.extend_from_slice(&stsd_entry);
    let stsd = full_box(b"stsd", 0, 0, &stsd_c);
    let empty4 = [0u8; 4];
    let stts = full_box(b"stts", 0, 0, &empty4);
    let stsc = full_box(b"stsc", 0, 0, &empty4);
    let stsz = full_box(b"stsz", 0, 0, &[0u8; 8]);
    let stco = full_box(b"stco", 0, 0, &empty4);
    let stbl = make_box(b"stbl", &[stsd, stts, stsc, stsz, stco].concat());
    let minf = make_box(b"minf", &[mhd, dinf, stbl].concat());
    let mdia = make_box(b"mdia", &[mdhd_box, hdlr_box, minf].concat());
    let trak = make_box(b"trak", &[tkhd_box, mdia].concat());

    // mvex -> trex
    let mut trex = Vec::new();
    trex.extend_from_slice(&1u32.to_be_bytes());
    trex.extend_from_slice(&1u32.to_be_bytes()); // default_sample_description_index
    trex.extend_from_slice(&0u32.to_be_bytes());
    trex.extend_from_slice(&0u32.to_be_bytes());
    trex.extend_from_slice(&0u32.to_be_bytes());
    let mvex = make_box(b"mvex", &full_box(b"trex", 0, 0, &trex));

    let moov = make_box(b"moov", &[mvhd_box, trak, mvex].concat());
    let ftyp = make_box(b"ftyp", b"isom\0\0\x02\0isomiso6mp41");
    [ftyp, moov].concat()
}

/// Builds one fMP4 `moof` + `mdat` fragment from samples.
pub(crate) fn build_fragment(track_id: u32, seq: u32, base_dts: u64, samples: &[Sample], is_video: bool) -> Vec<u8> {
    if samples.is_empty() {
        return Vec::new();
    }
    let mfhd = full_box(b"mfhd", 0, 0, &seq.to_be_bytes());
    // default-base-is-moof (0x020000)
    let tfhd = full_box(b"tfhd", 0, 0x020000, &track_id.to_be_bytes());
    let tfdt = full_box(b"tfdt", 1, 0, &base_dts.to_be_bytes());

    let has_cts = is_video && samples.iter().any(|s| s.pts != s.dts);
    // flags: 0x001 data_offset | 0x100 duration | 0x200 size | (0x400 flags if video) | (0x800 cts if has_cts)
    let mut trun_flags: u32 = 0x0001 | 0x0100 | 0x0200;
    if is_video {
        trun_flags |= 0x0400;
    }
    if has_cts {
        trun_flags |= 0x0800;
    }
    let mut trun_body = Vec::with_capacity(8 + samples.len() * 16);
    trun_body.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    let data_offset_pos_in_body = trun_body.len();
    trun_body.extend_from_slice(&0i32.to_be_bytes()); // placeholder for data_offset
    let mut mdat_payload = Vec::new();
    for s in samples {
        trun_body.extend_from_slice(&s.duration.to_be_bytes());
        trun_body.extend_from_slice(&(s.data.len() as u32).to_be_bytes());
        if is_video {
            // sync sample = 0x0200_0000, non-sync = 0x0101_0000
            let sf: u32 = if s.keyframe { 0x0200_0000 } else { 0x0101_0000 };
            trun_body.extend_from_slice(&sf.to_be_bytes());
        }
        if has_cts {
            let cts = (s.pts as i64 - s.dts as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            trun_body.extend_from_slice(&cts.to_be_bytes());
        }
        mdat_payload.extend_from_slice(&s.data);
    }
    let trun = full_box(b"trun", if has_cts { 1 } else { 0 }, trun_flags, &trun_body);
    let traf = make_box(b"traf", &[tfhd, tfdt, trun].concat());
    let mut moof = make_box(b"moof", &[mfhd, traf].concat());
    // Patch data_offset = moof.len() + 8 (mdat header).
    let data_offset = (moof.len() + 8) as i32;
    let trun_in_moof = moof.len() - (trun_body.len() + 12);
    let off_at = trun_in_moof + 12 + data_offset_pos_in_body;
    moof[off_at..off_at + 4].copy_from_slice(&data_offset.to_be_bytes());
    let mdat = make_box(b"mdat", &mdat_payload);
    [moof, mdat].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adts_and_init_round_trip() {
        // Minimal 7-byte ADTS header (AAC-LC, 48kHz idx=3, 2ch, frame len 11 -> 4 payload bytes)
        let mut adts = vec![0xFF, 0xF1, 0x4C, 0x80, 0x01, 0x7F, 0xFC, 1, 2, 3, 4];
        adts.extend_from_slice(&[0xFF, 0xF1, 0x4C, 0x80, 0x01, 0x7F, 0xFC, 5, 6, 7, 8]);
        assert!(is_adts(&adts));
        let t = demux_segment(&adts, false, 0, None).unwrap();
        assert_eq!(t.timescale, 48000);
        assert_eq!(t.samples.len(), 2);
        let init = build_init(t.codec.as_ref().unwrap(), t.timescale);
        let frag = build_fragment(1, 1, 0, &t.samples, false);
        assert!(crate::mp4::describe(&init).unwrap().starts_with("ftyp moov[trak1]"));
        assert_eq!(crate::mp4::describe(&frag).unwrap(), "moof(1,t1) mdat");
    }
}
