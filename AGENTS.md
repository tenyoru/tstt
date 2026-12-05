# tstt

tstt is a command-line program, written in Rust, that turns speech into text with Telegram's
server-side speech recognition. It signs in as a user account (bots cannot call the
transcription methods), uploads Ogg/Opus audio with `messages.transcribeAudioFile`, and takes the
text the server returns or pushes in `updateTranscribedAudioFile` updates.

- `tstt login` opens a terminal interface (Ratatui) that signs in and closes; it is needed once.
  It asks for the API ID and hash when none are stored, then for the phone number, the login
  code, and the two-step password.
- `tstt FILE` prints the text of a recording on stdout; notes and errors go to stderr. An
  Ogg/Opus file of at most 1 MiB is uploaded as it is. Any other sound or video file ffmpeg
  can read is converted, and one longer than four minutes is sent in parts cut at pauses:
  each part's text is a line. `tstt -` reads the recording from standard input.
- `tstt dictate` is a toggle for a key binding: the first run listens to the microphone and the
  second stops it. What is said arrives piece by piece, each one a couple of seconds after
  the pause that ends it. It is typed into the focused window, unless standard output is a
  pipe or a file: then it is written there. `--type` and `--print` say which, whatever
  standard output is.
- `tstt` alone opens the interface and keeps it open after the sign-in, to transcribe the files
  whose paths are entered. On exit it prints the last transcript to stdout. With a recording
  piped in (`… | tstt`, `tstt < file`) it transcribes that instead.
- It behaves in a pipeline as other commands do: text on stdout, everything else on stderr,
  and when the reader of its output leaves it ends quietly with status 141.
- `tstt help`, `tstt help dictate`, and `--help` anywhere print the usage; `--version` the version.
- `tstt completion SHELL` prints the script that makes fish, bash, zsh, elvish, or PowerShell
  complete commands, options, and file names at the Tab key.

Always:

- Commit or push only when the owner asks.
- No copyleft (GPL, LGPL, AGPL, MPL) code or crates; `just deny` enforces the license list.
- Never print, log, or commit the API hash, the phone number, a login code, or the database.
- Never test dictation on the real microphone or send its audio anywhere: use a virtual sink
  ("Checking a change" below), and name it with `--microphone` on every `tstt dictate` of a
  test, the one that stops included: when no session is running, that one becomes a session,
  and without the option it listens to the real microphone.
- tstt is built for Windows and macOS too. New code must be portable or sit behind `cfg`
  with a counterpart; "Other systems" lists what differs and how it is checked.

## Layout

- `src/main.rs`: the command line, declared with clap's derive macros (the doc comments are
  the help text), and the commands.
- `src/telegram.rs`: the only module that uses grammers: connection, the login's steps, upload,
  and the transcription request. The rest of the crate sees its API, not grammers types.
- `src/store.rs`: the only module that uses libsql: the application's credentials, in a table
  of its own inside the session's database.
- `src/transcription.rs`: a transcription's state and the server's error names; no network code.
- `src/audio.rs`: what Telegram takes as it is (Ogg with Opus inside, at most 1 MiB), checked
  on a file before conversion is considered and on every upload.
- `src/ffmpeg.rs`: the only module that runs ffmpeg on files and samples: the encoder to
  Ogg/Opus and the decoder that reads a recording of any format as samples.
- `src/file.rs`: transcribing a file, for the command and the interface alike: as it is, or
  converted, and then in as many parts as its length needs.
- `src/config.rs`: the database path, the runtime directory, the environment's credentials,
  and `~` expansion. The system's directories come from the etcetera crate.
- `src/dictate.rs`: the dictation session: cutting what the microphone hears into pieces,
  sending them in order, and writing each text out. Nothing in it depends on the system.
- `src/toggle.rs`: what makes `tstt dictate` a toggle: a Unix socket, or a named pipe on
  Windows, that a second invocation reaches.
- `src/typing.rs`: typing into the focused window: `wtype` on Wayland, `xdotool` on X11, and
  the enigo crate on macOS and Windows.
