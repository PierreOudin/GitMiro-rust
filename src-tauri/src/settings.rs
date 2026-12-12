//! GitMiro settings (GM-77): one versioned JSON file, `settings.json`, in the Tauri app config directory
//! (`%APPDATA%\com.isipharm.gitmiro` on Windows). It is separate from the WebView data (`%LOCALAPPDATA%\...`, where
//! the recent repositories live) and from the Kotlin GitMiro (`gitmiro`) and Gitnuro folders, which are never read
//! or written. See `docs/gm77-settings-storage.md`.
//!
//! Rules: loading never writes; a missing file means defaults; a file that cannot be read or that a newer GitMiro
//! wrote is never replaced; an invalid file is kept under another name before the first save replaces it; a save
//! writes a temporary file and renames it over the old one, so an interrupted save leaves the old file intact.
//! Any change to `Settings` (a field, or a value of a field) must bump `CURRENT_VERSION` and migrate older files
//! (version 1 to 2: GM-79, in `read_stored`).

use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

/// Version 2 (GM-79): Dark Blue and Custom themes, and the custom theme itself. Version 1 files are migrated on load.
const CURRENT_VERSION: u64 = 2;
const FILE_NAME: &str = "settings.json";
/// Kotlin GitMiro has no limit; 32 lane colors is far more than a log shows side by side. Same limit in `src/theme.ts`.
const MAX_GRAPH_COLORS: usize = 32;

/// One temporary file per process, so a second GitMiro process cannot truncate it while this one renames it.
// ponytail: a crash leaves `settings.json.<pid>.tmp` behind (ignored by load); a sweep of stale ones if they pile up.
fn temp_file_name() -> String {
    format!("{FILE_NAME}.{}.tmp", std::process::id())
}

/// Serializes saves within this process (they share the temporary file).
// ponytail: no lock across processes; two GitMiro windows saving at the same instant can lose one save, never
// corrupt the file.
static SAVE_LOCK: Mutex<()> = Mutex::new(());

/// Color theme. `System` follows the OS; the others are the Kotlin GitMiro themes (`dark_blue` and `custom` are the
/// values Kotlin's `ThemeMapper` persists).
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Theme {
    #[default]
    System,
    Light,
    Dark,
    DarkBlue,
    Custom,
}

/// A Kotlin GitMiro theme color: exactly 8 hexadecimal digits `AARRGGBB`, as Kotlin writes them (`%08X`). Kotlin
/// reads a shorter value as transparent and keeps the last 8 digits of a longer one; both are refused as ambiguous.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub(crate) struct Color(String);

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        if value.len() == 8 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            Ok(Self(value.to_ascii_uppercase()))
        } else {
            // Never echoes the value: the file may have been edited by hand.
            Err(D::Error::custom(
                "a theme color must be 8 hexadecimal digits AARRGGBB",
            ))
        }
    }
}

fn graph_colors<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<Color>>, D::Error> {
    let colors = Option::<Vec<Color>>::deserialize(deserializer)?;
    if colors
        .as_ref()
        .is_some_and(|colors| colors.len() > MAX_GRAPH_COLORS)
    {
        return Err(D::Error::custom(format!(
            "graphColors has more than {MAX_GRAPH_COLORS} colors"
        )));
    }
    Ok(colors)
}

/// The Kotlin GitMiro custom theme (`ColorsScheme.kt`), with its key names, so the same JSON works in both apps. The
/// page validates the pasted text with readable messages (`src/theme.ts`); this type checks it again at the trust
/// boundary (IPC and file). Unknown keys are refused, where Kotlin ignores them.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CustomTheme {
    primary: Color,
    primary_variant: Color,
    on_primary: Color,
    secondary: Color,
    on_secondary: Color,
    on_background: Color,
    on_background_secondary: Color,
    error: Color,
    on_error: Color,
    background: Color,
    background_selected: Color,
    surface: Color,
    secondary_surface: Color,
    tertiary_surface: Color,
    add_file: Color,
    deleted_file: Color,
    modified_file: Color,
    conflicting_file: Color,
    dialog_overlay: Color,
    normal_scrollbar: Color,
    hover_scrollbar: Color,
    diff_line_added: Color,
    diff_content_added: Color,
    diff_line_removed: Color,
    diff_content_removed: Color,
    diff_keyword: Color,
    diff_annotation: Color,
    diff_comment: Color,
    is_light: bool,
    /// Optional, as in Kotlin; absent or empty means the default graph colors.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "graph_colors"
    )]
    graph_colors: Option<Vec<Color>>,
}

