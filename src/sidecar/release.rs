//! The official llama.cpp runtime (DC-062).
//!
//! Basher runs the *official* per-backend archive for the detected flavor
//! ([`crate::sidecar::gpu`]) — no self-build, no embedded binary, no fallback
//! (the owner's decision: "ingen fallback... Behåll ingen egen"). The archive
//! is a directory of shared libraries with an `@rpath`/`$ORIGIN` linkage, so
//! the install unit is a folder and the server runs in place.
//!
//! Trust chain: the tag, the asset name, the exact byte count and the
//! **sha256** are pinned in [`CATALOG`] (all read from the release's own API
//! metadata); the digest is verified *before* anything is unpacked; the unpack
//! refuses entries that would escape the staging directory; and the promoted
//! directory must contain a usable `llama-server`.
//!
//! `scripts/pin-llama.sh <tag>` refreshes [`CATALOG`] from the same API.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;

use sha2::{Digest, Sha256};

use super::gpu::Flavor;
use super::llamacpp::{
    download_file, server_exe_name, DownloadOutcome, LlamaPaths, LlamaProgress, LlamaStage,
};
use crate::error::AppError;

/// The pinned upstream release tag (llama.cpp rolling build).
pub const TAG: &str = "b12345";
/// The commit behind [`TAG`], recorded so a running build can be identified
/// (the paths are keyed by the tag; this is the traceable pin, and
/// `scripts/pin-llama.sh` rewrites both).
#[allow(dead_code)]
pub const COMMIT: &str = "2a4daf0e08d6a9b6993ee0d4a9a3cfc35a6f405c";

/// How the archive is packed (Windows ships `.zip`, everything else `.tar.gz`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Archive {
    TarGz,
    Zip,
}

/// One pinned asset: the flavor it serves, its release file name, the digest
/// from the release API, the exact byte count, and the packing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asset {
    pub flavor: Flavor,
    pub name: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
    pub archive: Archive,
}

/// Every runtime Basher can install, pinned to one upstream build. Verified
/// against the `b12345` release on 2026-11-13 (see `plans/073-native-runtime.md`).
pub const CATALOG: [Asset; 10] = [
    Asset {
        flavor: Flavor::MetalArm64,
        name: "llama-b12345-bin-macos-arm64.tar.gz",
        sha256: "2f12877f3bdd1e1ddbbf77f70e075cc52878f81478b90d10aebc28a231bbed3e",
        bytes: 16_915_889,
        archive: Archive::TarGz,
    },
    Asset {
        flavor: Flavor::MetalX64,
        name: "llama-b12345-bin-macos-x64.tar.gz",
        sha256: "6439961e7be74f893ffc1ab4c4b21a18375dd9f3297f93fbf8fbf57cae3b7b91",
        bytes: 12_667_144,
        archive: Archive::TarGz,
    },
    Asset {
        flavor: Flavor::VulkanX64,
        name: "llama-b12345-bin-ubuntu-vulkan-x64.tar.gz",
        sha256: "d2e3b22a82043bedc96d4df0edd39c13786f4c52b358a34344f7e9fc630bf8cc",
        bytes: 36_186_659,
        archive: Archive::TarGz,
    },
    Asset {
        flavor: Flavor::VulkanArm64,
        name: "llama-b12345-bin-ubuntu-vulkan-arm64.tar.gz",
        sha256: "b79ab97e78efa40448193ed46476ba2a33067ab1fe047e27ddcec31aab7b48a7",
        bytes: 29_464_957,
        archive: Archive::TarGz,
    },
    Asset {
        flavor: Flavor::VulkanWinX64,
        name: "llama-b12345-bin-win-vulkan-x64.zip",
        sha256: "f9bb0fc734a9731d22f7106e3961e8a5ed83d1a905295ca4759c78ba82e6997e",
        bytes: 38_105_350,
        archive: Archive::Zip,
    },
    Asset {
        flavor: Flavor::VulkanWinArm64,
        name: "llama-b12345-bin-win-vulkan-arm64.zip",
        sha256: "06f32ab7f8cb23902a6dea81ae7a8d0eac5cf438b85e0d64e4793415a07e4fe2",
        bytes: 26_040_778,
        archive: Archive::Zip,
    },
    Asset {
        flavor: Flavor::CpuX64,
        name: "llama-b12345-bin-ubuntu-x64.tar.gz",
        sha256: "a52339d1c8b6c04dcdf04ccfe92db0d3aee06a5bd8201474d232256bc790c308",
        bytes: 23_343_894,
        archive: Archive::TarGz,
    },
    Asset {
        flavor: Flavor::CpuArm64,
        name: "llama-b12345-bin-ubuntu-arm64.tar.gz",
        sha256: "128e31e1ed07864403aac98725dbb81472dc2a2bac22cef01956981e5f4f935b",
        bytes: 18_982_121,
        archive: Archive::TarGz,
    },
    Asset {
        flavor: Flavor::CpuWinX64,
        name: "llama-b12345-bin-win-cpu-x64.zip",
        sha256: "e941d57beeae813d1720b24d9679629c4c13e141f42f7201da8acca27144c1d9",
        bytes: 25_109_383,
        archive: Archive::Zip,
    },
    Asset {
        flavor: Flavor::CpuWinArm64,
        name: "llama-b12345-bin-win-cpu-arm64.zip",
        sha256: "4ad048af4120aab5bd5d8f3cb26a9482d718e11868e1789c5407d78fcb0fd45e",
        bytes: 13_461_229,
        archive: Archive::Zip,
    },
];

