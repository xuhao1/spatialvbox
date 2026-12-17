// Stage 0 GPU probe (PSW-02).
//
// One code path drives either the system Vulkan loader (vendor Adreno driver, i.e. what an L2
// "Vulkan Wrapper" forwards to) or a directly loaded ICD (Mesa Turnip, L1). All Vulkan entry
// points are therefore resolved at runtime through vkGetInstanceProcAddr.
//
// Steps: capability dump -> host-allocated linear AHardwareBuffer imported as a render target ->
// render + sync_file export -> CPU readback -> 1080p micro-benchmark.
#define VK_NO_PROTOTYPES
#define VK_USE_PLATFORM_ANDROID_KHR
#include <vulkan/vulkan.h>

#include <android/hardware_buffer.h>
#include <algorithm>
#include <cerrno>
#include <cstddef>
#include <cstring>
#include <ctime>
#include <dlfcn.h>
#include <functional>
#include <linux/sync_file.h>
#include <map>
#include <poll.h>
#include <sys/ioctl.h>
#include <unistd.h>

#include "probes.h"

namespace {

constexpr uint32_t kBenchVertSpv[] =
#include "bench_vert.inc"
;
constexpr uint32_t kBenchFragSpv[] =
#include "bench_frag.inc"
;

constexpr uint32_t kWidth = 1920;
constexpr uint32_t kHeight = 1080;

// Runs registered callbacks in reverse order on scope exit.
class Cleanup {
public:
    ~Cleanup() {
        for (auto it = actions_.rbegin(); it != actions_.rend(); ++it) (*it)();
    }
    void Add(std::function<void()> action) { actions_.push_back(std::move(action)); }

private:
    std::vector<std::function<void()>> actions_;
};

double NowMs() {
    timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1000.0 + ts.tv_nsec / 1e6;
}

std::string VersionString(uint32_t v) {
    char buf[48];
    snprintf(buf, sizeof(buf), "%u.%u.%u", VK_API_VERSION_MAJOR(v), VK_API_VERSION_MINOR(v), VK_API_VERSION_PATCH(v));
    return buf;
}

using FeatureMap = std::map<std::string, bool>;

template <size_t N>
void DumpFeatures(JsonWriter& json, const char* key, const VkBool32* first, const char* const (&names)[N],
                  FeatureMap& all) {
    json.BeginObject(key);
    for (size_t i = 0; i < N; ++i) {
        json.Field(names[i], first[i] == VK_TRUE);
        all[names[i]] = first[i] == VK_TRUE;
    }
    json.EndObject();
}

const char* const kFeatures10[] = {
    "robustBufferAccess", "fullDrawIndexUint32", "imageCubeArray", "independentBlend", "geometryShader",
    "tessellationShader", "sampleRateShading", "dualSrcBlend", "logicOp", "multiDrawIndirect",
    "drawIndirectFirstInstance", "depthClamp", "depthBiasClamp", "fillModeNonSolid", "depthBounds", "wideLines",
    "largePoints", "alphaToOne", "multiViewport", "samplerAnisotropy", "textureCompressionETC2",
    "textureCompressionASTC_LDR", "textureCompressionBC", "occlusionQueryPrecise", "pipelineStatisticsQuery",
    "vertexPipelineStoresAndAtomics", "fragmentStoresAndAtomics", "shaderTessellationAndGeometryPointSize",
    "shaderImageGatherExtended", "shaderStorageImageExtendedFormats", "shaderStorageImageMultisample",
    "shaderStorageImageReadWithoutFormat", "shaderStorageImageWriteWithoutFormat",
    "shaderUniformBufferArrayDynamicIndexing", "shaderSampledImageArrayDynamicIndexing",
    "shaderStorageBufferArrayDynamicIndexing", "shaderStorageImageArrayDynamicIndexing", "shaderClipDistance",
    "shaderCullDistance", "shaderFloat64", "shaderInt64", "shaderInt16", "shaderResourceResidency",
    "shaderResourceMinLod", "sparseBinding", "sparseResidencyBuffer", "sparseResidencyImage2D",
    "sparseResidencyImage3D", "sparseResidency2Samples", "sparseResidency4Samples", "sparseResidency8Samples",
    "sparseResidency16Samples", "sparseResidencyAliased", "variableMultisampleRate", "inheritedQueries"};
static_assert(sizeof(VkPhysicalDeviceFeatures) == sizeof(kFeatures10) / sizeof(kFeatures10[0]) * sizeof(VkBool32),
              "VkPhysicalDeviceFeatures name table out of sync");

const char* const kFeatures11[] = {
    "storageBuffer16BitAccess", "uniformAndStorageBuffer16BitAccess", "storagePushConstant16",
    "storageInputOutput16", "multiview", "multiviewGeometryShader", "multiviewTessellationShader",
    "variablePointersStorageBuffer", "variablePointers", "protectedMemory", "samplerYcbcrConversion",
    "shaderDrawParameters"};
static_assert(offsetof(VkPhysicalDeviceVulkan11Features, shaderDrawParameters) ==
                  offsetof(VkPhysicalDeviceVulkan11Features, storageBuffer16BitAccess) + 11 * sizeof(VkBool32),
              "Vulkan 1.1 feature name table out of sync");

const char* const kFeatures12[] = {
    "samplerMirrorClampToEdge", "drawIndirectCount", "storageBuffer8BitAccess",
    "uniformAndStorageBuffer8BitAccess", "storagePushConstant8", "shaderBufferInt64Atomics",
    "shaderSharedInt64Atomics", "shaderFloat16", "shaderInt8", "descriptorIndexing",
    "shaderInputAttachmentArrayDynamicIndexing", "shaderUniformTexelBufferArrayDynamicIndexing",
    "shaderStorageTexelBufferArrayDynamicIndexing", "shaderUniformBufferArrayNonUniformIndexing",
    "shaderSampledImageArrayNonUniformIndexing", "shaderStorageBufferArrayNonUniformIndexing",
    "shaderStorageImageArrayNonUniformIndexing", "shaderInputAttachmentArrayNonUniformIndexing",
    "shaderUniformTexelBufferArrayNonUniformIndexing", "shaderStorageTexelBufferArrayNonUniformIndexing",
    "descriptorBindingUniformBufferUpdateAfterBind", "descriptorBindingSampledImageUpdateAfterBind",
    "descriptorBindingStorageImageUpdateAfterBind", "descriptorBindingStorageBufferUpdateAfterBind",
    "descriptorBindingUniformTexelBufferUpdateAfterBind", "descriptorBindingStorageTexelBufferUpdateAfterBind",
    "descriptorBindingUpdateUnusedWhilePending", "descriptorBindingPartiallyBound",
    "descriptorBindingVariableDescriptorCount", "runtimeDescriptorArray", "samplerFilterMinmax",
    "scalarBlockLayout", "imagelessFramebuffer", "uniformBufferStandardLayout", "shaderSubgroupExtendedTypes",
    "separateDepthStencilLayouts", "hostQueryReset", "timelineSemaphore", "bufferDeviceAddress",
    "bufferDeviceAddressCaptureReplay", "bufferDeviceAddressMultiDevice", "vulkanMemoryModel",
    "vulkanMemoryModelControlScope", "vulkanMemoryModelAvailabilityVisibilityChains",
    "shaderOutputViewportIndex", "shaderOutputLayer", "subgroupBroadcastDynamicId"};
static_assert(offsetof(VkPhysicalDeviceVulkan12Features, subgroupBroadcastDynamicId) ==
                  offsetof(VkPhysicalDeviceVulkan12Features, samplerMirrorClampToEdge) + 46 * sizeof(VkBool32),
              "Vulkan 1.2 feature name table out of sync");

const char* const kFeatures13[] = {
    "robustImageAccess", "inlineUniformBlock", "descriptorBindingInlineUniformBlockUpdateAfterBind",
    "pipelineCreationCacheControl", "privateData", "shaderDemoteToHelperInvocation", "shaderTerminateInvocation",
    "subgroupSizeControl", "computeFullSubgroups", "synchronization2", "textureCompressionASTC_HDR",
    "shaderZeroInitializeWorkgroupMemory", "dynamicRendering", "shaderIntegerDotProduct", "maintenance4"};
static_assert(offsetof(VkPhysicalDeviceVulkan13Features, maintenance4) ==
                  offsetof(VkPhysicalDeviceVulkan13Features, robustImageAccess) + 14 * sizeof(VkBool32),
              "Vulkan 1.3 feature name table out of sync");

const char* const kFeaturesRobustness2[] = {"robustBufferAccess2", "robustImageAccess2", "nullDescriptor"};

// Reference checklist for running VKD3D-Proton (D3D12 feature level 12_0) on top of this driver.
// Extensions promoted to core Vulkan 1.3 are covered by the API version check instead.
// The list is a planning reference; Stage 4 must re-check it against the pinned VKD3D-Proton release.
const char* const kVkd3dExpectedExtensions[] = {
    "VK_EXT_robustness2",
    "VK_EXT_depth_clip_enable",
    "VK_EXT_custom_border_color",
    "VK_EXT_transform_feedback",
    "VK_EXT_vertex_attribute_divisor",
    "VK_EXT_conservative_rasterization",
    "VK_KHR_push_descriptor",
    "VK_KHR_maintenance5",
    "VK_EXT_image_view_min_lod",
    "VK_EXT_shader_stencil_export",
    "VK_EXT_dynamic_rendering_unused_attachments",
    "VK_EXT_line_rasterization",
};
const char* const kVkd3dOptionalExtensions[] = {
    "VK_EXT_mutable_descriptor_type",
    "VK_VALVE_mutable_descriptor_type",
    "VK_EXT_descriptor_buffer",
    "VK_KHR_fragment_shading_rate",
    "VK_EXT_mesh_shader",
    "VK_KHR_acceleration_structure",
    "VK_KHR_ray_tracing_pipeline",
    "VK_KHR_ray_query",
    "VK_KHR_deferred_host_operations",
    "VK_KHR_pipeline_library",
    "VK_EXT_graphics_pipeline_library",
    "VK_EXT_fragment_shader_interlock",
    "VK_KHR_maintenance6",
    "VK_EXT_depth_bias_control",
    "VK_EXT_attachment_feedback_loop_layout",
    "VK_EXT_shader_module_identifier",
    "VK_EXT_memory_budget",
    "VK_EXT_memory_priority",
    "VK_EXT_pageable_device_local_memory",
    "VK_EXT_extended_dynamic_state3",
    "VK_KHR_global_priority",
    "VK_EXT_host_image_copy",
};
// Extensions the host<->guest buffer sharing and wrapper layers care about.
const char* const kInteropExtensions[] = {
    "VK_ANDROID_external_memory_android_hardware_buffer",
    "VK_EXT_queue_family_foreign",
    "VK_KHR_external_memory_fd",
    "VK_EXT_external_memory_dma_buf",
    "VK_EXT_image_drm_format_modifier",
    "VK_KHR_external_fence_fd",
    "VK_KHR_external_semaphore_fd",
    "VK_KHR_swapchain",
    "VK_KHR_incremental_present",
    "VK_GOOGLE_display_timing",
};
const char* const kVkd3dBaselineFeatures[] = {
    "robustBufferAccess", "fullDrawIndexUint32", "imageCubeArray", "independentBlend", "geometryShader",
    "tessellationShader", "sampleRateShading", "dualSrcBlend", "logicOp", "multiDrawIndirect",
    "drawIndirectFirstInstance", "depthClamp", "depthBiasClamp", "fillModeNonSolid", "multiViewport",
    "samplerAnisotropy", "textureCompressionBC", "occlusionQueryPrecise", "pipelineStatisticsQuery",
    "vertexPipelineStoresAndAtomics", "fragmentStoresAndAtomics", "shaderImageGatherExtended",
    "shaderStorageImageExtendedFormats", "shaderStorageImageWriteWithoutFormat", "shaderClipDistance",
    "shaderCullDistance",
    // Vulkan 1.2
    "samplerMirrorClampToEdge", "drawIndirectCount", "descriptorIndexing",
    "shaderSampledImageArrayNonUniformIndexing", "shaderStorageBufferArrayNonUniformIndexing",
    "descriptorBindingSampledImageUpdateAfterBind", "descriptorBindingStorageBufferUpdateAfterBind",
    "descriptorBindingUpdateUnusedWhilePending", "descriptorBindingPartiallyBound",
    "descriptorBindingVariableDescriptorCount", "runtimeDescriptorArray", "separateDepthStencilLayouts",
    "timelineSemaphore", "bufferDeviceAddress", "shaderOutputLayer", "shaderOutputViewportIndex",
    // Vulkan 1.3
    "shaderDemoteToHelperInvocation", "synchronization2", "dynamicRendering", "maintenance4",
    // VK_EXT_robustness2
    "robustBufferAccess2", "nullDescriptor"};

// Layout of the Android hwvulkan HAL interface (hardware/hardware.h, hardware/hwvulkan.h),
// reproduced here because the NDK does not ship those headers.
struct HwModuleMethods;
struct HwModule {
    uint32_t tag;
    uint16_t module_api_version;
    uint16_t hal_api_version;
    const char* id;
    const char* name;
    const char* author;
    HwModuleMethods* methods;
    void* dso;
    uint64_t reserved[32 - 7];
};
struct HwDevice {
    uint32_t tag;
    uint32_t version;
    HwModule* module;
    uint64_t reserved[12];
    int (*close)(HwDevice* device);
};
struct HwModuleMethods {
    int (*open)(const HwModule* module, const char* id, HwDevice** device);
};
struct HwvulkanDevice {
    HwDevice common;
    PFN_vkEnumerateInstanceExtensionProperties EnumerateInstanceExtensionProperties;
    PFN_vkCreateInstance CreateInstance;
    PFN_vkGetInstanceProcAddr GetInstanceProcAddr;
};

PFN_vkGetInstanceProcAddr OpenHwvulkanModule(void* lib) {
    auto* module = static_cast<HwModule*>(dlsym(lib, "HMI"));
    if (module == nullptr || module->methods == nullptr || module->methods->open == nullptr) return nullptr;
    HwDevice* device = nullptr;
    if (module->methods->open(module, "vk0", &device) != 0 || device == nullptr) return nullptr;
    return reinterpret_cast<HwvulkanDevice*>(device)->GetInstanceProcAddr;
}

struct FrameStats {
    int frames = 0;
    double avg_ms = 0, p50_ms = 0, p95_ms = 0, min_ms = 0, max_ms = 0;
};

FrameStats Summarize(std::vector<double> samples) {
    FrameStats stats;
    if (samples.empty()) return stats;
    std::sort(samples.begin(), samples.end());
    double sum = 0;
    for (double s : samples) sum += s;
    stats.frames = static_cast<int>(samples.size());
    stats.avg_ms = sum / samples.size();
    stats.p50_ms = samples[samples.size() / 2];
    stats.p95_ms = samples[std::min(samples.size() - 1, samples.size() * 95 / 100)];
    stats.min_ms = samples.front();
    stats.max_ms = samples.back();
    return stats;
}

void WriteStats(JsonWriter& json, const char* key, int iterations, const FrameStats& stats) {
    json.BeginObject(key);
    json.Field("shader_iterations", iterations);
    json.Field("frames", stats.frames);
    json.Field("avg_ms", stats.avg_ms);
    json.Field("p50_ms", stats.p50_ms);
    json.Field("p95_ms", stats.p95_ms);
    json.Field("min_ms", stats.min_ms);
    json.Field("max_ms", stats.max_ms);
    json.Field("avg_fps", stats.avg_ms > 0 ? 1000.0 / stats.avg_ms : 0.0);
    json.EndObject();
}

}  // namespace

