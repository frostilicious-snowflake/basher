//! GPU detection: which official llama.cpp backend this machine should run.
//!
//! Basher decides one backend policy and runs it — there is no picker
//! (DC-062): **Metal on macOS, Vulkan on Linux and Windows when a GPU is
//! present, the plain CPU build otherwise.** The official per-backend
//! archives are small (13–38 MB) and each one carries its own backend, so the
//! decision only has to answer "which archive do I download".
//!
//! The rules live in pure functions that take the probe's *output* as their
//! input ([`flavor_for`], [`parse_nvidia_smi`], [`parse_drm_vendor`],
//! [`parse_windows_gpus`]), so they are unit-tested against fixture strings.
//! The probe itself is `cfg`-gated per platform — the same seam shape as
//! `hud/ram.rs` and `terminal/pty.rs::cwd_of`: portable rules, named per-OS
//! code, never a `/proc` read or a `sysctl` call inlined anywhere else.

use std::path::{Path, PathBuf};

/// A GPU vendor Basher can name (used for the report, not the decision).
///
/// Only the vendors a *host* probe can construct are live code on that host;
/// the rest exist for the parsers, which are unit-tested everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
    /// Constructed **only on macOS** (`macos_gpu` reports the SoC as Apple);
    /// no Linux or Windows probe builds it, so it is dead code there. It stays
    /// in the enum because the device-list parsers must still be able to name
    /// it, and they are unit-tested on every host.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Apple,
    Unknown,
}

impl Vendor {
    /// The short label the settings/wizard rows show.
    ///
    /// The label is composed into a device name **only by the Linux probe**
    /// (`linux_gpus`), so on macOS and Windows it is dead code — hence the
    /// `not(linux)` guard rather than a bare attribute (which would warn there).
    #[must_use]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::Amd => "AMD",
            Self::Intel => "Intel",
            Self::Apple => "Apple",
            Self::Unknown => "GPU",
        }
    }
}

/// One device the probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpu {
    pub vendor: Vendor,
    /// The device name as the driver reports it.
    pub name: String,
    /// Dedicated video memory, when the driver exposes it (shared-memory
    /// integrated GPUs and Apple's unified memory report nothing here; Metal
    /// reports its own figure from `--list-devices` once the server exists).
    pub vram_bytes: Option<u64>,
}

/// The pinned runtimes, one official llama.cpp archive each (DC-062). The
/// flavor is what gets persisted next to the running server, so a flavor
/// change is visible and restarts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    MetalArm64,
    MetalX64,
    VulkanX64,
    VulkanArm64,
    VulkanWinX64,
    VulkanWinArm64,
    CpuX64,
    CpuArm64,
    CpuWinX64,
    CpuWinArm64,
}

/// Every flavor, in catalog order (kept in sync with
/// [`crate::sidecar::release::CATALOG`] by a test, which is also its only
/// reader: the *live* list is the catalog table).
#[cfg_attr(not(test), allow(dead_code))]
pub const FLAVORS: [Flavor; 10] = [
    Flavor::MetalArm64,
    Flavor::MetalX64,
    Flavor::VulkanX64,
    Flavor::VulkanArm64,
    Flavor::VulkanWinX64,
    Flavor::VulkanWinArm64,
    Flavor::CpuX64,
    Flavor::CpuArm64,
    Flavor::CpuWinX64,
    Flavor::CpuWinArm64,
];

