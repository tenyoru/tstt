//! Runs the interface: the terminal, the keys, and the task that talks to Telegram.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use ratatui::crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use ratatui::crossterm::execute;
use tokio::sync::mpsc;

use crate::app::{Action, App, Command, Reply, Screen};
use crate::file::{self, Part};
use crate::store::{self, Credentials};
use crate::telegram::{
    CodeOutcome, CodeRequest, CodeSent, Error, PasswordNeeded, PasswordOutcome, Telegram,
};
use crate::{config, ui};

const FRAME: Duration = Duration::from_millis(100);
const PAGE: i32 = 10;

/// Puts the terminal back however the interface ends.
struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        execute!(io::stdout(), DisableBracketedPaste).ok();
        ratatui::restore();
    }
}

/// How the interface ended.
pub struct Finished {
    pub signed_in: bool,
    /// The last transcript, so that it can be printed where it outlives the interface.
    pub transcript: Option<String>,
}

/// Runs until the user quits or, with `sign_in_only`, until the account is signed in.
pub async fn run(database: PathBuf, sign_in_only: bool) -> Result<Finished, Error> {
    let mut terminal = ratatui::try_init()?;
    let _restore = Restore;
    execute!(io::stdout(), EnableBracketedPaste)?;

    // Reading a key blocks, so a plain thread does it; the process exits without waiting for it.
    let (events_tx, mut events) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while let Ok(event) = event::read() {
            if events_tx.send(event).is_err() {
                break;
            }
        }
    });

    let (commands, commands_rx) = mpsc::unbounded_channel();
    let (replies_tx, mut replies) = mpsc::unbounded_channel();
    tokio::spawn(Backend::new(database, replies_tx).run(commands_rx));

    let mut app = App::new();
    app.sign_in_only = sign_in_only;
    let mut frames = tokio::time::interval(FRAME);
    while !app.quit {
        let mut max_scroll = 0;
        terminal.draw(|frame| max_scroll = ui::draw(frame, &app))?;
        app.limit_scroll(max_scroll);

        let action = tokio::select! {
            event = events.recv() => match event {
                Some(event) => action_for(event),
                None => Some(Action::Quit),
            },
            Some(reply) = replies.recv() => {
                app.receive(reply);
                None
            }
            _ = frames.tick() => Some(Action::Tick),
        };
        if let Some(action) = action
            && let Some(command) = app.act(action)
            && commands.send(command).is_err()
        {
            app.receive(Reply::Failed(
                "the connection to Telegram stopped".to_string(),
            ));
        }
    }
    Ok(Finished {
        signed_in: app.screen == Screen::Ready,
        transcript: app.transcript,
    })
}

fn action_for(event: Event) -> Option<Action> {
    match event {
        Event::Paste(text) => Some(Action::Insert(text)),
        Event::Key(key) if key.kind != KeyEventKind::Release => key_action(key),
        _ => None,
    }
}

fn key_action(key: KeyEvent) -> Option<Action> {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let action = match key.code {
        KeyCode::Esc => Action::Quit,
        KeyCode::Char('c') if control => Action::Quit,
        KeyCode::Char('u') if control => Action::Clear,
        KeyCode::Enter => Action::Submit,
        KeyCode::Backspace => Action::Backspace,
        KeyCode::Up => Action::Scroll(-1),
        KeyCode::Down => Action::Scroll(1),
        KeyCode::PageUp => Action::Scroll(-PAGE),
        KeyCode::PageDown => Action::Scroll(PAGE),
        KeyCode::Char(character) if !control && !alt => Action::Insert(character.to_string()),
        _ => return None,
    };
    Some(action)
}

/// Owns the connection and the login's intermediate values, and answers one command at a time.
struct Backend {
    database: PathBuf,
    replies: mpsc::UnboundedSender<Reply>,
    /// The connection, with the API hash the login's first step needs.
    link: Option<(Telegram, String)>,
    code: Option<CodeSent>,
    password: Option<PasswordNeeded>,
}

