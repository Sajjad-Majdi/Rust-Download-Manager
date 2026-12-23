//! Just enough ISO-BMFF (MP4) to join a DASH video track and a DASH audio
//! track into one fragmented MP4: one `moov` with both tracks, then the
//! `moof`+`mdat` pairs of both tracks in time order. No samples are
//! touched; only track numbers, fragment numbers and offsets change.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// A box inside `data`: its type and where it starts and ends.
#[derive(Debug, Clone, Copy)]
struct Bx {
    kind: [u8; 4],
    start: usize,
    /// Where the content starts (after the size and type).
    body: usize,
    end: usize,
}

impl Bx {
    fn is(&self, k: &[u8; 4]) -> bool {
        &self.kind == k
    }
}

fn be32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

fn be64(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(d.get(at..at + 8)?.try_into().ok()?))
}

fn put32(d: &mut [u8], at: usize, v: u32) -> Result<(), String> {
    d.get_mut(at..at + 4).ok_or_else(bad)?.copy_from_slice(&v.to_be_bytes());
    Ok(())
}

fn put64(d: &mut [u8], at: usize, v: u64) -> Result<(), String> {
    d.get_mut(at..at + 8).ok_or_else(bad)?.copy_from_slice(&v.to_be_bytes());
    Ok(())
}

fn bad() -> String {
    "the video pieces are not valid MP4".into()
}

/// The boxes in `d[from..to]`, one level.
fn boxes(d: &[u8], from: usize, to: usize) -> Result<Vec<Bx>, String> {
    let mut out = vec![];
    let mut at = from;
    while at < to {
        if to - at < 8 {
            return Err(bad());
        }
        let size = be32(d, at).ok_or_else(bad)? as u64;
        let kind: [u8; 4] = d[at + 4..at + 8].try_into().unwrap();
        let (size, head) = match size {
            0 => ((to - at) as u64, 8),
            1 => (be64(d, at + 8).ok_or_else(bad)?, 16),
            s => (s, 8),
        };
        if size < head as u64 || size > (to - at) as u64 {
            return Err(bad());
        }
        let end = at + size as usize;
        out.push(Bx { kind, start: at, body: at + head, end });
        at = end;
    }
    Ok(out)
}

fn child(d: &[u8], parent: &Bx, k: &[u8; 4]) -> Result<Option<Bx>, String> {
    Ok(boxes(d, parent.body, parent.end)?.into_iter().find(|b| b.is(k)))
}

/// A box with new content.
fn make(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(content.len() + 8);
    v.extend_from_slice(&((content.len() + 8) as u32).to_be_bytes());
    v.extend_from_slice(kind);
    v.extend_from_slice(content);
    v
}

/// Reads `mdhd` timescale of the first `trak` in an init (`moov`).
pub(crate) fn track_timescale(d: &[u8]) -> Option<u32> {
    let top = boxes(d, 0, d.len()).ok()?;
    let moov = top.iter().find(|b| b.is(b"moov"))?;
    let trak = child(d, moov, b"trak").ok()??;
    let mdia = child(d, &trak, b"mdia").ok()??;
    let mdhd = child(d, &mdia, b"mdhd").ok()??;
    let v = *d.get(mdhd.body)?;
    be32(d, mdhd.body + if v == 1 { 20 } else { 12 })
}

/// `mvhd` timescale.
fn movie_timescale(d: &[u8], mvhd: &Bx) -> Option<u32> {
    let v = *d.get(mvhd.body)?;
    be32(d, mvhd.body + if v == 1 { 20 } else { 12 })
}

/// One track of an init piece (`ftyp`+`moov` with exactly one `trak`).
struct Init<'a> {
    d: &'a [u8],
    ftyp: Option<Bx>,
    mvhd: Bx,
    trak: Bx,
    trex: Option<Bx>,
    mehd: Option<Bx>,
    /// Other `moov` children (`udta`, ...).
    others: Vec<Bx>,
}

fn read_init(d: &[u8]) -> Result<Init<'_>, String> {
    let top = boxes(d, 0, d.len())?;
    let moov = top.iter().find(|b| b.is(b"moov")).ok_or("an init piece has no moov")?;
    let mut mvhd = None;
    let mut traks = vec![];
    let mut trex = None;
    let mut mehd = None;
    let mut others = vec![];
    for b in boxes(d, moov.body, moov.end)? {
        match &b.kind {
            b"mvhd" => mvhd = Some(b),
            b"trak" => traks.push(b),
            b"mvex" => {
                for m in boxes(d, b.body, b.end)? {
                    if m.is(b"trex") {
                        trex = Some(m);
                    } else if m.is(b"mehd") {
                        mehd = Some(m);
                    }
                }
            }
            // Protection info is refused before here; old hints are dropped.
            b"pssh" | b"iods" => {}
            _ => others.push(b),
        }
    }
    if traks.len() != 1 {
        return Err("each DASH track must hold exactly one stream".into());
    }
    Ok(Init {
        d,
        ftyp: top.iter().find(|b| b.is(b"ftyp")).copied(),
        mvhd: mvhd.ok_or("an init piece has no mvhd")?,
        trak: traks[0],
        trex,
        mehd,
        others,
    })
}