impl Flavor {
    /// The stable key: the install directory's name and the state file's
    /// record of what is running.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::MetalArm64 => "metal-arm64",
            Self::MetalX64 => "metal-x64",
            Self::VulkanX64 => "vulkan-x64",
            Self::VulkanArm64 => "vulkan-arm64",
            Self::VulkanWinX64 => "vulkan-win-x64",
            Self::VulkanWinArm64 => "vulkan-win-arm64",
            Self::CpuX64 => "cpu-x64",
            Self::CpuArm64 => "cpu-arm64",
            Self::CpuWinX64 => "cpu-win-x64",
            Self::CpuWinArm64 => "cpu-win-arm64",
        }
    }

    /// The backend name a person recognises ("Metal", "Vulkan", "CPU").
    #[must_use]
    pub const fn backend(self) -> &'static str {
        match self {
            Self::MetalArm64 | Self::MetalX64 => "Metal",
            Self::VulkanX64 | Self::VulkanArm64 => "Vulkan",
            Self::VulkanWinX64 | Self::VulkanWinArm64 => "Vulkan",
            Self::CpuX64 | Self::CpuArm64 | Self::CpuWinX64 | Self::CpuWinArm64 => "CPU",
        }
    }

    /// Whether this flavor runs on a GPU.
    #[must_use]
    pub const fn is_gpu(self) -> bool {
        !matches!(
            self,
            Self::CpuX64 | Self::CpuArm64 | Self::CpuWinX64 | Self::CpuWinArm64
        )
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "metal-arm64" => Some(Self::MetalArm64),
            "metal-x64" => Some(Self::MetalX64),
            "vulkan-x64" => Some(Self::VulkanX64),
            "vulkan-arm64" => Some(Self::VulkanArm64),
            "vulkan-win-x64" => Some(Self::VulkanWinX64),
            "vulkan-win-arm64" => Some(Self::VulkanWinArm64),
            "cpu-x64" => Some(Self::CpuX64),
            "cpu-arm64" => Some(Self::CpuArm64),
            "cpu-win-x64" => Some(Self::CpuWinX64),
            "cpu-win-arm64" => Some(Self::CpuWinArm64),
            _ => None,
        }
    }
}

/// The host OS the rules are stated for (pure, so the matrix is testable
/// everywhere).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Linux,
    Windows,
}

/// The host architecture the rules are stated for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostArch {
    Aarch64,
    X64,
    Other,
}

/// What the probe concluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    /// Every device found (empty on a machine with none).
    pub gpus: Vec<Gpu>,
    /// The archive Basher will use.
    pub flavor: Flavor,
    /// `true` when a Vulkan loader was found (Linux; always `true` on the
    /// platforms that do not need the check).
    pub vulkan: bool,
}

impl Detection {
    /// The largest VRAM figure the drivers exposed, in bytes.
    #[must_use]
    pub fn vram_bytes(&self) -> Option<u64> {
        self.gpus.iter().filter_map(|gpu| gpu.vram_bytes).max()
    }

    /// The GPU name to show, or `None` on a machine without one.
    #[must_use]
    pub fn gpu_name(&self) -> Option<&str> {
        self.gpus.first().map(|gpu| gpu.name.as_str())
    }

    /// One line for the wizard/`:settings`: what was found and what will run.
    #[must_use]
    pub fn summary(&self) -> String {
        match self.gpu_name() {
            Some(name) if self.flavor.is_gpu() => {
                format!("{} ({})", name, self.flavor.backend())
            }
            Some(name) => crate::i18n::ta(
                "gpu-name-no-usable-gpu-backend-using-the",
                &[("name", format!("{name}"))],
            ),
            None => crate::i18n::t("gpu-no-gpu-found-using-the-cpu-build").to_owned(),
        }
    }
}

/// The pure backend rule (DC-062).
///
/// - macOS: Metal always (every Mac Basher supports has a Metal GPU).
/// - Linux/Windows: Vulkan when at least one GPU was found **and** the Vulkan
///   loader is there, otherwise the CPU build. Choosing Vulkan without the
///   loader would make the server fail to offload, which is worse than the
///   CPU build that always works.
#[must_use]
pub fn flavor_for(os: Os, arch: HostArch, gpus: &[Gpu], vulkan: bool) -> Flavor {
    let has_gpu = !gpus.is_empty();
    match (os, arch) {
        (Os::Mac, HostArch::X64) => Flavor::MetalX64,
        (Os::Mac, _) => Flavor::MetalArm64,
        (Os::Linux, HostArch::X64) if has_gpu && vulkan => Flavor::VulkanX64,
        (Os::Linux, HostArch::Aarch64) if has_gpu && vulkan => Flavor::VulkanArm64,
        (Os::Linux, HostArch::X64 | HostArch::Other) => Flavor::CpuX64,
        (Os::Linux, HostArch::Aarch64) => Flavor::CpuArm64,
        (Os::Windows, HostArch::X64) if has_gpu && vulkan => Flavor::VulkanWinX64,
        (Os::Windows, HostArch::Aarch64) if has_gpu && vulkan => Flavor::VulkanWinArm64,
        (Os::Windows, HostArch::X64 | HostArch::Other) => Flavor::CpuWinX64,
        (Os::Windows, HostArch::Aarch64) => Flavor::CpuWinArm64,
    }
}