impl Backend {
    fn new(database: PathBuf, replies: mpsc::UnboundedSender<Reply>) -> Self {
        Self {
            database,
            replies,
            link: None,
            code: None,
            password: None,
        }
    }

    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        let mut reply = self.start().await;
        loop {
            let reply_now = reply.unwrap_or_else(|error| Reply::Failed(error.to_string()));
            if self.replies.send(reply_now).is_err() {
                break;
            }
            let Some(command) = commands.recv().await else {
                break;
            };
            reply = self.handle(command).await;
        }
    }

    /// Uses the stored credentials, or stores the environment's; without either, asks.
    async fn start(&mut self) -> Result<Reply, Error> {
        let credentials = match store::load(&self.database).await? {
            Some(credentials) => credentials,
            None => match config::environment_credentials() {
                Some(credentials) => {
                    store::save(&self.database, &credentials).await?;
                    credentials
                }
                None => return Ok(Reply::CredentialsNeeded { rejected: false }),
            },
        };
        self.connect(credentials).await
    }

    async fn connect(&mut self, credentials: Credentials) -> Result<Reply, Error> {
        let telegram = Telegram::connect(&self.database, credentials.api_id).await?;
        let authorized = telegram.is_authorized().await?;
        self.link = Some((telegram, credentials.api_hash));
        Ok(Reply::Authorized(authorized))
    }

    fn telegram(&mut self) -> Result<&mut Telegram, Error> {
        match &mut self.link {
            Some((telegram, _)) => Ok(telegram),
            None => Err("not connected to Telegram".into()),
        }
    }

    async fn handle(&mut self, command: Command) -> Result<Reply, Error> {
        match command {
            Command::Connect { api_id, api_hash } => {
                let credentials = Credentials { api_id, api_hash };
                store::save(&self.database, &credentials).await?;
                self.connect(credentials).await
            }
            Command::SendCode(phone) => {
                let Some((telegram, api_hash)) = &self.link else {
                    return Err("not connected to Telegram".into());
                };
                match telegram.request_code(&phone, api_hash).await? {
                    CodeRequest::Sent(sent) => {
                        self.code = Some(sent);
                        Ok(Reply::CodeSent)
                    }
                    CodeRequest::CredentialsRejected => {
                        // The connection carries the rejected API ID, so it goes too.
                        self.link = None;
                        store::clear(&self.database).await?;
                        Ok(Reply::CredentialsNeeded { rejected: true })
                    }
                }
            }
            Command::SubmitCode(code) => {
                let sent = self.code.take().ok_or("no login code was requested")?;
                let outcome = self.telegram()?.submit_code(&sent, &code).await;
                self.code = Some(sent);
                Ok(match outcome? {
                    CodeOutcome::SignedIn => Reply::SignedIn,
                    CodeOutcome::Invalid => Reply::InvalidCode,
                    CodeOutcome::PasswordNeeded(needed) => {
                        let hint = needed.hint();
                        self.password = Some(needed);
                        Reply::PasswordNeeded { hint }
                    }
                })
            }
            Command::SubmitPassword(password) => {
                let needed = self.password.take().ok_or("no password was asked for")?;
                let outcome = self.telegram()?.submit_password(needed, &password).await?;
                Ok(match outcome {
                    PasswordOutcome::SignedIn => Reply::SignedIn,
                    PasswordOutcome::Invalid(again) => {
                        let hint = again.hint();
                        self.password = Some(again);
                        Reply::InvalidPassword { hint }
                    }
                })
            }
            Command::Transcribe(path) => {
                let path = config::expand_home(&path);
                let replies = self.replies.clone();
                let mut text = String::new();
                let trial_remaining = file::transcribe(self.telegram()?, &path, |part| {
                    let shown = match part {
                        Part::Unfinished(more) => after(&text, more),
                        Part::Finished(more) => {
                            text = after(&text, more);
                            text.clone()
                        }
                    };
                    replies.send(Reply::Progress(shown)).ok();
                })
                .await?;
                Ok(Reply::Transcribed {
                    text,
                    trial_remaining,
                })
            }
        }
    }
}

/// `more` as the next line of `text`.
fn after(text: &str, more: &str) -> String {
    match (text, more) {
        ("", only) | (only, "") => only.to_string(),
        (text, more) => format!("{text}\n{more}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_of_a_long_recording_are_lines() {
        assert_eq!(after("", "First."), "First.");
        assert_eq!(after("First.", "Second."), "First.\nSecond.");
        assert_eq!(after("First.", ""), "First.");
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Option<Action> {
        action_for(Event::Key(KeyEvent::new(code, modifiers)))
    }

    #[test]
    fn letters_are_typed_and_control_letters_are_not() {
        assert_eq!(
            key(KeyCode::Char('c'), KeyModifiers::NONE),
            Some(Action::Insert("c".to_string()))
        );
        assert_eq!(
            key(KeyCode::Char('C'), KeyModifiers::SHIFT),
            Some(Action::Insert("C".to_string()))
        );
        assert_eq!(
            key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            Some(Action::Quit)
        );
        assert_eq!(
            key(KeyCode::Char('u'), KeyModifiers::CONTROL),
            Some(Action::Clear)
        );
        assert_eq!(key(KeyCode::Char('x'), KeyModifiers::CONTROL), None);
        assert_eq!(key(KeyCode::Char('x'), KeyModifiers::ALT), None);
    }

    #[test]
    fn named_keys_map_to_actions() {
        assert_eq!(key(KeyCode::Esc, KeyModifiers::NONE), Some(Action::Quit));
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::NONE),
            Some(Action::Submit)
        );
        assert_eq!(
            key(KeyCode::PageDown, KeyModifiers::NONE),
            Some(Action::Scroll(PAGE))
        );
        assert_eq!(
            key(KeyCode::Up, KeyModifiers::NONE),
            Some(Action::Scroll(-1))
        );
    }

    #[test]
    fn pastes_are_inserted_and_releases_ignored() {
        assert_eq!(
            action_for(Event::Paste("a.ogg".to_string())),
            Some(Action::Insert("a.ogg".to_string()))
        );
        let mut release = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        assert_eq!(action_for(Event::Key(release)), None);
        assert_eq!(action_for(Event::Resize(80, 24)), None);
    }
}
