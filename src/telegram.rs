//! The only module that uses grammers; the rest of the crate sees this API.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use grammers_client::client::{LoginToken, PasswordToken};
use grammers_client::sender::{InvocationError, SenderPool, UpdatesConfiguration};
use grammers_client::session::updates::UpdatesLike;
use grammers_client::{Client, SignInError, tl};
use grammers_session::storages::SqliteSession;
use tokio::sync::mpsc;

use crate::store;
use crate::transcription::{Transcription, describe_rpc_error};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Telegram's own clients give up on a file transcription after this long.
const TIMEOUT: Duration = Duration::from_secs(120);
const RESTARTS: usize = 3;

type Pushed = mpsc::UnboundedReceiver<Result<Transcription, InvocationError>>;

pub struct Telegram {
    client: Client,
    /// Taken by the first transcription, which turns it into `pushed`.
    updates: Option<mpsc::Receiver<UpdatesLike>>,
    pushed: Option<Pushed>,
}

/// A login code is on its way to the user.
pub struct CodeSent(LoginToken);

pub enum CodeRequest {
    Sent(CodeSent),
    /// Telegram does not know the application's API ID and hash.
    CredentialsRejected,
}

/// The account has two-step verification, and its password is the last step.
pub struct PasswordNeeded(PasswordToken);

impl PasswordNeeded {
    pub fn hint(&self) -> Option<String> {
        self.0.hint().map(str::to_string)
    }
}

pub enum CodeOutcome {
    SignedIn,
    PasswordNeeded(PasswordNeeded),
    Invalid,
}

pub enum PasswordOutcome {
    SignedIn,
    /// Carries what the next attempt needs.
    Invalid(PasswordNeeded),
}

pub struct Transcribed {
    pub text: String,
    /// Free transcriptions left this week; the server sends it only to accounts without Premium.
    pub trial_remaining: Option<i32>,
}

impl Telegram {
    pub async fn connect(database: &Path, api_id: i32) -> Result<Self, Error> {
        store::make_directory_private(database)?;
        let session = Arc::new(SqliteSession::open(database).await?);
        store::make_file_private(database)?;

        let SenderPool {
            runner,
            updates,
            handle,
        } = SenderPool::new(session, api_id);
        tokio::spawn(runner.run());
        Ok(Self {
            client: Client::new(handle),
            updates: Some(updates),
            pushed: None,
        })
    }

    /// Connects, and fails unless the account is signed in.
    pub async fn connect_signed_in(database: &Path, api_id: i32) -> Result<Self, Error> {
        let telegram = Self::connect(database, api_id).await?;
        if !telegram.is_authorized().await? {
            return Err("not signed in: run `tstt login` first".into());
        }
        Ok(telegram)
    }

    pub async fn is_authorized(&self) -> Result<bool, Error> {
        self.client.is_authorized().await.map_err(readable)
    }

    pub async fn request_code(&self, phone: &str, api_hash: &str) -> Result<CodeRequest, Error> {
        // Telegram answers `AUTH_RESTART` when an earlier sign-in on this session stopped
        // halfway; asking again starts a new one.
        let mut attempt = 1;
        loop {
            match self.client.request_login_code(phone, api_hash).await {
                Err(error) if error.is("AUTH_RESTART") && attempt < RESTARTS => attempt += 1,
                Err(error) if error.is("API_ID_INVALID") => {
                    return Ok(CodeRequest::CredentialsRejected);
                }
                result => {
                    return result
                        .map(|token| CodeRequest::Sent(CodeSent(token)))
                        .map_err(readable);
                }
            }
        }
    }

    pub async fn submit_code(&self, sent: &CodeSent, code: &str) -> Result<CodeOutcome, Error> {
        match self.client.sign_in(&sent.0, code).await {
            Ok(_) => Ok(CodeOutcome::SignedIn),
            Err(SignInError::PasswordRequired(token)) => {
                Ok(CodeOutcome::PasswordNeeded(PasswordNeeded(token)))
            }
            Err(SignInError::InvalidCode) => Ok(CodeOutcome::Invalid),
            Err(error) => Err(sign_in_error(error)),
        }
    }