/// Every field is required: the file and the page must send the whole set (no partial update).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settings {
    pub(crate) theme: Theme,
    /// The last saved custom theme, `null` until one is saved. Kept when another theme is chosen, so Custom can be
    /// picked again. `Option::deserialize` makes the key required (serde would default a missing `Option` to `None`).
    #[serde(deserialize_with = "Option::deserialize")]
    pub(crate) custom_theme: Option<Box<CustomTheme>>, // boxed: 28 colors would make every `Settings` large
}

impl Settings {
    fn check(&self) -> Result<(), &'static str> {
        if self.theme == Theme::Custom && self.custom_theme.is_none() {
            return Err("the custom theme is selected but missing");
        }
        Ok(())
    }
}

/// Version 1 (GM-77): the theme only, with these three values.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsV1 {
    theme: ThemeV1,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ThemeV1 {
    System,
    Light,
    Dark,
}

impl From<SettingsV1> for Settings {
    fn from(v1: SettingsV1) -> Self {
        let theme = match v1.theme {
            ThemeV1::System => Theme::System,
            ThemeV1::Light => Theme::Light,
            ThemeV1::Dark => Theme::Dark,
        };
        Self {
            theme,
            custom_theme: None,
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct LoadedSettings {
    pub(crate) settings: Settings,
    /// Why the defaults are shown instead of the saved settings, for the page to tell the user.
    pub(crate) notice: Option<String>,
}

enum Stored {
    Missing,
    Valid(Settings),
    /// Unparseable, truncated, or an unknown layout. Safe to keep aside and replace.
    Invalid(String),
    /// Written by a newer GitMiro, or unreadable: never replaced.
    Locked(String),
}

fn read_stored(path: &Path) -> Stored {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Stored::Missing,
        Err(error) => {
            return Stored::Locked(format!(
                "Could not read {}: {}",
                path.display(),
                error.kind()
            ));
        }
    };
    // Messages name a position, never the content: a hand-edited file could hold anything.
    let invalid = |error: serde_json::Error| {
        Stored::Invalid(format!(
            "{} is not valid (line {}, column {})",
            path.display(),
            error.line(),
            error.column()
        ))
    };
    let mut value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(error) => return invalid(error),
    };
    let version = value
        .as_object_mut()
        .and_then(|object| object.remove("version"))
        .and_then(|version| version.as_u64());
    // A version 1 file is migrated in memory only: loading never writes, the next save writes version 2.
    let parsed = match version {
        Some(CURRENT_VERSION) => serde_json::from_value::<Settings>(value),
        Some(1) => serde_json::from_value::<SettingsV1>(value).map(Settings::from),
        Some(version) if version > CURRENT_VERSION => {
            return Stored::Locked(format!(
                "{} was written by a newer GitMiro (settings version {version})",
                path.display()
            ));
        }
        _ => {
            return Stored::Invalid(format!(
                "{} has no supported settings version",
                path.display()
            ));
        }
    };
    match parsed {
        Ok(settings) => match settings.check() {
            Ok(()) => Stored::Valid(settings),
            Err(reason) => Stored::Invalid(format!("{} is not valid: {reason}", path.display())),
        },
        Err(error) => invalid(error),
    }
}

pub(crate) fn load(dir: &Path) -> LoadedSettings {
    let (settings, notice) = match read_stored(&dir.join(FILE_NAME)) {
        Stored::Missing => (Settings::default(), None),
        Stored::Valid(settings) => (settings, None),
        Stored::Invalid(reason) => (
            Settings::default(),
            Some(format!(
                "{reason}. Default settings are used; the file is kept under another name on the next save."
            )),
        ),
        Stored::Locked(reason) => (
            Settings::default(),
            Some(format!(
                "{reason}. Default settings are used and will not be saved."
            )),
        ),
    };
    LoadedSettings { settings, notice }
}

pub(crate) fn save(dir: &Path, settings: &Settings) -> Result<(), String> {
    settings
        .check()
        .map_err(|reason| format!("{reason}; settings were not saved"))?;
    let _guard = SAVE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let path = dir.join(FILE_NAME);
    match read_stored(&path) {
        Stored::Locked(reason) => return Err(format!("{reason}; settings were not saved")),
        Stored::Invalid(_) => keep_aside(&path)?,
        Stored::Missing | Stored::Valid(_) => {}
    }
    let mut value = serde_json::to_value(settings).map_err(|error| error.to_string())?;
    value["version"] = CURRENT_VERSION.into();
    let mut bytes = serde_json::to_vec_pretty(&value).map_err(|error| error.to_string())?;
    bytes.push(b'\n');

    let failed = |error: io::Error| {
        format!(
            "Could not save settings to {}: {}",
            path.display(),
            error.kind()
        )
    };
    fs::create_dir_all(dir).map_err(failed)?;
    let temp = dir.join(temp_file_name());
    let written = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, &path) // replaces the old file in one step on the same volume
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written.map_err(failed)
}

