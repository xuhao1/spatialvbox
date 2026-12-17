//! `GpuTransport`: how guest applications reach the GPU. A four-rung ladder, as a pure plan.
//!
//! | Rung | Guest Vulkan driver | Status on a proot guest |
//! | :--- | :--- | :--- |
//! | L1 | Mesa Turnip on `/dev/kgsl-3d0` | default; OpenGL through Zink |
//! | L2 | Wrapper ICD forwarding to the vendor (bionic) Adreno driver | needs a wrapper ICD in the guest |
//! | L3 | Venus / gfxstream (serialised to a host render server) | seam for the Stage 3 VM backends |
//! | L4 | lavapipe / llvmpipe (CPU) | always-available safe fallback |
//!
//! The plan takes the requested rung, what is installed in the guest and the results of the
//! per-rung probe (`vulkaninfo` run with that rung's environment), and returns the rung in
//! effect and the environment every guest process gets. A rung that is not installed or whose
//! probe failed is skipped downwards; L4 needs nothing and ends every search.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Where tools/stage2/install-turnip.sh puts the Turnip build for the guest.
pub const TURNIP_ICD: &str = "/opt/svbox/turnip/freedreno_icd.aarch64.json";
/// Where a Vulkan wrapper ICD is expected, if one is installed.
pub const WRAPPER_ICD: &str = "/opt/svbox/wrapper/wrapper_icd.aarch64.json";
/// Mesa's Venus and lavapipe ICDs as packaged by Ubuntu 24.04 (`mesa-vulkan-drivers`).
pub const VENUS_ICD: &str = "/usr/share/vulkan/icd.d/virtio_icd.json";
pub const LAVAPIPE_ICD: &str = "/usr/share/vulkan/icd.d/lvp_icd.json";
/// Socket a Venus render server would listen on (vtest protocol), inside the guest.
pub const VENUS_SOCKET: &str = "/run/svbox/vtest.sock";
pub const KGSL_NODE: &str = "/dev/kgsl-3d0";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
pub enum GpuTier {
    #[default]
    L1,
    L2,
    L3,
    L4,
}

impl GpuTier {
    pub const LADDER: [GpuTier; 4] = [GpuTier::L1, GpuTier::L2, GpuTier::L3, GpuTier::L4];

