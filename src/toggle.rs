//! What makes `tstt dictate` a toggle. The first invocation holds something a second one can
//! reach, and being reached is the signal to stop: a socket in the user's runtime directory
//! on Unix, a named pipe on Windows.

use crate::telegram::Error;

pub struct Toggle(held::Held);

impl Toggle {
    /// Tells a running session to stop. False when there is none.
    pub async fn stop_running() -> Result<bool, Error> {
        held::stop_running().await
    }

    /// Becomes the session.
    pub fn claim() -> Result<Self, Error> {
        Ok(Self(held::claim()?))
    }

    /// Resolves when a second invocation asks to stop.
    pub async fn stopped(&self) {
        self.0.reached().await;
    }
}

#[cfg(unix)]
mod held {
    use std::io;
    use std::path::{Path, PathBuf};

    use tokio::net::{UnixListener, UnixStream};

    use crate::config;
    use crate::telegram::Error;

    pub struct Held {
        listener: UnixListener,
        _socket: RemoveOnDrop,
    }

    fn socket() -> Result<PathBuf, Error> {
        Ok(config::runtime_dir()?.join("tstt-dictate.sock"))
    }

    pub async fn stop_running() -> Result<bool, Error> {
        Ok(reach(&socket()?).await)
    }

    pub fn claim() -> Result<Held, Error> {
        Ok(Held::at(socket()?)?)
    }

    pub(super) async fn reach(socket: &Path) -> bool {
        UnixStream::connect(socket).await.is_ok()
    }

    impl Held {
        /// A socket file nobody listens on is left by a session that was killed, and is
        /// taken over.
        pub(super) fn at(socket: PathBuf) -> io::Result<Self> {
            match std::fs::remove_file(&socket) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            Ok(Self {
                listener: UnixListener::bind(&socket)?,
                _socket: RemoveOnDrop(socket),
            })
        }

        pub async fn reached(&self) {
            self.listener.accept().await.ok();
        }
    }

    struct RemoveOnDrop(PathBuf);

    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            std::fs::remove_file(&self.0).ok();
        }
    }
}

#[cfg(windows)]
mod held {
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};

    use crate::telegram::Error;

    /// What Windows answers when the pipe exists and someone else is at it already.
    const PIPE_BUSY: i32 = 231;

    pub struct Held(NamedPipeServer);

    /// A pipe of the user's own: the names of pipes are shared by everyone on the machine.
    fn name() -> String {
        let user = std::env::var("USERNAME").unwrap_or_default();
        format!(r"\\.\pipe\tstt-dictate-{user}")
    }

    pub async fn stop_running() -> Result<bool, Error> {
        match ClientOptions::new().open(name()) {
            Ok(_) => Ok(true),
            Err(error) if error.raw_os_error() == Some(PIPE_BUSY) => Ok(true),
            Err(_) => Ok(false),
        }
    }

    /// The pipe goes with the process that made it, so none is ever left behind.
    pub fn claim() -> Result<Held, Error> {
        let server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(name())?;
        Ok(Held(server))
    }

    impl Held {
        pub async fn reached(&self) {
            self.0.connect().await.ok();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::held::{Held, reach};

    fn scratch_socket() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "tstt-test-{}-{}.sock",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        std::env::temp_dir().join(name)
    }

    #[tokio::test]
    async fn a_second_invocation_reaches_the_session() {
        let socket = scratch_socket();
        assert!(!reach(&socket).await);

        let held = Held::at(socket.clone()).expect("a socket");
        assert!(reach(&socket).await);
        held.reached().await;
        drop(held);
        assert!(!socket.exists(), "the session takes its socket with it");
    }

    #[tokio::test]
    async fn a_socket_left_by_a_dead_session_is_taken_over() {
        let socket = scratch_socket();
        // A session that is killed does not get to remove its socket.
        drop(std::os::unix::net::UnixListener::bind(&socket).expect("a socket"));
        assert!(socket.exists());
        // A process another test is starting holds a copy of the listener for a moment.
        let mut tries = 0;
        while reach(&socket).await {
            tries += 1;
            assert!(tries < 100, "nobody listens, yet the socket answers");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let _held = Held::at(socket.clone()).expect("a socket over the stale file");
        assert!(reach(&socket).await);
    }
}