/// The pinned asset for a flavor (exhaustive: the catalog covers every one).
#[must_use]
pub const fn asset(flavor: Flavor) -> Asset {
    match flavor {
        Flavor::MetalArm64 => CATALOG[0],
        Flavor::MetalX64 => CATALOG[1],
        Flavor::VulkanX64 => CATALOG[2],
        Flavor::VulkanArm64 => CATALOG[3],
        Flavor::VulkanWinX64 => CATALOG[4],
        Flavor::VulkanWinArm64 => CATALOG[5],
        Flavor::CpuX64 => CATALOG[6],
        Flavor::CpuArm64 => CATALOG[7],
        Flavor::CpuWinX64 => CATALOG[8],
        Flavor::CpuWinArm64 => CATALOG[9],
    }
}

/// The release URL for a pinned asset.
#[must_use]
pub fn download_url(asset: &Asset) -> String {
    format!(
        "https://github.com/ggml-org/llama.cpp/releases/download/{TAG}/{}",
        asset.name
    )
}

/// An installed runtime: the flavor and the directory holding the server and
/// its shared libraries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runtime {
    pub flavor: Flavor,
    pub dir: PathBuf,
}

impl Runtime {
    /// The `llama-server` inside this runtime.
    #[must_use]
    pub fn binary(&self) -> PathBuf {
        self.dir.join(server_exe_name())
    }
}

/// The installed runtime for a flavor, when a usable server binary is there.
#[must_use]
pub fn installed(paths: &LlamaPaths, flavor: Flavor) -> Option<Runtime> {
    let runtime = Runtime {
        flavor,
        dir: paths.runtime_dir(flavor),
    };
    usable(&runtime.binary()).then_some(runtime)
}

