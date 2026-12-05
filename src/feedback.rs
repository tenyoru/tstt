//! Telling the user where a dictation stands: a desktop notification that each step replaces,
//! or lines on stderr.

pub struct Feedback {
    desktop: bool,
    shown: desktop::Shown,
}

impl Feedback {
    /// With `desktop`, steps are shown as notifications; without, written to stderr.
    pub fn new(desktop: bool) -> Self {
        Self {
            desktop,
            shown: desktop::Shown::default(),
        }
    }

    /// `expires_ms` of 0 keeps the notification until the next step replaces or closes it,
    /// where the system allows that.
    pub async fn show(&mut self, summary: &str, body: &str, expires_ms: i32) {
        if self.desktop {
            self.shown.replace(summary, body, expires_ms).await;
            return;
        }
        match body {
            "" => eprintln!("{summary}"),
            body => eprintln!("{summary}. {body}"),
        }
    }

    pub async fn close(&mut self) {
        if self.desktop {
            self.shown.close().await;
        }
    }
}

/// Notifications through the desktop's D-Bus service, called with `busctl`. A desktop
/// without that service, or without `busctl`, still dictates.
#[cfg(all(unix, not(target_os = "macos")))]
mod desktop {
    use std::process::Stdio;

    use tokio::process::Command;

    /// The notification on screen; 0 when there is none.
    #[derive(Default)]
    pub struct Shown(u32);

    impl Shown {
        pub async fn replace(&mut self, summary: &str, body: &str, expires_ms: i32) {
            let shown = service()
                .args(["Notify", "susssasa{sv}i", "tstt"])
                .arg(self.0.to_string())
                .args(["audio-input-microphone", summary, body, "0", "0"])
                .arg(expires_ms.to_string())
                .output()
                .await;
            if let Ok(shown) = shown
                && let Some(id) = notification_id(&String::from_utf8_lossy(&shown.stdout))
            {
                self.0 = id;
            }
        }

        pub async fn close(&mut self) {
            if self.0 != 0 {
                service()
                    .args(["CloseNotification", "u"])
                    .arg(self.0.to_string())
                    .output()
                    .await
                    .ok();
            }
        }
    }

    /// `busctl` calling the notification service, up to the method name.
    fn service() -> Command {
        let mut command = Command::new("busctl");
        command
            .args(["--user", "call", "org.freedesktop.Notifications"])
            .args([
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// The identifier in busctl's reply to `Notify`, which is printed as `u 42`.
    pub(super) fn notification_id(reply: &str) -> Option<u32> {
        reply.trim().strip_prefix("u ")?.parse().ok()
    }
}

/// Notifications through the system's own centre. They cannot be replaced or closed from
/// here, so each step is one that goes away by itself.
#[cfg(any(target_os = "macos", windows))]
mod desktop {
    #[derive(Default)]
    pub struct Shown;

    impl Shown {
        pub async fn replace(&mut self, summary: &str, body: &str, _expires_ms: i32) {
            notify_rust::Notification::new()
                .appname("tstt")
                .summary(summary)
                .body(body)
                .show()
                .ok();
        }

        pub async fn close(&mut self) {}
    }
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests {
    use super::desktop::notification_id;

    #[test]
    fn busctl_replies_give_the_notification_id() {
        assert_eq!(notification_id("u 42\n"), Some(42));
        assert_eq!(notification_id(""), None);
        assert_eq!(notification_id("s \"x\""), None);
    }
}
