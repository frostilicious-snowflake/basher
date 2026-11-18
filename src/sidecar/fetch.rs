//! The managed page fetcher (task 050): a private uv environment running
//! **trafilatura**, which turns a URL into clean Markdown.
//!
//! Deliberately **no browser and no daemon**. The research into crawl4ai (the
//! obvious alternative) found its browser mode needs ~400-600 MB of Chromium
//! *and* system libraries installed with root — which would break the promise
//! that Basher runs anywhere. trafilatura is pure Python (plus lxml wheels),
//! about 20 MB, and needs nothing from the system. What is lost is JavaScript:
//! a single-page app returns its shell. For those, point Basher at a crawl4ai
//! server you run yourself (`tools.fetch.base_url`), which is the second
//! backend the tool supports.
//!
//! Because there is no daemon there is no port, no state file and nothing to
//! orphan: the environment is installed once into the state directory, and
//! each fetch runs its console script with a timeout. Startup costs the
//! install; after that a fetch is one process.

use crate::i18n::t;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::error::AppError;
use crate::sidecar::uv;

/// The pinned requirement: a floor rather than an exact version, so a machine
/// whose index lacks the exact wheel still installs something that works.
const REQUIREMENT: &str = "trafilatura>=1.9";

/// How long one fetch may take.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(45);

/// The most Markdown a single fetch hands back to the model (the rest is
/// dropped with a note): a page can be megabytes, and the model's context is
/// not.
pub const MAX_MARKDOWN_BYTES: usize = 40_000;

/// Where the private environment lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchPaths {
    /// The shared uv installation directory (`data/basher/uv`).
    pub uv_dir: PathBuf,
    /// The environment root (`state/basher/fetch`).
    pub install_root: PathBuf,
    /// The install log (`state/basher/fetch.log`).
    pub log_file: PathBuf,
}

impl FetchPaths {
    /// The default locations for this machine, or `None` without a home.
    #[must_use]
    pub fn default_dirs() -> Option<Self> {
        Some(Self {
            uv_dir: crate::config::data_dir()?.join("uv"),
            install_root: crate::config::state_dir()?.join("fetch"),
            log_file: crate::config::state_dir()?.join("fetch.log"),
        })
    }

    /// The private environment root.
    #[must_use]
    pub fn venv(&self) -> PathBuf {
        self.install_root.join("venv")
    }

    /// The fetcher's console script inside the environment
    /// (`venv/bin/trafilatura` on unix, `venv\Scripts\trafilatura.exe` on
    /// Windows).
    #[must_use]
    pub fn fetcher(&self) -> PathBuf {
        uv::venv_tool(&self.venv(), "trafilatura")
    }
}

/// Whether a complete environment already exists.
#[must_use]
pub fn is_installed(paths: &FetchPaths) -> bool {
    paths.fetcher().is_file()
}

/// Install the environment (uv bootstrap + venv + trafilatura). Idempotent and
/// safe to call from a worker thread; `stage` receives one human-readable line
/// per step so the wizard can show progress.
pub fn ensure_installed(paths: &FetchPaths, stage: &mut dyn FnMut(&str)) -> Result<(), AppError> {
    if is_installed(paths) {
        return Ok(());
    }
    // The uv binary is shared with the other sidecars.
    stage(&t("sidecar-fetch-stage-uv"));
    let uv_bin = uv::ensure_uv(&paths.uv_dir)?;
    std::fs::create_dir_all(&paths.install_root)?;

    stage(&t("sidecar-fetch-stage-venv"));
    let output = Command::new(&uv_bin)
        .arg("venv")
        .arg("--python")
        .arg("3.12")
        .arg(paths.venv())
        .env("UV_NO_MODIFY_PATH", "1")
        .output()
        .map_err(|err| AppError::Sidecar(format!("uv venv could not run: {err}")))?;
    if !output.status.success() {
        return Err(AppError::Sidecar(format!(
            "uv venv failed{}",
            uv::output_tail(&output)
        )));
    }

    stage(&t("sidecar-fetch-stage-deps"));
    let python = uv::venv_tool(&paths.venv(), "python");
    let output = Command::new(&uv_bin)
        .arg("pip")
        .arg("install")
        .arg("--python")
        .arg(&python)
        .arg(REQUIREMENT)
        .env("UV_NO_MODIFY_PATH", "1")
        .output()
        .map_err(|err| AppError::Sidecar(format!("uv pip install could not run: {err}")))?;
    if !output.status.success() {
        return Err(AppError::Sidecar(format!(
            "installing {REQUIREMENT} failed{}",
            uv::output_tail(&output)
        )));
    }
    if !is_installed(paths) {
        return Err(AppError::Sidecar(t("sidecar-fetch-missing-command")));
    }
    stage(&t("sidecar-fetch-stage-ready"));
    Ok(())
}

