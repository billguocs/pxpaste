use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const GUIDE_FILE: &str = "first-use-guide";
const PENDING: &str = "pending";
const DONE: &str = "done";

pub struct FirstUseGuide {
    marker: PathBuf,
    pub pending: bool,
}

impl FirstUseGuide {
    /// Call before AppState opens/creates the capture database.
    pub fn load(data_dir: &Path) -> Self {
        let marker = data_dir.join(GUIDE_FILE);
        let saved = fs::read_to_string(&marker).ok();
        let had_database = data_dir.join("pxpaste.db").exists();
        Self {
            marker,
            pending: should_show_at_startup(had_database, saved.as_deref()),
        }
    }

    /// Once the data directory exists, keep the guide pending until the user dismisses it.
    pub fn remember_pending(&self) -> io::Result<()> {
        if self.pending {
            fs::write(&self.marker, PENDING)?;
        }
        Ok(())
    }

    pub fn dismiss(&mut self) -> io::Result<()> {
        if self.pending {
            fs::write(&self.marker, DONE)?;
            self.pending = false;
        }
        Ok(())
    }
}

fn should_show_at_startup(had_database: bool, saved: Option<&str>) -> bool {
    match saved {
        Some(PENDING) => true,
        Some(DONE) => false,
        _ => !had_database,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_or_pending_profiles_open_automatically() {
        assert!(should_show_at_startup(false, None));
        assert!(should_show_at_startup(true, Some(PENDING)));
        assert!(!should_show_at_startup(true, None));
        assert!(!should_show_at_startup(true, Some(DONE)));
        assert!(!should_show_at_startup(false, Some(DONE)));
    }
}
