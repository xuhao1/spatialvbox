// C ABI of the display core's NDK layer. Everything that must call an Android or EGL C API lives
// behind these functions; the Rust core (display-core/rust) owns all decisions and threads.
//
// Threading: an `svp` (presenter) is created, used and destroyed on one thread, the render thread.
// An `svb` (buffer set) may be allocated and freed on any thread; its GL textures belong to the
// presenter that imported them.
#pragma once

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

struct ANativeWindow;
typedef struct svp svp;
typedef struct svb svb;

// ---- output presenter (vendor EGL -> android.view.Surface) ------------------------------------

// Creates an EGL context on the vendor driver and a window surface for `window`
// (buffers: width x height, RGBA_8888, sRGB full range). Takes its own reference on the window.
// Returns NULL on failure; `error` (optional, `error_len` bytes) receives the reason.
svp* svp_create(struct ANativeWindow* window, int width, int height, char* error, int error_len);
// Releases every GPU resource: textures, surface, context. The window reference is dropped.
void svp_destroy(svp* p);
// One line of JSON: renderer, EGL features in use, surface configuration.
const char* svp_info(svp* p);

// (Re)allocates the staging texture the shared-memory framebuffer is uploaded into.
int svp_set_source_size(svp* p, int width, int height);
// Uploads one rectangle. `pixels` points at the rectangle's first pixel; rows are `stride_pixels`
// 4-byte pixels apart.
int svp_upload(svp* p, int x, int y, int width, int height, const void* pixels, int stride_pixels);
// Draws the staging texture (BGRX byte order when `bgr` != 0) to the surface and queues the
// buffer. `rects` are `count` x,y,w,h quadruples of damage in source pixels (top-left origin).
// Returns microseconds spent, or a negative value on failure.
int svp_present_staging(svp* p, int bgr, const int32_t* rects, int count);
// Same, sampling scanout buffer `index` of `buffers` in place.
int svp_present_buffer(svp* p, svb* buffers, int index, const int32_t* rects, int count);
// Drops the textures made from scanout buffers; call before their buffer set is freed.
void svp_release_buffers(svp* p);
// Renders the source through the blit shader into an offscreen target and reads it back as
// tightly packed RGBA rows, top row first. `buffers` NULL reads the staging texture.
int svp_readback(svp* p, svb* buffers, int index, int bgr, int width, int height, void* out_rgba);

// ---- shared buffers (linear AHardwareBuffer, exported as dma-buf) ------------------------------

// Allocates `count` buffers with CPU-read and GPU usage and verifies that all share one linear
// layout. Returns NULL on failure.
svb* svb_alloc(int width, int height, int count, char* error, int error_len);
void svb_free(svb* b);
int svb_count(svb* b);
int svb_stride_pixels(svb* b);
// Bytes of the dma-buf behind each buffer.
int64_t svb_size_bytes(svb* b);
// dma-buf file descriptor of buffer `index`, owned by the set (do not close), or -1.
int svb_fd(svb* b, int index);
// Maps buffer `index` for CPU reading. `*pixels` stays valid until svb_unlock.
int svb_lock(svb* b, int index, const void** pixels);
int svb_unlock(svb* b, int index);

#ifdef __cplusplus
}
#endif
