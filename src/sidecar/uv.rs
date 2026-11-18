//! `uv` bootstrap (DC-014).
//!
//! Basher owns a **private** `uv` installation under
//! `~/.local/share/basher/uv/` — it never uses, and never touches, a system
//! `uv` or the user's PATH / rc files. If the private binaries are missing,
//! the official installer is downloaded with `curl` into a temp file and
//! executed with `UV_INSTALL_DIR` pointed at Basher's directory, the
//! no-modify-path variables set so the installer stays out of the
//! environment, and `UV_DISABLE_UPDATE` set so it does not rewrite the user's
//! own shared `uv` receipt. The installer is the platform's own: the shell script
//! (`install.sh`, run with `sh`) on unix, the PowerShell script
//! (`install.ps1`, run with the absolute `powershell.exe` from `%SystemRoot%`)
//! on Windows — the two mirror each other's environment contract except for
//! the name of the no-modify-path variable, so both names are set.
//!
//! The install *decision* (`needs_install`) and the *command construction*
//! (`download_command`, `install_script_command`) are pure and unit-testable
//! without any network access.
//!
//! This module is also the seam for the **executable naming** the rest of the
//! sidecar shares: [`exe_name`] carries the `.exe` suffix on Windows, and
//! [`venv_tool`] resolves a `uv`-managed virtualenv's console scripts
//! (`venv/bin/<tool>` on unix, `venv\Scripts\<tool>.exe` on Windows) so no
//! spawn site holds a `/` literal (DC-025).

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::AppError;

/// The official `uv` installer script for this platform.
#[cfg(windows)]
pub const INSTALLER_URL: &str = "https://astral.sh/uv/install.ps1";
/// The official `uv` installer script for this platform.
#[cfg(not(windows))]
pub const INSTALLER_URL: &str = "https://astral.sh/uv/install.sh";

/// A platform-correct executable file name: `name.exe` on Windows, `name`
/// elsewhere. Every binary Basher looks for or spawns goes through this, so a
/// helper and the thing it spawns can never disagree about the suffix
/// (card 114 requirement 2).
#[must_use]
pub fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

/// Path of the `uv` binary inside a Basher-private `uv` directory.
#[must_use]
pub fn uv_binary(uv_dir: &Path) -> PathBuf {
    uv_dir.join(exe_name("uv"))
}

/// Path of the `uvx` binary inside a Basher-private `uv` directory.
#[must_use]
pub fn uvx_binary(uv_dir: &Path) -> PathBuf {
    uv_dir.join(exe_name("uvx"))
}

/// The console-script directory of a `uv`-managed virtualenv: `bin` on unix,
/// `Scripts` on Windows.
#[must_use]
pub fn venv_bin_dir(venv: &Path) -> PathBuf {
    venv.join(if cfg!(windows) { "Scripts" } else { "bin" })
}