/// Renames an invalid settings file to `settings.invalid-<unix seconds>.json` so a save does not destroy it.
fn keep_aside(path: &Path) -> Result<(), String> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let mut kept: PathBuf = path.with_file_name(format!("settings.invalid-{seconds}.json"));
    let mut suffix = 1;
    while kept.exists() {
        kept = path.with_file_name(format!("settings.invalid-{seconds}-{suffix}.json"));
        suffix += 1;
    }
    fs::rename(path, &kept).map_err(|error| {
        format!(
            "Could not keep the invalid {} aside: {}; settings were not saved",
            path.display(),
            error.kind()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{CustomTheme, FILE_NAME, Settings, Theme, load, save, temp_file_name};
    use crate::test_dirs::TempDir;
    use serde_json::{Value, json};
    use std::fs;

    fn dark() -> Settings {
        Settings {
            theme: Theme::Dark,
            custom_theme: None,
        }
    }

    /// The example of the Kotlin GitMiro README at v1.0.8 (`55969783`), with its 9-digit `onPrimary` typo fixed.
    fn kotlin_readme_theme() -> Value {
        json!({
            "primary": "FF456b00", "primaryVariant": "FF456b00", "onPrimary": "FFFFFFFF", "secondary": "FF9c27b0",
            "onBackground": "FF141f00", "onBackgroundSecondary": "FF595858", "error": "FFc93838", "onError": "FFFFFFFF",
            "background": "FFe7f2d3", "backgroundSelected": "C0cee1f2", "surface": "FFc5f078",
            "secondarySurface": "FFedeef2", "tertiarySurface": "FFF4F6FA", "addFile": "FF32A852",
            "deletedFile": "FFc93838", "modifiedFile": "FF0070D8", "conflictingFile": "FFFFB638",
            "dialogOverlay": "AA000000", "normalScrollbar": "FFCCCCCC", "hoverScrollbar": "FF0070D8",
            "diffLineAdded": "FF0070D8", "diffLineRemoved": "FF0070D8", "onSecondary": "FF000000",
            "diffContentAdded": "FF000000", "diffContentRemoved": "FF000000", "diffKeyword": "FF000000",
            "diffAnnotation": "FF000000", "diffComment": "FF000000", "isLight": true,
            "graphColors": ["FF42A5F5", "FFEF5350", "FF78909C", "FFFF7043", "FF66BB6A", "FFEC407A"]
        })
    }

    fn custom() -> Settings {
        Settings {
            theme: Theme::Custom,
            custom_theme: Some(serde_json::from_value(kotlin_readme_theme()).unwrap()),
        }
    }

    fn theme_with(key: &str, value: Value) -> Value {
        let mut theme = kotlin_readme_theme();
        theme[key] = value;
        theme
    }

    fn file_names(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn first_launch_gives_defaults_and_writes_nothing() {
        let root = TempDir::new("settings-first");
        let dir = root.0.join("com.isipharm.gitmiro");
        let loaded = load(&dir);
        assert_eq!(loaded.settings, Settings::default());
        assert_eq!(loaded.settings.theme, Theme::System);
        assert!(loaded.notice.is_none());
        assert!(!dir.exists(), "loading must not create the folder");
    }

    #[test]
    fn saved_settings_survive_a_restart() {
        let root = TempDir::new("settings-restart");
        let dir = root.0.join("config");
        save(&dir, &dark()).unwrap();
        // A restart is a fresh load from disk: nothing is cached in memory.
        let loaded = load(&dir);
        assert_eq!(loaded.settings, dark());
        assert!(loaded.notice.is_none());
        let text = fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            json,
            json!({ "version": 2, "theme": "dark", "custom_theme": null })
        );
        assert_eq!(file_names(&dir), [FILE_NAME], "no temporary file left");
    }

    #[test]
    fn a_corrupt_or_truncated_file_gives_defaults_and_is_kept_on_save() {
        for content in [
            "{\"version\":1,\"theme\":\"da",
            "not json hunter2",
            "",
            "{\"version\":1,\"theme\":\"hunter2\"}",
            "{\"version\":1,\"theme\":\"dark\",\"password\":\"hunter2\"}",
            "{\"version\":1,\"theme\":\"dark_blue\"}",
            "{\"version\":2,\"theme\":\"dark\"}",
            "{\"version\":2,\"theme\":\"custom\",\"custom_theme\":null}",
            "{\"version\":2,\"theme\":\"dark\",\"custom_theme\":{\"primary\":\"hunter2\"}}",
            "{\"theme\":\"dark\"}",
            "{\"version\":0,\"theme\":\"dark\"}",
            "[1]",
        ] {
            let root = TempDir::new("settings-corrupt");
            let dir = &root.0;
            fs::write(dir.join(FILE_NAME), content).unwrap();

            let loaded = load(dir);
            assert_eq!(loaded.settings, Settings::default(), "{content}");
            let notice = loaded.notice.expect(content);
            assert!(
                !notice.contains("hunter2"),
                "notice echoes the file: {notice}"
            );
            assert_eq!(
                fs::read_to_string(dir.join(FILE_NAME)).unwrap(),
                content,
                "loading must not touch the file"
            );

            save(dir, &dark()).unwrap();
            assert_eq!(load(dir).settings, dark());
            let kept: Vec<String> = file_names(dir)
                .into_iter()
                .filter(|name| name.starts_with("settings.invalid-"))
                .collect();
            assert_eq!(kept.len(), 1, "{content}");
            assert_eq!(fs::read_to_string(dir.join(&kept[0])).unwrap(), content);
        }
    }

    #[test]
    fn a_file_from_a_newer_version_is_never_replaced() {
        let root = TempDir::new("settings-newer");
        let dir = &root.0;
        let newer = "{\"version\":3,\"theme\":\"solarized\",\"font\":\"mono\"}";
        fs::write(dir.join(FILE_NAME), newer).unwrap();

        let loaded = load(dir);
        assert_eq!(loaded.settings, Settings::default());
        assert!(loaded.notice.unwrap().contains("newer GitMiro"));
        let error = save(dir, &dark()).unwrap_err();
        assert!(error.contains("not saved"), "{error}");
        assert_eq!(fs::read_to_string(dir.join(FILE_NAME)).unwrap(), newer);
        assert_eq!(file_names(dir), [FILE_NAME]);
    }

    #[test]
    fn an_interrupted_save_leaves_the_previous_settings() {
        let root = TempDir::new("settings-interrupted");
        let dir = &root.0;
        save(dir, &dark()).unwrap();
        // A crash between writing the temporary file and renaming it leaves this behind.
        fs::write(dir.join(temp_file_name()), "{\"version\":1,\"th").unwrap();
        assert_eq!(load(dir).settings, dark());
        assert!(load(dir).notice.is_none());

        let light = Settings {
            theme: Theme::Light,
            custom_theme: None,
        };
        save(dir, &light).unwrap();
        assert_eq!(load(dir).settings, light);
        assert_eq!(file_names(dir), [FILE_NAME]);
    }

    #[test]
    fn a_failed_write_keeps_the_old_file() {
        let root = TempDir::new("settings-failed-write");
        let dir = &root.0;
        save(dir, &dark()).unwrap();
        let before = fs::read(dir.join(FILE_NAME)).unwrap();
        // The temporary file cannot be created: same outcome as a full disk or a denied write.
        fs::create_dir(dir.join(temp_file_name())).unwrap();

        let error = save(dir, &Settings::default()).unwrap_err();
        assert!(error.starts_with("Could not save settings"), "{error}");
        assert_eq!(fs::read(dir.join(FILE_NAME)).unwrap(), before);
        assert_eq!(load(dir).settings, dark());
    }

    #[test]
    fn an_unreadable_file_is_reported_and_never_replaced() {
        let root = TempDir::new("settings-unreadable");
        let dir = &root.0;
        // Reading a directory fails with an error other than NotFound, like a denied read.
        fs::create_dir(dir.join(FILE_NAME)).unwrap();
        fs::write(dir.join(FILE_NAME).join("inside"), "x").unwrap();

        let loaded = load(dir);
        assert_eq!(loaded.settings, Settings::default());
        assert!(loaded.notice.unwrap().starts_with("Could not read"));
        assert!(save(dir, &dark()).is_err());
        assert!(dir.join(FILE_NAME).join("inside").exists());
    }

    #[test]
    fn an_unwritable_config_folder_is_reported() {
        let root = TempDir::new("settings-no-folder");
        // The config folder path is taken by a file, so it cannot be created.
        let dir = root.0.join("com.isipharm.gitmiro");
        fs::write(&dir, "not a folder").unwrap();
        let error = save(&dir, &dark()).unwrap_err();
        // Windows fails creating the folder ("Could not save"), Unix already reading through the file ("Could not
        // read", not a directory); both name the path.
        assert!(error.contains(&*dir.to_string_lossy()), "{error}");
        assert_eq!(fs::read_to_string(&dir).unwrap(), "not a folder");
    }

    #[test]
    fn kotlin_and_gitnuro_folders_are_left_alone() {
        // Fake profile with the Kotlin GitMiro and Gitnuro folders next to the Rust one.
        let root = TempDir::new("settings-isolation");
        let kotlin = root.0.join("gitmiro");
        let gitnuro = root.0.join("gitnuro");
        for (folder, name) in [
            (&kotlin, "user_prefs.preferences_pb"),
            (&gitnuro, "user_prefs.preferences_pb"),
        ] {
            fs::create_dir(folder).unwrap();
            fs::write(folder.join(name), b"\x0a\x05theme").unwrap();
        }
        let dir = root.0.join("com.isipharm.gitmiro");
        save(&dir, &dark()).unwrap();
        assert_eq!(load(&dir).settings, dark());

        for folder in [&kotlin, &gitnuro] {
            assert_eq!(file_names(folder), ["user_prefs.preferences_pb"]);
            assert_eq!(
                fs::read(folder.join("user_prefs.preferences_pb")).unwrap(),
                b"\x0a\x05theme"
            );
        }
        assert_eq!(file_names(&dir), [FILE_NAME]);
    }

    #[test]
    fn the_page_must_send_a_complete_known_settings_object() {
        assert!(
            serde_json::from_str::<Settings>("{\"theme\":\"light\",\"custom_theme\":null}").is_ok()
        );
        for rejected in [
            "{}",
            "{\"theme\":\"light\"}",
            "{\"theme\":\"solarized\",\"custom_theme\":null}",
            "{\"theme\":\"light\",\"custom_theme\":null,\"proxy_host_password\":\"x\"}",
        ] {
            assert!(
                serde_json::from_str::<Settings>(rejected).is_err(),
                "{rejected}"
            );
        }
    }

    #[test]
    fn a_version_1_file_keeps_its_theme_and_is_migrated_on_the_next_save() {
        for (v1, theme) in [
            ("system", Theme::System),
            ("light", Theme::Light),
            ("dark", Theme::Dark),
        ] {
            let root = TempDir::new("settings-v1");
            let dir = &root.0;
            let content = format!("{{\n  \"theme\": \"{v1}\",\n  \"version\": 1\n}}\n");
            fs::write(dir.join(FILE_NAME), &content).unwrap();

            let expected = Settings {
                theme,
                custom_theme: None,
            };
            for _ in 0..2 {
                let loaded = load(dir);
                assert_eq!(loaded.settings, expected, "{v1}");
                assert!(loaded.notice.is_none(), "{v1}");
            }
            assert_eq!(
                fs::read_to_string(dir.join(FILE_NAME)).unwrap(),
                content,
                "loading must not migrate the file"
            );

            // Saving what was loaded writes version 2, and a second save gives the same bytes (idempotent).
            save(dir, &load(dir).settings).unwrap();
            let migrated = fs::read(dir.join(FILE_NAME)).unwrap();
            let json: Value = serde_json::from_slice(&migrated).unwrap();
            assert_eq!(
                json,
                json!({ "version": 2, "theme": v1, "custom_theme": null })
            );
            save(dir, &load(dir).settings).unwrap();
            assert_eq!(fs::read(dir.join(FILE_NAME)).unwrap(), migrated);
            assert_eq!(load(dir).settings, expected);
            assert_eq!(
                file_names(dir),
                [FILE_NAME],
                "a valid version 1 file is not kept aside as invalid"
            );
        }
    }

    #[test]
    fn a_custom_theme_survives_a_restart_with_the_kotlin_keys() {
        let root = TempDir::new("settings-custom");
        let dir = &root.0;
        save(dir, &custom()).unwrap();
        assert_eq!(load(dir).settings, custom());
        let json: Value = serde_json::from_slice(&fs::read(dir.join(FILE_NAME)).unwrap()).unwrap();
        assert_eq!(json["theme"], "custom");
        // The Kotlin key names are kept, so the saved theme can be pasted back into Kotlin GitMiro.
        assert_eq!(json["custom_theme"]["onBackgroundSecondary"], "FF595858");
        assert_eq!(json["custom_theme"]["isLight"], true);
        assert_eq!(json["custom_theme"]["graphColors"][0], "FF42A5F5");
        assert_eq!(
            json["custom_theme"]["primary"], "FF456B00",
            "uppercase, as Kotlin writes"
        );

        // Choosing another theme keeps the custom one for later.
        let dark_blue = Settings {
            theme: Theme::DarkBlue,
            ..custom()
        };
        save(dir, &dark_blue).unwrap();
        assert_eq!(load(dir).settings, dark_blue);
    }

    #[test]
    fn a_custom_theme_without_its_colors_is_never_saved() {
        let root = TempDir::new("settings-custom-missing");
        let dir = &root.0;
        save(dir, &custom()).unwrap();
        let before = fs::read(dir.join(FILE_NAME)).unwrap();
        let error = save(
            dir,
            &Settings {
                theme: Theme::Custom,
                custom_theme: None,
            },
        )
        .unwrap_err();
        assert!(error.contains("not saved"), "{error}");
        assert_eq!(fs::read(dir.join(FILE_NAME)).unwrap(), before);
    }

    #[test]
    fn a_custom_theme_must_match_the_kotlin_format_exactly() {
        assert!(serde_json::from_value::<CustomTheme>(kotlin_readme_theme()).is_ok());
        let mut no_graph = kotlin_readme_theme();
        no_graph.as_object_mut().unwrap().remove("graphColors");
        assert!(serde_json::from_value::<CustomTheme>(no_graph).is_ok());
        assert!(
            serde_json::from_value::<CustomTheme>(theme_with("graphColors", json!([]))).is_ok()
        );
        let mut missing = kotlin_readme_theme();
        missing.as_object_mut().unwrap().remove("diffComment");

        for rejected in [
            missing,
            theme_with("onPrimary", json!("FFFFFFFFF")), // the v1.0.8 README typo: 9 digits
            theme_with("primary", json!("456b00")), // no alpha: Kotlin would make it transparent
            theme_with("primary", json!("#FF456b00")),
            theme_with("primary", json!("FF45 6b0")),
            theme_with("primary", json!("FF456b0g")),
            theme_with("primary", json!(4278217472_u64)),
            theme_with("primary", json!("url(x);}")),
            theme_with("isLight", json!("true")),
            theme_with("graphColors", json!(["FF42A5F5", "red"])),
            theme_with("graphColors", json!("FF42A5F5")),
            theme_with("graphColors", json!(vec!["FF42A5F5"; 33])),
            theme_with("background-image", json!("url(https://example.com/x)")),
            theme_with("--ink", json!("FF000000")),
        ] {
            assert!(
                serde_json::from_value::<CustomTheme>(rejected.clone()).is_err(),
                "{rejected}"
            );
        }
        assert!(
            serde_json::from_value::<CustomTheme>(theme_with(
                "graphColors",
                json!(vec!["FF42A5F5"; 32])
            ))
            .is_ok()
        );
    }
}
