//! Replays a single Git configuration read to resolve the push URL, then gives
//! both transport commands one literal URL and no URL rewrite rules.
use crate::{CLONE_PROTOCOLS, Collect, fetch, git_in};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

type Setting = (String, Option<String>);

pub(crate) struct Config(Vec<Setting>);

impl Config {
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.0
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_deref()))
    }

    pub(crate) fn read(root: &Path) -> Result<Self, String> {
        let mut command = git_in(root, &["config", "--null", "--includes", "--list"]);
        // GIT_CONFIG affects `git config` only. Read what transport commands would see.
        command
            .env_remove("GIT_CONFIG")
            .env("GIT_TRACE2", "0")
            .env("GIT_TRACE2_EVENT", "0")
            .env("GIT_TRACE2_PERF", "0");
        let error = "Could not capture the effective Git configuration";
        let output = crate::execute_ok(command, Collect::default()).map_err(|_| error)?;
        let text = std::str::from_utf8(&output.stdout).map_err(|_| error)?;
        Ok(Self(
            text.split_terminator('\0')
                .map(|record| match record.split_once('\n') {
                    Some((key, value)) => (key.to_owned(), Some(value.to_owned())),
                    None => (record.to_owned(), None),
                })
                .collect(),
        ))
    }

    pub(crate) fn values<'a>(&'a self, key: &'a str) -> impl Iterator<Item = Option<&'a str>> {
        self.0
            .iter()
            .filter(move |(name, _)| name == key)
            .map(|(_, value)| value.as_deref())
    }
}

