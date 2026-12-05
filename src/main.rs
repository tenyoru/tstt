mod app;
mod audio;
mod config;
mod dictate;
mod feedback;
mod ffmpeg;
mod file;
mod microphone;
mod segment;
mod store;
mod telegram;
mod toggle;
mod transcription;
mod tui;
mod typing;
mod ui;

use std::io::{IsTerminal as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{CommandFactory as _, Parser, Subcommand, ValueHint};
use clap_complete::env::Shells;
use clap_complete::{ArgValueCandidates, CompleteEnv, CompletionCandidate, Shell};
use dictate::Output;
use file::Part;
use telegram::{Error, Telegram};

/// Speech to text through Telegram's transcription service
///
/// Without arguments, opens the interactive screen: it signs in when needed and then
/// transcribes the files whose paths are entered. When a recording is piped in instead,
/// it is transcribed. The text always goes to standard output, and everything else to
/// standard error.
#[derive(Debug, Parser)]
#[command(version, after_help = after_help())]
#[command(override_usage = "tstt [FILE]\n       tstt <COMMAND>")]
struct Cli {
    #[command(subcommand)]
    action: Option<Action>,

    /// Recording whose text is printed
    ///
    /// An Ogg/Opus file of at most 1 MiB, which is what a Telegram voice message is, is sent
    /// as it is. Any other sound or video file is converted with ffmpeg, and a long one is
    /// sent in parts of up to four minutes, cut at pauses: each part's text is a line.
    /// `-` reads the recording from standard input. A file named like a command is given
    /// with a path: `./login`.
    #[arg(value_hint = ValueHint::FilePath)]
    file: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Sign in to Telegram; needed once
    ///
    /// Asks for the API ID and hash from https://my.telegram.org when none are stored, then
    /// for the phone number, the login code, and the two-step password.
    ///
    /// From then on, audio from the microphone and from the files you choose is sent to
    /// Telegram for recognition. Telegram offers transcription to Premium subscribers.
    Login,

    /// Type or print what is said into the microphone; run again to stop
    ///
    /// The first run listens to the microphone, and the second stops it: bind the command
    /// to a key. Each sentence arrives about two seconds after the pause that ends it.
    /// Listening stops by itself after five minutes.
    ///
    /// The text is typed into the focused window, unless standard output is a pipe or a
    /// file: `tstt dictate > note.txt` and `tstt dictate | wl-copy` write it there.
    #[command(after_help = DICTATE_AFTER_HELP)]
    Dictate {
        /// Type the text into the focused window, wherever standard output goes
        #[arg(long = "type", conflicts_with = "print")]
        typed: bool,

        /// Write the text to standard output, even to a terminal
        #[arg(long)]
        print: bool,

        /// Microphone to listen to, as `tstt microphones` names it [default: the system's]
        #[arg(long, value_name = "NAME", env = "TSTT_MICROPHONE")]
        #[arg(add = ArgValueCandidates::new(microphone_candidates))]
        microphone: Option<String>,
    },

    /// List the microphones `tstt dictate --microphone` can name
    Microphones,

    /// Print the script that makes a shell complete tstt's commands at the Tab key
    ///
    /// The script is one line that asks tstt itself what fits at the cursor, so it follows
    /// the installed version. `just install` and the Nix package put the fish, bash, and zsh
    /// scripts where those shells find them.
    #[command(after_help = COMPLETION_AFTER_HELP)]
    Completion {
        /// The shell the script is for
        shell: Shell,
    },
}

fn after_help() -> String {
    format!(
        "\
Environment:
  TSTT_DATABASE    the database with the account's session and the API credentials
                   [default: {}]
  TG_API_ID, TG_API_HASH
                   stored by `tstt login` when the database has no credentials yet",
        config::DEFAULT_DATABASE
    )
}

const DICTATE_AFTER_HELP: &str = "\
The microphone is reached through PulseAudio or PipeWire when one of them runs, and through
ALSA otherwise; on macOS and Windows through the system's own audio. Needs ffmpeg on PATH,
and for typing on Linux wtype (Wayland) or xdotool (X11).";

const COMPLETION_AFTER_HELP: &str = "\
By hand, in the shell's startup file:
  fish   tstt completion fish | source
  bash   source <(tstt completion bash)
  zsh    source <(tstt completion zsh)";

/// The variable a shell sets when it asks tstt for the candidates at the cursor.
const COMPLETE_VAR: &str = "COMPLETE";

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Interface,
    Login,
    Dictate {
        /// `None` leaves it to where standard output goes.
        output: Option<Output>,
        microphone: Option<String>,
    },
    Microphones,
    Transcribe(Source),
    Completion(Shell),
}

