//! The interface's state, and how keys and Telegram's replies change it. No terminal or
//! network code: the terminal turns keys into [`Action`]s, and the backend task turns
//! [`Command`]s into [`Reply`]s.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Screen {
    Connecting,
    ApiId,
    ApiHash,
    Phone,
    Code,
    Password { hint: Option<String> },
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Info(String),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Typed or pasted text.
    Insert(String),
    Backspace,
    Clear,
    Submit,
    /// Moves the transcript by this many lines; negative is up.
    Scroll(i32),
    Tick,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Stores the application's credentials and connects with them.
    Connect {
        api_id: i32,
        api_hash: String,
    },
    SendCode(String),
    SubmitCode(String),
    SubmitPassword(String),
    Transcribe(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// No credentials are stored, or Telegram `rejected` the stored ones.
    CredentialsNeeded {
        rejected: bool,
    },
    Authorized(bool),
    CodeSent,
    PasswordNeeded {
        hint: Option<String>,
    },
    SignedIn,
    InvalidCode,
    InvalidPassword {
        hint: Option<String>,
    },
    /// The unfinished text of the transcription in progress.
    Progress(String),
    Transcribed {
        text: String,
        trial_remaining: Option<i32>,
    },
    Failed(String),
}

#[derive(Debug)]
pub struct App {
    pub screen: Screen,
    /// The text field of the current screen.
    pub input: String,
    /// What the backend is doing; keys other than quit wait until it answers.
    pub busy: Option<&'static str>,
    pub notice: Option<Notice>,
    /// The API ID, kept between its screen and the API hash's.
    api_id: Option<i32>,
    pub transcript: Option<String>,
    pub scroll: u16,
    pub trial_remaining: Option<i32>,
    /// Set for `tstt login`: the interface closes once the account is signed in.
    pub sign_in_only: bool,
    pub tick: usize,
    pub quit: bool,
}

impl App {
    pub fn new() -> Self {
        Self {
            screen: Screen::Connecting,
            input: String::new(),
            busy: Some("Connecting to Telegram"),
            notice: None,
            api_id: None,
            transcript: None,
            scroll: 0,
            trial_remaining: None,
            sign_in_only: false,
            tick: 0,
            quit: false,
        }
    }

    pub fn act(&mut self, action: Action) -> Option<Command> {
        match action {
            Action::Quit => self.quit = true,
            Action::Tick => self.tick = self.tick.wrapping_add(1),
            Action::Scroll(lines) => {
                let moved = i32::from(self.scroll).saturating_add(lines).max(0);
                self.scroll = u16::try_from(moved).unwrap_or(u16::MAX);
            }
            _ if self.busy.is_some() || self.screen == Screen::Connecting => {}
            Action::Insert(text) => self
                .input
                .extend(text.chars().filter(|character| !character.is_control())),
            Action::Backspace => {
                self.input.pop();
            }
            Action::Clear => self.input.clear(),
            Action::Submit => return self.submit(),
        }
        None
    }

    fn submit(&mut self) -> Option<Command> {
        let entered = self.input.trim().to_string();
        if entered.is_empty() {
            return None;
        }
        let (command, busy) = match self.screen {
            Screen::Connecting => return None,
            Screen::ApiId => {
                match entered.parse::<i32>() {
                    Ok(api_id) if api_id > 0 => {
                        self.api_id = Some(api_id);
                        self.show(Screen::ApiHash, None);
                    }
                    _ => self.notice = Some(Notice::Error("The API ID is a number.".to_string())),
                }
                return None;
            }
            Screen::ApiHash => {
                let Some(api_id) = self.api_id else {
                    self.show(Screen::ApiId, None);
                    return None;
                };
                self.input.clear();
                let api_hash = entered;
                (
                    Command::Connect { api_id, api_hash },
                    "Connecting to Telegram",
                )
            }
            Screen::Phone => (Command::SendCode(entered), "Requesting a login code"),
            Screen::Code => (Command::SubmitCode(entered), "Checking the code"),
            // A password is sent as typed, and is not kept once it is on its way.
            Screen::Password { .. } => (
                Command::SubmitPassword(std::mem::take(&mut self.input)),
                "Checking the password",
            ),
            Screen::Ready => {
                self.transcript = None;
                self.scroll = 0;
                let path = PathBuf::from(unquote(&entered));
                (Command::Transcribe(path), "Transcribing")
            }
        };
        self.busy = Some(busy);
        self.notice = None;
        Some(command)
    }

