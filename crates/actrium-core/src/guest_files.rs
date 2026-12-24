use crate::{GuestLocalStorage, GuestLocalStorageError as Error};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{Transaction, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

const MAX_FILE: u64 = 256 * 1024 * 1024;
const MAX_ORIGIN: u64 = 1024 * 1024 * 1024;
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS guest_files(
              id TEXT PRIMARY KEY, origin TEXT NOT NULL, pending TEXT, size INTEGER NOT NULL,
              name TEXT, mime TEXT, touched INTEGER NOT NULL, UNIQUE(origin,pending));
              CREATE TABLE IF NOT EXISTS guest_chunks(
              id TEXT NOT NULL, pos INTEGER NOT NULL, data BLOB NOT NULL, PRIMARY KEY(id,pos)) WITHOUT ROWID;
              CREATE TRIGGER IF NOT EXISTS delete_guest_chunks AFTER DELETE ON guest_files
              BEGIN DELETE FROM guest_chunks WHERE id=OLD.id; END;";

const CHUNK: usize = 256 * 1024;

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Request {
    Write {
        transfer: u64,
        offset: u64,
        base64: String,
    },
    Finish {
        transfer: u64,
        offset: u64,
        name: String,
        r#type: String,
    },
    Abort {
        transfer: u64,
    },
    Get {
        file_id: Uuid,
    },
    Read {
        file_id: Uuid,
        offset: u64,
    },
    Remove {
        file_id: Uuid,
    },
}

fn io_error(error: std::io::Error) -> Error {
    Error::DatabaseFailure(format!("Guest preview staging failed: {error}"))
}

fn invalid() -> Error {
    Error::DatabaseFailure("Invalid or unavailable Guest file".into())
}
fn db(error: rusqlite::Error) -> Error {
    Error::DatabaseFailure(format!("Guest file storage: {error}"))
}

fn copy_chunks(
    tx: &Transaction<'_>,
    id: String,
    size: u64,
    file: &mut impl std::io::Write,
) -> Result<(), Error> {
    let mut query = tx
        .prepare("SELECT data FROM guest_chunks WHERE id=?1 ORDER BY pos")
        .map_err(db)?;
    let mut rows = query.query([id]).map_err(db)?;
    let mut total = 0;
    while let Some(row) = rows.next().map_err(db)? {
        let data: Vec<u8> = row.get(0).map_err(db)?;
        file.write_all(&data).map_err(io_error)?;
        total += data.len() as u64;
    }
    if total != size {
        return Err(invalid());
    }
    file.flush().map_err(io_error)
}

impl GuestLocalStorage {
    /// Only the native Host supplies the staging directory. Never accept a Guest path.
    pub fn stage_file(
        &self,
        origin: String,
        file_id: String,
        directory: String,
    ) -> Result<String, Error> {
        let id = Uuid::parse_str(&file_id)
            .map_err(|_| invalid())?
            .to_string();
        self.with_connection(|conn| {
            let tx = conn.transaction().map_err(db)?;
            let (name, size): (String, u64) = tx.query_row(
                "SELECT name, size FROM guest_files WHERE id=?1 AND origin=?2 AND pending IS NULL",
                params![id, origin], |row| Ok((row.get(0)?, row.get(1)?)),
            ).map_err(db)?;
            let suffix = name.rsplit_once('.').map_or("", |(_, ext)| ext);
            let mut path = std::path::PathBuf::from(directory).join(Uuid::new_v4().to_string());
            if suffix.len() <= 12 && suffix.bytes().all(|c| c.is_ascii_alphanumeric()) {
                path.set_extension(suffix);
            }
            let mut options = std::fs::OpenOptions::new();
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options
                .create_new(true)
                .write(true)
                .open(&path)
                .map_err(io_error)?;
            let result = copy_chunks(&tx, id, size, &mut file);
            drop(file);
            if result.is_err() {
                std::fs::remove_file(&path).map_err(io_error)?;
            }
            result?;
            Ok(path.to_string_lossy().into_owned())
        })
    }

    pub fn file_operation(
        &self,
        origin: String,
        document: String,
        request: String,
    ) -> Result<String, Error> {
        if origin.is_empty() || document.is_empty() || request.len() > 360_000 {
            return Err(invalid());
        }
        let op: Request = serde_json::from_str(&request).map_err(|_| invalid())?;
        self.with_connection(|conn| {
            let behavior = if matches!(op, Request::Get { .. } | Request::Read { .. }) {
                TransactionBehavior::Deferred
            } else {
                TransactionBehavior::Immediate
            };
            let tx = conn.transaction_with_behavior(behavior).map_err(db)?;
            if matches!(
                op,
                Request::Write { offset: 0, .. }
                    | Request::Finish { offset: 0, .. }
                    | Request::Abort { .. }
                    | Request::Remove { .. }
            ) {
                tx.execute_batch(SCHEMA).map_err(db)?;
            }
            let result = Files {
                tx: &tx,
                origin: &origin,
                document: &document,
            }
            .apply(op)?;
            tx.commit().map_err(db)?;
            Ok(result.to_string())
        })
    }
}

struct Files<'a> {
    tx: &'a Transaction<'a>,
    origin: &'a str,
    document: &'a str,
}

