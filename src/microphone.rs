//! The microphone, through whichever audio system the machine runs. cpal talks to PulseAudio
//! (which PipeWire answers to as well) when its socket is there, and to ALSA otherwise; on
//! other systems it has their own.

use std::time::Duration;

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use cpal::{
    BufferSize, Device, DeviceId, ErrorKind, FromSample, Sample as _, SampleFormat, SizedSample,
    Stream, StreamConfig, SupportedBufferSize, SupportedStreamConfig,
};
use tokio::sync::mpsc;

use crate::segment::SAMPLE_RATE;
use crate::telegram::Error;

/// What a microphone delivers: mono samples at [`SAMPLE_RATE`], or the reason it stopped.
pub type Heard = Result<Vec<i16>, String>;

/// How long the audio system gets to start the stream.
const START_PATIENCE: Duration = Duration::from_secs(5);
/// How often the samples are asked for.
const BLOCKS_A_SECOND: u32 = 25;

/// An open microphone. Its samples stop when it is dropped.
pub struct Microphone {
    _stream: Stream,
}

/// A microphone as `tstt microphones` shows it.
pub struct Listed {
    /// What `--microphone` takes: the audio system's name and the device's own, as cpal
    /// writes them (`pulseaudio:…`, `alsa:…`).
    pub id: String,
    pub name: String,
    pub default: bool,
}

/// The microphones of the audio system in use.
pub fn list() -> Result<Vec<Listed>, Error> {
    undisturbed(list_undisturbed)
}

fn list_undisturbed() -> Result<Vec<Listed>, Error> {
    let host = cpal::default_host();
    let default = host
        .default_input_device()
        .and_then(|device| device.id().ok());
    let mut listed = Vec::new();
    for device in host.input_devices()? {
        let Ok(id) = device.id() else {
            continue;
        };
        listed.push(Listed {
            name: name_of(&device),
            default: default.as_ref() == Some(&id),
            id: id.to_string(),
        });
    }
    Ok(listed)
}

/// Opens the microphone called `wanted`, or the default one, and sends what it hears to
/// `heard`. A name that matches nothing is an error: another microphone is never taken in
/// its place.
pub fn open(
    wanted: Option<&str>,
    heard: mpsc::UnboundedSender<Heard>,
) -> Result<Microphone, Error> {
    undisturbed(|| open_undisturbed(wanted, heard))
}

fn open_undisturbed(
    wanted: Option<&str>,
    heard: mpsc::UnboundedSender<Heard>,
) -> Result<Microphone, Error> {
    let device = find(wanted)?;
    let config = choose(&device)?;
    let stream = match config.sample_format() {
        SampleFormat::I16 => start::<i16>(&device, &config, heard),
        SampleFormat::F32 => start::<f32>(&device, &config, heard),
        SampleFormat::I32 => start::<i32>(&device, &config, heard),
        SampleFormat::U16 => start::<u16>(&device, &config, heard),
        SampleFormat::I8 => start::<i8>(&device, &config, heard),
        SampleFormat::U8 => start::<u8>(&device, &config, heard),
        format => {
            return Err(format!("{}: no support for {format} samples", name_of(&device)).into());
        }
    }
    .map_err(|error| format!("cannot record from {}: {error}", name_of(&device)))?;
    stream
        .play()
        .map_err(|error| format!("cannot record from {}: {error}", name_of(&device)))?;
    Ok(Microphone { _stream: stream })
}

/// Runs `work` with every signal held back, so that the threads it starts inherit that and
/// never receive one. cpal's PulseAudio client gives up its connection when a signal
/// interrupts its thread, and this process gets one whenever a program it ran ends (ffmpeg
/// for each piece, for one). Signals that arrive meanwhile are delivered afterwards.
#[cfg(unix)]
fn undisturbed<T>(work: impl FnOnce() -> T) -> T {
    use nix::sys::signal::{SigSet, SigmaskHow};

    let before = SigSet::all().thread_swap_mask(SigmaskHow::SIG_SETMASK);
    let done = work();
    if let Ok(before) = before {
        before.thread_set_mask().ok();
    }
    done
}

/// Other systems have no signals that interrupt a thread.
#[cfg(not(unix))]
fn undisturbed<T>(work: impl FnOnce() -> T) -> T {
    work()
}

