//! Cuts the microphone's samples into pieces at the speaker's pauses, so that a piece can be
//! transcribed while the next one is still being spoken.
//!
//! A frame is loud when it is well above the quietest frames of the last seconds. That level is
//! measured, not assumed, because microphones and rooms differ by orders of magnitude.

use std::collections::VecDeque;

/// The rate of a Telegram voice message. Recognition is worse on audio made from fewer
/// samples: a word the server got right in 13 of 14 uploads at this rate, it got right in
/// 4 of 14 at 16 kHz.
pub const SAMPLE_RATE: usize = 48_000;

const FRAME_MILLISECONDS: usize = 20;
const FRAME: usize = SAMPLE_RATE * FRAME_MILLISECONDS / 1000;

const fn frames(milliseconds: usize) -> usize {
    milliseconds / FRAME_MILLISECONDS
}

/// The silence that ends a piece: longer than the gaps inside a sentence.
const PAUSE: usize = frames(500);
/// Someone who speaks for this long without such a pause gets a piece at a shorter one.
const LONG_SPEECH: usize = frames(12_000);
const SHORT_PAUSE: usize = frames(300);
/// Less than this is a click or a cough, not a word.
const LEAST_SPEECH: usize = frames(200);
/// What is kept of the silence before speech, so that a soft first sound is not cut off.
const LEAD: usize = frames(300);
/// A recording in which nothing loud was found is still sent whole when it is this long.
const SHORTEST_UNSORTED: usize = SAMPLE_RATE;

const HISTORY: usize = frames(10_000);
/// The background is the level that this share of the recent frames stay under.
const BACKGROUND_SHARE: usize = 20;
const LOUDER_THAN_BACKGROUND: f32 = 3.0;
/// Below this (about -55 dBFS) a frame is silence whatever the background is.
const QUIETEST_SPEECH: f32 = 60.0;

#[derive(Default)]
pub struct Segmenter {
    /// Samples that do not fill a frame yet.
    partial: Vec<i16>,
    piece: Vec<i16>,
    /// Loud frames in the piece.
    speech: usize,
    /// The piece's length, in frames, when its first loud frame came.
    speech_began: usize,
    /// Quiet frames at the piece's end.
    quiet: usize,
    levels: VecDeque<f32>,
    sorted: Vec<f32>,
    /// A piece was cut, so loud and quiet are told apart on this microphone and what is quiet
    /// can be dropped. Until then everything is kept: at worst the recording is sent whole.
    proven: bool,
    /// Set for a recording that is cut only to fit the uploads: no silence is dropped.
    keep_everything: bool,
    /// A piece ends at this length when no pause came before.
    longest: Option<usize>,
}

impl Segmenter {
    /// For dictation: the silence between pieces is dropped, and someone who never pauses
    /// gets a piece every `longest` samples.
    pub fn dropping_silence(longest: usize) -> Self {
        Self {
            longest: Some(longest),
            ..Self::default()
        }
    }

    /// For a file: cuts at pauses without dropping any sound, in pieces of at most `longest`
    /// samples.
    pub fn keeping_everything(longest: usize) -> Self {
        Self {
            keep_everything: true,
            longest: Some(longest),
            ..Self::default()
        }
    }

    /// Takes the next samples and returns the pieces they complete.
    pub fn push(&mut self, samples: &[i16]) -> Vec<Vec<i16>> {
        self.partial.extend_from_slice(samples);
        let partial = std::mem::take(&mut self.partial);
        let (whole, rest) = partial.as_chunks::<FRAME>();
        self.partial = rest.to_vec();
        whole.iter().filter_map(|frame| self.frame(frame)).collect()
    }

    /// The end of the recording: what was said since the last piece, if anything.
    pub fn finish(mut self) -> Option<Vec<i16>> {
        self.piece.append(&mut self.partial);
        let unsorted = !self.proven && self.piece.len() >= SHORTEST_UNSORTED;
        let kept = self.keep_everything && !self.piece.is_empty();
        (self.speech >= LEAST_SPEECH || unsorted || kept).then_some(self.piece)
    }

