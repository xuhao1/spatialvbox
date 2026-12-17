/*
 * svbox-scanout: a whole-screen guest for SpatialVBox's ScanoutSink, and the guest half of the
 * pixel-integrity check of the zero-copy path (PSW-09).
 *
 * It connects to the display core's private socket, receives the scanout buffers (dma-buf file
 * descriptors of host-allocated linear AHardwareBuffers) together with their explicit layout,
 * imports them into the guest Vulkan driver with exactly that layout
 * (VK_EXT_image_drm_format_modifier, DRM_FORMAT_MOD_LINEAR, row pitch as announced), renders a
 * known pattern into them and flips. On "verify" frames it reads the frame back through Vulkan and
 * sends the CRC with the flip; the host answers with the CRC of the same buffer seen through its
 * CPU mapping and through its GPU (vendor EGL). Four values must agree:
 *
 *     expected pattern == guest Vulkan readback == host CPU readback == host GPU readback
 *
 * Stage 0 measured that a driver which assumes a buffer's layout instead of being told gets this
 * wrong; this program is the automated check that the explicit-layout path gets it right.
 *
 * Build (inside the Ubuntu guest):  gcc -O2 -o svbox-scanout svbox-scanout.c -lvulkan
 * Run:   svbox-scanout [--frames N] [--verify-every K] [--cpu] [--socket PATH]
 *        --cpu draws through an mmap of the dma-buf instead of Vulkan (transport check without
 *        any guest GPU driver, the reference for every GPU rung).
 * The Vulkan driver is whichever the GpuTransport rung selects (VK_ICD_FILENAMES / VK_DRIVER_FILES).
 * Exit status: 0 = every verified frame matched, 1 = mismatch or failure, 2 = usage.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>
#include <vulkan/vulkan.h>

/* ---- wire protocol (display-core/rust/src/scanout.rs) ------------------------------------- */

#define SVSO_MAGIC 0x4F535653u
#define SVSO_VERSION 1u
#define MSG_WORDS 16
#define MAX_BUFFERS 4
enum { MSG_HELLO = 1, MSG_CONFIG, MSG_EDID, MSG_FLIP, MSG_FLIP_DONE, MSG_CURSOR, MSG_BYE, MSG_REFUSED };
#define FLIP_HAS_FENCE 1u
#define FLIP_VERIFY 2u
#define DONE_VERIFIED 1u
#define DONE_CPU_MATCH 2u
#define DONE_GPU_MATCH 4u
#define DRM_FORMAT_ABGR8888 0x34324241u

static void die(const char *what) {
    fprintf(stderr, "svbox-scanout: %s%s%s\n", what, errno ? ": " : "", errno ? strerror(errno) : "");
    exit(1);
}

static void send_msg(int sock, const uint32_t words[MSG_WORDS], int fd) {
    struct iovec iov = {(void *)words, MSG_WORDS * 4};
    char control[CMSG_SPACE(sizeof(int))];
    struct msghdr msg = {0};
    msg.msg_iov = &iov;
    msg.msg_iovlen = 1;
    if (fd >= 0) {
        memset(control, 0, sizeof(control));
        msg.msg_control = control;
        msg.msg_controllen = sizeof(control);
        struct cmsghdr *cmsg = CMSG_FIRSTHDR(&msg);
        cmsg->cmsg_level = SOL_SOCKET;
        cmsg->cmsg_type = SCM_RIGHTS;
        cmsg->cmsg_len = CMSG_LEN(sizeof(int));
        memcpy(CMSG_DATA(cmsg), &fd, sizeof(int));
    }
    if (sendmsg(sock, &msg, MSG_NOSIGNAL) != MSG_WORDS * 4) die("sendmsg");
}

