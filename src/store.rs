//! The application's own table in the SQLite database it shares with the session.
//!
//! grammers keeps the session in tables of its own and tracks their layout with
//! `PRAGMA user_version`; this module never touches either, so the two coexist in one file.

use std::fs;
use std::io;
use std::path::Path;

use libsql::{Builder, Connection, params};

type Error = Box<dyn std::error::Error + Send + Sync>;

/// The application registered at https://my.telegram.org.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    pub api_id: i32,
    pub api_hash: String,
}

/// Creates the database's directory for the owner alone. The file holds the account's
/// authorization key, and SQLite keeps journal files beside it.
pub fn make_directory_private(database: &Path) -> io::Result<()> {
    let Some(directory) = database.parent() else {
        return Ok(());
    };
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(directory)
}

/// Windows has no such modes: there a user's own folders are closed to others as they come.
pub fn make_file_private(database: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(database, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = database;
    Ok(())
}

async fn open(database: &Path) -> Result<Connection, Error> {
    make_directory_private(database)?;
    let connection = Builder::new_local(database).build().await?.connect()?;
    make_file_private(database)?;
    connection
        .execute(
            "CREATE TABLE IF NOT EXISTS tstt_credentials (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                api_id INTEGER NOT NULL,
                api_hash TEXT NOT NULL)",
            params![],
        )
        .await?;
    Ok(connection)
}

pub async fn load(database: &Path) -> Result<Option<Credentials>, Error> {
    let connection = open(database).await?;
    let mut rows = connection
        .query("SELECT api_id, api_hash FROM tstt_credentials", params![])
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(None);
    };
    Ok(Some(Credentials {
        api_id: row.get(0)?,
        api_hash: row.get(1)?,
    }))
}

pub async fn save(database: &Path, credentials: &Credentials) -> Result<(), Error> {
    open(database)
        .await?
        .execute(
            "INSERT OR REPLACE INTO tstt_credentials (id, api_id, api_hash) VALUES (1, ?1, ?2)",
            params![credentials.api_id, credentials.api_hash.as_str()],
        )
        .await?;
    Ok(())
}

pub async fn clear(database: &Path) -> Result<(), Error> {
    open(database)
        .await?
        .execute("DELETE FROM tstt_credentials", params![])
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use grammers_session::storages::SqliteSession;

    use super::*;

    /// A directory of its own for one test, removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let name = format!(
                "tstt-test-store-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            Self(std::env::temp_dir().join(name))
        }

        fn database(&self) -> PathBuf {
            self.0.join("nested/tstt.sqlite")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn credentials(api_hash: &str) -> Credentials {
        Credentials {
            api_id: 12345,
            api_hash: api_hash.to_string(),
        }
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        fs::metadata(path).expect("metadata").permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn a_new_database_has_no_credentials() {
        let scratch = Scratch::new();
        assert_eq!(load(&scratch.database()).await.expect("load"), None);
    }

    #[tokio::test]
    async fn saved_credentials_are_loaded_and_replaced() {
        let scratch = Scratch::new();
        let database = scratch.database();
        save(&database, &credentials("first")).await.expect("save");
        save(&database, &credentials("second")).await.expect("save");
        assert_eq!(
            load(&database).await.expect("load"),
            Some(credentials("second"))
        );
    }

    #[tokio::test]
    async fn cleared_credentials_are_gone() {
        let scratch = Scratch::new();
        let database = scratch.database();
        save(&database, &credentials("hash")).await.expect("save");
        clear(&database).await.expect("clear");
        assert_eq!(load(&database).await.expect("load"), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_database_is_private_to_its_owner() {
        let scratch = Scratch::new();
        let database = scratch.database();
        save(&database, &credentials("hash")).await.expect("save");
        assert_eq!(mode(&database), 0o600);
        assert_eq!(mode(database.parent().expect("a parent")), 0o700);
    }

    #[tokio::test]
    async fn credentials_and_the_session_share_one_file() {
        let scratch = Scratch::new();
        let database = scratch.database();
        save(&database, &credentials("hash")).await.expect("save");
        // The session creates its tables in a database that already has ours.
        drop(SqliteSession::open(&database).await.expect("a session"));
        assert_eq!(
            load(&database).await.expect("load"),
            Some(credentials("hash"))
        );
        // And ours are created in a database that already has the session's.
        save(&database, &credentials("again")).await.expect("save");
        drop(SqliteSession::open(&database).await.expect("a session"));
        assert_eq!(
            load(&database).await.expect("load"),
            Some(credentials("again"))
        );
    }
}