    fn frame(&mut self, frame: &[i16]) -> Option<Vec<i16>> {
        let level = level(frame);
        if self.levels.len() == HISTORY {
            self.levels.pop_front();
        }
        self.levels.push_back(level);
        let loud = level > (self.background() * LOUDER_THAN_BACKGROUND).max(QUIETEST_SPEECH);

        if loud && self.speech == 0 {
            self.speech_began = self.piece.len() / FRAME;
        }
        self.piece.extend_from_slice(frame);
        if self
            .longest
            .is_some_and(|longest| self.piece.len() + FRAME > longest)
        {
            return Some(self.cut());
        }
        if loud {
            self.speech += 1;
            self.quiet = 0;
            return None;
        }
        self.quiet += 1;

        let spoken = (self.piece.len() / FRAME).saturating_sub(self.speech_began);
        let pause = if self.speech >= LEAST_SPEECH && spoken > LONG_SPEECH {
            SHORT_PAUSE
        } else {
            PAUSE
        };
        if self.quiet < pause {
            return None;
        }
        if self.speech >= LEAST_SPEECH {
            self.proven = true;
            return Some(self.cut());
        }
        if self.proven && !self.keep_everything {
            // Silence, or a noise too short to be a word: only the lead of the next piece.
            let surplus = self.piece.len().saturating_sub(LEAD * FRAME);
            self.piece.drain(..surplus);
            self.speech = 0;
        }
        None
    }

    fn cut(&mut self) -> Vec<i16> {
        self.speech = 0;
        self.quiet = 0;
        std::mem::take(&mut self.piece)
    }

    fn background(&mut self) -> f32 {
        self.sorted.clear();
        self.sorted.extend(&self.levels);
        let at = self.sorted.len() / BACKGROUND_SHARE;
        match self.sorted.get(at) {
            Some(_) => *self.sorted.select_nth_unstable_by(at, f32::total_cmp).1,
            None => 0.0,
        }
    }
}

/// The root mean square of a frame, on the scale of its 16-bit samples.
fn level(frame: &[i16]) -> f32 {
    let energy: f32 = frame
        .iter()
        .map(|&sample| f32::from(sample) * f32::from(sample))
        .sum();
    (energy / frame.len() as f32).sqrt()
}

/// Joins pieces into parts as long as one upload can be, for a recording that needs several:
/// a part ends at the last pause that still fits.
pub struct Joiner {
    longest: usize,
    part: Vec<i16>,
}

impl Joiner {
    pub fn new(longest: usize) -> Self {
        Self {
            longest,
            part: Vec::new(),
        }
    }

    /// Adds the next piece and returns the parts that are now complete.
    pub fn add(&mut self, piece: Vec<i16>) -> Vec<Vec<i16>> {
        let mut parts = Vec::new();
        if !self.part.is_empty() && self.part.len() + piece.len() > self.longest {
            parts.push(std::mem::take(&mut self.part));
        }
        self.part.extend(piece);
        while self.part.len() > self.longest {
            let rest = self.part.split_off(self.longest);
            parts.push(std::mem::replace(&mut self.part, rest));
        }
        parts
    }

