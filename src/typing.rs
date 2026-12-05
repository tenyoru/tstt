//! Typing text into the focused window, by the means the system has: `wtype` on Wayland,
//! `xdotool` on X11, and the system's own input events on macOS and Windows.

pub use by::type_text;

#[cfg(all(unix, not(target_os = "macos")))]
mod by {
    use std::process::Stdio;

    use tokio::process::Command;

    use crate::telegram::Error;

    /// The program that types on a display server.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Typist {
        Wtype,
        Xdotool,
    }

    impl Typist {
        /// Wayland first: a Wayland session offers X11 as well, for old programs, and
        /// `xdotool` reaches only those.
        pub(super) fn on(wayland: bool, x11: bool) -> Option<Self> {
            match (wayland, x11) {
                (true, _) => Some(Self::Wtype),
                (false, true) => Some(Self::Xdotool),
                (false, false) => None,
            }
        }

        fn program(self) -> &'static str {
            match self {
                Self::Wtype => "wtype",
                Self::Xdotool => "xdotool",
            }
        }

        /// `--` makes either program take the text as it is, even when it starts with a dash.
        pub(super) fn arguments(self, text: &str) -> Vec<&str> {
            match self {
                Self::Wtype => vec!["--", text],
                // The key that started the dictation may still be held; without
                // `--clearmodifiers` its modifiers would turn the text into shortcuts.
                Self::Xdotool => vec!["type", "--clearmodifiers", "--", text],
            }
        }
    }

    fn is_set(variable: &str) -> bool {
        std::env::var_os(variable).is_some_and(|value| !value.is_empty())
    }

    pub async fn type_text(text: &str) -> Result<(), Error> {
        let typist = Typist::on(is_set("WAYLAND_DISPLAY"), is_set("DISPLAY"))
            .ok_or("there is no Wayland or X11 display to type into")?;
        let program = typist.program();
        let typed = Command::new(program)
            .args(typist.arguments(text))
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|error| format!("cannot run {program} to type the text: {error}"))?;
        if typed.status.success() {
            return Ok(());
        }
        let reason = String::from_utf8_lossy(&typed.stderr);
        Err(format!("{program} could not type the text: {}", reason.trim()).into())
    }
}

#[cfg(any(target_os = "macos", windows))]
mod by {
    use enigo::{Enigo, Keyboard as _, Settings};

    use crate::telegram::Error;

    pub async fn type_text(text: &str) -> Result<(), Error> {
        let mut keyboard = Enigo::new(&Settings::default())
            .map_err(|error| format!("cannot type the text: {error}"))?;
        keyboard
            .text(text)
            .map_err(|error| format!("could not type the text: {error}"))?;
        Ok(())
    }
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests {
    use super::by::Typist;

    #[test]
    fn wayland_is_typed_with_wtype_and_x11_with_xdotool() {
        assert_eq!(Typist::on(true, false), Some(Typist::Wtype));
        assert_eq!(Typist::on(false, true), Some(Typist::Xdotool));
        // A Wayland session has X11 too, for old programs.
        assert_eq!(Typist::on(true, true), Some(Typist::Wtype));
        assert_eq!(Typist::on(false, false), None);
    }

    #[test]
    fn the_text_is_passed_as_it_is() {
        assert_eq!(Typist::Wtype.arguments("-n Hi."), ["--", "-n Hi."]);
        assert_eq!(
            Typist::Xdotool.arguments("-n Hi."),
            ["type", "--clearmodifiers", "--", "-n Hi."]
        );
    }
}