/* Receives one message; file descriptors attached to it are stored in fds. Returns their count. */
static int recv_msg(int sock, uint32_t words[MSG_WORDS], int fds[MAX_BUFFERS]) {
    size_t filled = 0;
    int nfds = 0;
    while (filled < MSG_WORDS * 4) {
        struct iovec iov = {(char *)words + filled, MSG_WORDS * 4 - filled};
        char control[CMSG_SPACE(sizeof(int) * MAX_BUFFERS)];
        struct msghdr msg = {0};
        msg.msg_iov = &iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control;
        msg.msg_controllen = sizeof(control);
        ssize_t got = recvmsg(sock, &msg, 0);
        if (got < 0 && errno == EINTR) continue;
        if (got <= 0) die(got == 0 ? "display core closed the connection" : "recvmsg");
        for (struct cmsghdr *cmsg = CMSG_FIRSTHDR(&msg); cmsg; cmsg = CMSG_NXTHDR(&msg, cmsg)) {
            if (cmsg->cmsg_level != SOL_SOCKET || cmsg->cmsg_type != SCM_RIGHTS) continue;
            int count = (int)((cmsg->cmsg_len - CMSG_LEN(0)) / sizeof(int));
            for (int i = 0; i < count && nfds < MAX_BUFFERS; ++i) memcpy(&fds[nfds++], CMSG_DATA(cmsg) + i * sizeof(int), sizeof(int));
        }
        filled += (size_t)got;
    }
    if (words[0] != SVSO_MAGIC) die("bad magic from display core");
    return nfds;
}

static void read_exact(int sock, void *out, size_t len) {
    size_t filled = 0;
    while (filled < len) {
        ssize_t got = read(sock, (char *)out + filled, len - filled);
        if (got < 0 && errno == EINTR) continue;
        if (got <= 0) die("short read");
        filled += (size_t)got;
    }
}

/* ---- pattern and CRC ------------------------------------------------------------------------ */

static uint32_t crc_table[256];
static void crc_init(void) {
    for (uint32_t i = 0; i < 256; ++i) {
        uint32_t c = i;
        for (int k = 0; k < 8; ++k) c = (c & 1) ? 0xEDB88320u ^ (c >> 1) : c >> 1;
        crc_table[i] = c;
    }
}

/* CRC-32 over R, G, B of every visible pixel (alpha and row padding excluded), like the host. */
static uint32_t crc_rgb(const uint8_t *pixels, uint32_t width, uint32_t height, uint32_t stride) {
    uint32_t crc = 0xFFFFFFFFu;
    for (uint32_t y = 0; y < height; ++y) {
        const uint8_t *row = pixels + (size_t)y * stride;
        for (uint32_t x = 0; x < width; ++x) {
            for (int c = 0; c < 3; ++c) crc = crc_table[(crc ^ row[x * 4 + c]) & 0xFF] ^ (crc >> 8);
        }
    }
    return crc ^ 0xFFFFFFFFu;
}

#define GRID_COLS 16
#define GRID_ROWS 9
#define BAR_WIDTH 8

static void cell_color(uint32_t cx, uint32_t cy, uint32_t frame, uint8_t rgb[3]) {
    rgb[0] = (uint8_t)(cx * 16 + frame * 3);
    rgb[1] = (uint8_t)(cy * 28 + frame * 5);
    rgb[2] = (uint8_t)((cx + cy) * 13 + frame * 7);
}

static uint32_t bar_x(uint32_t frame, uint32_t width) { return (frame * BAR_WIDTH) % (width - BAR_WIDTH); }

/* The frame as it must look, written by the CPU. Also the renderer of --cpu mode. */
static void draw_expected(uint8_t *pixels, uint32_t width, uint32_t height, uint32_t stride, uint32_t frame) {
    uint32_t cw = width / GRID_COLS, ch = height / GRID_ROWS, bar = bar_x(frame, width);
    for (uint32_t y = 0; y < height; ++y) {
        uint8_t *row = pixels + (size_t)y * stride;
        uint32_t cy = y / ch < GRID_ROWS ? y / ch : GRID_ROWS - 1;
        for (uint32_t x = 0; x < width; ++x) {
            uint8_t rgb[3];
            if (x >= bar && x < bar + BAR_WIDTH) {
                rgb[0] = rgb[1] = rgb[2] = 255;
            } else {
                cell_color(x / cw < GRID_COLS ? x / cw : GRID_COLS - 1, cy, frame, rgb);
            }
            row[x * 4 + 0] = rgb[0];
            row[x * 4 + 1] = rgb[1];
            row[x * 4 + 2] = rgb[2];
            row[x * 4 + 3] = 255;
        }
    }
}

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1000.0 + ts.tv_nsec / 1e6;
}