/// Fetch `url` and return its Markdown, capped at [`MAX_MARKDOWN_BYTES`].
///
/// The console script is asked for Markdown explicitly; a trafilatura whose
/// CLI predates that flag is retried without it (plain text) rather than
/// failing the whole feature on a flag name.
pub fn fetch(paths: &FetchPaths, url: &str) -> Result<String, AppError> {
    let attempts: [&[&str]; 2] = [&["-u", url, "--output-format", "markdown"], &["-u", url]];
    let mut last_error = String::new();
    for args in attempts {
        match run_fetch(paths, args) {
            Ok(text) => return Ok(cap(&text)),
            Err(err) => last_error = err.to_string(),
        }
    }
    Err(AppError::Sidecar(last_error))
}

/// One attempt: run the fetcher and map its outcome to a readable error.
fn run_fetch(paths: &FetchPaths, args: &[&str]) -> Result<String, AppError> {
    let mut command = Command::new(paths.fetcher());
    command.args(args);
    // The child's stdout *is* the extracted page text and we read it as UTF-8,
    // so the child must encode it as UTF-8 (a Windows cp1252 stdout would
    // mangle or crash on the first non-ASCII character).
    command.envs(crate::sidecar::python_env());
    let output = crate::sidecar::run_with_timeout(&mut command, FETCH_TIMEOUT)
        .map_err(|err| AppError::Sidecar(format!("the fetcher could not run: {err}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    if !output.status.success() {
        let tail = uv::output_tail(&output);
        let hint = if stdout.trim().is_empty() {
            "the page could not be read (an unreachable host, a non-HTML response, or a page \
             with no extractable text)"
        } else {
            "the page returned no readable text"
        };
        return Err(AppError::Sidecar(format!("{hint}{tail}")));
    }
    if stdout.trim().is_empty() {
        return Err(AppError::Sidecar(
            "the page returned no readable text (it may be a JavaScript-only page — point \
             tools.fetch.base_url at a crawl4ai server to render it)"
                .to_owned(),
        ));
    }
    Ok(stdout)
}

/// Cap the Markdown, saying so when the cap bites.
fn cap(text: &str) -> String {
    if text.len() <= MAX_MARKDOWN_BYTES {
        return text.to_owned();
    }
    let mut end = MAX_MARKDOWN_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n\n[truncated: {} of {} bytes shown]",
        &text[..end],
        end,
        text.len()
    )
}

/// Write the install log (best-effort) so a failure can be inspected later.
pub fn append_log(path: &Path, line: &str) {
    use std::io::Write;
    if let Some(mut file) = crate::sidecar::open_log_file(path) {
        let _ = writeln!(file, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(root: &Path) -> FetchPaths {
        FetchPaths {
            uv_dir: root.join("uv"),
            install_root: root.join("fetch"),
            log_file: root.join("fetch.log"),
        }
    }

    #[test]
    fn paths_point_at_the_environment() {
        let p = paths(Path::new("/tmp/x"));
        assert_eq!(p.venv(), PathBuf::from("/tmp/x/fetch/venv"));
        // The console script follows the venv layout of the platform
        // (`bin` on unix, `Scripts` + `.exe` on Windows).
        assert_eq!(p.fetcher(), uv::venv_tool(&p.venv(), "trafilatura"));
        #[cfg(windows)]
        assert_eq!(
            p.fetcher(),
            PathBuf::from("/tmp/x/fetch/venv/Scripts/trafilatura.exe")
        );
        #[cfg(not(windows))]
        assert_eq!(
            p.fetcher(),
            PathBuf::from("/tmp/x/fetch/venv/bin/trafilatura")
        );
    }

    #[test]
    fn a_missing_environment_is_not_installed() {
        let dir = std::env::temp_dir().join("basher-fetch-test-missing");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!is_installed(&paths(&dir)));
    }

    #[test]
    fn an_installed_environment_is_detected() {
        let dir = std::env::temp_dir().join("basher-fetch-test-present");
        let _ = std::fs::remove_dir_all(&dir);
        let p = paths(&dir);
        std::fs::create_dir_all(p.fetcher().parent().expect("bin dir")).expect("mkdir");
        std::fs::write(p.fetcher(), b"#!/bin/sh\n").expect("write");
        assert!(is_installed(&p));
        // ensure_installed short-circuits without touching uv.
        let mut stages: Vec<String> = Vec::new();
        assert!(ensure_installed(&p, &mut |s| stages.push(s.to_owned())).is_ok());
        assert!(
            stages.is_empty(),
            "an installed environment installs nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cap_truncates_and_says_so() {
        let short = "hello";
        assert_eq!(cap(short), "hello");
        let long = "x".repeat(MAX_MARKDOWN_BYTES + 100);
        let capped = cap(&long);
        assert!(capped.len() < long.len());
        assert!(capped.contains("[truncated:"));
        assert!(capped.starts_with(&"x".repeat(100)));
    }
}