/// Parse `nvidia-smi --query-gpu=name,memory.total --format=csv,noheader,nounits`
/// output: one `name, MiB` line per GPU. Unparseable lines are skipped (a
/// driver that answers with an error must not turn into a fake GPU).
#[must_use]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_nvidia_smi(output: &str) -> Vec<Gpu> {
    output
        .lines()
        .filter_map(|line| {
            let (name, memory) = line.split_once(',')?;
            let name = name.trim();
            if name.is_empty() {
                return None;
            }
            let mib: u64 = memory.trim().parse().ok()?;
            Some(Gpu {
                vendor: Vendor::Nvidia,
                name: name.to_owned(),
                vram_bytes: Some(mib.saturating_mul(1024 * 1024)),
            })
        })
        .collect()
}

/// Map a `/sys/class/drm/card*/device/vendor` value (`0x10de`) to a vendor.
#[must_use]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_drm_vendor(value: &str) -> Option<Vendor> {
    match value.trim().to_ascii_lowercase().as_str() {
        "0x10de" => Some(Vendor::Nvidia),
        "0x1002" => Some(Vendor::Amd),
        "0x8086" => Some(Vendor::Intel),
        _ => None,
    }
}

/// Parse `Get-CimInstance Win32_VideoController` probe output (Windows, tier
/// 3): one `Name|AdapterRAM` line per device (`AdapterRAM` is bytes and is
/// often 0 for cards above 4 GB, which the policy treats as unknown).
#[must_use]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn parse_windows_gpus(output: &str) -> Vec<Gpu> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let (name, ram) = line.split_once('|')?;
            let name = name.trim();
            if name.is_empty() {
                return None;
            }
            let vendor = if name.to_ascii_lowercase().contains("nvidia") {
                Vendor::Nvidia
            } else if name.to_ascii_lowercase().contains("amd")
                || name.to_ascii_lowercase().contains("radeon")
            {
                Vendor::Amd
            } else if name.to_ascii_lowercase().contains("intel") {
                Vendor::Intel
            } else {
                Vendor::Unknown
            };
            let vram_bytes = ram.trim().parse::<u64>().ok().filter(|bytes| *bytes > 0);
            Some(Gpu {
                vendor,
                name: name.to_owned(),
                vram_bytes,
            })
        })
        .collect()
}

/// The host OS, or `None` on a platform Basher does not target.
#[must_use]
pub const fn host_os() -> Option<Os> {
    if cfg!(target_os = "macos") {
        Some(Os::Mac)
    } else if cfg!(target_os = "linux") {
        Some(Os::Linux)
    } else if cfg!(target_os = "windows") {
        Some(Os::Windows)
    } else {
        None
    }
}

/// The host architecture.
#[must_use]
pub const fn host_arch() -> HostArch {
    if cfg!(target_arch = "aarch64") {
        HostArch::Aarch64
    } else if cfg!(target_arch = "x86_64") {
        HostArch::X64
    } else {
        HostArch::Other
    }
}

/// The process-wide detection result.
///
/// The probe runs a query tool (`sysctl`, `nvidia-smi`, `ldconfig`, …), so it
/// is done **once** per process and shared by the app, the wizard and
/// `:settings` — the backend cannot change while Basher runs, and neither can
/// the answer the UI shows.
#[must_use]
pub fn detection() -> &'static Detection {
    static DETECTION: std::sync::OnceLock<Detection> = std::sync::OnceLock::new();
    DETECTION.get_or_init(detect)
}

/// Detect what this machine has and which archive it should run. Never fails:
/// a machine with nothing is a CPU machine.
#[must_use]
pub fn detect() -> Detection {
    let Some(os) = host_os() else {
        return Detection {
            gpus: Vec::new(),
            flavor: Flavor::CpuX64,
            vulkan: false,
        };
    };
    let arch = host_arch();
    if os == Os::Mac {
        // Metal is on every Mac: the device name is the SoC's, the VRAM
        // figure comes from the server's own `--list-devices` once installed.
        let gpus = macos_gpu().into_iter().collect::<Vec<_>>();
        return Detection {
            flavor: flavor_for(os, arch, &gpus, true),
            gpus,
            vulkan: true,
        };
    }
    let vulkan = vulkan_loader_present();
    let gpus = match os {
        Os::Linux => linux_gpus(),
        Os::Windows => windows_gpus(),
        Os::Mac => Vec::new(),
    };
    let flavor = flavor_for(os, arch, &gpus, vulkan);
    Detection {
        gpus,
        flavor,
        vulkan,
    }
}

