use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const LIMIT: u64 = 128 * 1024;
pub const MAX_PINS: usize = 12;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub use_path: bool,
    pub pins: Vec<String>,
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn path() -> io::Result<PathBuf> {
    let path = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(io::ErrorKind::NotFound)?);
    if !path.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(path.join("native").join("Shell").join("settings.json"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunChoice {
    #[default]
    Windows,
    Native,
}

/// Separate file: stable Shell 0.1.1 uses strict decoding of settings.json.
/// Its pins and Path choice are still readable if the user rolls back.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Routes {
    pub run: RunChoice,
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn routes_path() -> io::Result<PathBuf> {
    Ok(path()?.with_file_name("routes.json"))
}

fn load<T: serde::de::DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    let f = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    f.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Файл настроек Shell слишком большой",
        ));
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

fn save(path: &Path, prefs: &impl Serialize) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    let bytes = serde_json::to_vec_pretty(prefs).map_err(io::Error::other)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Файл настроек Shell слишком большой",
        ));
    }
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

impl Routes {
    pub fn load(path: &Path) -> io::Result<Self> {
        load(path)
    }
    pub fn save(&self, path: &Path) -> io::Result<()> {
        save(path, self)
    }
}

impl Preferences {
    pub fn load(path: &Path) -> io::Result<Self> {
        let prefs: Self = load(path)?;
        if prefs.pins.len() > MAX_PINS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Слишком много закреплений",
            ));
        }
        Ok(prefs)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        save(path, self)
    }

    pub fn toggle_pin(&mut self, id: &str) -> bool {
        if let Some(i) = self.pins.iter().position(|pin| pin == id) {
            self.pins.remove(i);
        } else if self.pins.len() < MAX_PINS {
            self.pins.push(id.into());
        } else {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_defaults_and_rollback_preserve_the_old_preferences() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let old = dir.path().join("settings.json");
        let new = dir.path().join("routes.json");
        let prefs = Preferences {
            use_path: true,
            pins: vec!["pinned".into()],
        };
        prefs.save(&old)?;
        let before = fs::read(&old)?;
        assert_eq!(Routes::load(&new)?.run, RunChoice::Windows);
        assert!(!new.exists());
        Routes {
            run: RunChoice::Native,
        }
        .save(&new)?;
        assert_eq!(Routes::load(&new)?.run, RunChoice::Native);
        assert_eq!(fs::read(&old)?, before);
        assert_eq!(Preferences::load(&old)?, prefs);
        fs::write(&new, br#"{"run":"unexpected"}"#)?;
        assert!(Routes::load(&new).is_err());
        Ok(())
    }

    #[test]
    fn only_explicit_edits_persist_and_defaults_use_windows() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("Shell").join("settings.json");
        let mut settings = Preferences::load(&file)?;
        assert!(!settings.use_path);
        assert!(!file.exists());
        assert!(settings.toggle_pin("0:вводный пример.lnk"));
        settings.save(&file)?;
        assert_eq!(Preferences::load(&file)?, settings);
        assert!(settings.toggle_pin("0:вводный пример.lnk"));
        settings.use_path = true;
        settings.save(&file)?;
        assert_eq!(Preferences::load(&file)?, settings);
        Ok(())
    }
}