    pub fn receive(&mut self, reply: Reply) {
        if let Reply::Progress(text) = reply {
            self.transcript = Some(text);
            return;
        }
        self.busy = None;
        match reply {
            Reply::CredentialsNeeded { rejected } => self.show(
                Screen::ApiId,
                rejected.then(|| {
                    Notice::Error(
                        "Telegram does not know that API ID and hash; enter them again."
                            .to_string(),
                    )
                }),
            ),
            Reply::Authorized(true) => self.show(Screen::Ready, None),
            Reply::Authorized(false) => self.show(Screen::Phone, None),
            Reply::CodeSent => self.show(
                Screen::Code,
                Some(Notice::Info(
                    "Telegram sent a code to your other devices.".to_string(),
                )),
            ),
            Reply::PasswordNeeded { hint } => self.show(Screen::Password { hint }, None),
            Reply::SignedIn => self.show(Screen::Ready, Some(Notice::Info("Signed in.".into()))),
            Reply::InvalidCode => self.show(
                Screen::Code,
                Some(Notice::Error("That code is not valid.".to_string())),
            ),
            Reply::InvalidPassword { hint } => self.show(
                Screen::Password { hint },
                Some(Notice::Error("That password is not valid.".to_string())),
            ),
            Reply::Transcribed {
                text,
                trial_remaining,
            } => {
                if text.trim().is_empty() {
                    self.notice = Some(Notice::Info("No words were recognized.".to_string()));
                }
                self.transcript = Some(text);
                self.trial_remaining = trial_remaining.or(self.trial_remaining);
            }
            Reply::Failed(message) => self.notice = Some(Notice::Error(message)),
            Reply::Progress(_) => {}
        }
    }

    /// Keeps the scroll position inside the transcript, whose height only the view knows.
    pub fn limit_scroll(&mut self, max: u16) {
        self.scroll = self.scroll.min(max);
    }

    fn show(&mut self, screen: Screen, notice: Option<Notice>) {
        if self.sign_in_only && screen == Screen::Ready {
            self.quit = true;
        }
        self.screen = screen;
        self.notice = notice;
        self.input.clear();
    }
}

