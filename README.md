# tstt

Speech to text from the command line. It works through Telegram's API, so the recognition runs in the cloud: your machine needs no model and no GPU.

You need a Telegram Premium account: Telegram offers transcription to Premium subscribers, and tstt has not been tested with a regular account.

What you dictate and the files you choose are sent to Telegram. Its [privacy policy](https://telegram.org/privacy#8-5-transcription-of-voice-and-video-messages-at-the-request-of-the-user) (section 8.5) says that it may rely on Google for voice-to-text and shares only the audio for that. The policy speaks of voice and video messages; it does not say which service handles uploaded files, which is the method tstt uses.

## Usage

```sh
tstt login      # sign in to Telegram, once
tstt talk.mp3   # print the text of a recording
tstt dictate    # type what you say into the focused window; run again to stop
tstt help       # everything else
```

It works in pipes like any other command: the text goes to standard output, and a recording
can come from standard input.

```sh
tstt talk.mp3 > talk.txt
curl -s https://example.com/talk.mp3 | tstt
tstt dictate > note.txt   # dictation goes to the file instead of being typed
tstt dictate | wl-copy    # or to the clipboard
```

## Formats

Telegram takes only Ogg/Opus files of up to 1 MiB. `tstt` sends those as they are and
converts everything else with ffmpeg. A long recording is sent in parts.

| Format | Sent as |
|---|---|
| Ogg/Opus (`.ogg`, `.opus`, `.oga`), up to 1 MiB | Original |
| Ogg/Opus, larger than 1 MiB | Converted |
| MP3 (`.mp3`) | Converted |
| WAV (`.wav`) | Converted |
| AAC (`.m4a`) | Converted |
| FLAC (`.flac`) | Converted |
| Ogg/Vorbis (`.ogg`) | Converted |
| WebM/Opus (`.webm`) | Converted |
| MP4 video (`.mp4`) | Converted (only its audio) |
| Anything else ffmpeg reads | Converted |

## Install

Download the archive for your system from the
[releases](https://github.com/tenyoru/tstt/releases), unpack it, and put `tstt` on your
`PATH`. Every system also needs [ffmpeg](https://ffmpeg.org).

| System | Archive | Typing dictated text |
|---|---|---|
| Linux, x86-64 | `tstt-…-x86_64-unknown-linux-gnu.tar.gz` | needs `wtype` (Wayland) or `xdotool` (X11) |
| macOS, Apple silicon | `tstt-…-aarch64-apple-darwin.tar.gz` | built in |
| macOS, Intel | `tstt-…-x86_64-apple-darwin.tar.gz` | built in |
| Windows, x86-64 | `tstt-…-x86_64-pc-windows-msvc.zip` | built in |

With [Nix](https://nixos.org), `just install` builds from source instead and brings ffmpeg,
wtype, and xdotool along.

Signing in asks once for an API ID and hash from <https://my.telegram.org>.

The macOS and Windows programs are built and tested automatically, but dictation on them has
not been tried by hand yet.