/// A console script inside a `uv`-managed virtualenv —
/// `venv/bin/<tool>` on unix, `venv\Scripts\<tool>.exe` on Windows. The single
/// place the venv layout is spelled out, so SearXNG's `granian`/`python` and
/// the page fetcher's `trafilatura` all resolve on every platform
/// (card 114 requirement 5).
#[must_use]
pub fn venv_tool(venv: &Path, tool: &str) -> PathBuf {
    venv_bin_dir(venv).join(exe_name(tool))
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
///
/// The runner is the platform's: `sh` on unix, and on Windows the absolute
/// `powershell.exe` from `%SystemRoot%` (never a bare `powershell` off the
/// PATH, and never `sh`, which does not exist there) with
/// `-NoProfile -ExecutionPolicy Bypass -File` so a restrictive machine policy
/// cannot block Basher's own install and no user profile is loaded.
///
/// **Both** no-modify-path names are set, because the two installers read
/// different ones: cargo-dist's shell installer reads
/// `INSTALLER_NO_MODIFY_PATH`, its PowerShell installer reads
/// `UV_NO_MODIFY_PATH`. Verified against the live `install.ps1` (uv 0.13.9):
/// with only the shell name set, the PowerShell installer appended the install
/// directory to `HKCU\Environment\Path`, which DC-014 forbids outright.
///
/// `UV_DISABLE_UPDATE` keeps the installer out of state that is not ours: it
/// clears the installer's `$install_updater` flag (`install.ps1:65`), which
/// gates both cargo-dist's **shared** install receipt — written to
/// `%LOCALAPPDATA%\uv\uv-receipt.json`, or `$XDG_CONFIG_HOME\uv\…` when that is
/// set (`install.ps1:538`) — and the separate updater artifact
/// (`install.ps1:368`). That receipt describes whatever uv *the user*
/// installed; it is the file their own `uv self update` reads to find the
/// install it should update, so a Basher run must never repoint it at Basher's
/// private directory (DC-014). The archive's `uv`, `uvx` and `uvw` still land
/// flat in `uv_dir` with this set (verified against uv 0.13.9), and no
/// `uv-receipt.json` is written anywhere.
///
/// All four are set explicitly, so no value inherited from the caller's
/// environment can change them.
#[must_use]
pub fn install_script_command(script: &Path, uv_dir: &Path) -> Command {
    let mut command = installer_runner(script);
    command
        .env("UV_INSTALL_DIR", uv_dir)
        .env("INSTALLER_NO_MODIFY_PATH", "1")
        .env("UV_NO_MODIFY_PATH", "1")
        .env("UV_DISABLE_UPDATE", "1");
    command
}

/// The interpreter that runs the downloaded installer.
#[must_use]
fn installer_runner(script: &Path) -> Command {
    let mut command = Command::new(installer_program());
    if cfg!(windows) {
        command
            .arg("-NoProfile")
            .arg("-ExecutionPolicy")
            .arg("Bypass")
            .arg("-File");
    }
    command.arg(script);
    command
}

/// The installer interpreter: `sh` on unix, the `%SystemRoot%`-anchored
/// `powershell.exe` on Windows.
#[must_use]
fn installer_program() -> PathBuf {
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        root.join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe")
    } else {
        PathBuf::from("sh")
    }
}

/// The temp file the installer is downloaded to. The extension matters: the
/// PowerShell installer is a `.ps1`, and `-File` refuses anything else.
#[must_use]
fn installer_script_name() -> String {
    let extension = if cfg!(windows) { "ps1" } else { "sh" };
    format!("basher-uv-install-{}.{extension}", std::process::id())
}

/// A short name for the installer, for failure messages.
#[must_use]
fn installer_label() -> String {
    if cfg!(windows) {
        crate::i18n::t("uv-the-uv-installer-install-ps1-run-with")
    } else {
        crate::i18n::t("uv-the-uv-install-script-install-sh")
    }
}