/// Drops one pair of quotes around a path, as left by a shell or a file manager.
fn unquote(path: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = path
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(screen: Screen) -> App {
        let mut app = App::new();
        app.screen = screen;
        app.busy = None;
        app
    }

    fn typed(app: &mut App, text: &str) -> Option<Command> {
        assert_eq!(app.act(Action::Insert(text.to_string())), None);
        app.act(Action::Submit)
    }

    #[test]
    fn credentials_are_asked_for_in_two_steps() {
        let mut app = App::new();
        app.receive(Reply::CredentialsNeeded { rejected: false });
        assert_eq!(
            (app.screen.clone(), app.notice.clone()),
            (Screen::ApiId, None)
        );

        assert_eq!(typed(&mut app, " 12345 "), None);
        assert_eq!(app.screen, Screen::ApiHash);
        assert_eq!(app.input, "");

        assert_eq!(
            typed(&mut app, " abcdef "),
            Some(Command::Connect {
                api_id: 12345,
                api_hash: "abcdef".to_string()
            })
        );
        assert_eq!(app.busy, Some("Connecting to Telegram"));
        assert_eq!(app.input, "");
    }

    #[test]
    fn an_api_id_that_is_not_a_positive_number_is_refused() {
        for entered in ["abc", "0", "-5", "99999999999"] {
            let mut app = on(Screen::ApiId);
            assert_eq!(typed(&mut app, entered), None);
            assert_eq!(app.screen, Screen::ApiId);
            assert_eq!(
                app.notice,
                Some(Notice::Error("The API ID is a number.".to_string()))
            );
        }
    }

    #[test]
    fn rejected_credentials_are_asked_for_again() {
        let mut app = on(Screen::Phone);
        typed(&mut app, "14155550123");
        app.receive(Reply::CredentialsNeeded { rejected: true });
        assert_eq!(app.screen, Screen::ApiId);
        assert!(matches!(app.notice, Some(Notice::Error(_))));
        assert_eq!(app.busy, None);
    }

    #[test]
    fn phone_is_trimmed_and_sent() {
        let mut app = on(Screen::Phone);
        assert_eq!(
            typed(&mut app, " 14155550123 "),
            Some(Command::SendCode("14155550123".to_string()))
        );
        assert_eq!(app.busy, Some("Requesting a login code"));
    }

    #[test]
    fn empty_input_is_not_submitted() {
        for screen in [
            Screen::ApiId,
            Screen::ApiHash,
            Screen::Phone,
            Screen::Code,
            Screen::Password { hint: None },
            Screen::Ready,
        ] {
            let mut app = on(screen);
            assert_eq!(typed(&mut app, "   "), None);
            assert_eq!(app.busy, None);
        }
    }

    #[test]
    fn keys_wait_while_busy_but_quit_does_not() {
        let mut app = on(Screen::Code);
        app.busy = Some("Checking the code");
        assert_eq!(typed(&mut app, "12345"), None);
        assert_eq!(app.input, "");
        assert_eq!(app.act(Action::Quit), None);
        assert!(app.quit);
    }

    #[test]
    fn nothing_is_typed_before_the_connection_answers() {
        let mut app = on(Screen::Connecting);
        assert_eq!(typed(&mut app, "x"), None);
        assert_eq!(app.input, "");
    }

    #[test]
    fn password_is_sent_as_typed_and_forgotten() {
        let mut app = on(Screen::Password { hint: None });
        assert_eq!(
            typed(&mut app, " pass word "),
            Some(Command::SubmitPassword(" pass word ".to_string()))
        );
        assert_eq!(app.input, "");
    }

    #[test]
    fn pasted_control_characters_are_dropped() {
        let mut app = on(Screen::Ready);
        assert_eq!(
            typed(&mut app, "a.ogg\n\t"),
            Some(Command::Transcribe(PathBuf::from("a.ogg")))
        );
    }

    #[test]
    fn quoted_paths_lose_one_pair_of_quotes() {
        assert_eq!(unquote("'a b.ogg'"), "a b.ogg");
        assert_eq!(unquote("\"a.ogg\""), "a.ogg");
        assert_eq!(unquote("'a.ogg\""), "'a.ogg\"");
        assert_eq!(unquote("it's.ogg"), "it's.ogg");
    }

    #[test]
    fn editing_keys_change_the_input() {
        let mut app = on(Screen::Ready);
        app.act(Action::Insert("abc".to_string()));
        app.act(Action::Backspace);
        assert_eq!(app.input, "ab");
        app.act(Action::Clear);
        assert_eq!(app.input, "");
    }

    #[test]
    fn login_replies_walk_through_the_screens() {
        let mut app = App::new();
        app.receive(Reply::Authorized(false));
        assert_eq!((app.screen.clone(), app.busy), (Screen::Phone, None));

        app.act(Action::Insert("1".to_string()));
        app.receive(Reply::CodeSent);
        assert_eq!(app.screen, Screen::Code);
        assert_eq!(app.input, "");

        app.receive(Reply::InvalidCode);
        assert_eq!(app.screen, Screen::Code);
        assert_eq!(
            app.notice,
            Some(Notice::Error("That code is not valid.".to_string()))
        );

        let hint = Some("pet".to_string());
        app.receive(Reply::PasswordNeeded { hint: hint.clone() });
        assert_eq!(app.screen, Screen::Password { hint });
        assert_eq!(app.notice, None);

        app.receive(Reply::SignedIn);
        assert_eq!(app.screen, Screen::Ready);
    }

    #[test]
    fn sign_in_only_closes_once_signed_in() {
        for reply in [Reply::Authorized(true), Reply::SignedIn] {
            let mut app = App::new();
            app.sign_in_only = true;
            app.receive(Reply::Authorized(false));
            assert!(!app.quit);
            app.receive(reply);
            assert!(app.quit);
            assert_eq!(app.screen, Screen::Ready);
        }
    }

    #[test]
    fn the_full_interface_stays_open_after_signing_in() {
        let mut app = App::new();
        app.receive(Reply::SignedIn);
        assert!(!app.quit);
    }

    #[test]
    fn an_authorized_session_skips_the_login() {
        let mut app = App::new();
        app.receive(Reply::Authorized(true));
        assert_eq!(app.screen, Screen::Ready);
    }

    #[test]
    fn progress_keeps_the_transcription_busy() {
        let mut app = on(Screen::Ready);
        typed(&mut app, "a.ogg");
        app.receive(Reply::Progress("hel".to_string()));
        assert_eq!(app.transcript.as_deref(), Some("hel"));
        assert_eq!(app.busy, Some("Transcribing"));

        app.receive(Reply::Transcribed {
            text: "hello".to_string(),
            trial_remaining: Some(1),
        });
        assert_eq!(app.transcript.as_deref(), Some("hello"));
        assert_eq!(app.busy, None);
        assert_eq!(app.trial_remaining, Some(1));
        assert_eq!(app.input, "a.ogg");
    }

    #[test]
    fn a_new_transcription_clears_the_old_text() {
        let mut app = on(Screen::Ready);
        app.transcript = Some("old".to_string());
        app.scroll = 4;
        typed(&mut app, "b.ogg");
        assert_eq!(app.transcript, None);
        assert_eq!(app.scroll, 0);
    }

    #[test]
    fn a_failure_shows_the_error_and_frees_the_keys() {
        let mut app = on(Screen::Ready);
        typed(&mut app, "a.ogg");
        app.receive(Reply::Failed("no".to_string()));
        assert_eq!(app.busy, None);
        assert_eq!(app.notice, Some(Notice::Error("no".to_string())));
        assert_eq!(app.screen, Screen::Ready);
    }

    #[test]
    fn empty_text_says_no_words_were_recognized() {
        let mut app = on(Screen::Ready);
        app.receive(Reply::Transcribed {
            text: " ".to_string(),
            trial_remaining: None,
        });
        assert_eq!(
            app.notice,
            Some(Notice::Info("No words were recognized.".to_string()))
        );
    }

    #[test]
    fn scroll_stays_between_zero_and_the_limit() {
        let mut app = on(Screen::Ready);
        app.act(Action::Scroll(-3));
        assert_eq!(app.scroll, 0);
        app.act(Action::Scroll(10));
        assert_eq!(app.scroll, 10);
        app.limit_scroll(4);
        assert_eq!(app.scroll, 4);
    }
}