    pub fn label(self) -> &'static str {
        match self {
            GpuTier::L1 => "L1",
            GpuTier::L2 => "L2",
            GpuTier::L3 => "L3",
            GpuTier::L4 => "L4",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            GpuTier::L1 => "Mesa Turnip (KGSL) + Zink",
            GpuTier::L2 => "Vulkan Wrapper -> vendor Adreno driver",
            GpuTier::L3 => "Venus / gfxstream",
            GpuTier::L4 => "llvmpipe / lavapipe (CPU)",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GpuConfig {
    /// The rung the user asked for.
    pub tier: GpuTier,
    /// Step down automatically when the requested rung is unavailable or fails its probe.
    pub auto_fallback: bool,
    /// `TU_DEBUG=sysmem`: Turnip renders without tiling (GMEM). Slower, sidesteps tiling bugs.
    pub tu_sysmem: bool,
}

impl Default for GpuConfig {
    fn default() -> Self {
        GpuConfig { tier: GpuTier::L1, auto_fallback: true, tu_sysmem: false }
    }
}

/// Result of running `vulkaninfo --summary` with one rung's environment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Probe {
    pub ok: bool,
    pub device: String,
    pub api_version: String,
    pub driver: String,
    pub detail: String,
    pub t_ms: u64,
}

/// What the guest has installed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct GpuFacts {
    pub kgsl_node: bool,
    pub turnip_icd: bool,
    pub wrapper_icd: bool,
    pub venus_icd: bool,
    pub venus_server: bool,
    pub lavapipe_icd: bool,
    pub probes: BTreeMap<GpuTier, Probe>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Rung {
    pub tier: GpuTier,
    pub title: &'static str,
    pub available: bool,
    /// Why the rung cannot be used (empty when available).
    pub reason: String,
    pub probe: Option<Probe>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GpuPlan {
    pub requested: GpuTier,
    pub effective: GpuTier,
    /// True when the effective rung differs from the requested one.
    pub fell_back: bool,
    pub env: BTreeMap<String, String>,
    pub ladder: Vec<Rung>,
    pub notes: Vec<String>,
}

fn unavailable(tier: GpuTier, facts: &GpuFacts) -> Option<String> {
    let installed = match tier {
        GpuTier::L1 if !facts.kgsl_node => Some(format!("{KGSL_NODE} is not visible in the guest")),
        GpuTier::L1 if !facts.turnip_icd => Some(format!("Turnip is not installed in the guest ({TURNIP_ICD}); run tools/stage2/install-turnip.sh")),
        GpuTier::L2 if !facts.wrapper_icd => Some(format!(
            "no Vulkan wrapper ICD in the guest ({WRAPPER_ICD}): the vendor driver is a bionic library and a glibc guest cannot load it without a wrapper"
        )),
        GpuTier::L3 if !facts.venus_icd => Some(format!("Mesa's Venus ICD is not installed ({VENUS_ICD})")),
        GpuTier::L3 if !facts.venus_server => {
            Some(format!("no Venus render server is listening on {VENUS_SOCKET}: this rung is the seam for the Stage 3 VM backends"))
        }
        _ => None,
    };
    installed.or_else(|| {
        facts.probes.get(&tier).filter(|probe| !probe.ok).map(|probe| format!("probe failed: {}", probe.detail))
    })
}

fn env_for(tier: GpuTier, config: &GpuConfig) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let mut set = |key: &str, value: &str| {
        env.insert(key.to_string(), value.to_string());
    };
    set("SVBOX_GPU_TIER", tier.label());
    let icd = match tier {
        GpuTier::L1 => TURNIP_ICD,
        GpuTier::L2 => WRAPPER_ICD,
        GpuTier::L3 => VENUS_ICD,
        GpuTier::L4 => LAVAPIPE_ICD,
    };
    // Both spellings: VK_DRIVER_FILES is the current loader variable, VK_ICD_FILENAMES the one
    // older loaders and tools still read.
    set("VK_DRIVER_FILES", icd);
    set("VK_ICD_FILENAMES", icd);
    if tier == GpuTier::L4 {
        set("LIBGL_ALWAYS_SOFTWARE", "1");
        set("GALLIUM_DRIVER", "llvmpipe");
    } else {
        // OpenGL goes through Zink onto whichever Vulkan driver the rung selected.
        set("MESA_LOADER_DRIVER_OVERRIDE", "zink");
        set("GALLIUM_DRIVER", "zink");
        // The embedded X server has no DRI3: let Zink's window system layer run without it and
        // present through the X protocol (measured on the device with Mesa 25.2).
        set("LIBGL_KOPPER_DRI2", "1");
        set("MESA_VK_WSI_DEBUG", "sw");
    }
    if tier == GpuTier::L1 && config.tu_sysmem {
        set("TU_DEBUG", "sysmem");
    }
    if tier == GpuTier::L3 {
        set("VN_DEBUG", "vtest");
        set("VTEST_SOCKET_NAME", VENUS_SOCKET);
    }
    env
}

pub fn plan(config: &GpuConfig, facts: &GpuFacts) -> GpuPlan {
    let ladder: Vec<Rung> = GpuTier::LADDER
        .into_iter()
        .map(|tier| {
            let reason = unavailable(tier, facts).unwrap_or_default();
            Rung { tier, title: tier.title(), available: reason.is_empty(), reason, probe: facts.probes.get(&tier).cloned() }
        })
        .collect();
    let usable = |tier: GpuTier| ladder.iter().any(|rung| rung.tier == tier && rung.available);
    let mut notes = Vec::new();
    let effective = if usable(config.tier) {
        config.tier
    } else if config.auto_fallback {
        // Step down the ladder from the requested rung; L4 is always usable unless its own
        // probe failed, and even then it is the last resort.
        let lower = GpuTier::LADDER.into_iter().filter(|tier| *tier > config.tier).find(|tier| usable(*tier)).unwrap_or(GpuTier::L4);
        let reason = ladder.iter().find(|rung| rung.tier == config.tier).map(|rung| rung.reason.clone()).unwrap_or_default();
        notes.push(format!("{} is unavailable ({reason}); using {} instead.", config.tier.label(), lower.label()));
        lower
    } else {
        let reason = ladder.iter().find(|rung| rung.tier == config.tier).map(|rung| rung.reason.clone()).unwrap_or_default();
        notes.push(format!("{} is selected but unavailable ({reason}); automatic fallback is off, graphics programs will fail.", config.tier.label()));
        config.tier
    };
    if effective == GpuTier::L1 && config.tu_sysmem {
        notes.push("TU_DEBUG=sysmem is on: Turnip renders without tiling.".into());
    }
    GpuPlan { requested: config.tier, effective, fell_back: effective != config.tier, env: env_for(effective, config), ladder, notes }
}

/// The environment a probe of `tier` runs with (independent of what is currently in effect).
pub fn probe_env(tier: GpuTier, config: &GpuConfig) -> BTreeMap<String, String> {
    env_for(tier, config)
}

/// Shell command that probes one rung. `timeout` guards against a driver that hangs.
pub fn probe_script() -> &'static str {
    "command -v vulkaninfo >/dev/null 2>&1 || { echo 'vulkaninfo is not installed (apt install vulkan-tools)'; exit 127; }\n\
     timeout 20 vulkaninfo --summary 2>&1"
}

