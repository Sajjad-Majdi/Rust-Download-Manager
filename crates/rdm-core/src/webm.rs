//! Minimal EBML / WebM reader and two-track muxer.
//!
//! Supports:
//! 1. Streaming DASH WebM (merge video + audio init segments, rewrite track
//!    numbers and optional period timecode offsets on each Cluster piece).
//! 2. Whole-file two-track WebM muxing (direct WebM video + Opus/WebM audio
//!    joined into one playable `.webm`).

use std::io::Write;
use std::path::Path;

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_INFO: u32 = 0x1549_A966;
const ID_TIMECODE_SCALE: u32 = 0x2AD7_B1;
const ID_DURATION: u32 = 0x4489;
const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_TRACK_ENTRY: u32 = 0xAE;
const ID_TRACK_NUMBER: u32 = 0xD7;
const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_TIMECODE: u32 = 0xE7;
const ID_SIMPLE_BLOCK: u32 = 0xA3;
const ID_BLOCK_GROUP: u32 = 0xA0;
const ID_BLOCK: u32 = 0xA1;

/// Reads an EBML element ID (keeps marker bit), returning `(id, bytes_read)`.
fn read_id(d: &[u8]) -> Option<(u32, usize)> {
    let first = *d.first()?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 4 || d.len() < len {
        return None;
    }
    let mut id = 0u32;
    for &b in &d[..len] {
        id = (id << 8) | (b as u32);
    }
    Some((id, len))
}

/// Reads an EBML VINT data size (clears marker bit). Returns `(Some(size), len)` or `(None, len)` for unknown size.
fn read_size(d: &[u8]) -> Option<(Option<u64>, usize)> {
    let first = *d.first()?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || d.len() < len {
        return None;
    }
    let mask = if len >= 8 { 0u8 } else { 0xFFu8 >> len };
    let mut val = (first & mask) as u64;
    let mut all_ones = (first & mask) == mask;
    for &b in &d[1..len] {
        val = (val << 8) | (b as u64);
        if b != 0xFF {
            all_ones = false;
        }
    }
    Some(((!all_ones).then_some(val), len))
}

fn write_id(out: &mut Vec<u8>, id: u32) {
    if id <= 0xFF {
        out.push(id as u8);
    } else if id <= 0xFFFF {
        out.extend_from_slice(&(id as u16).to_be_bytes());
    } else if id <= 0xFF_FFFF {
        let b = id.to_be_bytes();
        out.extend_from_slice(&b[1..]);
    } else {
        out.extend_from_slice(&id.to_be_bytes());
    }
}

fn write_size(out: &mut Vec<u8>, size: u64) {
    if size < 0x7F {
        out.push(0x80 | (size as u8));
    } else if size < 0x3FFF {
        let v = 0x4000u16 | (size as u16);
        out.extend_from_slice(&v.to_be_bytes());
    } else if size < 0x1F_FFFF {
        let v = 0x20_0000u32 | (size as u32);
        out.extend_from_slice(&v.to_be_bytes()[1..]);
    } else if size < 0x0FFF_FFFF {
        let v = 0x1000_0000u32 | (size as u32);
        out.extend_from_slice(&v.to_be_bytes());
    } else {
        let v = 0x0100_0000_0000_0000u64 | size;
        out.extend_from_slice(&v.to_be_bytes());
    }
}

fn write_uint(out: &mut Vec<u8>, id: u32, val: u64) {
    let bytes = val.to_be_bytes();
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(7);
    let slice = &bytes[start..];
    write_id(out, id);
    write_size(out, slice.len() as u64);
    out.extend_from_slice(slice);
}

fn read_uint(d: &[u8]) -> u64 {
    let mut v = 0u64;
    for &b in d.iter().take(8) {
        v = (v << 8) | (b as u64);
    }
    v
}

fn make_elem(id: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 12);
    write_id(&mut out, id);
    write_size(&mut out, body.len() as u64);
    out.extend_from_slice(body);
    out
}

/// Iterates EBML child elements inside `slice`.
fn iter_elems(slice: &[u8]) -> Vec<(u32, usize, usize, usize)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < slice.len() {
        let Some((id, id_len)) = read_id(&slice[at..]) else { break };
        let Some((sz, sz_len)) = read_size(&slice[at + id_len..]) else { break };
        let body = at + id_len + sz_len;
        let end = match sz {
            Some(s) => (body as u64).saturating_add(s).min(slice.len() as u64) as usize,
            None => slice.len(),
        };
        out.push((id, at, body, end));
        if end <= at {
            break;
        }
        at = end;
    }
    out
}