/// The `trak` with a new track number and, when the movie timescale
/// changes, its edit list and duration scaled to the new one.
fn retrack(init: &Init, id: u32, scale: Option<(u32, u32)>) -> Result<Vec<u8>, String> {
    let d = init.d;
    let mut t = d[init.trak.start..init.trak.end].to_vec();
    let base = init.trak.start;
    let local = |b: &Bx| Bx { kind: b.kind, start: b.start - base, body: b.body - base, end: b.end - base };
    let trak = local(&init.trak);
    let tkhd = child(&t, &trak, b"tkhd")?.ok_or("a track has no tkhd")?;
    let v = *t.get(tkhd.body).ok_or_else(bad)?;
    put32(&mut t, tkhd.body + if v == 1 { 20 } else { 12 }, id)?;
    if let Some((from, to)) = scale.filter(|(a, b)| a != b && *a != 0) {
        let sc = |x: u64| (x as u128 * to as u128 / from as u128) as u64;
        // tkhd duration
        if v == 1 {
            let at = tkhd.body + 28;
            let x = be64(&t, at).ok_or_else(bad)?;
            if x != u64::MAX {
                put64(&mut t, at, sc(x))?;
            }
        } else {
            let at = tkhd.body + 20;
            let x = be32(&t, at).ok_or_else(bad)?;
            if x != u32::MAX {
                put32(&mut t, at, sc(x as u64) as u32)?;
            }
        }
        // elst segment durations
        if let Some(edts) = child(&t, &trak, b"edts")?
            && let Some(elst) = child(&t, &edts, b"elst")?
        {
            let v = *t.get(elst.body).ok_or_else(bad)?;
            let n = be32(&t, elst.body + 4).ok_or_else(bad)? as usize;
            let step = if v == 1 { 20 } else { 12 };
            let need = n.checked_mul(step).and_then(|x| elst.body.checked_add(8)?.checked_add(x));
            if need.is_none_or(|e| e > elst.end) {
                return Err(bad());
            }
            for i in 0..n {
                let at = elst.body + 8 + i * step;
                if v == 1 {
                    let x = be64(&t, at).ok_or_else(bad)?;
                    put64(&mut t, at, sc(x))?;
                } else {
                    let x = be32(&t, at).ok_or_else(bad)?;
                    put32(&mut t, at, sc(x as u64) as u32)?;
                }
            }
        }
    }
    Ok(t)
}

fn retrex(init: &Init, id: u32) -> Result<Vec<u8>, String> {
    let (mut t, body_off) = match init.trex {
        Some(b) => (init.d[b.start..b.end].to_vec(), b.body - b.start),
        // A missing trex: all defaults zero.
        None => (make(b"trex", &[0u8; 24]), 8),
    };
    put32(&mut t, body_off + 4, id)?;
    if init.trex.is_none() {
        put32(&mut t, body_off + 8, 1)?; // sample description 1
    }
    Ok(t)
}

/// One `ftyp`+`moov` holding the video track (number 1) and the audio
/// track (number 2).
pub(crate) fn merge_inits(video: &[u8], audio: &[u8]) -> Result<Vec<u8>, String> {
    let v = read_init(video)?;
    let a = read_init(audio)?;
    let vts = movie_timescale(video, &v.mvhd).ok_or_else(bad)?;
    let ats = movie_timescale(audio, &a.mvhd).ok_or_else(bad)?;
    let mut moov = vec![];
    let mut mvhd = video[v.mvhd.start..v.mvhd.end].to_vec();
    let n = mvhd.len();
    if n < 100 {
        return Err(bad());
    }
    put32(&mut mvhd, n - 4, 3)?; // next_track_ID
    moov.extend_from_slice(&mvhd);
    moov.extend_from_slice(&retrack(&v, 1, None)?);
    moov.extend_from_slice(&retrack(&a, 2, Some((ats, vts)))?);
    let mut mvex = vec![];
    if let Some(m) = v.mehd {
        mvex.extend_from_slice(&video[m.start..m.end]);
    }
    mvex.extend_from_slice(&retrex(&v, 1)?);
    mvex.extend_from_slice(&retrex(&a, 2)?);
    moov.extend_from_slice(&make(b"mvex", &mvex));
    for o in &v.others {
        moov.extend_from_slice(&video[o.start..o.end]);
    }
    let mut out = vec![];
    match v.ftyp {
        Some(f) => out.extend_from_slice(&video[f.start..f.end]),
        None => out.extend_from_slice(&make(b"ftyp", b"isom\0\0\x02\0isomiso6mp41")),
    }
    out.extend_from_slice(&make(b"moov", &moov));
    Ok(out)
}

/// A media piece made ready for the joined file:
/// - `styp`/`sidx`/`ssix`/`prft` dropped (they describe the old file);
/// - with `track`, every fragment gets that track number; with `seq`,
///   the fragments are numbered from it (the count is returned);
/// - an absolute data offset (`tfhd` base-data-offset) is moved to where
///   the fragment now is. `src_at`: where the piece started in its own
///   file; `out_at`: where it goes in the joined file.
pub(crate) fn fix_fragment(d: &[u8], track: Option<u32>, seq: Option<u32>, src_at: u64, out_at: u64) -> Result<(Vec<u8>, u32), String> {
    fix_fragment_shifted(d, track, seq, src_at, out_at, 0)
}

