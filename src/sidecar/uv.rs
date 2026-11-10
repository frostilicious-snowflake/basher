//! `uv` bootstrap (DC-014).
//!
//! Basher owns a **private** `uv` installation under
//! `~/.local/share/basher/uv/` — it never uses, and never touches, a system
//! `uv` or the user's PATH / rc files. If the private binaries are missing,
//! the official installer script is downloaded with `curl` into a temp file
//! and executed with `UV_INSTALL_DIR` pointed at Basher's directory and
//! `INSTALLER_NO_MODIFY_PATH=1` so the installer stays out of the
//! environment.
//!
//! The install *decision* (`needs_install`) and the *command construction*
//! (`download_command`, `install_script_command`) are pure and unit-testable
//! without any network access.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::AppError;

/// The official `uv` installer script URL.
pub const INSTALLER_URL: &str = "https://astral.sh/uv/install.sh";

/// Path of the `uv` binary inside a Basher-private `uv` directory.
#[must_use]
pub fn uv_binary(uv_dir: &Path) -> PathBuf {
    uv_dir.join("uv")
}

/// Path of the `uvx` binary inside a Basher-private `uv` directory.
#[must_use]
pub fn uvx_binary(uv_dir: &Path) -> PathBuf {
    uv_dir.join("uvx")
}

/// Pure install decision: install when either binary is missing.
#[must_use]
pub fn needs_install(uv_dir: &Path) -> bool {
    !uv_binary(uv_dir).is_file() || !uvx_binary(uv_dir).is_file()
}

/// Build the `curl` command that downloads the installer script to `dest`.
#[must_use]
pub fn download_command(url: &str, dest: &Path) -> Command {
    let mut command = Command::new("curl");
    command.args(["-LsSf", url, "-o"]).arg(dest);
    command
}

/// Build the command that runs the installer script into `uv_dir`, without
/// letting it modify the user's PATH or rc files.
#[must_use]
pub fn install_script_command(script: &Path, uv_dir: &Path) -> Command {
    let mut command = Command::new("sh");
    command
        .arg(script)
        .env("UV_INSTALL_DIR", uv_dir)
        .env("INSTALLER_NO_MODIFY_PATH", "1");
    command
}

/// Ensure a private `uv` exists in `uv_dir`, installing it if needed, and
/// return the path of the `uv` binary.
pub fn ensure_uv(uv_dir: &Path) -> Result<PathBuf, AppError> {
    if needs_install(uv_dir) {
        install(uv_dir)?;
    }
    let binary = uv_binary(uv_dir);
    if !binary.is_file() {
        return Err(AppError::Sidecar(format!(
            "uv install finished but {} is missing",
            binary.display()
        )));
    }
    Ok(binary)
}

/// Download the installer script and run it into `uv_dir`.
///
/// The child's output is **captured, never inherited**: the wizard owns the
/// terminal while it installs, and the installer's chatter would garble the
/// screen (card 037). Only a failure surfaces the tail of the output, which is
/// where the reason lives.
fn install(uv_dir: &Path) -> Result<(), AppError> {
    std::fs::create_dir_all(uv_dir)?;

    let script = std::env::temp_dir().join(format!("basher-uv-install-{}.sh", std::process::id()));

    let output = download_command(INSTALLER_URL, &script)
        .output()
        .map_err(|err| {
            AppError::Sidecar(format!(
                "failed to run curl to download the uv installer (is curl installed?): {err}"
            ))
        })?;
    if !output.status.success() {
        let _ = std::fs::remove_file(&script);
        return Err(AppError::Sidecar(format!(
            "failed to download the uv installer from {INSTALLER_URL} (curl exited with {}){}",
            output.status,
            output_tail(&output)
        )));
    }

    let output = install_script_command(&script, uv_dir)
        .output()
        .map_err(|err| {
            AppError::Sidecar(format!("failed to run the uv installer script: {err}"))
        })?;
    let _ = std::fs::remove_file(&script);
    if !output.status.success() {
        return Err(AppError::Sidecar(format!(
            "the uv installer script failed (exited with {}){}",
            output.status,
            output_tail(&output)
        )));
    }
    Ok(())
}

/// The last few hundred characters of a command's combined output, prefixed
/// with a newline for the failure message (`""` when there is nothing to show).
pub(crate) fn output_tail(output: &std::process::Output) -> String {
    let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
    combined.push_str(&String::from_utf8_lossy(&output.stderr));
    let tail: String = combined
        .chars()
        .rev()
        .take(400)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let trimmed = tail.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("\n{trimmed}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unique temp directory that never touches the real home directory.
    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("basher-test-{}-{nanos}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn needs_install_for_empty_dir() {
        let dir = temp_dir("uv-empty");
        assert!(needs_install(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn needs_install_when_only_uv_exists() {
        let dir = temp_dir("uv-partial");
        std::fs::write(uv_binary(&dir), "x").expect("write uv");
        assert!(needs_install(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_install_when_both_binaries_exist() {
        let dir = temp_dir("uv-complete");
        std::fs::write(uv_binary(&dir), "x").expect("write uv");
        std::fs::write(uvx_binary(&dir), "x").expect("write uvx");
        assert!(!needs_install(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_uv_skips_install_when_present() {
        let dir = temp_dir("uv-skip");
        std::fs::write(uv_binary(&dir), "x").expect("write uv");
        std::fs::write(uvx_binary(&dir), "x").expect("write uvx");
        // Must not touch the network: returns the existing binary path.
        let binary = ensure_uv(&dir).expect("ensure_uv");
        assert_eq!(binary, uv_binary(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_command_construction() {
        let dest = Path::new("/tmp/script.sh");
        let command = download_command("https://example.com/install.sh", dest);
        assert_eq!(command.get_program(), "curl");
        let args: Vec<&std::ffi::OsStr> = command.get_args().collect();
        assert_eq!(
            args,
            vec![
                std::ffi::OsStr::new("-LsSf"),
                std::ffi::OsStr::new("https://example.com/install.sh"),
                std::ffi::OsStr::new("-o"),
                std::ffi::OsStr::new("/tmp/script.sh"),
            ]
        );
    }

    #[test]
    fn install_script_command_construction() {
        let script = Path::new("/tmp/script.sh");
        let dir = Path::new("/home/u/.local/share/basher/uv");
        let command = install_script_command(script, dir);
        assert_eq!(command.get_program(), "sh");
        let args: Vec<&std::ffi::OsStr> = command.get_args().collect();
        assert_eq!(args, vec![std::ffi::OsStr::new("/tmp/script.sh")]);
        let env: Vec<(&std::ffi::OsStr, Option<&std::ffi::OsStr>)> = command.get_envs().collect();
        assert!(env.contains(&(
            std::ffi::OsStr::new("UV_INSTALL_DIR"),
            Some(std::ffi::OsStr::new("/home/u/.local/share/basher/uv"))
        )));
        assert!(env.contains(&(
            std::ffi::OsStr::new("INSTALLER_NO_MODIFY_PATH"),
            Some(std::ffi::OsStr::new("1"))
        )));
    }
}
