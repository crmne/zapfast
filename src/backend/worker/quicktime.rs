//! Puts an H.264 QuickTime movie into an MP4, which WhatsApp shows as a video
//! message (#1495). Both formats keep the same encoded picture and sound, so
//! these are copied as they are and only the index around them is written anew.

use std::io::Cursor;

use mp4::{Mp4Box as _, WriteBox as _};

/// A run of a track's encoded samples that lie together in the file.
struct Chunk {
    track: usize,
    /// Its place in the track's table of offsets.
    place: usize,
    start: u64,
    size: u64,
}

/// The movie in `bytes` as an MP4 with its index first, or why it cannot be
/// one without encoding it again. Everything besides its picture and sound,
/// such as a timecode or the place it was recorded, is left out.
pub(super) fn as_mp4(bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
    let movie = mp4::Mp4Reader::read_header(Cursor::new(bytes), bytes.len() as u64)
        .map_err(|_| "unreadable")?;
    if movie.is_fragmented() {
        return Err("fragmented");
    }
    let (mut pictures, mut sounds) = (Vec::new(), Vec::new());
    for track in &movie.moov.traks {
        match &track.mdia.hdlr.handler_type.value {
            b"vide" => pictures.push(track),
            b"soun" => sounds.push(track),
            _ => {}
        }
    }
    if pictures.len() != 1 || sounds.len() > 1 {
        return Err("not one picture with at most one sound");
    }

    let mut chunks = Vec::new();
    let mut tracks = Vec::new();
    for (index, source) in pictures.into_iter().chain(sounds).enumerate() {
        tracks.push(track(source, index)?);
        chunks.extend(self::chunks(&source.mdia.minf.stbl, index)?);
    }
    // In the order they had, so picture and sound stay side by side.
    chunks.sort_by_key(|chunk| chunk.start);

    let ftyp = mp4::FtypBox {
        major_brand: (*b"isom").into(),
        minor_version: 512,
        compatible_brands: [*b"isom", *b"iso2", *b"avc1", *b"mp41"]
            .map(Into::into)
            .to_vec(),
    };
    let mut moov = mp4::MoovBox {
        mvhd: mp4::MvhdBox {
            next_track_id: tracks.len() as u32 + 1,
            ..movie.moov.mvhd.clone()
        },
        traks: tracks,
        ..Default::default()
    };

    // The table of offsets has its final size already, and so the index too.
    let head = ftyp.box_size() + moov.box_size() + 8;
    let media = chunks
        .iter()
        .try_fold(0u64, |sum, chunk| sum.checked_add(chunk.size))
        // Chunks that overlap could ask for far more than the file holds.
        .filter(|media| *media <= bytes.len() as u64)
        .ok_or("damaged")?;
    u32::try_from(head + media).map_err(|_| "too large")?;
    let mut at = head;
    for chunk in &chunks {
        if let Some(table) = &mut moov.traks[chunk.track].mdia.minf.stbl.stco {
            table.entries[chunk.place] = at as u32;
        }
        at += chunk.size;
    }

    let mut made = Vec::with_capacity(at as usize);
    ftyp.write_box(&mut made).map_err(|_| "not writable")?;
    moov.write_box(&mut made).map_err(|_| "not writable")?;
    made.extend((media as u32 + 8).to_be_bytes());
    made.extend(b"mdat");
    if made.len() as u64 != head {
        return Err("not writable");
    }
    for chunk in chunks {
        let end = chunk.start.checked_add(chunk.size).ok_or("damaged")?;
        let media = bytes.get(chunk.start as usize..end as usize);
        made.extend(media.ok_or("damaged")?);
    }
    Ok(made)
}

