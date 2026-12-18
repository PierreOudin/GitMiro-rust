//! GM-78: show a path of the open repository in the system file manager ("Show in file explorer"). See
//! `docs/gm78-reveal-in-file-explorer.md`.
//!
//! The page only sends Git path bytes. They are resolved inside the repository root without following any link:
//! every component must be a plain name, and every existing parent must be a real directory (a symbolic link or a
//! junction ends the walk). The item itself may be a link: it is selected in its parent, never entered. A missing
//! item opens its closest existing folder inside the repository; any other disk error (access denied) is reported and
//! starts nothing. Nothing here runs Git or writes anything.

use serde::Serialize;
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// What the file manager was asked to do.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Revealed {
    /// Select the item in its folder.
    Selected,
    /// The item is not on disk: its closest existing folder in the repository was opened.
    Missing,
    /// The item could not be selected (the file manager failed, or a link, junction or file is on the way): its
    /// closest folder was opened.
    FolderOnly,
}

/// Shows `path_bytes` (relative to `root`) with `launch`, which starts a command and tells whether it worked.
pub(crate) fn reveal(
    root: &Path,
    path_bytes: &[u8],
    launch: impl Fn(&mut Command) -> io::Result<bool>,
) -> Result<Revealed, String> {
    show(root, path_bytes, |path| fs::symlink_metadata(path), launch)
}

/// `reveal` with the link metadata lookup injected, so tests can make it fail like the OS does.
fn show(
    root: &Path,
    path_bytes: &[u8],
    lookup: impl Fn(&Path) -> io::Result<fs::Metadata>,
    launch: impl Fn(&mut Command) -> io::Result<bool>,
) -> Result<Revealed, String> {
    let (folder, item) = resolve(root, path_bytes, lookup)?;
    let outcome = match item {
        Ok(item) if launch(&mut select_command(&item)).unwrap_or(false) => {
            return Ok(Revealed::Selected);
        }
        Ok(_) => Revealed::FolderOnly,
        Err(outcome) => outcome,
    };
    let mut command = open_command(&folder);
    match launch(&mut command) {
        Ok(true) => Ok(outcome),
        Ok(false) => Err("The file manager could not open the folder".to_owned()),
        Err(error) => Err(format!(
            "Could not start the file manager ({}): {error}",
            command.get_program().to_string_lossy()
        )),
    }
}

/// The closest existing real directory on the way to `path_bytes`, and the item itself when the walk reaches it, else
/// why it stopped: `Missing` (nothing there) or `FolderOnly` (a link, junction or file, never entered). Any other
/// lookup error (access denied, I/O) is an error: reporting the item as deleted would be wrong.
pub(crate) fn resolve(
    root: &Path,
    path_bytes: &[u8],
    lookup: impl Fn(&Path) -> io::Result<fs::Metadata>,
) -> Result<(PathBuf, Result<PathBuf, Revealed>), String> {
    crate::check_git_path(path_bytes)?;
    // An untracked nested repository is listed as `nested/`.
    let path_bytes = path_bytes.strip_suffix(b"/").unwrap_or(path_bytes);
    let names = path_bytes
        .split(|byte| *byte == b'/')
        .map(component)
        .collect::<Result<Vec<_>, _>>()?;
    let mut folder = root.to_path_buf();
    for (index, name) in names.iter().enumerate() {
        let candidate = folder.join(name);
        let metadata = match lookup(&candidate) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok((folder, Err(Revealed::Missing)));
            }
            // The kind only ("permission denied"): no path or OS message reaches the page.
            Err(error) => return Err(format!("Could not read the path on disk: {}", error.kind())),
        };
        if index + 1 == names.len() {
            return Ok((folder, Ok(candidate)));
        }
        // `is_dir` of link metadata is false for symbolic links and junctions: they are never entered.
        if !metadata.is_dir() {
            return Ok((folder, Err(Revealed::FolderOnly)));
        }
        folder = candidate;
    }
    unreachable!("a split yields at least one name")
}

/// One path component, refused when it could name anything but an entry of its parent folder.
fn component(name: &[u8]) -> Result<OsString, String> {
    if name.is_empty() || name == b"." || name == b".." {
        return Err("Path is outside the repository".to_owned());
    }
    #[cfg(windows)]
    if windows_unsafe(name) {
        return Err("Git path cannot be represented on Windows".to_owned());
    }
    crate::git_path_os_string(name)
}

