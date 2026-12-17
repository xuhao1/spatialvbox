//! AVF OTA capability observer.
//!
//! SpatialVBox runs its guest under proot because this headset does not let an ordinary app
//! start a virtual machine. That is a property of the ROM, and a system update can change it:
//! Android 16 has the Android Virtualization Framework, non-protected and custom VMs, and a
//! Linux Terminal app built on them. This module watches for that day.
//!
//! Facts come from two places: the Android glue reports what only a JVM can ask (system
//! features, `VirtualMachineManager`, permissions, packages), and the daemon looks at the
//! device nodes and system properties itself. [`assess`] turns the facts into a verdict, and
//! [`observe`] compares it with what was seen on the previous build, so the control panel can
//! say "the update you just installed unlocked X".
//!
//! Everything here is read-only and needs no permission.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const FEATURE_VIRTUALIZATION_FRAMEWORK: &str = "android.software.virtualization_framework";
pub const PERMISSION_MANAGE_VM: &str = "android.permission.MANAGE_VIRTUAL_MACHINE";
pub const PERMISSION_CUSTOM_VM: &str = "android.permission.USE_CUSTOM_VIRTUAL_MACHINE";
pub const TERMINAL_PACKAGE: &str = "com.android.virtualization.terminal";
/// `VirtualMachineManager.CAPABILITY_PROTECTED_VM` / `CAPABILITY_NON_PROTECTED_VM`.
pub const CAPABILITY_PROTECTED_VM: i32 = 1;
pub const CAPABILITY_NON_PROTECTED_VM: i32 = 2;

/// System properties the daemon reads.
pub const PROPERTIES: [&str; 12] = [
    "ro.boot.hypervisor.version",
    "ro.boot.hypervisor.vm.supported",
    "ro.boot.hypervisor.protected_vm.supported",
    "ro.boot.hypervisor.vm_id.supported",
    "init.svc.virtualizationservice",
    "init.svc.vmnic",
    "ro.build.version.sdk",
    "ro.build.version.release",
    "ro.build.version.incremental",
    "ro.build.fingerprint",
    "ro.build.version.security_patch",
    "hypervisor.pvmfw.path",
];

/// One permission as the package manager describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PermissionFact {
    /// The permission is declared on this ROM at all.
    pub declared: bool,
    /// This app holds it.
    pub granted: bool,
    /// `signature|privileged|development` and the like, as text.
    pub protection: String,
}

/// What the Android glue found out (see `AvfFacts.kt`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AndroidFacts {
    pub reported: bool,
    pub sdk_int: u32,
    pub feature_virtualization_framework: bool,
    /// `android.system.virtualmachine.VirtualMachineManager` can be loaded.
    pub vmm_class: bool,
    /// `getSystemService(VirtualMachineManager.class)` returned a manager.
    pub vmm_service: bool,
    /// `VirtualMachineManager.getCapabilities()`, when it could be called.
    pub capabilities: Option<i32>,
    /// Why the manager or its capabilities could not be read.
    pub vmm_error: String,
    pub manage_vm: PermissionFact,
    pub custom_vm: PermissionFact,
    /// The `com.android.virt` APEX is installed.
    pub virt_apex: bool,
    pub virt_apex_version: String,
    pub terminal_installed: bool,
    pub terminal_enabled: bool,
    pub terminal_launchable: bool,
}

/// What the daemon sees from inside the app sandbox.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostFacts {
    /// Device nodes: `present`, `absent`, or `present (open: <error>)`.
    pub nodes: BTreeMap<String, String>,
    /// Files and directories of the virtualization stack that exist.
    pub paths: BTreeMap<String, bool>,
    pub properties: BTreeMap<String, String>,
}

impl HostFacts {
    pub fn property(&self, name: &str) -> &str {
        self.properties.get(name).map(String::as_str).unwrap_or("")
    }

    fn node_present(&self, name: &str) -> bool {
        self.nodes.get(name).map(|state| state.starts_with("present")).unwrap_or(false)
    }
}