/// Download, verify, unpack and promote the pinned runtime for `flavor`.
///
/// Idempotent: a verified download is reused, and an installed runtime returns
/// immediately. A cancelled download keeps its `.part` file for the next run;
/// a digest or content mismatch removes the archive and fails, so a corrupt
/// download can never be unpacked.
pub fn install(
    paths: &LlamaPaths,
    flavor: Flavor,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(LlamaProgress),
) -> Result<Runtime, AppError> {
    let pinned = asset(flavor);
    let label = crate::i18n::ta(
        "release-the-llama-cpp-build",
        &[
            ("arg1", format!("{}", flavor.backend())),
            (
                "arg2",
                format!("{}", super::llamacpp::display_size(pinned.bytes)),
            ),
        ],
    );

    if let Some(runtime) = installed(paths, flavor) {
        report(LlamaProgress::ready(crate::i18n::ta(
            "release-the-label-is-already-installed",
            &[("label", format!("{label}"))],
        )));
        return Ok(runtime);
    }

    let archives = paths.archives_dir();
    fs::create_dir_all(&archives)?;
    let archive_path = archives.join(pinned.name);

    let mut verified = false;
    if let Ok(meta) = fs::metadata(&archive_path) {
        if meta.is_file() && meta.len() == pinned.bytes {
            verified = sha256_file(&archive_path).is_ok_and(|digest| digest == pinned.sha256);
        }
    }
    if !verified {
        report(LlamaProgress::simple(
            LlamaStage::Downloading,
            crate::i18n::ta(
                "release-downloading-label",
                &[("label", format!("{label}"))],
            ),
        ));
        match download_file(
            &download_url(&pinned),
            &archive_path,
            pinned.bytes,
            &label,
            cancel,
            report,
        )? {
            DownloadOutcome::Cancelled => {
                // The caller asked to stop: nothing is installed yet.
                return Err(AppError::Sidecar(crate::i18n::ta(
                    "release-cancelled-label",
                    &[("label", format!("{label}"))],
                )));
            }
            DownloadOutcome::Installed(_) => {}
        }
        let digest = sha256_file(&archive_path)?;
        if digest != pinned.sha256 {
            let _ = fs::remove_file(&archive_path);
            return Err(AppError::Sidecar(crate::i18n::ta(
                "release-label-did-not-match-its-pinned-sha256",
                &[
                    ("label", format!("{label}")),
                    ("arg1", format!("{}", pinned.sha256)),
                    ("digest", format!("{digest}")),
                ],
            )));
        }
    }

    report(LlamaProgress::simple(
        LlamaStage::Downloading,
        crate::i18n::ta("release-unpacking-label", &[("label", format!("{label}"))]),
    ));
    let staging = archives.join(format!(".extract-{}", flavor.key()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    extract(&archive_path, &staging, pinned.archive)?;

    // The archives carry one top-level directory
    // (`llama-b12345-bin-<flavor>/`); promote its contents.
    let content = single_inner_dir(&staging).unwrap_or_else(|| staging.clone());
    if !usable(&content.join(server_exe_name())) {
        let _ = fs::remove_dir_all(&staging);
        return Err(AppError::Sidecar(crate::i18n::ta(
            "release-label-did-not-contain-a-usable",
            &[
                ("label", format!("{label}")),
                ("arg1", format!("{}", server_exe_name())),
            ],
        )));
    }

    let dir = paths.runtime_dir(flavor);
    let _ = fs::remove_dir_all(&dir);
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(&content, &dir).map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "release-could-not-move-the-unpacked-runtime-into",
            &[
                ("arg1", format!("{}", dir.display())),
                ("err", format!("{err}")),
            ],
        ))
    })?;
    let _ = fs::remove_dir_all(&staging);
    make_executable(&dir.join(server_exe_name()))?;

    report(LlamaProgress::ready(crate::i18n::ta(
        "release-label-is-installed",
        &[("label", format!("{label}"))],
    )));
    Ok(Runtime { flavor, dir })
}

/// Unpack a pinned archive into `staging`.
///
/// Every entry name is checked to be a plain relative path (no absolute path,
/// no `..`) before anything is written, so a malformed archive cannot escape
/// the staging directory.
pub fn extract(archive_path: &Path, staging: &Path, archive: Archive) -> Result<(), AppError> {
    match archive {
        Archive::TarGz => extract_tar_gz(archive_path, staging),
        Archive::Zip => extract_zip(archive_path, staging),
    }
}

fn extract_tar_gz(archive_path: &Path, staging: &Path) -> Result<(), AppError> {
    let file = fs::File::open(archive_path).map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "release-could-not-open-the-downloaded-archive-err",
            &[
                ("arg1", format!("{}", archive_path.display())),
                ("err", format!("{err}")),
            ],
        ))
    })?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let entries = archive.entries().map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "release-the-downloaded-archive-is-invalid-err",
            &[("err", format!("{err}"))],
        ))
    })?;
    for entry in entries {
        let mut entry = entry.map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "release-the-downloaded-archive-is-invalid-err-2",
                &[("err", format!("{err}"))],
            ))
        })?;
        let path = entry
            .path()
            .map_err(|err| {
                AppError::Sidecar(crate::i18n::ta(
                    "release-the-archive-has-an-unreadable-path-err",
                    &[("err", format!("{err}"))],
                ))
            })?
            .to_path_buf();
        if !safe_relative(&path) {
            return Err(AppError::Sidecar(crate::i18n::ta(
                "release-the-archive-contains-an-unsafe-path-refusing",
                &[("arg1", format!("{}", path.display()))],
            )));
        }
        entry.unpack_in(staging).map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "release-could-not-unpack-the-archive-into-err",
                &[
                    ("arg1", format!("{}", staging.display())),
                    ("err", format!("{err}")),
                ],
            ))
        })?;
    }
    Ok(())
}