/// Extracts `(timecode_scale, duration_ms, first_track_entry_body)` from a WebM file/init.
fn extract_track(data: &[u8]) -> Result<(u64, Option<f64>, Vec<u8>), String> {
    let mut scale = 1_000_000u64;
    let mut dur_raw: Option<f64> = None;
    let mut track = None;
    for (id, _, body, end) in iter_elems(data) {
        if id == ID_SEGMENT {
            for (cid, _, cbody, cend) in iter_elems(&data[body..end]) {
                let cslice = &data[body + cbody..body + cend];
                if cid == ID_INFO {
                    for (iid, _, ibody, iend) in iter_elems(cslice) {
                        if iid == ID_TIMECODE_SCALE {
                            let s = read_uint(&cslice[ibody..iend]);
                            if s > 0 {
                                scale = s;
                            }
                        } else if iid == ID_DURATION {
                            let sl = &cslice[ibody..iend];
                            if sl.len() == 4 {
                                dur_raw = Some(f32::from_be_bytes(sl.try_into().unwrap()) as f64);
                            } else if sl.len() == 8 {
                                dur_raw = Some(f64::from_be_bytes(sl.try_into().unwrap()));
                            }
                        }
                    }
                } else if cid == ID_TRACKS {
                    for (tid, _, tbody, tend) in iter_elems(cslice) {
                        if tid == ID_TRACK_ENTRY && track.is_none() {
                            track = Some(cslice[tbody..tend].to_vec());
                        }
                    }
                } else if cid == ID_CLUSTER {
                    break;
                }
            }
            break;
        }
    }
    let track = track.ok_or_else(|| "WebM track header is missing".to_string())?;
    let dur_ms = dur_raw.map(|d| d * (scale as f64) / 1_000_000.0);
    Ok((scale, dur_ms, track))
}

/// Rewrites `TrackNumber` (`0xD7`) inside a `TrackEntry` body to `num`.
fn retrack_entry(entry_body: &[u8], num: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(entry_body.len() + 4);
    let mut replaced = false;
    for (id, start, _body, end) in iter_elems(entry_body) {
        if id == ID_TRACK_NUMBER {
            write_uint(&mut out, ID_TRACK_NUMBER, num);
            replaced = true;
        } else {
            out.extend_from_slice(&entry_body[start..end]);
        }
    }
    if !replaced {
        write_uint(&mut out, ID_TRACK_NUMBER, num);
    }
    make_elem(ID_TRACK_ENTRY, &out)
}

/// Standard WebM EBML header + unknown-size Segment header + Info + Tracks(1=video, 2=audio).
/// Returns `(header_bytes, video_timecode_scale, audio_timecode_scale)`.
pub(crate) fn merge_inits(video: &[u8], audio: &[u8]) -> Result<(Vec<u8>, u64, u64), String> {
    merge_inits_with_duration(video, audio, None)
}

pub(crate) fn merge_inits_with_duration(
    video: &[u8],
    audio: &[u8],
    fallback_dur_ms: Option<f64>,
) -> Result<(Vec<u8>, u64, u64), String> {
    let (v_scale, v_dur, v_track) = extract_track(video)?;
    let (a_scale, a_dur, a_track) = extract_track(audio)?;
    let dur_ms = match (v_dur, a_dur) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
    .or(fallback_dur_ms);
    let hdr = build_header(&v_track, &a_track, dur_ms);
    Ok((hdr, v_scale, a_scale))
}