    /// What is left at the recording's end.
    pub fn finish(&mut self) -> Option<Vec<i16>> {
        let part = std::mem::take(&mut self.part);
        (!part.is_empty()).then_some(part)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MILLISECOND: usize = SAMPLE_RATE / 1000;

    /// A made-up recording: syllables of a tone with short gaps, over a steady background.
    struct Recording {
        samples: Vec<i16>,
        background: i32,
        seed: u32,
    }

    impl Recording {
        fn over_background(background: i32) -> Self {
            Self {
                samples: Vec::new(),
                background,
                seed: 1,
            }
        }

        fn silent_room() -> Self {
            Self::over_background(0)
        }

        fn noise(&mut self) -> i32 {
            if self.background == 0 {
                return 0;
            }
            self.seed = self
                .seed
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            (self.seed >> 16) as i32 % (2 * self.background) - self.background
        }

        fn sample(&mut self, tone: f32) -> i16 {
            let value = tone as i32 + self.noise();
            i16::try_from(value).expect("a sample in range")
        }

        fn quiet(mut self, milliseconds: usize) -> Self {
            for _ in 0..milliseconds * MILLISECOND {
                let sample = self.sample(0.0);
                self.samples.push(sample);
            }
            self
        }

        /// Syllables of 240 ms with gaps of 60 ms, as speech has between its sounds.
        fn speech(mut self, milliseconds: usize) -> Self {
            for at in 0..milliseconds * MILLISECOND {
                let in_syllable = at % (300 * MILLISECOND) < 240 * MILLISECOND;
                let phase = at as f32 * 220.0 * std::f32::consts::TAU / SAMPLE_RATE as f32;
                let tone = if in_syllable {
                    8000.0 * phase.sin()
                } else {
                    0.0
                };
                let sample = self.sample(tone);
                self.samples.push(sample);
            }
            self
        }

        /// Feeds the recording in blocks that do not line up with frames, as a pipe would.
        fn cut(self) -> (Vec<Vec<i16>>, Option<Vec<i16>>) {
            let mut segmenter = Segmenter::default();
            let mut pieces = Vec::new();
            for block in self.samples.chunks(777) {
                pieces.extend(segmenter.push(block));
            }
            (pieces, segmenter.finish())
        }
    }

    fn milliseconds(piece: &[i16]) -> usize {
        piece.len() / MILLISECOND
    }

    #[test]
    fn a_pause_ends_a_piece_while_the_recording_goes_on() {
        let (pieces, rest) = Recording::silent_room()
            .quiet(500)
            .speech(1500)
            .quiet(1000)
            .speech(1500)
            .cut();
        assert_eq!(pieces.len(), 1);
        // The silence before, the speech up to its last syllable, and the pause that ended it.
        assert_eq!(milliseconds(&pieces[0]), 500 + 1440 + 500);
        assert!(rest.is_some(), "the second sentence is still to come");
    }

    #[test]
    fn the_gaps_inside_speech_do_not_end_a_piece() {
        let (pieces, rest) = Recording::silent_room()
            .speech(5000)
            .quiet(400)
            .speech(3000)
            .cut();
        assert!(pieces.is_empty());
        assert_eq!(rest.map(|rest| milliseconds(&rest)), Some(8400));
    }

    #[test]
    fn long_speech_is_cut_at_a_shorter_pause() {
        let (pieces, _) = Recording::silent_room()
            .speech(13_000)
            .quiet(400)
            .speech(1000)
            .cut();
        assert_eq!(pieces.len(), 1);
        assert_eq!(milliseconds(&pieces[0]), 13_000 + 300);
    }

    #[test]
    fn speech_is_found_over_a_steady_background() {
        let (pieces, rest) = Recording::over_background(600)
            .quiet(1000)
            .speech(1500)
            .quiet(1000)
            .speech(1500)
            .quiet(1000)
            .cut();
        assert_eq!(pieces.len(), 2);
        assert_eq!(rest, None);
    }

    #[test]
    fn silence_between_pieces_is_dropped_but_for_a_lead() {
        let (pieces, rest) = Recording::over_background(100)
            .speech(1500)
            .quiet(6000)
            .speech(1500)
            .quiet(3000)
            .cut();
        assert_eq!(pieces.len(), 2);
        // The lead, the speech, and the pause; not the six seconds before.
        assert_eq!(milliseconds(&pieces[1]), 300 + 1440 + 500);
        assert_eq!(rest, None, "the silence at the end is not a piece");
    }

    #[test]
    fn a_click_is_not_a_piece() {
        let (pieces, rest) = Recording::silent_room()
            .speech(1500)
            .quiet(1000)
            .speech(40)
            .quiet(2000)
            .cut();
        assert_eq!(pieces.len(), 1);
        assert_eq!(rest, None);
    }

    #[test]
    fn a_short_word_is_a_piece() {
        let (pieces, _) = Recording::silent_room()
            .quiet(200)
            .speech(300)
            .quiet(700)
            .cut();
        assert_eq!(pieces.len(), 1);
        assert_eq!(milliseconds(&pieces[0]), 200 + 240 + 500);
    }

    #[test]
    fn a_recording_with_nothing_loud_is_kept_whole() {
        let (pieces, rest) = Recording::over_background(20).quiet(4000).cut();
        assert!(pieces.is_empty());
        assert_eq!(rest.map(|rest| milliseconds(&rest)), Some(4000));
    }

    #[test]
    fn a_moment_of_silence_is_nothing() {
        let (pieces, rest) = Recording::over_background(20).quiet(800).cut();
        assert!(pieces.is_empty());
        assert_eq!(rest, None);
    }

    /// Cuts a recording for uploads of at most `longest_ms`, keeping everything.
    fn cut_whole(recording: Recording, longest_ms: usize) -> Vec<Vec<i16>> {
        let mut segmenter = Segmenter::keeping_everything(longest_ms * MILLISECOND);
        let mut pieces = Vec::new();
        for block in recording.samples.chunks(777) {
            pieces.extend(segmenter.push(block));
        }
        pieces.extend(segmenter.finish());
        pieces
    }

    #[test]
    fn a_recording_cut_for_uploads_loses_no_sample() {
        let recording = Recording::over_background(100)
            .speech(1500)
            .quiet(6000)
            .speech(40)
            .quiet(2000)
            .speech(1500)
            .quiet(3000);
        let samples = recording.samples.clone();
        let pieces = cut_whole(recording, 60_000);
        assert!(pieces.len() >= 2, "it is cut at its pauses");
        assert_eq!(pieces.concat(), samples);
    }

    #[test]
    fn sound_without_a_pause_is_cut_at_the_longest_length() {
        let recording = Recording::silent_room().speech(10_000);
        let samples = recording.samples.clone();
        let pieces = cut_whole(recording, 4000);
        let lengths: Vec<_> = pieces.iter().map(|piece| milliseconds(piece)).collect();
        assert_eq!(lengths, [4000, 4000, 2000]);
        assert_eq!(pieces.concat(), samples);
    }

    #[test]
    fn pieces_are_joined_up_to_the_longest_part() {
        let mut joiner = Joiner::new(10);
        assert_eq!(joiner.add(vec![1; 4]), [[0_i16; 0]; 0]);
        assert_eq!(joiner.add(vec![2; 4]), [[0_i16; 0]; 0]);
        // The third piece does not fit: the part ends at the pause before it.
        assert_eq!(joiner.add(vec![3; 4]), [[1, 1, 1, 1, 2, 2, 2, 2]]);
        assert_eq!(joiner.finish(), Some(vec![3; 4]));
        assert_eq!(joiner.finish(), None);
    }

    #[test]
    fn a_piece_longer_than_a_part_is_split() {
        let mut joiner = Joiner::new(10);
        assert_eq!(joiner.add(vec![1; 3]), [[0_i16; 0]; 0]);
        let parts = joiner.add(vec![2; 25]);
        let lengths: Vec<_> = parts.iter().map(Vec::len).collect();
        assert_eq!(lengths, [3, 10, 10]);
        assert_eq!(joiner.finish(), Some(vec![2; 5]));
    }

    #[test]
    fn dictation_without_a_pause_is_cut_at_the_longest_length_too() {
        let recording = Recording::silent_room().speech(10_000);
        let mut segmenter = Segmenter::dropping_silence(4000 * MILLISECOND);
        let pieces = segmenter.push(&recording.samples);
        let lengths: Vec<_> = pieces.iter().map(|piece| milliseconds(piece)).collect();
        assert_eq!(lengths, [4000, 4000]);
    }
}
