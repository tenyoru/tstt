//! The state of one transcription and the server's refusals, free of any network code.

/// What the server has produced so far for one uploaded file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcription {
    pub id: i64,
    pub text: String,
    pub pending: bool,
}

impl Transcription {
    /// Takes a pushed update's text and state when it belongs to this transcription.
    pub fn apply(&mut self, update: Transcription) {
        if update.id == self.id {
            *self = update;
        }
    }
}

/// A readable message for an RPC error name the login and transcription methods are known to
/// return.
pub fn describe_rpc_error(name: &str, value: Option<u32>) -> Option<String> {
    let message = match name {
        "API_ID_INVALID" => "Telegram does not know this API ID and hash".to_string(),
        "PHONE_NUMBER_INVALID" => "that phone number is not valid".to_string(),
        "PHONE_NUMBER_BANNED" => "that phone number is banned from Telegram".to_string(),
        "PHONE_CODE_EXPIRED" => "the login code expired; start again".to_string(),
        "PHONE_PASSWORD_FLOOD" => "too many password attempts; try again later".to_string(),
        "INPUT_FILE_INVALID" => "Telegram rejected the uploaded file".to_string(),
        "AUDIO_FILE_TOO_BIG" => "the audio file is too big for Telegram".to_string(),
        "AUDIO_FILE_INVALID" => "Telegram could not read the file as Ogg audio".to_string(),
        "MSG_VOICE_TOO_LONG" => "the recording is too long to transcribe".to_string(),
        "PREMIUM_ACCOUNT_REQUIRED" => {
            "Telegram Premium is required: the free trial is used up or not offered".to_string()
        }
        "TRANSCRIPTION_FAILED" => "Telegram failed to transcribe the audio".to_string(),
        "FLOOD_WAIT" => match value {
            Some(seconds) => format!("rate limited: try again in {seconds} seconds"),
            None => "rate limited: try again later".to_string(),
        },
        _ => return None,
    };
    Some(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(id: i64, text: &str, pending: bool) -> Transcription {
        Transcription {
            id,
            text: text.to_string(),
            pending,
        }
    }

    #[test]
    fn apply_takes_an_update_with_the_same_id() {
        let mut current = state(7, "hel", true);
        current.apply(state(7, "hello", false));
        assert_eq!(current, state(7, "hello", false));
    }

    #[test]
    fn apply_ignores_another_transcription() {
        let mut current = state(7, "hel", true);
        current.apply(state(8, "other", false));
        assert_eq!(current, state(7, "hel", true));
    }

    #[test]
    fn flood_wait_reports_the_delay() {
        assert_eq!(
            describe_rpc_error("FLOOD_WAIT", Some(31)).as_deref(),
            Some("rate limited: try again in 31 seconds")
        );
    }

    #[test]
    fn unknown_errors_have_no_description() {
        assert_eq!(describe_rpc_error("PEER_ID_INVALID", None), None);
    }
}