/// The Apple GPU (macOS): the SoC's marketing name, e.g. `Apple M2`. Metal is
/// available by definition, and unified memory means there is no separate
/// VRAM figure to report.
#[cfg(target_os = "macos")]
fn macos_gpu() -> Option<Gpu> {
    let name = crate::sidecar::run_capture("sysctl", &["-n", "machdep.cpu.brand_string"])
        .map(|out| out.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Apple GPU".to_owned());
    // Metal addresses *unified* memory: the driver's recommended working set
    // is about three quarters of the machine's RAM, which is the figure the
    // model policy can plan against (a 16 GB Mac plans for ~12 GB).
    let vram_bytes = crate::sidecar::run_capture("sysctl", &["-n", "hw.memsize"])
        .and_then(|out| out.trim().parse::<u64>().ok())
        .filter(|ram| *ram > 0)
        .map(|ram| ram.saturating_mul(3) / 4);
    Some(Gpu {
        vendor: Vendor::Apple,
        name,
        vram_bytes,
    })
}

#[cfg(not(target_os = "macos"))]
fn macos_gpu() -> Option<Gpu> {
    None
}

/// Linux devices: `nvidia-smi` first (it carries the VRAM figure), then the
/// DRM vendor ids for everything the NVIDIA driver is not behind.
#[cfg(target_os = "linux")]
fn linux_gpus() -> Vec<Gpu> {
    let mut gpus = match crate::sidecar::run_capture(
        "nvidia-smi",
        &[
            "--query-gpu=name,memory.total",
            "--format=csv,noheader,nounits",
        ],
    ) {
        Some(output) => parse_nvidia_smi(&output),
        None => Vec::new(),
    };
    let nvidia = gpus.len();
    for vendor in drm_vendors() {
        // A card whose vendor id matches an NVIDIA card we already have is
        // the same physical device seen twice (the DRM node behind the
        // proprietary driver); do not report it twice.
        if vendor == Vendor::Nvidia && nvidia > 0 {
            continue;
        }
        gpus.push(Gpu {
            vendor,
            name: format!("{} GPU", vendor.label()),
            vram_bytes: drm_vram_bytes(),
        });
    }
    gpus
}

#[cfg(not(target_os = "linux"))]
fn linux_gpus() -> Vec<Gpu> {
    Vec::new()
}

/// The vendor ids under `/sys/class/drm/card*/device/vendor` (Linux).
#[cfg(target_os = "linux")]
fn drm_vendors() -> Vec<Vendor> {
    let mut vendors: Vec<Vendor> = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return vendors;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let Ok(value) = std::fs::read_to_string(entry.path().join("device").join("vendor")) else {
            continue;
        };
        if let Some(vendor) = parse_drm_vendor(&value) {
            if !vendors.contains(&vendor) {
                vendors.push(vendor);
            }
        }
    }
    vendors
}

/// The amdgpu driver's VRAM figure (Linux), when it is readable.
#[cfg(target_os = "linux")]
fn drm_vram_bytes() -> Option<u64> {
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return None;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        if let Ok(text) =
            std::fs::read_to_string(entry.path().join("device").join("mem_info_vram_total"))
        {
            if let Ok(bytes) = text.trim().parse::<u64>() {
                if bytes > 0 {
                    return Some(bytes);
                }
            }
        }
    }
    None
}

/// Windows devices (tier 3, card 062): the WMI video controller list.
#[cfg(target_os = "windows")]
fn windows_gpus() -> Vec<Gpu> {
    let Some(output) = crate::sidecar::run_capture(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            "Get-CimInstance Win32_VideoController | \
             ForEach-Object { \"$($_.Name)|$($_.AdapterRAM)\" }",
        ],
    ) else {
        return Vec::new();
    };
    parse_windows_gpus(&output)
}

#[cfg(not(target_os = "windows"))]
fn windows_gpus() -> Vec<Gpu> {
    Vec::new()
}

/// Whether a Vulkan loader is installed (Linux).
///
/// Checked through `ldconfig -p` and the loader's usual paths: without it a
/// Vulkan build cannot offload, so the CPU build is the honest choice.
#[cfg(target_os = "linux")]
fn vulkan_loader_present() -> bool {
    if let Some(cache) = crate::sidecar::run_capture("ldconfig", &["-p"]) {
        if cache.contains("libvulkan.so.1") {
            return true;
        }
    }
    VULKAN_LOADER_PATHS
        .iter()
        .any(|path| Path::new(path).exists())
}