/* ---- Vulkan ---------------------------------------------------------------------------------- */

#define VK_CHECK(call)                                                        \
    do {                                                                      \
        VkResult vk_result = (call);                                          \
        if (vk_result != VK_SUCCESS) {                                        \
            fprintf(stderr, "svbox-scanout: %s failed: VkResult %d\n", #call, vk_result); \
            exit(1);                                                          \
        }                                                                     \
    } while (0)

struct gpu {
    VkInstance instance;
    VkPhysicalDevice physical;
    VkDevice device;
    VkQueue queue;
    uint32_t family;
    VkCommandPool pool;
    VkCommandBuffer cmd;
    VkRenderPass pass;
    VkImage image[MAX_BUFFERS];
    VkDeviceMemory memory[MAX_BUFFERS];
    VkImageView view[MAX_BUFFERS];
    VkFramebuffer framebuffer[MAX_BUFFERS];
    VkBuffer readback;
    VkDeviceMemory readback_memory;
    uint8_t *readback_map;
    int fence_fd_supported;
    char device_name[VK_MAX_PHYSICAL_DEVICE_NAME_SIZE];
    uint32_t api_version;
};

static int has_extension(const VkExtensionProperties *list, uint32_t count, const char *name) {
    for (uint32_t i = 0; i < count; ++i) {
        if (strcmp(list[i].extensionName, name) == 0) return 1;
    }
    return 0;
}

static uint32_t memory_type(VkPhysicalDevice physical, uint32_t bits, VkMemoryPropertyFlags wanted) {
    VkPhysicalDeviceMemoryProperties props;
    vkGetPhysicalDeviceMemoryProperties(physical, &props);
    for (uint32_t i = 0; i < props.memoryTypeCount; ++i) {
        if ((bits & (1u << i)) && (props.memoryTypes[i].propertyFlags & wanted) == wanted) return i;
    }
    errno = 0;
    die("no suitable Vulkan memory type");
    return 0;
}

static void gpu_init(struct gpu *g, uint32_t width, uint32_t height, uint32_t stride, uint32_t size_bytes, int count, const int fds[]) {
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, NULL, "svbox-scanout", 1, "svbox", 1, VK_API_VERSION_1_1};
    VkInstanceCreateInfo instance_info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
    instance_info.pApplicationInfo = &app;
    VK_CHECK(vkCreateInstance(&instance_info, NULL, &g->instance));

    uint32_t device_count = 1;
    VkResult enumerated = vkEnumeratePhysicalDevices(g->instance, &device_count, &g->physical);
    if ((enumerated != VK_SUCCESS && enumerated != VK_INCOMPLETE) || device_count == 0) {
        errno = 0;
        die("no Vulkan device");
    }
    VkPhysicalDeviceProperties props;
    vkGetPhysicalDeviceProperties(g->physical, &props);
    snprintf(g->device_name, sizeof(g->device_name), "%s", props.deviceName);
    g->api_version = props.apiVersion;

    uint32_t ext_count = 0;
    vkEnumerateDeviceExtensionProperties(g->physical, NULL, &ext_count, NULL);
    VkExtensionProperties *exts = calloc(ext_count, sizeof(*exts));
    vkEnumerateDeviceExtensionProperties(g->physical, NULL, &ext_count, exts);
    const char *required[] = {
        VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME,
        VK_EXT_EXTERNAL_MEMORY_DMA_BUF_EXTENSION_NAME,
        VK_EXT_IMAGE_DRM_FORMAT_MODIFIER_EXTENSION_NAME,
        VK_KHR_IMAGE_FORMAT_LIST_EXTENSION_NAME,
    };
    const char *enabled[8];
    uint32_t enabled_count = 0;
    for (size_t i = 0; i < sizeof(required) / sizeof(required[0]); ++i) {
        if (!has_extension(exts, ext_count, required[i])) {
            fprintf(stderr, "svbox-scanout: %s lacks %s: it cannot import an explicit-layout dma-buf\n", g->device_name, required[i]);
            exit(1);
        }
        enabled[enabled_count++] = required[i];
    }
    g->fence_fd_supported = has_extension(exts, ext_count, VK_KHR_EXTERNAL_FENCE_FD_EXTENSION_NAME);
    if (g->fence_fd_supported) enabled[enabled_count++] = VK_KHR_EXTERNAL_FENCE_FD_EXTENSION_NAME;
    free(exts);

    uint32_t family_count = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(g->physical, &family_count, NULL);
    VkQueueFamilyProperties *families = calloc(family_count, sizeof(*families));
    vkGetPhysicalDeviceQueueFamilyProperties(g->physical, &family_count, families);
    g->family = UINT32_MAX;
    for (uint32_t i = 0; i < family_count; ++i) {
        if (families[i].queueFlags & VK_QUEUE_GRAPHICS_BIT) {
            g->family = i;
            break;
        }
    }
    free(families);
    if (g->family == UINT32_MAX) {
        errno = 0;
        die("no graphics queue");
    }

    float priority = 1.0f;
    VkDeviceQueueCreateInfo queue_info = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, NULL, 0, g->family, 1, &priority};
    VkDeviceCreateInfo device_info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO};
    device_info.queueCreateInfoCount = 1;
    device_info.pQueueCreateInfos = &queue_info;
    device_info.enabledExtensionCount = enabled_count;
    device_info.ppEnabledExtensionNames = enabled;
    VK_CHECK(vkCreateDevice(g->physical, &device_info, NULL, &g->device));
    vkGetDeviceQueue(g->device, g->family, 0, &g->queue);

    VkCommandPoolCreateInfo pool_info = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, NULL, VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, g->family};
    VK_CHECK(vkCreateCommandPool(g->device, &pool_info, NULL, &g->pool));
    VkCommandBufferAllocateInfo cmd_info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, NULL, g->pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    VK_CHECK(vkAllocateCommandBuffers(g->device, &cmd_info, &g->cmd));

    VkAttachmentDescription attachment = {0};
    attachment.format = VK_FORMAT_R8G8B8A8_UNORM;
    attachment.samples = VK_SAMPLE_COUNT_1_BIT;
    attachment.loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
    attachment.storeOp = VK_ATTACHMENT_STORE_OP_STORE;
    attachment.stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE;
    attachment.stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
    attachment.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    attachment.finalLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
    VkAttachmentReference color_ref = {0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL};
    VkSubpassDescription subpass = {0};
    subpass.pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS;
    subpass.colorAttachmentCount = 1;
    subpass.pColorAttachments = &color_ref;
    VkRenderPassCreateInfo pass_info = {VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO};
    pass_info.attachmentCount = 1;
    pass_info.pAttachments = &attachment;
    pass_info.subpassCount = 1;
    pass_info.pSubpasses = &subpass;
    VK_CHECK(vkCreateRenderPass(g->device, &pass_info, NULL, &g->pass));

    for (int i = 0; i < count; ++i) {
        /* The layout is stated, not negotiated: one plane, offset 0, the host's row pitch. */
        VkSubresourceLayout plane = {0};
        plane.offset = 0;
        plane.rowPitch = stride;
        VkImageDrmFormatModifierExplicitCreateInfoEXT modifier = {VK_STRUCTURE_TYPE_IMAGE_DRM_FORMAT_MODIFIER_EXPLICIT_CREATE_INFO_EXT};
        modifier.drmFormatModifier = 0; /* DRM_FORMAT_MOD_LINEAR */
        modifier.drmFormatModifierPlaneCount = 1;
        modifier.pPlaneLayouts = &plane;
        VkExternalMemoryImageCreateInfo external = {VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_IMAGE_CREATE_INFO, &modifier, VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT};
        VkImageCreateInfo image_info = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, &external};
        image_info.imageType = VK_IMAGE_TYPE_2D;
        image_info.format = VK_FORMAT_R8G8B8A8_UNORM;
        image_info.extent = (VkExtent3D){width, height, 1};
        image_info.mipLevels = 1;
        image_info.arrayLayers = 1;
        image_info.samples = VK_SAMPLE_COUNT_1_BIT;
        image_info.tiling = VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT;
        image_info.usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
        image_info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
        image_info.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
        VK_CHECK(vkCreateImage(g->device, &image_info, NULL, &g->image[i]));

        VkMemoryRequirements reqs;
        vkGetImageMemoryRequirements(g->device, g->image[i], &reqs);
        if (reqs.size > size_bytes) {
            fprintf(stderr, "svbox-scanout: driver wants %llu bytes for the image, the buffer has %u\n", (unsigned long long)reqs.size, size_bytes);
            exit(1);
        }
        VkMemoryFdPropertiesKHR fd_props = {VK_STRUCTURE_TYPE_MEMORY_FD_PROPERTIES_KHR};
        PFN_vkGetMemoryFdPropertiesKHR get_fd_props = (PFN_vkGetMemoryFdPropertiesKHR)vkGetDeviceProcAddr(g->device, "vkGetMemoryFdPropertiesKHR");
        VK_CHECK(get_fd_props(g->device, VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT, fds[i], &fd_props));

        /* Vulkan takes ownership of the descriptor it imports; keep ours for --cpu and reuse. */
        int import_fd = dup(fds[i]);
        if (import_fd < 0) die("dup");
        VkMemoryDedicatedAllocateInfo dedicated = {VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, NULL, g->image[i], VK_NULL_HANDLE};
        VkImportMemoryFdInfoKHR import = {VK_STRUCTURE_TYPE_IMPORT_MEMORY_FD_INFO_KHR, &dedicated, VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT, import_fd};
        VkMemoryAllocateInfo alloc = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, &import, size_bytes, memory_type(g->physical, reqs.memoryTypeBits & fd_props.memoryTypeBits, 0)};
        VK_CHECK(vkAllocateMemory(g->device, &alloc, NULL, &g->memory[i]));
        VK_CHECK(vkBindImageMemory(g->device, g->image[i], g->memory[i], 0));

        VkImageViewCreateInfo view_info = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO};
        view_info.image = g->image[i];
        view_info.viewType = VK_IMAGE_VIEW_TYPE_2D;
        view_info.format = VK_FORMAT_R8G8B8A8_UNORM;
        view_info.subresourceRange = (VkImageSubresourceRange){VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
        VK_CHECK(vkCreateImageView(g->device, &view_info, NULL, &g->view[i]));
        VkFramebufferCreateInfo fb_info = {VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO};
        fb_info.renderPass = g->pass;
        fb_info.attachmentCount = 1;
        fb_info.pAttachments = &g->view[i];
        fb_info.width = width;
        fb_info.height = height;
        fb_info.layers = 1;
        VK_CHECK(vkCreateFramebuffer(g->device, &fb_info, NULL, &g->framebuffer[i]));
    }

    VkBufferCreateInfo buffer_info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
    buffer_info.size = (VkDeviceSize)width * height * 4;
    buffer_info.usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT;
    buffer_info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    VK_CHECK(vkCreateBuffer(g->device, &buffer_info, NULL, &g->readback));
    VkMemoryRequirements buffer_reqs;
    vkGetBufferMemoryRequirements(g->device, g->readback, &buffer_reqs);
    VkMemoryAllocateInfo buffer_alloc = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, NULL, buffer_reqs.size,
                                         memory_type(g->physical, buffer_reqs.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)};
    VK_CHECK(vkAllocateMemory(g->device, &buffer_alloc, NULL, &g->readback_memory));
    VK_CHECK(vkBindBufferMemory(g->device, g->readback, g->readback_memory, 0));
    VK_CHECK(vkMapMemory(g->device, g->readback_memory, 0, VK_WHOLE_SIZE, 0, (void **)&g->readback_map));
}

