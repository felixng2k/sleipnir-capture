use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::image::{MosaicEffect, Style, Tool};
use serde::{Deserialize, Serialize};

const DEFAULT_HOTKEY: &str = "Alt+F2";
const DEFAULT_CONFIG: &str = r##"# On Windows, settings reload when you save this file.
# On Linux, restart SleipnirCapture to apply changes.
# Modifiers: Ctrl, Shift, Alt, Win. Keys: A-Z, 0-9, F1-F24.
hotkey = "Alt+F2"

# Press E after selecting to open this executable with the PNG.
# An empty path uses Paint on Windows. On Linux, set your editor's path.
[editor]
path = ""

[save]
# Empty uses the system Pictures folder.
# Relative folders start beside the EXE on Windows or beside this file on Linux.
directory = ""
# Local time. Tokens: yyyy = year, MM = month, dd = day,
# HH = hour (24-hour), mm = minute, ss = second. Other characters are literal.
filename_pattern = "yyyy-MM-dd-HHmmss.png"

[appearance]
dim_percent = 75 # 0–100, from undimmed to black
theme = "dark" # dark, light, or grey
outline_px = 3 # 1–12 physical pixels

[ellipse]
color = "#F5233E"
width = 3
opacity = 100

[rectangle]
color = "#F5233E"
width = 3
opacity = 100

[arrow]
color = "#F5233E"
width = 3
opacity = 100

[pen]
color = "#F5233E"
width = 3
opacity = 100

[mosaic]
width = 12 # Block size in pixels.
"##;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Config {
    hotkey: Option<String>,
    appearance: Appearance,
    editor: Editor,
    save: SaveOptions,
    #[serde(flatten)]
    styles: ToolStyles,
}

const DEFAULT_FILENAME_PATTERN: &str = "yyyy-MM-dd-HHmmss.png";

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct SaveOptions {
    directory: PathBuf,
    filename_pattern: String,
}

impl Default for SaveOptions {
    fn default() -> Self {
        Self {
            directory: Default::default(),
            filename_pattern: DEFAULT_FILENAME_PATTERN.to_owned(),
        }
    }
}

impl SaveOptions {
    pub fn folder(
        &self,
        executable_dir: &Path,
        default: impl FnOnce() -> Option<PathBuf>,
    ) -> io::Result<Option<PathBuf>> {
        if self.directory.as_os_str().is_empty() {
            return Ok(default().filter(|path| path.is_dir()));
        }
        let path = executable_dir.join(&self.directory);
        if !path.is_dir() {
            return Err(io::Error::other(format!(
                "Configured save folder does not exist: {}",
                path.display()
            )));
        }
        Ok(Some(path))
    }

    pub fn filename(&self, time: LocalDateTime) -> io::Result<String> {
        let tokens = [
            ("yyyy", format!("{:04}", time.year)),
            ("MM", format!("{:02}", time.month)),
            ("dd", format!("{:02}", time.day)),
            ("HH", format!("{:02}", time.hour)),
            ("mm", format!("{:02}", time.minute)),
            ("ss", format!("{:02}", time.second)),
        ];
        let mut pattern = self.filename_pattern.as_str();
        let mut name = String::new();
        while let Some(ch) = pattern.chars().next() {
            if let Some((token, value)) =
                tokens.iter().find(|(token, _)| pattern.starts_with(token))
            {
                name.push_str(value);
                pattern = &pattern[token.len()..];
            } else {
                if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
                    return Err(io::Error::other(
                        "The save filename pattern contains an invalid filename character.",
                    ));
                }
                name.push(ch);
                pattern = &pattern[ch.len_utf8()..];
            }
        }
        if name.trim().is_empty() || name.ends_with(['.', ' ']) {
            return Err(io::Error::other(
                "The save filename pattern must produce a filename.",
            ));
        }
        if !name.to_ascii_lowercase().ends_with(".png") {
            name.push_str(".png");
        }
        Ok(name)
    }
}

