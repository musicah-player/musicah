//! What a file really is, whatever its name says.
//!
//! Symphonia looks for something it knows anywhere in the first bytes, and may
//! find an MP3 frame by chance in a format it has never heard of: played, that
//! would be loud noise. A look at how the file begins avoids it.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Bytes that tell the formats apart.
const HEAD: usize = 16;

/// Audio files, by the end of their name.
const AUDIO_EXTENSIONS: &[&str] = &[
    // Read by musicah.
    "flac", "alac", "mp3", "mp2", "mp1", "mpa", "mpga", "m4a", "m4b", "m4r", "aac", "adts", "opus",
    "ogg", "oga", "wav", "wave", "aiff", "aif", "aifc", "caf", "webm", "mka",
    // Read by the helper: without loss,
    "ape", "wv", "tta", "tak", "shn", "osq", "rka", "w64", "rf64", "au", "snd", "voc",
    // DSD,
    "dsf", "dff", // compressed,
    "wma", "xwma", "mpc", "mp+", "mpp", "ac3", "eac3", "ec3", "dts", "dtshd", "thd", "mlp", "spx",
    "amr", "awb", "ra", "vqf", "oma", "aa3", "at3", "qoa", "gsm", "qcp", "latm", "loas",
    // and from games.
    "adx", "ast", "brstm", "bfstm", "bcstm",
];

/// Not to be shown among the music, even if they have audio inside: videos,
/// and files that are still being written.
const OTHER_EXTENSIONS: &[&str] = &[
    "mp4",
    "m4v",
    "mov",
    "3gp",
    "3g2",
    "mkv",
    "avi",
    "wmv",
    "asf",
    "flv",
    "ts",
    "mts",
    "m2ts",
    "mpg",
    "mpeg",
    "vob",
    "ogv",
    "rm",
    "rmvb",
    "part",
    "tmp",
    "ytdl",
    "crdownload",
];

/// How a file begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    /// One of the containers musicah reads.
    Known,
    /// MP3, MP2 or AAC, without a container.
    Frames,
    /// Something only the helper reads.
    Rare,
    /// The same, and one bit per sample, millions of times per second.
    Dsd,
    Unknown,
}

/// Whether the name is that of an audio file.
pub fn is_audio_name(path: &Path) -> bool {
    has_extension(path, AUDIO_EXTENSIONS)
}

/// Whether the file belongs among the music. One with an unusual name, or
/// without extension, is opened to find out.
pub fn is_audio_file(path: &Path) -> bool {
    if is_audio_name(path) {
        return true;
    }
    if has_extension(path, OTHER_EXTENSIONS) {
        return false;
    }
    File::open(path).is_ok_and(|mut file| begins_like_audio(&mut file))
}

pub(crate) fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extensions
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// Looks at how the file at `path` begins, after the ID3 tag if there is one.
pub fn content(path: &Path) -> std::io::Result<Content> {
    let mut file = File::open(path)?;
    let (head, _) = read_head(&mut file)?;
    Ok(recognize(&head))
}

fn begins_like_audio(file: &mut (impl Read + Seek)) -> bool {
    let Ok((head, tagged)) = read_head(file) else {
        return false;
    };
    match recognize(&head) {
        // The same containers may have a video.
        Content::Known if head[4..8] == *b"ftyp" => {
            head[8..11] == *b"M4A" || head[8..11] == *b"M4B"
        }
        Content::Known => !head.starts_with(&EBML),
        Content::Rare => !(head.starts_with(&ASF) || head.starts_with(b".RMF") || is_avi(&head)),
        Content::Frames | Content::Dsd => true,
        Content::Unknown => tagged,
    }
}

/// The first bytes, and whether an ID3 tag was skipped to reach them.
fn read_head(file: &mut (impl Read + Seek)) -> std::io::Result<([u8; HEAD], bool)> {
    let head = read_start(file)?;
    if !head.starts_with(b"ID3") {
        return Ok((head, false));
    }
    // Four bytes of seven bits each, and the header itself.
    let size = head[6..10]
        .iter()
        .fold(0, |size, byte| (size << 7) | u64::from(byte & 0x7f));
    file.seek(SeekFrom::Start(size + 10))?;
    Ok((read_start(file)?, true))
}

/// What is missing from a very short file stays zero.
fn read_start(file: &mut impl Read) -> std::io::Result<[u8; HEAD]> {
    let mut bytes = Vec::with_capacity(HEAD);
    file.take(HEAD as u64).read_to_end(&mut bytes)?;
    let mut head = [0; HEAD];
    head[..bytes.len()].copy_from_slice(&bytes);
    Ok(head)
}

/// Matroska and WebM.
const EBML: [u8; 4] = [0x1a, 0x45, 0xdf, 0xa3];
/// Windows Media.
const ASF: [u8; 4] = [0x30, 0x26, 0xb2, 0x75];