std::string RunGpuProbe(const char* icd_path, bool run_benchmark) {
    JsonWriter json;
    json.BeginObject();
    Cleanup cleanup;

    // ---- Resolve vkGetInstanceProcAddr -------------------------------------------------------
    const bool direct_icd = icd_path != nullptr && icd_path[0] != '\0';
    json.Field("driver_source", direct_icd ? icd_path : "system loader (libvulkan.so)");
    void* lib = dlopen(direct_icd ? icd_path : "libvulkan.so", RTLD_NOW | RTLD_LOCAL);
    if (lib == nullptr) {
        json.Field("error", std::string("dlopen failed: ") + dlerror());
        json.EndObject();
        return json.str();
    }
    PFN_vkGetInstanceProcAddr gipa = nullptr;
    if (direct_icd) {
        using NegotiateFn = VkResult (*)(uint32_t*);
        if (auto negotiate = reinterpret_cast<NegotiateFn>(dlsym(lib, "vk_icdNegotiateLoaderICDInterfaceVersion"))) {
            uint32_t icd_interface = 5;
            negotiate(&icd_interface);
            json.Field("icd_interface_version", icd_interface);
        }
        gipa = reinterpret_cast<PFN_vkGetInstanceProcAddr>(dlsym(lib, "vk_icdGetInstanceProcAddr"));
        if (gipa == nullptr) {
            // Android builds of Mesa export a hwvulkan HAL module instead of the desktop ICD entry points.
            gipa = OpenHwvulkanModule(lib);
            if (gipa != nullptr) json.Field("entry_point", "hwvulkan HAL module (HMI)");
        }
    }
    if (gipa == nullptr) gipa = reinterpret_cast<PFN_vkGetInstanceProcAddr>(dlsym(lib, "vkGetInstanceProcAddr"));
    if (gipa == nullptr) {
        json.Field("error", "no vkGetInstanceProcAddr entry point in library");
        json.EndObject();
        return json.str();
    }

#define GLOBAL_FN(name) auto name = reinterpret_cast<PFN_vk##name>(gipa(VK_NULL_HANDLE, "vk" #name))
#define INSTANCE_FN(name) auto name = reinterpret_cast<PFN_vk##name>(gipa(instance, "vk" #name))
#define DEVICE_FN(name) auto name = reinterpret_cast<PFN_vk##name>(GetDeviceProcAddr(device, "vk" #name))

    // ---- Instance ----------------------------------------------------------------------------
    GLOBAL_FN(EnumerateInstanceVersion);
    GLOBAL_FN(EnumerateInstanceExtensionProperties);
    GLOBAL_FN(CreateInstance);
    uint32_t instance_version = VK_API_VERSION_1_0;
    if (EnumerateInstanceVersion != nullptr) EnumerateInstanceVersion(&instance_version);
    json.Field("instance_api_version", VersionString(instance_version));
    if (CreateInstance == nullptr || instance_version < VK_API_VERSION_1_1) {
        json.Field("error", "Vulkan 1.1 instance not available");
        json.EndObject();
        return json.str();
    }
    if (EnumerateInstanceExtensionProperties != nullptr) {
        uint32_t count = 0;
        EnumerateInstanceExtensionProperties(nullptr, &count, nullptr);
        std::vector<VkExtensionProperties> props(count);
        EnumerateInstanceExtensionProperties(nullptr, &count, props.data());
        json.BeginArray("instance_extensions");
        for (uint32_t i = 0; i < count; ++i) json.Value(props[i].extensionName);
        json.EndArray();
    }

    VkApplicationInfo app_info = {VK_STRUCTURE_TYPE_APPLICATION_INFO};
    app_info.pApplicationName = "spatialvbox-stage0";
    app_info.apiVersion = std::min(instance_version, static_cast<uint32_t>(VK_API_VERSION_1_3));
    VkInstanceCreateInfo instance_info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
    instance_info.pApplicationInfo = &app_info;
    VkInstance instance = VK_NULL_HANDLE;
    VkResult result = CreateInstance(&instance_info, nullptr, &instance);
    if (result != VK_SUCCESS) {
        json.Field("error", "vkCreateInstance failed: " + std::to_string(result));
        json.EndObject();
        return json.str();
    }
    INSTANCE_FN(DestroyInstance);
    cleanup.Add([=] { DestroyInstance(instance, nullptr); });

    INSTANCE_FN(EnumeratePhysicalDevices);
    INSTANCE_FN(GetPhysicalDeviceProperties);
    INSTANCE_FN(GetPhysicalDeviceProperties2);
    INSTANCE_FN(GetPhysicalDeviceFeatures2);
    INSTANCE_FN(GetPhysicalDeviceMemoryProperties);
    INSTANCE_FN(GetPhysicalDeviceQueueFamilyProperties);
    INSTANCE_FN(GetPhysicalDeviceFormatProperties);
    INSTANCE_FN(GetPhysicalDeviceImageFormatProperties2);
    INSTANCE_FN(GetPhysicalDeviceExternalFenceProperties);
    INSTANCE_FN(GetPhysicalDeviceExternalSemaphoreProperties);
    INSTANCE_FN(EnumerateDeviceExtensionProperties);
    INSTANCE_FN(CreateDevice);
    INSTANCE_FN(GetDeviceProcAddr);

    // ---- Physical device ---------------------------------------------------------------------
    uint32_t gpu_count = 0;
    EnumeratePhysicalDevices(instance, &gpu_count, nullptr);
    json.Field("physical_device_count", gpu_count);
    if (gpu_count == 0) {
        json.Field("error", "no physical device enumerated (driver does not support this GPU)");
        json.EndObject();
        return json.str();
    }
    std::vector<VkPhysicalDevice> gpus(gpu_count);
    EnumeratePhysicalDevices(instance, &gpu_count, gpus.data());
    VkPhysicalDevice gpu = gpus[0];

    VkPhysicalDeviceProperties base_props = {};
    GetPhysicalDeviceProperties(gpu, &base_props);
    const uint32_t device_api = base_props.apiVersion;
    const bool has_12 = device_api >= VK_API_VERSION_1_2;
    const bool has_13 = device_api >= VK_API_VERSION_1_3;

    uint32_t ext_count = 0;
    EnumerateDeviceExtensionProperties(gpu, nullptr, &ext_count, nullptr);
    std::vector<VkExtensionProperties> extensions(ext_count);
    EnumerateDeviceExtensionProperties(gpu, nullptr, &ext_count, extensions.data());
    std::sort(extensions.begin(), extensions.end(),
              [](const VkExtensionProperties& a, const VkExtensionProperties& b) {
                  return strcmp(a.extensionName, b.extensionName) < 0;
              });
    auto has_extension = [&](const char* name) {
        for (const auto& e : extensions) {
            if (strcmp(e.extensionName, name) == 0) return true;
        }
        return false;
    };

    VkPhysicalDeviceVulkan12Properties props12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_PROPERTIES};
    VkPhysicalDeviceProperties2 props2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2};
    if (has_12) props2.pNext = &props12;
    GetPhysicalDeviceProperties2(gpu, &props2);

    json.BeginObject("device");
    json.Field("name", base_props.deviceName);
    json.Field("api_version", VersionString(device_api));
    json.Hex("vendor_id", base_props.vendorID);
    json.Hex("device_id", base_props.deviceID);
    json.Hex("driver_version_raw", base_props.driverVersion);
    json.Field("driver_version_decoded", VersionString(base_props.driverVersion));
    json.Field("device_type", static_cast<int>(base_props.deviceType));
    if (has_12) {
        json.Field("driver_name", props12.driverName);
        json.Field("driver_info", props12.driverInfo);
        json.Field("driver_id", static_cast<int>(props12.driverID));
        char conformance[32];
        snprintf(conformance, sizeof(conformance), "%u.%u.%u.%u", props12.conformanceVersion.major,
                 props12.conformanceVersion.minor, props12.conformanceVersion.subminor,
                 props12.conformanceVersion.patch);
        json.Field("conformance_version", conformance);
        json.Field("maxUpdateAfterBindDescriptorsInAllPools", props12.maxUpdateAfterBindDescriptorsInAllPools);
        json.Field("maxPerStageUpdateAfterBindResources", props12.maxPerStageUpdateAfterBindResources);
    }
    const VkPhysicalDeviceLimits& limits = base_props.limits;
    json.BeginObject("limits");
    json.Field("maxImageDimension2D", limits.maxImageDimension2D);
    json.Field("maxImageArrayLayers", limits.maxImageArrayLayers);
    json.Field("maxBoundDescriptorSets", limits.maxBoundDescriptorSets);
    json.Field("maxPerStageResources", limits.maxPerStageResources);
    json.Field("maxPushConstantsSize", limits.maxPushConstantsSize);
    json.Field("maxMemoryAllocationCount", limits.maxMemoryAllocationCount);
    json.Field("maxSamplerAllocationCount", limits.maxSamplerAllocationCount);
    json.Field("maxColorAttachments", limits.maxColorAttachments);
    json.Field("maxComputeWorkGroupInvocations", limits.maxComputeWorkGroupInvocations);
    json.Field("maxSamplerAnisotropy", static_cast<double>(limits.maxSamplerAnisotropy));
    json.Field("timestampPeriod", static_cast<double>(limits.timestampPeriod));
    json.EndObject();

    VkPhysicalDeviceMemoryProperties memory = {};
    GetPhysicalDeviceMemoryProperties(gpu, &memory);
    json.BeginArray("memory_heaps");
    for (uint32_t i = 0; i < memory.memoryHeapCount; ++i) {
        json.BeginObject();
        json.Field("size_mib", static_cast<uint64_t>(memory.memoryHeaps[i].size >> 20));
        json.Hex("flags", memory.memoryHeaps[i].flags);
        json.EndObject();
    }
    json.EndArray();
    json.EndObject();  // device

    json.BeginArray("device_extensions");
    for (const auto& e : extensions) {
        json.Value(std::string(e.extensionName) + " r" + std::to_string(e.specVersion));
    }
    json.EndArray();
    json.Field("device_extension_count", ext_count);

    // ---- Features ----------------------------------------------------------------------------
    VkPhysicalDeviceVulkan11Features f11 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES};
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES};
    VkPhysicalDeviceRobustness2FeaturesEXT robustness2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ROBUSTNESS_2_FEATURES_EXT};
    VkPhysicalDeviceFeatures2 features2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2};
    void** chain = &features2.pNext;
    auto link = [&chain](void* next_struct, void** next_ptr) {
        *chain = next_struct;
        chain = next_ptr;
    };
    const bool has_robustness2 = has_extension("VK_EXT_robustness2");
    if (has_12) {
        link(&f11, &f11.pNext);
        link(&f12, &f12.pNext);
    }
    if (has_13) link(&f13, &f13.pNext);
    if (has_robustness2) link(&robustness2, &robustness2.pNext);
    GetPhysicalDeviceFeatures2(gpu, &features2);

    FeatureMap feature_map;
    json.BeginObject("features");
    DumpFeatures(json, "core_1_0", &features2.features.robustBufferAccess, kFeatures10, feature_map);
    if (has_12) {
        DumpFeatures(json, "core_1_1", &f11.storageBuffer16BitAccess, kFeatures11, feature_map);
        DumpFeatures(json, "core_1_2", &f12.samplerMirrorClampToEdge, kFeatures12, feature_map);
    }
    if (has_13) DumpFeatures(json, "core_1_3", &f13.robustImageAccess, kFeatures13, feature_map);
    if (has_robustness2) {
        DumpFeatures(json, "robustness2", &robustness2.robustBufferAccess2, kFeaturesRobustness2, feature_map);
    }
    json.EndObject();

    // ---- Formats -----------------------------------------------------------------------------
    json.BeginObject("formats_sampled");
    const struct {
        const char* name;
        VkFormat format;
    } formats[] = {
        {"BC1_RGBA_UNORM", VK_FORMAT_BC1_RGBA_UNORM_BLOCK}, {"BC3_UNORM", VK_FORMAT_BC3_UNORM_BLOCK},
        {"BC5_UNORM", VK_FORMAT_BC5_UNORM_BLOCK},           {"BC6H_UFLOAT", VK_FORMAT_BC6H_UFLOAT_BLOCK},
        {"BC7_UNORM", VK_FORMAT_BC7_UNORM_BLOCK},           {"D24_UNORM_S8_UINT", VK_FORMAT_D24_UNORM_S8_UINT},
        {"D32_SFLOAT_S8_UINT", VK_FORMAT_D32_SFLOAT_S8_UINT},
        {"R16G16B16A16_SFLOAT", VK_FORMAT_R16G16B16A16_SFLOAT},
        {"A2B10G10R10_UNORM", VK_FORMAT_A2B10G10R10_UNORM_PACK32},
    };
    for (const auto& f : formats) {
        VkFormatProperties fp = {};
        GetPhysicalDeviceFormatProperties(gpu, f.format, &fp);
        const bool depth = f.format == VK_FORMAT_D24_UNORM_S8_UINT || f.format == VK_FORMAT_D32_SFLOAT_S8_UINT;
        const VkFormatFeatureFlags wanted =
            depth ? VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT : VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT;
        json.Field(f.name, (fp.optimalTilingFeatures & wanted) != 0);
    }
    json.EndObject();

    // ---- VKD3D-Proton reference checklist ----------------------------------------------------
    json.BeginObject("vkd3d_proton_reference");
    json.Field("vulkan_1_3", has_13);
    json.BeginArray("expected_extensions_missing");
    for (const char* name : kVkd3dExpectedExtensions) {
        if (!has_extension(name)) json.Value(name);
    }
    json.EndArray();
    json.BeginArray("optional_extensions_present");
    for (const char* name : kVkd3dOptionalExtensions) {
        if (has_extension(name)) json.Value(name);
    }
    json.EndArray();
    json.BeginArray("optional_extensions_missing");
    for (const char* name : kVkd3dOptionalExtensions) {
        if (!has_extension(name)) json.Value(name);
    }
    json.EndArray();
    json.BeginArray("baseline_features_missing");
    for (const char* name : kVkd3dBaselineFeatures) {
        auto it = feature_map.find(name);
        if (it == feature_map.end() || !it->second) json.Value(name);
    }
    json.EndArray();
    json.Field("update_after_bind_descriptors_ge_1m",
               has_12 && props12.maxUpdateAfterBindDescriptorsInAllPools >= 1000000u);
    json.EndObject();

    json.BeginObject("interop_extensions");
    for (const char* name : kInteropExtensions) json.Field(name, has_extension(name));
    json.EndObject();

    // ---- External fence / semaphore capabilities (sync_file) -----------------------------------
    {
        VkPhysicalDeviceExternalFenceInfo fence_info = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_FENCE_INFO};
        fence_info.handleType = VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT;
        VkExternalFenceProperties fence_props = {VK_STRUCTURE_TYPE_EXTERNAL_FENCE_PROPERTIES};
        GetPhysicalDeviceExternalFenceProperties(gpu, &fence_info, &fence_props);
        VkPhysicalDeviceExternalSemaphoreInfo sem_info = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_SEMAPHORE_INFO};
        sem_info.handleType = VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT;
        VkExternalSemaphoreProperties sem_props = {VK_STRUCTURE_TYPE_EXTERNAL_SEMAPHORE_PROPERTIES};
        GetPhysicalDeviceExternalSemaphoreProperties(gpu, &sem_info, &sem_props);
        json.BeginObject("sync_fd_capabilities");
        json.Field("fence_exportable",
                   (fence_props.externalFenceFeatures & VK_EXTERNAL_FENCE_FEATURE_EXPORTABLE_BIT) != 0);
        json.Field("fence_importable",
                   (fence_props.externalFenceFeatures & VK_EXTERNAL_FENCE_FEATURE_IMPORTABLE_BIT) != 0);
        json.Field("semaphore_exportable",
                   (sem_props.externalSemaphoreFeatures & VK_EXTERNAL_SEMAPHORE_FEATURE_EXPORTABLE_BIT) != 0);
        json.Field("semaphore_importable",
                   (sem_props.externalSemaphoreFeatures & VK_EXTERNAL_SEMAPHORE_FEATURE_IMPORTABLE_BIT) != 0);
        json.EndObject();
    }

    // ---- Logical device ----------------------------------------------------------------------
    uint32_t family_count = 0;
    GetPhysicalDeviceQueueFamilyProperties(gpu, &family_count, nullptr);
    std::vector<VkQueueFamilyProperties> families(family_count);
    GetPhysicalDeviceQueueFamilyProperties(gpu, &family_count, families.data());
    uint32_t queue_family = UINT32_MAX;
    for (uint32_t i = 0; i < family_count; ++i) {
        if (families[i].queueFlags & VK_QUEUE_GRAPHICS_BIT) {
            queue_family = i;
            break;
        }
    }
    if (queue_family == UINT32_MAX) {
        json.Field("error", "no graphics queue family");
        json.EndObject();
        return json.str();
    }

    const bool has_ahb_ext = has_extension("VK_ANDROID_external_memory_android_hardware_buffer");
    const bool has_fence_fd = has_extension("VK_KHR_external_fence_fd");
    std::vector<const char*> enabled;
    if (has_ahb_ext) {
        enabled.push_back("VK_ANDROID_external_memory_android_hardware_buffer");
        if (has_extension("VK_EXT_queue_family_foreign")) enabled.push_back("VK_EXT_queue_family_foreign");
    }
    if (has_fence_fd) enabled.push_back("VK_KHR_external_fence_fd");

    const float priority = 1.0f;
    VkDeviceQueueCreateInfo queue_info = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO};
    queue_info.queueFamilyIndex = queue_family;
    queue_info.queueCount = 1;
    queue_info.pQueuePriorities = &priority;
    VkDeviceCreateInfo device_info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO};
    device_info.queueCreateInfoCount = 1;
    device_info.pQueueCreateInfos = &queue_info;
    device_info.enabledExtensionCount = static_cast<uint32_t>(enabled.size());
    device_info.ppEnabledExtensionNames = enabled.data();
    VkDevice device = VK_NULL_HANDLE;
    result = CreateDevice(gpu, &device_info, nullptr, &device);
    if (result != VK_SUCCESS) {
        json.Field("error", "vkCreateDevice failed: " + std::to_string(result));
        json.EndObject();
        return json.str();
    }
    json.Field("device_created", true);

    DEVICE_FN(DestroyDevice);
    DEVICE_FN(DeviceWaitIdle);
    DEVICE_FN(GetDeviceQueue);
    DEVICE_FN(CreateCommandPool);
    DEVICE_FN(DestroyCommandPool);
    DEVICE_FN(AllocateCommandBuffers);
    DEVICE_FN(BeginCommandBuffer);
    DEVICE_FN(EndCommandBuffer);
    DEVICE_FN(ResetCommandBuffer);
    DEVICE_FN(QueueSubmit);
    DEVICE_FN(CreateFence);
    DEVICE_FN(DestroyFence);
    DEVICE_FN(WaitForFences);
    DEVICE_FN(ResetFences);
    DEVICE_FN(CreateImage);
    DEVICE_FN(DestroyImage);
    DEVICE_FN(GetImageMemoryRequirements);
    DEVICE_FN(AllocateMemory);
    DEVICE_FN(FreeMemory);
    DEVICE_FN(BindImageMemory);
    DEVICE_FN(CreateImageView);
    DEVICE_FN(DestroyImageView);
    DEVICE_FN(CreateRenderPass);
    DEVICE_FN(DestroyRenderPass);
    DEVICE_FN(CreateFramebuffer);
    DEVICE_FN(DestroyFramebuffer);
    DEVICE_FN(CreateShaderModule);
    DEVICE_FN(DestroyShaderModule);
    DEVICE_FN(CreatePipelineLayout);
    DEVICE_FN(DestroyPipelineLayout);
    DEVICE_FN(CreateGraphicsPipelines);
    DEVICE_FN(DestroyPipeline);
    DEVICE_FN(CmdBeginRenderPass);
    DEVICE_FN(CmdEndRenderPass);
    DEVICE_FN(CmdBindPipeline);
    DEVICE_FN(CmdPushConstants);
    DEVICE_FN(CmdDraw);
    DEVICE_FN(CmdCopyImageToBuffer);
    DEVICE_FN(CreateBuffer);
    DEVICE_FN(DestroyBuffer);
    DEVICE_FN(GetBufferMemoryRequirements);
    DEVICE_FN(BindBufferMemory);
    DEVICE_FN(MapMemory);
    DEVICE_FN(GetAndroidHardwareBufferPropertiesANDROID);
    DEVICE_FN(GetFenceFdKHR);
    cleanup.Add([=] {
        DeviceWaitIdle(device);
        DestroyDevice(device, nullptr);
    });

    VkQueue queue = VK_NULL_HANDLE;
    GetDeviceQueue(device, queue_family, 0, &queue);

    // ---- Render target: host-allocated linear AHardwareBuffer --------------------------------
    AHardwareBuffer* ahb = nullptr;
    VkImage image = VK_NULL_HANDLE;
    VkDeviceMemory image_memory = VK_NULL_HANDLE;
    bool target_is_ahb = false;

    json.BeginObject("ahb_import");
    json.Field("extension_present", has_ahb_ext);
    if (has_ahb_ext && GetAndroidHardwareBufferPropertiesANDROID != nullptr) {
        VkPhysicalDeviceExternalImageFormatInfo external_info = {
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_IMAGE_FORMAT_INFO};
        external_info.handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_ANDROID_HARDWARE_BUFFER_BIT_ANDROID;
        VkPhysicalDeviceImageFormatInfo2 format_info = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_IMAGE_FORMAT_INFO_2};
        format_info.pNext = &external_info;
        format_info.format = VK_FORMAT_R8G8B8A8_UNORM;
        format_info.type = VK_IMAGE_TYPE_2D;
        format_info.tiling = VK_IMAGE_TILING_OPTIMAL;
        format_info.usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
        VkExternalImageFormatProperties external_props = {VK_STRUCTURE_TYPE_EXTERNAL_IMAGE_FORMAT_PROPERTIES};
        VkImageFormatProperties2 format_props = {VK_STRUCTURE_TYPE_IMAGE_FORMAT_PROPERTIES_2};
        format_props.pNext = &external_props;
        VkResult query = GetPhysicalDeviceImageFormatProperties2(gpu, &format_info, &format_props);
        json.Field("image_format_query", static_cast<int>(query));
        json.Hex("external_memory_features", external_props.externalMemoryProperties.externalMemoryFeatures);

        AHardwareBuffer_Desc desc = {};
        desc.width = kWidth;
        desc.height = kHeight;
        desc.layers = 1;
        desc.format = AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM;
        desc.usage = AHARDWAREBUFFER_USAGE_CPU_READ_OFTEN | AHARDWAREBUFFER_USAGE_CPU_WRITE_OFTEN |
                     AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE | AHARDWAREBUFFER_USAGE_GPU_FRAMEBUFFER;
        int alloc_rc = AHardwareBuffer_allocate(&desc, &ahb);
        json.Field("allocate_rc", alloc_rc);
        if (alloc_rc == 0) {
            cleanup.Add([=] { AHardwareBuffer_release(ahb); });
            AHardwareBuffer_Desc got = {};
            AHardwareBuffer_describe(ahb, &got);
            json.Field("stride_pixels", got.stride);

            VkAndroidHardwareBufferFormatPropertiesANDROID ahb_format = {
                VK_STRUCTURE_TYPE_ANDROID_HARDWARE_BUFFER_FORMAT_PROPERTIES_ANDROID};
            VkAndroidHardwareBufferPropertiesANDROID ahb_props = {
                VK_STRUCTURE_TYPE_ANDROID_HARDWARE_BUFFER_PROPERTIES_ANDROID};
            ahb_props.pNext = &ahb_format;
            VkResult props_rc = GetAndroidHardwareBufferPropertiesANDROID(device, ahb, &ahb_props);
            json.Field("get_properties", static_cast<int>(props_rc));
            if (props_rc == VK_SUCCESS) {
                json.Field("vk_format", static_cast<int>(ahb_format.format));
                json.Field("external_format", ahb_format.externalFormat);
                json.Hex("format_features", ahb_format.formatFeatures);
                json.Field("allocation_size", static_cast<uint64_t>(ahb_props.allocationSize));
                json.Hex("memory_type_bits", ahb_props.memoryTypeBits);

                VkExternalMemoryImageCreateInfo external_image = {
                    VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_IMAGE_CREATE_INFO};
                external_image.handleTypes = VK_EXTERNAL_MEMORY_HANDLE_TYPE_ANDROID_HARDWARE_BUFFER_BIT_ANDROID;
                VkImageCreateInfo image_info = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
                image_info.pNext = &external_image;
                image_info.imageType = VK_IMAGE_TYPE_2D;
                image_info.format = VK_FORMAT_R8G8B8A8_UNORM;
                image_info.extent = {kWidth, kHeight, 1};
                image_info.mipLevels = 1;
                image_info.arrayLayers = 1;
                image_info.samples = VK_SAMPLE_COUNT_1_BIT;
                image_info.tiling = VK_IMAGE_TILING_OPTIMAL;
                image_info.usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
                image_info.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
                VkResult image_rc = CreateImage(device, &image_info, nullptr, &image);
                json.Field("create_image", static_cast<int>(image_rc));
                if (image_rc == VK_SUCCESS) {
                    uint32_t type_index = 0;
                    while (type_index < 32 && !(ahb_props.memoryTypeBits & (1u << type_index))) ++type_index;
                    VkMemoryDedicatedAllocateInfo dedicated = {VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO};
                    dedicated.image = image;
                    VkImportAndroidHardwareBufferInfoANDROID import_info = {
                        VK_STRUCTURE_TYPE_IMPORT_ANDROID_HARDWARE_BUFFER_INFO_ANDROID};
                    import_info.pNext = &dedicated;
                    import_info.buffer = ahb;
                    VkMemoryAllocateInfo alloc_info = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
                    alloc_info.pNext = &import_info;
                    alloc_info.allocationSize = ahb_props.allocationSize;
                    alloc_info.memoryTypeIndex = type_index;
                    VkResult memory_rc = AllocateMemory(device, &alloc_info, nullptr, &image_memory);
                    json.Field("import_memory", static_cast<int>(memory_rc));
                    if (memory_rc == VK_SUCCESS) {
                        VkResult bind_rc = BindImageMemory(device, image, image_memory, 0);
                        json.Field("bind_image_memory", static_cast<int>(bind_rc));
                        target_is_ahb = bind_rc == VK_SUCCESS;
                    }
                    if (!target_is_ahb) {
                        if (image_memory != VK_NULL_HANDLE) FreeMemory(device, image_memory, nullptr);
                        DestroyImage(device, image, nullptr);
                        image = VK_NULL_HANDLE;
                        image_memory = VK_NULL_HANDLE;
                    }
                }
            }
        }
    }
    json.Field("imported_as_render_target", target_is_ahb);
    json.EndObject();

    if (!target_is_ahb) {
        // Fall back to a driver-allocated image so the benchmark still produces numbers.
        VkImageCreateInfo image_info = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
        image_info.imageType = VK_IMAGE_TYPE_2D;
        image_info.format = VK_FORMAT_R8G8B8A8_UNORM;
        image_info.extent = {kWidth, kHeight, 1};
        image_info.mipLevels = 1;
        image_info.arrayLayers = 1;
        image_info.samples = VK_SAMPLE_COUNT_1_BIT;
        image_info.tiling = VK_IMAGE_TILING_OPTIMAL;
        image_info.usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
        if (CreateImage(device, &image_info, nullptr, &image) != VK_SUCCESS) {
            json.Field("error", "render target creation failed");
            json.EndObject();
            return json.str();
        }
        VkMemoryRequirements requirements = {};
        GetImageMemoryRequirements(device, image, &requirements);
        uint32_t type_index = 0;
        while (type_index < memory.memoryTypeCount && !(requirements.memoryTypeBits & (1u << type_index))) {
            ++type_index;
        }
        VkMemoryAllocateInfo alloc_info = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
        alloc_info.allocationSize = requirements.size;
        alloc_info.memoryTypeIndex = type_index;
        if (AllocateMemory(device, &alloc_info, nullptr, &image_memory) != VK_SUCCESS ||
            BindImageMemory(device, image, image_memory, 0) != VK_SUCCESS) {
            json.Field("error", "render target memory allocation failed");
            json.EndObject();
            return json.str();
        }
    }
    cleanup.Add([=] {
        DestroyImage(device, image, nullptr);
        FreeMemory(device, image_memory, nullptr);
    });

    // ---- Pipeline ----------------------------------------------------------------------------
    VkImageViewCreateInfo view_info = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO};
    view_info.image = image;
    view_info.viewType = VK_IMAGE_VIEW_TYPE_2D;
    view_info.format = VK_FORMAT_R8G8B8A8_UNORM;
    view_info.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
    VkImageView view = VK_NULL_HANDLE;
    CreateImageView(device, &view_info, nullptr, &view);
    cleanup.Add([=] { DestroyImageView(device, view, nullptr); });

    VkAttachmentDescription attachment = {};
    attachment.format = VK_FORMAT_R8G8B8A8_UNORM;
    attachment.samples = VK_SAMPLE_COUNT_1_BIT;
    attachment.loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
    attachment.storeOp = VK_ATTACHMENT_STORE_OP_STORE;
    attachment.stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE;
    attachment.stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
    attachment.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    attachment.finalLayout = VK_IMAGE_LAYOUT_GENERAL;
    VkAttachmentReference color_ref = {0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL};
    VkSubpassDescription subpass = {};
    subpass.pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS;
    subpass.colorAttachmentCount = 1;
    subpass.pColorAttachments = &color_ref;
    VkRenderPassCreateInfo pass_info = {VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO};
    pass_info.attachmentCount = 1;
    pass_info.pAttachments = &attachment;
    pass_info.subpassCount = 1;
    pass_info.pSubpasses = &subpass;
    VkRenderPass render_pass = VK_NULL_HANDLE;
    CreateRenderPass(device, &pass_info, nullptr, &render_pass);
    cleanup.Add([=] { DestroyRenderPass(device, render_pass, nullptr); });

    VkFramebufferCreateInfo fb_info = {VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO};
    fb_info.renderPass = render_pass;
    fb_info.attachmentCount = 1;
    fb_info.pAttachments = &view;
    fb_info.width = kWidth;
    fb_info.height = kHeight;
    fb_info.layers = 1;
    VkFramebuffer framebuffer = VK_NULL_HANDLE;
    CreateFramebuffer(device, &fb_info, nullptr, &framebuffer);
    cleanup.Add([=] { DestroyFramebuffer(device, framebuffer, nullptr); });

    auto make_shader = [&](const uint32_t* code, size_t bytes) {
        VkShaderModuleCreateInfo info = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO};
        info.codeSize = bytes;
        info.pCode = code;
        VkShaderModule module = VK_NULL_HANDLE;
        CreateShaderModule(device, &info, nullptr, &module);
        return module;
    };
    VkShaderModule vert = make_shader(kBenchVertSpv, sizeof(kBenchVertSpv));
    VkShaderModule frag = make_shader(kBenchFragSpv, sizeof(kBenchFragSpv));
    cleanup.Add([=] {
        DestroyShaderModule(device, vert, nullptr);
        DestroyShaderModule(device, frag, nullptr);
    });

    struct PushConstants {
        int32_t iterations;
        float time;
    };
    VkPushConstantRange push_range = {VK_SHADER_STAGE_FRAGMENT_BIT, 0, sizeof(PushConstants)};
    VkPipelineLayoutCreateInfo layout_info = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
    layout_info.pushConstantRangeCount = 1;
    layout_info.pPushConstantRanges = &push_range;
    VkPipelineLayout pipeline_layout = VK_NULL_HANDLE;
    CreatePipelineLayout(device, &layout_info, nullptr, &pipeline_layout);
    cleanup.Add([=] { DestroyPipelineLayout(device, pipeline_layout, nullptr); });

    VkPipelineShaderStageCreateInfo stages[2] = {};
    stages[0].sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
    stages[0].stage = VK_SHADER_STAGE_VERTEX_BIT;
    stages[0].module = vert;
    stages[0].pName = "main";
    stages[1].sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
    stages[1].stage = VK_SHADER_STAGE_FRAGMENT_BIT;
    stages[1].module = frag;
    stages[1].pName = "main";
    VkPipelineVertexInputStateCreateInfo vertex_input = {VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
    VkPipelineInputAssemblyStateCreateInfo assembly = {VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO};
    assembly.topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
    VkViewport viewport = {0, 0, static_cast<float>(kWidth), static_cast<float>(kHeight), 0, 1};
    VkRect2D scissor = {{0, 0}, {kWidth, kHeight}};
    VkPipelineViewportStateCreateInfo viewport_state = {VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO};
    viewport_state.viewportCount = 1;
    viewport_state.pViewports = &viewport;
    viewport_state.scissorCount = 1;
    viewport_state.pScissors = &scissor;
    VkPipelineRasterizationStateCreateInfo raster = {VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO};
    raster.polygonMode = VK_POLYGON_MODE_FILL;
    raster.cullMode = VK_CULL_MODE_NONE;
    raster.frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE;
    raster.lineWidth = 1.0f;
    VkPipelineMultisampleStateCreateInfo multisample = {VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO};
    multisample.rasterizationSamples = VK_SAMPLE_COUNT_1_BIT;
    VkPipelineColorBlendAttachmentState blend_attachment = {};
    blend_attachment.colorWriteMask = VK_COLOR_COMPONENT_R_BIT | VK_COLOR_COMPONENT_G_BIT |
                                      VK_COLOR_COMPONENT_B_BIT | VK_COLOR_COMPONENT_A_BIT;
    VkPipelineColorBlendStateCreateInfo blend = {VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO};
    blend.attachmentCount = 1;
    blend.pAttachments = &blend_attachment;
    VkGraphicsPipelineCreateInfo pipeline_info = {VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO};
    pipeline_info.stageCount = 2;
    pipeline_info.pStages = stages;
    pipeline_info.pVertexInputState = &vertex_input;
    pipeline_info.pInputAssemblyState = &assembly;
    pipeline_info.pViewportState = &viewport_state;
    pipeline_info.pRasterizationState = &raster;
    pipeline_info.pMultisampleState = &multisample;
    pipeline_info.pColorBlendState = &blend;
    pipeline_info.layout = pipeline_layout;
    pipeline_info.renderPass = render_pass;
    VkPipeline pipeline = VK_NULL_HANDLE;
    const double pipeline_start = NowMs();
    result = CreateGraphicsPipelines(device, VK_NULL_HANDLE, 1, &pipeline_info, nullptr, &pipeline);
    json.Field("pipeline_compile_ms", NowMs() - pipeline_start);
    if (result != VK_SUCCESS) {
        json.Field("error", "vkCreateGraphicsPipelines failed: " + std::to_string(result));
        json.EndObject();
        return json.str();
    }
    cleanup.Add([=] { DestroyPipeline(device, pipeline, nullptr); });

    VkCommandPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    pool_info.flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT;
    pool_info.queueFamilyIndex = queue_family;
    VkCommandPool pool = VK_NULL_HANDLE;
    CreateCommandPool(device, &pool_info, nullptr, &pool);
    cleanup.Add([=] { DestroyCommandPool(device, pool, nullptr); });
    VkCommandBufferAllocateInfo cb_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO};
    cb_info.commandPool = pool;
    cb_info.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    cb_info.commandBufferCount = 1;
    VkCommandBuffer cmd = VK_NULL_HANDLE;
    AllocateCommandBuffers(device, &cb_info, &cmd);

    auto record_frame = [&](int iterations, float time) {
        ResetCommandBuffer(cmd, 0);
        VkCommandBufferBeginInfo begin = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        begin.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
        BeginCommandBuffer(cmd, &begin);
        VkClearValue clear = {};
        VkRenderPassBeginInfo pass_begin = {VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO};
        pass_begin.renderPass = render_pass;
        pass_begin.framebuffer = framebuffer;
        pass_begin.renderArea = scissor;
        pass_begin.clearValueCount = 1;
        pass_begin.pClearValues = &clear;
        CmdBeginRenderPass(cmd, &pass_begin, VK_SUBPASS_CONTENTS_INLINE);
        CmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
        PushConstants pc = {iterations, time};
        CmdPushConstants(cmd, pipeline_layout, VK_SHADER_STAGE_FRAGMENT_BIT, 0, sizeof(pc), &pc);
        CmdDraw(cmd, 3, 1, 0, 0);
        CmdEndRenderPass(cmd);
        EndCommandBuffer(cmd);
    };
    auto submit = [&](VkFence fence) {
        VkSubmitInfo submit_info = {VK_STRUCTURE_TYPE_SUBMIT_INFO};
        submit_info.commandBufferCount = 1;
        submit_info.pCommandBuffers = &cmd;
        return QueueSubmit(queue, 1, &submit_info, fence);
    };

    // ---- Render once, export the completion fence as a sync_file, read back through the AHB --
    json.BeginObject("render_and_sync");
    {
        VkExportFenceCreateInfo export_info = {VK_STRUCTURE_TYPE_EXPORT_FENCE_CREATE_INFO};
        export_info.handleTypes = VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT;
        VkFenceCreateInfo fence_info = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
        const bool can_export = has_fence_fd && GetFenceFdKHR != nullptr;
        if (can_export) fence_info.pNext = &export_info;
        VkFence fence = VK_NULL_HANDLE;
        CreateFence(device, &fence_info, nullptr, &fence);

        record_frame(0, 0.0f);
        VkResult submit_rc = submit(fence);
        json.Field("submit", static_cast<int>(submit_rc));

        int sync_fd = -1;
        if (can_export && submit_rc == VK_SUCCESS) {
            VkFenceGetFdInfoKHR get_info = {VK_STRUCTURE_TYPE_FENCE_GET_FD_INFO_KHR};
            get_info.fence = fence;
            get_info.handleType = VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT;
            VkResult export_rc = GetFenceFdKHR(device, &get_info, &sync_fd);
            json.Field("export_sync_fd", static_cast<int>(export_rc));
            // -1 with VK_SUCCESS means "already signalled", which is a valid sync_file result.
            json.Field("sync_fd_is_file", sync_fd >= 0);
            if (sync_fd >= 0) {
                sync_file_info info = {};
                if (ioctl(sync_fd, SYNC_IOC_FILE_INFO, &info) == 0) {
                    json.Field("sync_file_name", info.name);
                    json.Field("sync_file_status_at_export", info.status);
                    json.Field("sync_file_num_fences", info.num_fences);
                } else {
                    json.Field("sync_file_info_error", strerror(errno));
                }
                sync_merge_data merge = {};
                strncpy(merge.name, "spatialvbox-stage0", sizeof(merge.name) - 1);
                merge.fd2 = sync_fd;
                if (ioctl(sync_fd, SYNC_IOC_MERGE, &merge) == 0) {
                    json.Field("sync_file_merge", true);
                    close(merge.fence);
                } else {
                    json.Field("sync_file_merge", false);
                }
                const double wait_start = NowMs();
                pollfd pfd = {sync_fd, POLLIN, 0};
                int poll_rc = poll(&pfd, 1, 2000);
                json.Field("sync_file_poll_signalled", poll_rc == 1);
                json.Field("sync_file_wait_ms", NowMs() - wait_start);
            }
        } else {
            WaitForFences(device, 1, &fence, VK_TRUE, 2000000000ull);
        }

        if (target_is_ahb) {
            // Hand the fence to gralloc: AHardwareBuffer_lock waits on it and takes ownership.
            void* mapped = nullptr;
            int32_t bytes_per_pixel = 0, bytes_per_stride = 0;
            const int lock_fence = sync_fd >= 0 ? dup(sync_fd) : -1;
            int lock_rc = AHardwareBuffer_lockAndGetInfo(ahb, AHARDWAREBUFFER_USAGE_CPU_READ_OFTEN, lock_fence, nullptr,
                                                         &mapped, &bytes_per_pixel, &bytes_per_stride);
            json.Field("ahb_cpu_lock_rc", lock_rc);
            if (lock_rc == 0) {
                const uint8_t* pixel = static_cast<const uint8_t*>(mapped) +
                                       static_cast<size_t>(bytes_per_stride) * (kHeight / 2) + (kWidth / 2) * 4;
                char rgba[32];
                snprintf(rgba, sizeof(rgba), "%u,%u,%u,%u", pixel[0], pixel[1], pixel[2], pixel[3]);
                json.Field("center_pixel_rgba", rgba);
                json.Field("expected_rgba", "64,128,191,255 (+-1)");
                auto near = [](int value, int want) { return value >= want - 1 && value <= want + 1; };
                json.Field("readback_matches",
                           near(pixel[0], 64) && near(pixel[1], 128) && near(pixel[2], 191) && pixel[3] == 255);
                AHardwareBuffer_unlock(ahb, nullptr);
            }
        }
        if (sync_fd >= 0) close(sync_fd);
        WaitForFences(device, 1, &fence, VK_TRUE, 2000000000ull);
        DestroyFence(device, fence, nullptr);

        // Read the same pixel back through the driver (vkCmdCopyImageToBuffer). Comparing this with
        // the CPU view of the AHardwareBuffer separates "the driver rendered wrongly" from "the
        // driver and gralloc disagree about the buffer layout".
        VkBufferCreateInfo buffer_info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
        buffer_info.size = 4;
        buffer_info.usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT;
        VkBuffer readback = VK_NULL_HANDLE;
        VkDeviceMemory readback_memory = VK_NULL_HANDLE;
        if (CreateBuffer(device, &buffer_info, nullptr, &readback) == VK_SUCCESS) {
            VkMemoryRequirements requirements = {};
            GetBufferMemoryRequirements(device, readback, &requirements);
            const VkMemoryPropertyFlags wanted =
                VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
            uint32_t type_index = UINT32_MAX;
            for (uint32_t i = 0; i < memory.memoryTypeCount; ++i) {
                if ((requirements.memoryTypeBits & (1u << i)) &&
                    (memory.memoryTypes[i].propertyFlags & wanted) == wanted) {
                    type_index = i;
                    break;
                }
            }
            VkMemoryAllocateInfo alloc_info = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
            alloc_info.allocationSize = requirements.size;
            alloc_info.memoryTypeIndex = type_index;
            void* mapped = nullptr;
            if (type_index != UINT32_MAX && AllocateMemory(device, &alloc_info, nullptr, &readback_memory) == VK_SUCCESS &&
                BindBufferMemory(device, readback, readback_memory, 0) == VK_SUCCESS &&
                MapMemory(device, readback_memory, 0, 4, 0, &mapped) == VK_SUCCESS) {
                ResetCommandBuffer(cmd, 0);
                VkCommandBufferBeginInfo begin = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
                begin.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
                BeginCommandBuffer(cmd, &begin);
                VkBufferImageCopy region = {};
                region.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
                region.imageOffset = {static_cast<int32_t>(kWidth / 2), static_cast<int32_t>(kHeight / 2), 0};
                region.imageExtent = {1, 1, 1};
                CmdCopyImageToBuffer(cmd, image, VK_IMAGE_LAYOUT_GENERAL, readback, 1, &region);
                EndCommandBuffer(cmd);
                VkFenceCreateInfo copy_fence_info = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
                VkFence copy_fence = VK_NULL_HANDLE;
                CreateFence(device, &copy_fence_info, nullptr, &copy_fence);
                if (submit(copy_fence) == VK_SUCCESS &&
                    WaitForFences(device, 1, &copy_fence, VK_TRUE, 2000000000ull) == VK_SUCCESS) {
                    const uint8_t* pixel = static_cast<const uint8_t*>(mapped);
                    char rgba[32];
                    snprintf(rgba, sizeof(rgba), "%u,%u,%u,%u", pixel[0], pixel[1], pixel[2], pixel[3]);
                    json.Field("vulkan_readback_rgba", rgba);
                    auto near = [](int value, int want) { return value >= want - 1 && value <= want + 1; };
                    json.Field("vulkan_readback_matches",
                               near(pixel[0], 64) && near(pixel[1], 128) && near(pixel[2], 191) && pixel[3] == 255);
                }
                DestroyFence(device, copy_fence, nullptr);
            }
            if (readback_memory != VK_NULL_HANDLE) FreeMemory(device, readback_memory, nullptr);
            DestroyBuffer(device, readback, nullptr);
        }
    }
    json.EndObject();

    // ---- 1080p micro-benchmark ---------------------------------------------------------------
    if (run_benchmark) {
        VkFenceCreateInfo fence_info = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
        VkFence fence = VK_NULL_HANDLE;
        CreateFence(device, &fence_info, nullptr, &fence);
        auto run = [&](int iterations, int warmup, int frames) {
            std::vector<double> samples;
            samples.reserve(frames);
            for (int i = 0; i < warmup + frames; ++i) {
                record_frame(iterations, static_cast<float>(i) * 0.016f);
                const double start = NowMs();
                if (submit(fence) != VK_SUCCESS) break;
                if (WaitForFences(device, 1, &fence, VK_TRUE, 5000000000ull) != VK_SUCCESS) break;
                const double elapsed = NowMs() - start;
                ResetFences(device, 1, &fence);
                if (i >= warmup) samples.push_back(elapsed);
            }
            return Summarize(std::move(samples));
        };
        json.BeginObject("benchmark_1080p");
        json.Field("target", target_is_ahb ? "linear AHardwareBuffer" : "driver-allocated image");
        json.Field("method", "full-screen triangle, submit -> fence signalled, one frame in flight");
        WriteStats(json, "light", 1, run(1, 30, 240));
        WriteStats(json, "medium", 64, run(64, 20, 180));
        WriteStats(json, "heavy", 256, run(256, 10, 90));
        json.EndObject();
        DestroyFence(device, fence, nullptr);
    }

    json.Field("completed", true);
    json.EndObject();
    return json.str();
}
