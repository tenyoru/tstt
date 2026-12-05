//! Dictation: one invocation listens to the microphone until a second one stops it, and what
//! is said is typed into the focused window, a sentence or so at a time.
//!
//! The first invocation is the session. A second invocation only reaches it, which is the
//! signal to stop (`toggle.rs`). The session cuts what it hears at the speaker's pauses and
//! sends each piece to Telegram as soon as it is complete, so the text of one sentence
//! arrives while the next is being spoken.

use std::future::Future;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use crate::feedback::Feedback;
use crate::microphone::{self, Heard};
use crate::segment::Segmenter;
use crate::telegram::{Error, Telegram};
use crate::toggle::Toggle;
use crate::typing::type_text;
use crate::{ffmpeg, store};

/// A session that is forgotten must not listen for ever.
const LONGEST_RECORDING: Duration = Duration::from_secs(300);
const CONNECTION_PATIENCE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// Typed into the focused window; progress is shown as desktop notifications.
    Type,
    /// Printed on stdout; progress goes to stderr.
    Print,
}

/// `microphone` names the one to listen to; without it the default one is taken. With
/// `notify`, progress is shown as desktop notifications instead of lines on stderr.
pub async fn run(
    database: PathBuf,
    output: Output,
    microphone: Option<String>,
    notify: bool,
) -> Result<(), Error> {
    if Toggle::stop_running().await? {
        return Ok(());
    }
    let toggle = Toggle::claim()?;

    let mut feedback = Feedback::new(notify);
    // Leaving `session` drops the microphone: a session that is told to quit stops listening.
    let wanted = microphone.as_deref();
    let result = tokio::select! {
        result = session(&database, &toggle, output, wanted, &mut feedback) => result,
        signal = interrupted() => match signal {
            Ok(()) => Err("interrupted".into()),
            Err(error) => Err(error.into()),
        },
    };
    if let Err(error) = &result
        && !crate::closed_pipe(error)
    {
        feedback
            .show("Dictation failed", &error.to_string(), 8000)
            .await;
    }
    result
}

/// Resolves when the process is asked to quit: Ctrl+C, `kill`, or the end of the login session.
#[cfg(unix)]
async fn interrupted() -> io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
        _ = hangup.recv() => {}
    }
    Ok(())
}

/// Resolves when the process is asked to quit with Ctrl+C.
#[cfg(not(unix))]
async fn interrupted() -> io::Result<()> {
    tokio::signal::ctrl_c().await
}

async fn session(
    database: &Path,
    toggle: &Toggle,
    output: Output,
    wanted: Option<&str>,
    feedback: &mut Feedback,
) -> Result<(), Error> {
    let credentials = store::load(database)
        .await?
        .ok_or("not set up: run `tstt login` first")?;
    let (hearing, heard) = mpsc::unbounded_channel();
    let microphone = microphone::open(wanted, hearing)?;
    let how_to_finish = match output {
        Output::Type => "Press the key again to finish.",
        Output::Print => "Run `tstt dictate` again to finish.",
    };
    feedback.show("Recording", how_to_finish, 0).await;

    let (pieces, spoken) = mpsc::unbounded_channel();
    let (stopping, mut stopped) = oneshot::channel();
    let recording = record(
        microphone,
        heard,
        toggle.stopped(),
        LONGEST_RECORDING,
        pieces,
        stopping,
    );
    let writing = write_pieces(database, credentials.api_id, spoken, output);
    tokio::pin!(recording, writing);
    let (mut ended, mut announced) = (None, false);
    let anything = loop {
        tokio::select! {
            recorded = &mut recording, if ended.is_none() => ended = Some(recorded?),
            _ = &mut stopped, if !announced => {
                announced = true;
                feedback.show("Transcribing", "", 0).await;
            }
            // Ends after the recording does: only then is the last piece known.
            written = &mut writing => break written?,
        }
    };

    if ended == Some(Ended::ByItself) {
        // Whoever is still speaking should learn that nobody listens any more.
        feedback
            .show(
                "Dictation stopped",
                "Listening ended by itself; the limit is five minutes.",
                8000,
            )
            .await;
    } else if anything {
        feedback.close().await;
    } else {
        feedback
            .show("No words were recognized", "Nothing was typed.", 3000)
            .await;
    }
    Ok(())
}

