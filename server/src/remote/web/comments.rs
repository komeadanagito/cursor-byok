//! Stores annotations outside project files, scoped to the authenticated active chat.
use crate::{Error, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

pub(super) fn sync(
    dir: &Path,
    session: &str,
    revision: u64,
    notes: Option<Vec<Value>>,
) -> Result<Value> {
    if session.is_empty() {
        return Err(Error::Protocol("missing comment session".into()));
    }
    fs::create_dir_all(dir)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("write.lock"))?;
    lock.lock()?;
    let file = dir.join(format!("{:x}.json", Sha256::digest(session.as_bytes())));
    let mut snapshot: Value = match fs::read(&file) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({"revision":0,"notes":[]}),
        Err(e) => return Err(e.into()),
    };
    if snapshot["revision"] != revision {
        return Ok(snapshot);
    }
    let Some(notes) = notes else {
        return Ok(json!({"revision":revision}));
    };
    let mut ids = std::collections::HashSet::new();
    if notes.iter().any(|n| {
        !n["id"]
            .as_str()
            .is_some_and(|id| !id.is_empty() && id.len() <= 128 && ids.insert(id))
            || !n["resolved"].is_boolean()
            || n.get("offset").is_some_and(|v| !v.is_u64())
            || n.get("highlight").is_some_and(|v| !v.is_boolean())
            || n.get("forkSession").is_some_and(|v| !v.is_string())
            || n.get("source").is_some_and(|v| {
                !matches!(v["kind"].as_str(), Some("file" | "web" | "diff"))
                    || !v["path"].is_string()
                    || v.get("selector").is_some_and(|x| !x.is_string())
                    || v.get("side")
                        .is_some_and(|x| !matches!(x.as_str(), Some("old" | "new")))
                    || ["line", "end"]
                        .iter()
                        .any(|key| v.get(*key).is_some_and(|x| !x.is_u64()))
            })
            || !n["group"].is_string()
            || !n["quote"].is_string()
            || !n["messages"].as_array().is_some_and(|messages| {
                !messages.is_empty() && messages.iter().all(Value::is_string)
            })
    }) {
        return Err(Error::Protocol("invalid comment data".into()));
    }
    snapshot = json!({"revision":revision+1,"notes":notes});
    let data = serde_json::to_vec(&snapshot)?;
    if data.len() > 512 * 1024 {
        return Err(Error::Protocol(
            "comments exceed 512 KiB per conversation".into(),
        ));
    }
    let tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp.as_file(), &data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(file).map_err(|e| e.error)?;
    Ok(json!({"revision":revision+1,"saved":true}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_sources_duplicates_and_empty_replies_cannot_replace_notes() {
        let dir = tempfile::tempdir().unwrap();
        let n =
            json!({"id":"abc","group":"g","resolved":false,"quote":"example","messages":["fine"]});
        for field in ["source", "messages", "id"] {
            let mut bad = n.clone();
            bad[field] = json!([]);
            assert!(sync(dir.path(), "one", 0, Some(vec![bad])).is_err());
        }
        assert!(sync(dir.path(), "one", 0, Some(vec![n.clone(), n])).is_err());
    }
    #[test]
    fn stale_devices_receive_saved_annotations_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let notes =
            vec![json!({"id":"1","resolved":false,"quote":"a","group":"b","messages":["hello"]})];
        let saved = sync(dir.path(), "one", 0, Some(notes.clone())).unwrap();
        assert_eq!(saved["revision"], 1);
        let stale = sync(dir.path(), "one", 0, Some(vec![])).unwrap();
        assert_eq!(stale["notes"], json!(notes));
        assert_eq!(sync(dir.path(), "two", 0, None).unwrap()["revision"], 0);
    }
}