const RARE: &[&[u8]] = &[
    b"MAC ",
    b"wvpk",
    b"TTA1",
    b"TTA2",
    b"MPCK",
    b"MP+",
    b"tBaK",
    b"ajkg",
    b"OSQ ",
    b"RKA",
    b"RF64",
    b"riff",
    b".snd",
    b"Creative Voice",
    b"#!AMR",
    b".RMF",
    b".ra\xfd",
    b"TWIN",
    b"qoaf",
    b"NIST_1A",
    b"RSTM",
    b"STRM",
    &ASF,
    // AC-3 and DTS.
    &[0x0b, 0x77],
    &[0x7f, 0xfe, 0x80, 0x01],
];

fn recognize(head: &[u8; HEAD]) -> Content {
    let begins = |start: &[u8]| head.starts_with(start);
    if begins(b"DSD ") || begins(b"FRM8") {
        return Content::Dsd;
    }
    if begins(b"RIFF") {
        return match &head[8..12] {
            b"WAVE" => Content::Known,
            _ => Content::Rare,
        };
    }
    if begins(b"FORM") {
        return match &head[8..11] {
            b"AIF" => Content::Known,
            _ => Content::Rare,
        };
    }
    if RARE.iter().any(|start| begins(start)) {
        return Content::Rare;
    }
    if begins(b"fLaC") || begins(b"OggS") || begins(b"caff") || begins(&EBML) {
        return Content::Known;
    }
    if head[4..8] == *b"ftyp" {
        return Content::Known;
    }
    if is_frame(head) {
        return Content::Frames;
    }
    Content::Unknown
}

fn is_avi(head: &[u8; HEAD]) -> bool {
    head.starts_with(b"RIFF") && head[8..12] == *b"AVI "
}

/// The header of an MPEG layer 3 or 2 frame, or of an AAC one. Layer 1 looks
/// like the start of a text in UTF-16.
fn is_frame(head: &[u8; HEAD]) -> bool {
    let layer = head[1] & 0x06;
    let mpeg = head[1] & 0xe0 == 0xe0 && (layer == 0x02 || layer == 0x04);
    let aac = head[1] & 0xf6 == 0xf0;
    let has_rate = head[2] & 0xf0 != 0xf0;
    head[0] == 0xff && (aac || mpeg && has_rate)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn starts(bytes: &[u8]) -> Content {
        let (head, _) = read_head(&mut Cursor::new(bytes)).unwrap();
        recognize(&head)
    }

    fn is_audio(bytes: &[u8]) -> bool {
        begins_like_audio(&mut Cursor::new(bytes))
    }

    #[test]
    fn formats_are_told_apart_by_their_first_bytes() {
        assert_eq!(starts(b"fLaC\0\0\0\x22"), Content::Known);
        assert_eq!(starts(b"RIFF\0\0\0\0WAVEfmt "), Content::Known);
        assert_eq!(starts(b"RIFF\0\0\0\0AVI LIST"), Content::Rare);
        assert_eq!(starts(b"FORM\0\0\0\0AIFFCOMM"), Content::Known);
        assert_eq!(starts(b"MAC \x96\x0f"), Content::Rare);
        assert_eq!(starts(b"DSD \x1c"), Content::Dsd);
        assert_eq!(starts(&[0xff, 0xfb, 0x90, 0x64]), Content::Frames);
        assert_eq!(starts(b"just a text"), Content::Unknown);
        assert_eq!(starts(b""), Content::Unknown);
    }

    #[test]
    fn a_tag_at_the_start_does_not_hide_the_format() {
        let mut file = b"ID3\x04\0\0\0\0\x01\x02".to_vec();
        file.extend([0; 130]);
        file.extend(b"MAC \x96\x0f");
        assert_eq!(starts(&file), Content::Rare);
    }

    #[test]
    fn audio_names_are_recognized() {
        for extension in [
            "flac", "FLAC", "mp3", "opus", "m4a", "wav", "webm", "WEBM", "mka", "ape", "DSF", "wma",
        ] {
            let path = format!("track.{extension}");
            assert!(
                is_audio_name(Path::new(&path)),
                "expected .{extension} to be audio"
            );
        }

        for name in ["track.txt", "cover.jpg", "playlist.m3u", "README"] {
            assert!(
                !is_audio_name(Path::new(name)),
                "expected {name} to be unaudio"
            );
        }
    }

    #[test]
    fn only_audio_belongs_among_the_music() {
        assert!(is_audio(b"fLaC\0\0\0\x22"));
        assert!(is_audio(b"\0\0\0\x20ftypM4A \0\0"));
        assert!(!is_audio(b"\0\0\0\x20ftypisom\0\0"));
        assert!(!is_audio(&EBML));
        assert!(!is_audio(&[0xff, 0xd8, 0xff, 0xe0]), "a picture");
        assert!(!is_audio(&[0xff, 0xfe, b'h', 0, b'i', 0]), "a text");
        assert!(!is_audio(b"#EXTM3U"));
    }
}