#[derive(Clone, Copy)]
pub struct LocalDateTime {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Editor {
    path: PathBuf,
}

impl Editor {
    pub fn configured_executable(&self, directory: &Path) -> Option<PathBuf> {
        (!self.path.as_os_str().is_empty()).then(|| directory.join(&self.path))
    }
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Light,
    #[serde(alias = "gray")]
    Grey,
    #[default]
    #[serde(other)]
    Dark,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub dim_percent: i32,
    pub theme: Theme,
    pub outline_px: i32,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            dim_percent: 75,
            theme: Theme::Dark,
            outline_px: 3,
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SavedState {
    pub tool: Option<Tool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wayland_shortcut_enabled: Option<bool>,
    #[serde(flatten)]
    styles: ToolStyles,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct ToolStyles {
    ellipse: Option<StyleOptions>,
    rectangle: Option<StyleOptions>,
    arrow: Option<StyleOptions>,
    pen: Option<StyleOptions>,
    mosaic: Option<StyleOptions>,
}

impl ToolStyles {
    fn for_tool(&mut self, tool: Tool) -> &mut Option<StyleOptions> {
        match tool {
            Tool::Ellipse => &mut self.ellipse,
            Tool::Rectangle => &mut self.rectangle,
            Tool::Arrow => &mut self.arrow,
            Tool::Pen => &mut self.pen,
            Tool::Mosaic => &mut self.mosaic,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct StyleOptions {
    color: Option<String>,
    width: Option<u8>,
    opacity: Option<u8>,
    effect: Option<MosaicEffect>,
}

impl StyleOptions {
    fn apply(&self, style: &mut Style) {
        if let Some(effect) = self.effect {
            style.effect = effect;
        }
        if let Some(rgb) = self.color.as_deref().and_then(parse_color) {
            style.rgb = rgb;
        }
        if let Some(width) = self.width.filter(|width| (1..=32).contains(width)) {
            style.width = width;
        }
        if let Some(opacity) = self.opacity.filter(|opacity| (1..=100).contains(opacity)) {
            style.opacity = opacity;
        }
    }
}

pub struct Settings {
    pub editor: Editor,
    pub save: SaveOptions,
    pub hotkey: Hotkey,
    pub hotkey_name: String,
    pub styles: [Style; Tool::ALL.len()],
    pub appearance: Appearance,
    pub saved: SavedState,
    pub warnings: Vec<String>,
}

impl Settings {
    pub fn load(directory: &Path) -> (Self, Option<String>) {
        let mut warnings = Vec::new();
        let contents = fs::read_to_string(directory.join("config.toml"));
        let config = load(&contents, "config.toml", &mut warnings);
        let saved = load(
            &fs::read_to_string(directory.join("state.toml")),
            "state.toml",
            &mut warnings,
        );
        (Self::from_config(config, saved, warnings), contents.ok())
    }

    pub fn reload(&self, text: &str) -> Result<Self, String> {
        let config = toml::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|error| error.to_string())?;
        let settings = Self::from_config(config, self.saved.clone(), Vec::new());
        if let Some(warning) = settings.warnings.first() {
            return Err(warning.clone());
        }
        Ok(settings)
    }

    fn from_config(mut config: Config, mut saved: SavedState, mut warnings: Vec<String>) -> Self {
        let mut hotkey_name = config.hotkey.unwrap_or_else(|| DEFAULT_HOTKEY.to_owned());
        let hotkey = parse_hotkey(&hotkey_name).unwrap_or_else(|| {
            warnings.push("Invalid hotkey in config.toml.".to_owned());
            hotkey_name = DEFAULT_HOTKEY.to_owned();
            parse_hotkey(&hotkey_name).expect("valid default hotkey")
        });
        let mut styles = [Style::default(); Tool::ALL.len()];
        styles[Tool::Mosaic.index()].width = 12;
        for tool in Tool::ALL {
            let style = &mut styles[tool.index()];
            if let Some(options) = config.styles.for_tool(tool) {
                options.apply(style);
            }
            if let Some(options) = saved.styles.for_tool(tool) {
                options.apply(style);
            }
        }
        styles[Tool::Mosaic.index()].width = styles[Tool::Mosaic.index()].width.max(2);
        Self {
            editor: config.editor,
            save: config.save,
            hotkey,
            hotkey_name,
            styles,
            appearance: Appearance {
                dim_percent: config.appearance.dim_percent.clamp(0, 100),
                outline_px: config.appearance.outline_px.clamp(1, 12),
                ..config.appearance
            },
            saved,
            warnings,
        }
    }
}

impl SavedState {
    pub fn record(&mut self, tool: Tool, style: Style) {
        self.tool = Some(tool);
        *self.styles.for_tool(tool) = Some(StyleOptions {
            color: Some(format!("#{:06X}", style.rgb)),
            width: Some(style.width),
            opacity: Some(style.opacity),
            effect: (tool == Tool::Mosaic).then_some(style.effect),
        });
    }

    pub fn write(&self, directory: &Path) -> io::Result<()> {
        let data = toml::to_string(self).map_err(io::Error::other)?;
        let temporary = directory.join(format!("state-{}.tmp", std::process::id()));
        let result = fs::write(&temporary, data)
            .and_then(|()| fs::rename(&temporary, directory.join("state.toml")));
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }
}

pub fn ensure_config(directory: &Path) -> io::Result<PathBuf> {
    let path = directory.join("config.toml");
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => file.write_all(DEFAULT_CONFIG.as_bytes())?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    Ok(path)
}

fn load<T: Default + serde::de::DeserializeOwned>(
    contents: &io::Result<String>,
    name: &str,
    warnings: &mut Vec<String>,
) -> T {
    let result = match contents {
        Ok(contents) => toml::from_str(contents.trim_start_matches('\u{feff}'))
            .map_err(|error| error.to_string()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return T::default(),
        Err(error) => Err(error.to_string()),
    };
    result.unwrap_or_else(|error| {
        warnings.push(format!("Could not read {name}. Using defaults. {error}"));
        T::default()
    })
}

fn parse_color(color: &str) -> Option<u32> {
    let hex = color.strip_prefix('#')?;
    (hex.len() == 6).then_some(())?;
    u32::from_str_radix(hex, 16).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
    pub key: HotkeyKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyKey {
    Alphanumeric(u8),
    Function(u8),
}

fn parse_hotkey(name: &str) -> Option<Hotkey> {
    let (modifiers, key) = name.rsplit_once('+')?;
    let key = key.trim().to_ascii_uppercase();
    let key = match key.as_bytes() {
        [key] if key.is_ascii_alphanumeric() => HotkeyKey::Alphanumeric(*key),
        _ => {
            let number = key.strip_prefix('F')?.parse().ok()?;
            (1..=24).contains(&number).then_some(())?;
            HotkeyKey::Function(number)
        }
    };
    let mut hotkey = Hotkey {
        control: false,
        shift: false,
        alt: false,
        win: false,
        key,
    };
    for part in modifiers.split('+') {
        let flag = match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" => &mut hotkey.control,
            "shift" => &mut hotkey.shift,
            "alt" => &mut hotkey.alt,
            "win" => &mut hotkey.win,
            _ => return None,
        };
        if *flag {
            return None;
        }
        *flag = true;
    }
    Some(hotkey)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_parsing_keeps_modifiers_and_keys_platform_neutral() {
        assert_eq!(
            parse_hotkey(" Ctrl + Shift + f12 "),
            Some(Hotkey {
                control: true,
                shift: true,
                alt: false,
                win: false,
                key: HotkeyKey::Function(12),
            }),
        );
        assert_eq!(
            parse_hotkey("Alt+z").unwrap().key,
            HotkeyKey::Alphanumeric(b'Z')
        );
        assert!(parse_hotkey("Alt+alt+Z").is_none());
        assert!(parse_hotkey("F2").is_none());
    }

    #[test]
    fn filename_pattern_formats_local_fields_and_rejects_paths() {
        let time = LocalDateTime {
            year: 2026,
            month: 1,
            day: 9,
            hour: 17,
            minute: 4,
            second: 6,
        };
        assert_eq!(
            SaveOptions::default().filename(time).unwrap(),
            "2026-01-09-170406.png"
        );
        let config: Config = toml::from_str(
            r#"[save]
filename_pattern = "Capture-yyyyMMdd"
"#,
        )
        .unwrap();
        assert_eq!(config.save.filename(time).unwrap(), "Capture-20260109.png");
        let malformed = SaveOptions {
            filename_pattern: "../yyyy".to_owned(),
            ..Default::default()
        };
        assert!(malformed.filename(time).is_err());
    }

    #[test]
    fn appearance_defaults_and_overrides_preserve_the_hotkey_and_tool_styles() {
        let legacy: Config = toml::from_str("hotkey = 'Alt+F8'").unwrap();
        assert_eq!(legacy.appearance.dim_percent, 75);
        assert_eq!(legacy.appearance.outline_px, 3);
        assert!(matches!(legacy.appearance.theme, Theme::Dark));
        let mut edited: Config = toml::from_str(
            "hotkey = 'Alt+F8'\n[appearance]\ndim_percent = 45\noutline_px = 4\ntheme = 'grey'\n[pen]\nwidth = 5",
        ).unwrap();
        assert_eq!(edited.hotkey.as_deref(), Some("Alt+F8"));
        assert_eq!(edited.appearance.dim_percent, 45);
        assert_eq!(edited.appearance.outline_px, 4);
        assert!(matches!(edited.appearance.theme, Theme::Grey));
        assert_eq!(
            edited.styles.for_tool(Tool::Pen).as_ref().unwrap().width,
            Some(5)
        );
        let light: Config = toml::from_str("[appearance]\ntheme = 'light'").unwrap();
        assert!(matches!(light.appearance.theme, Theme::Light));
    }

    #[test]
    fn defaults_and_last_used_style_round_trip() {
        let mut config: Config = toml::from_str(DEFAULT_CONFIG).unwrap();
        assert_eq!(
            config.hotkey.as_deref().and_then(parse_hotkey),
            parse_hotkey(DEFAULT_HOTKEY)
        );
        assert!(config.styles.for_tool(Tool::Pen).is_some());
        let mut saved = SavedState::default();
        saved.record(
            Tool::Arrow,
            Style {
                rgb: 0x123456,
                width: 12,
                opacity: 75,
                ..Style::default()
            },
        );
        let mut restored: SavedState = toml::from_str(&toml::to_string(&saved).unwrap()).unwrap();
        assert_eq!(restored.tool, Some(Tool::Arrow));
        assert!(restored.styles.for_tool(Tool::Pen).is_none());
        let mut style = Style::default();
        restored
            .styles
            .for_tool(Tool::Arrow)
            .as_ref()
            .unwrap()
            .apply(&mut style);
        assert_eq!((style.rgb, style.width, style.opacity), (0x123456, 12, 75));
    }
}