/// Like [`fix_fragment`], also shifting `tfdt` (`baseMediaDecodeTime`) by
/// `tfdt_offset` ticks (used when concatenating multi-Period DASH).
pub(crate) fn fix_fragment_shifted(
    d: &[u8],
    track: Option<u32>,
    seq: Option<u32>,
    src_at: u64,
    out_at: u64,
    tfdt_offset: u64,
) -> Result<(Vec<u8>, u32), String> {
    let mut out = Vec::with_capacity(d.len());
    let mut n = 0u32;
    for b in boxes(d, 0, d.len())? {
        match &b.kind {
            b"styp" | b"sidx" | b"ssix" | b"prft" => continue,
            b"moof" => {
                let new_at = out_at + out.len() as u64;
                let old_at = src_at + b.start as u64;
                let mut m = d[b.start..b.end].to_vec();
                let mb = Bx { kind: b.kind, start: 0, body: b.body - b.start, end: b.end - b.start };
                for c in boxes(&m.clone(), mb.body, mb.end)? {
                    if c.is(b"mfhd") {
                        if let Some(s) = seq {
                            put32(&mut m, c.body + 4, s + n)?;
                        }
                    } else if c.is(b"traf") {
                        let m_snap = m.clone();
                        if let Some(tfhd) = child(&m_snap, &c, b"tfhd")? {
                            let flags = be32(&m, tfhd.body).ok_or_else(bad)? & 0x00ff_ffff;
                            if let Some(t) = track {
                                put32(&mut m, tfhd.body + 4, t)?;
                            }
                            if flags & 1 != 0 {
                                let old = be64(&m, tfhd.body + 8).ok_or_else(bad)?;
                                let moved = (old as i128 - old_at as i128 + new_at as i128).max(0) as u64;
                                put64(&mut m, tfhd.body + 8, moved)?;
                            }
                        }
                        if tfdt_offset > 0
                            && let Some(tfdt) = child(&m_snap, &c, b"tfdt")?
                        {
                            let ver = *m.get(tfdt.body).ok_or_else(bad)?;
                            if ver == 1 {
                                let old = be64(&m, tfdt.body + 4).ok_or_else(bad)?;
                                put64(&mut m, tfdt.body + 4, old.saturating_add(tfdt_offset))?;
                            } else {
                                let old = be32(&m, tfdt.body + 4).ok_or_else(bad)? as u64;
                                let sum = old.saturating_add(tfdt_offset).min(u32::MAX as u64) as u32;
                                put32(&mut m, tfdt.body + 4, sum)?;
                            }
                        }
                    }
                }
                out.extend_from_slice(&m);
                n += 1;
            }
            _ => out.extend_from_slice(&d[b.start..b.end]),
        }
    }
    Ok((out, n))
}

/// The fragment byte ranges listed by a `sidx` box at the start of `d`
/// (`d` was read from `at` in its file): `(start, length)` each.
pub(crate) fn sidx_ranges(d: &[u8], at: u64) -> Result<Vec<(u64, u64)>, String> {
    let top = boxes(d, 0, d.len())?;
    let s = top.iter().find(|b| b.is(b"sidx")).ok_or("the video index (sidx) is missing")?;
    let v = *d.get(s.body).ok_or_else(bad)?;
    let mut p = s.body + 4 + 8; // version+flags, reference_ID, timescale
    let first_offset;
    if v == 0 {
        p += 4;
        first_offset = be32(d, p).ok_or_else(bad)? as u64;
        p += 4;
    } else {
        p += 8;
        first_offset = be64(d, p).ok_or_else(bad)?;
        p += 8;
    }
    p += 2;
    let count = u16::from_be_bytes(d.get(p..p + 2).ok_or_else(bad)?.try_into().unwrap()) as usize;
    p += 2;
    let mut start = at
        .checked_add(s.end as u64)
        .and_then(|v| v.checked_add(first_offset))
        .ok_or_else(bad)?;
    if count.checked_mul(12).and_then(|n| p.checked_add(n)).is_none_or(|e| e > s.end) {
        return Err(bad());
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let r = be32(d, p + i * 12).ok_or_else(bad)?;
        if r & 0x8000_0000 != 0 {
            return Err("nested video indexes are not supported".into());
        }
        let len = (r & 0x7fff_ffff) as u64;
        out.push((start, len));
        start = start.checked_add(len).ok_or_else(bad)?;
    }
    Ok(out)
}

/// True if the bytes start with an ISO-BMFF box (`ftyp`, `moov`, `styp`, `free`, `mdat`).
pub(crate) fn is_mp4(head: &[u8]) -> bool {
    if head.len() < 8 {
        return false;
    }
    matches!(&head[4..8], b"ftyp" | b"moov" | b"styp" | b"free" | b"wide" | b"mdat")
}

#[derive(Debug, Clone, Copy)]
struct FileBox {
    kind: [u8; 4],
    start: u64,
    end: u64,
}

