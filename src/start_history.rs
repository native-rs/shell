//! Only apps explicitly launched from Shell. Separate versioned file, so an
//! older Shell can still read its existing settings and pin list.
use crate::start_model::RECENT_LIMIT;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct History {
    schema: u8,
    pub ids: Vec<String>,
}
impl Default for History {
    fn default() -> Self {
        Self {
            schema: 1,
            ids: Vec::new(),
        }
    }
}
impl History {
    pub fn read(path: &Path) -> io::Result<Self> {
        let file = match fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::new();
        file.take(32 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 32 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let h: Self = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if h.schema != 1
            || h.ids.len() > RECENT_LIMIT
            || h.ids.iter().any(|id| id.is_empty() || id.len() > 1024)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(h)
    }
    pub fn record(path: &Path, id: &str) -> io::Result<()> {
        if id.is_empty() || id.len() > 1024 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut h = Self::read(path)?;
        h.ids.retain(|known| known != id);
        h.ids.insert(0, id.into());
        h.ids.truncate(RECENT_LIMIT);
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(&serde_json::to_vec(&h)?)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_history_creates_nothing_and_a_future_format_is_preserved() -> io::Result<()> {
        let d = tempfile::tempdir()?;
        let p = d.path().join("recent.v1.json");
        assert!(History::read(&p)?.ids.is_empty() && !p.exists());
        History::record(&p, "a")?;
        History::record(&p, "b")?;
        History::record(&p, "a")?;
        assert_eq!(History::read(&p)?.ids, ["a", "b"]);
        let future = br#"{"schema":2,"ids":[]}"#;
        fs::write(&p, future)?;
        assert!(History::record(&p, "foreign").is_err());
        assert_eq!(fs::read(&p)?, future);
        Ok(())
    }
}
