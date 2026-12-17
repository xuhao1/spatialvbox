// C ABI of the vendor-Vulkan output presenter (Stage 4). Same job and same threading rules as
// the EGL presenter in presenter.h, plus the one thing the vendor EGL cannot do: sample a dma-buf
// the GUEST allocated (a stock Mesa swapchain image) without copying it through the CPU.
//
// A `vkp` owns its own VkInstance and VkDevice, so, like an EGL context, it is created, used and
// destroyed on one thread and holds no GPU object once destroyed.
#pragma once

#include <stdint.h>

#include "presenter.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct vkp vkp;

// A client-allocated dma-buf with an explicit linear layout.
typedef struct vkp_dmabuf {
    uint64_t key;         // identity of the buffer (never reused); the import is cached under it
    int fd;               // borrowed; the presenter duplicates what it keeps
    int width;
    int height;
    int stride_bytes;
    int offset_bytes;
    uint32_t fourcc;      // DRM_FORMAT_{ARGB,XRGB,ABGR,XBGR}8888
} vkp_dmabuf;

// How a dma-buf reached the GPU (vkp_dmabuf_mode).
enum {
    VKP_DMABUF_NONE = 0,
    VKP_DMABUF_IN_PLACE = 1,   // imported as a VkImage; the blit samples the client's memory
    VKP_DMABUF_GPU_COPY = 2,   // imported as a VkBuffer; one GPU copy into a sampled image
};

// Probes the vendor driver without a surface. Returns 1 when a presenter can be created, 0 when
// not; `json` (optional) receives one line describing what the driver offers.
int vkp_probe(char* json, int json_len);

vkp* vkp_create(struct ANativeWindow* window, int width, int height, char* error, int error_len);
void vkp_destroy(vkp* p);
// One line of JSON: device, swapchain configuration, which imports the driver accepted.
const char* vkp_info(vkp* p);
// One line of JSON with running totals (frames, imports by mode, fences by mode, CPU bytes).
const char* vkp_stats(vkp* p);

// Same contracts as the svp_* functions of presenter.h.
int vkp_set_source_size(vkp* p, int width, int height);
int vkp_upload(vkp* p, int x, int y, int width, int height, const void* pixels, int stride_pixels);
int vkp_present_staging(vkp* p, int bgr, const int32_t* rects, int count);
int vkp_present_buffer(vkp* p, svb* buffers, int index, const int32_t* rects, int count);
void vkp_release_buffers(vkp* p);
int vkp_readback(vkp* p, svb* buffers, int index, int bgr, int width, int height, void* out_rgba);

// Draws a client dma-buf to the surface with no CPU copy. `sync_fd` (-1 for none) is a
// sync_file that signals when the client's rendering is complete; it is consumed. The GPU waits
// for it (imported as a semaphore); only if the driver refuses the import does the CPU poll it.
// Returns microseconds spent, or a negative value on failure.
int vkp_present_dmabuf(vkp* p, const vkp_dmabuf* buffer, int sync_fd, const int32_t* rects, int count);
// What the blit produces for that buffer: tight RGBA rows, top first (buffer->width x height).
int vkp_readback_dmabuf(vkp* p, const vkp_dmabuf* buffer, void* out_rgba);
int vkp_dmabuf_mode(vkp* p, uint64_t key);

#ifdef __cplusplus
}
#endif