fn scan_file_boxes(f: &mut File) -> Result<Vec<FileBox>, String> {
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut out = Vec::new();
    let mut at = 0u64;
    let mut hdr = [0u8; 16];
    while at < len {
        if len - at < 8 {
            return Err(bad());
        }
        f.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
        f.read_exact(&mut hdr[..8]).map_err(|e| e.to_string())?;
        let sz32 = u32::from_be_bytes(hdr[0..4].try_into().unwrap()) as u64;
        let kind: [u8; 4] = hdr[4..8].try_into().unwrap();
        let (size, head) = match sz32 {
            0 => (len - at, 8u64),
            1 => {
                if len - at < 16 {
                    return Err(bad());
                }
                f.read_exact(&mut hdr[8..16]).map_err(|e| e.to_string())?;
                (u64::from_be_bytes(hdr[8..16].try_into().unwrap()), 16u64)
            }
            s => (s, 8u64),
        };
        if size < head || size > len - at {
            return Err(bad());
        }
        out.push(FileBox { kind, start: at, end: at + size });
        at += size;
    }
    Ok(out)
}

fn read_box(f: &mut File, b: FileBox) -> Result<Vec<u8>, String> {
    let n = (b.end - b.start) as usize;
    let mut buf = vec![0u8; n];
    f.seek(SeekFrom::Start(b.start)).map_err(|e| e.to_string())?;
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

fn copy_range(src: &mut File, start: u64, len: u64, dst: &mut File) -> Result<(), String> {
    src.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    let mut left = len;
    let mut buf = vec![0u8; 256 * 1024];
    while left > 0 {
        let take = (left as usize).min(buf.len());
        let n = src.read(&mut buf[..take]).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("unexpected end of media file".into());
        }
        dst.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        left -= n as u64;
    }
    Ok(())
}

/// Reads `tfdt` `baseMediaDecodeTime` from a `moof` box, or 0 if absent.
fn moof_tfdt(d: &[u8]) -> u64 {
    let Ok(top) = boxes(d, 0, d.len()) else { return 0 };
    let Some(moof) = top.first() else { return 0 };
    let Ok(kids) = boxes(d, moof.body, moof.end) else { return 0 };
    for c in kids {
        if c.is(b"traf")
            && let Ok(Some(tfdt)) = child(d, &c, b"tfdt")
            && let Some(&v) = d.get(tfdt.body)
        {
            if v == 1 {
                return be64(d, tfdt.body + 4).unwrap_or(0);
            } else {
                return be32(d, tfdt.body + 4).unwrap_or(0) as u64;
            }
        }
    }
    0
}

/// Joins two complete MP4/M4A files (video + audio) into one playable MP4.
/// Supports both fragmented MP4 (e.g. DASH / YouTube adaptive) and standard
/// non-fragmented MP4 (`moov` with `stco`/`co64` + `mdat`).
pub(crate) fn mux_files(video_path: &Path, audio_path: &Path, out_path: &Path) -> Result<u64, String> {
    let mut vf = File::open(video_path).map_err(|e| format!("can't open video file: {e}"))?;
    let mut af = File::open(audio_path).map_err(|e| format!("can't open audio file: {e}"))?;
    let v_boxes = scan_file_boxes(&mut vf)?;
    let a_boxes = scan_file_boxes(&mut af)?;
    let v_frag = v_boxes.iter().any(|b| &b.kind == b"moof");
    let a_frag = a_boxes.iter().any(|b| &b.kind == b"moof");
    if v_frag && a_frag {
        mux_fragmented(&mut vf, &v_boxes, &mut af, &a_boxes, out_path)
    } else if !v_frag && !a_frag {
        mux_non_fragmented(&mut vf, &v_boxes, &mut af, &a_boxes, out_path)
    } else {
        Err("cannot join a fragmented MP4 track with a non-fragmented MP4 track".into())
    }
}

fn collect_frags(f: &mut File, list: &[FileBox], timescale: u32) -> Result<Vec<(f64, u64, u64)>, String> {
    let mut out = Vec::new();
    let ts = timescale.max(1) as f64;
    let mut i = 0;
    while i < list.len() {
        if &list[i].kind == b"moof" {
            let start = list[i].start;
            let moof = read_box(f, list[i])?;
            let t = moof_tfdt(&moof) as f64 / ts;
            let mut end = list[i].end;
            if let Some(next) = list.get(i + 1)
                && &next.kind == b"mdat"
            {
                end = next.end;
                i += 1;
            }
            out.push((t, start, end));
        }
        i += 1;
    }
    Ok(out)
}