- `src/feedback.rs`: the progress of a dictation: notifications through `busctl`, or
  notify-rust on macOS and Windows, or lines on stderr.
- `src/microphone.rs`: the only module that uses cpal: finding the microphone by name,
  opening it, and turning what it delivers into mono samples at the program's rate.
- `src/segment.rs`: cuts samples into pieces at the speaker's pauses, dropping silence for
  dictation and nothing for a file, and joins a file's pieces into parts as long as one
  upload can be. No processes or network code; its thresholds are the constants at its top.
- The interface is three modules, so that most of it is tested without a terminal or a network:
  - `src/app.rs`: its state. Keys arrive as `Action`s and may produce a `Command`; Telegram's
    answers arrive as `Reply`s. No terminal or network code.
  - `src/ui.rs`: draws the state with Ratatui; tested by rendering into `TestBackend`.
  - `src/tui.rs`: the terminal, the key thread, the mapping of keys to `Action`s, and the
    backend task that owns the connection and turns `Command`s into `Reply`s.
- Unit tests sit beside the code in each file.

## Storage and configuration

- One SQLite database holds everything: `$XDG_DATA_HOME/tstt/tstt.sqlite`, by default
  `~/.local/share/tstt/tstt.sqlite`; on macOS `~/Library/Application Support/tstt/tstt.sqlite`,
  on Windows `%APPDATA%\tstt\tstt.sqlite`. `TSTT_DATABASE` names another file. It holds the account's
  authorization key (grammers' session tables) and the API ID and hash (`tstt_credentials`).
  On Unix the directory is created with mode 0700 and the file is set to 0600.
- grammers tracks its tables with `PRAGMA user_version` and creates them without
  `IF NOT EXISTS`: `store.rs` must never set that pragma or create a table by one of
  grammers' names.
- `TG_API_ID` and `TG_API_HASH` are read only by `tstt login` and `tstt`, and only when the
  database has no credentials: they are stored, and the interface does not ask for them.
- `tstt dictate --microphone NAME`, or `TSTT_MICROPHONE`, names the microphone; without it
  the audio system's default is taken. `tstt microphones` lists the names.
- Dictation keeps its socket (`tstt-dictate.sock`) in `$XDG_RUNTIME_DIR` and removes it when the
  session ends. The audio goes from pipe to pipe and is never written to a file.

## Commands

- `flake.nix` pins nixpkgs `nixos-26.11`, which provides Rust **1.99.1**; `rust-version` in
  `Cargo.toml` names the same `1.99`, and `just toolchain-check` keeps them equal.
- Recipes enter the pinned shell themselves (`just shell` or `nix develop` enters it). Nix sees
  only files Git tracks or has staged: `git add` a new file `flake.nix` reads before a recipe
  can use it.
- `just build [args]` runs `cargo build`; `just run [args]` runs `tstt` with the arguments:
  `just run login`, `just run note.ogg`, `just run dictate --print`, `just run`.
- `nix build` builds the package (`package.nix`) and runs the tests in Nix's sandbox. Its
  `tstt` is a wrapper that puts the package's own ffmpeg, wtype, and xdotool first on `PATH`, so a key
  binding does not depend on what the session has; the process is then named `.tstt-wrapped`.
- The package also carries completion scripts for fish, bash, and zsh, each calling the
  package's own `tstt` by its store path.
- `just install` builds that package and links `~/.local/bin/tstt` to it, the path a key
  binding runs, and the fish and bash scripts into `~/.local/share/fish/vendor_completions.d`
  and `~/.local/share/bash-completion/completions`, which those shells read by themselves. The link `~/.local/share/tstt/package` is a garbage-collection root: the
  installed program survives `nix-collect-garbage`. Run it again after a change.
- `just test [args]` runs the tests; `just lint` runs Clippy with warnings as errors;
  `just fmt` formats Rust and Nix files (`just fmt-check` checks). The dictation tests run
  the shell's ffmpeg on a sound it generates (`lavfi`), and one of them takes 2.5 seconds.
- `just deny` checks every dependency's license and source against `deny.toml` (cargo-deny).
  It downloads crates for other platforms the first time, so it needs the network once.
- `just check` is the gate: formatting, lints, tests, `just deny`, and the toolchain pin.

## Libraries and tools

Versions are pinned by `Cargo.lock`. None is patched or vendored.

| Crate | Version | Upstream | License | Used for |
|---|---|---|---|---|
| clap | 4.6.10 | https://github.com/clap-rs/clap | MIT OR Apache-2.0 | command line and help (derive) |
| clap_complete | 4.6.12 | https://github.com/clap-rs/clap | MIT OR Apache-2.0 | shell completions, answered by the program itself |
| etcetera | 0.11.0 | https://github.com/lunacookies/etcetera | MIT OR Apache-2.0 | each system's data, home, and runtime directories |
| tempfile | 3.27.0 | https://github.com/Stebalien/tempfile | MIT OR Apache-2.0 | standard input kept as a file |
| enigo | 0.6.1 | https://github.com/enigo-rs/enigo | MIT | typing on macOS and Windows |
| notify-rust | 4.19.0 | https://github.com/hoodie/notify-rust | MIT OR Apache-2.0 | notifications on macOS and Windows |
| cpal | 0.18.2 | https://github.com/RustAudio/cpal | Apache-2.0 | the microphone, on any audio system |
| nix | 0.31.4 | https://github.com/nix-rust/nix | MIT | the signal mask around opening the microphone (Unix only) |
| grammers-client | 0.12.0 | https://codeberg.org/Lonami/grammers | MIT OR Apache-2.0 | MTProto client (API layer 233) |
| grammers-session | 0.12.0 | https://codeberg.org/Lonami/grammers | MIT OR Apache-2.0 | SQLite session storage |
| libsql | 0.10.0 | https://github.com/tursodatabase/libsql | MIT | the credentials table; the version grammers-session uses |
| tokio | 1.54.1 | https://github.com/tokio-rs/tokio | MIT | async runtime, child processes, sockets, signals |
| ratatui | 0.30.2 | https://github.com/ratatui/ratatui | MIT | terminal interface (crossterm 0.29 backend) |
| unicode-width | 0.2.3 | https://github.com/unicode-rs/unicode-width | MIT OR Apache-2.0 | column width of typed text |

- Keep `libsql` at the version and features `grammers-session` asks for, so that one copy is
  built and both open the database with the same SQLite.
- clap_complete's `unstable-dynamic` feature is on: a shell's script is one call back to
  `tstt` with `COMPLETE=<shell>` set, and `main` answers it before anything else
  (`CompleteEnv`). The script and the answer must come from the same version, which is why the
  packaged scripts name the package's own binary; expect the API to change on an update. The
  static generator was tried first and is not enough: in fish it offers no shell names after
  `completion`, nothing after `help`, and files after `login`.
- cpal picks the audio system at run time: with its `pulseaudio` feature (a client written in
  Rust, no C library) it uses PulseAudio's socket, which PipeWire offers too, and falls back
  to ALSA; on Windows and macOS it uses theirs. For ALSA it links the system's `libasound`
  (LGPL-2.1) dynamically, as every program links glibc; no copyleft code is built in.
  `pkg-config` and `alsa-lib` are in the shell and the package for that.
- ratatui's `unstable-rendered-line-info` feature is on for `Paragraph::line_count`, which the
  transcript's scroll limit needs; expect that call to change on a ratatui update.
- Dictation runs programs it expects on `PATH`, and names the missing one in its error:
  `ffmpeg` with libopus (encodes each piece) everywhere; on Linux `wtype` (types on Wayland)
  or `xdotool` (types on X11, chosen when `WAYLAND_DISPLAY` is not set), and `busctl`
  (notifications; without it or without a notification service dictation still works).
  `tstt FILE` runs `ffmpeg` too, unless the file is uploaded as it is.
- etcetera gives each system's directories. The `dirs` crate would too, but it depends on
  `option-ext`, which is MPL-2.0.
- tempfile keeps a recording that came on standard input until it is transcribed. enigo and
  notify-rust are dependencies on macOS and Windows only.

## Checking a change

- `src/telegram.rs`, the backend task in `src/tui.rs`, and `session` and `write_pieces` in
  `src/dictate.rs` have no automated tests: a run needs a real account. Check them by hand as
  below. Opening a device in `src/microphone.rs` has none either. The recording loop, the
  cutting into pieces and parts, the mixing and resampling of what a microphone delivers,
  the decoder, and the encoder are tested without an account or a device.
- The interface without a person at the keyboard: run it under `script` with keys piped in,
  `(…; printf '\033') | script -qec "target/debug/tstt login" /dev/null`, with `TSTT_DATABASE`
  set to a scratch file to see the credential screens.
- Dictation without the microphone:
  1. `pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=tstt-test
     media.class=Audio/Sink object.linger=true audio.position=[FL FR] }'`
  2. `target/debug/tstt dictate --print --microphone tstt-test.monitor &`
  3. `pw-play --target tstt-test speech.wav`, then the same command again: the first one
     prints each piece's text about two seconds after the pause that ends it, and the rest
     when it is stopped. Use a recording with pauses of a second or more.
  4. `pw-cli destroy <the node's id>` (`pw-cli ls Node` shows it).
- The ALSA side of cpal without a microphone: `--microphone alsa:null` opens ALSA's silent
  device. It delivers silence far faster than real time, so stop it within a second or two.
- Typing without touching the owner's windows: the same inside a compositor nobody sees.
  `WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 nix shell --inputs-from .
  nixpkgs#cage nixpkgs#foot --command cage -- foot -e SCRIPT`, where SCRIPT starts
  `tstt dictate` in the background (with `DBUS_SESSION_BUS_ADDRESS` pointing nowhere, to keep
  notifications off the owner's screen), plays and stops as above, and meanwhile runs
  `stty raw -echo; cat > typed.txt` in the foreground. Never run `tstt dictate` without
  `--print` in the owner's own session: it types into whatever window has the focus.
- Completions without pressing a key: `fish -c 'complete -C "tstt dictate --"'` prints what
  Tab would offer in a new fish session after `just install`; the tests in `src/main.rs` ask
  the same engine directly.
- To stop a process in a test, match its exact name (`pgrep -x tstt`), never `pkill -f` with a
  pattern: the pattern also matches the shell that runs the command.

## Protocol and process notes

- The transcription methods are in Telegram's schema but `messages.transcribeAudioFile` has no
  page on core.telegram.org. The reference is Telegram-iOS,
  `submodules/TelegramCore/Sources/TelegramEngine/Messages/AudioFileTranscription.swift`: the
  limits (Ogg, 1 MiB, 1 to 1800 seconds), the error names, and the 120-second timeout come
  from it. https://core.telegram.org/api/transcribe documents the message-based methods and
  the Premium and free-trial rules.
- The server takes Ogg/Opus and nothing else. Sent the same speech on 2026-12-05, it answered
  `AUDIO_FILE_INVALID` to MP3, WAV, AAC in MP4, FLAC, Vorbis in Ogg, and Opus in WebM. Hence
  the conversion in `file.rs`, and the check for `OpusHead` in `audio.rs`.
- Everything is recorded, decoded, and encoded at 48 kHz, the rate of a voice message
  (`SAMPLE_RATE`). At 16 kHz the server heard a word of the sample sentence right in 4 of 14
  uploads, at 48 kHz in 13 of 14; the bitrate (24 or 64 kbit/s) made no visible difference.
- A file the server has seen is answered at once, apparently from a cache: compare encodings
  with files that differ, for instance cut a few hundredths of a second apart.
- A part of a long file is at most four minutes, 720 kB at 24 kbit/s, to stay clear of the
  1 MiB limit when the encoder runs over its rate. Parts are transcribed in order and one at a
  time, so a file of any length needs about one part's memory.
- Text can be pushed before the reply that carries the transcription's id, so `telegram.rs`
  starts reading updates before it sends the request.
- `auth.sendCode` answers `AUTH_RESTART` on a session whose earlier sign-in stopped halfway;
  `request_code` asks again, as other clients do.
- Telegram accepts a connection with an unknown API ID and reports it only at `auth.sendCode`
  (`API_ID_INVALID`); the interface then forgets the stored credentials and asks again.
- The server answers only for a whole file, so dictation is live by sending many small ones:
  `segment.rs` ends a piece after 0.5 s of silence (0.3 s once someone has spoken for 12 s),
  and the pieces are transcribed one at a time, in order. Of the two seconds a piece takes,
  about 0.2 s are capture and encoding; the rest is the pause and Telegram's server.
- What is loud is judged against the quietest frames of the last ten seconds, so it adapts
  to the microphone. Until a first piece has been cut nothing is dropped: if speech is never
  told from silence, the whole recording is sent when the session stops, as one piece.
- A piece is transcribed without its neighbours, so a pause in the middle of a sentence
  yields two sentences, each with its own capital letter and full stop.
- The microphone is read inside the process, so listening ends with the session however it
  dies. After SIGKILL the socket file stays, and the next invocation takes it over as a new
  session.
- A microphone that is named and not found is an error; another one is never taken instead.
- The threads cpal starts must never receive a signal: its PulseAudio client ends its
  connection when one interrupts its thread ("PulseAudio disconnected"), and the process gets
  SIGCHLD whenever a program it ran ends. `microphone.rs` therefore opens the device with
  every signal blocked, which the new threads inherit. It showed only in optimized builds:
  check dictation with `cargo build --release` or the package, not the debug build alone.
- Left to itself the audio system hands samples over a second late, and every pause would be
  noticed that much later: `microphone.rs` asks for 25 blocks a second.
- A session stops listening by itself after five minutes, so that a forgotten one does not
  listen for ever, and says so. A piece of dictation is at most four minutes, like a part of
  a file: someone who never pauses still gets text, and no upload is over the size limit.

## Other systems

tstt is built for Linux, macOS, and Windows. `.github/workflows/ci.yml` runs the tests on all
three at every push to `main`, and a tag `v…` that matches the version in `Cargo.toml` makes
it package the programs and publish a release. Only Linux can be tried by hand here; what
differs elsewhere is behind `cfg`, and CI is the only check that it compiles:

- `src/toggle.rs`: a named pipe on Windows.
- `src/typing.rs`: enigo on macOS and Windows. Never run by hand as of 2026-12-05; macOS asks
  the user to allow the terminal under Accessibility before it lets a program type.
- `src/feedback.rs`: notify-rust on macOS and Windows, also never run by hand. It cannot
  replace or close a notification, so each step is one that goes away by itself.
- `src/config.rs`: the directories, through etcetera; macOS has no runtime directory, and
  the socket goes into its temporary one, which is the user's own there.
- `src/store.rs`: the file modes, on Unix only.
- `src/main.rs`: whether standard input or output is a pipe or a file is asked of Unix only;
  on Windows `--print` and `-` say it.
- `package.nix` and `just install` are for Linux with Nix.

Under Linux, typing is checked in a compositor nobody sees ("Checking a change"), and under
X11 the same way: `env -u WAYLAND_DISPLAY nix shell --inputs-from . nixpkgs#xvfb-run
nixpkgs#xterm nixpkgs#xdotool --command xvfb-run -a xterm -e SCRIPT`.

## Repository

- `.gitignore` ignores everything except what it lists. A new top-level file or directory, and
  any file in `src/` that is not `.rs`, needs an entry. Never `!*/` or `!**`.
- Keep the working checklist in `TODO.md`, ignored and never committed.
- Where the audio goes is told twice, and the two must agree: in the README's opening and on
  the sign-in screens (`WHERE_AUDIO_GOES` in `src/ui.rs`). The wording follows Telegram's
  privacy policy, section 8.5, as read on 2026-12-05.
- `README.md` is for the program's users. Its table of formats states what was sent to
  Telegram and came back as text: add a row only for a format that was tried, and keep the
  table in step with `src/audio.rs` (what is sent as it is) and `src/file.rs`.
