// Output presenter on the vendor (Adreno) Vulkan driver: one swapchain on the android.view.Surface
// handed over by the UI process (VK_KHR_android_surface), one textured draw per presented frame.
//
// Why it exists next to the EGL presenter: the vendor EGL imports AHardwareBuffers only, so a
// dma-buf the GUEST allocated (every image of a stock Mesa swapchain) had to be mapped and
// copied by the CPU. The vendor Vulkan driver has VK_EXT_external_memory_dma_buf, so the same
// buffer can be imported and sampled where it is:
//
//   in place   the dma-buf becomes a linear-tiling VkImage when the driver's own linear layout
//              (row pitch, offset, size) is exactly the client's; the blit samples client memory;
//   GPU copy   otherwise it becomes a VkBuffer and one vkCmdCopyBufferToImage (which takes the
//              client's row length explicitly) moves it into a sampled image.
//
// Either way no pixel passes through the CPU. The client's rendering is waited for on the GPU:
// its sync_file is imported as a SYNC_FD semaphore the blit's submission waits on.
//
// Colour: the swapchain is R8G8B8A8_UNORM in the sRGB non-linear colour space (the same
// ADATASPACE_SRGB the EGL presenter sets) and nothing converts, so guest pixel values reach the
// compositor unchanged. No C++ runtime is used (no exceptions, RTTI, STL).

#include "vk_presenter.h"

#define VK_USE_PLATFORM_ANDROID_KHR 1
#include <vulkan/vulkan.h>

#include <android/data_space.h>
#include <android/hardware_buffer.h>
#include <android/log.h>
#include <android/native_window.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/system_properties.h>
#include <time.h>
#include <unistd.h>

#include "blit_spv.h"

#define LOG_TAG "SVBoxDisplay"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, LOG_TAG, __VA_ARGS__)
#define LOGW(...) __android_log_print(ANDROID_LOG_WARN, LOG_TAG, __VA_ARGS__)

// Shared with buffers.cpp.
extern "C" AHardwareBuffer* svb_buffer(svb* b, int index);
extern "C" int svb_width(svb* b);
extern "C" int svb_height(svb* b);

namespace {

constexpr int kMaxBuffers = 4;
// The buffer queue decides how many images a swapchain has (8 in FIFO / 9 in mailbox on PICO; 3 on standard Android).
constexpr int kMaxSwapImages = 32;
// Mesa Turnip Wayland mailbox swapchains allocate up to 5-6 dma-bufs; keep 8 cache slots so steady-state
// game frames never trigger LRU eviction + WaitIdle + re-import stalls.
constexpr int kMaxDmabufs = 8;
constexpr int kFramesInFlight = 2;
constexpr int kMaxRegions = 32;
constexpr uint32_t kFourccArgb = 0x34325241;  // 'AR24': B, G, R, A in memory
constexpr uint32_t kFourccXrgb = 0x34325258;  // 'XR24'
constexpr uint32_t kFourccAbgr = 0x34324241;  // 'AB24': R, G, B, A in memory
constexpr uint32_t kFourccXbgr = 0x34324258;  // 'XB24'

// Diagnostic switches, read from the debug property `debug.svbox.vk` (bit mask, default 0):
//   1  do not ask for a high-priority queue
//   2  do not use VK_KHR_incremental_present
//   4  force VK_PRESENT_MODE_FIFO_KHR instead of MAILBOX
// They exist to tell driver behaviours apart on a device without rebuilding.
int DebugFlags() {
    char value[PROP_VALUE_MAX] = {0};
    if (__system_property_get("debug.svbox.vk", value) <= 0) return 0;
    return atoi(value);
}

int64_t NowMicros() {
    timespec ts{};
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return static_cast<int64_t>(ts.tv_sec) * 1000000 + ts.tv_nsec / 1000;
}

void SetError(char* error, int error_len, const char* what, int code = 0) {
    if (error == nullptr || error_len <= 0) return;
    if (code != 0) {
        snprintf(error, static_cast<size_t>(error_len), "%s (VkResult %d)", what, code);
    } else {
        snprintf(error, static_cast<size_t>(error_len), "%s", what);
    }
}

VkFormat FormatOfFourcc(uint32_t fourcc) {
    switch (fourcc) {
        case kFourccArgb:
        case kFourccXrgb:
            return VK_FORMAT_B8G8R8A8_UNORM;
        case kFourccAbgr:
        case kFourccXbgr:
            return VK_FORMAT_R8G8B8A8_UNORM;
        default:
            return VK_FORMAT_UNDEFINED;
    }
}

bool HasName(const VkExtensionProperties* list, uint32_t count, const char* name) {
    for (uint32_t i = 0; i < count; ++i) {
        if (strcmp(list[i].extensionName, name) == 0) return true;
    }
    return false;
}

// Something the blit can sample: an image, its view and one descriptor set per filter.
struct Source {
    VkImage image;
    VkDeviceMemory memory;
    VkImageView view;
    VkDescriptorSet linear;
    VkDescriptorSet nearest;
    VkFormat format;
    int width;
    int height;
    bool ready;  // the image has been moved to SHADER_READ_ONLY at least once
};

struct Dmabuf {
    uint64_t key;
    uint64_t used;  // frame counter of the last use, for eviction
    int mode;       // VKP_DMABUF_*
    Source source;  // IN_PLACE: the imported image
    VkBuffer buffer;  // GPU_COPY: the imported buffer
    VkDeviceMemory buffer_memory;
    int width;
    int height;
    int stride_bytes;
    int offset_bytes;
    VkFormat format;
};

struct Caps {
    bool swapchain;
    bool memory_fd;
    bool dma_buf;
    bool semaphore_fd;
    bool ahb;
    bool queue_family_foreign;
    bool incremental_present;
    bool global_priority_khr;
    bool global_priority_ext;
};

struct FrameSlot {
    VkCommandBuffer cmd;
    VkFence fence;
    bool fence_pending;
    VkSemaphore acquire_sem;
    VkSemaphore render_sem;
    VkSemaphore retired_sync;  // imported sync_file semaphore of this slot's frame in flight
    Source landing;            // per-slot GPU-copy landing image so frame N overlaps frame N-1
};

}  // namespace

// Plain data, allocated zeroed: every Vulkan "null" handle is zero.
struct vkp {
    ANativeWindow* window;
    VkInstance instance;
    VkPhysicalDevice gpu;
    VkDevice device;
    VkQueue queue;
    uint32_t queue_family;
    Caps caps;
    VkPhysicalDeviceMemoryProperties memory_props;
    char device_name[128];
    uint32_t api_version;
    uint32_t driver_version;

    VkSurfaceKHR surface;
    VkSwapchainKHR swapchain;
    VkExtent2D extent;
    VkPresentModeKHR present_mode;
    VkCompositeAlphaFlagBitsKHR composite_alpha;
    uint32_t image_count;
    VkImage images[kMaxSwapImages];
    VkImageView views[kMaxSwapImages];
    VkFramebuffer framebuffers[kMaxSwapImages];

    VkRenderPass pass_present;   // final layout PRESENT_SRC
    VkRenderPass pass_readback;  // final layout TRANSFER_SRC
    VkDescriptorSetLayout set_layout;
    VkPipelineLayout pipeline_layout;
    VkPipeline pipeline;
    VkDescriptorPool pool;
    VkSampler sampler_linear;
    VkSampler sampler_nearest;

    VkCommandPool cmd_pool;
    FrameSlot slots[kFramesInFlight];
    int slot_index;
    VkCommandBuffer cmd;  // active slot's command buffer while recording

    // The shared-memory desktop: a CPU-written buffer and the image it is copied into.
    Source staging;
    VkBuffer staging_buffer;
    VkDeviceMemory staging_memory;
    uint8_t* staging_map;
    int src_width;
    int src_height;
    VkBufferImageCopy regions[kMaxRegions];
    int region_count;

    // Host-allocated scanout buffers (AHardwareBuffer), sampled in place.
    svb* imported;
    Source buffers[kMaxBuffers];

    // Client-allocated dma-bufs.
    Dmabuf dmabufs[kMaxDmabufs];

    // Extension entry points.
    PFN_vkGetMemoryFdPropertiesKHR GetMemoryFdProperties;
    PFN_vkImportSemaphoreFdKHR ImportSemaphoreFd;
    PFN_vkGetAndroidHardwareBufferPropertiesANDROID GetAhbProperties;

    uint64_t frames;
    uint64_t dmabuf_imports;
    uint64_t dmabuf_in_place_frames;
    uint64_t dmabuf_gpu_copy_frames;
    uint64_t dmabuf_import_failures;
    uint64_t sync_gpu_waits;
    uint64_t sync_cpu_waits;
    uint64_t swapchain_recreates;
    uint64_t cpu_upload_bytes;
    char dmabuf_note[160];

    char info[896];
    char stats[640];
};