/// Ensure a private `uv` exists in `uv_dir`, installing it if needed, and
/// return the path of the `uv` binary.
pub fn ensure_uv(uv_dir: &Path) -> Result<PathBuf, AppError> {
    if needs_install(uv_dir) {
        install(uv_dir)?;
    }
    let binary = uv_binary(uv_dir);
    if !binary.is_file() {
        return Err(AppError::Sidecar(crate::i18n::ta(
            "uv-uv-install-finished-but-is-missing",
            &[("arg1", format!("{}", binary.display()))],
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
///
/// The installer *also* writes cargo-dist's **shared** install receipt
/// (`%LOCALAPPDATA%\uv\uv-receipt.json`, or `$XDG_CONFIG_HOME/uv/…` when that
/// is set) unless it is told not to — verified against the live `install.ps1`
/// (uv 0.13.9), where the write sits behind the `$install_updater` flag. That
/// file is what `uv self update` reads to find the install it should update,
/// and it belongs to the user's own uv, so the child is told not to write it at
/// all: see [`install_script_command`], which sets `UV_DISABLE_UPDATE` for
/// production exactly as for tests. The child's environment is otherwise the
/// app's, plus that command's four variables.
fn install(uv_dir: &Path) -> Result<(), AppError> {
    install_inner(uv_dir, None)
}

/// Install a private `uv` for a **test**, additionally pinning the installer's
/// receipt *home* into the throwaway directory.
///
/// The write itself is already off for every install, production included
/// ([`install_script_command`] sets `UV_DISABLE_UPDATE`); what this seam adds is
/// only the belt-and-braces `LOCALAPPDATA`/`XDG_CONFIG_HOME` redirect, so that
/// an installer which ever writes a receipt anyway writes it into a directory
/// the test deletes. It stays because that redirect is the one lever a test
/// needs on its own child, and it must not be pulled through the test process's
/// environment (`std::env::set_var` races the parallel runner).
#[cfg(test)]
pub fn install_without_receipt(uv_dir: &Path) -> Result<(), AppError> {
    install_inner(uv_dir, Some(uv_dir))
}

/// [`install`]'s body: `isolated_receipt_home` pins the installer's receipt home
/// (tests, see [`install_without_receipt`]); with `None` the child inherits the
/// app's environment, with nothing but [`install_script_command`]'s variables
/// added.
fn install_inner(uv_dir: &Path, isolated_receipt_home: Option<&Path>) -> Result<(), AppError> {
    std::fs::create_dir_all(uv_dir)?;

    let script = std::env::temp_dir().join(installer_script_name());

    let output = download_command(INSTALLER_URL, &script)
        .output()
        .map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "uv-failed-to-run-curl-to-download-the",
                &[("err", format!("{err}"))],
            ))
        })?;
    if !output.status.success() {
        let _ = std::fs::remove_file(&script);
        return Err(AppError::Sidecar(crate::i18n::ta(
            "uv-failed-to-download-the-uv-installer-from",
            &[
                ("INSTALLER_URL", format!("{INSTALLER_URL}")),
                ("arg1", format!("{}", output.status)),
                ("arg2", format!("{}", output_tail(&output))),
            ],
        )));
    }

    let mut command = install_script_command(&script, uv_dir);
    if let Some(home) = isolated_receipt_home {
        // The receipt write is already suppressed for every install (see
        // `install_script_command`); this only decides *where* a receipt would
        // land if an installer wrote one anyway.
        command
            .env("LOCALAPPDATA", home)
            .env("XDG_CONFIG_HOME", home);
    }
    let output = command.output().map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "uv-failed-to-run-err",
            &[
                ("arg1", format!("{}", installer_label())),
                ("err", format!("{err}")),
            ],
        ))
    })?;
    let _ = std::fs::remove_file(&script);
    if !output.status.success() {
        return Err(AppError::Sidecar(crate::i18n::ta(
            "uv-failed-exited-with",
            &[
                ("arg1", format!("{}", installer_label())),
                ("arg2", format!("{}", output.status)),
                ("arg3", format!("{}", output_tail(&output))),
            ],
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
    fn binary_names_carry_the_platform_suffix() {
        let dir = Path::new("/opt/basher/uv");
        #[cfg(windows)]
        {
            assert_eq!(uv_binary(dir), dir.join("uv.exe"));
            assert_eq!(uvx_binary(dir), dir.join("uvx.exe"));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(uv_binary(dir), dir.join("uv"));
            assert_eq!(uvx_binary(dir), dir.join("uvx"));
        }
        // The suffix comes from one place: `exe_name`.
        assert_eq!(
            Some(exe_name("uv").as_str()),
            uv_binary(dir).file_name().and_then(|name| name.to_str())
        );
    }

    #[test]
    fn the_installer_is_the_platforms_script() {
        #[cfg(windows)]
        assert_eq!(INSTALLER_URL, "https://astral.sh/uv/install.ps1");
        #[cfg(not(windows))]
        assert_eq!(INSTALLER_URL, "https://astral.sh/uv/install.sh");
        // The downloaded temp file must be named for its interpreter: the
        // PowerShell installer is a `.ps1` and `-File` refuses anything else.
        #[cfg(windows)]
        assert!(installer_script_name().ends_with(".ps1"));
        #[cfg(not(windows))]
        assert!(installer_script_name().ends_with(".sh"));
    }

    #[test]
    fn venv_tools_use_the_platform_layout() {
        let venv = Path::new("/opt/basher/venv");
        #[cfg(windows)]
        {
            assert_eq!(venv_bin_dir(venv), venv.join("Scripts"));
            assert_eq!(
                venv_tool(venv, "granian"),
                venv.join("Scripts").join("granian.exe")
            );
            assert_eq!(
                venv_tool(venv, "python"),
                venv.join("Scripts").join("python.exe")
            );
        }
        #[cfg(not(windows))]
        {
            assert_eq!(venv_bin_dir(venv), venv.join("bin"));
            assert_eq!(venv_tool(venv, "granian"), venv.join("bin/granian"));
            assert_eq!(venv_tool(venv, "python"), venv.join("bin/python"));
        }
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
        // The runner is the platform's, and on Windows it is never `sh`.
        #[cfg(windows)]
        {
            let program = command.get_program().to_string_lossy();
            assert!(
                program.to_ascii_lowercase().ends_with("powershell.exe"),
                "program: {program}"
            );
            assert!(
                Path::new(command.get_program()).is_absolute(),
                "the PowerShell path is anchored at %SystemRoot%: {program}"
            );
        }
        #[cfg(not(windows))]
        assert_eq!(command.get_program(), "sh");
        let args: Vec<std::ffi::OsString> = command.get_args().map(|a| a.to_owned()).collect();
        #[cfg(windows)]
        {
            assert_eq!(
                args,
                vec![
                    std::ffi::OsString::from("-NoProfile"),
                    std::ffi::OsString::from("-ExecutionPolicy"),
                    std::ffi::OsString::from("Bypass"),
                    std::ffi::OsString::from("-File"),
                    std::ffi::OsString::from("/tmp/script.sh"),
                ]
            );
        }
        #[cfg(not(windows))]
        assert_eq!(args, vec![std::ffi::OsString::from("/tmp/script.sh")]);
        // DC-014: the two installers share one environment contract.
        let env: Vec<(&std::ffi::OsStr, Option<&std::ffi::OsStr>)> = command.get_envs().collect();
        assert!(env.contains(&(
            std::ffi::OsStr::new("UV_INSTALL_DIR"),
            Some(std::ffi::OsStr::new("/home/u/.local/share/basher/uv"))
        )));
        assert!(env.contains(&(
            std::ffi::OsStr::new("INSTALLER_NO_MODIFY_PATH"),
            Some(std::ffi::OsStr::new("1"))
        )));
        // The PowerShell installer reads this name, not the shell one: with
        // only `INSTALLER_NO_MODIFY_PATH` set it edits the user's PATH.
        assert!(env.contains(&(
            std::ffi::OsStr::new("UV_NO_MODIFY_PATH"),
            Some(std::ffi::OsStr::new("1"))
        )));
        // And exactly these four, always: the app sets them explicitly, so
        // nothing in the caller's environment can change them. The installer's
        // *shared* receipt is not ours to write, so `UV_DISABLE_UPDATE` is set
        // for production too; `LOCALAPPDATA`/`XDG_CONFIG_HOME` stay the
        // test-only isolation lever (`install_without_receipt`) and are never
        // injected here.
        let names: Vec<&std::ffi::OsStr> = command.get_envs().map(|(name, _)| name).collect();
        assert_eq!(names.len(), 4, "env: {names:?}");
        assert!(names.contains(&std::ffi::OsStr::new("UV_DISABLE_UPDATE")));
        for uninjected in ["LOCALAPPDATA", "XDG_CONFIG_HOME"] {
            assert!(
                !names.contains(&std::ffi::OsStr::new(uninjected)),
                "production must not pin {uninjected}: {names:?}"
            );
        }
    }
}
