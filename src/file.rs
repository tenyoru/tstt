//! Transcribing a file: uploaded as it is when Telegram takes it, converted otherwise, and in
//! several parts when it is too long for one upload.

use std::collections::VecDeque;
use std::path::Path;

use crate::audio;
use crate::ffmpeg::{self, Decoder};
use crate::segment::{Joiner, Segmenter};
use crate::telegram::{Error, Telegram};

/// Text as it arrives for a file.
pub enum Part<'a> {
    /// What the server has so far for the part it is working on.
    Unfinished(&'a str),
    /// A part's whole text. A file that fits one upload has one part.
    Finished(&'a str),
}

/// Transcribes the file at `path`, handing each part's text to `on_part` as it arrives.
/// Returns the free transcriptions left this week, when the server says.
pub async fn transcribe(
    telegram: &mut Telegram,
    path: &Path,
    mut on_part: impl FnMut(Part<'_>),
) -> Result<Option<i32>, Error> {
    let mut trial_remaining = None;
    let mut parts = match audio::as_is(path)? {
        Some(audio) => Parts::one(audio),
        None => Parts::converted(path, ffmpeg::LONGEST)?,
    };
    while let Some(audio) = parts.next().await? {
        let transcribed = telegram
            .transcribe(audio, |text| on_part(Part::Unfinished(text)))
            .await?;
        trial_remaining = transcribed.trial_remaining.or(trial_remaining);
        let text = transcribed.text.trim();
        if !text.is_empty() {
            on_part(Part::Finished(text));
        }
    }
    Ok(trial_remaining)
}

/// Keeps what standard input delivers in a temporary file, which goes when the value does.
/// ffmpeg has to move about in some formats, and a pipe lets nobody do that.
pub fn spool_standard_input() -> Result<tempfile::NamedTempFile, Error> {
    spool(&mut std::io::stdin().lock())
}

fn spool(from: &mut dyn std::io::Read) -> Result<tempfile::NamedTempFile, Error> {
    let mut kept = tempfile::NamedTempFile::new()?;
    if std::io::copy(from, &mut kept)? == 0 {
        return Err("nothing came on standard input".into());
    }
    std::io::Write::flush(&mut kept)?;
    Ok(kept)
}

/// The uploads a file becomes.
enum Parts {
    One(Option<Vec<u8>>),
    Converted(Box<Converter>),
}

impl Parts {
    fn one(audio: Vec<u8>) -> Self {
        Self::One(Some(audio))
    }

    fn converted(path: &Path, longest: usize) -> Result<Self, Error> {
        Ok(Self::Converted(Box::new(Converter::open(path, longest)?)))
    }

    async fn next(&mut self) -> Result<Option<Vec<u8>>, Error> {
        match self {
            Self::One(audio) => Ok(audio.take()),
            Self::Converted(converter) => match converter.next().await? {
                Some(samples) => Ok(Some(ffmpeg::encode(&samples).await?)),
                None => Ok(None),
            },
        }
    }
}

/// Reads a recording of any format and cuts it, at pauses, into parts short enough to upload.
/// Only about one part is in memory at a time, whatever the recording's length.
struct Converter {
    decoder: Decoder,
    /// Gone once the recording has ended.
    segmenter: Option<Segmenter>,
    joiner: Joiner,
    ready: VecDeque<Vec<i16>>,
}

impl Converter {
    fn open(path: &Path, longest: usize) -> Result<Self, Error> {
        Ok(Self {
            decoder: Decoder::open(path)?,
            segmenter: Some(Segmenter::keeping_everything(longest)),
            joiner: Joiner::new(longest),
            ready: VecDeque::new(),
        })
    }

    async fn next(&mut self) -> Result<Option<Vec<i16>>, Error> {
        loop {
            if let Some(part) = self.ready.pop_front() {
                return Ok(Some(part));
            }
            let Some(segmenter) = &mut self.segmenter else {
                return Ok(None);
            };
            match self.decoder.read().await? {
                Some(samples) => {
                    for piece in segmenter.push(&samples) {
                        self.ready.extend(self.joiner.add(piece));
                    }
                }
                None => {
                    if let Some(piece) = self.segmenter.take().and_then(Segmenter::finish) {
                        self.ready.extend(self.joiner.add(piece));
                    }
                    self.ready.extend(self.joiner.finish());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffmpeg::tests::{Scratch, within};
    use crate::segment::SAMPLE_RATE;

    async fn part_seconds(path: &Path, longest_seconds: usize) -> Result<Vec<f32>, Error> {
        let mut converter = Converter::open(path, longest_seconds * SAMPLE_RATE)?;
        let mut seconds = Vec::new();
        while let Some(part) = within("converting the recording", converter.next()).await? {
            seconds.push(part.len() as f32 / SAMPLE_RATE as f32);
        }
        Ok(seconds)
    }

    #[tokio::test]
    async fn a_short_recording_is_one_part() {
        let scratch = Scratch::new();
        let path = scratch.recording("short.mp3", 9).await;
        let seconds = part_seconds(&path, 240).await.expect("parts");
        assert_eq!(seconds.len(), 1);
        assert!((8.9..9.2).contains(&seconds[0]), "{seconds:?}");
    }

    #[tokio::test]
    async fn a_long_recording_is_cut_at_its_pauses() {
        let scratch = Scratch::new();
        // A second of silence, two of tone, eight times over.
        let path = scratch.recording("long.wav", 24).await;
        let seconds = part_seconds(&path, 10).await.expect("parts");
        // Three tones fit ten seconds, and each part ends half a second into a pause.
        assert_eq!(seconds, [9.5, 9.0, 5.5]);
    }

    #[tokio::test]
    async fn an_unreadable_file_is_an_error_and_no_part() {
        let scratch = Scratch::new();
        let path = scratch.0.join("notes.wav");
        std::fs::write(&path, "not audio").expect("a file");
        let error = part_seconds(&path, 240).await.expect_err("no parts");
        assert!(
            error.to_string().starts_with("ffmpeg could not read "),
            "{error}"
        );
    }

    #[test]
    fn what_is_piped_in_is_kept_until_it_is_let_go() {
        let kept = spool(&mut &b"OggS and so on"[..]).expect("a file");
        let path = kept.path().to_path_buf();
        assert_eq!(std::fs::read(&path).expect("the file"), b"OggS and so on");
        drop(kept);
        assert!(!path.exists());
    }

    #[test]
    fn nothing_piped_in_is_an_error() {
        let error = spool(&mut std::io::empty()).expect_err("no file");
        assert_eq!(error.to_string(), "nothing came on standard input");
    }

    #[tokio::test]
    async fn an_ogg_opus_file_is_uploaded_unchanged() {
        let scratch = Scratch::new();
        // ffmpeg writes `.opus` as Opus in Ogg, which is what a voice message is.
        let path = scratch.recording("voice.opus", 3).await;
        let original = std::fs::read(&path).expect("the file");
        assert!(audio::is_ogg_opus(&original));
        let mut parts = match audio::as_is(&path).expect("read") {
            Some(audio) => Parts::one(audio),
            None => panic!("converted"),
        };
        assert_eq!(parts.next().await.expect("a part"), Some(original));
        assert_eq!(parts.next().await.expect("the end"), None);
    }
}
