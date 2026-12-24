//! User settings, stored as TOML and editable from the tray menu.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The wheel follows the focused app. Off: press selects a channel by hand.
    pub follow_focused_app: bool,
    /// The wheel changes only the focused app instead of its whole channel.
    pub focused_app_only: bool,
    /// Browse only channels that are playing sound.
    pub only_active_channels: bool,
    pub show_hud: bool,
    /// Mix id in OpenXLR. Empty means the default monitor mix (what you hear).
    pub mix: String,
    pub step_percent: u32,
    /// Meter position (0 = -60 dBFS, 1 = 0 dBFS) above which a channel is active.
    pub activity_threshold: f32,
    pub active_hold_ms: u64,
    pub hud_hide_ms: u64,
    pub hud_opacity: f32,
    /// Output name such as "DP-1". Empty means the screen in use.
    pub hud_output: String,
    /// Restrict the wheel to input devices whose name contains one of these.
    /// Empty means every volume wheel and media-key device.
    pub wheel_devices: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            follow_focused_app: true,
            focused_app_only: false,
            only_active_channels: true,
            show_hud: true,
            mix: String::new(),
            step_percent: 2,
            activity_threshold: 0.16,
            active_hold_ms: 3_500,
            hud_hide_ms: 1_800,
            hud_opacity: 0.9,
            hud_output: String::new(),
            wheel_devices: Vec::new(),
        }
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
            });
        base.join("noisetoggle/settings.toml")
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(toml::from_str::<Self>(&text)
                .with_context(|| format!("{} is not valid", path.display()))?
                .normalized()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("toml.new");
        std::fs::write(&temporary, toml::to_string_pretty(self)?)?;
        std::fs::rename(&temporary, path)?;
        Ok(())
    }

    fn normalized(mut self) -> Self {
        self.step_percent = self.step_percent.clamp(1, 25);
        self.hud_hide_ms = self.hud_hide_ms.clamp(300, 30_000);
        self.active_hold_ms = self.active_hold_ms.clamp(100, 60_000);
        let or = |value: f32, default: f32| if value.is_finite() { value } else { default };
        self.activity_threshold = or(self.activity_threshold, 0.16).clamp(0.0, 1.0);
        self.hud_opacity = or(self.hud_opacity, 0.9).clamp(0.2, 1.0);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_files_keep_defaults_and_bad_numbers_are_limited() {
        let settings: Settings = toml::from_str("step_percent = 900\nmix = \"stream\"").unwrap();
        let settings = settings.normalized();
        assert_eq!(settings.step_percent, 25);
        assert_eq!(settings.mix, "stream");
        assert!(settings.follow_focused_app);
    }

    #[test]
    fn settings_survive_a_round_trip() {
        let path = std::env::temp_dir().join(format!("nt-settings-{}.toml", std::process::id()));
        let settings = Settings { step_percent: 7, hud_output: "DP-2".into(), ..Default::default() };
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), settings);
        std::fs::remove_file(path).unwrap();
    }
}
