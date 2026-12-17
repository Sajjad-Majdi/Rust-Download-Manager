//! Just enough ISO-BMFF (MP4) to join a DASH video track and a DASH audio
//! track into one fragmented MP4: one `moov` with both tracks, then the
//! `moof`+`mdat` pairs of both tracks in time order. No samples are
//! touched; only track numbers, fragment numbers and offsets change.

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
        if size < head as u64 || at as u64 + size > to as u64 {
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
                    } else if c.is(b"traf")
                        && let Some(tfhd) = child(&m.clone(), &c, b"tfhd")?
                    {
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
    let mut start = at + s.end as u64 + first_offset;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let r = be32(d, p + i * 12).ok_or_else(bad)?;
        if r & 0x8000_0000 != 0 {
            return Err("nested video indexes are not supported".into());
        }
        let len = (r & 0x7fff_ffff) as u64;
        out.push((start, len));
        start += len;
    }
    Ok(out)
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