/// The track as an MP4 describes it, its offsets still to be filled in.
fn track(source: &mp4::TrakBox, index: usize) -> Result<mp4::TrakBox, &'static str> {
    let mut track = source.clone();
    track.tkhd.track_id = index as u32 + 1;
    track.meta = None;
    // QuickTime writes the handler's name its own way.
    track.mdia.hdlr = mp4::HdlrBox {
        handler_type: source.mdia.hdlr.handler_type,
        ..Default::default()
    };
    let media = &mut track.mdia.minf;
    // The media is in this same file, however the movie said so.
    media.dinf = Default::default();
    if let Some(header) = &mut media.vmhd {
        // Blending modes only QuickTime knows.
        header.graphics_mode = 0;
        header.op_color = Default::default();
    }
    let samples = &mut media.stbl;
    samples.stsd.version = 0;
    match (&mut samples.stsd.avc1, &mut samples.stsd.mp4a) {
        // Baseline, Main and High: phones do not play the profiles cameras
        // use for more colour (10 bits, 4:2:2).
        (Some(picture), None) if matches!(picture.avcc.avc_profile_indication, 66 | 77 | 100) => {
            picture.data_reference_index = 1;
        }
        (None, Some(sound)) => {
            let config = sound.esds.as_ref().ok_or("sound without a setup")?;
            let config = &config.es_desc.dec_config.dec_specific;
            // AAC-LC at a listed rate, all that `mp4` can write back.
            if config.profile != 2 || config.freq_index > 12 || !(1..=7).contains(&config.chan_conf)
            {
                return Err("another kind of sound");
            }
            sound.data_reference_index = 1;
        }
        _ => return Err("another codec"),
    }
    let count = samples
        .stco
        .as_ref()
        .map(|table| table.entries.len())
        .or_else(|| samples.co64.as_ref().map(|table| table.entries.len()))
        .ok_or("damaged")?;
    samples.co64 = None;
    samples.stco = Some(mp4::StcoBox {
        entries: vec![0; count],
        ..Default::default()
    });

    let mut edits = track.edts.take().and_then(|edits| edits.elst);
    if let Some(edits) = &edits {
        // An entry with a media time of -1 only waits. Phones do not follow
        // a list that joins several parts or changes their speed.
        let mut parts = edits
            .entries
            .iter()
            .filter(|entry| !waits(entry.media_time));
        let plain = parts
            .next()
            .is_some_and(|part| part.media_rate == 1 && part.media_rate_fraction == 0);
        if !plain || parts.next().is_some() {
            return Err("edited");
        }
    }
    // QuickTime lets a frame show before its decoding time, which an MP4 of
    // this kind does not. Later by as much, in frames and edits alike, they
    // show when they did.
    let frames = samples.ctts.iter_mut().flat_map(|table| &mut table.entries);
    let early = frames.map(|entry| entry.sample_offset).min().unwrap_or(0);
    if early < 0 {
        let late = early.unsigned_abs();
        let edits = edits.as_mut().ok_or("frames before their time")?;
        for entry in samples.ctts.iter_mut().flat_map(|table| &mut table.entries) {
            entry.sample_offset = entry
                .sample_offset
                .checked_add_unsigned(late)
                .ok_or("damaged")?;
        }
        for entry in &mut edits.entries {
            if !waits(entry.media_time) {
                entry.media_time = entry
                    .media_time
                    .checked_add(u64::from(late))
                    .ok_or("damaged")?;
            }
        }
    }
    track.edts = edits.map(|edits| mp4::EdtsBox { elst: Some(edits) });
    Ok(track)
}

/// Whether an edit's media time is the -1 of a wait, in either width.
fn waits(media_time: u64) -> bool {
    media_time == u64::from(u32::MAX) || media_time == u64::MAX
}