/* Renders frame `frame` into buffer `index`. With `readback`, also copies the result into the
 * readback buffer. Returns a sync_file descriptor for the submission, or -1 after waiting. */
static int gpu_render(struct gpu *g, int index, uint32_t width, uint32_t height, uint32_t frame, int readback) {
    VkCommandBufferBeginInfo begin = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, NULL, VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    VK_CHECK(vkBeginCommandBuffer(g->cmd, &begin));
    VkClearValue clear = {.color = {.float32 = {0.0f, 0.0f, 0.0f, 1.0f}}};
    VkRenderPassBeginInfo pass = {VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO};
    pass.renderPass = g->pass;
    pass.framebuffer = g->framebuffer[index];
    pass.renderArea.extent = (VkExtent2D){width, height};
    pass.clearValueCount = 1;
    pass.pClearValues = &clear;
    vkCmdBeginRenderPass(g->cmd, &pass, VK_SUBPASS_CONTENTS_INLINE);

    /* The pattern is drawn by the GPU as coloured rectangles (the driver rasterises them). */
    uint32_t cw = width / GRID_COLS, ch = height / GRID_ROWS, bar = bar_x(frame, width);
    for (uint32_t cy = 0; cy < GRID_ROWS; ++cy) {
        for (uint32_t cx = 0; cx < GRID_COLS; ++cx) {
            uint8_t rgb[3];
            cell_color(cx, cy, frame, rgb);
            VkClearAttachment what = {VK_IMAGE_ASPECT_COLOR_BIT, 0, {.color = {.float32 = {rgb[0] / 255.0f, rgb[1] / 255.0f, rgb[2] / 255.0f, 1.0f}}}};
            VkClearRect where = {{{(int32_t)(cx * cw), (int32_t)(cy * ch)},
                                  {cx == GRID_COLS - 1 ? width - cx * cw : cw, cy == GRID_ROWS - 1 ? height - cy * ch : ch}},
                                 0, 1};
            vkCmdClearAttachments(g->cmd, 1, &what, 1, &where);
        }
    }
    VkClearAttachment white = {VK_IMAGE_ASPECT_COLOR_BIT, 0, {.color = {.float32 = {1.0f, 1.0f, 1.0f, 1.0f}}}};
    VkClearRect bar_rect = {{{(int32_t)bar, 0}, {BAR_WIDTH, height}}, 0, 1};
    vkCmdClearAttachments(g->cmd, 1, &white, 1, &bar_rect);
    vkCmdEndRenderPass(g->cmd);

    if (readback) {
        VkBufferImageCopy region = {0};
        region.imageSubresource = (VkImageSubresourceLayers){VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
        region.imageExtent = (VkExtent3D){width, height, 1};
        vkCmdCopyImageToBuffer(g->cmd, g->image[index], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, g->readback, 1, &region);
    }
    VK_CHECK(vkEndCommandBuffer(g->cmd));

    VkExportFenceCreateInfo export_info = {VK_STRUCTURE_TYPE_EXPORT_FENCE_CREATE_INFO, NULL, VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT};
    VkFenceCreateInfo fence_info = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, (g->fence_fd_supported && !readback) ? &export_info : NULL, 0};
    VkFence fence;
    VK_CHECK(vkCreateFence(g->device, &fence_info, NULL, &fence));
    VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO};
    submit.commandBufferCount = 1;
    submit.pCommandBuffers = &g->cmd;
    VK_CHECK(vkQueueSubmit(g->queue, 1, &submit, fence));

    int sync_fd = -1, exported = 0;
    if (g->fence_fd_supported && !readback) {
        /* Hand the host a sync_file instead of waiting here: explicit synchronisation. The host
         * waits on it before it samples the buffer and only then answers the flip, so the
         * command buffer is free again when the next frame is recorded. */
        PFN_vkGetFenceFdKHR get_fence_fd = (PFN_vkGetFenceFdKHR)vkGetDeviceProcAddr(g->device, "vkGetFenceFdKHR");
        VkFenceGetFdInfoKHR get = {VK_STRUCTURE_TYPE_FENCE_GET_FD_INFO_KHR, NULL, fence, VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT};
        exported = get_fence_fd != NULL && get_fence_fd(g->device, &get, &sync_fd) == VK_SUCCESS;
        if (!exported) sync_fd = -1;
    }
    /* Exporting a sync_file resets the fence (copy transference), so it must not be waited on
     * afterwards. A fence that was already signalled exports as -1: nothing to wait for. */
    if (!exported) VK_CHECK(vkWaitForFences(g->device, 1, &fence, VK_TRUE, 5000000000ull));
    vkDestroyFence(g->device, fence, NULL);
    return sync_fd;
}