/// Reads the device nodes, paths and properties. Opens nodes read-only and closes them again.
pub fn probe_host(getprop: &dyn Fn(&str) -> String) -> HostFacts {
    let mut facts = HostFacts::default();
    for node in ["/dev/kvm", "/dev/gunyah", "/dev/vhost-vsock", "/dev/vsock"] {
        // `exists()` would report a node the sandbox may not even stat as missing.
        let state = match std::fs::symlink_metadata(node) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => "absent".to_string(),
            Err(error) => format!("present (hidden from apps: {})", error.kind()),
            Ok(_) => match std::fs::OpenOptions::new().read(true).open(node) {
                Ok(_) => "present (openable)".to_string(),
                Err(error) => format!("present (open: {})", error.kind()),
            },
        };
        facts.nodes.insert(node.to_string(), state);
    }
    for path in ["/apex/com.android.virt", "/apex/com.android.virt/bin/crosvm", "/apex/com.android.virt/bin/virtmgr", "/apex/com.android.virt/bin/vm", "/system/bin/crosvm", "/sys/hypervisor"] {
        facts.paths.insert(path.to_string(), Path::new(path).exists());
    }
    for name in PROPERTIES {
        facts.properties.insert(name.to_string(), getprop(name));
    }
    facts
}

/// Runs `/system/bin/getprop <name>`.
pub fn getprop(name: &str) -> String {
    std::process::Command::new("/system/bin/getprop")
        .arg(name)
        .stdin(std::process::Stdio::null())
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_default()
}

/// How far this device is from running a guest in a virtual machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Level {
    /// No hypervisor is advertised at all.
    NoHypervisor,
    /// A hypervisor boots with the device, but the framework that lets apps use it is missing.
    HypervisorOnly,
    /// The framework is there, but apps like this one may not create any VM.
    FrameworkLocked,
    /// Protected VMs only (Microdroid payloads signed for it): not a general-purpose guest.
    ProtectedOnly,
    /// Non-protected VMs can be created; a custom OS image still needs a privileged permission.
    NonProtectedAvailable,
    /// This app may boot its own OS image in a VM: `AvfVmBackend` can replace proot.
    CustomVmReady,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::NoHypervisor => "No hypervisor",
            Level::HypervisorOnly => "Hypervisor only",
            Level::FrameworkLocked => "Framework locked",
            Level::ProtectedOnly => "Protected VMs only",
            Level::NonProtectedAvailable => "Non-protected VMs",
            Level::CustomVmReady => "Custom VM ready",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Assessment {
    pub level: Level,
    pub label: &'static str,
    /// `AvfVmBackend` could be used by this app on this build.
    pub backend_unlocked: bool,
    /// `gunyah`, `kvm`, or empty.
    pub hypervisor: String,
    pub protected_vm: Option<bool>,
    pub non_protected_vm: Option<bool>,
    /// Android 16's Linux Terminal (Debian in a VM) is installed and can be started.
    pub linux_terminal: &'static str,
    /// The Microdroid / payload stack (`com.android.virt` APEX) is installed.
    pub microdroid_stack: bool,
    /// What the verdict rests on, in reading order.
    pub findings: Vec<String>,
    /// What would have to change for the next level.
    pub blockers: Vec<String>,
}

/// How a permission that is not granted could be obtained, from its protection level.
fn grant_path(permission: &PermissionFact) -> String {
    if !permission.declared {
        return "this ROM does not declare it".into();
    }
    let protection = if permission.protection.is_empty() { "protection unknown" } else { &permission.protection };
    if permission.protection.split('|').any(|flag| flag == "development") {
        format!("{protection}: a developer can grant it with `adb shell pm grant`; users need the ROM to grant it")
    } else {
        format!("{protection}: only the ROM or a system signature can grant it")
    }
}