fn name_of(device: &Device) -> String {
    match device.description() {
        Ok(description) => description.name().to_string(),
        Err(_) => "the microphone".to_string(),
    }
}

fn find(wanted: Option<&str>) -> Result<Device, Error> {
    let Some(wanted) = wanted else {
        return cpal::default_host()
            .default_input_device()
            .ok_or_else(|| "no microphone was found".into());
    };
    let missing = || format!("no microphone is called `{wanted}`; `tstt microphones` lists them");
    // `alsa:…` or `pulseaudio:…` names the audio system too.
    if let Ok(id) = wanted.parse::<DeviceId>() {
        let host = cpal::host_from_id(id.host())?;
        return host
            .device_by_id(&id)
            .filter(Device::supports_input)
            .ok_or_else(|| missing().into());
    }
    cpal::default_host()
        .input_devices()?
        .find(|device| device.id().is_ok_and(|id| id.id() == wanted) || name_of(device) == wanted)
        .ok_or_else(|| missing().into())
}

/// The configuration closest to what is sent: the program's own rate, one channel, 16 bits.
/// A device that cannot do the rate is taken as it comes, and resampled.
fn choose(device: &Device) -> Result<SupportedStreamConfig, Error> {
    let rate = u32::try_from(SAMPLE_RATE)?;
    let closest = device
        .supported_input_configs()?
        .filter_map(|range| range.try_with_sample_rate(rate))
        .filter_map(|config| Some((format_rank(config.sample_format())?, config)))
        .min_by_key(|(rank, config)| (config.channels(), *rank))
        .map(|(_, config)| config);
    match closest {
        Some(config) => Ok(config),
        None => Ok(device.default_input_config()?),
    }
}

/// Formats in the order they are preferred; `None` for those not read.
fn format_rank(format: SampleFormat) -> Option<u8> {
    match format {
        SampleFormat::I16 => Some(0),
        SampleFormat::F32 => Some(1),
        SampleFormat::I32 => Some(2),
        SampleFormat::U16 => Some(3),
        SampleFormat::I8 => Some(4),
        SampleFormat::U8 => Some(5),
        _ => None,
    }
}

