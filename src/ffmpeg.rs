//! The ffmpeg processes dictation and file conversion share: one packs samples as the audio
//! Telegram takes, the other reads a recording of any kind as samples.

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Stdio;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tokio::task::JoinHandle;

use crate::audio;
use crate::segment::SAMPLE_RATE;
use crate::telegram::Error;

/// Telegram refuses audio shorter than a second; less is padded with silence.
const SHORTEST: usize = SAMPLE_RATE * 3 / 2;
/// The longest audio put into one upload. At the encoder's 24 kbit/s four minutes are 720 kB:
/// under the limit of 1 MiB even when the encoder runs over its rate.
pub const LONGEST: usize = 240 * SAMPLE_RATE;
/// How much of ffmpeg's complaints is kept for an error message.
const COMPLAINTS: usize = 4096;

/// Turns what a pipe delivers into samples. A sample is two bytes, and a read can end
/// between them.
pub struct SampleBuffer {
    bytes: [u8; 4096],
    held: usize,
}

impl SampleBuffer {
    pub fn new() -> Self {
        Self {
            bytes: [0; 4096],
            held: 0,
        }
    }

    /// The next samples from `pipe`, or `None` at its end. Nothing is lost when the future is
    /// dropped before it completes.
    pub async fn read(
        &mut self,
        pipe: &mut (impl AsyncRead + Unpin),
    ) -> io::Result<Option<Vec<i16>>> {
        let filled = self.held + pipe.read(&mut self.bytes[self.held..]).await?;
        if filled == self.held {
            return Ok(None);
        }
        let whole = filled - filled % 2;
        let (pairs, _) = self.bytes[..whole].as_chunks::<2>();
        let samples = pairs.iter().copied().map(i16::from_le_bytes).collect();
        self.bytes.copy_within(whole..filled, 0);
        self.held = filled - whole;
        Ok(Some(samples))
    }
}

/// The last thing ffmpeg said, which is where it names what went wrong.
pub fn last_line(output: &[u8]) -> String {
    let said = String::from_utf8_lossy(output);
    said.lines()
        .last()
        .unwrap_or("no reason given")
        .trim()
        .to_string()
}

/// The first thing ffmpeg said about a file it cannot read, without the `[in#0 @ 0x…]` it
/// puts in front: that line names the cause, and the later ones only what failed after it.
fn first_complaint(output: &[u8]) -> String {
    let said = String::from_utf8_lossy(output);
    let line = said.lines().next().unwrap_or("no reason given").trim();
    match line.split_once("] ") {
        Some((tag, reason)) if tag.starts_with('[') => reason.to_string(),
        _ => line.to_string(),
    }
}

fn encoder_arguments() -> Vec<String> {
    let rate = SAMPLE_RATE.to_string();
    [
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "s16le",
        "-ar",
        &rate,
        "-ac",
        "1",
        "-i",
        "pipe:0",
        "-c:a",
        "libopus",
        "-b:a",
        "24k",
        "-application",
        "voip",
        "-f",
        "ogg",
        "pipe:1",
    ]
    .map(String::from)
    .to_vec()
}

fn padded(samples: &[i16]) -> Vec<i16> {
    let mut samples = samples.to_vec();
    if samples.len() < SHORTEST {
        samples.resize(SHORTEST, 0);
    }
    samples
}

/// Packs samples as the Ogg/Opus audio Telegram takes.
pub async fn encode(samples: &[i16]) -> Result<Vec<u8>, Error> {
    let mut encoder = Command::new("ffmpeg")
        .args(encoder_arguments())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("cannot run ffmpeg to encode: {error}"))?;
    let mut input = encoder.stdin.take().ok_or("ffmpeg's input is not a pipe")?;
    let bytes: Vec<u8> = padded(samples)
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect();
    // Written while the output is read: ffmpeg stops reading when nobody takes its output.
    let feeding = async move { input.write_all(&bytes).await };
    let (fed, ended) = tokio::join!(feeding, encoder.wait_with_output());
    let ended = ended?;
    if !ended.status.success() {
        return Err(format!("ffmpeg could not encode: {}", last_line(&ended.stderr)).into());
    }
    fed?;
    audio::validate(&ended.stdout)?;
    Ok(ended.stdout)
}

/// ffmpeg reading a recording of any kind (sound or video, any format it knows) as samples.
pub struct Decoder {
    process: Child,
    samples: ChildStdout,
    buffer: SampleBuffer,
    complaints: Option<JoinHandle<Vec<u8>>>,
    name: String,
}