/// Where a track's chunks are, from its tables of offsets and sizes.
fn chunks(samples: &mp4::StblBox, track: usize) -> Result<Vec<Chunk>, &'static str> {
    let starts: Vec<u64> = match (&samples.stco, &samples.co64) {
        (Some(table), _) => table.entries.iter().copied().map(u64::from).collect(),
        (None, Some(table)) => table.entries.clone(),
        (None, None) => return Err("damaged"),
    };
    let count = samples.stsz.sample_count as usize;
    let mut runs = samples.stsc.entries.iter().peekable();
    let (mut each, mut sample) = (0, 0usize);
    let mut chunks = Vec::with_capacity(starts.len());
    for (place, start) in starts.into_iter().enumerate() {
        while let Some(run) = runs.next_if(|run| run.first_chunk as usize <= place + 1) {
            if run.sample_description_index != 1 {
                return Err("its format changes on the way");
            }
            each = run.samples_per_chunk as usize;
        }
        let next = sample.saturating_add(each).min(count);
        let size = match samples.stsz.sample_size {
            0 => samples
                .stsz
                .sample_sizes
                .get(sample..next)
                .ok_or("damaged")?
                .iter()
                .copied()
                .map(u64::from)
                .sum(),
            size => u64::from(size) * (next - sample) as u64,
        };
        chunks.push(Chunk {
            track,
            place,
            start,
            size,
        });
        sample = next;
    }
    if sample == 0 || sample != count {
        return Err("damaged");
    }
    Ok(chunks)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second of a test pattern as ffmpeg writes QuickTime: B-frames, AAC in
    /// a `wave` atom, a timecode track, and the index last.
    const MOVIE: &[u8] = include_bytes!("../../../tests/fixtures/video/quicktime.mov");

    fn read(bytes: &[u8]) -> mp4::Mp4Reader<Cursor<&[u8]>> {
        mp4::Mp4Reader::read_header(Cursor::new(bytes), bytes.len() as u64).expect("a movie")
    }

    fn find(bytes: &[u8], part: &[u8]) -> Option<usize> {
        bytes.windows(part.len()).position(|window| window == part)
    }

    /// The movie with every `from` in its index replaced.
    fn replaced(from: &[u8], to: &[u8]) -> Vec<u8> {
        assert_eq!(from.len(), to.len());
        let index = find(MOVIE, b"moov").expect("an index");
        let mut made = MOVIE.to_vec();
        let places: Vec<_> = (index..MOVIE.len())
            .filter(|at| MOVIE[*at..].starts_with(from))
            .collect();
        assert!(!places.is_empty());
        for at in places {
            made[at..at + to.len()].copy_from_slice(to);
        }
        made
    }

    /// Each sample of the first track of a kind, with when it shows.
    fn samples(bytes: &[u8], kind: mp4::TrackType) -> Vec<(Vec<u8>, u64, u32, i32, bool)> {
        let mut movie = read(bytes);
        let track = movie
            .tracks()
            .values()
            .find(|track| track.track_type().ok() == Some(kind))
            .expect("a track of this kind")
            .track_id();
        (1..=movie.sample_count(track).unwrap())
            .map(|sample| {
                let sample = movie.read_sample(track, sample).unwrap().unwrap();
                (
                    sample.bytes.to_vec(),
                    sample.start_time,
                    sample.duration,
                    sample.rendering_offset,
                    sample.is_sync,
                )
            })
            .collect()
    }

    #[test]
    fn a_quicktime_movie_becomes_an_mp4_without_encoding_it_again() {
        let made = as_mp4(MOVIE).unwrap();
        assert_eq!(&made[4..12], b"ftypisom");
        assert!(find(&made, b"moov") < find(&made, b"mdat"), "index first");
        for kind in [mp4::TrackType::Video, mp4::TrackType::Audio] {
            let original = samples(MOVIE, kind);
            assert!(original.len() > 10);
            assert!(samples(&made, kind) == original, "every {kind} sample");
        }
        assert_eq!(read(&made).duration(), read(MOVIE).duration());
        assert!(find(MOVIE, b"tmcd").is_some());
        assert_eq!(find(&made, b"tmcd"), None, "only picture and sound");
        assert_eq!(find(&made, b"wave"), None, "sound described as in an MP4");

        let poster = crate::animation::poster(&made).expect("a readable video");
        assert!(poster.picture.is_some(), "its frames decode");
        assert_eq!((poster.width, poster.height), (64, 48));
    }

    #[test]
    fn frames_that_show_before_they_decode_keep_their_time() {
        // When each frame shows, as the edit list places it.
        let shown = |bytes: &[u8]| -> Vec<i64> {
            let edit = find(bytes, b"elst").expect("an edit list") + 16;
            let from = u32::from_be_bytes(bytes[edit..edit + 4].try_into().unwrap());
            samples(bytes, mp4::TrackType::Video)
                .iter()
                .map(|sample| sample.1 as i64 + i64::from(sample.3) - i64::from(from))
                .collect()
        };
        // Cameras let offsets go below zero instead of starting the edit later.
        let table = find(MOVIE, b"ctts").expect("B-frames");
        let word = |at: usize| u32::from_be_bytes(MOVIE[at..at + 4].try_into().unwrap());
        let offsets = (0..word(table + 8) as usize).map(|entry| table + 16 + entry * 8);
        let edit = find(MOVIE, b"elst").expect("an edit list") + 16;
        let mut early = MOVIE.to_vec();
        for at in offsets.chain([edit]) {
            let moved = word(at).wrapping_sub(word(edit));
            early[at..at + 4].copy_from_slice(&moved.to_be_bytes());
        }
        let below = |bytes: &[u8]| {
            samples(bytes, mp4::TrackType::Video)
                .iter()
                .any(|sample| sample.3 < 0)
        };
        assert!(below(&early));
        let made = as_mp4(&early).unwrap();
        assert!(!below(&made));
        assert_eq!(shown(&made), shown(MOVIE));
    }

    #[test]
    fn a_movie_an_mp4_message_cannot_carry_is_refused() {
        let profile = find(MOVIE, b"avcC").expect("a setup") + 5;
        let mut ten_bits = MOVIE.to_vec();
        ten_bits[profile] = 110;
        let mut outside = MOVIE.to_vec();
        let offsets = find(MOVIE, b"stco").expect("offsets") + 12;
        outside[offsets..offsets + 4].copy_from_slice(&u32::MAX.to_be_bytes());
        for (name, movie, reason) in [
            ("HEVC", replaced(b"avc1", b"hvc1"), "another codec"),
            ("ten bits", ten_bits, "another codec"),
            ("uncompressed", replaced(b"mp4a", b"sowt"), "another codec"),
            ("outside the file", outside, "damaged"),
            ("cut short", MOVIE[..MOVIE.len() / 2].to_vec(), "unreadable"),
            ("not a movie", b"not a movie at all".to_vec(), "unreadable"),
            ("empty", Vec::new(), "unreadable"),
        ] {
            assert_eq!(as_mp4(&movie), Err(reason), "{name}");
        }
    }

    #[test]
    fn a_silent_movie_is_sent_too() {
        let made = as_mp4(&replaced(b"soun", b"none")).unwrap();
        assert_eq!(read(&made).tracks().len(), 1);
        assert!(samples(&made, mp4::TrackType::Video) == samples(MOVIE, mp4::TrackType::Video));
    }
}