#[cfg(not(target_os = "linux"))]
fn vulkan_loader_present() -> bool {
    // macOS uses Metal; Windows loads the loader from the driver.
    true
}

/// Where distros put the Vulkan loader when `ldconfig` is not helpful.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const VULKAN_LOADER_PATHS: [&str; 5] = [
    "/usr/lib/x86_64-linux-gnu/libvulkan.so.1",
    "/usr/lib/aarch64-linux-gnu/libvulkan.so.1",
    "/usr/lib64/libvulkan.so.1",
    "/usr/lib/libvulkan.so.1",
    "/usr/local/lib/libvulkan.so.1",
];

/// `llama-server --list-devices` output: the backends the server itself sees
/// (`MTL0: Apple M2`, `Vulkan0: NVIDIA GeForce RTX 4070`). Used by the status
/// rows so the user reads the server's own verdict, not our guess. The first
/// line is the device list; `BLAS:`/blank lines are dropped.
#[must_use]
pub fn parse_device_list(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| !line.ends_with(':') && !line.to_ascii_uppercase().starts_with("BLAS:"))
        .filter(|line| !line.starts_with("ggml_") && !line.starts_with("load_backend"))
        .map(str::to_owned)
        .collect()
}

/// Ask the installed server which devices it sees. Best effort: an empty list
/// just means the status row shows nothing.
#[must_use]
pub fn list_devices(binary: &Path) -> Vec<String> {
    let Some(output) = crate::sidecar::run_capture_path(binary, &["--list-devices"]) else {
        return Vec::new();
    };
    parse_device_list(&output)
}

/// The installed runtime binary for the decided flavor, when there is one.
fn runtime_binary() -> Option<PathBuf> {
    let paths = crate::sidecar::llamacpp::LlamaPaths::default_dirs()?;
    crate::sidecar::release::installed(&paths, detection().flavor).map(|runtime| runtime.binary())
}

/// The devices the *installed* runtime reports (`--list-devices`), cached for
/// the process: it is a subprocess call, the answer cannot change while Basher
/// runs, and this is the honest "what is actually running" line the status
/// surfaces show (the server's own verdict, not our guess).
#[must_use]
pub fn runtime_devices() -> Vec<String> {
    static DEVICES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    DEVICES
        .get_or_init(|| {
            runtime_binary()
                .map(|binary| list_devices(&binary))
                .unwrap_or_default()
        })
        .clone()
}