namespace {

uint32_t FindMemoryType(vkp* p, uint32_t bits, VkMemoryPropertyFlags wanted) {
    for (uint32_t i = 0; i < p->memory_props.memoryTypeCount; ++i) {
        if ((bits & (1u << i)) != 0 && (p->memory_props.memoryTypes[i].propertyFlags & wanted) == wanted) return i;
    }
    return UINT32_MAX;
}

FrameSlot* ActiveSlot(vkp* p) { return &p->slots[p->slot_index]; }

void WaitSlot(vkp* p, FrameSlot* slot) {
    if (slot->fence_pending) {
        vkWaitForFences(p->device, 1, &slot->fence, VK_TRUE, 2000000000ull);
        vkResetFences(p->device, 1, &slot->fence);
        slot->fence_pending = false;
    }
    if (slot->retired_sync != VK_NULL_HANDLE) {
        vkDestroySemaphore(p->device, slot->retired_sync, nullptr);
        slot->retired_sync = VK_NULL_HANDLE;
    }
}

void WaitIdle(vkp* p) {
    for (int i = 0; i < kFramesInFlight; ++i) {
        WaitSlot(p, &p->slots[i]);
    }
}

void DestroySource(vkp* p, Source* s) {
    if (s->linear != VK_NULL_HANDLE) vkFreeDescriptorSets(p->device, p->pool, 1, &s->linear);
    if (s->nearest != VK_NULL_HANDLE) vkFreeDescriptorSets(p->device, p->pool, 1, &s->nearest);
    if (s->view != VK_NULL_HANDLE) vkDestroyImageView(p->device, s->view, nullptr);
    if (s->image != VK_NULL_HANDLE) vkDestroyImage(p->device, s->image, nullptr);
    if (s->memory != VK_NULL_HANDLE) vkFreeMemory(p->device, s->memory, nullptr);
    memset(s, 0, sizeof(*s));
}

// Creates the view and the two descriptor sets of a source whose image and memory are bound.
bool FinishSource(vkp* p, Source* s) {
    VkImageViewCreateInfo view{};
    view.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
    view.image = s->image;
    view.viewType = VK_IMAGE_VIEW_TYPE_2D;
    view.format = s->format;
    view.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
    if (vkCreateImageView(p->device, &view, nullptr, &s->view) != VK_SUCCESS) return false;
    VkDescriptorSetAllocateInfo alloc{};
    alloc.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO;
    alloc.descriptorPool = p->pool;
    alloc.descriptorSetCount = 1;
    alloc.pSetLayouts = &p->set_layout;
    if (vkAllocateDescriptorSets(p->device, &alloc, &s->linear) != VK_SUCCESS) return false;
    if (vkAllocateDescriptorSets(p->device, &alloc, &s->nearest) != VK_SUCCESS) return false;
    VkDescriptorImageInfo images[2]{};
    images[0] = {p->sampler_linear, s->view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL};
    images[1] = {p->sampler_nearest, s->view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL};
    VkWriteDescriptorSet writes[2]{};
    for (int i = 0; i < 2; ++i) {
        writes[i].sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET;
        writes[i].dstSet = i == 0 ? s->linear : s->nearest;
        writes[i].descriptorCount = 1;
        writes[i].descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
        writes[i].pImageInfo = &images[i];
    }
    vkUpdateDescriptorSets(p->device, 2, writes, 0, nullptr);
    return true;
}

// A device-local image this presenter owns (staging, landing, readback targets).
bool CreateOwnedImage(vkp* p, int width, int height, VkFormat format, VkImageUsageFlags usage, Source* out, bool sampled) {
    memset(out, 0, sizeof(*out));
    out->format = format;
    out->width = width;
    out->height = height;
    VkImageCreateInfo info{};
    info.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
    info.imageType = VK_IMAGE_TYPE_2D;
    info.format = format;
    info.extent = {static_cast<uint32_t>(width), static_cast<uint32_t>(height), 1};
    info.mipLevels = 1;
    info.arrayLayers = 1;
    info.samples = VK_SAMPLE_COUNT_1_BIT;
    info.tiling = VK_IMAGE_TILING_OPTIMAL;
    info.usage = usage;
    info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    info.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    if (vkCreateImage(p->device, &info, nullptr, &out->image) != VK_SUCCESS) return false;
    VkMemoryRequirements req{};
    vkGetImageMemoryRequirements(p->device, out->image, &req);
    VkMemoryAllocateInfo alloc{};
    alloc.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
    alloc.allocationSize = req.size;
    alloc.memoryTypeIndex = FindMemoryType(p, req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    if (alloc.memoryTypeIndex == UINT32_MAX) alloc.memoryTypeIndex = FindMemoryType(p, req.memoryTypeBits, 0);
    if (alloc.memoryTypeIndex == UINT32_MAX || vkAllocateMemory(p->device, &alloc, nullptr, &out->memory) != VK_SUCCESS ||
        vkBindImageMemory(p->device, out->image, out->memory, 0) != VK_SUCCESS) {
        DestroySource(p, out);
        return false;
    }
    if (sampled && !FinishSource(p, out)) {
        DestroySource(p, out);
        return false;
    }
    return true;
}

void Barrier(vkp* p, VkImage image, VkImageLayout from, VkImageLayout to, VkAccessFlags src_access, VkAccessFlags dst_access,
             VkPipelineStageFlags src_stage, VkPipelineStageFlags dst_stage, uint32_t src_family = VK_QUEUE_FAMILY_IGNORED,
             uint32_t dst_family = VK_QUEUE_FAMILY_IGNORED) {
    VkImageMemoryBarrier barrier{};
    barrier.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER;
    barrier.srcAccessMask = src_access;
    barrier.dstAccessMask = dst_access;
    barrier.oldLayout = from;
    barrier.newLayout = to;
    barrier.srcQueueFamilyIndex = src_family;
    barrier.dstQueueFamilyIndex = dst_family;
    barrier.image = image;
    barrier.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
    vkCmdPipelineBarrier(p->cmd, src_stage, dst_stage, 0, 0, nullptr, 0, nullptr, 1, &barrier);
}

// An imported image is written by someone else (the guest's GPU): take it over from the
// "foreign" queue family, which keeps its contents, instead of a plain UNDEFINED transition.
void AcquireExternal(vkp* p, Source* s) {
    const uint32_t foreign = p->caps.queue_family_foreign ? VK_QUEUE_FAMILY_FOREIGN_EXT : VK_QUEUE_FAMILY_EXTERNAL;
    Barrier(p, s->image, s->ready ? VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL : VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, 0,
            VK_ACCESS_SHADER_READ_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT, foreign, p->queue_family);
    s->ready = true;
}

bool BeginCommands(vkp* p) {
    FrameSlot* slot = ActiveSlot(p);
    WaitSlot(p, slot);
    p->cmd = slot->cmd;
    vkResetCommandBuffer(p->cmd, 0);
    VkCommandBufferBeginInfo begin{};
    begin.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO;
    begin.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    return vkBeginCommandBuffer(p->cmd, &begin) == VK_SUCCESS;
}

void DrawSource(vkp* p, VkRenderPass pass, VkFramebuffer framebuffer, int width, int height, VkDescriptorSet set, float bgr) {
    VkRenderPassBeginInfo begin{};
    begin.sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO;
    begin.renderPass = pass;
    begin.framebuffer = framebuffer;
    begin.renderArea = {{0, 0}, {static_cast<uint32_t>(width), static_cast<uint32_t>(height)}};
    // The triangle covers every pixel, so the clear is never seen; on a tiling GPU it costs
    // nothing and spares the driver loading the previous contents of the image.
    VkClearValue clear{};
    clear.color.float32[3] = 1.0f;
    begin.clearValueCount = 1;
    begin.pClearValues = &clear;
    vkCmdBeginRenderPass(p->cmd, &begin, VK_SUBPASS_CONTENTS_INLINE);
    VkViewport viewport{0.0f, 0.0f, static_cast<float>(width), static_cast<float>(height), 0.0f, 1.0f};
    VkRect2D scissor{{0, 0}, {static_cast<uint32_t>(width), static_cast<uint32_t>(height)}};
    vkCmdSetViewport(p->cmd, 0, 1, &viewport);
    vkCmdSetScissor(p->cmd, 0, 1, &scissor);
    vkCmdBindPipeline(p->cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p->pipeline);
    vkCmdBindDescriptorSets(p->cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, p->pipeline_layout, 0, 1, &set, 0, nullptr);
    vkCmdPushConstants(p->cmd, p->pipeline_layout, VK_SHADER_STAGE_FRAGMENT_BIT, 0, sizeof(float), &bgr);
    vkCmdDraw(p->cmd, 3, 1, 0, 0);
    vkCmdEndRenderPass(p->cmd);
}

void DestroySwapchain(vkp* p) {
    for (uint32_t i = 0; i < p->image_count; ++i) {
        if (p->framebuffers[i] != VK_NULL_HANDLE) vkDestroyFramebuffer(p->device, p->framebuffers[i], nullptr);
        if (p->views[i] != VK_NULL_HANDLE) vkDestroyImageView(p->device, p->views[i], nullptr);
        p->framebuffers[i] = VK_NULL_HANDLE;
        p->views[i] = VK_NULL_HANDLE;
    }
    p->image_count = 0;
    if (p->swapchain != VK_NULL_HANDLE) vkDestroySwapchainKHR(p->device, p->swapchain, nullptr);
    p->swapchain = VK_NULL_HANDLE;
}

VkResult CreateSwapchain(vkp* p) {
    VkSurfaceCapabilitiesKHR caps{};
    VkResult rc = vkGetPhysicalDeviceSurfaceCapabilitiesKHR(p->gpu, p->surface, &caps);
    if (rc != VK_SUCCESS) return rc;

    // Default to MAILBOX (lowest latency, never blocks vkAcquireNextImageKHR against the XR
    // compositor). Set debug.svbox.vk bit 4 to force FIFO for A/B diagnostics.
    VkPresentModeKHR modes[16];
    uint32_t mode_count = 16;
    vkGetPhysicalDeviceSurfacePresentModesKHR(p->gpu, p->surface, &mode_count, modes);
    p->present_mode = VK_PRESENT_MODE_FIFO_KHR;
    if ((DebugFlags() & 4) == 0) {
        for (uint32_t i = 0; i < mode_count; ++i) {
            if (modes[i] == VK_PRESENT_MODE_MAILBOX_KHR) p->present_mode = VK_PRESENT_MODE_MAILBOX_KHR;
        }
    }
    p->composite_alpha = (caps.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR) != 0 ? VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR : VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR;

    VkSwapchainCreateInfoKHR info{};
    info.sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR;
    info.surface = p->surface;
    info.minImageCount = caps.minImageCount < 3 ? 3 : caps.minImageCount;
    if (caps.maxImageCount != 0 && info.minImageCount > caps.maxImageCount) info.minImageCount = caps.maxImageCount;
    info.imageFormat = VK_FORMAT_R8G8B8A8_UNORM;
    info.imageColorSpace = VK_COLOR_SPACE_SRGB_NONLINEAR_KHR;
    info.imageExtent = p->extent;
    info.imageArrayLayers = 1;
    info.imageUsage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
    info.imageSharingMode = VK_SHARING_MODE_EXCLUSIVE;
    // The consumer is a texture, not a rotating panel: draw upright whatever the hint says.
    info.preTransform = (caps.supportedTransforms & VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR) != 0 ? VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR : caps.currentTransform;
    info.compositeAlpha = p->composite_alpha;
    info.presentMode = p->present_mode;
    info.clipped = VK_TRUE;
    rc = vkCreateSwapchainKHR(p->device, &info, nullptr, &p->swapchain);
    if (rc != VK_SUCCESS) return rc;

    // Every image needs a framebuffer: an index beyond the array must never be acquired.
    uint32_t count = 0;
    rc = vkGetSwapchainImagesKHR(p->device, p->swapchain, &count, nullptr);
    if (rc != VK_SUCCESS) return rc;
    if (count == 0 || count > static_cast<uint32_t>(kMaxSwapImages)) {
        LOGW("vulkan: swapchain has %u images, more than the %d this presenter keeps", count, kMaxSwapImages);
        return VK_ERROR_TOO_MANY_OBJECTS;
    }
    rc = vkGetSwapchainImagesKHR(p->device, p->swapchain, &count, p->images);
    if (rc != VK_SUCCESS) return rc;
    p->image_count = count;
    for (uint32_t i = 0; i < count; ++i) {
        VkImageViewCreateInfo view{};
        view.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
        view.image = p->images[i];
        view.viewType = VK_IMAGE_VIEW_TYPE_2D;
        view.format = VK_FORMAT_R8G8B8A8_UNORM;
        view.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
        rc = vkCreateImageView(p->device, &view, nullptr, &p->views[i]);
        if (rc != VK_SUCCESS) return rc;
        VkFramebufferCreateInfo fb{};
        fb.sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO;
        fb.renderPass = p->pass_present;
        fb.attachmentCount = 1;
        fb.pAttachments = &p->views[i];
        fb.width = p->extent.width;
        fb.height = p->extent.height;
        fb.layers = 1;
        rc = vkCreateFramebuffer(p->device, &fb, nullptr, &p->framebuffers[i]);
        if (rc != VK_SUCCESS) return rc;
    }
    return VK_SUCCESS;
}

VkRenderPass CreatePass(vkp* p, VkImageLayout final_layout) {
    VkAttachmentDescription color{};
    color.format = VK_FORMAT_R8G8B8A8_UNORM;
    color.samples = VK_SAMPLE_COUNT_1_BIT;
    color.loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
    color.storeOp = VK_ATTACHMENT_STORE_OP_STORE;
    color.stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE;
    color.stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
    color.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    color.finalLayout = final_layout;
    VkAttachmentReference ref{0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL};
    VkSubpassDescription subpass{};
    subpass.pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS;
    subpass.colorAttachmentCount = 1;
    subpass.pColorAttachments = &ref;
    VkSubpassDependency dependency{};
    dependency.srcSubpass = VK_SUBPASS_EXTERNAL;
    dependency.dstSubpass = 0;
    dependency.srcStageMask = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
    dependency.dstStageMask = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
    dependency.dstAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
    VkRenderPassCreateInfo info{};
    info.sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO;
    info.attachmentCount = 1;
    info.pAttachments = &color;
    info.subpassCount = 1;
    info.pSubpasses = &subpass;
    info.dependencyCount = 1;
    info.pDependencies = &dependency;
    VkRenderPass pass = VK_NULL_HANDLE;
    vkCreateRenderPass(p->device, &info, nullptr, &pass);
    return pass;
}

bool CreatePipeline(vkp* p) {
    VkDescriptorSetLayoutBinding binding{};
    binding.binding = 0;
    binding.descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
    binding.descriptorCount = 1;
    binding.stageFlags = VK_SHADER_STAGE_FRAGMENT_BIT;
    VkDescriptorSetLayoutCreateInfo set_info{};
    set_info.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO;
    set_info.bindingCount = 1;
    set_info.pBindings = &binding;
    if (vkCreateDescriptorSetLayout(p->device, &set_info, nullptr, &p->set_layout) != VK_SUCCESS) return false;

    VkPushConstantRange push{VK_SHADER_STAGE_FRAGMENT_BIT, 0, sizeof(float)};
    VkPipelineLayoutCreateInfo layout_info{};
    layout_info.sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO;
    layout_info.setLayoutCount = 1;
    layout_info.pSetLayouts = &p->set_layout;
    layout_info.pushConstantRangeCount = 1;
    layout_info.pPushConstantRanges = &push;
    if (vkCreatePipelineLayout(p->device, &layout_info, nullptr, &p->pipeline_layout) != VK_SUCCESS) return false;

    // Staging, four scanout buffers, eight dma-bufs, two per-slot landings; two sets each, with headroom.
    VkDescriptorPoolSize pool_size{VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 64};
    VkDescriptorPoolCreateInfo pool_info{};
    pool_info.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO;
    pool_info.flags = VK_DESCRIPTOR_POOL_CREATE_FREE_DESCRIPTOR_SET_BIT;
    pool_info.maxSets = 64;
    pool_info.poolSizeCount = 1;
    pool_info.pPoolSizes = &pool_size;
    if (vkCreateDescriptorPool(p->device, &pool_info, nullptr, &p->pool) != VK_SUCCESS) return false;

    for (int i = 0; i < 2; ++i) {
        VkSamplerCreateInfo sampler{};
        sampler.sType = VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO;
        // 1:1 when the surface matches the source; linear when a window shows a scaled desktop.
        sampler.magFilter = i == 0 ? VK_FILTER_LINEAR : VK_FILTER_NEAREST;
        sampler.minFilter = sampler.magFilter;
        sampler.mipmapMode = VK_SAMPLER_MIPMAP_MODE_NEAREST;
        sampler.addressModeU = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE;
        sampler.addressModeV = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE;
        sampler.addressModeW = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE;
        if (vkCreateSampler(p->device, &sampler, nullptr, i == 0 ? &p->sampler_linear : &p->sampler_nearest) != VK_SUCCESS) return false;
    }

    VkShaderModule vert = VK_NULL_HANDLE, frag = VK_NULL_HANDLE;
    VkShaderModuleCreateInfo module{};
    module.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO;
    module.codeSize = sizeof(kBlitVertSpv);
    module.pCode = kBlitVertSpv;
    if (vkCreateShaderModule(p->device, &module, nullptr, &vert) != VK_SUCCESS) return false;
    module.codeSize = sizeof(kBlitFragSpv);
    module.pCode = kBlitFragSpv;
    if (vkCreateShaderModule(p->device, &module, nullptr, &frag) != VK_SUCCESS) {
        vkDestroyShaderModule(p->device, vert, nullptr);
        return false;
    }
    VkPipelineShaderStageCreateInfo stages[2]{};
    stages[0].sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
    stages[0].stage = VK_SHADER_STAGE_VERTEX_BIT;
    stages[0].module = vert;
    stages[0].pName = "main";
    stages[1].sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
    stages[1].stage = VK_SHADER_STAGE_FRAGMENT_BIT;
    stages[1].module = frag;
    stages[1].pName = "main";
    VkPipelineVertexInputStateCreateInfo vertex_input{};
    vertex_input.sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO;
    VkPipelineInputAssemblyStateCreateInfo assembly{};
    assembly.sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO;
    assembly.topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
    VkPipelineViewportStateCreateInfo viewport{};
    viewport.sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO;
    viewport.viewportCount = 1;
    viewport.scissorCount = 1;
    VkPipelineRasterizationStateCreateInfo raster{};
    raster.sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO;
    raster.polygonMode = VK_POLYGON_MODE_FILL;
    raster.cullMode = VK_CULL_MODE_NONE;
    raster.frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE;
    raster.lineWidth = 1.0f;
    VkPipelineMultisampleStateCreateInfo multisample{};
    multisample.sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO;
    multisample.rasterizationSamples = VK_SAMPLE_COUNT_1_BIT;
    VkPipelineColorBlendAttachmentState attachment{};
    attachment.colorWriteMask = VK_COLOR_COMPONENT_R_BIT | VK_COLOR_COMPONENT_G_BIT | VK_COLOR_COMPONENT_B_BIT | VK_COLOR_COMPONENT_A_BIT;
    VkPipelineColorBlendStateCreateInfo blend{};
    blend.sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO;
    blend.attachmentCount = 1;
    blend.pAttachments = &attachment;
    const VkDynamicState dynamic_states[] = {VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR};
    VkPipelineDynamicStateCreateInfo dynamic{};
    dynamic.sType = VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO;
    dynamic.dynamicStateCount = 2;
    dynamic.pDynamicStates = dynamic_states;
    VkGraphicsPipelineCreateInfo info{};
    info.sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO;
    info.stageCount = 2;
    info.pStages = stages;
    info.pVertexInputState = &vertex_input;
    info.pInputAssemblyState = &assembly;
    info.pViewportState = &viewport;
    info.pRasterizationState = &raster;
    info.pMultisampleState = &multisample;
    info.pColorBlendState = &blend;
    info.pDynamicState = &dynamic;
    info.layout = p->pipeline_layout;
    info.renderPass = p->pass_present;
    const VkResult rc = vkCreateGraphicsPipelines(p->device, VK_NULL_HANDLE, 1, &info, nullptr, &p->pipeline);
    vkDestroyShaderModule(p->device, vert, nullptr);
    vkDestroyShaderModule(p->device, frag, nullptr);
    return rc == VK_SUCCESS;
}

// Creates the instance and the device. `with_surface` adds the window-system extensions.
VkResult CreateDevice(vkp* p, bool with_surface, char* error, int error_len) {
    VkApplicationInfo app{};
    app.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO;
    app.pApplicationName = "SpatialVBox DisplayCore";
    app.apiVersion = VK_API_VERSION_1_1;
    const char* instance_ext[] = {VK_KHR_SURFACE_EXTENSION_NAME, VK_KHR_ANDROID_SURFACE_EXTENSION_NAME};
    VkInstanceCreateInfo instance_info{};
    instance_info.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO;
    instance_info.pApplicationInfo = &app;
    instance_info.enabledExtensionCount = with_surface ? 2 : 0;
    instance_info.ppEnabledExtensionNames = instance_ext;
    VkResult rc = vkCreateInstance(&instance_info, nullptr, &p->instance);
    if (rc != VK_SUCCESS) {
        SetError(error, error_len, "vkCreateInstance failed", rc);
        return rc;
    }
    uint32_t gpu_count = 1;
    rc = vkEnumeratePhysicalDevices(p->instance, &gpu_count, &p->gpu);
    if ((rc != VK_SUCCESS && rc != VK_INCOMPLETE) || gpu_count == 0) {
        SetError(error, error_len, "no Vulkan device", rc);
        return rc != VK_SUCCESS ? rc : VK_ERROR_INITIALIZATION_FAILED;
    }
    VkPhysicalDeviceProperties props{};
    vkGetPhysicalDeviceProperties(p->gpu, &props);
    snprintf(p->device_name, sizeof(p->device_name), "%s", props.deviceName);
    p->api_version = props.apiVersion;
    p->driver_version = props.driverVersion;
    vkGetPhysicalDeviceMemoryProperties(p->gpu, &p->memory_props);

    uint32_t ext_count = 0;
    vkEnumerateDeviceExtensionProperties(p->gpu, nullptr, &ext_count, nullptr);
    VkExtensionProperties* ext = static_cast<VkExtensionProperties*>(calloc(ext_count + 1, sizeof(VkExtensionProperties)));
    if (ext == nullptr) return VK_ERROR_OUT_OF_HOST_MEMORY;
    vkEnumerateDeviceExtensionProperties(p->gpu, nullptr, &ext_count, ext);
    p->caps.swapchain = HasName(ext, ext_count, VK_KHR_SWAPCHAIN_EXTENSION_NAME);
    p->caps.memory_fd = HasName(ext, ext_count, VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME);
    p->caps.dma_buf = p->caps.memory_fd && HasName(ext, ext_count, VK_EXT_EXTERNAL_MEMORY_DMA_BUF_EXTENSION_NAME);
    p->caps.semaphore_fd = HasName(ext, ext_count, VK_KHR_EXTERNAL_SEMAPHORE_FD_EXTENSION_NAME);
    p->caps.ahb = HasName(ext, ext_count, VK_ANDROID_EXTERNAL_MEMORY_ANDROID_HARDWARE_BUFFER_EXTENSION_NAME);
    p->caps.queue_family_foreign = HasName(ext, ext_count, VK_EXT_QUEUE_FAMILY_FOREIGN_EXTENSION_NAME);
    const int debug = DebugFlags();
    p->caps.incremental_present = (debug & 2) == 0 && HasName(ext, ext_count, VK_KHR_INCREMENTAL_PRESENT_EXTENSION_NAME);
    p->caps.global_priority_khr = (debug & 1) == 0 && HasName(ext, ext_count, "VK_KHR_global_priority");
    p->caps.global_priority_ext = (debug & 1) == 0 && HasName(ext, ext_count, "VK_EXT_global_priority");
    free(ext);
    if (with_surface && !p->caps.swapchain) {
        SetError(error, error_len, "the Vulkan driver has no VK_KHR_swapchain");
        return VK_ERROR_EXTENSION_NOT_PRESENT;
    }

    uint32_t family_count = 8;
    VkQueueFamilyProperties families[8];
    vkGetPhysicalDeviceQueueFamilyProperties(p->gpu, &family_count, families);
    p->queue_family = UINT32_MAX;
    for (uint32_t i = 0; i < family_count; ++i) {
        if ((families[i].queueFlags & VK_QUEUE_GRAPHICS_BIT) != 0) {
            p->queue_family = i;
            break;
        }
    }
    if (p->queue_family == UINT32_MAX) {
        SetError(error, error_len, "no graphics queue");
        return VK_ERROR_INITIALIZATION_FAILED;
    }

    const char* names[12];
    uint32_t name_count = 0;
    if (with_surface) names[name_count++] = VK_KHR_SWAPCHAIN_EXTENSION_NAME;
    if (p->caps.memory_fd) names[name_count++] = VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME;
    if (p->caps.dma_buf) names[name_count++] = VK_EXT_EXTERNAL_MEMORY_DMA_BUF_EXTENSION_NAME;
    if (p->caps.semaphore_fd) names[name_count++] = VK_KHR_EXTERNAL_SEMAPHORE_FD_EXTENSION_NAME;
    if (p->caps.queue_family_foreign) names[name_count++] = VK_EXT_QUEUE_FAMILY_FOREIGN_EXTENSION_NAME;
    if (p->caps.ahb) names[name_count++] = VK_ANDROID_EXTERNAL_MEMORY_ANDROID_HARDWARE_BUFFER_EXTENSION_NAME;
    if (with_surface && p->caps.incremental_present) names[name_count++] = VK_KHR_INCREMENTAL_PRESENT_EXTENSION_NAME;
    if (p->caps.global_priority_khr) {
        names[name_count++] = "VK_KHR_global_priority";
    } else if (p->caps.global_priority_ext) {
        names[name_count++] = "VK_EXT_global_priority";
    }

    const float priority = 1.0f;
    // The blit must never wait behind guest rendering: ask for a high-priority queue where the
    // driver offers priorities (the EGL presenter does the same with EGL_IMG_context_priority).
    VkDeviceQueueGlobalPriorityCreateInfoKHR global{};
    global.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_GLOBAL_PRIORITY_CREATE_INFO_KHR;
    global.globalPriority = VK_QUEUE_GLOBAL_PRIORITY_HIGH_KHR;
    VkDeviceQueueCreateInfo queue{};
    queue.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO;
    queue.queueFamilyIndex = p->queue_family;
    queue.queueCount = 1;
    queue.pQueuePriorities = &priority;
    const bool wants_priority = p->caps.global_priority_khr || p->caps.global_priority_ext;
    if (wants_priority) queue.pNext = &global;
    VkDeviceCreateInfo device_info{};
    device_info.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO;
    device_info.queueCreateInfoCount = 1;
    device_info.pQueueCreateInfos = &queue;
    device_info.enabledExtensionCount = name_count;
    device_info.ppEnabledExtensionNames = names;
    rc = vkCreateDevice(p->gpu, &device_info, nullptr, &p->device);
    if (rc == VK_ERROR_NOT_PERMITTED_KHR && wants_priority) {
        // The priority was refused: run at the default one rather than not at all.
        queue.pNext = nullptr;
        p->caps.global_priority_khr = false;
        p->caps.global_priority_ext = false;
        rc = vkCreateDevice(p->gpu, &device_info, nullptr, &p->device);
    }
    if (rc != VK_SUCCESS) {
        SetError(error, error_len, "vkCreateDevice failed", rc);
        return rc;
    }
    vkGetDeviceQueue(p->device, p->queue_family, 0, &p->queue);
    if (p->caps.memory_fd) p->GetMemoryFdProperties = reinterpret_cast<PFN_vkGetMemoryFdPropertiesKHR>(vkGetDeviceProcAddr(p->device, "vkGetMemoryFdPropertiesKHR"));
    if (p->caps.semaphore_fd) p->ImportSemaphoreFd = reinterpret_cast<PFN_vkImportSemaphoreFdKHR>(vkGetDeviceProcAddr(p->device, "vkImportSemaphoreFdKHR"));
    if (p->caps.ahb) {
        p->GetAhbProperties = reinterpret_cast<PFN_vkGetAndroidHardwareBufferPropertiesANDROID>(vkGetDeviceProcAddr(p->device, "vkGetAndroidHardwareBufferPropertiesANDROID"));
    }
    if (p->GetMemoryFdProperties == nullptr) p->caps.dma_buf = false;
    if (p->ImportSemaphoreFd == nullptr) p->caps.semaphore_fd = false;
    if (p->GetAhbProperties == nullptr) p->caps.ahb = false;
    return VK_SUCCESS;
}

// Whether the driver takes a dma-buf as a linear-tiling sampled image of `format`.
bool LinearImportSupported(VkPhysicalDevice gpu, VkFormat format) {
    VkPhysicalDeviceExternalImageFormatInfo external{};
    external.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_IMAGE_FORMAT_INFO;
    external.handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    VkPhysicalDeviceImageFormatInfo2 query{};
    query.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_IMAGE_FORMAT_INFO_2;
    query.pNext = &external;
    query.format = format;
    query.type = VK_IMAGE_TYPE_2D;
    query.tiling = VK_IMAGE_TILING_LINEAR;
    query.usage = VK_IMAGE_USAGE_SAMPLED_BIT;
    VkExternalImageFormatProperties external_props{};
    external_props.sType = VK_STRUCTURE_TYPE_EXTERNAL_IMAGE_FORMAT_PROPERTIES;
    VkImageFormatProperties2 props{};
    props.sType = VK_STRUCTURE_TYPE_IMAGE_FORMAT_PROPERTIES_2;
    props.pNext = &external_props;
    if (vkGetPhysicalDeviceImageFormatProperties2(gpu, &query, &props) != VK_SUCCESS) return false;
    return (external_props.externalMemoryProperties.externalMemoryFeatures & VK_EXTERNAL_MEMORY_FEATURE_IMPORTABLE_BIT) != 0;
}

bool BufferImportSupported(VkPhysicalDevice gpu) {
    VkPhysicalDeviceExternalBufferInfo query{};
    query.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_BUFFER_INFO;
    query.usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT;
    query.handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    VkExternalBufferProperties props{};
    props.sType = VK_STRUCTURE_TYPE_EXTERNAL_BUFFER_PROPERTIES;
    vkGetPhysicalDeviceExternalBufferProperties(gpu, &query, &props);
    return (props.externalMemoryProperties.externalMemoryFeatures & VK_EXTERNAL_MEMORY_FEATURE_IMPORTABLE_BIT) != 0;
}

void ReleaseBufferSources(vkp* p) {
    WaitIdle(p);
    for (int i = 0; i < kMaxBuffers; ++i) DestroySource(p, &p->buffers[i]);
    p->imported = nullptr;
}

void DestroyDmabuf(vkp* p, Dmabuf* d) {
    DestroySource(p, &d->source);
    if (d->buffer != VK_NULL_HANDLE) vkDestroyBuffer(p->device, d->buffer, nullptr);
    if (d->buffer_memory != VK_NULL_HANDLE) vkFreeMemory(p->device, d->buffer_memory, nullptr);
    memset(d, 0, sizeof(*d));
}

// Imports a host-allocated AHardwareBuffer as a sampled image: no copy, now or per frame.
Source* BufferSource(vkp* p, svb* buffers, int index) {
    if (buffers == nullptr || index < 0 || index >= kMaxBuffers || index >= svb_count(buffers) || !p->caps.ahb) return nullptr;
    if (p->imported != buffers) {
        ReleaseBufferSources(p);
        p->imported = buffers;
    }
    Source* s = &p->buffers[index];
    if (s->image != VK_NULL_HANDLE) return s;
    AHardwareBuffer* ahb = svb_buffer(buffers, index);
    if (ahb == nullptr) return nullptr;
    VkAndroidHardwareBufferFormatPropertiesANDROID format{};
    format.sType = VK_STRUCTURE_TYPE_ANDROID_HARDWARE_BUFFER_FORMAT_PROPERTIES_ANDROID;
    VkAndroidHardwareBufferPropertiesANDROID props{};
    props.sType = VK_STRUCTURE_TYPE_ANDROID_HARDWARE_BUFFER_PROPERTIES_ANDROID;
    props.pNext = &format;
    VkResult rc = p->GetAhbProperties(p->device, ahb, &props);
    if (rc != VK_SUCCESS || format.format == VK_FORMAT_UNDEFINED) {
        LOGW("vulkan: AHardwareBuffer %d has no Vulkan format (rc %d)", index, rc);
        return nullptr;
    }
    AHardwareBuffer_Desc desc{};
    AHardwareBuffer_describe(ahb, &desc);
    s->format = format.format;
    s->width = static_cast<int>(desc.width);
    s->height = static_cast<int>(desc.height);
    VkExternalMemoryImageCreateInfo external{};
    external.sType = VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_IMAGE_CREATE_INFO;
    external.handleTypes = VK_EXTERNAL_MEMORY_HANDLE_TYPE_ANDROID_HARDWARE_BUFFER_BIT_ANDROID;
    VkImageCreateInfo info{};
    info.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
    info.pNext = &external;
    info.imageType = VK_IMAGE_TYPE_2D;
    info.format = format.format;
    info.extent = {desc.width, desc.height, 1};
    info.mipLevels = 1;
    info.arrayLayers = 1;
    info.samples = VK_SAMPLE_COUNT_1_BIT;
    info.tiling = VK_IMAGE_TILING_OPTIMAL;
    info.usage = VK_IMAGE_USAGE_SAMPLED_BIT;
    info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    info.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    rc = vkCreateImage(p->device, &info, nullptr, &s->image);
    if (rc == VK_SUCCESS) {
        VkImportAndroidHardwareBufferInfoANDROID import{};
        import.sType = VK_STRUCTURE_TYPE_IMPORT_ANDROID_HARDWARE_BUFFER_INFO_ANDROID;
        import.buffer = ahb;
        VkMemoryDedicatedAllocateInfo dedicated{};
        dedicated.sType = VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO;
        dedicated.pNext = &import;
        dedicated.image = s->image;
        VkMemoryAllocateInfo alloc{};
        alloc.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
        alloc.pNext = &dedicated;
        alloc.allocationSize = props.allocationSize;
        alloc.memoryTypeIndex = FindMemoryType(p, props.memoryTypeBits, 0);
        rc = alloc.memoryTypeIndex == UINT32_MAX ? VK_ERROR_FORMAT_NOT_SUPPORTED : vkAllocateMemory(p->device, &alloc, nullptr, &s->memory);
    }
    if (rc == VK_SUCCESS) rc = vkBindImageMemory(p->device, s->image, s->memory, 0);
    if (rc != VK_SUCCESS || !FinishSource(p, s)) {
        LOGW("vulkan: import of AHardwareBuffer %d failed (rc %d)", index, rc);
        DestroySource(p, s);
        return nullptr;
    }
    return s;
}

int64_t FdSize(int fd) {
    const off_t end = lseek(fd, 0, SEEK_END);
    return end > 0 ? static_cast<int64_t>(end) : -1;
}

// Tries to make the dma-buf a sampled image whose layout is the client's. Fills `d` on success.
bool ImportInPlace(vkp* p, const vkp_dmabuf* b, VkFormat format, int64_t size, Dmabuf* d, char* why, size_t why_len) {
    if (!LinearImportSupported(p->gpu, format)) {
        snprintf(why, why_len, "driver has no importable linear-tiling sampled image for this format");
        return false;
    }
    Source* s = &d->source;
    s->format = format;
    s->width = b->width;
    s->height = b->height;
    VkExternalMemoryImageCreateInfo external{};
    external.sType = VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_IMAGE_CREATE_INFO;
    external.handleTypes = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    VkImageCreateInfo info{};
    info.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
    info.pNext = &external;
    info.imageType = VK_IMAGE_TYPE_2D;
    info.format = format;
    info.extent = {static_cast<uint32_t>(b->width), static_cast<uint32_t>(b->height), 1};
    info.mipLevels = 1;
    info.arrayLayers = 1;
    info.samples = VK_SAMPLE_COUNT_1_BIT;
    info.tiling = VK_IMAGE_TILING_LINEAR;
    info.usage = VK_IMAGE_USAGE_SAMPLED_BIT;
    info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    info.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    VkResult rc = vkCreateImage(p->device, &info, nullptr, &s->image);
    if (rc != VK_SUCCESS) {
        snprintf(why, why_len, "vkCreateImage(linear, dma-buf) failed (%d)", rc);
        return false;
    }
    // The driver's own linear layout must be exactly what the client wrote, or the picture is
    // sheared: nothing about the layout is left to a default.
    VkImageSubresource subresource{VK_IMAGE_ASPECT_COLOR_BIT, 0, 0};
    VkSubresourceLayout layout{};
    vkGetImageSubresourceLayout(p->device, s->image, &subresource, &layout);
    VkMemoryRequirements req{};
    vkGetImageMemoryRequirements(p->device, s->image, &req);
    if (layout.rowPitch != static_cast<VkDeviceSize>(b->stride_bytes) || layout.offset != static_cast<VkDeviceSize>(b->offset_bytes) ||
        static_cast<int64_t>(req.size) > size) {
        snprintf(why, why_len, "driver linear layout pitch %llu offset %llu size %llu != client pitch %d offset %d size %lld",
                 static_cast<unsigned long long>(layout.rowPitch), static_cast<unsigned long long>(layout.offset), static_cast<unsigned long long>(req.size),
                 b->stride_bytes, b->offset_bytes, static_cast<long long>(size));
        DestroySource(p, s);
        return false;
    }
    VkMemoryFdPropertiesKHR fd_props{};
    fd_props.sType = VK_STRUCTURE_TYPE_MEMORY_FD_PROPERTIES_KHR;
    rc = p->GetMemoryFdProperties(p->device, VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT, b->fd, &fd_props);
    const uint32_t type = rc == VK_SUCCESS ? FindMemoryType(p, req.memoryTypeBits & fd_props.memoryTypeBits, 0) : UINT32_MAX;
    if (type == UINT32_MAX) {
        snprintf(why, why_len, "no memory type for the dma-buf as an image (rc %d, fd bits 0x%x, image bits 0x%x)", rc, fd_props.memoryTypeBits, req.memoryTypeBits);
        DestroySource(p, s);
        return false;
    }
    const int dup_fd = fcntl(b->fd, F_DUPFD_CLOEXEC, 3);
    VkImportMemoryFdInfoKHR import{};
    import.sType = VK_STRUCTURE_TYPE_IMPORT_MEMORY_FD_INFO_KHR;
    import.handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    import.fd = dup_fd;
    VkMemoryDedicatedAllocateInfo dedicated{};
    dedicated.sType = VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO;
    dedicated.pNext = &import;
    dedicated.image = s->image;
    VkMemoryAllocateInfo alloc{};
    alloc.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
    alloc.pNext = &dedicated;
    alloc.allocationSize = static_cast<VkDeviceSize>(size);
    alloc.memoryTypeIndex = type;
    rc = vkAllocateMemory(p->device, &alloc, nullptr, &s->memory);
    if (rc != VK_SUCCESS) {
        // The driver takes the descriptor only when the import succeeds.
        if (dup_fd >= 0) close(dup_fd);
        snprintf(why, why_len, "import of the dma-buf as image memory failed (%d)", rc);
        DestroySource(p, s);
        return false;
    }
    rc = vkBindImageMemory(p->device, s->image, s->memory, 0);
    if (rc != VK_SUCCESS || !FinishSource(p, s)) {
        snprintf(why, why_len, "binding the imported image failed (%d)", rc);
        DestroySource(p, s);
        return false;
    }
    d->mode = VKP_DMABUF_IN_PLACE;
    return true;
}

// Makes the dma-buf a transfer-source buffer; the copy command carries the client's row length.
bool ImportAsBuffer(vkp* p, const vkp_dmabuf* b, int64_t size, Dmabuf* d, char* why, size_t why_len) {
    if (!BufferImportSupported(p->gpu)) {
        snprintf(why, why_len, "driver cannot import a dma-buf as a buffer");
        return false;
    }
    const int64_t needed = static_cast<int64_t>(b->offset_bytes) + static_cast<int64_t>(b->stride_bytes) * (b->height - 1) + static_cast<int64_t>(b->width) * 4;
    if (needed > size) {
        snprintf(why, why_len, "dma-buf of %lld bytes is smaller than its layout (%lld)", static_cast<long long>(size), static_cast<long long>(needed));
        return false;
    }
    VkExternalMemoryBufferCreateInfo external{};
    external.sType = VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO;
    external.handleTypes = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    VkBufferCreateInfo info{};
    info.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO;
    info.pNext = &external;
    info.size = static_cast<VkDeviceSize>(needed);
    info.usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT;
    info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    VkResult rc = vkCreateBuffer(p->device, &info, nullptr, &d->buffer);
    if (rc != VK_SUCCESS) {
        snprintf(why, why_len, "vkCreateBuffer(dma-buf) failed (%d)", rc);
        return false;
    }
    VkMemoryRequirements req{};
    vkGetBufferMemoryRequirements(p->device, d->buffer, &req);
    VkMemoryFdPropertiesKHR fd_props{};
    fd_props.sType = VK_STRUCTURE_TYPE_MEMORY_FD_PROPERTIES_KHR;
    rc = p->GetMemoryFdProperties(p->device, VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT, b->fd, &fd_props);
    const uint32_t type = rc == VK_SUCCESS ? FindMemoryType(p, req.memoryTypeBits & fd_props.memoryTypeBits, 0) : UINT32_MAX;
    if (type == UINT32_MAX) {
        snprintf(why, why_len, "no memory type for the dma-buf as a buffer (rc %d, fd bits 0x%x, buffer bits 0x%x)", rc, fd_props.memoryTypeBits, req.memoryTypeBits);
        return false;
    }
    const int dup_fd = fcntl(b->fd, F_DUPFD_CLOEXEC, 3);
    VkImportMemoryFdInfoKHR import{};
    import.sType = VK_STRUCTURE_TYPE_IMPORT_MEMORY_FD_INFO_KHR;
    import.handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    import.fd = dup_fd;
    VkMemoryAllocateInfo alloc{};
    alloc.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
    alloc.pNext = &import;
    alloc.allocationSize = static_cast<VkDeviceSize>(size);
    alloc.memoryTypeIndex = type;
    rc = vkAllocateMemory(p->device, &alloc, nullptr, &d->buffer_memory);
    if (rc != VK_SUCCESS) {
        if (dup_fd >= 0) close(dup_fd);
        snprintf(why, why_len, "import of the dma-buf as buffer memory failed (%d)", rc);
        return false;
    }
    rc = vkBindBufferMemory(p->device, d->buffer, d->buffer_memory, 0);
    if (rc != VK_SUCCESS) {
        snprintf(why, why_len, "binding the imported buffer failed (%d)", rc);
        return false;
    }
    d->mode = VKP_DMABUF_GPU_COPY;
    return true;
}

Dmabuf* FindDmabuf(vkp* p, uint64_t key) {
    for (int i = 0; i < kMaxDmabufs; ++i) {
        if (p->dmabufs[i].mode != VKP_DMABUF_NONE && p->dmabufs[i].key == key) return &p->dmabufs[i];
    }
    return nullptr;
}

// The cached import of a client buffer, made on first use.
Dmabuf* DmabufOf(vkp* p, const vkp_dmabuf* b) {
    if (Dmabuf* found = FindDmabuf(p, b->key)) {
        found->used = p->frames;
        return found;
    }
    if (!p->caps.dma_buf) {
        snprintf(p->dmabuf_note, sizeof(p->dmabuf_note), "the driver has no VK_EXT_external_memory_dma_buf");
        return nullptr;
    }
    const VkFormat format = FormatOfFourcc(b->fourcc);
    const int64_t size = FdSize(b->fd);
    if (format == VK_FORMAT_UNDEFINED || b->width <= 0 || b->height <= 0 || b->stride_bytes < b->width * 4 || b->stride_bytes % 4 != 0 || b->offset_bytes < 0 ||
        b->offset_bytes % 4 != 0 || size <= 0) {
        snprintf(p->dmabuf_note, sizeof(p->dmabuf_note), "unsupported dma-buf (fourcc 0x%08x, %dx%d, stride %d, offset %d, size %lld)", b->fourcc, b->width, b->height,
                 b->stride_bytes, b->offset_bytes, static_cast<long long>(size));
        p->dmabuf_import_failures++;
        return nullptr;
    }
    // Evict stale buffers from previous resolutions immediately so old full-res dmabufs do not stay pinned.
    bool evicted_stale = false;
    for (int i = 0; i < kMaxDmabufs; ++i) {
        if (p->dmabufs[i].mode != VKP_DMABUF_NONE &&
            (p->dmabufs[i].width != b->width || p->dmabufs[i].height != b->height)) {
            if (!evicted_stale) {
                WaitIdle(p);
                evicted_stale = true;
            }
            DestroyDmabuf(p, &p->dmabufs[i]);
        }
    }
    // Free slot, or the one unused for longest.
    Dmabuf* slot = &p->dmabufs[0];
    for (int i = 0; i < kMaxDmabufs; ++i) {
        if (p->dmabufs[i].mode == VKP_DMABUF_NONE) {
            slot = &p->dmabufs[i];
            break;
        }
        if (p->dmabufs[i].used < slot->used) slot = &p->dmabufs[i];
    }
    if (slot->mode != VKP_DMABUF_NONE) {
        WaitIdle(p);
        DestroyDmabuf(p, slot);
    }
    memset(slot, 0, sizeof(*slot));
    char why_image[160] = {0};
    char why_buffer[160] = {0};
    if (!ImportInPlace(p, b, format, size, slot, why_image, sizeof(why_image)) && !ImportAsBuffer(p, b, size, slot, why_buffer, sizeof(why_buffer))) {
        snprintf(p->dmabuf_note, sizeof(p->dmabuf_note), "import failed: %.70s; %.70s", why_image, why_buffer);
        LOGW("vulkan: dma-buf %dx%d stride %d: %s | %s", b->width, b->height, b->stride_bytes, why_image, why_buffer);
        DestroyDmabuf(p, slot);
        p->dmabuf_import_failures++;
        return nullptr;
    }
    slot->key = b->key;
    slot->used = p->frames;
    slot->width = b->width;
    slot->height = b->height;
    slot->stride_bytes = b->stride_bytes;
    slot->offset_bytes = b->offset_bytes;
    slot->format = format;
    p->dmabuf_imports++;
    if (slot->mode == VKP_DMABUF_IN_PLACE) {
        snprintf(p->dmabuf_note, sizeof(p->dmabuf_note), "in place: linear image, pitch %d", b->stride_bytes);
    } else {
        snprintf(p->dmabuf_note, sizeof(p->dmabuf_note), "gpu copy (%.120s)", why_image);
    }
    LOGI("vulkan: dma-buf %dx%d stride %d fourcc 0x%08x imported: %s", b->width, b->height, b->stride_bytes, b->fourcc, p->dmabuf_note);
    return slot;
}

// Records what makes `d` sampleable in this frame and returns the source to draw.
Source* PrepareDmabuf(vkp* p, Dmabuf* d) {
    if (d->mode == VKP_DMABUF_IN_PLACE) {
        AcquireExternal(p, &d->source);
        return &d->source;
    }
    Source* landing = &ActiveSlot(p)->landing;
    if (landing->image == VK_NULL_HANDLE || landing->width != d->width || landing->height != d->height || landing->format != d->format) {
        DestroySource(p, landing);
        if (!CreateOwnedImage(p, d->width, d->height, d->format, VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT, landing, true)) return nullptr;
    }
    Barrier(p, landing->image, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 0, VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT);
    VkBufferImageCopy copy{};
    copy.bufferOffset = static_cast<VkDeviceSize>(d->offset_bytes);
    copy.bufferRowLength = static_cast<uint32_t>(d->stride_bytes / 4);
    copy.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    copy.imageExtent = {static_cast<uint32_t>(d->width), static_cast<uint32_t>(d->height), 1};
    vkCmdCopyBufferToImage(p->cmd, d->buffer, landing->image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &copy);
    Barrier(p, landing->image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_ACCESS_TRANSFER_WRITE_BIT, VK_ACCESS_SHADER_READ_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT);
    return landing;
}

// Copies the rectangles written by vkp_upload from the staging buffer into the staging image.
void FlushUploads(vkp* p) {
    Source* s = &p->staging;
    if (p->region_count == 0) {
        if (!s->ready) {
            // Nothing was uploaded yet: still give the image a defined layout to sample from.
            Barrier(p, s->image, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, 0, VK_ACCESS_SHADER_READ_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
                    VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT);
            s->ready = true;
        }
        return;
    }
    Barrier(p, s->image, s->ready ? VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL : VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            s->ready ? VK_ACCESS_SHADER_READ_BIT : 0, VK_ACCESS_TRANSFER_WRITE_BIT, s->ready ? VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT : VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT);
    vkCmdCopyBufferToImage(p->cmd, p->staging_buffer, s->image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, static_cast<uint32_t>(p->region_count), p->regions);
    Barrier(p, s->image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_ACCESS_TRANSFER_WRITE_BIT, VK_ACCESS_SHADER_READ_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT);
    s->ready = true;
    p->region_count = 0;
}

// Imports a sync_file as a semaphore the next submission waits on. Consumes `sync_fd`.
VkSemaphore ImportSync(vkp* p, int sync_fd) {
    if (sync_fd < 0) return VK_NULL_HANDLE;
    if (p->caps.semaphore_fd) {
        VkSemaphoreCreateInfo info{};
        info.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO;
        VkSemaphore semaphore = VK_NULL_HANDLE;
        if (vkCreateSemaphore(p->device, &info, nullptr, &semaphore) == VK_SUCCESS) {
            VkImportSemaphoreFdInfoKHR import{};
            import.sType = VK_STRUCTURE_TYPE_IMPORT_SEMAPHORE_FD_INFO_KHR;
            import.semaphore = semaphore;
            import.flags = VK_SEMAPHORE_IMPORT_TEMPORARY_BIT;
            import.handleType = VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT;
            import.fd = sync_fd;
            if (p->ImportSemaphoreFd(p->device, &import) == VK_SUCCESS) {
                p->sync_gpu_waits++;
                return semaphore;  // the driver owns the descriptor now
            }
            vkDestroySemaphore(p->device, semaphore, nullptr);
        }
    }
    // The driver refused: wait here, bounded, so a stuck client cannot stall the output.
    pollfd wait{sync_fd, POLLIN, 0};
    poll(&wait, 1, 100);
    close(sync_fd);
    p->sync_cpu_waits++;
    return VK_NULL_HANDLE;
}

// Ends the command buffer with a draw of `set` to the next swapchain image and queues it.
int SubmitAndPresent(vkp* p, VkDescriptorSet set, float bgr, int src_width, int src_height, const int32_t* rects, int count, VkSemaphore sync) {
    FrameSlot* slot = ActiveSlot(p);
    uint32_t index = 0;
    VkResult rc = VK_SUCCESS;
    for (int attempt = 0; attempt < 2; ++attempt) {
        // Bounded: a consumer that stopped taking buffers must not hold the render thread.
        rc = vkAcquireNextImageKHR(p->device, p->swapchain, 100000000ull, slot->acquire_sem, VK_NULL_HANDLE, &index);
        if (rc != VK_ERROR_OUT_OF_DATE_KHR) break;
        vkDeviceWaitIdle(p->device);
        WaitIdle(p);
        DestroySwapchain(p);
        p->swapchain_recreates++;
        rc = CreateSwapchain(p);
        if (rc != VK_SUCCESS) break;
    }
    if (rc != VK_SUCCESS && rc != VK_SUBOPTIMAL_KHR) {
        vkEndCommandBuffer(p->cmd);
        if (sync != VK_NULL_HANDLE) vkDestroySemaphore(p->device, sync, nullptr);
        LOGW("vulkan: vkAcquireNextImageKHR failed (%d)", rc);
        return -2;
    }
    if (index >= p->image_count) {
        vkEndCommandBuffer(p->cmd);
        if (sync != VK_NULL_HANDLE) vkDestroySemaphore(p->device, sync, nullptr);
        LOGW("vulkan: acquired image %u of %u", index, p->image_count);
        return -2;
    }
    DrawSource(p, p->pass_present, p->framebuffers[index], static_cast<int>(p->extent.width), static_cast<int>(p->extent.height), set, bgr);
    if (vkEndCommandBuffer(p->cmd) != VK_SUCCESS) {
        if (sync != VK_NULL_HANDLE) vkDestroySemaphore(p->device, sync, nullptr);
        return -2;
    }

    VkSemaphore waits[2] = {slot->acquire_sem, sync};
    const VkPipelineStageFlags stages[2] = {VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT | VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT};
    VkSubmitInfo submit{};
    submit.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO;
    submit.waitSemaphoreCount = sync != VK_NULL_HANDLE ? 2 : 1;
    submit.pWaitSemaphores = waits;
    submit.pWaitDstStageMask = stages;
    submit.commandBufferCount = 1;
    submit.pCommandBuffers = &slot->cmd;
    submit.signalSemaphoreCount = 1;
    submit.pSignalSemaphores = &slot->render_sem;
    rc = vkQueueSubmit(p->queue, 1, &submit, slot->fence);
    if (rc != VK_SUCCESS) {
        if (sync != VK_NULL_HANDLE) vkDestroySemaphore(p->device, sync, nullptr);
        LOGW("vulkan: vkQueueSubmit failed (%d)", rc);
        return -2;
    }
    slot->fence_pending = true;
    slot->retired_sync = sync;
    p->slot_index = (p->slot_index + 1) % kFramesInFlight;

    VkRectLayerKHR layers[16];
    VkPresentRegionKHR region{};
    VkPresentRegionsKHR regions{};
    VkPresentInfoKHR present{};
    present.sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR;
    present.waitSemaphoreCount = 1;
    present.pWaitSemaphores = &slot->render_sem;
    present.swapchainCount = 1;
    present.pSwapchains = &p->swapchain;
    present.pImageIndices = &index;
    if (p->caps.incremental_present && rects != nullptr && count > 0 && count <= 16 && src_width > 0 && src_height > 0) {
        // Damage in source pixels becomes damage in surface pixels (both have a top-left origin),
        // so the consumer may limit its own work to it.
        const double sx = static_cast<double>(p->extent.width) / src_width;
        const double sy = static_cast<double>(p->extent.height) / src_height;
        for (int i = 0; i < count; ++i) {
            const int32_t* r = rects + i * 4;
            int x0 = static_cast<int>(r[0] * sx);
            int y0 = static_cast<int>(r[1] * sy);
            int x1 = static_cast<int>((r[0] + r[2]) * sx + 0.999);
            int y1 = static_cast<int>((r[1] + r[3]) * sy + 0.999);
            if (x1 > static_cast<int>(p->extent.width)) x1 = static_cast<int>(p->extent.width);
            if (y1 > static_cast<int>(p->extent.height)) y1 = static_cast<int>(p->extent.height);
            layers[i].offset = {x0, y0};
            layers[i].extent = {static_cast<uint32_t>(x1 > x0 ? x1 - x0 : 0), static_cast<uint32_t>(y1 > y0 ? y1 - y0 : 0)};
            layers[i].layer = 0;
        }
        region.rectangleCount = static_cast<uint32_t>(count);
        region.pRectangles = layers;
        regions.sType = VK_STRUCTURE_TYPE_PRESENT_REGIONS_KHR;
        regions.swapchainCount = 1;
        regions.pRegions = &region;
        present.pNext = &regions;
    }
    rc = vkQueuePresentKHR(p->queue, &present);
    if (rc == VK_ERROR_OUT_OF_DATE_KHR || rc == VK_SUBOPTIMAL_KHR) {
        // Shown (or dropped) this once; the next frame gets a swapchain that fits.
        vkDeviceWaitIdle(p->device);
        WaitIdle(p);
        DestroySwapchain(p);
        p->swapchain_recreates++;
        return CreateSwapchain(p) == VK_SUCCESS ? 0 : -2;
    }
    if (rc != VK_SUCCESS) {
        LOGW("vulkan: vkQueuePresentKHR failed (%d)", rc);
        return -2;
    }
    p->frames++;
    return 0;
}

// Draws `set` (nearest filter) into an offscreen target and copies it out. The command buffer
// is open (the caller recorded what the source needs); this ends and submits it.
int ReadbackSource(vkp* p, VkDescriptorSet set, float bgr, int width, int height, void* out_rgba) {
    Source target{};
    VkFramebuffer framebuffer = VK_NULL_HANDLE;
    VkBuffer buffer = VK_NULL_HANDLE;
    VkDeviceMemory memory = VK_NULL_HANDLE;
    int result = -4;
    const VkDeviceSize bytes = static_cast<VkDeviceSize>(width) * height * 4;
    do {
        if (!CreateOwnedImage(p, width, height, VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT, &target, false)) break;
        VkImageViewCreateInfo view{};
        view.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
        view.image = target.image;
        view.viewType = VK_IMAGE_VIEW_TYPE_2D;
        view.format = VK_FORMAT_R8G8B8A8_UNORM;
        view.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
        if (vkCreateImageView(p->device, &view, nullptr, &target.view) != VK_SUCCESS) break;
        VkFramebufferCreateInfo fb{};
        fb.sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO;
        fb.renderPass = p->pass_readback;
        fb.attachmentCount = 1;
        fb.pAttachments = &target.view;
        fb.width = static_cast<uint32_t>(width);
        fb.height = static_cast<uint32_t>(height);
        fb.layers = 1;
        if (vkCreateFramebuffer(p->device, &fb, nullptr, &framebuffer) != VK_SUCCESS) break;
        VkBufferCreateInfo info{};
        info.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO;
        info.size = bytes;
        info.usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT;
        if (vkCreateBuffer(p->device, &info, nullptr, &buffer) != VK_SUCCESS) break;
        VkMemoryRequirements req{};
        vkGetBufferMemoryRequirements(p->device, buffer, &req);
        VkMemoryAllocateInfo alloc{};
        alloc.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
        alloc.allocationSize = req.size;
        alloc.memoryTypeIndex = FindMemoryType(p, req.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
        if (alloc.memoryTypeIndex == UINT32_MAX || vkAllocateMemory(p->device, &alloc, nullptr, &memory) != VK_SUCCESS ||
            vkBindBufferMemory(p->device, buffer, memory, 0) != VK_SUCCESS) {
            break;
        }
        DrawSource(p, p->pass_readback, framebuffer, width, height, set, bgr);
        VkBufferImageCopy copy{};
        copy.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
        copy.imageExtent = {static_cast<uint32_t>(width), static_cast<uint32_t>(height), 1};
        vkCmdCopyImageToBuffer(p->cmd, target.image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, buffer, 1, &copy);
        if (vkEndCommandBuffer(p->cmd) != VK_SUCCESS) break;
        FrameSlot* slot = ActiveSlot(p);
        VkSubmitInfo submit{};
        submit.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO;
        submit.commandBufferCount = 1;
        submit.pCommandBuffers = &slot->cmd;
        if (vkQueueSubmit(p->queue, 1, &submit, slot->fence) != VK_SUCCESS) break;
        slot->fence_pending = true;
        WaitSlot(p, slot);
        void* mapped = nullptr;
        if (vkMapMemory(p->device, memory, 0, bytes, 0, &mapped) != VK_SUCCESS) break;
        memcpy(out_rgba, mapped, static_cast<size_t>(bytes));
        vkUnmapMemory(p->device, memory);
        result = 0;
    } while (false);
    if (result != 0) {
        // Leave the command buffer in a state BeginCommands can reset.
        vkEndCommandBuffer(p->cmd);
    }
    // The readback target is evidence tooling, not steady-state memory: free it right away.
    if (framebuffer != VK_NULL_HANDLE) vkDestroyFramebuffer(p->device, framebuffer, nullptr);
    if (buffer != VK_NULL_HANDLE) vkDestroyBuffer(p->device, buffer, nullptr);
    if (memory != VK_NULL_HANDLE) vkFreeMemory(p->device, memory, nullptr);
    DestroySource(p, &target);
    return result;
}

void DestroyStaging(vkp* p) {
    DestroySource(p, &p->staging);
    if (p->staging_map != nullptr) vkUnmapMemory(p->device, p->staging_memory);
    if (p->staging_buffer != VK_NULL_HANDLE) vkDestroyBuffer(p->device, p->staging_buffer, nullptr);
    if (p->staging_memory != VK_NULL_HANDLE) vkFreeMemory(p->device, p->staging_memory, nullptr);
    p->staging_map = nullptr;
    p->staging_buffer = VK_NULL_HANDLE;
    p->staging_memory = VK_NULL_HANDLE;
    p->region_count = 0;
}

const char* PresentModeName(VkPresentModeKHR mode) {
    switch (mode) {
        case VK_PRESENT_MODE_MAILBOX_KHR:
            return "mailbox";
        case VK_PRESENT_MODE_FIFO_KHR:
            return "fifo";
        case VK_PRESENT_MODE_IMMEDIATE_KHR:
            return "immediate";
        default:
            return "other";
    }
}

}  // namespace

extern "C" {

int vkp_probe(char* json, int json_len) {
    vkp* p = static_cast<vkp*>(calloc(1, sizeof(vkp)));
    if (p == nullptr) return 0;
    char error[160] = {0};
    const VkResult rc = CreateDevice(p, true, error, sizeof(error));
    const bool ok = rc == VK_SUCCESS;
    if (json != nullptr && json_len > 0) {
        if (ok) {
            snprintf(json, static_cast<size_t>(json_len),
                     "{\"ok\":true,\"device\":\"%s\",\"api_version\":\"%u.%u.%u\",\"driver_version\":%u,\"swapchain\":%s,\"dma_buf\":%s,\"sync_fd\":%s,\"ahb\":%s,"
                     "\"incremental_present\":%s,\"queue_family_foreign\":%s,\"linear_dmabuf_image_rgba\":%s,\"linear_dmabuf_image_bgra\":%s,\"dmabuf_buffer\":%s}",
                     p->device_name, VK_VERSION_MAJOR(p->api_version), VK_VERSION_MINOR(p->api_version), VK_VERSION_PATCH(p->api_version), p->driver_version,
                     p->caps.swapchain ? "true" : "false", p->caps.dma_buf ? "true" : "false", p->caps.semaphore_fd ? "true" : "false", p->caps.ahb ? "true" : "false",
                     p->caps.incremental_present ? "true" : "false", p->caps.queue_family_foreign ? "true" : "false",
                     (p->caps.dma_buf && LinearImportSupported(p->gpu, VK_FORMAT_R8G8B8A8_UNORM)) ? "true" : "false",
                     (p->caps.dma_buf && LinearImportSupported(p->gpu, VK_FORMAT_B8G8R8A8_UNORM)) ? "true" : "false",
                     (p->caps.dma_buf && BufferImportSupported(p->gpu)) ? "true" : "false");
        } else {
            snprintf(json, static_cast<size_t>(json_len), "{\"ok\":false,\"error\":\"%s\"}", error);
        }
    }
    if (p->device != VK_NULL_HANDLE) vkDestroyDevice(p->device, nullptr);
    if (p->instance != VK_NULL_HANDLE) vkDestroyInstance(p->instance, nullptr);
    free(p);
    return ok ? 1 : 0;
}

vkp* vkp_create(ANativeWindow* window, int width, int height, char* error, int error_len) {
    if (window == nullptr || width <= 0 || height <= 0) {
        SetError(error, error_len, "invalid window or size");
        return nullptr;
    }
    vkp* p = static_cast<vkp*>(calloc(1, sizeof(vkp)));
    if (p == nullptr) {
        SetError(error, error_len, "out of memory");
        return nullptr;
    }
    p->window = window;
    ANativeWindow_acquire(window);
    p->extent = {static_cast<uint32_t>(width), static_cast<uint32_t>(height)};

    VkResult rc = CreateDevice(p, true, error, error_len);
    if (rc != VK_SUCCESS) {
        vkp_destroy(p);
        return nullptr;
    }
    VkAndroidSurfaceCreateInfoKHR surface_info{};
    surface_info.sType = VK_STRUCTURE_TYPE_ANDROID_SURFACE_CREATE_INFO_KHR;
    surface_info.window = window;
    rc = vkCreateAndroidSurfaceKHR(p->instance, &surface_info, nullptr, &p->surface);
    VkBool32 supported = VK_FALSE;
    if (rc == VK_SUCCESS) rc = vkGetPhysicalDeviceSurfaceSupportKHR(p->gpu, p->queue_family, p->surface, &supported);
    if (rc != VK_SUCCESS || supported != VK_TRUE) {
        SetError(error, error_len, "the Surface cannot be presented to with Vulkan", rc);
        vkp_destroy(p);
        return nullptr;
    }
    p->pass_present = CreatePass(p, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR);
    p->pass_readback = CreatePass(p, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
    if (p->pass_present == VK_NULL_HANDLE || p->pass_readback == VK_NULL_HANDLE || !CreatePipeline(p)) {
        SetError(error, error_len, "blit pipeline failed to build");
        vkp_destroy(p);
        return nullptr;
    }
    rc = CreateSwapchain(p);
    if (rc != VK_SUCCESS) {
        SetError(error, error_len, "vkCreateSwapchainKHR failed", rc);
        vkp_destroy(p);
        return nullptr;
    }
    VkCommandPoolCreateInfo pool{};
    pool.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO;
    pool.flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT;
    pool.queueFamilyIndex = p->queue_family;
    VkCommandBufferAllocateInfo cmd{};
    cmd.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO;
    cmd.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    cmd.commandBufferCount = 1;
    VkFenceCreateInfo fence{};
    fence.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO;
    VkSemaphoreCreateInfo semaphore{};
    semaphore.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO;
    bool ok = vkCreateCommandPool(p->device, &pool, nullptr, &p->cmd_pool) == VK_SUCCESS;
    cmd.commandPool = p->cmd_pool;
    for (int i = 0; i < kFramesInFlight && ok; ++i) {
        ok = ok && vkAllocateCommandBuffers(p->device, &cmd, &p->slots[i].cmd) == VK_SUCCESS;
        ok = ok && vkCreateFence(p->device, &fence, nullptr, &p->slots[i].fence) == VK_SUCCESS;
        ok = ok && vkCreateSemaphore(p->device, &semaphore, nullptr, &p->slots[i].acquire_sem) == VK_SUCCESS;
        ok = ok && vkCreateSemaphore(p->device, &semaphore, nullptr, &p->slots[i].render_sem) == VK_SUCCESS;
    }
    if (ok) p->cmd = p->slots[0].cmd;
    if (!ok) {
        SetError(error, error_len, "command buffer or synchronisation objects failed");
        vkp_destroy(p);
        return nullptr;
    }

    const int32_t dataspace = ANativeWindow_getBuffersDataSpace(window);
    snprintf(p->info, sizeof(p->info),
             "{\"api\":\"vulkan\",\"renderer\":\"%s\",\"vk_api_version\":\"%u.%u.%u\",\"driver_version\":%u,\"surface\":\"%ux%u\",\"format\":%d,"
             "\"dataspace\":%d,\"dataspace_is_srgb_full_range\":%s,\"present_mode\":\"%s\",\"composite_alpha_opaque\":%s,\"swapchain_images\":%u,"
             "\"incremental_present\":%s,\"queue_priority_high\":%s,\"ahb_import\":%s,\"dmabuf_import\":%s,\"dmabuf_linear_image\":%s,\"dmabuf_buffer\":%s,"
             "\"sync_fd_import\":%s}",
             p->device_name, VK_VERSION_MAJOR(p->api_version), VK_VERSION_MINOR(p->api_version), VK_VERSION_PATCH(p->api_version), p->driver_version, p->extent.width,
             p->extent.height, ANativeWindow_getFormat(window), dataspace, dataspace == ADATASPACE_SRGB ? "true" : "false", PresentModeName(p->present_mode),
             p->composite_alpha == VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR ? "true" : "false", p->image_count, p->caps.incremental_present ? "true" : "false",
             (p->caps.global_priority_khr || p->caps.global_priority_ext) ? "true" : "false", p->caps.ahb ? "true" : "false", p->caps.dma_buf ? "true" : "false",
             (p->caps.dma_buf && LinearImportSupported(p->gpu, VK_FORMAT_B8G8R8A8_UNORM)) ? "true" : "false",
             (p->caps.dma_buf && BufferImportSupported(p->gpu)) ? "true" : "false", p->caps.semaphore_fd ? "true" : "false");
    LOGI("vulkan presenter ready: %s", p->info);
    return p;
}

void vkp_destroy(vkp* p) {
    if (p == nullptr) return;
    if (p->device != VK_NULL_HANDLE) {
        vkDeviceWaitIdle(p->device);
        WaitIdle(p);
        for (int i = 0; i < kMaxBuffers; ++i) DestroySource(p, &p->buffers[i]);
        for (int i = 0; i < kMaxDmabufs; ++i) DestroyDmabuf(p, &p->dmabufs[i]);
        for (int i = 0; i < kFramesInFlight; ++i) {
            DestroySource(p, &p->slots[i].landing);
            if (p->slots[i].acquire_sem != VK_NULL_HANDLE) vkDestroySemaphore(p->device, p->slots[i].acquire_sem, nullptr);
            if (p->slots[i].render_sem != VK_NULL_HANDLE) vkDestroySemaphore(p->device, p->slots[i].render_sem, nullptr);
            if (p->slots[i].fence != VK_NULL_HANDLE) vkDestroyFence(p->device, p->slots[i].fence, nullptr);
        }
        DestroyStaging(p);
        DestroySwapchain(p);
        if (p->cmd_pool != VK_NULL_HANDLE) vkDestroyCommandPool(p->device, p->cmd_pool, nullptr);
        if (p->pipeline != VK_NULL_HANDLE) vkDestroyPipeline(p->device, p->pipeline, nullptr);
        if (p->sampler_linear != VK_NULL_HANDLE) vkDestroySampler(p->device, p->sampler_linear, nullptr);
        if (p->sampler_nearest != VK_NULL_HANDLE) vkDestroySampler(p->device, p->sampler_nearest, nullptr);
        if (p->pool != VK_NULL_HANDLE) vkDestroyDescriptorPool(p->device, p->pool, nullptr);
        if (p->pipeline_layout != VK_NULL_HANDLE) vkDestroyPipelineLayout(p->device, p->pipeline_layout, nullptr);
        if (p->set_layout != VK_NULL_HANDLE) vkDestroyDescriptorSetLayout(p->device, p->set_layout, nullptr);
        if (p->pass_present != VK_NULL_HANDLE) vkDestroyRenderPass(p->device, p->pass_present, nullptr);
        if (p->pass_readback != VK_NULL_HANDLE) vkDestroyRenderPass(p->device, p->pass_readback, nullptr);
        vkDestroyDevice(p->device, nullptr);
    }
    if (p->instance != VK_NULL_HANDLE) {
        if (p->surface != VK_NULL_HANDLE) vkDestroySurfaceKHR(p->instance, p->surface, nullptr);
        vkDestroyInstance(p->instance, nullptr);
    }
    if (p->window != nullptr) ANativeWindow_release(p->window);
    free(p);
}

const char* vkp_info(vkp* p) { return p != nullptr ? p->info : "{}"; }

const char* vkp_stats(vkp* p) {
    if (p == nullptr) return "{}";
    snprintf(p->stats, sizeof(p->stats),
             "{\"frames\":%llu,\"dmabuf_imports\":%llu,\"dmabuf_in_place_frames\":%llu,\"dmabuf_gpu_copy_frames\":%llu,\"dmabuf_import_failures\":%llu,"
             "\"sync_gpu_waits\":%llu,\"sync_cpu_waits\":%llu,\"swapchain_recreates\":%llu,\"cpu_upload_bytes\":%llu,\"dmabuf_note\":\"%s\"}",
             static_cast<unsigned long long>(p->frames), static_cast<unsigned long long>(p->dmabuf_imports), static_cast<unsigned long long>(p->dmabuf_in_place_frames),
             static_cast<unsigned long long>(p->dmabuf_gpu_copy_frames), static_cast<unsigned long long>(p->dmabuf_import_failures),
             static_cast<unsigned long long>(p->sync_gpu_waits), static_cast<unsigned long long>(p->sync_cpu_waits), static_cast<unsigned long long>(p->swapchain_recreates),
             static_cast<unsigned long long>(p->cpu_upload_bytes), p->dmabuf_note);
    return p->stats;
}

int vkp_set_source_size(vkp* p, int width, int height) {
    if (p == nullptr || width <= 0 || height <= 0) return -1;
    if (p->staging.image != VK_NULL_HANDLE && p->src_width == width && p->src_height == height) return 0;
    WaitIdle(p);
    DestroyStaging(p);
    // Uploaded as if it were RGBA whatever the source's byte order; the shader swizzles.
    if (!CreateOwnedImage(p, width, height, VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT, &p->staging, true)) return -1;
    VkBufferCreateInfo info{};
    info.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO;
    info.size = static_cast<VkDeviceSize>(width) * height * 4;
    info.usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT;
    if (vkCreateBuffer(p->device, &info, nullptr, &p->staging_buffer) != VK_SUCCESS) return -1;
    VkMemoryRequirements req{};
    vkGetBufferMemoryRequirements(p->device, p->staging_buffer, &req);
    VkMemoryAllocateInfo alloc{};
    alloc.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
    alloc.allocationSize = req.size;
    alloc.memoryTypeIndex = FindMemoryType(p, req.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    void* mapped = nullptr;
    if (alloc.memoryTypeIndex == UINT32_MAX || vkAllocateMemory(p->device, &alloc, nullptr, &p->staging_memory) != VK_SUCCESS ||
        vkBindBufferMemory(p->device, p->staging_buffer, p->staging_memory, 0) != VK_SUCCESS ||
        vkMapMemory(p->device, p->staging_memory, 0, info.size, 0, &mapped) != VK_SUCCESS) {
        DestroyStaging(p);
        return -1;
    }
    p->staging_map = static_cast<uint8_t*>(mapped);
    p->src_width = width;
    p->src_height = height;
    return 0;
}

int vkp_upload(vkp* p, int x, int y, int width, int height, const void* pixels, int stride_pixels) {
    if (p == nullptr || pixels == nullptr) return -1;
    if (p->staging.image == VK_NULL_HANDLE && p->src_width > 0 && p->src_height > 0) {
        if (vkp_set_source_size(p, p->src_width, p->src_height) != 0) return -1;
    }
    if (p->staging.image == VK_NULL_HANDLE || p->staging_map == nullptr) return -1;
    if (x < 0 || y < 0 || width <= 0 || height <= 0 || x + width > p->src_width || y + height > p->src_height) return -1;
    // The previous frame may still be copying out of the staging buffer.
    WaitIdle(p);
    const uint8_t* from = static_cast<const uint8_t*>(pixels);
    for (int row = 0; row < height; ++row) {
        memcpy(p->staging_map + (static_cast<size_t>(y + row) * p->src_width + x) * 4, from + static_cast<size_t>(row) * stride_pixels * 4, static_cast<size_t>(width) * 4);
    }
    p->cpu_upload_bytes += static_cast<uint64_t>(width) * height * 4;
    if (p->region_count == kMaxRegions) {
        // Too many rectangles to track: one copy of the whole image covers them all (the buffer
        // holds the complete desktop, so every byte of it is current).
        p->region_count = 0;
        x = 0;
        y = 0;
        width = p->src_width;
        height = p->src_height;
    }
    VkBufferImageCopy* region = &p->regions[p->region_count++];
    memset(region, 0, sizeof(*region));
    region->bufferOffset = (static_cast<VkDeviceSize>(y) * p->src_width + x) * 4;
    region->bufferRowLength = static_cast<uint32_t>(p->src_width);
    region->imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    region->imageOffset = {x, y, 0};
    region->imageExtent = {static_cast<uint32_t>(width), static_cast<uint32_t>(height), 1};
    return 0;
}

int vkp_present_staging(vkp* p, int bgr, const int32_t* rects, int count) {
    if (p == nullptr || p->staging.image == VK_NULL_HANDLE) return -1;
    const int64_t start = NowMicros();
    if (!BeginCommands(p)) return -2;
    FlushUploads(p);
    const int rc = SubmitAndPresent(p, p->staging.linear, bgr != 0 ? 1.0f : 0.0f, p->src_width, p->src_height, rects, count, VK_NULL_HANDLE);
    return rc < 0 ? rc : static_cast<int>(NowMicros() - start);
}

int vkp_present_buffer(vkp* p, svb* buffers, int index, const int32_t* rects, int count) {
    if (p == nullptr) return -1;
    Source* source = BufferSource(p, buffers, index);
    if (source == nullptr) return -3;
    const int64_t start = NowMicros();
    if (!BeginCommands(p)) return -2;
    AcquireExternal(p, source);
    const int rc = SubmitAndPresent(p, source->linear, 0.0f, svb_width(buffers), svb_height(buffers), rects, count, VK_NULL_HANDLE);
    return rc < 0 ? rc : static_cast<int>(NowMicros() - start);
}

void vkp_release_buffers(vkp* p) {
    if (p == nullptr || p->device == VK_NULL_HANDLE) return;
    ReleaseBufferSources(p);
    for (int i = 0; i < kMaxDmabufs; ++i) DestroyDmabuf(p, &p->dmabufs[i]);
    for (int i = 0; i < kFramesInFlight; ++i) DestroySource(p, &p->slots[i].landing);
}

int vkp_readback(vkp* p, svb* buffers, int index, int bgr, int width, int height, void* out_rgba) {
    if (p == nullptr || out_rgba == nullptr || width <= 0 || height <= 0) return -1;
    Source* source = buffers != nullptr ? BufferSource(p, buffers, index) : &p->staging;
    if (source == nullptr || source->image == VK_NULL_HANDLE) return -3;
    if (!BeginCommands(p)) return -2;
    if (buffers != nullptr) {
        AcquireExternal(p, source);
    } else {
        FlushUploads(p);
    }
    return ReadbackSource(p, source->nearest, bgr != 0 ? 1.0f : 0.0f, width, height, out_rgba);
}

int vkp_present_dmabuf(vkp* p, const vkp_dmabuf* buffer, int sync_fd, const int32_t* rects, int count) {
    if (p == nullptr || buffer == nullptr) {
        if (sync_fd >= 0) close(sync_fd);
        return -1;
    }
    // Zero-copy DMABUF mode does not need the shared-memory staging image/buffer; release it.
    if (p->staging.image != VK_NULL_HANDLE) {
        WaitIdle(p);
        DestroyStaging(p);
    }
    const int64_t start = NowMicros();
    Dmabuf* d = DmabufOf(p, buffer);
    if (d == nullptr || !BeginCommands(p)) {
        if (sync_fd >= 0) close(sync_fd);
        return d == nullptr ? -3 : -2;
    }
    const VkSemaphore sync = ImportSync(p, sync_fd);
    Source* source = PrepareDmabuf(p, d);
    if (source == nullptr) {
        vkEndCommandBuffer(p->cmd);
        if (sync != VK_NULL_HANDLE) vkDestroySemaphore(p->device, sync, nullptr);
        return -3;
    }
    const int mode = d->mode;
    const int rc = SubmitAndPresent(p, source->linear, 0.0f, buffer->width, buffer->height, rects, count, sync);
    if (rc < 0) return rc;
    if (mode == VKP_DMABUF_IN_PLACE) {
        p->dmabuf_in_place_frames++;
    } else {
        p->dmabuf_gpu_copy_frames++;
    }
    return static_cast<int>(NowMicros() - start);
}

int vkp_readback_dmabuf(vkp* p, const vkp_dmabuf* buffer, void* out_rgba) {
    if (p == nullptr || buffer == nullptr || out_rgba == nullptr) return -1;
    Dmabuf* d = DmabufOf(p, buffer);
    if (d == nullptr) return -3;
    if (!BeginCommands(p)) return -2;
    Source* source = PrepareDmabuf(p, d);
    if (source == nullptr) {
        vkEndCommandBuffer(p->cmd);
        return -3;
    }
    return ReadbackSource(p, source->nearest, 0.0f, buffer->width, buffer->height, out_rgba);
}

int vkp_dmabuf_mode(vkp* p, uint64_t key) {
    if (p == nullptr) return VKP_DMABUF_NONE;
    Dmabuf* d = FindDmabuf(p, key);
    return d != nullptr ? d->mode : VKP_DMABUF_NONE;
}

}  // extern "C"
