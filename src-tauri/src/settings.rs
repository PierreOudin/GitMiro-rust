//! GitMiro settings (GM-77): one versioned JSON file, `settings.json`, in the Tauri app config directory
//! (`%APPDATA%\com.isipharm.gitmiro` on Windows). It is separate from the WebView data (`%LOCALAPPDATA%\...`, where
//! the recent repositories live) and from the Kotlin GitMiro (`gitmiro`) and Gitnuro folders, which are never read
//! or written. See `docs/gm77-settings-storage.md`.
//!
//! Rules: loading never writes; a missing file means defaults; a file that cannot be read or that a newer GitMiro
//! wrote is never replaced; an invalid file is kept under another name before the first save replaces it; a save
//! writes a temporary file and renames it over the old one, so an interrupted save leaves the old file intact.
//! Any change to `Settings` (a field, or a value of a field) must bump `CURRENT_VERSION` and migrate older files.

use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

const CURRENT_VERSION: u64 = 1;
const FILE_NAME: &str = "settings.json";

/// One temporary file per process, so a second GitMiro process cannot truncate it while this one renames it.
// ponytail: a crash leaves `settings.json.<pid>.tmp` behind (ignored by load); a sweep of stale ones if they pile up.
fn temp_file_name() -> String {
    format!("{FILE_NAME}.{}.tmp", std::process::id())
}

/// Serializes saves within this process (they share the temporary file).
// ponytail: no lock across processes; two GitMiro windows saving at the same instant can lose one save, never
// corrupt the file.
static SAVE_LOCK: Mutex<()> = Mutex::new(());

/// Color theme. `System` follows the OS, which is what the UI does today; GM-79 wires the choice.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// Every field is required: the file and the page must send the whole set (no partial update).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settings {
    pub(crate) theme: Theme,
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
    /// Unparseable, truncated, or an older/unknown layout. Safe to keep aside and replace.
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
    match version {
        Some(CURRENT_VERSION) => match serde_json::from_value(value) {
            Ok(settings) => Stored::Valid(settings),
            Err(error) => invalid(error),
        },
        Some(version) if version > CURRENT_VERSION => Stored::Locked(format!(
            "{} was written by a newer GitMiro (settings version {version})",
            path.display()
        )),
        _ => Stored::Invalid(format!(
            "{} has no supported settings version",
            path.display()
        )),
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
    use super::{FILE_NAME, Settings, Theme, load, save, temp_file_name};
    use crate::test_dirs::TempDir;
    use std::fs;

    fn dark() -> Settings {
        Settings { theme: Theme::Dark }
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
        assert_eq!(json, serde_json::json!({ "version": 1, "theme": "dark" }));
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
        let newer = "{\"version\":2,\"theme\":\"dark_blue\",\"font\":\"mono\"}";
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
        assert!(serde_json::from_str::<Settings>("{\"theme\":\"light\"}").is_ok());
        for rejected in [
            "{}",
            "{\"theme\":\"dark_blue\"}",
            "{\"theme\":\"light\",\"proxy_host_password\":\"x\"}",
        ] {
            assert!(
                serde_json::from_str::<Settings>(rejected).is_err(),
                "{rejected}"
            );
        }
    }
}