/// The installed runtime's own version line, cached like [`runtime_devices`].
#[must_use]
pub fn runtime_version() -> Option<String> {
    static VERSION: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    VERSION
        .get_or_init(|| {
            runtime_binary().and_then(|binary| crate::sidecar::llamacpp::server_version(&binary))
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nvidia() -> Gpu {
        Gpu {
            vendor: Vendor::Nvidia,
            name: "NVIDIA GeForce RTX 4070".to_owned(),
            vram_bytes: Some(12 * 1024 * 1024 * 1024),
        }
    }

    #[test]
    fn apple_silicon_runs_metal_and_intel_macs_run_the_x64_metal_build() {
        assert_eq!(
            flavor_for(Os::Mac, HostArch::Aarch64, &[], false),
            Flavor::MetalArm64
        );
        assert_eq!(
            flavor_for(Os::Mac, HostArch::X64, &[], false),
            Flavor::MetalX64
        );
    }

    #[test]
    fn linux_picks_vulkan_only_with_a_gpu_and_a_loader() {
        let gpus = vec![nvidia()];
        assert_eq!(
            flavor_for(Os::Linux, HostArch::X64, &gpus, true),
            Flavor::VulkanX64
        );
        // No loader: the Vulkan build could not offload, so CPU is honest.
        assert_eq!(
            flavor_for(Os::Linux, HostArch::X64, &gpus, false),
            Flavor::CpuX64
        );
        // No GPU at all.
        assert_eq!(
            flavor_for(Os::Linux, HostArch::X64, &[], true),
            Flavor::CpuX64
        );
        // arm64 Linux (Raspberry Pi 5, ARM servers).
        assert_eq!(
            flavor_for(Os::Linux, HostArch::Aarch64, &gpus, true),
            Flavor::VulkanArm64
        );
        assert_eq!(
            flavor_for(Os::Linux, HostArch::Aarch64, &[], false),
            Flavor::CpuArm64
        );
    }

    #[test]
    fn windows_picks_vulkan_when_a_gpu_is_there() {
        let gpus = vec![nvidia()];
        assert_eq!(
            flavor_for(Os::Windows, HostArch::X64, &gpus, true),
            Flavor::VulkanWinX64
        );
        assert_eq!(
            flavor_for(Os::Windows, HostArch::X64, &[], true),
            Flavor::CpuWinX64
        );
        assert_eq!(
            flavor_for(Os::Windows, HostArch::Aarch64, &gpus, true),
            Flavor::VulkanWinArm64
        );
        assert_eq!(
            flavor_for(Os::Windows, HostArch::Aarch64, &[], false),
            Flavor::CpuWinArm64
        );
    }

    #[test]
    fn every_flavor_has_a_unique_key_and_backend() {
        for (index, flavor) in FLAVORS.iter().enumerate() {
            assert_eq!(Flavor::from_key(flavor.key()), Some(*flavor));
            assert!(
                !FLAVORS[..index]
                    .iter()
                    .any(|other| other.key() == flavor.key()),
                "duplicate flavor key {}",
                flavor.key()
            );
            assert!(!flavor.backend().is_empty());
        }
        assert_eq!(FLAVORS.len(), 10);
    }

    #[test]
    fn nvidia_smi_output_parses_into_devices() {
        let gpus = parse_nvidia_smi("NVIDIA GeForce RTX 4070, 12282\nNVIDIA RTX A4000, 16376\n");
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].name, "NVIDIA GeForce RTX 4070");
        assert_eq!(gpus[0].vendor, Vendor::Nvidia);
        assert_eq!(gpus[0].vram_bytes, Some(12282 * 1024 * 1024));
        // A driver error line is not a device.
        assert!(parse_nvidia_smi("No devices were found\n").is_empty());
        assert!(parse_nvidia_smi("").is_empty());
    }

    #[test]
    fn drm_vendor_ids_map_to_vendors() {
        assert_eq!(parse_drm_vendor("0x10de\n"), Some(Vendor::Nvidia));
        assert_eq!(parse_drm_vendor("0x1002"), Some(Vendor::Amd));
        assert_eq!(parse_drm_vendor("0x8086"), Some(Vendor::Intel));
        assert_eq!(parse_drm_vendor("0x1234"), None);
    }

    #[test]
    fn windows_wmi_output_parses_into_devices() {
        let gpus =
            parse_windows_gpus("NVIDIA GeForce RTX 4070|4293918720\nIntel(R) UHD Graphics 770|0\n");
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].vendor, Vendor::Nvidia);
        assert_eq!(gpus[0].vram_bytes, Some(4293918720));
        // AdapterRAM is 0 (or bogus) for most modern cards: unknown, not zero.
        assert_eq!(gpus[1].vendor, Vendor::Intel);
        assert_eq!(gpus[1].vram_bytes, None);
    }

    #[test]
    fn the_device_list_drops_the_blas_noise() {
        let devices =
            parse_device_list("MTL0: Apple M2 (12124 MiB, 12123 MiB free)\nBLAS: Accelerate\n");
        assert_eq!(devices, vec!["MTL0: Apple M2 (12124 MiB, 12123 MiB free)"]);
    }

    #[test]
    fn the_summary_names_the_device_and_the_backend() {
        let detection = Detection {
            gpus: vec![nvidia()],
            flavor: Flavor::VulkanX64,
            vulkan: true,
        };
        assert_eq!(detection.summary(), "NVIDIA GeForce RTX 4070 (Vulkan)");
        assert_eq!(detection.vram_bytes(), Some(12 * 1024 * 1024 * 1024));
        let cpu = Detection {
            gpus: vec![nvidia()],
            flavor: Flavor::CpuX64,
            vulkan: false,
        };
        assert!(cpu.summary().contains("CPU build"));
        let none = Detection {
            gpus: Vec::new(),
            flavor: Flavor::CpuX64,
            vulkan: false,
        };
        assert!(none.summary().contains("no GPU"));
    }

    #[test]
    fn the_real_probe_answers_on_this_machine() {
        // The probe never fails and always yields a flavor this host can run.
        let detection = detect();
        assert!(FLAVORS.contains(&detection.flavor));
        if cfg!(target_os = "macos") {
            assert_eq!(detection.flavor.backend(), "Metal");
            assert!(detection.gpu_name().is_some());
        }
    }
}