/// Names Windows would read as something else: a drive or stream (`:`), a device (`NUL`, `CONIN$`, `COM1.txt`,
/// `LPT³`), or another name (trailing dots and spaces are dropped). Git refuses them too (`core.protectNTFS`).
#[cfg(windows)]
fn windows_unsafe(name: &[u8]) -> bool {
    let stem = name.split(|byte| *byte == b'.').next().unwrap_or_default();
    let stem = stem.trim_ascii_end().to_ascii_uppercase();
    let device = matches!(
        stem.as_slice(),
        b"CON" | b"PRN" | b"AUX" | b"NUL" | b"CONIN$" | b"CONOUT$"
    ) || ((stem.starts_with(b"COM") || stem.starts_with(b"LPT"))
        // 1 to 9, or superscript 1, 2, 3 (U+00B9, U+00B2, U+00B3 in UTF-8)
        && matches!(&stem[3..], [b'1'..=b'9'] | [0xC2, 0xB9 | 0xB2 | 0xB3]));
    device
        || name.ends_with(b".")
        || name.ends_with(b" ")
        || name
            .iter()
            .any(|byte| *byte < 0x20 || b"<>:\"\\|?*".contains(byte))
}

/// Starts a file manager command without a shell. Explorer's exit code means nothing (it is non-zero on success), so
/// on Windows a started process counts as success; elsewhere its status is awaited a few seconds.
pub(crate) fn launch(command: &mut Command) -> io::Result<bool> {
    use std::time::{Duration, Instant};

    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if cfg!(windows) {
        return Ok(true);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return Ok(status.success());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // ponytail: an opener still running after 5 s counts as started; it is reaped in the background.
    std::thread::spawn(move || child.wait());
    Ok(true)
}

#[cfg(windows)]
fn select_command(item: &Path) -> Command {
    explorer("/select,", item)
}

#[cfg(windows)]
fn open_command(folder: &Path) -> Command {
    explorer("", folder)
}

/// Explorer parses its own command line and splits an unquoted path at commas, so the path is always quoted (Windows
/// paths cannot contain `"`). Git reports the root with `/` separators, which Explorer does not accept. Explorer is a
/// GUI program: no console window opens.
#[cfg(windows)]
fn explorer(prefix: &str, path: &Path) -> Command {
    use std::os::windows::process::CommandExt;

    let mut text = path.to_string_lossy().replace('/', "\\");
    if text.ends_with('\\') {
        text.push('.'); // a drive root: `"C:\"` would end with an escaped quote
    }
    let mut command = Command::new("explorer.exe");
    command.raw_arg(format!("{prefix}\"{text}\""));
    command
}

#[cfg(target_os = "macos")]
fn select_command(item: &Path) -> Command {
    let mut command = Command::new("/usr/bin/open");
    command.arg("-R").arg(item);
    command
}

/// Also `-R`: `open <folder>` would launch a package folder (`.app`, `.xcodeproj`) instead of showing it.
#[cfg(target_os = "macos")]
fn open_command(folder: &Path) -> Command {
    select_command(folder)
}

/// `org.freedesktop.FileManager1.ShowItems`, implemented by Nautilus, Dolphin, Nemo, Caja, Thunar and others.
#[cfg(all(unix, not(target_os = "macos")))]
fn select_command(item: &Path) -> Command {
    let mut command = Command::new("dbus-send");
    command
        .args([
            "--session",
            "--print-reply",
            "--reply-timeout=4000",
            "--dest=org.freedesktop.FileManager1",
            "--type=method_call",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
        ])
        .arg(format!("array:string:{}", file_uri(item)))
        .arg("string:");
    command
}

#[cfg(all(unix, not(target_os = "macos")))]
fn open_command(folder: &Path) -> Command {
    let mut command = Command::new("xdg-open");
    command.arg(folder);
    command
}

/// A `file://` URI with every byte but unreserved ones and `/` percent-encoded: `dbus-send` splits array items at
/// commas (the Kotlin defect), and non-UTF-8 names survive.
#[cfg(all(unix, not(target_os = "macos")))]
fn file_uri(path: &Path) -> String {
    use std::{fmt::Write as _, os::unix::ffi::OsStrExt};

    let mut uri = "file://".to_owned();
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(byte as char);
        } else {
            write!(uri, "%{byte:02X}").unwrap();
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::{Revealed, launch, open_command, select_command, show};
    use crate::regression_tests::TempRepo;
    use crate::test_dirs::TempDir;
    use std::{
        cell::RefCell,
        ffi::OsString,
        fs, io,
        path::{Path, PathBuf},
        process::Command,
    };

    /// `symlink_metadata`, except that an item named `denied` or `unreadable` fails like the OS would.
    fn lookup(path: &Path) -> io::Result<fs::Metadata> {
        match path.file_name().and_then(|name| name.to_str()) {
            Some("denied") => Err(io::ErrorKind::PermissionDenied.into()),
            Some("unreadable") => Err(io::Error::other(r"I/O error reading C:\secret\unreadable")),
            _ => fs::symlink_metadata(path),
        }
    }

    /// The argument lists of the commands `reveal` started (through `lookup`), each launch answering `answer`.
    fn run(
        root: &Path,
        path: &[u8],
        answer: impl Fn(usize) -> io::Result<bool>,
    ) -> (Result<Revealed, String>, Vec<Vec<OsString>>) {
        let started = RefCell::new(Vec::new());
        let result = show(root, path, lookup, |command: &mut Command| {
            let mut started = started.borrow_mut();
            started.push(args(command));
            answer(started.len() - 1)
        });
        (result, started.into_inner())
    }

    fn args(command: &Command) -> Vec<OsString> {
        std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(ToOwned::to_owned)
            .collect()
    }

    fn selects(path: &Path) -> Vec<OsString> {
        args(&select_command(path))
    }

    fn opens(path: &Path) -> Vec<OsString> {
        args(&open_command(path))
    }

    /// Reveals `path` with a file manager that works and returns what it was asked to show.
    fn shown(repo: &TempRepo, path: &[u8]) -> (Revealed, Vec<OsString>) {
        let (result, mut started) = run(&repo.path, path, |_| Ok(true));
        assert_eq!(started.len(), 1, "one command per reveal");
        (result.unwrap(), started.remove(0))
    }

    fn repo_with(files: &[&str]) -> TempRepo {
        let repo = TempRepo::new();
        for file in files {
            let path = repo.path.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "content\n").unwrap();
        }
        repo
    }

    #[test]
    fn selects_files_and_directories_in_their_folder() {
        let repo = repo_with(&["src/main.rs"]);
        assert_eq!(
            shown(&repo, b"src/main.rs"),
            (
                Revealed::Selected,
                selects(&repo.path.join("src").join("main.rs"))
            )
        );
        assert_eq!(
            shown(&repo, b"src"),
            (Revealed::Selected, selects(&repo.path.join("src")))
        );
    }

    #[test]
    fn keeps_spaces_accents_unicode_and_commas_in_one_argument() {
        let name = "dossier à espaces/fi,chier é 文件 ✓.txt";
        let repo = repo_with(&[name]);
        let item = repo
            .path
            .join("dossier à espaces")
            .join("fi,chier é 文件 ✓.txt");
        let (revealed, started) = shown(&repo, name.as_bytes());
        assert_eq!((revealed, &started), (Revealed::Selected, &selects(&item)));
        let last = started.last().unwrap().to_str().unwrap();
        #[cfg(windows)]
        assert_eq!(
            last,
            format!("/select,\"{}\"", item.to_str().unwrap().replace('/', "\\"))
        );
        #[cfg(target_os = "macos")]
        assert_eq!(last, item.to_str().unwrap());
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let uri = started[started.len() - 2].to_str().unwrap();
            assert!(uri.starts_with("array:string:file:///"), "{uri}");
            assert!(!uri.contains(',') && !uri.contains(' '), "{uri}");
            assert!(uri.ends_with("/fi%2Cchier%20%C3%A9%20%E6%96%87%E4%BB%B6%20%E2%9C%93.txt"));
            assert_eq!(last, "string:");
        }
    }

    #[test]
    fn a_deleted_or_renamed_away_file_opens_its_closest_existing_folder() {
        let repo = repo_with(&[]);
        repo.commit_file("old.txt", "a\n", "add old");
        fs::create_dir(repo.path.join("dir")).unwrap();
        repo.commit_file("dir/gone.txt", "b\n", "add gone");
        repo.git(&["mv", "old.txt", "new.txt"]);
        fs::remove_file(repo.path.join("dir/gone.txt")).unwrap();
        fs::create_dir(repo.path.join("dir/keep")).unwrap(); // keeps `dir` on disk

        let status = crate::repository_status(&repo.path).unwrap();
        let paths: Vec<_> = status
            .staged
            .iter()
            .chain(&status.unstaged)
            .map(|entry| (entry.path.as_str(), entry.path_bytes.clone()))
            .collect();
        for (path, expected) in [
            (
                "new.txt",
                (Revealed::Selected, selects(&repo.path.join("new.txt"))),
            ),
            ("old.txt", (Revealed::Missing, opens(&repo.path))),
            (
                "dir/gone.txt",
                (Revealed::Missing, opens(&repo.path.join("dir"))),
            ),
        ] {
            let bytes = &paths.iter().find(|(name, _)| *name == path).unwrap().1;
            assert_eq!(shown(&repo, bytes), expected, "{path}");
        }
    }

    #[test]
    fn a_package_folder_is_shown_not_launched() {
        let repo = repo_with(&["MyApp.xcodeproj/keep"]);
        let package = repo.path.join("MyApp.xcodeproj");
        let (revealed, started) = shown(&repo, b"MyApp.xcodeproj/project.pbxproj");
        assert_eq!((revealed, &started), (Revealed::Missing, &opens(&package)));
        // macOS `open <folder>` would launch Xcode or an `.app`; `-R` only shows it in Finder.
        #[cfg(target_os = "macos")]
        assert_eq!(started[1].to_str(), Some("-R"));
    }

    #[test]
    fn a_missing_parent_folder_opens_the_repository_root() {
        let repo = repo_with(&[]);
        assert_eq!(
            shown(&repo, b"gone/deeper/file.txt"),
            (Revealed::Missing, opens(&repo.path))
        );
    }

    #[test]
    fn a_nested_repository_listed_with_a_slash_is_selected_itself() {
        let repo = repo_with(&["nested/inside.txt"]);
        crate::regression_tests::git_in(&repo.path.join("nested"), &["init", "--quiet"]);
        let status = crate::repository_status(&repo.path).unwrap();
        let entry = status
            .unstaged
            .iter()
            .find(|entry| entry.path.starts_with("nested"))
            .unwrap();
        assert_eq!(entry.path_bytes, b"nested/");
        assert_eq!(
            shown(&repo, &entry.path_bytes),
            (Revealed::Selected, selects(&repo.path.join("nested")))
        );
    }

    #[test]
    fn refuses_paths_that_leave_the_repository_before_starting_anything() {
        let repo = repo_with(&["a/b.txt"]);
        let mut refused: Vec<&[u8]> = vec![
            b"",
            b"/etc/passwd",
            b"../outside.txt",
            b"a/../../outside.txt",
            b"a/./b.txt",
            b"a//b.txt",
            b"..",
            b"a\0b",
        ];
        if cfg!(windows) {
            refused.extend([
                &b"C:/Windows/win.ini"[..],
                b"C:",
                b"a\\..\\..\\x",
                b"\\\\server\\share",
                b"a/b.txt:stream",
                b"NUL",
                b"a/com1.txt",
                b"CONIN$",
                b"a/conout$.txt",
                "COM\u{b9}".as_bytes(),
                "a/lpt\u{b3}.log".as_bytes(),
                b"a/b.txt.",
                b"a/b.txt ",
                b"a/b?.txt",
            ]);
        }
        for path in refused {
            let (result, started) = run(&repo.path, path, |_| Ok(true));
            assert!(result.is_err(), "{:?}", String::from_utf8_lossy(path));
            assert!(started.is_empty(), "{:?}", String::from_utf8_lossy(path));
        }
    }

    /// A directory link (symbolic link, or junction on Windows, which needs no privilege) to a folder outside.
    fn link_outside(repo: &TempRepo, outside: &Path) -> PathBuf {
        let link = repo.path.join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside, &link).unwrap();
        #[cfg(windows)]
        {
            let status = Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(outside)
                .output()
                .unwrap();
            assert!(status.status.success(), "{status:?}");
        }
        link
    }

    #[test]
    fn never_follows_a_link_out_of_the_repository() {
        let outside = TempDir::new("gm78-outside");
        fs::write(outside.0.join("secret.txt"), "secret").unwrap();
        let repo = repo_with(&[]);
        let link = link_outside(&repo, &outside.0);
        // The link itself is selected in the repository, not entered.
        assert_eq!(shown(&repo, b"link"), (Revealed::Selected, selects(&link)));
        // A path through it stops at the last real folder, the root, and is not reported as missing.
        for path in [&b"link/secret.txt"[..], b"link/missing/x.txt"] {
            assert_eq!(
                shown(&repo, path),
                (Revealed::FolderOnly, opens(&repo.path))
            );
        }
        assert!(outside.0.join("secret.txt").exists());
    }

    #[test]
    fn reports_names_the_os_cannot_represent() {
        let repo = repo_with(&[]);
        let non_utf8 = b"caf\xe9.txt";
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let item = repo.path.join(std::ffi::OsStr::from_bytes(non_utf8));
            if !crate::test_dirs::write_non_utf8(&item, "x") {
                return;
            }
            assert_eq!(shown(&repo, non_utf8), (Revealed::Selected, selects(&item)));
        }
        #[cfg(windows)]
        {
            let (result, started) = run(&repo.path, non_utf8, |_| Ok(true));
            assert_eq!(
                result,
                Err("Git path cannot be represented on Windows".to_owned())
            );
            assert!(started.is_empty());
        }
    }

    #[test]
    fn an_unreadable_item_is_an_error_not_a_deleted_file() {
        let repo = repo_with(&["denied/file.txt", "a/b.txt"]);
        for (path, kind) in [
            (&b"denied"[..], "permission denied"),
            (b"denied/file.txt", "permission denied"),
            (b"a/denied", "permission denied"),
            (b"unreadable", "other error"),
            (b"a/unreadable/gone.txt", "other error"),
        ] {
            let (result, started) = run(&repo.path, path, |_| Ok(true));
            assert_eq!(
                result,
                Err(format!("Could not read the path on disk: {kind}")),
                "{:?}",
                String::from_utf8_lossy(path)
            );
            assert!(started.is_empty(), "{:?}", String::from_utf8_lossy(path));
        }
        // Only a path that is really not there is `Missing`, and its folder still opens.
        assert_eq!(
            shown(&repo, b"a/gone.txt"),
            (Revealed::Missing, opens(&repo.path.join("a")))
        );
    }

    #[test]
    fn falls_back_to_the_folder_then_reports_a_missing_file_manager() {
        let repo = repo_with(&["a/b.txt"]);
        let item = repo.path.join("a").join("b.txt");
        let folder = repo.path.join("a");
        let not_found = || Err(io::Error::from(io::ErrorKind::NotFound));

        // Selection fails or cannot start: the folder opens instead.
        for select in [Ok(false), not_found()] {
            let select = RefCell::new(Some(select));
            let (result, started) = run(&repo.path, b"a/b.txt", |index| {
                if index == 0 {
                    select.borrow_mut().take().unwrap()
                } else {
                    Ok(true)
                }
            });
            assert_eq!(result, Ok(Revealed::FolderOnly));
            assert_eq!(started, [selects(&item), opens(&folder)]);
        }
        // Nothing can start: a visible error naming the program.
        let (result, _) = run(&repo.path, b"a/b.txt", |_| not_found());
        let error = result.unwrap_err();
        assert!(
            error.starts_with("Could not start the file manager ("),
            "{error}"
        );
        let (result, _) = run(&repo.path, b"gone.txt", |_| Ok(false));
        assert_eq!(
            result,
            Err("The file manager could not open the folder".to_owned())
        );

        // The real launcher reports a program that does not exist.
        assert_eq!(
            launch(&mut Command::new("gitmiro-no-such-file-manager"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn never_changes_the_index_the_worktree_or_git_files() {
        let repo = repo_with(&[]);
        repo.commit_file("tracked.txt", "one\n", "init");
        repo.write("tracked.txt", "two\n");
        repo.write("new.txt", "new\n");
        repo.git(&["add", "new.txt"]);
        let snapshot = || {
            (
                fs::read(repo.path.join(".git/index")).unwrap(),
                fs::read(repo.path.join("tracked.txt")).unwrap(),
                // No index refresh: the snapshot itself must not write.
                repo.git(&["--no-optional-locks", "status", "--porcelain=v2", "-z"])
                    .stdout,
                fs::read_dir(repo.path.join(".git")).unwrap().count(),
            )
        };
        let before = snapshot();
        for path in [
            &b"tracked.txt"[..],
            b"new.txt",
            b"gone.txt",
            b"../x",
            b"denied",
        ] {
            let _ = run(&repo.path, path, |_| Ok(true));
        }
        assert_eq!(snapshot(), before);
    }
}