/// Transcribes the pieces in the order they were spoken and writes each one out as its text
/// arrives. Returns whether there was any text.
async fn write_pieces(
    database: &Path,
    api_id: i32,
    mut spoken: mpsc::UnboundedReceiver<Vec<i16>>,
    output: Output,
) -> Result<bool, Error> {
    // The recording goes on meanwhile; pieces wait in the channel.
    let connecting = Telegram::connect_signed_in(database, api_id);
    let mut telegram = tokio::time::timeout(CONNECTION_PATIENCE, connecting)
        .await
        .map_err(|_| "could not reach Telegram")??;

    let mut anything = false;
    while let Some(piece) = spoken.recv().await {
        let audio = ffmpeg::encode(&piece).await?;
        let transcribed = telegram.transcribe(audio, |_| {}).await?;
        let Some(text) = joined(transcribed.text.trim(), anything) else {
            continue;
        };
        match output {
            Output::Type => type_text(&text).await?,
            Output::Print => {
                let mut stdout = io::stdout().lock();
                write!(stdout, "{text}")?;
                stdout.flush()?;
            }
        }
        anything = true;
    }
    if anything && output == Output::Print {
        writeln!(io::stdout())?;
    }
    Ok(anything)
}

/// A piece's text as it is appended to what was already written.
fn joined(text: &str, after_text: bool) -> Option<String> {
    match (text, after_text) {
        ("", _) => None,
        (text, false) => Some(text.to_string()),
        (text, true) => Some(format!(" {text}")),
    }
}

/// How a recording ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// A second invocation asked for it.
    Stopped,
    /// The length limit was reached.
    ByItself,
}