fn start<T>(
    device: &Device,
    config: &SupportedStreamConfig,
    heard: mpsc::UnboundedSender<Heard>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample,
    i16: FromSample<T>,
{
    let blocks = *config.buffer_size();
    let mut config: StreamConfig = config.config();
    // Left to itself the audio system hands samples over a second or more late, and so
    // would every pause be noticed.
    if let SupportedBufferSize::Range { min, max } = blocks {
        let block = config.sample_rate / BLOCKS_A_SECOND;
        config.buffer_size = BufferSize::Fixed(block.clamp(min, max));
    }
    let channels = usize::from(config.channels);
    let mut resampler = Resampler::new(config.sample_rate as usize, SAMPLE_RATE);
    let failed = heard.clone();
    device.build_input_stream(
        config,
        move |samples: &[T], _: &cpal::InputCallbackInfo| {
            heard
                .send(Ok(resampler.feed(&mono(samples, channels))))
                .ok();
        },
        move |error: cpal::Error| {
            // A glitch or a change of route leaves the stream running.
            let goes_on = matches!(
                error.kind(),
                ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied
            );
            if !goes_on {
                failed.send(Err(error.to_string())).ok();
            }
        },
        Some(START_PATIENCE),
    )
}

/// One channel from several, as their mean.
fn mono<T>(interleaved: &[T], channels: usize) -> Vec<i16>
where
    T: SizedSample,
    i16: FromSample<T>,
{
    let count = i32::try_from(channels).unwrap_or(1).max(1);
    interleaved
        .chunks_exact(channels.max(1))
        .map(|frame| {
            let sum: i32 = frame
                .iter()
                .map(|&sample| i32::from(i16::from_sample(sample)))
                .sum();
            i16::try_from(sum / count).unwrap_or(0)
        })
        .collect()
}

/// Brings samples to another rate by drawing a line between neighbours. That is enough for
/// speech from a microphone, and it is only used for a device that cannot record at the
/// program's rate itself.
struct Resampler {
    from: usize,
    to: usize,
    /// The last sample of the previous block, which the first new samples lie after.
    last: i16,
    /// Where the next output sample lies after `last`, in units of 1/`to` of an input sample.
    phase: usize,
}

impl Resampler {
    fn new(from: usize, to: usize) -> Self {
        Self {
            from,
            to,
            last: 0,
            phase: 0,
        }
    }

    fn feed(&mut self, input: &[i16]) -> Vec<i16> {
        if self.from == self.to {
            return input.to_vec();
        }
        // Sample 0 is `last`, and sample n is `input[n - 1]`.
        let at = |index: usize| match index.checked_sub(1) {
            Some(index) => input.get(index).copied().unwrap_or(self.last),
            None => self.last,
        };
        let mut output = Vec::with_capacity(input.len() * self.to / self.from + 1);
        let mut position = self.phase;
        while position / self.to < input.len() {
            let (before, after) = (at(position / self.to), at(position / self.to + 1));
            let along = (position % self.to) as f32 / self.to as f32;
            let value = f32::from(before) + (f32::from(after) - f32::from(before)) * along;
            output.push(value.round() as i16);
            position += self.from;
        }
        self.phase = position - input.len() * self.to;
        self.last = input.last().copied().unwrap_or(self.last);
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn threads_started_undisturbed_receive_no_signals() {
        use nix::sys::signal::{SigSet, Signal};

        let chld_blocked = || SigSet::thread_get_mask().map(|mask| mask.contains(Signal::SIGCHLD));
        let in_thread =
            undisturbed(|| std::thread::spawn(chld_blocked).join().expect("the thread"));
        assert_eq!(in_thread, Ok(true));
        // The caller gets its signals as before.
        assert_eq!(chld_blocked(), Ok(false));
    }

    #[test]
    fn several_channels_become_their_mean() {
        assert_eq!(mono(&[100_i16, 300, -50, 50], 2), [200, 0]);
        assert_eq!(mono(&[7_i16, 8, 9], 1), [7, 8, 9]);
        // A frame the block ends in the middle of is left out.
        assert_eq!(mono(&[1_i16, 3, 5], 2), [2]);
    }

    #[test]
    fn other_sample_formats_are_read_as_sixteen_bits() {
        assert_eq!(mono(&[0.5_f32, -1.0], 1), [16384, i16::MIN]);
        assert_eq!(mono(&[u16::MAX, 0], 1), [i16::MAX, i16::MIN]);
        assert_eq!(mono(&[1_i32 << 30], 1), [1 << 14]);
    }

    #[test]
    fn the_same_rate_is_left_alone() {
        let mut resampler = Resampler::new(48_000, 48_000);
        assert_eq!(resampler.feed(&[1, -2, 3]), [1, -2, 3]);
    }

    #[test]
    fn a_ramp_stays_a_ramp_at_three_times_the_rate() {
        let mut resampler = Resampler::new(16_000, 48_000);
        // After the silence before the first sample: 0, then up by a third of 300 each time.
        assert_eq!(
            resampler.feed(&[0, 300, 600]),
            [0, 0, 0, 0, 100, 200, 300, 400, 500]
        );
        assert_eq!(resampler.feed(&[900]), [600, 700, 800]);
    }

    #[test]
    fn the_length_follows_the_rates() {
        for (from, to) in [(44_100, 48_000), (16_000, 48_000), (96_000, 48_000)] {
            let mut resampler = Resampler::new(from, to);
            let second = vec![1000_i16; from];
            let out: usize = second
                .chunks(441)
                .map(|block| resampler.feed(block).len())
                .sum();
            assert!(out.abs_diff(to) <= 1, "{from} -> {to}: {out}");
        }
    }

    #[test]
    fn blocks_of_any_size_give_the_same_samples() {
        let input: Vec<i16> = (0..2000)
            .map(|at| ((at * 37) % 2001 - 1000) as i16)
            .collect();
        let mut whole = Resampler::new(44_100, 48_000);
        let at_once = whole.feed(&input);
        let mut parted = Resampler::new(44_100, 48_000);
        let in_blocks: Vec<i16> = input
            .chunks(77)
            .flat_map(|block| parted.feed(block))
            .collect();
        assert_eq!(in_blocks, at_once);
    }

    #[test]
    fn formats_are_ranked_and_unknown_ones_refused() {
        assert!(format_rank(SampleFormat::I16) < format_rank(SampleFormat::F32));
        assert_eq!(format_rank(SampleFormat::F64), None);
    }
}