/// A Git directory without live repository config, includes, templates, refs,
/// shallow boundaries or grafts. No user config or secrets are written here.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(object_format: &str) -> Result<Self, String> {
        let id = uuid::Uuid::new_v4();
        let error = "Could not create an isolated Git context";
        let path = std::path::absolute(std::env::temp_dir())
            .map_err(|_| error)?
            .join(format!("gitmiro-gm98-{id}"));
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        builder.create(&path).map_err(|_| error)?;
        let scratch = Self(path);
        let mut init = scratch.command(&scratch.0, crate::git_command());
        init.args([
            "init",
            "--bare",
            "--quiet",
            "--template=",
            "--object-format",
        ])
        .arg(object_format);
        crate::execute_ok(init, Collect::default()).map_err(|_| error)?;
        Ok(scratch)
    }

    pub(crate) fn command(&self, root: &Path, mut command: Command) -> Command {
        // Clear inherited repo, rewrite, trace and config overrides. Preserve
        // the process's SSH and authentication environment across both calls.
        for (key, _) in std::env::vars_os() {
            let upper = key.to_string_lossy().to_ascii_uppercase();
            if upper.starts_with("GIT_")
                && !matches!(
                    upper.as_str(),
                    "GIT_SSH"
                        | "GIT_SSH_COMMAND"
                        | "GIT_SSH_VARIANT"
                        | "GIT_ASKPASS"
                        | "GIT_SSL_CAINFO"
                        | "GIT_SSL_CAPATH"
                        | "GIT_SSL_CERT"
                        | "GIT_SSL_KEY"
                        | "GIT_SSL_VERSION"
                        | "GIT_SSL_CIPHER_LIST"
                        | "GIT_SSL_NO_VERIFY"
                )
            {
                command.env_remove(key);
            }
        }
        command
            .arg("-C")
            .arg(root)
            .env("GIT_DIR", &self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.0.join("no-global-config"))
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("LC_ALL", "C")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn register_remote(&self, name: &str) -> Result<(), String> {
        let mut command = self.command(&self.0, crate::git_command());
        // `remote get-url` requires a local config entry for the remote on
        // Git 2.43/2.51, even if the remaining entries are runtime config.
        command.args([
            "config",
            "--local",
            &format!("remote.{name}.skipDefaultUpdate"),
            "true",
        ]);
        crate::execute_ok(command, Collect::default())
            .map(|_| ())
            .map_err(|_| "Could not register the isolated push remote".to_owned())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn apply(command: &mut Command, settings: &[Setting]) -> Result<(), String> {
    command.env("GIT_CONFIG_COUNT", settings.len().to_string());
    for (index, (key, value)) in settings.iter().enumerate() {
        let value = value
            .as_ref()
            .ok_or("An implicit Git configuration value cannot be replayed safely")?;
        command
            .env(format!("GIT_CONFIG_KEY_{index}"), key)
            .env(format!("GIT_CONFIG_VALUE_{index}"), value);
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
pub(crate) struct Transport {
    remote: String,
    url: String,
    routing: Vec<Setting>,
    settings: Vec<Setting>,
    protocols: String,
    hooks_path: String,
    same_fetch_destination: bool,
}

impl Transport {
    pub(crate) fn capture(
        root: &Path,
        common_dir: &Path,
        remote: &str,
        config: &Config,
    ) -> Result<Self, String> {
        let prefix = format!("remote.{remote}.");
        if remote.starts_with('-') || remote.is_empty() || remote.chars().any(char::is_control) {
            return Err("Invalid push remote name".to_owned());
        }
        let remote_key = |key| format!("{prefix}{key}");
        if config
            .values(&remote_key("mirror"))
            .last()
            .is_some_and(|value| !is_false(value))
        {
            return Err(
                "The remote is configured for mirroring or has an invalid mirror setting"
                    .to_owned(),
            );
        }
        if config.values(&remote_key("vcs")).next().is_some() {
            return Err("The remote selects a custom VCS helper".to_owned());
        }
        if config
            .values("push.gpgsign")
            .last()
            .is_some_and(|value| !is_false(value))
        {
            return Err(
                "Signed push policy requires support before this push can be prepared".to_owned(),
            );
        }
        if config.values(&remote_key("url")).next().is_none() {
            return Err("The push remote has no configured URL".to_owned());
        }
        let routing: Vec<_> = config
            .0
            .iter()
            .filter(|(key, _)| {
                matches!(key.strip_prefix(&prefix), Some("url" | "pushurl"))
                    || (key.starts_with("url.")
                        && (key.ends_with(".insteadof") || key.ends_with(".pushinsteadof")))
                    || key == "transfer.credentialsinurl"
            })
            .cloned()
            .collect();
        if routing.iter().any(|(key, value)| {
            key.chars().any(char::is_control)
                || value
                    .as_ref()
                    .is_some_and(|value| value.chars().any(char::is_control))
        }) {
            return Err("The push routing configuration contains control characters".to_owned());
        }

        let scratch = Scratch::new("sha1")?;
        scratch.register_remote(remote)?;
        let mut resolve = scratch.command(root, crate::git_command());
        apply(&mut resolve, &routing)?;
        resolve.args(["remote", "get-url", "--push", "--all", "--", remote]);
        let output = crate::execute_ok(resolve, Collect::default())
            .map_err(|_| "Could not resolve the isolated push destination".to_owned())?;
        let text =
            std::str::from_utf8(&output.stdout).map_err(|_| "The push destination is not UTF-8")?;
        let urls: Vec<_> = text.lines().collect();
        let [url] = urls.as_slice() else {
            return Err(format!(
                "The remote must have exactly one push destination. Configured destinations: {}",
                urls.iter()
                    .map(|url| {
                        if fetch::check_fetch_url(url).is_ok() {
                            display_url(url)
                        } else {
                            "[unsupported URL]".to_owned()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        };
        fetch::check_fetch_url(url)
            .map_err(|_| "The push destination uses an unsafe URL or transport")?;

        let mut fetch_url = scratch.command(root, crate::git_command());
        apply(&mut fetch_url, &routing)?;
        fetch_url.args(["remote", "get-url", "--all", "--", remote]);
        let same_fetch_destination = crate::execute_ok(fetch_url, Collect::default())
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .is_some_and(|text| text.lines().eq([*url]));

        let mut settings: Vec<_> = config
            .0
            .iter()
            .filter(|(key, _)| {
                key.starts_with("credential.")
                    || (key.starts_with("http.") && !key.ends_with(".followredirects"))
                    || matches!(
                        key.as_str(),
                        "core.sshcommand"
                            | "core.askpass"
                            | "ssh.variant"
                            | "protocol.version"
                            | "transfer.credentialsinurl"
                    )
                    || matches!(key.strip_prefix(&prefix), Some("proxy" | "proxyauthmethod"))
            })
            .cloned()
            .collect();
        let hooks_path = match config.values("core.hookspath").last() {
            Some(Some(path)) => Some(path.to_owned()),
            Some(None) => return Err("The hooks path cannot be replayed safely".to_owned()),
            None => common_dir.join("hooks").to_str().map(str::to_owned),
        }
        .ok_or("The hooks path is not UTF-8")?;
        settings.extend([
            (remote_key("url"), Some((*url).to_owned())),
            ("http.followredirects".to_owned(), Some("false".to_owned())),
            ("core.hookspath".to_owned(), Some(hooks_path.clone())),
        ]);
        // Check before handing out a preview token. Do not silently coerce a
        // valueless config key to an empty string (the semantics differ).
        if settings.iter().any(|(_, value)| value.is_none()) {
            return Err(
                "An implicit transport configuration value cannot be replayed safely".to_owned(),
            );
        }
        Ok(Self {
            remote: remote.to_owned(),
            url: (*url).to_owned(),
            routing,
            settings,
            protocols: protocols(config)?,
            hooks_path,
            same_fetch_destination,
        })
    }

    pub(crate) fn command(
        &self,
        scratch: &Scratch,
        root: &Path,
        git: Command,
    ) -> Result<Command, String> {
        scratch.register_remote(&self.remote)?;
        let mut command = scratch.command(root, git);
        apply(&mut command, &self.settings)?;
        command.env("GIT_ALLOW_PROTOCOL", &self.protocols);
        Ok(command)
    }

    pub(crate) fn display_url(&self) -> String {
        display_url(&self.url)
    }

    pub(crate) fn shares_fetch_destination(&self) -> bool {
        self.same_fetch_destination
    }

    /// Keep Git's pre-push timing and stdin, but run the actual hook against
    /// the worktree and config it normally sees. The child cannot change the
    /// config of the parent Git that will send the update.
    pub(crate) fn install_push_hook(
        &self,
        scratch: &Scratch,
        root: &Path,
        command: &mut Command,
    ) -> Result<PathBuf, String> {
        let error = "Could not prepare the pre-push hook context";
        let mut lookup = git_in(
            root,
            &[
                "--config-env=core.hooksPath=GITMIRO_ORIGINAL_HOOKS",
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "hooks/pre-push",
            ],
        );
        lookup.env("GITMIRO_ORIGINAL_HOOKS", &self.hooks_path);
        let output = crate::execute_ok(lookup, Collect::default()).map_err(|_| error)?;
        let path = std::str::from_utf8(&output.stdout).map_err(|_| error)?;
        let mut lines = path.lines();
        let hook = lines
            .next()
            .filter(|path| Path::new(path).is_absolute())
            .ok_or(error)?;
        if lines.next().is_some() {
            return Err(error.to_owned());
        }

        let hooks = scratch.0.join("hooks");
        fs::create_dir_all(&hooks).map_err(|_| error)?;
        let rejected = scratch.0.join("pre-push-rejected");
        let launcher = hooks.join("pre-push");
        let mut script = String::from("#!/bin/sh\nset -eu\n");
        let mut reset: Vec<String> = [
            "GIT_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_SYSTEM",
            "GIT_CONFIG_NOSYSTEM",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG",
            "GIT_NO_REPLACE_OBJECTS",
            "GIT_NO_LAZY_FETCH",
            "GIT_HTTP_LOW_SPEED_LIMIT",
            "GIT_HTTP_LOW_SPEED_TIME",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        for index in 0..self.settings.len() {
            reset.extend([
                format!("GIT_CONFIG_KEY_{index}"),
                format!("GIT_CONFIG_VALUE_{index}"),
            ]);
        }
        for (key, _) in std::env::vars_os() {
            if let Some(key) = key.to_str()
                && let Some(index) = key
                    .strip_prefix("GIT_CONFIG_KEY_")
                    .or_else(|| key.strip_prefix("GIT_CONFIG_VALUE_"))
                && !index.is_empty()
                && index.bytes().all(|byte| byte.is_ascii_digit())
            {
                reset.push(key.to_owned());
            }
        }
        reset.sort_unstable();
        reset.dedup();
        use std::fmt::Write as _;
        for key in reset {
            writeln!(script, "unset {key}").expect("writing to a String");
            if let Some(value) = std::env::var_os(&key) {
                let saved = format!("GITMIRO_ORIGINAL_{key}");
                command.env(&saved, value);
                // Only fixed variable names and numeric indexes become shell
                // source. Repository paths and values travel as arguments/env.
                writeln!(script, "export {key}=\"${{{saved}}}\"").expect("writing to a String");
            }
        }
        script.push_str(
            r#"
hook=$GITMIRO_PRE_PUSH
if [ ! -x "$hook" ] && [ "$GITMIRO_WINDOWS" = 1 ]; then
    hook=$hook.exe
fi
if [ ! -x "$hook" ]; then
    exit 0
fi
if "$hook" "$@"; then
    exit 0
fi
: > "$GITMIRO_PRE_PUSH_REJECTED"
exit 1
"#,
        );
        fs::write(&launcher, script).map_err(|_| error)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).map_err(|_| error)?;
        }
        command
            .arg("--config-env=core.hooksPath=GITMIRO_PUSH_LAUNCHER")
            .env("GITMIRO_PUSH_LAUNCHER", hooks)
            .env("GITMIRO_PRE_PUSH", hook)
            .env("GITMIRO_PRE_PUSH_REJECTED", &rejected)
            .env("GITMIRO_WINDOWS", if cfg!(windows) { "1" } else { "0" });
        Ok(rejected)
    }
}

fn display_url(url: &str) -> String {
    // Clip query/fragment before examining userinfo, including when a URL has
    // an authority and query but no slash between them.
    let (base, suffix) = match url.split_once(['?', '#']) {
        Some((base, _)) => (base, "?***"),
        None => (url, ""),
    };
    if let Some((scheme, rest)) = base.split_once("://") {
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        // Some providers use opaque credentials in the path. Do not send
        // network paths to the page, even when there is no query or userinfo.
        let path = if scheme.eq_ignore_ascii_case("file") || path.is_empty() || path == "/" {
            path
        } else {
            "/…"
        };
        return match authority.rsplit_once('@') {
            Some((_, host)) => format!("{scheme}://***@{host}{path}{suffix}"),
            None => format!("{scheme}://{authority}{path}{suffix}"),
        };
    }
    // SCP-style SSH userinfo is outside the scheme-based redactor.
    if !Path::new(base).is_absolute()
        && let Some((host, _)) = base.split_once(':')
        && !host.contains(['/', '\\'])
    {
        return match host.rsplit_once('@') {
            Some((_, host)) => format!("***@{host}:…{suffix}"),
            None => format!("{host}:…{suffix}"),
        };
    }
    format!("{base}{suffix}")
}

fn protocols(config: &Config) -> Result<String, String> {
    let inherited = std::env::var("GIT_ALLOW_PROTOCOL").ok();
    let from_user = std::env::var("GIT_PROTOCOL_FROM_USER").ok();
    let default = config.values("protocol.allow").last();
    let mut allowed = Vec::new();
    for protocol in CLONE_PROTOCOLS {
        if inherited
            .as_ref()
            .is_some_and(|list| !list.split(':').any(|entry| entry == protocol))
        {
            continue;
        }
        let key = format!("protocol.{protocol}.allow");
        match config.values(&key).last().or(default) {
            Some(Some("never")) => (),
            Some(Some("user")) if is_false(from_user.as_deref()) => (),
            None if protocol == "file" && is_false(from_user.as_deref()) => (),
            None | Some(Some("user" | "always")) => allowed.push(protocol),
            _ => {
                return Err(
                    "The Git transport protocol policy cannot be replayed safely".to_owned(),
                );
            }
        }
    }
    Ok(allowed.join(":"))
}

pub(crate) fn unsupported_repo_env() -> bool {
    [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_GRAFT_FILE",
        "GIT_SHALLOW_FILE",
    ]
    .into_iter()
    .any(|name| std::env::var_os(name).is_some())
}

fn is_false(value: Option<&str>) -> bool {
    value.is_some_and(|value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "false" | "no" | "off" | "0" | ""
        )
    })
}
