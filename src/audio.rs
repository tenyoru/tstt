//! What Telegram takes as it is: Ogg with Opus in it, of at most 1 MiB.

use std::path::Path;
use std::{fmt, fs, io};

/// Telegram's own clients refuse a larger file without asking the server.
pub const MAX_BYTES: usize = 1024 * 1024;

const OGG_MAGIC: &[u8] = b"OggS";
/// What an Opus stream opens with, inside the first Ogg page.
const OPUS_MAGIC: &[u8] = b"OpusHead";
const FIRST_PAGE: usize = 64;

#[derive(Debug, PartialEq, Eq)]
pub enum InvalidAudio {
    NotOggOpus,
    TooBig { bytes: usize },
}

impl fmt::Display for InvalidAudio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOggOpus => write!(f, "the audio is not Ogg/Opus"),
            Self::TooBig { bytes } => {
                write!(f, "the audio is {bytes} bytes; the limit is {MAX_BYTES}")
            }
        }
    }
}

impl std::error::Error for InvalidAudio {}

/// The file's content when it can be uploaded unchanged; `None` when it has to be converted.
/// The size is checked first, so a huge file is not read here.
pub fn as_is(path: &Path) -> Result<Option<Vec<u8>>, Box<dyn std::error::Error + Send + Sync>> {
    let named = |error: io::Error| format!("{}: {error}", path.display());
    if fs::metadata(path).map_err(named)?.len() > MAX_BYTES as u64 {
        return Ok(None);
    }
    let data = fs::read(path).map_err(named)?;
    Ok(validate(&data).is_ok().then_some(data))
}

/// Ogg is a container; Telegram refuses it with anything but Opus inside.
pub fn is_ogg_opus(data: &[u8]) -> bool {
    let first_page = data.get(..FIRST_PAGE).unwrap_or(data);
    data.starts_with(OGG_MAGIC)
        && first_page
            .windows(OPUS_MAGIC.len())
            .any(|window| window == OPUS_MAGIC)
}

pub fn validate(data: &[u8]) -> Result<(), InvalidAudio> {
    if !is_ogg_opus(data) {
        return Err(InvalidAudio::NotOggOpus);
    }
    if data.len() > MAX_BYTES {
        return Err(InvalidAudio::TooBig { bytes: data.len() });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The start of an Ogg file as ffmpeg writes it: a page header, then the stream's own.
    fn ogg(stream: &[u8], len: usize) -> Vec<u8> {
        let mut data = OGG_MAGIC.to_vec();
        data.resize(28, 0);
        data.extend_from_slice(stream);
        data.resize(len.max(data.len()), 0);
        data
    }

    #[test]
    fn accepts_ogg_opus_up_to_the_limit() {
        assert_eq!(validate(&ogg(OPUS_MAGIC, MAX_BYTES)), Ok(()));
    }

    #[test]
    fn rejects_one_byte_over_the_limit() {
        assert_eq!(
            validate(&ogg(OPUS_MAGIC, MAX_BYTES + 1)),
            Err(InvalidAudio::TooBig {
                bytes: MAX_BYTES + 1
            })
        );
    }

    #[test]
    fn rejects_other_containers_and_other_codecs() {
        assert_eq!(validate(b"RIFF\0\0\0\0WAVE"), Err(InvalidAudio::NotOggOpus));
        assert_eq!(validate(b""), Err(InvalidAudio::NotOggOpus));
        assert_eq!(validate(b"Ogg"), Err(InvalidAudio::NotOggOpus));
        assert_eq!(
            validate(&ogg(b"\x01vorbis", 4096)),
            Err(InvalidAudio::NotOggOpus)
        );
        // Opus named somewhere later is not an Opus stream.
        let mut late = ogg(b"\x01vorbis", 4096);
        late.extend_from_slice(OPUS_MAGIC);
        assert_eq!(validate(&late), Err(InvalidAudio::NotOggOpus));
    }

    #[test]
    fn a_file_is_taken_as_it_is_only_when_telegram_would_take_it() {
        let directory =
            std::env::temp_dir().join(format!("tstt-test-as-is-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("a directory");
        let file = |name: &str, data: &[u8]| {
            let path = directory.join(name);
            fs::write(&path, data).expect("a file");
            path
        };
        let opus = ogg(OPUS_MAGIC, 4096);
        let fits = as_is(&file("fits.ogg", &opus)).expect("read");
        let too_big = as_is(&file("big.ogg", &ogg(OPUS_MAGIC, MAX_BYTES + 1))).expect("read");
        let other = as_is(&file("song.mp3", b"ID3 and so on")).expect("read");
        let missing = as_is(&directory.join("missing.ogg"));
        fs::remove_dir_all(&directory).ok();

        assert_eq!(fits, Some(opus));
        assert_eq!(too_big, None);
        assert_eq!(other, None);
        let error = missing.expect_err("no file").to_string();
        assert!(error.contains("missing.ogg"), "{error}");
    }
}