fn extract_zip(archive_path: &Path, staging: &Path) -> Result<(), AppError> {
    let file = fs::File::open(archive_path).map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "release-could-not-open-the-downloaded-archive-err-2",
            &[
                ("arg1", format!("{}", archive_path.display())),
                ("err", format!("{err}")),
            ],
        ))
    })?;
    let mut archive = zip::ZipArchive::new(file).map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "release-the-downloaded-archive-is-invalid-err-3",
            &[("err", format!("{err}"))],
        ))
    })?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "release-the-downloaded-archive-is-invalid-err-4",
                &[("err", format!("{err}"))],
            ))
        })?;
        let name = entry.name().map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "release-the-archive-has-an-unreadable-path-err-2",
                &[("err", format!("{err}"))],
            ))
        })?;
        let path = PathBuf::from(name.as_ref());
        if !safe_relative(&path) {
            return Err(AppError::Sidecar(crate::i18n::ta(
                "release-the-archive-contains-an-unsafe-path-refusing-2",
                &[("arg1", format!("{}", path.display()))],
            )));
        }
        let destination = staging.join(&path);
        if entry.is_dir() {
            fs::create_dir_all(&destination)?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = fs::File::create(&destination)?;
        std::io::copy(&mut entry, &mut out)?;
    }
    Ok(())
}

/// `true` for a plain relative path: no root, no drive, no `..` component.
#[must_use]
pub fn safe_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

/// The sha256 hex digest of a file, streamed (the archives are tens of MB).
pub fn sha256_file(path: &Path) -> Result<String, AppError> {
    let mut hasher = Sha256::new();
    let mut file = fs::File::open(path).map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "release-could-not-read-err",
            &[
                ("arg1", format!("{}", path.display())),
                ("err", format!("{err}")),
            ],
        ))
    })?;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

fn usable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

/// The single directory inside `staging`, when the archive had exactly one
/// top-level directory and nothing else.
fn single_inner_dir(staging: &Path) -> Option<PathBuf> {
    let mut entries = fs::read_dir(staging).ok()?.flatten();
    let first = entries.next()?;
    if entries.next().is_some() {
        return None;
    }
    let path = first.path();
    path.is_dir().then_some(path)
}