impl Decoder {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let mut process = Command::new("ffmpeg")
            .args(decoder_arguments(path))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("cannot run ffmpeg to convert the file: {error}"))?;
        let samples = process
            .stdout
            .take()
            .ok_or("ffmpeg's output is not a pipe")?;
        let complaints = process.stderr.take().map(collect_tail);
        Ok(Self {
            process,
            samples,
            buffer: SampleBuffer::new(),
            complaints,
            name: path.display().to_string(),
        })
    }

    /// The next samples, or `None` at the recording's end. A file ffmpeg cannot read is an
    /// error here, where its output ends.
    pub async fn read(&mut self) -> Result<Option<Vec<i16>>, Error> {
        if let Some(samples) = self.buffer.read(&mut self.samples).await? {
            return Ok(Some(samples));
        }
        if self.process.wait().await?.success() {
            return Ok(None);
        }
        let complaints = match self.complaints.take() {
            Some(complaints) => complaints.await.unwrap_or_default(),
            None => Vec::new(),
        };
        let reason = first_complaint(&complaints);
        Err(format!("ffmpeg could not read {}: {reason}", self.name).into())
    }
}

fn decoder_arguments(path: &Path) -> Vec<OsString> {
    // `file:` keeps ffmpeg from reading a colon or a leading dash in the name as its own
    // syntax.
    let mut source = OsString::from("file:");
    source.push(path);
    let rate = SAMPLE_RATE.to_string();
    let mut arguments: Vec<OsString> = ["-hide_banner", "-loglevel", "error", "-nostdin", "-i"]
        .map(OsString::from)
        .to_vec();
    arguments.push(source);
    arguments
        .extend(["-vn", "-ac", "1", "-ar", &rate, "-f", "s16le", "pipe:1"].map(OsString::from));
    arguments
}

/// Keeps the end of what ffmpeg complains about. It is read all along, because ffmpeg stops
/// when nobody takes its complaints, and a damaged file earns many.
fn collect_tail(mut pipe: ChildStderr) -> JoinHandle<Vec<u8>> {
    tokio::spawn(async move {
        let mut tail = Vec::new();
        let mut block = [0_u8; 1024];
        while let Ok(read @ 1..) = pipe.read(&mut block).await {
            tail.extend_from_slice(&block[..read]);
            let surplus = tail.len().saturating_sub(COMPLAINTS);
            tail.drain(..surplus);
        }
        tail
    })
}

