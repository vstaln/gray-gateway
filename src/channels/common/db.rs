use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

type FileId = (u64, u64);

struct Idle {
    path: PathBuf,
    file: FileId,
    conn: Connection,
}

const KEEP: usize = 8;
static IDLE: Mutex<Vec<Idle>> = Mutex::new(Vec::new());

#[cfg(unix)]
fn file_id(path: &Path) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn file_id(_: &Path) -> Option<FileId> {
    None
}

fn take(path: &Path, file: FileId) -> Option<Connection> {
    let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
    idle.retain(|i| i.path != path || i.file == file);
    let at = idle.iter().rposition(|i| i.path == path)?;
    Some(idle.swap_remove(at).conn)
}

fn keep(path: &Path, file: FileId, conn: Connection) {
    let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
    if idle.len() < KEEP {
        idle.push(Idle {
            path: path.to_path_buf(),
            file,
            conn,
        });
    }
}

pub(crate) fn with_conn<T>(
    path: &Path,
    connect: fn(&Path) -> Result<Connection, String>,
    f: impl FnOnce(&Connection) -> Result<T, String>,
) -> Result<T, String> {
    let file = file_id(path);
    let conn = match file.and_then(|file| take(path, file)) {
        Some(conn) => conn,
        None => connect(path)?,
    };
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|_| "queue is busy".to_string())?;
    match f(&conn) {
        Ok(v) => {
            conn.execute_batch("COMMIT")
                .map_err(|_| "cannot commit queue".to_string())?;
            if let Some(file) = file
                && file_id(path) == Some(file)
            {
                keep(path, file, conn);
            }
            Ok(v)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}
