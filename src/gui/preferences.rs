//! Only display preferences live here, outside the vault.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use eframe::egui::{Context, Theme, Vec2, ViewportCommand, vec2};
use serde::{Deserialize, Serialize};

#[derive(Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preferences {
    pub compact: Option<bool>,
    pub light: bool,
}

fn path() -> Option<PathBuf> {
    let dir = |name| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let base = if cfg!(windows) {
        dir("LOCALAPPDATA")?
    } else if cfg!(target_os = "macos") {
        dir("HOME")?.join("Library/Preferences")
    } else {
        dir("XDG_CONFIG_HOME").or_else(|| dir("HOME").map(|p| p.join(".config")))?
    };
    Some(base.join("hush-gui").join("display.json"))
}

impl Preferences {
    pub fn load() -> Self {
        path().and_then(|path| Self::read(&path)).unwrap_or_default()
    }

    fn read(path: &Path) -> Option<Self> {
        let file = std::fs::File::open(path).ok()?;
        serde_json::from_reader(file.take(256)).ok()
    }

    pub fn save(self) -> io::Result<()> {
        self.write(&path().ok_or_else(|| io::Error::other("No local settings folder"))?)
    }

    fn write(self, path: &Path) -> io::Result<()> {
        let dir = path.parent().unwrap();
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&serde_json::to_vec(&self)?)?;
        file.persist(path)?;
        Ok(())
    }

    pub fn size(self, monitor: Option<Vec2>) -> Vec2 {
        if self
            .compact
            .unwrap_or_else(|| monitor.is_some_and(|m| m.y < 800.0 || m.x < 1024.0))
        {
            vec2(400.0, 460.0)
        } else {
            vec2(480.0, 540.0)
        }
    }

    pub fn theme(self) -> Theme {
        if self.light { Theme::Light } else { Theme::Dark }
    }

    pub fn resize(self, ctx: &Context) {
        let (monitor, outer) = ctx.input(|i| (i.viewport().monitor_size, i.viewport().outer_rect));
        let size = self.size(monitor);
        if let Some(rect) = outer {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(rect.center() - size / 2.0));
        }
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_screens_default_to_compact_until_an_explicit_choice() {
        let mut prefs = Preferences::default();
        let laptop = Some(vec2(1366.0, 768.0));
        assert_eq!(prefs.size(laptop), vec2(400.0, 460.0));
        assert_eq!(prefs.size(None), vec2(480.0, 540.0));
        prefs.compact = Some(false);
        assert_eq!(prefs.size(laptop), vec2(480.0, 540.0));
    }

    #[test]
    fn only_display_choices_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("display.json");
        let prefs = Preferences {
            compact: Some(true),
            light: true,
        };
        prefs.write(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"compact":true,"light":true}"#
        );
        assert!(Preferences::read(&path) == Some(prefs));
        std::fs::write(&path, "{").unwrap();
        assert!(Preferences::read(&path).is_none());
    }
}