/// The unpacked `llama-server` must be executable: tar preserves the mode, a
/// zip does not.
fn make_executable(binary: &Path) -> Result<(), AppError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(binary)?.permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(binary, permissions)?;
    }
    #[cfg(not(unix))]
    {
        let _ = binary;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidecar::gpu::FLAVORS;

    #[test]
    fn the_catalog_covers_every_flavor_exactly_once() {
        for flavor in FLAVORS {
            let pinned = asset(flavor);
            assert_eq!(pinned.flavor, flavor, "asset lookup for {flavor:?}");
            assert!(
                pinned.name.contains(TAG),
                "{} should name the pinned tag",
                pinned.name
            );
            assert_eq!(pinned.sha256.len(), 64, "{} digest length", pinned.name);
            assert!(
                pinned.sha256.chars().all(|c| c.is_ascii_hexdigit()),
                "{} digest is hex",
                pinned.name
            );
            assert!(pinned.bytes > 1_000_000, "{} size", pinned.name);
        }
        // The catalog is the same set, no extras or duplicates.
        assert_eq!(CATALOG.len(), FLAVORS.len());
        for (index, entry) in CATALOG.iter().enumerate() {
            assert!(
                !CATALOG[..index]
                    .iter()
                    .any(|other| other.name == entry.name),
                "duplicate asset {}",
                entry.name
            );
        }
    }

    #[test]
    fn windows_ships_zips_and_the_rest_tar_gz() {
        for entry in CATALOG {
            let windows = entry.name.contains("-win-");
            assert_eq!(
                entry.archive,
                if windows {
                    Archive::Zip
                } else {
                    Archive::TarGz
                },
                "{}",
                entry.name
            );
        }
    }

    #[test]
    fn the_download_url_is_the_pinned_release() {
        let url = download_url(&asset(Flavor::MetalArm64));
        assert_eq!(
            url,
            "https://github.com/ggml-org/llama.cpp/releases/download/b12345/\
             llama-b12345-bin-macos-arm64.tar.gz"
        );
    }

    #[test]
    fn unsafe_archive_paths_are_rejected() {
        assert!(safe_relative(Path::new(
            "llama-b12345-bin-macos-arm64/llama-server"
        )));
        assert!(safe_relative(Path::new("./llama-server")));
        assert!(!safe_relative(Path::new("/etc/passwd")));
        assert!(!safe_relative(Path::new("../outside")));
        assert!(!safe_relative(Path::new("a/../../outside")));
        assert!(!safe_relative(Path::new("")));
        #[cfg(windows)]
        assert!(!safe_relative(Path::new("C:\\Windows\\system32")));
    }

    #[test]
    fn an_installed_runtime_needs_a_usable_binary() {
        let root = std::env::temp_dir().join(format!("basher-runtime-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = LlamaPaths::for_root(root.clone());
        assert!(installed(&paths, Flavor::MetalArm64).is_none());
        let dir = paths.runtime_dir(Flavor::MetalArm64);
        fs::create_dir_all(&dir).expect("runtime dir");
        fs::write(dir.join(server_exe_name()), b"fake").expect("binary");
        let runtime = installed(&paths, Flavor::MetalArm64).expect("installed");
        assert_eq!(runtime.flavor, Flavor::MetalArm64);
        assert_eq!(runtime.binary(), dir.join(server_exe_name()));
        // A different flavor is not satisfied by this one's directory.
        assert!(installed(&paths, Flavor::CpuX64).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_single_top_level_directory_is_promoted() {
        let root = std::env::temp_dir().join(format!("basher-promote-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("llama-b12345-bin-macos-arm64")).expect("inner");
        fs::write(
            root.join("llama-b12345-bin-macos-arm64")
                .join("llama-server"),
            b"x",
        )
        .expect("file");
        let inner = single_inner_dir(&root).expect("single dir");
        assert_eq!(
            inner
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .as_deref(),
            Some("llama-b12345-bin-macos-arm64")
        );
        // Two entries (or one file) means "the archive was flat": no promotion.
        fs::write(root.join("steamdeck-note.txt"), b"x").expect("extra");
        assert!(single_inner_dir(&root).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_real_targz_unpacks_into_the_staging_directory() {
        let root = std::env::temp_dir().join(format!("basher-untar-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("dir");
        let archive_path = root.join("runtime.tar.gz");
        {
            let file = fs::File::create(&archive_path).expect("create");
            let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut builder = tar::Builder::new(encoder);
            // The binary's entry is named the way the code looks for it: the
            // real unix archives ship `llama-server` and the Windows zip ships
            // `llama-server.exe`, so the fixture must follow the platform
            // rather than pin one layout (card 114).
            let binary_entry = format!("llama-b12345-bin-macos-arm64/{}", server_exe_name());
            let library_entry = "llama-b12345-bin-macos-arm64/libggml-metal.dylib".to_owned();
            for (name, body) in [
                (binary_entry.as_str(), &b"server"[..]),
                (library_entry.as_str(), &b"lib"[..]),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(body.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                builder
                    .append_data(&mut header, name, body)
                    .expect("append");
            }
            builder.into_inner().expect("finish").finish().expect("gz");
        }
        let staging = root.join("staging");
        fs::create_dir_all(&staging).expect("staging");
        extract(&archive_path, &staging, Archive::TarGz).expect("unpack");
        // The archive's single top-level directory is what gets promoted.
        let inner = single_inner_dir(&staging).expect("the archive's one directory");
        assert!(usable(&inner.join(server_exe_name())));
        let _ = fs::remove_dir_all(&root);
    }

    /// The real thing (card 073): download the pinned archive for this host,
    /// verify its digest, unpack it, and ask it for its devices. Ignored by
    /// default because it downloads tens of megabytes.
    #[test]
    #[ignore = "downloads the pinned llama.cpp runtime for this host (13-38 MB)"]
    fn real_runtime_install_downloads_verifies_and_lists_devices() {
        use std::sync::atomic::AtomicBool;
        let flavor = crate::sidecar::gpu::detection().flavor;
        let paths = LlamaPaths::default_dirs().expect("real paths");
        let cancel = AtomicBool::new(false);
        let mut report = |progress: LlamaProgress| {
            if progress.total > 0 {
                eprintln!(
                    "{}%",
                    progress.received.saturating_mul(100) / progress.total
                );
            }
        };
        let runtime = install(&paths, flavor, &cancel, &mut report).expect("runtime install");
        assert!(runtime.binary().is_file(), "the server binary is there");
        let devices = crate::sidecar::gpu::list_devices(&runtime.binary());
        eprintln!("{flavor:?} devices: {devices:?}");
        assert!(!devices.is_empty(), "the server reported no device");
        let version = crate::sidecar::llamacpp::server_version(&runtime.binary());
        eprintln!("version: {version:?}");
        assert!(version.is_some(), "the server answered --version");
    }

    #[test]
    fn sha256_matches_a_known_digest() {
        let root = std::env::temp_dir().join(format!("basher-sha-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("dir");
        let file = root.join("hello.txt");
        fs::write(&file, b"hello").expect("write");
        // echo -n hello | sha256sum
        assert_eq!(
            sha256_file(&file).expect("digest"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert!(sha256_file(&root.join("missing")).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
