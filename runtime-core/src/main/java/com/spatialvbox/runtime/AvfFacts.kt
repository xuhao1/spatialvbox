package com.spatialvbox.runtime

import android.content.Context
import android.content.pm.PackageManager
import android.content.pm.PermissionInfo
import android.os.Build
import org.json.JSONObject

/**
 * Framework side of the AVF observer: the facts about the Android Virtualization Framework that
 * only a JVM can ask for. It decides nothing; the verdict is computed in the Rust core
 * (`runtime-core/rust/src/avf.rs`), which also looks at device nodes and system properties.
 *
 * Everything here is read-only. `VirtualMachineManager` is a system API, so it is looked up by
 * name: on a ROM that hides it from apps the lookup fails, and that failure is one of the facts.
 */
object AvfFacts {
    private const val FEATURE = "android.software.virtualization_framework"
    private const val MANAGE_VM = "android.permission.MANAGE_VIRTUAL_MACHINE"
    private const val CUSTOM_VM = "android.permission.USE_CUSTOM_VIRTUAL_MACHINE"
    private const val TERMINAL = "com.android.virtualization.terminal"
    private const val VIRT_APEX = "com.android.virt"

    fun collect(context: Context): JSONObject {
        val packages = context.packageManager
        val facts = JSONObject()
            .put("sdk_int", Build.VERSION.SDK_INT)
            .put("feature_virtualization_framework", packages.hasSystemFeature(FEATURE))

        var vmmClass = false
        var vmmService = false
        var capabilities: Int? = null
        var error = ""
        try {
            val managerClass = Class.forName("android.system.virtualmachine.VirtualMachineManager")
            vmmClass = true
            val manager = context.getSystemService(managerClass)
            if (manager == null) {
                error = "getSystemService returned null"
            } else {
                vmmService = true
                capabilities = managerClass.getMethod("getCapabilities").invoke(manager) as? Int
            }
        } catch (failure: Throwable) {
            val cause = failure.cause ?: failure
            error = "${cause.javaClass.simpleName}: ${cause.message.orEmpty()}".take(200)
        }
        facts.put("vmm_class", vmmClass).put("vmm_service", vmmService).put("vmm_error", error)
        facts.put("capabilities", capabilities ?: JSONObject.NULL)
        facts.put("manage_vm", permission(context, MANAGE_VM)).put("custom_vm", permission(context, CUSTOM_VM))

        val apex = runCatching { packages.getPackageInfo(VIRT_APEX, PackageManager.MATCH_APEX) }.getOrNull()
        facts.put("virt_apex", apex != null).put("virt_apex_version", apex?.let { "${it.versionName.orEmpty()} (${it.longVersionCode})" }.orEmpty())

        val terminal = runCatching { packages.getApplicationInfo(TERMINAL, 0) }.getOrNull()
        val setting = runCatching { packages.getApplicationEnabledSetting(TERMINAL) }.getOrDefault(PackageManager.COMPONENT_ENABLED_STATE_DISABLED)
        val enabled =
            terminal != null && when (setting) {
                PackageManager.COMPONENT_ENABLED_STATE_DEFAULT -> terminal.enabled
                PackageManager.COMPONENT_ENABLED_STATE_ENABLED -> true
                else -> false
            }
        facts.put("terminal_installed", terminal != null)
            .put("terminal_enabled", enabled)
            .put("terminal_launchable", terminal != null && packages.getLaunchIntentForPackage(TERMINAL) != null)
        return facts
    }

    private fun permission(context: Context, name: String): JSONObject {
        val info = runCatching { context.packageManager.getPermissionInfo(name, 0) }.getOrNull()
        return JSONObject()
            .put("declared", info != null)
            .put("granted", context.checkSelfPermission(name) == PackageManager.PERMISSION_GRANTED)
            .put("protection", info?.let(::protectionText).orEmpty())
    }

    /** `signature|privileged|development` and the like, as AOSP's manifest writes it. */
    private fun protectionText(info: PermissionInfo): String {
        val base =
            when (info.protection) {
                PermissionInfo.PROTECTION_NORMAL -> "normal"
                PermissionInfo.PROTECTION_DANGEROUS -> "dangerous"
                PermissionInfo.PROTECTION_SIGNATURE -> "signature"
                PermissionInfo.PROTECTION_INTERNAL -> "internal"
                else -> "level${info.protection}"
            }
        val flags = info.protectionFlags
        val names = mutableListOf(base)
        if (flags and PermissionInfo.PROTECTION_FLAG_PRIVILEGED != 0) names += "privileged"
        if (flags and PermissionInfo.PROTECTION_FLAG_DEVELOPMENT != 0) names += "development"
        if (flags and PermissionInfo.PROTECTION_FLAG_PREINSTALLED != 0) names += "preinstalled"
        if (flags and PermissionInfo.PROTECTION_FLAG_INSTALLER != 0) names += "installer"
        if (flags and PermissionInfo.PROTECTION_FLAG_SETUP != 0) names += "setup"
        return names.joinToString("|")
    }
}