fn build_header(v_track: &[u8], a_track: &[u8], duration_ms: Option<f64>) -> Vec<u8> {
    let mut ebml_body = Vec::new();
    write_uint(&mut ebml_body, 0x4286, 1); // EBMLVersion
    write_uint(&mut ebml_body, 0x42F7, 1); // EBMLReadVersion
    write_uint(&mut ebml_body, 0x42F2, 4); // EBMLMaxIDLength
    write_uint(&mut ebml_body, 0x42F3, 8); // EBMLMaxSizeLength
    ebml_body.extend_from_slice(&make_elem(0x4282, b"webm")); // DocType
    write_uint(&mut ebml_body, 0x4287, 4); // DocTypeVersion
    write_uint(&mut ebml_body, 0x4285, 2); // DocTypeReadVersion
    let ebml = make_elem(ID_EBML, &ebml_body);

    let mut info_body = Vec::new();
    write_uint(&mut info_body, ID_TIMECODE_SCALE, 1_000_000); // 1 ms
    if let Some(d) = duration_ms.filter(|d| d.is_finite() && *d > 0.0) {
        info_body.extend_from_slice(&make_elem(ID_DURATION, &d.to_be_bytes()));
    }
    info_body.extend_from_slice(&make_elem(0x4D80, b"RDM"));
    info_body.extend_from_slice(&make_elem(0x5741, b"RDM"));
    let info = make_elem(ID_INFO, &info_body);

    let mut tracks_body = Vec::new();
    tracks_body.extend_from_slice(&retrack_entry(v_track, 1));
    tracks_body.extend_from_slice(&retrack_entry(a_track, 2));
    let tracks = make_elem(ID_TRACKS, &tracks_body);

    let mut out = Vec::with_capacity(ebml.len() + info.len() + tracks.len() + 16);
    out.extend_from_slice(&ebml);
    // Segment with unknown size (0x01FFFFFFFFFFFFFF) so streaming & muxing work cleanly.
    write_id(&mut out, ID_SEGMENT);
    out.extend_from_slice(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    out.extend_from_slice(&info);
    out.extend_from_slice(&tracks);
    out
}

/// Rewrites a WebM block's leading track-number VINT to `track_num` (1..=126).
fn rewrite_block_track(block: &[u8], track_num: u8) -> Option<Vec<u8>> {
    let (_, vint_len) = read_size(block)?;
    let mut out = Vec::with_capacity(block.len());
    out.push(0x80 | track_num);
    out.extend_from_slice(&block[vint_len..]);
    Some(out)
}

/// Rewrites every Cluster inside `data` so its blocks carry `track_num` (1 or 2)
/// and its cluster timecode is scaled to 1 ms ticks + `offset_ms`.
pub(crate) fn fix_clusters(data: &[u8], track_num: u8, src_scale: u64, offset_ms: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(data.len());
    for (id, _start, body, end) in iter_elems(data) {
        if id != ID_CLUSTER {
            continue;
        }
        let cslice = &data[body..end];
        let mut cbody = Vec::with_capacity(cslice.len());
        let mut saw_tc = false;
        for (cid, cstart, sub_body, sub_end) in iter_elems(cslice) {
            match cid {
                ID_TIMECODE => {
                    let raw = read_uint(&cslice[sub_body..sub_end]);
                    let scaled = ((raw as u128 * src_scale as u128) / 1_000_000).min(u64::MAX as u128) as u64;
                    let ms = scaled.saturating_add(offset_ms);
                    write_uint(&mut cbody, ID_TIMECODE, ms);
                    saw_tc = true;
                }
                ID_SIMPLE_BLOCK => {
                    if let Some(nb) = rewrite_block_track(&cslice[sub_body..sub_end], track_num) {
                        cbody.extend_from_slice(&make_elem(ID_SIMPLE_BLOCK, &nb));
                    }
                }
                ID_BLOCK_GROUP => {
                    let gslice = &cslice[sub_body..sub_end];
                    let mut gbody = Vec::with_capacity(gslice.len());
                    for (gid, gstart, gb, ge) in iter_elems(gslice) {
                        if gid == ID_BLOCK {
                            if let Some(nb) = rewrite_block_track(&gslice[gb..ge], track_num) {
                                gbody.extend_from_slice(&make_elem(ID_BLOCK, &nb));
                            }
                        } else {
                            gbody.extend_from_slice(&gslice[gstart..ge]);
                        }
                    }
                    cbody.extend_from_slice(&make_elem(ID_BLOCK_GROUP, &gbody));
                }
                _ => cbody.extend_from_slice(&cslice[cstart..sub_end]),
            }
        }
        if !saw_tc {
            let mut tc = Vec::new();
            write_uint(&mut tc, ID_TIMECODE, offset_ms);
            tc.extend_from_slice(&cbody);
            cbody = tc;
        }
        out.extend_from_slice(&make_elem(ID_CLUSTER, &cbody));
    }
    Ok(out)
}

/// True if the bytes look like EBML/WebM/Matroska (`1A 45 DF A3`).
pub(crate) fn is_ebml(data: &[u8]) -> bool {
    data.len() >= 4 && data[..4] == [0x1A, 0x45, 0xDF, 0xA3]
}

struct ParsedCluster {
    timecode_ms: u64,
    bytes: Vec<u8>,
}

fn extract_clusters(data: &[u8], track_num: u8, src_scale: u64) -> Vec<ParsedCluster> {
    let mut out = Vec::new();
    for (id, _, body, end) in iter_elems(data) {
        if id == ID_SEGMENT {
            let seg = &data[body..end];
            for (cid, cstart, cbody, cend) in iter_elems(seg) {
                if cid == ID_CLUSTER {
                    let cslice = &seg[cbody..cend];
                    let tc_raw = iter_elems(cslice)
                        .into_iter()
                        .find(|(eid, _, _, _)| *eid == ID_TIMECODE)
                        .map(|(_, _, b, e)| read_uint(&cslice[b..e]))
                        .unwrap_or(0);
                    let tc_ms = ((tc_raw as u128 * src_scale as u128) / 1_000_000) as u64;
                    if let Ok(fixed) = fix_clusters(&seg[cstart..cend], track_num, src_scale, 0)
                        && !fixed.is_empty()
                    {
                        out.push(ParsedCluster { timecode_ms: tc_ms, bytes: fixed });
                    }
                }
            }
            break;
        }
    }
    out
}

/// Joins two complete WebM files (video + audio) into one playable `.webm`
/// with clusters interleaved by timestamp.
pub(crate) fn mux_files(video_path: &Path, audio_path: &Path, out_path: &Path) -> Result<u64, String> {
    let v = std::fs::read(video_path).map_err(|e| format!("can't read video file: {e}"))?;
    let a = std::fs::read(audio_path).map_err(|e| format!("can't read audio file: {e}"))?;
    if !is_ebml(&v) || !is_ebml(&a) {
        return Err("one of the files is not a valid WebM container".into());
    }
    let (hdr, v_scale, a_scale) = merge_inits(&v, &a)?;
    let vc = extract_clusters(&v, 1, v_scale);
    let ac = extract_clusters(&a, 2, a_scale);
    if vc.is_empty() || ac.is_empty() {
        return Err("WebM file has no media clusters".into());
    }
    let mut f = std::fs::File::create(out_path).map_err(|e| format!("can't create output file: {e}"))?;
    f.write_all(&hdr).map_err(|e| e.to_string())?;
    let mut written = hdr.len() as u64;
    let mut vi = vc.into_iter().peekable();
    let mut ai = ac.into_iter().peekable();
    loop {
        let take_v = match (vi.peek(), ai.peek()) {
            (Some(v), Some(a)) => v.timecode_ms <= a.timecode_ms,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let chunk = if take_v { vi.next().unwrap().bytes } else { ai.next().unwrap().bytes };
        f.write_all(&chunk).map_err(|e| e.to_string())?;
        written += chunk.len() as u64;
    }
    f.sync_all().map_err(|e| e.to_string())?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_webm(track_num: u64, codec_id: &[u8], tcs: &[u64]) -> Vec<u8> {
        let mut ebml_b = Vec::new();
        ebml_b.extend_from_slice(&make_elem(0x4282, b"webm"));
        let mut te = Vec::new();
        write_uint(&mut te, ID_TRACK_NUMBER, track_num);
        te.extend_from_slice(&make_elem(0x86, codec_id));
        let tracks = make_elem(ID_TRACKS, &make_elem(ID_TRACK_ENTRY, &te));
        let mut info_b = Vec::new();
        write_uint(&mut info_b, ID_TIMECODE_SCALE, 1_000_000);
        let info = make_elem(ID_INFO, &info_b);
        let mut seg = [info, tracks].concat();
        for &tc in tcs {
            let mut cb = Vec::new();
            write_uint(&mut cb, ID_TIMECODE, tc);
            let blk = [0x80 | (track_num as u8), 0x00, 0x00, 0x80, 1, 2, 3];
            cb.extend_from_slice(&make_elem(ID_SIMPLE_BLOCK, &blk));
            seg.extend_from_slice(&make_elem(ID_CLUSTER, &cb));
        }
        [make_elem(ID_EBML, &ebml_b), make_elem(ID_SEGMENT, &seg)].concat()
    }

    #[test]
    fn merges_webm_tracks_and_clusters() {
        let v = fake_webm(1, b"V_VP9", &[0, 2000]);
        let a = fake_webm(1, b"A_OPUS", &[0, 1000, 2000]);
        let (hdr, vs, as_) = merge_inits(&v, &a).unwrap();
        assert_eq!((vs, as_), (1_000_000, 1_000_000));
        assert!(is_ebml(&hdr));
        let ac = extract_clusters(&a, 2, as_);
        assert_eq!(ac.len(), 3);
        assert_eq!(ac[1].timecode_ms, 1000);
    }
}