fn flag(value: &str) -> Option<bool> {
    match value {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

pub fn assess(android: &AndroidFacts, host: &HostFacts) -> Assessment {
    let mut findings = Vec::new();
    let mut blockers = Vec::new();
    let hypervisor = host.property("ro.boot.hypervisor.version").to_string();
    let has_kvm = host.node_present("/dev/kvm");
    let has_gunyah = host.node_present("/dev/gunyah");
    let hypervisor_present = !hypervisor.is_empty() || has_kvm || has_gunyah;
    if hypervisor.is_empty() {
        findings.push("ro.boot.hypervisor.version is not set".to_string());
    } else {
        findings.push(format!("the device boots with the {hypervisor} hypervisor"));
    }
    for node in ["/dev/kvm", "/dev/gunyah", "/dev/vhost-vsock"] {
        if let Some(state) = host.nodes.get(node) {
            findings.push(format!("{node}: {state}"));
        }
    }
    let prop_protected = flag(host.property("ro.boot.hypervisor.protected_vm.supported"));
    let prop_non_protected = flag(host.property("ro.boot.hypervisor.vm.supported"));
    if let Some(value) = prop_protected {
        findings.push(format!("ro.boot.hypervisor.protected_vm.supported = {value}"));
    }
    if let Some(value) = prop_non_protected {
        findings.push(format!("ro.boot.hypervisor.vm.supported = {value}"));
    }

    let apex = android.virt_apex || host.paths.get("/apex/com.android.virt").copied().unwrap_or(false);
    let service = host.property("init.svc.virtualizationservice");
    if apex {
        findings.push(format!("com.android.virt APEX is installed{}", if android.virt_apex_version.is_empty() { String::new() } else { format!(" (version {})", android.virt_apex_version) }));
    } else {
        findings.push("com.android.virt APEX is not installed".to_string());
    }
    if !service.is_empty() {
        findings.push(format!("virtualizationservice is {service} (it is started on demand)"));
    }
    if android.reported {
        findings.push(format!("FEATURE_VIRTUALIZATION_FRAMEWORK is {}", if android.feature_virtualization_framework { "declared" } else { "not declared" }));
        match (android.vmm_service, android.capabilities) {
            (true, Some(capabilities)) => findings.push(format!(
                "VirtualMachineManager reports capabilities {capabilities:#x} (protected: {}, non-protected: {})",
                capabilities & CAPABILITY_PROTECTED_VM != 0,
                capabilities & CAPABILITY_NON_PROTECTED_VM != 0
            )),
            (true, None) => findings.push(format!("VirtualMachineManager exists but its capabilities cannot be read: {}", android.vmm_error)),
            (false, _) => findings.push(format!("VirtualMachineManager is not available to this app{}", if android.vmm_error.is_empty() { String::new() } else { format!(": {}", android.vmm_error) })),
        }
        for (name, permission) in [(PERMISSION_MANAGE_VM, &android.manage_vm), (PERMISSION_CUSTOM_VM, &android.custom_vm)] {
            let short = name.rsplit('.').next().unwrap_or(name);
            findings.push(if !permission.declared {
                format!("{short} is not declared on this ROM")
            } else if permission.granted {
                format!("{short} is granted to this app")
            } else {
                format!("{short} is declared ({}) and not granted", if permission.protection.is_empty() { "protection unknown" } else { &permission.protection })
            });
        }
    } else {
        findings.push("Android framework facts have not been reported yet".to_string());
    }

    // What the framework says wins over boot properties: it is what an app can actually use.
    let protected_vm = android.capabilities.map(|c| c & CAPABILITY_PROTECTED_VM != 0).or(prop_protected);
    let non_protected_vm = android.capabilities.map(|c| c & CAPABILITY_NON_PROTECTED_VM != 0).or(prop_non_protected);
    let framework = android.feature_virtualization_framework && android.vmm_service;

    let level = if !hypervisor_present {
        blockers.push("the SoC firmware would have to boot a hypervisor (pKVM or Gunyah)".to_string());
        Level::NoHypervisor
    } else if !android.reported || !framework {
        if !android.feature_virtualization_framework {
            blockers.push("the ROM does not declare FEATURE_VIRTUALIZATION_FRAMEWORK".to_string());
        }
        if !android.vmm_service {
            blockers.push("VirtualMachineManager is not exposed to apps".to_string());
        }
        if !apex {
            blockers.push("the com.android.virt APEX is not shipped".to_string());
        }
        Level::HypervisorOnly
    } else if !android.manage_vm.granted {
        blockers.push(format!("MANAGE_VIRTUAL_MACHINE is not granted to this app ({})", grant_path(&android.manage_vm)));
        Level::FrameworkLocked
    } else if non_protected_vm != Some(true) {
        blockers.push("the hypervisor offers protected VMs only: a general-purpose Linux or Windows guest needs a non-protected VM".to_string());
        Level::ProtectedOnly
    } else if !android.custom_vm.granted {
        blockers.push(format!("USE_CUSTOM_VIRTUAL_MACHINE is not granted ({}): without it only Microdroid payloads can run, not an OS image of our own", grant_path(&android.custom_vm)));
        Level::NonProtectedAvailable
    } else {
        Level::CustomVmReady
    };

    let linux_terminal = if !android.reported {
        "unknown"
    } else if !android.terminal_installed {
        "not installed"
    } else if !android.terminal_enabled {
        "installed, disabled"
    } else if !android.terminal_launchable {
        "installed, no launcher entry"
    } else {
        "available"
    };
    Assessment {
        level,
        label: level.label(),
        backend_unlocked: level == Level::CustomVmReady,
        hypervisor,
        protected_vm,
        non_protected_vm,
        linux_terminal,
        microdroid_stack: apex,
        findings,
        blockers,
    }
}

/// What the observer saw on one build of the system.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub t_ms: u64,
    /// `ro.build.fingerprint` (falls back to the incremental version).
    pub build: String,
    pub security_patch: String,
    pub level: Level,
    pub linux_terminal: String,
    pub capabilities: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub t_ms: u64,
    pub from_build: String,
    pub to_build: String,
    pub from_level: Level,
    pub to_level: Level,
    /// The system was updated between the two observations.
    pub ota: bool,
    pub summary: String,
}

/// The observer's memory (`<root>/avf-observer.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    pub last: Option<Record>,
    /// Newest last, at most 20.
    pub changes: Vec<Change>,
    pub observations: u64,
}