/// Where a recording comes from.
#[derive(Debug, PartialEq, Eq)]
enum Source {
    File(PathBuf),
    StandardInput,
}

impl Cli {
    fn into_command(self) -> Result<Command, clap::Error> {
        Ok(match (self.action, self.file) {
            (Some(_), Some(_)) => {
                return Err(Self::command().error(
                    ErrorKind::ArgumentConflict,
                    "a file cannot be combined with a command",
                ));
            }
            (Some(Action::Login), None) => Command::Login,
            (
                Some(Action::Dictate {
                    typed,
                    print,
                    microphone,
                }),
                None,
            ) => Command::Dictate {
                output: match (typed, print) {
                    (true, _) => Some(Output::Type),
                    (_, true) => Some(Output::Print),
                    _ => None,
                },
                microphone,
            },
            (Some(Action::Microphones), None) => Command::Microphones,
            (Some(Action::Completion { shell }), None) => Command::Completion(shell),
            (None, Some(file)) if file.as_os_str() == "-" => {
                Command::Transcribe(Source::StandardInput)
            }
            (None, Some(file)) => Command::Transcribe(Source::File(file)),
            (None, None) => Command::Interface,
        })
    }
}

/// Writes the script that makes `shell` ask this program for completions.
fn write_completion(shell: Shell, to: &mut dyn std::io::Write) -> std::io::Result<()> {
    let name = Cli::command().get_name().to_string();
    let shells = Shells::builtins();
    let completer = shells
        .completer(&shell.to_string())
        .ok_or_else(|| std::io::Error::other(format!("no completions for {shell}")))?;
    completer.write_registration(COMPLETE_VAR, &name, &name, &name, to)
}

/// The microphones as the shell offers them after `--microphone`.
fn microphone_candidates() -> Vec<CompletionCandidate> {
    microphone::list()
        .unwrap_or_default()
        .into_iter()
        .map(|listed| CompletionCandidate::new(listed.id).help(Some(listed.name.into())))
        .collect()
}

fn write_microphones(to: &mut dyn std::io::Write) -> Result<(), Error> {
    let listed = microphone::list()?;
    if listed.is_empty() {
        return Err("no microphone was found".into());
    }
    for microphone in listed {
        let mark = if microphone.default {
            "  (default)"
        } else {
            ""
        };
        writeln!(to, "{}\t{}{mark}", microphone.id, microphone.name)?;
    }
    Ok(())
}

/// Whether a standard stream is a pipe or a file: something that gives or takes data, unlike
/// a terminal, and unlike the nothing a key binding starts a program with.
#[cfg(unix)]
fn carries_data(stream: impl std::os::fd::AsFd) -> bool {
    use std::os::unix::fs::FileTypeExt as _;

    let Ok(copy) = stream.as_fd().try_clone_to_owned() else {
        return false;
    };
    std::fs::File::from(copy)
        .metadata()
        .is_ok_and(|about| about.file_type().is_fifo() || about.file_type().is_file())
}

/// Elsewhere the options say it: `--print`, and `-` for standard input.
#[cfg(not(unix))]
fn carries_data<T>(_stream: T) -> bool {
    false
}

/// Whether the error is the reader of our output having left, which is its way of saying
/// that it has enough.
fn closed_pipe(error: &Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::BrokenPipe)
}