/* ---- main ------------------------------------------------------------------------------------ */

int main(int argc, char **argv) {
    const char *socket_path = getenv("SVBOX_SCANOUT_SOCKET");
    uint32_t frames = 120, verify_every = 30;
    int cpu_mode = 0;
    for (int i = 1; i < argc; ++i) {
        if (!strcmp(argv[i], "--frames") && i + 1 < argc) frames = (uint32_t)atoi(argv[++i]);
        else if (!strcmp(argv[i], "--verify-every") && i + 1 < argc) verify_every = (uint32_t)atoi(argv[++i]);
        else if (!strcmp(argv[i], "--socket") && i + 1 < argc) socket_path = argv[++i];
        else if (!strcmp(argv[i], "--cpu")) cpu_mode = 1;
        else {
            fprintf(stderr, "usage: svbox-scanout [--frames N] [--verify-every K] [--cpu] [--socket PATH]\n");
            return 2;
        }
    }
    if (socket_path == NULL) socket_path = "/run/svbox/scanout.sock";
    if (frames == 0) frames = 1;
    if (verify_every == 0) verify_every = 1;
    crc_init();

    int sock = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    struct sockaddr_un addr = {.sun_family = AF_UNIX};
    snprintf(addr.sun_path, sizeof(addr.sun_path), "%s", socket_path);
    if (sock < 0 || connect(sock, (struct sockaddr *)&addr, sizeof(addr)) != 0) die(socket_path);

    uint32_t words[MSG_WORDS] = {SVSO_MAGIC, MSG_HELLO, SVSO_VERSION, 0, 0, 3};
    send_msg(sock, words, -1);
    int fds[MAX_BUFFERS] = {-1, -1, -1, -1};
    int count = recv_msg(sock, words, fds);
    if (words[1] == MSG_REFUSED) {
        fprintf(stderr, "svbox-scanout: refused by the display core (code %u: 1 version, 2 GPU budget, 3 allocation, 4 busy)\n", words[2]);
        return 1;
    }
    if (words[1] != MSG_CONFIG || count == 0 || (uint32_t)count != words[9]) {
        errno = 0;
        die("unexpected reply to hello");
    }
    uint32_t width = words[3], height = words[4], stride = words[5], format = words[6], size_bytes = words[10];
    uint64_t modifier = words[7] | (uint64_t)words[8] << 32;
    printf("scanout: %d buffers %ux%u, row pitch %u bytes, fourcc %.4s, modifier 0x%llx (LINEAR), %u bytes each\n", count, width, height, stride,
           (const char *)&format, (unsigned long long)modifier, size_bytes);
    if (format != DRM_FORMAT_ABGR8888 || modifier != 0 || stride < width * 4) {
        errno = 0;
        die("unsupported buffer layout");
    }

    int dummy[MAX_BUFFERS];
    recv_msg(sock, words, dummy);
    if (words[1] != MSG_EDID) {
        errno = 0;
        die("expected EDID");
    }
    uint8_t edid[128];
    read_exact(sock, edid, sizeof(edid));
    uint8_t sum = 0;
    for (int i = 0; i < 128; ++i) sum += edid[i];
    uint32_t edid_w = edid[56] | (uint32_t)(edid[58] >> 4) << 8, edid_h = edid[59] | (uint32_t)(edid[61] >> 4) << 8;
    printf("monitor: EDID %s, name \"%.11s\", preferred mode %ux%u\n", sum == 0 ? "checksum ok" : "CHECKSUM BAD", (const char *)&edid[77], edid_w, edid_h);

    struct gpu gpu = {0};
    uint8_t *maps[MAX_BUFFERS] = {0};
    if (cpu_mode) {
        for (int i = 0; i < count; ++i) {
            maps[i] = mmap(NULL, size_bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fds[i], 0);
            if (maps[i] == MAP_FAILED) die("mmap of the dma-buf");
        }
        printf("renderer: CPU through mmap of the dma-buf (no guest GPU driver involved)\n");
    } else {
        gpu_init(&gpu, width, height, stride, size_bytes, count, fds);
        printf("renderer: %s, Vulkan %u.%u.%u, explicit DRM-modifier import, sync_file export %s\n", gpu.device_name, VK_VERSION_MAJOR(gpu.api_version),
               VK_VERSION_MINOR(gpu.api_version), VK_VERSION_PATCH(gpu.api_version), gpu.fence_fd_supported ? "available" : "not available");
    }

    uint8_t *expected = malloc((size_t)width * height * 4);
    uint32_t verified = 0, passed = 0, fences = 0;
    double start = now_ms(), flip_ms_total = 0;
    for (uint32_t frame = 0; frame < frames; ++frame) {
        int index = (int)(frame % (uint32_t)count);
        int verify = frame % verify_every == 0 || frame == frames - 1;
        uint32_t guest_crc = 0, expected_crc = 0;
        int sync_fd = -1;
        if (cpu_mode) {
            draw_expected(maps[index], width, height, stride, frame);
            if (verify) guest_crc = crc_rgb(maps[index], width, height, stride);
        } else {
            sync_fd = gpu_render(&gpu, index, width, height, frame, verify);
            if (verify) guest_crc = crc_rgb(gpu.readback_map, width, height, width * 4);
        }
        if (verify) {
            draw_expected(expected, width, height, width * 4, frame);
            expected_crc = crc_rgb(expected, width, height, width * 4);
        }
        uint32_t flip[MSG_WORDS] = {SVSO_MAGIC, MSG_FLIP, (uint32_t)index, frame, 0, 0, width, height,
                                    (sync_fd >= 0 ? FLIP_HAS_FENCE : 0) | (verify ? FLIP_VERIFY : 0), guest_crc};
        double sent = now_ms();
        send_msg(sock, flip, sync_fd);
        if (sync_fd >= 0) {
            close(sync_fd);
            ++fences;
        }
        recv_msg(sock, words, dummy);
        flip_ms_total += now_ms() - sent;
        if (words[1] != MSG_FLIP_DONE || words[3] != frame) {
            errno = 0;
            die("unexpected reply to flip");
        }
        if (verify) {
            int gpu_checked = (words[4] & DONE_VERIFIED) && (words[6] != 0 || (words[4] & DONE_GPU_MATCH));
            int ok = expected_crc == guest_crc && (words[4] & DONE_CPU_MATCH) && ((words[4] & DONE_GPU_MATCH) || !gpu_checked);
            ++verified;
            passed += (uint32_t)ok;
            printf("frame %4u: expected %08x  guest-%s %08x  host-cpu %08x  host-gpu %s%08x  -> %s\n", frame, expected_crc, cpu_mode ? "cpu" : "vulkan", guest_crc,
                   words[5], gpu_checked ? "" : "(output detached) ", words[6], ok ? "MATCH" : "MISMATCH");
        }
    }
    double seconds = (now_ms() - start) / 1000.0;
    uint32_t bye[MSG_WORDS] = {SVSO_MAGIC, MSG_BYE};
    send_msg(sock, bye, -1);
    close(sock);

    printf("RESULT pixel_check=%s verified=%u/%u frames=%u fps=%.1f flip_roundtrip_ms=%.2f sync_file_fences=%u renderer=\"%s\" size=%ux%u pitch=%u\n",
           passed == verified ? "PASS" : "FAIL", passed, verified, frames, frames / seconds, flip_ms_total / frames, fences,
           cpu_mode ? "cpu-mmap" : gpu.device_name, width, height, stride);
    return passed == verified ? 0 : 1;
}