impl History {
    pub fn load(path: &Path) -> History {
        std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(tmp, path)
    }
}

/// Records one observation. Returns the change it represents, if the capability level, the
/// Linux Terminal state or the reported capabilities differ from the previous observation.
pub fn observe(history: &mut History, assessment: &Assessment, android: &AndroidFacts, host: &HostFacts, t_ms: u64) -> Option<Change> {
    let fingerprint = host.property("ro.build.fingerprint");
    let build = if fingerprint.is_empty() { host.property("ro.build.version.incremental") } else { fingerprint }.to_string();
    let record = Record { t_ms, build, security_patch: host.property("ro.build.version.security_patch").to_string(), level: assessment.level, linux_terminal: assessment.linux_terminal.to_string(), capabilities: android.capabilities };
    history.observations += 1;
    let change = history.last.as_ref().and_then(|previous| {
        let differs = previous.level != record.level || previous.linux_terminal != record.linux_terminal || previous.capabilities != record.capabilities;
        differs.then(|| {
            let ota = previous.build != record.build;
            let direction = match record.level.cmp(&previous.level) {
                std::cmp::Ordering::Greater => "unlocked",
                std::cmp::Ordering::Less => "lost",
                std::cmp::Ordering::Equal => "changed",
            };
            Change {
                t_ms,
                from_build: previous.build.clone(),
                to_build: record.build.clone(),
                from_level: previous.level,
                to_level: record.level,
                ota,
                summary: format!(
                    "{} {direction}: {} -> {} (Linux Terminal: {} -> {})",
                    if ota { "A system update" } else { "A change without a system update" },
                    previous.level.label(),
                    record.level.label(),
                    previous.linux_terminal,
                    record.linux_terminal
                ),
            }
        })
    });
    if let Some(change) = &change {
        history.changes.push(change.clone());
        let excess = history.changes.len().saturating_sub(20);
        history.changes.drain(..excess);
    }
    history.last = Some(record);
    change
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The headset as measured on PUI 6.3.1: Gunyah boots, nothing is exposed to apps.
    fn headset_host() -> HostFacts {
        let mut host = HostFacts::default();
        host.nodes.insert("/dev/kvm".into(), "absent".into());
        host.nodes.insert("/dev/gunyah".into(), "present (open: permission denied)".into());
        host.properties.insert("ro.boot.hypervisor.version".into(), "gunyah".into());
        host.properties.insert("ro.boot.hypervisor.protected_vm.supported".into(), "true".into());
        host.properties.insert("init.svc.virtualizationservice".into(), "stopped".into());
        host.properties.insert("ro.build.fingerprint".into(), "PICO/swan/6.3.1".into());
        host.properties.insert("ro.build.version.security_patch".into(), "2026-11-01".into());
        host
    }

    fn framework(capabilities: i32) -> AndroidFacts {
        AndroidFacts {
            reported: true,
            sdk_int: 36,
            feature_virtualization_framework: true,
            vmm_class: true,
            vmm_service: true,
            capabilities: Some(capabilities),
            virt_apex: true,
            manage_vm: PermissionFact { declared: true, granted: false, protection: "signature|privileged|development".into() },
            custom_vm: PermissionFact { declared: true, granted: false, protection: "signature|privileged".into() },
            ..AndroidFacts::default()
        }
    }

    #[test]
    fn a_device_without_any_hypervisor() {
        let assessment = assess(&AndroidFacts { reported: true, ..AndroidFacts::default() }, &HostFacts::default());
        assert_eq!(assessment.level, Level::NoHypervisor);
        assert!(!assessment.backend_unlocked && assessment.hypervisor.is_empty());
        assert_eq!(assessment.linux_terminal, "not installed");
        assert!(assessment.blockers[0].contains("hypervisor"));
    }

    #[test]
    fn a_hypervisor_without_the_framework_is_not_usable_by_apps() {
        let android = AndroidFacts { reported: true, vmm_error: "ClassNotFoundException".into(), ..AndroidFacts::default() };
        let assessment = assess(&android, &headset_host());
        assert_eq!(assessment.level, Level::HypervisorOnly);
        assert_eq!(assessment.hypervisor, "gunyah");
        // The boot property is the only source for this while the framework is silent.
        assert_eq!(assessment.protected_vm, Some(true));
        assert_eq!(assessment.non_protected_vm, None);
        assert!(assessment.findings.iter().any(|line| line.contains("gunyah hypervisor")));
        assert!(assessment.findings.iter().any(|line| line.contains("/dev/gunyah: present")));
        assert!(assessment.blockers.iter().any(|line| line.contains("FEATURE_VIRTUALIZATION_FRAMEWORK")));
        assert!(assessment.blockers.iter().any(|line| line.contains("VirtualMachineManager")));
        // Before the glue has reported, the verdict is the same and says why it is provisional.
        let early = assess(&AndroidFacts::default(), &headset_host());
        assert_eq!(early.level, Level::HypervisorOnly);
        assert_eq!(early.linux_terminal, "unknown");
        assert!(early.findings.iter().any(|line| line.contains("not been reported")));
    }

    #[test]
    fn the_ladder_from_locked_framework_to_custom_vm() {
        let host = headset_host();
        // Framework present, permission withheld.
        let locked = assess(&framework(CAPABILITY_PROTECTED_VM | CAPABILITY_NON_PROTECTED_VM), &host);
        assert_eq!(locked.level, Level::FrameworkLocked);
        assert!(locked.blockers[0].contains("MANAGE_VIRTUAL_MACHINE") && locked.blockers[0].contains("signature|privileged|development"));
        // The `development` flag means adb can grant it; without the flag only the ROM can.
        assert!(locked.blockers[0].contains("adb shell pm grant"), "{}", locked.blockers[0]);
        assert!(grant_path(&PermissionFact { declared: true, granted: false, protection: "signature|privileged".into() }).contains("only the ROM"));
        assert!(grant_path(&PermissionFact::default()).contains("does not declare"));

        let mut android = framework(CAPABILITY_PROTECTED_VM);
        android.manage_vm.granted = true;
        let protected = assess(&android, &host);
        assert_eq!(protected.level, Level::ProtectedOnly);
        assert_eq!((protected.protected_vm, protected.non_protected_vm), (Some(true), Some(false)));

        android.capabilities = Some(CAPABILITY_PROTECTED_VM | CAPABILITY_NON_PROTECTED_VM);
        let non_protected = assess(&android, &host);
        assert_eq!(non_protected.level, Level::NonProtectedAvailable);
        assert!(!non_protected.backend_unlocked);
        assert!(non_protected.blockers[0].contains("USE_CUSTOM_VIRTUAL_MACHINE"));

        android.custom_vm.granted = true;
        let ready = assess(&android, &host);
        assert_eq!(ready.level, Level::CustomVmReady);
        assert!(ready.backend_unlocked && ready.blockers.is_empty());
        assert!(Level::CustomVmReady > Level::NonProtectedAvailable && Level::HypervisorOnly > Level::NoHypervisor);
    }

    #[test]
    fn the_framework_overrides_boot_properties() {
        // The bootloader says non-protected VMs are supported; the framework says they are not.
        let mut host = headset_host();
        host.properties.insert("ro.boot.hypervisor.vm.supported".into(), "true".into());
        let mut android = framework(CAPABILITY_PROTECTED_VM);
        android.manage_vm.granted = true;
        let assessment = assess(&android, &host);
        assert_eq!(assessment.non_protected_vm, Some(false));
        assert_eq!(assessment.level, Level::ProtectedOnly);
    }

    #[test]
    fn linux_terminal_states() {
        let host = headset_host();
        let mut android = framework(3);
        assert_eq!(assess(&android, &host).linux_terminal, "not installed");
        android.terminal_installed = true;
        assert_eq!(assess(&android, &host).linux_terminal, "installed, disabled");
        android.terminal_enabled = true;
        assert_eq!(assess(&android, &host).linux_terminal, "installed, no launcher entry");
        android.terminal_launchable = true;
        assert_eq!(assess(&android, &host).linux_terminal, "available");
    }

    #[test]
    fn an_update_that_unlocks_something_is_recorded_once() {
        let mut history = History::default();
        let mut host = headset_host();
        let before = AndroidFacts { reported: true, ..AndroidFacts::default() };
        let first = assess(&before, &host);
        assert_eq!(observe(&mut history, &first, &before, &host, 1_000), None, "the first observation has nothing to compare with");
        // Same build, same facts, another start of the app: nothing to report.
        assert_eq!(observe(&mut history, &first, &before, &host, 2_000), None);
        assert_eq!(history.observations, 2);

        // An OTA arrives: new fingerprint, and the framework is exposed now.
        host.properties.insert("ro.build.fingerprint".into(), "PICO/swan/6.4.0".into());
        let mut after = framework(3);
        after.manage_vm.granted = true;
        let second = assess(&after, &host);
        let change = observe(&mut history, &second, &after, &host, 3_000).expect("a change");
        assert!(change.ota);
        assert_eq!((change.from_level, change.to_level), (Level::HypervisorOnly, Level::NonProtectedAvailable));
        assert_eq!((change.from_build.as_str(), change.to_build.as_str()), ("PICO/swan/6.3.1", "PICO/swan/6.4.0"));
        assert!(change.summary.starts_with("A system update unlocked: Hypervisor only -> Non-protected VMs"), "{}", change.summary);
        // Seen again on the next start: already known.
        assert_eq!(observe(&mut history, &second, &after, &host, 4_000), None);
        assert_eq!(history.changes.len(), 1);

        // A regression without an update (a permission was revoked) is recorded as such.
        after.manage_vm.granted = false;
        let third = assess(&after, &host);
        let change = observe(&mut history, &third, &after, &host, 5_000).unwrap();
        assert!(!change.ota && change.summary.contains("lost"));
    }

    #[test]
    fn history_survives_a_restart_and_a_damaged_file() {
        let dir = std::env::temp_dir().join(format!("svbox-avf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("avf-observer.json");
        let _ = std::fs::remove_file(&path);
        assert_eq!(History::load(&path), History::default());
        let mut history = History::default();
        let host = headset_host();
        let android = AndroidFacts { reported: true, ..AndroidFacts::default() };
        observe(&mut history, &assess(&android, &host), &android, &host, 1);
        history.save(&path).unwrap();
        assert_eq!(History::load(&path), history);
        std::fs::write(&path, "{ damaged").unwrap();
        assert_eq!(History::load(&path), History::default());
    }

    #[test]
    fn probing_reads_nodes_paths_and_properties_without_side_effects() {
        let facts = probe_host(&|name| if name == "ro.boot.hypervisor.version" { "gunyah".into() } else { String::new() });
        assert_eq!(facts.property("ro.boot.hypervisor.version"), "gunyah");
        assert_eq!(facts.properties.len(), PROPERTIES.len());
        assert!(facts.nodes.contains_key("/dev/kvm") && facts.nodes.contains_key("/dev/gunyah"));
        // On the development machine none of these exist.
        if !Path::new("/dev/kvm").exists() {
            assert_eq!(facts.nodes["/dev/kvm"], "absent");
        }
        assert!(facts.paths.contains_key("/apex/com.android.virt"));
        // Facts from the glue deserialize with missing fields (an older app build).
        let android: AndroidFacts = serde_json::from_str(r#"{"reported":true,"feature_virtualization_framework":true}"#).unwrap();
        assert!(android.feature_virtualization_framework && android.capabilities.is_none());
    }
}