impl Files<'_> {
    fn apply(&self, op: Request) -> Result<Value, Error> {
        match op {
            Request::Write {
                transfer,
                offset,
                base64,
            } => {
                self.write(transfer, offset, base64)?;
            }
            Request::Finish {
                transfer,
                offset,
                name,
                r#type,
            } => return self.finish(transfer, offset, name, r#type),
            Request::Abort { transfer } => {
                self.tx
                    .execute(
                        "DELETE FROM guest_files WHERE origin=?1 AND pending=?2",
                        params![self.origin, format!("{}:{transfer}", self.document)],
                    )
                    .map_err(db)?;
            }
            Request::Get { file_id } => return self.get(file_id.to_string()),
            Request::Read { file_id, offset } => {
                let data: Vec<u8> = self
                    .tx
                    .query_row(
                        "SELECT data FROM guest_chunks JOIN guest_files USING(id)
                    WHERE origin=?1 AND pending IS NULL AND id=?2 AND pos=?3",
                        params![self.origin, file_id.to_string(), offset],
                        |r| r.get(0),
                    )
                    .map_err(db)?;
                return Ok(Value::String(STANDARD.encode(data)));
            }
            Request::Remove { file_id } => {
                self.tx
                    .execute(
                        "DELETE FROM guest_files WHERE origin=?1 AND id=?2 AND pending IS NULL",
                        params![self.origin, file_id.to_string()],
                    )
                    .map_err(db)?;
            }
        }
        Ok(Value::Null)
    }

    fn write(&self, transfer: u64, offset: u64, base64: String) -> Result<(), Error> {
        let bytes = STANDARD.decode(base64).map_err(|_| invalid())?;
        if bytes.is_empty() || bytes.len() > CHUNK {
            return Err(invalid());
        }
        let id = self.transfer(transfer, offset, bytes.len() as u64)?;
        self.tx
            .execute(
                "INSERT INTO guest_chunks VALUES(?1,?2,?3)",
                params![id, offset, bytes],
            )
            .map_err(db)?;
        Ok(())
    }

    fn finish(
        &self,
        transfer: u64,
        offset: u64,
        name: String,
        r#type: String,
    ) -> Result<Value, Error> {
        if name.is_empty()
            || name.len() > 255
            || name == "."
            || name == ".."
            || name.contains(['/', '\\'])
            || r#type.len() > 255
            || name.chars().chain(r#type.chars()).any(char::is_control)
        {
            return Err(invalid());
        }
        let id = self.transfer(transfer, offset, 0)?;
        self.tx
            .execute(
                "UPDATE guest_files SET pending=NULL,name=?2,mime=?3 WHERE id=?1",
                params![id, name, r#type],
            )
            .map_err(db)?;
        self.get(id)
    }

    fn get(&self, id: String) -> Result<Value, Error> {
        self.tx.query_row(
            "SELECT name,mime,size FROM guest_files WHERE id=?1 AND origin=?2 AND pending IS NULL",
            params![id, self.origin], |row| Ok(json!({
                "fileId": id, "name": row.get::<_,String>(0)?,
                "type": row.get::<_,String>(1)?, "size": row.get::<_,u64>(2)?
            })),
        ).map_err(db)
    }

    fn transfer(&self, transfer: u64, offset: u64, length: u64) -> Result<String, Error> {
        if transfer == 0 {
            return Err(invalid());
        }
        if offset > MAX_FILE - length {
            return Err(Error::QuotaExceeded);
        }
        let key = format!("{}:{transfer}", self.document);
        if offset == 0 {
            self.tx.execute(
                "DELETE FROM guest_files WHERE origin=?1 AND pending IS NOT NULL AND touched<unixepoch()-3600",
                [self.origin],
            ).map_err(db)?;
            self.tx.execute("INSERT INTO guest_files(id,origin,pending,size,touched) VALUES(?1,?2,?3,0,unixepoch())",
                params![Uuid::new_v4().to_string(),self.origin,key]).map_err(db)?;
        }
        let (id, size): (String, u64) = self
            .tx
            .query_row(
                "SELECT id,size FROM guest_files WHERE origin=?1 AND pending=?2",
                params![self.origin, key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(db)?;
        if size != offset {
            return Err(invalid());
        }
        let used: u64 = self
            .tx
            .query_row(
                "SELECT SUM(size) FROM guest_files WHERE origin=?1",
                [self.origin],
                |r| r.get(0),
            )
            .map_err(db)?;
        if used > MAX_ORIGIN - length {
            return Err(Error::QuotaExceeded);
        }
        self.tx
            .execute(
                "UPDATE guest_files SET size=?2,touched=unixepoch() WHERE id=?1",
                params![id, size + length],
            )
            .map_err(db)?;
        Ok(id)
    }
}