async fn run(command: Command) -> Result<(), Error> {
    if let Command::Completion(shell) = command {
        write_completion(shell, &mut std::io::stdout())?;
        return Ok(());
    }
    if command == Command::Microphones {
        return write_microphones(&mut std::io::stdout());
    }
    let database = config::database_path()?;
    let command = match command {
        // `tstt < talk.mp3` and `… | tstt`: there is no keyboard for the interface anyway.
        Command::Interface if carries_data(std::io::stdin()) => {
            Command::Transcribe(Source::StandardInput)
        }
        command => command,
    };
    match command {
        Command::Completion(_) | Command::Microphones => {}
        Command::Interface => {
            let finished = tui::run(database, false).await?;
            if let Some(text) = finished.transcript {
                writeln!(std::io::stdout(), "{text}")?;
            }
        }
        Command::Login => {
            if !tui::run(database, true).await?.signed_in {
                return Err("the sign-in was not completed".into());
            }
            eprintln!("Signed in. Transcribe a recording with `tstt FILE`.");
        }
        Command::Dictate { output, microphone } => {
            let output = output.unwrap_or(if carries_data(std::io::stdout()) {
                Output::Print
            } else {
                Output::Type
            });
            // Lines on stderr are for whoever reads it: someone at a terminal, or a file it
            // was sent to. A key binding has neither, and what is typed into a terminal must
            // not be mixed with them.
            let stderr = std::io::stderr();
            let read = stderr.is_terminal() || carries_data(&stderr);
            let notify = output == Output::Type || !read;
            dictate::run(database, output, microphone, notify).await?;
        }
        Command::Transcribe(source) => {
            let credentials = store::load(&database)
                .await?
                .ok_or("not set up: run `tstt login` first")?;
            let spooled;
            let path = match &source {
                Source::File(path) => path.as_path(),
                Source::StandardInput => {
                    spooled = file::spool_standard_input()?;
                    spooled.path()
                }
            };
            let mut telegram = Telegram::connect_signed_in(&database, credentials.api_id).await?;
            let mut written = Ok(false);
            let transcribed = file::transcribe(&mut telegram, path, |part| {
                if let Part::Finished(text) = part
                    && written.is_ok()
                {
                    written = writeln!(std::io::stdout(), "{text}").map(|()| true);
                }
            })
            .await;
            let remaining = match (transcribed, &source) {
                (Ok(remaining), _) => remaining,
                (Err(error), Source::File(_)) => return Err(error),
                // The file it was kept in means nothing to the user.
                (Err(error), Source::StandardInput) => {
                    let named = path.display().to_string();
                    return Err(error.to_string().replace(&named, "standard input").into());
                }
            };
            if !written? {
                eprintln!("No words were recognized.");
            }
            if let Some(remaining) = remaining {
                eprintln!("{remaining} free transcriptions left this week.");
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    // A shell that asks for completions is answered here, and the process exits.
    CompleteEnv::with_factory(Cli::command)
        .var(COMPLETE_VAR)
        .complete();
    // Prints the help or the mistake and exits when there is no command to run.
    let command = Cli::parse()
        .into_command()
        .unwrap_or_else(|error| error.exit());
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("tstt: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(command)) {
        Ok(()) => ExitCode::SUCCESS,
        // As a program that a closed pipe ends would report: 128 and the signal's number.
        Err(error) if closed_pipe(&error) => ExitCode::from(141),
        Err(error) => {
            eprintln!("tstt: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(words: &[&str]) -> Result<Command, ErrorKind> {
        Cli::try_parse_from(std::iter::once(&"tstt").chain(words))
            .and_then(Cli::into_command)
            .map_err(|error| error.kind())
    }

    fn dictate(output: Option<Output>, microphone: Option<&str>) -> Command {
        Command::Dictate {
            output,
            microphone: microphone.map(str::to_string),
        }
    }

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_the_commands() {
        assert_eq!(parse(&[]), Ok(Command::Interface));
        assert_eq!(parse(&["login"]), Ok(Command::Login));
        assert_eq!(parse(&["dictate"]), Ok(dictate(None, None)));
        assert_eq!(
            parse(&["dictate", "--type"]),
            Ok(dictate(Some(Output::Type), None))
        );
        assert_eq!(
            parse(&["dictate", "--print"]),
            Ok(dictate(Some(Output::Print), None))
        );
        assert_eq!(
            parse(&["dictate", "--microphone", "alsa:hw:1"]),
            Ok(dictate(None, Some("alsa:hw:1")))
        );
        assert_eq!(parse(&["microphones"]), Ok(Command::Microphones));
        assert_eq!(
            parse(&["a.ogg"]),
            Ok(Command::Transcribe(Source::File(PathBuf::from("a.ogg"))))
        );
        assert_eq!(
            parse(&["./login"]),
            Ok(Command::Transcribe(Source::File(PathBuf::from("./login"))))
        );
    }

    #[test]
    fn a_dash_is_standard_input() {
        assert_eq!(
            parse(&["-"]),
            Ok(Command::Transcribe(Source::StandardInput))
        );
        assert_eq!(
            parse(&["./-"]),
            Ok(Command::Transcribe(Source::File(PathBuf::from("./-"))))
        );
    }

    #[test]
    fn typing_and_printing_exclude_each_other() {
        assert_eq!(
            parse(&["dictate", "--type", "--print"]),
            Err(ErrorKind::ArgumentConflict)
        );
    }

    #[cfg(unix)]
    #[test]
    fn pipes_and_files_carry_data_and_devices_do_not() {
        let (reader, writer) = std::io::pipe().expect("a pipe");
        assert!(carries_data(&reader));
        assert!(carries_data(&writer));
        let file = tempfile::tempfile().expect("a file");
        assert!(carries_data(&file));
        // What a key binding gives a program in place of a terminal.
        let nothing = std::fs::File::open("/dev/null").expect("the null device");
        assert!(!carries_data(&nothing));
    }

    #[test]
    fn a_reader_that_left_is_told_from_other_failures() {
        let left: Error = std::io::Error::from(std::io::ErrorKind::BrokenPipe).into();
        let other: Error = std::io::Error::from(std::io::ErrorKind::NotFound).into();
        assert!(closed_pipe(&left));
        assert!(!closed_pipe(&other));
        assert!(!closed_pipe(&"broken pipe".into()));
    }

    #[test]
    fn help_and_version_are_not_files() {
        assert_eq!(parse(&["help"]), Err(ErrorKind::DisplayHelp));
        assert_eq!(parse(&["--help"]), Err(ErrorKind::DisplayHelp));
        assert_eq!(parse(&["-h"]), Err(ErrorKind::DisplayHelp));
        assert_eq!(parse(&["help", "dictate"]), Err(ErrorKind::DisplayHelp));
        assert_eq!(parse(&["dictate", "--help"]), Err(ErrorKind::DisplayHelp));
        assert_eq!(parse(&["--version"]), Err(ErrorKind::DisplayVersion));
    }

    #[test]
    fn a_completion_script_is_asked_for_by_shell() {
        assert_eq!(
            parse(&["completion", "fish"]),
            Ok(Command::Completion(Shell::Fish))
        );
        assert_eq!(
            parse(&["completion", "zsh"]),
            Ok(Command::Completion(Shell::Zsh))
        );
        assert_eq!(parse(&["completion", "cmd"]), Err(ErrorKind::InvalidValue));
        assert_eq!(
            parse(&["completion"]),
            Err(ErrorKind::MissingRequiredArgument)
        );
    }

    #[test]
    fn every_shell_gets_a_script_that_calls_back() {
        let mut scripts = std::collections::HashSet::new();
        for shell in [
            Shell::Bash,
            Shell::Elvish,
            Shell::Fish,
            Shell::PowerShell,
            Shell::Zsh,
        ] {
            let mut script = Vec::new();
            write_completion(shell, &mut script).expect("a script");
            let script = String::from_utf8(script).expect("text");
            assert!(script.contains("tstt"), "{shell}: {script}");
            assert!(script.contains(COMPLETE_VAR), "{shell}: {script}");
            scripts.insert(script);
        }
        assert_eq!(scripts.len(), 5, "each shell has its own");
    }

    /// What is offered when Tab is pressed after `words`, the last of them unfinished.
    fn offered(words: &[&str]) -> Vec<String> {
        offered_in(None, words)
    }

    fn offered_in(directory: Option<&std::path::Path>, words: &[&str]) -> Vec<String> {
        let args: Vec<_> = std::iter::once(&"tstt")
            .chain(words)
            .map(std::ffi::OsString::from)
            .collect();
        let at = args.len() - 1;
        clap_complete::engine::complete(&mut Cli::command(), args, at, directory)
            .expect("candidates")
            .iter()
            .map(|candidate| candidate.get_value().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn tab_offers_commands_options_and_shells() {
        let first = offered(&[""]);
        for command in ["login", "dictate", "completion", "help"] {
            assert!(first.contains(&command.to_string()), "{first:?}");
        }
        assert_eq!(offered(&["di"]), ["dictate"]);
        assert!(offered(&["dictate", "--"]).contains(&"--print".to_string()));
        assert_eq!(offered(&["completion", "f"]), ["fish"]);
        assert!(offered(&["help", ""]).contains(&"dictate".to_string()));
        // No files: `login` takes none.
        assert_eq!(offered(&["login", ""]), ["--help"]);
    }

    #[test]
    fn tab_offers_files_where_a_file_is_expected() {
        let directory =
            std::env::temp_dir().join(format!("tstt-test-files-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("a directory");
        std::fs::write(directory.join("note.ogg"), b"").expect("a file");
        let offered = offered_in(Some(&directory), &["no"]);
        std::fs::remove_dir_all(&directory).ok();
        assert_eq!(offered, ["note.ogg"]);
    }
}