/// Sends each piece of speech as its pause completes it, until `stop` resolves (a second
/// invocation asked) or `longest` has passed. `microphone` is what keeps `heard` coming, and
/// it is dropped to stop listening; `stopping` is told when that is done.
async fn record<M>(
    microphone: M,
    mut heard: mpsc::UnboundedReceiver<Heard>,
    stop: impl Future<Output = ()>,
    longest: Duration,
    pieces: mpsc::UnboundedSender<Vec<i16>>,
    stopping: oneshot::Sender<()>,
) -> Result<Ended, Error> {
    let mut segmenter = Segmenter::dropping_silence(ffmpeg::LONGEST);
    let limit = tokio::time::sleep(longest);
    tokio::pin!(limit, stop);
    let ended = loop {
        tokio::select! {
            samples = heard.recv() => match samples {
                Some(Ok(samples)) => {
                    for piece in segmenter.push(&samples) {
                        pieces.send(piece).ok();
                    }
                }
                Some(Err(reason)) => return Err(format!("the microphone stopped: {reason}").into()),
                None => return Err("the microphone stopped".into()),
            },
            () = &mut stop => break Ended::Stopped,
            () = &mut limit => break Ended::ByItself,
        }
    };
    drop(microphone);
    // What was said up to the stop is already here; nothing is waited for.
    while let Ok(Ok(samples)) = heard.try_recv() {
        for piece in segmenter.push(&samples) {
            pieces.send(piece).ok();
        }
    }
    stopping.send(()).ok();
    if let Some(piece) = segmenter.finish() {
        pieces.send(piece).ok();
    }
    Ok(ended)
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::segment::SAMPLE_RATE;

    #[test]
    fn pieces_are_joined_with_spaces_and_empty_ones_skipped() {
        assert_eq!(joined("First.", false), Some("First.".to_string()));
        assert_eq!(joined("Second.", true), Some(" Second.".to_string()));
        assert_eq!(joined("", false), None);
        assert_eq!(joined("", true), None);
    }

    /// A second of a tone after `quiet_ms` of silence, as a microphone would deliver it.
    fn said_after(quiet_ms: usize) -> Vec<i16> {
        let quiet = vec![0_i16; quiet_ms * SAMPLE_RATE / 1000];
        let tone = (0..SAMPLE_RATE).map(|at| {
            // Syllables with gaps, so that the background stays measurable.
            let in_syllable = at % (SAMPLE_RATE * 3 / 10) < SAMPLE_RATE * 24 / 100;
            let wave = (at as f32 * 220.0 * std::f32::consts::TAU / SAMPLE_RATE as f32).sin();
            if in_syllable {
                (8000.0 * wave) as i16
            } else {
                0
            }
        });
        quiet.into_iter().chain(tone).collect()
    }

    /// Runs `record` on what `hear` sends, and collects the pieces. The stop comes after
    /// `stop_after`: at once for no time at all, never for `None`.
    async fn recorded(
        hear: impl FnOnce(&mpsc::UnboundedSender<Heard>),
        longest: Duration,
        stop_after: Option<Duration>,
    ) -> (Result<Ended, Error>, Vec<Vec<i16>>) {
        let (hearing, heard) = mpsc::unbounded_channel();
        let (pieces, mut spoken) = mpsc::unbounded_channel();
        let (stopping, _stopped) = oneshot::channel();
        hear(&hearing);
        let stop = async {
            match stop_after {
                Some(delay) => tokio::time::sleep(delay).await,
                None => std::future::pending().await,
            }
        };
        // The sender stands in for the microphone: dropping either ends the samples.
        let ended = record(hearing, heard, stop, longest, pieces, stopping).await;
        let mut collected = Vec::new();
        while let Some(piece) = spoken.recv().await {
            collected.push(piece);
        }
        (ended, collected)
    }

    const NEVER: Duration = Duration::from_secs(3600);

    #[tokio::test]
    async fn a_second_invocation_ends_the_recording_with_what_was_said() {
        let hear = |hearing: &mpsc::UnboundedSender<Heard>| {
            // A sentence and its pause, then one that the stop cuts short.
            for block in said_after(300).chunks(4096) {
                hearing.send(Ok(block.to_vec())).expect("heard");
            }
            for block in said_after(1000).chunks(4096) {
                hearing.send(Ok(block.to_vec())).expect("heard");
            }
        };
        let (ended, pieces) = recorded(hear, NEVER, Some(Duration::from_millis(50))).await;
        assert_eq!(ended.expect("a recording"), Ended::Stopped);
        assert_eq!(pieces.len(), 2, "one at the pause, one at the stop");
    }

    #[tokio::test]
    async fn what_was_heard_before_the_stop_is_not_lost() {
        let hear = |hearing: &mpsc::UnboundedSender<Heard>| {
            for block in [said_after(300), said_after(1000)].concat().chunks(4096) {
                hearing.send(Ok(block.to_vec())).expect("heard");
            }
        };
        let (ended, pieces) = recorded(hear, NEVER, Some(Duration::ZERO)).await;
        assert_eq!(ended.expect("a recording"), Ended::Stopped);
        assert_eq!(
            pieces.len(),
            2,
            "both sentences, though the stop came first"
        );
    }

    #[tokio::test]
    async fn listening_ends_by_itself_at_the_limit() {
        let hear = |hearing: &mpsc::UnboundedSender<Heard>| {
            hearing.send(Ok(said_after(300))).expect("heard");
        };
        let started = std::time::Instant::now();
        let (ended, pieces) = recorded(hear, Duration::from_millis(100), None).await;
        assert_eq!(ended.expect("a recording"), Ended::ByItself);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(pieces.len(), 1, "what was said before the limit");
    }

    #[tokio::test]
    async fn a_microphone_that_fails_ends_the_session_with_its_reason() {
        let hear = |hearing: &mpsc::UnboundedSender<Heard>| {
            hearing.send(Ok(said_after(300))).expect("heard");
            hearing.send(Err("unplugged".to_string())).expect("heard");
        };
        let (ended, _) = recorded(hear, NEVER, None).await;
        let error = ended.expect_err("no recording").to_string();
        assert_eq!(error, "the microphone stopped: unplugged");
    }
}