#[cfg(test)]
pub mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Fails a test that waits on a program which never ends, and says what it waited for.
    pub async fn within<T>(what: &str, work: impl Future<Output = T>) -> T {
        match tokio::time::timeout(std::time::Duration::from_secs(60), work).await {
            Ok(done) => done,
            Err(_) => panic!("{what} did not end within a minute"),
        }
    }

    /// A directory of its own for one test, removed when the test ends.
    pub struct Scratch(pub PathBuf);

    impl Scratch {
        pub fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let name = format!(
                "tstt-test-audio-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let directory = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&directory).expect("a directory");
            Self(directory)
        }

        /// A recording ffmpeg makes up: a second of silence and two of a tone, over and over.
        /// The file's extension chooses its format.
        pub async fn recording(&self, name: &str, seconds: u32) -> PathBuf {
            let path = self.0.join(name);
            let sound =
                format!("aevalsrc=0.5*sin(2*PI*220*t)*gt(mod(t\\,3)\\,1):s=16000:d={seconds}");
            let mut ffmpeg = Command::new("ffmpeg");
            ffmpeg
                .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
                .args(["-f", "lavfi", "-i"])
                .arg(sound)
                .args(rate_for(name))
                .arg(&path)
                .stdin(Stdio::null())
                .kill_on_drop(true);
            let made = within(&format!("making {name}"), ffmpeg.output())
                .await
                .expect("ffmpeg");
            assert!(made.status.success(), "{}", last_line(&made.stderr));
            path
        }
    }

    /// ffmpeg 9.1 never finishes encoding this sound as AAC at 16 kHz in one channel: it
    /// stops where the silence ends. At 44.1 kHz it does, and reading is what is tested.
    fn rate_for(name: &str) -> &'static [&'static str] {
        if name.ends_with(".m4a") {
            &["-ar", "44100"]
        } else {
            &[]
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    async fn all_samples(path: &Path) -> Result<Vec<i16>, Error> {
        let mut decoder = Decoder::open(path)?;
        let mut all = Vec::new();
        while let Some(samples) = decoder.read().await? {
            all.extend(samples);
        }
        Ok(all)
    }

    #[tokio::test]
    async fn samples_are_little_endian_pairs_however_the_reads_fall() {
        let (mut writer, mut reader) = tokio::io::duplex(64);
        let mut buffer = SampleBuffer::new();
        writer.write_all(&[0x01, 0x00, 0xff]).await.expect("write");
        assert_eq!(buffer.read(&mut reader).await.expect("read"), Some(vec![1]));
        writer.write_all(&[0xff, 0x00, 0x80]).await.expect("write");
        drop(writer);
        assert_eq!(
            buffer.read(&mut reader).await.expect("read"),
            Some(vec![-1, i16::MIN])
        );
        assert_eq!(buffer.read(&mut reader).await.expect("read"), None);
    }

    #[test]
    fn short_audio_is_padded_to_the_length_telegram_accepts() {
        assert_eq!(padded(&[7; 100]).len(), SHORTEST);
        assert_eq!(
            &padded(&[7; 100])[..101],
            [&[7_i16; 100][..], &[0]].concat()
        );
        assert_eq!(padded(&vec![7; SHORTEST + 1]).len(), SHORTEST + 1);
    }

    #[test]
    fn the_encoder_takes_mono_samples_at_the_shared_rate() {
        let arguments = encoder_arguments();
        let after = |flag: &str| {
            let at = arguments.iter().position(|a| a == flag).expect(flag);
            arguments.get(at + 1).map(String::as_str)
        };
        assert_eq!(after("-ar"), Some(SAMPLE_RATE.to_string().as_str()));
        assert_eq!(after("-ac"), Some("1"));
        assert_eq!(after("-c:a"), Some("libopus"));
        assert_eq!(arguments.last().map(String::as_str), Some("pipe:1"));
    }

    #[tokio::test]
    async fn samples_are_encoded_as_ogg_opus() {
        let tone: Vec<i16> = (0..SAMPLE_RATE)
            .map(|at| (8000.0 * (at as f32 * 0.1).sin()) as i16)
            .collect();
        let encoded = encode(&tone).await.expect("encoded audio");
        assert!(audio::is_ogg_opus(&encoded));
        // A second and a half at 24 kbit/s is 4500 bytes, and Ogg adds its headers.
        assert!((2000..10_000).contains(&encoded.len()), "{}", encoded.len());
    }

    #[tokio::test]
    async fn recordings_of_other_formats_are_read_as_samples() {
        let scratch = Scratch::new();
        for name in ["a.wav", "a.mp3", "a.flac", "a.m4a"] {
            let path = scratch.recording(name, 3).await;
            let samples = within(&format!("reading {name}"), all_samples(&path))
                .await
                .expect(name);
            // Compressed formats pad their ends by a few hundredths of a second.
            let seconds = samples.len() as f32 / SAMPLE_RATE as f32;
            assert!((2.9..3.2).contains(&seconds), "{name}: {seconds} s");
            let loud = samples.iter().filter(|s| s.abs() > 8000).count();
            assert!(
                loud > SAMPLE_RATE,
                "{name}: the tone is two of the three seconds"
            );
        }
    }

    #[tokio::test]
    async fn a_file_that_is_not_a_recording_is_refused_with_ffmpegs_reason() {
        let scratch = Scratch::new();
        // A colon is ffmpeg's own syntax; Windows allows none in a file's name.
        let name = if cfg!(windows) {
            "notes draft.mp3"
        } else {
            "notes: draft.mp3"
        };
        let path = scratch.0.join(name);
        std::fs::write(&path, "not audio at all").expect("a file");
        let error = all_samples(&path)
            .await
            .expect_err("no samples")
            .to_string();
        assert!(error.starts_with("ffmpeg could not read "), "{error}");
        assert!(error.contains(name), "{error}");
    }

    #[test]
    fn the_cause_is_ffmpegs_first_line_without_its_tag() {
        let said = b"[in#0 @ 0x5af2] Failed to find two frames.\nError opening input files\n";
        assert_eq!(first_complaint(said), "Failed to find two frames.");
        assert_eq!(first_complaint(b"Plain line\nlater"), "Plain line");
        assert_eq!(first_complaint(b""), "no reason given");
    }
}