    pub async fn submit_password(
        &self,
        needed: PasswordNeeded,
        password: &str,
    ) -> Result<PasswordOutcome, Error> {
        match self.client.check_password(needed.0, password).await {
            Ok(_) => Ok(PasswordOutcome::SignedIn),
            Err(SignInError::InvalidPassword(token)) => {
                Ok(PasswordOutcome::Invalid(PasswordNeeded(token)))
            }
            Err(error) => Err(sign_in_error(error)),
        }
    }

    /// Uploads Ogg audio and waits for its text. `on_progress` sees each unfinished text the
    /// server pushes on the way.
    pub async fn transcribe(
        &mut self,
        audio: Vec<u8>,
        on_progress: impl FnMut(&str),
    ) -> Result<Transcribed, Error> {
        tokio::time::timeout(TIMEOUT, self.transcribe_unbounded(audio, on_progress))
            .await
            .map_err(|_| "timed out waiting for Telegram's transcription")?
    }

    async fn transcribe_unbounded(
        &mut self,
        audio: Vec<u8>,
        mut on_progress: impl FnMut(&str),
    ) -> Result<Transcribed, Error> {
        // The text can be pushed before the reply that names the transcription arrives, so
        // updates are collected from before the request is sent.
        self.collect_pushed().await?;
        let Some(pushed) = self.pushed.as_mut() else {
            return Err("the update stream is not available".into());
        };

        let size = audio.len();
        let uploaded = self
            .client
            .upload_stream(&mut Cursor::new(audio), size, "audio.ogg".to_string())
            .await?;
        let request = tl::functions::messages::TranscribeAudioFile { file: uploaded.raw };
        let tl::enums::messages::TranscribedAudio::Audio(reply) =
            self.client.invoke(&request).await.map_err(readable)?;

        let mut current = Transcription {
            id: reply.transcription_id,
            text: reply.text,
            pending: reply.pending,
        };
        while current.pending {
            if !current.text.is_empty() {
                on_progress(&current.text);
            }
            match pushed.recv().await {
                Some(update) => current.apply(update.map_err(readable)?),
                None => return Err("the connection closed before the transcription ended".into()),
            }
        }

        Ok(Transcribed {
            text: current.text,
            trial_remaining: reply.trial_remains_num,
        })
    }

    /// Starts, once, the task that forwards pushed transcription texts. The stream is not opened
    /// at connection time because it needs the signed-in account's update state.
    async fn collect_pushed(&mut self) -> Result<(), Error> {
        let Some(updates) = self.updates.take() else {
            return Ok(());
        };
        let mut stream = self
            .client
            .stream_updates(updates, UpdatesConfiguration { catch_up: false })
            .await?;
        let (pushed_tx, pushed) = mpsc::unbounded_channel();
        // A task of its own reads the stream: dropping a half-finished read (as `select!` or a
        // timeout would) loses the updates it had taken.
        tokio::spawn(async move {
            loop {
                let item = match stream.next_raw().await {
                    Ok((tl::enums::Update::TranscribedAudioFile(update), _, _)) => {
                        Ok(Transcription {
                            id: update.transcription_id,
                            text: update.text,
                            pending: update.pending,
                        })
                    }
                    Ok(_) => continue,
                    Err(error) => Err(error),
                };
                let failed = item.is_err();
                if pushed_tx.send(item).is_err() || failed {
                    break;
                }
            }
        });
        self.pushed = Some(pushed);
        Ok(())
    }
}

fn sign_in_error(error: SignInError) -> Error {
    match error {
        SignInError::Other(error) => readable(error),
        SignInError::SignUpRequired => "this phone number has no Telegram account".into(),
        error => error.into(),
    }
}

fn readable(error: InvocationError) -> Error {
    if let InvocationError::Rpc(rpc) = &error
        && let Some(message) = describe_rpc_error(&rpc.name, rpc.value)
    {
        return message.into();
    }
    error.into()
}