fn mux_fragmented(
    vf: &mut File,
    v_boxes: &[FileBox],
    af: &mut File,
    a_boxes: &[FileBox],
    out_path: &Path,
) -> Result<u64, String> {
    let read_init_bytes = |f: &mut File, list: &[FileBox]| -> Result<Vec<u8>, String> {
        let mut init = Vec::new();
        if let Some(&ftyp) = list.iter().find(|b| &b.kind == b"ftyp") {
            init.extend_from_slice(&read_box(f, ftyp)?);
        }
        let moov = *list.iter().find(|b| &b.kind == b"moov").ok_or("MP4 is missing moov")?;
        init.extend_from_slice(&read_box(f, moov)?);
        Ok(init)
    };
    let v_init = read_init_bytes(vf, v_boxes)?;
    let a_init = read_init_bytes(af, a_boxes)?;
    let v_ts = track_timescale(&v_init).unwrap_or(1000);
    let a_ts = track_timescale(&a_init).unwrap_or(48_000);
    let merged = merge_inits(&v_init, &a_init)?;

    let v_frags = collect_frags(vf, v_boxes, v_ts)?;
    let a_frags = collect_frags(af, a_boxes, a_ts)?;
    if v_frags.is_empty() || a_frags.is_empty() {
        return Err("MP4 has no media fragments".into());
    }

    let mut out = File::create(out_path).map_err(|e| format!("can't create output file: {e}"))?;
    out.write_all(&merged).map_err(|e| e.to_string())?;
    let mut offset = merged.len() as u64;
    let mut seq = 1u32;
    let mut vi = v_frags.into_iter().peekable();
    let mut ai = a_frags.into_iter().peekable();
    loop {
        let take_v = match (vi.peek(), ai.peek()) {
            (Some(v), Some(a)) => v.0 <= a.0,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let (src_f, (_, start, end), track) = if take_v {
            (&mut *vf, vi.next().unwrap(), 1u32)
        } else {
            (&mut *af, ai.next().unwrap(), 2u32)
        };
        let mut raw = vec![0u8; (end - start) as usize];
        src_f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        src_f.read_exact(&mut raw).map_err(|e| e.to_string())?;
        let (fixed, n) = fix_fragment(&raw, Some(track), Some(seq), start, offset)?;
        seq += n;
        out.write_all(&fixed).map_err(|e| e.to_string())?;
        offset += fixed.len() as u64;
    }
    out.sync_all().map_err(|e| e.to_string())?;
    Ok(offset)
}

fn mvhd_duration(d: &[u8], mvhd: &Bx) -> Option<u64> {
    let v = *d.get(mvhd.body)?;
    if v == 1 {
        be64(d, mvhd.body + 24)
    } else {
        be32(d, mvhd.body + 16).map(|x| x as u64)
    }
}

fn set_mvhd_duration(mvhd: &mut [u8], body_off: usize, dur: u64) -> Result<(), String> {
    let v = *mvhd.get(body_off).ok_or_else(bad)?;
    if v == 1 {
        put64(mvhd, body_off + 24, dur)
    } else {
        put32(mvhd, body_off + 16, dur.min(u32::MAX as u64) as u32)
    }
}

/// Rewrites `stco` / `co64` chunk offsets inside a `trak` box using `(old_start, old_end, new_start)` mdat mappings.
/// Upgrades `stco` -> `co64` automatically when `force_co64` is true.
fn remap_trak_offsets(trak: &[u8], map: &[(u64, u64, u64)], force_co64: bool) -> Result<Vec<u8>, String> {
    let map_off = |old: u64| -> Result<u64, String> {
        for &(os, oe, ns) in map {
            if old >= os && old <= oe {
                return Ok(ns + (old - os));
            }
        }
        // Fallback: shift by first mdat delta.
        let &(os, _, ns) = map.first().ok_or("MP4 is missing mdat")?;
        Ok((old as i128 - os as i128 + ns as i128).max(0) as u64)
    };
    fn rewrite_container(d: &[u8], b: Bx, map_off: &dyn Fn(u64) -> Result<u64, String>, force_co64: bool) -> Result<Vec<u8>, String> {
        let mut inner = Vec::new();
        for c in boxes(d, b.body, b.end)? {
            match &c.kind {
                b"mdia" | b"minf" | b"stbl" => {
                    inner.extend_from_slice(&rewrite_container(d, c, map_off, force_co64)?);
                }
                b"stco" => {
                    let count = be32(d, c.body + 4).ok_or_else(bad)? as usize;
                    if count.checked_mul(4).and_then(|n| c.body.checked_add(8)?.checked_add(n)).is_none_or(|e| e > c.end) {
                        return Err(bad());
                    }
                    let mut offs = Vec::with_capacity(count);
                    for i in 0..count {
                        let old = be32(d, c.body + 8 + i * 4).ok_or_else(bad)? as u64;
                        offs.push(map_off(old)?);
                    }
                    let need64 = force_co64 || offs.iter().any(|&o| o > u32::MAX as u64);
                    let mut body = vec![0u8; 4]; // version+flags
                    body.extend_from_slice(&(count as u32).to_be_bytes());
                    if need64 {
                        for o in offs {
                            body.extend_from_slice(&o.to_be_bytes());
                        }
                        inner.extend_from_slice(&make(b"co64", &body));
                    } else {
                        for o in offs {
                            body.extend_from_slice(&(o as u32).to_be_bytes());
                        }
                        inner.extend_from_slice(&make(b"stco", &body));
                    }
                }
                b"co64" => {
                    let count = be32(d, c.body + 4).ok_or_else(bad)? as usize;
                    if count.checked_mul(8).and_then(|n| c.body.checked_add(8)?.checked_add(n)).is_none_or(|e| e > c.end) {
                        return Err(bad());
                    }
                    let mut body = vec![0u8; 4];
                    body.extend_from_slice(&(count as u32).to_be_bytes());
                    for i in 0..count {
                        let old = be64(d, c.body + 8 + i * 8).ok_or_else(bad)?;
                        body.extend_from_slice(&map_off(old)?.to_be_bytes());
                    }
                    inner.extend_from_slice(&make(b"co64", &body));
                }
                _ => inner.extend_from_slice(&d[c.start..c.end]),
            }
        }
        Ok(make(&b.kind, &inner))
    }
    let top = boxes(trak, 0, trak.len())?;
    let tb = *top.first().ok_or_else(bad)?;
    rewrite_container(trak, tb, &map_off, force_co64)
}

fn mux_non_fragmented(
    vf: &mut File,
    v_boxes: &[FileBox],
    af: &mut File,
    a_boxes: &[FileBox],
    out_path: &Path,
) -> Result<u64, String> {
    let v_ftyp = match v_boxes.iter().find(|b| &b.kind == b"ftyp") {
        Some(&b) => read_box(vf, b)?,
        None => make(b"ftyp", b"isom\0\0\x02\0isomiso2avc1mp41"),
    };
    let v_moov_box = *v_boxes.iter().find(|b| &b.kind == b"moov").ok_or("video MP4 has no moov")?;
    let a_moov_box = *a_boxes.iter().find(|b| &b.kind == b"moov").ok_or("audio MP4 has no moov")?;
    let v_moov_raw = read_box(vf, v_moov_box)?;
    let a_moov_raw = read_box(af, a_moov_box)?;
    let v_mdats: Vec<FileBox> = v_boxes.iter().copied().filter(|b| &b.kind == b"mdat").collect();
    let a_mdats: Vec<FileBox> = a_boxes.iter().copied().filter(|b| &b.kind == b"mdat").collect();
    if v_mdats.is_empty() || a_mdats.is_empty() {
        return Err("MP4 is missing mdat media payload".into());
    }

    let v_init = read_init(&v_moov_raw)?;
    let a_init = read_init(&a_moov_raw)?;
    let vts = movie_timescale(&v_moov_raw, &v_init.mvhd).ok_or_else(bad)?;
    let ats = movie_timescale(&a_moov_raw, &a_init.mvhd).ok_or_else(bad)?;
    let vdur = mvhd_duration(&v_moov_raw, &v_init.mvhd).unwrap_or(0);
    let adur_raw = mvhd_duration(&a_moov_raw, &a_init.mvhd).unwrap_or(0);
    let adur = if ats > 0 { (adur_raw as u128 * vts as u128 / ats as u128) as u64 } else { 0 };

    let mut mvhd = v_moov_raw[v_init.mvhd.start..v_init.mvhd.end].to_vec();
    let mvhd_body_off = v_init.mvhd.body - v_init.mvhd.start;
    set_mvhd_duration(&mut mvhd, mvhd_body_off, vdur.max(adur))?;
    let mlen = mvhd.len();
    if mlen < 100 {
        return Err(bad());
    }
    put32(&mut mvhd, mlen - 4, 3)?;

    let v_trak_base = retrack(&v_init, 1, None)?;
    let a_trak_base = retrack(&a_init, 2, Some((ats, vts)))?;
    let mut others = Vec::new();
    for o in &v_init.others {
        others.extend_from_slice(&v_moov_raw[o.start..o.end]);
    }

    let total_mdat_bytes: u64 = v_mdats.iter().chain(a_mdats.iter()).map(|m| m.end - m.start).sum();
    let force_co64 = (v_ftyp.len() as u64 + v_moov_raw.len() as u64 + a_moov_raw.len() as u64 + total_mdat_bytes) > (u32::MAX as u64 - 65536);

    // Build once with zero map to measure exact final moov length, then patch with exact output offsets.
    let dummy_v: Vec<(u64, u64, u64)> = v_mdats.iter().map(|m| (m.start, m.end, 0)).collect();
    let dummy_a: Vec<(u64, u64, u64)> = a_mdats.iter().map(|m| (m.start, m.end, 0)).collect();
    let probe_v = remap_trak_offsets(&v_trak_base, &dummy_v, force_co64)?;
    let probe_a = remap_trak_offsets(&a_trak_base, &dummy_a, force_co64)?;
    let moov_len = 8 + mvhd.len() + probe_v.len() + probe_a.len() + others.len();
    let mut cursor = (v_ftyp.len() + moov_len) as u64;

    let mut v_map = Vec::with_capacity(v_mdats.len());
    for m in &v_mdats {
        v_map.push((m.start, m.end, cursor));
        cursor += m.end - m.start;
    }
    let mut a_map = Vec::with_capacity(a_mdats.len());
    for m in &a_mdats {
        a_map.push((m.start, m.end, cursor));
        cursor += m.end - m.start;
    }

    let final_v = remap_trak_offsets(&v_trak_base, &v_map, force_co64)?;
    let final_a = remap_trak_offsets(&a_trak_base, &a_map, force_co64)?;
    let mut moov_body = Vec::with_capacity(moov_len);
    moov_body.extend_from_slice(&mvhd);
    moov_body.extend_from_slice(&final_v);
    moov_body.extend_from_slice(&final_a);
    moov_body.extend_from_slice(&others);
    let moov = make(b"moov", &moov_body);
    if moov.len() != moov_len {
        return Err("internal error: MP4 header size changed during offset patch".into());
    }

    let mut out = File::create(out_path).map_err(|e| format!("can't create output file: {e}"))?;
    out.write_all(&v_ftyp).map_err(|e| e.to_string())?;
    out.write_all(&moov).map_err(|e| e.to_string())?;
    for m in &v_mdats {
        copy_range(vf, m.start, m.end - m.start, &mut out)?;
    }
    for m in &a_mdats {
        copy_range(af, m.start, m.end - m.start, &mut out)?;
    }
    out.sync_all().map_err(|e| e.to_string())?;
    Ok(cursor)
}

/// Builders for tests (here and in the integration tests).
#[doc(hidden)]
pub mod build {
    use super::make;

    fn full(kind: &[u8; 4], version: u8, flags: u32, rest: &[u8]) -> Vec<u8> {
        let mut c = vec![version];
        c.extend_from_slice(&flags.to_be_bytes()[1..]);
        c.extend_from_slice(rest);
        make(kind, &c)
    }

    /// An init piece with one track: `ftyp` + `moov(mvhd, trak(tkhd, edts,
    /// mdia(hdlr)), mvex(trex))`.
    pub fn init(track_id: u32, movie_timescale: u32, handler: &[u8; 4], edit: u32) -> Vec<u8> {
        let mut mvhd = vec![0u8; 8];
        mvhd.extend_from_slice(&movie_timescale.to_be_bytes());
        mvhd.extend_from_slice(&[0u8; 4]); // duration
        mvhd.extend_from_slice(&[0u8; 76]);
        mvhd.extend_from_slice(&(track_id + 1).to_be_bytes());
        let mvhd = full(b"mvhd", 0, 0, &mvhd);
        let mut tkhd = vec![0u8; 8];
        tkhd.extend_from_slice(&track_id.to_be_bytes());
        tkhd.extend_from_slice(&[0u8; 4]);
        tkhd.extend_from_slice(&edit.to_be_bytes()); // duration
        tkhd.extend_from_slice(&[0u8; 60]);
        let tkhd = full(b"tkhd", 0, 3, &tkhd);
        let mut el = 1u32.to_be_bytes().to_vec();
        el.extend_from_slice(&edit.to_be_bytes());
        el.extend_from_slice(&0u32.to_be_bytes());
        el.extend_from_slice(&[0, 1, 0, 0]);
        let edts = make(b"edts", &full(b"elst", 0, 0, &el));
        let mut hd = vec![0u8; 4];
        hd.extend_from_slice(handler);
        hd.extend_from_slice(&[0u8; 13]);
        let mdia = make(b"mdia", &full(b"hdlr", 0, 0, &hd));
        let trak = make(b"trak", &[tkhd, edts, mdia].concat());
        let mut tr = track_id.to_be_bytes().to_vec();
        tr.extend_from_slice(&[0, 0, 0, 1]);
        tr.extend_from_slice(&[0u8; 12]);
        let mvex = make(b"mvex", &full(b"trex", 0, 0, &tr));
        let moov = make(b"moov", &[mvhd, trak, mvex].concat());
        [make(b"ftyp", b"dash\0\0\0\0iso6mp41"), moov].concat()
    }

    /// One media piece: `styp` + `sidx` + `moof(mfhd, traf(tfhd, tfdt))` +
    /// `mdat(payload)`. With `abs_base`, tfhd holds that absolute offset.
    pub fn fragment(track_id: u32, seq: u32, decode_time: u64, payload: &[u8], abs_base: Option<u64>) -> Vec<u8> {
        let styp = make(b"styp", b"msdh\0\0\0\0msdhmsix");
        let sidx = full(b"sidx", 0, 0, &[0u8; 24]);
        let mfhd = full(b"mfhd", 0, 0, &seq.to_be_bytes());
        let mut th = track_id.to_be_bytes().to_vec();
        let flags = match abs_base {
            Some(b) => {
                th.extend_from_slice(&b.to_be_bytes());
                1
            }
            None => 0x020000,
        };
        let tfhd = full(b"tfhd", 0, flags, &th);
        let tfdt = full(b"tfdt", 1, 0, &decode_time.to_be_bytes());
        let traf = make(b"traf", &[tfhd, tfdt].concat());
        let moof = make(b"moof", &[mfhd, traf].concat());
        [styp, sidx, moof, make(b"mdat", payload)].concat()
    }

    /// A `sidx` listing fragments of these sizes right after it.
    pub fn sidx(sizes: &[u32]) -> Vec<u8> {
        let mut c = 1u32.to_be_bytes().to_vec(); // reference_ID
        c.extend_from_slice(&1000u32.to_be_bytes());
        c.extend_from_slice(&0u32.to_be_bytes()); // earliest time
        c.extend_from_slice(&0u32.to_be_bytes()); // first offset
        c.extend_from_slice(&0u16.to_be_bytes());
        c.extend_from_slice(&(sizes.len() as u16).to_be_bytes());
        for s in sizes {
            c.extend_from_slice(&s.to_be_bytes());
            c.extend_from_slice(&1000u32.to_be_bytes());
            c.extend_from_slice(&0x9000_0000u32.to_be_bytes());
        }
        full(b"sidx", 0, 0, &c)
    }
}

/// A short report of a joined file's structure, for tests: top-level box
/// types, track numbers in the `moov`, and per `moof` the fragment number
/// and track number.
#[doc(hidden)]
pub fn describe(d: &[u8]) -> Result<String, String> {
    let mut s = String::new();
    for b in boxes(d, 0, d.len())? {
        s += std::str::from_utf8(&b.kind).unwrap_or("????");
        if b.is(b"moov") {
            for t in boxes(d, b.body, b.end)? {
                if t.is(b"trak") {
                    let tk = child(d, &t, b"tkhd")?.ok_or_else(bad)?;
                    s += &format!("[trak{}]", be32(d, tk.body + 12).unwrap_or(0));
                } else if t.is(b"mvex") {
                    for x in boxes(d, t.body, t.end)? {
                        s += &format!("[trex{}]", be32(d, x.body + 4).unwrap_or(0));
                    }
                }
            }
        }
        if b.is(b"moof") {
            for t in boxes(d, b.body, b.end)? {
                if t.is(b"mfhd") {
                    s += &format!("({}", be32(d, t.body + 4).unwrap_or(0));
                } else if t.is(b"traf") {
                    let h = child(d, &t, b"tfhd")?.ok_or_else(bad)?;
                    s += &format!(",t{})", be32(d, h.body + 4).unwrap_or(0));
                }
            }
        }
        s += " ";
    }
    Ok(s.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merged_init_has_two_tracks_and_scaled_audio_edit() {
        let v = build::init(1, 1000, b"vide", 5000);
        let a = build::init(1, 48000, b"soun", 240_000);
        let m = merge_inits(&v, &a).unwrap();
        assert_eq!(describe(&m).unwrap(), "ftyp moov[trak1][trak2][trex1][trex2]");
        // The audio edit (240000 at 48 kHz) is 5000 at the video's 1 kHz.
        let top = boxes(&m, 0, m.len()).unwrap();
        let moov = top[1];
        let traks: Vec<Bx> = boxes(&m, moov.body, moov.end).unwrap().into_iter().filter(|b| b.is(b"trak")).collect();
        let edts = child(&m, &traks[1], b"edts").unwrap().unwrap();
        let elst = child(&m, &edts, b"elst").unwrap().unwrap();
        assert_eq!(be32(&m, elst.body + 8), Some(5000));
        // next_track_ID = 3
        let mvhd = boxes(&m, moov.body, moov.end).unwrap()[0];
        assert_eq!(be32(&m, mvhd.end - 4), Some(3));
    }

    #[test]
    fn fragment_gets_new_numbers_and_loses_old_index() {
        let mut f = build::fragment(1, 9, 0, b"abc", None);
        f.extend_from_slice(&build::fragment(1, 10, 0, b"abc", None));
        let (out, n) = fix_fragment(&f, Some(2), Some(4), 0, 1000).unwrap();
        assert_eq!(n, 2);
        assert_eq!(describe(&out).unwrap(), "moof(4,t2) mdat moof(5,t2) mdat");
        assert!(out.ends_with(b"abc"));
    }

    #[test]
    fn absolute_offsets_follow_the_fragment() {
        // The fragment sat at 500 in its file, its data 40 bytes later.
        let f = build::fragment(1, 1, 0, b"xyz", Some(0));
        let top = boxes(&f, 0, f.len()).unwrap();
        let moof_in_piece = top.iter().find(|b| b.is(b"moof")).unwrap().start as u64;
        let f = build::fragment(1, 1, 0, b"xyz", Some(500 + moof_in_piece + 40));
        let (out, _) = fix_fragment(&f, None, None, 500, 7000).unwrap();
        let tb = boxes(&out, 0, out.len()).unwrap()[0];
        let traf = child(&out, &tb, b"traf").unwrap().unwrap();
        let tfhd = child(&out, &traf, b"tfhd").unwrap().unwrap();
        assert_eq!(be64(&out, tfhd.body + 8), Some(7000 + 40));
    }

    #[test]
    fn sidx_lists_fragment_ranges() {
        let s = build::sidx(&[100, 250, 50]);
        let r = sidx_ranges(&s, 1000).unwrap();
        let end = 1000 + s.len() as u64;
        assert_eq!(r, vec![(end, 100), (end + 100, 250), (end + 350, 50)]);
    }

    #[test]
    fn broken_boxes_are_an_error_not_a_panic() {
        assert!(fix_fragment(&[0, 0, 0, 50, b'm', b'o', b'o', b'f'], None, None, 0, 0).is_err());
        assert!(merge_inits(b"junk", b"junk").is_err());
        // Empty sidx body (size 8, no payload) must return Err, not panic.
        assert!(sidx_ranges(&[0, 0, 0, 8, b's', b'i', b'd', b'x'], 0).is_err());
        // Empty tkhd inside moov/trak must return Err, not panic.
        let v = build::init(1, 1000, b"vide", 1000);
        let mut bad_a = build::init(1, 48000, b"soun", 1000);
        if let Some(pos) = bad_a.windows(4).position(|w| w == b"tkhd") {
            let sz = u32::from_be_bytes(bad_a[pos - 4..pos].try_into().unwrap()) as usize;
            bad_a.splice(pos - 4..pos - 4 + sz, [0, 0, 0, 8, b't', b'k', b'h', b'd']);
        }
        assert!(merge_inits(&v, &bad_a).is_err());
    }
}