/// Reads the first device of a `vulkaninfo --summary` report.
pub fn parse_probe(exit: Option<i32>, output: &str, now_ms: u64) -> Probe {
    let field = |name: &str| {
        output.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == name).then(|| value.trim().to_string())
        })
    };
    let device = field("deviceName").unwrap_or_default();
    let api_version = field("apiVersion").unwrap_or_default();
    let driver = [field("driverName"), field("driverInfo")].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let ok = exit == Some(0) && !device.is_empty();
    let detail = if ok {
        format!("{device}, Vulkan {api_version}")
    } else {
        // The loader's own explanation is the most useful line.
        let line = output
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with("ERROR at"))
            .unwrap_or("no output")
            .chars()
            .take(220)
            .collect::<String>();
        match exit {
            Some(124) => "vulkaninfo timed out".to_string(),
            _ => line,
        }
    };
    Probe { ok, device, api_version, driver, detail, t_ms: now_ms }
}

/// `/etc/profile.d` script giving login shells the same graphics environment as the desktop.
pub fn profile_script(plan: &GpuPlan, display: Option<&BTreeMap<String, String>>) -> String {
    let mut script = String::from("# Managed by SpatialVBox (GpuTransport and display); edits are overwritten.\n");
    script.push_str("unset VK_DRIVER_FILES VK_ICD_FILENAMES MESA_LOADER_DRIVER_OVERRIDE GALLIUM_DRIVER LIBGL_KOPPER_DRI2 MESA_VK_WSI_DEBUG LIBGL_ALWAYS_SOFTWARE TU_DEBUG VN_DEBUG VTEST_SOCKET_NAME\n");
    for (key, value) in plan.env.iter().chain(display.into_iter().flatten()) {
        script.push_str(&format!("export {key}='{}'\n", value.replace('\'', "'\\''")));
    }
    script
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As captured on the headset inside the Ubuntu guest with the Turnip ICD selected.
    const TURNIP_SUMMARY: &str = "\
Devices:
========
GPU0:
\tapiVersion         = 1.4.368
\tdriverVersion      = 26.99.99
\tvendorID           = 0x5143
\tdeviceID           = 0x44050a31
\tdeviceType         = PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU
\tdeviceName         = Turnip Adreno (TM) 840
\tdriverID           = DRIVER_ID_MESA_TURNIP
\tdriverName         = turnip Mesa driver
\tdriverInfo         = Mesa 27.0.0-devel
\tconformanceVersion = 1.4.6.1
";

    const MISSING_DRIVER: &str = "\
ERROR: [Loader Message] Code 0 : libxcb-keysyms.so.1: cannot open shared object file: No such file or directory
ERROR: [Loader Message] Code 0 : vkCreateInstance: Found no drivers!
Cannot create Vulkan instance.
This problem is often caused by a faulty installation of the Vulkan driver or attempting to use a GPU that does not support Vulkan.
ERROR at ./vulkaninfo/./vulkaninfo.h:458:vkCreateInstance failed with ERROR_INCOMPATIBLE_DRIVER
";

    fn stage2_guest() -> GpuFacts {
        // Ubuntu 24.04 guest after tools/stage2 provisioning: Turnip built for glibc, Mesa's own
        // ICDs present, no wrapper, no Venus render server.
        GpuFacts { kgsl_node: true, turnip_icd: true, wrapper_icd: false, venus_icd: true, venus_server: false, lavapipe_icd: true, probes: BTreeMap::new() }
    }

    #[test]
    fn defaults_start_on_turnip_with_fallback_enabled() {
        let config = GpuConfig::default();
        assert_eq!((config.tier, config.auto_fallback, config.tu_sysmem), (GpuTier::L1, true, false));
        let plan = plan(&config, &stage2_guest());
        assert_eq!((plan.requested, plan.effective, plan.fell_back), (GpuTier::L1, GpuTier::L1, false));
        assert!(plan.notes.is_empty());
    }

    #[test]
    fn l1_environment_selects_turnip_and_zink_without_dri3() {
        let plan = plan(&GpuConfig::default(), &stage2_guest());
        let env = |key: &str| plan.env.get(key).map(String::as_str);
        assert_eq!(env("VK_ICD_FILENAMES"), Some(TURNIP_ICD));
        assert_eq!(env("VK_DRIVER_FILES"), Some(TURNIP_ICD));
        assert_eq!(env("MESA_LOADER_DRIVER_OVERRIDE"), Some("zink"));
        assert_eq!(env("GALLIUM_DRIVER"), Some("zink"));
        assert_eq!(env("LIBGL_KOPPER_DRI2"), Some("1"));
        assert_eq!(env("MESA_VK_WSI_DEBUG"), Some("sw"));
        assert_eq!(env("SVBOX_GPU_TIER"), Some("L1"));
        assert_eq!(env("TU_DEBUG"), None);
        assert_eq!(env("LIBGL_ALWAYS_SOFTWARE"), None);
    }

    #[test]
    fn sysmem_toggle_only_applies_to_turnip() {
        let sysmem = GpuConfig { tu_sysmem: true, ..GpuConfig::default() };
        let l1 = plan(&sysmem, &stage2_guest());
        assert_eq!(l1.env.get("TU_DEBUG").map(String::as_str), Some("sysmem"));
        assert!(l1.notes.iter().any(|note| note.contains("sysmem")));
        let l4 = plan(&GpuConfig { tier: GpuTier::L4, ..sysmem }, &stage2_guest());
        assert_eq!(l4.env.get("TU_DEBUG"), None);
    }

    #[test]
    fn l4_is_pure_software() {
        let plan = plan(&GpuConfig { tier: GpuTier::L4, ..GpuConfig::default() }, &stage2_guest());
        assert_eq!((plan.effective, plan.fell_back), (GpuTier::L4, false));
        let env = |key: &str| plan.env.get(key).map(String::as_str);
        assert_eq!(env("VK_ICD_FILENAMES"), Some(LAVAPIPE_ICD));
        assert_eq!(env("LIBGL_ALWAYS_SOFTWARE"), Some("1"));
        assert_eq!(env("GALLIUM_DRIVER"), Some("llvmpipe"));
        assert_eq!(env("MESA_LOADER_DRIVER_OVERRIDE"), None);
        assert_eq!(env("MESA_VK_WSI_DEBUG"), None);
    }

    #[test]
    fn requesting_l2_without_a_wrapper_falls_through_to_l4() {
        // L2 has no wrapper, L3 has no render server: the first usable rung below is L4.
        let plan = plan(&GpuConfig { tier: GpuTier::L2, ..GpuConfig::default() }, &stage2_guest());
        assert_eq!((plan.requested, plan.effective, plan.fell_back), (GpuTier::L2, GpuTier::L4, true));
        assert!(plan.notes[0].contains("L2 is unavailable") && plan.notes[0].contains("using L4"));
        assert_eq!(plan.env.get("SVBOX_GPU_TIER").map(String::as_str), Some("L4"));
        let rung = |tier: GpuTier| plan.ladder.iter().find(|rung| rung.tier == tier).unwrap();
        assert!(rung(GpuTier::L1).available);
        assert!(rung(GpuTier::L2).reason.contains("wrapper"));
        assert!(rung(GpuTier::L3).reason.contains("render server"));
        assert!(rung(GpuTier::L4).available);
    }

    #[test]
    fn fallback_never_climbs_above_the_requested_rung() {
        // The user picked the software rung on purpose: a working Turnip must not override it.
        let plan = plan(&GpuConfig { tier: GpuTier::L4, ..GpuConfig::default() }, &stage2_guest());
        assert_eq!(plan.effective, GpuTier::L4);
        // And a request for L3 skips L1 even though L1 works.
        let plan = super::plan(&GpuConfig { tier: GpuTier::L3, ..GpuConfig::default() }, &stage2_guest());
        assert_eq!(plan.effective, GpuTier::L4);
    }

    #[test]
    fn a_failed_turnip_probe_triggers_automatic_fallback() {
        let mut facts = stage2_guest();
        facts.probes.insert(GpuTier::L1, parse_probe(Some(1), MISSING_DRIVER, 5));
        let plan = plan(&GpuConfig::default(), &facts);
        assert_eq!((plan.effective, plan.fell_back), (GpuTier::L4, true));
        assert!(plan.ladder[0].reason.starts_with("probe failed"));
        assert!(plan.notes[0].contains("probe failed"));

        // With a wrapper installed and probing fine, L2 is the fallback, as the ladder intends.
        facts.wrapper_icd = true;
        facts.probes.insert(GpuTier::L2, Probe { ok: true, device: "Adreno (TM) 840".into(), ..Probe::default() });
        assert_eq!(super::plan(&GpuConfig::default(), &facts).effective, GpuTier::L2);
    }

    #[test]
    fn without_auto_fallback_the_request_stands_and_is_flagged() {
        let config = GpuConfig { tier: GpuTier::L2, auto_fallback: false, tu_sysmem: false };
        let plan = plan(&config, &stage2_guest());
        assert_eq!((plan.effective, plan.fell_back), (GpuTier::L2, false));
        assert!(plan.notes[0].contains("automatic fallback is off"));
        assert_eq!(plan.env.get("VK_ICD_FILENAMES").map(String::as_str), Some(WRAPPER_ICD));
    }

    #[test]
    fn a_guest_without_turnip_or_kgsl_explains_why() {
        let mut facts = stage2_guest();
        facts.turnip_icd = false;
        let no_turnip = plan(&GpuConfig::default(), &facts);
        assert!(no_turnip.ladder[0].reason.contains("install-turnip.sh"));
        facts.kgsl_node = false;
        let no_kgsl = plan(&GpuConfig::default(), &facts);
        assert!(no_kgsl.ladder[0].reason.contains(KGSL_NODE));
        assert_eq!(no_kgsl.effective, GpuTier::L4);
    }

    #[test]
    fn venus_environment_points_at_the_vtest_socket() {
        let mut facts = stage2_guest();
        facts.venus_server = true;
        let plan = plan(&GpuConfig { tier: GpuTier::L3, ..GpuConfig::default() }, &facts);
        assert_eq!(plan.effective, GpuTier::L3);
        assert_eq!(plan.env.get("VN_DEBUG").map(String::as_str), Some("vtest"));
        assert_eq!(plan.env.get("VTEST_SOCKET_NAME").map(String::as_str), Some(VENUS_SOCKET));
        assert_eq!(plan.env.get("VK_ICD_FILENAMES").map(String::as_str), Some(VENUS_ICD));
    }

    #[test]
    fn probe_parsing_reads_the_device_or_the_loader_error() {
        let ok = parse_probe(Some(0), TURNIP_SUMMARY, 42);
        assert!(ok.ok);
        assert_eq!(ok.device, "Turnip Adreno (TM) 840");
        assert_eq!(ok.api_version, "1.4.368");
        assert_eq!(ok.driver, "turnip Mesa driver Mesa 27.0.0-devel");
        assert_eq!(ok.detail, "Turnip Adreno (TM) 840, Vulkan 1.4.368");
        assert_eq!(ok.t_ms, 42);

        let failed = parse_probe(Some(1), MISSING_DRIVER, 0);
        assert!(!failed.ok);
        assert!(failed.detail.contains("faulty installation"), "{}", failed.detail);

        assert_eq!(parse_probe(Some(124), "", 0).detail, "vulkaninfo timed out");
        assert_eq!(parse_probe(None, "", 0).detail, "no output");
        // A zero exit without a device is still a failure.
        assert!(!parse_probe(Some(0), "Instance Extensions: count = 0\n", 0).ok);
    }

    #[test]
    fn profile_script_resets_stale_variables_first() {
        let l4 = plan(&GpuConfig { tier: GpuTier::L4, ..GpuConfig::default() }, &stage2_guest());
        let display = BTreeMap::from([("DISPLAY".to_string(), ":0".to_string())]);
        let script = profile_script(&l4, Some(&display));
        let unset = script.find("unset VK_DRIVER_FILES").unwrap();
        let export = script.find("export LIBGL_ALWAYS_SOFTWARE='1'").unwrap();
        assert!(unset < export);
        assert!(script.contains("MESA_LOADER_DRIVER_OVERRIDE"), "a shell that had L1 must lose its Zink override");
        assert!(script.contains("export DISPLAY=':0'"));
        assert!(!script.contains("export MESA_LOADER_DRIVER_OVERRIDE"));
    }

    #[test]
    fn tiers_serialise_by_label() {
        assert_eq!(serde_json::to_string(&GpuTier::L3).unwrap(), "\"L3\"");
        assert_eq!(serde_json::from_str::<GpuTier>("\"L2\"").unwrap(), GpuTier::L2);
        let config: GpuConfig = serde_json::from_str(r#"{"tier":"L4"}"#).unwrap();
        assert_eq!((config.tier, config.auto_fallback), (GpuTier::L4, true));
        let facts = GpuFacts { probes: BTreeMap::from([(GpuTier::L1, Probe::default())]), ..GpuFacts::default() };
        assert!(serde_json::to_string(&facts).unwrap().contains("\"L1\""));
    }
}
