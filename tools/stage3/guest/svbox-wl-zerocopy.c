/*
 * svbox-wl-zerocopy: a Wayland client that presents through SpatialVBox's embedded compositor
 * without any copy, and the guest half of the pixel-integrity check of that path (PSW-10).
 *
 * The host GPU (the vendor Adreno driver) can sample only buffers it allocated itself, so the
 * allocation is turned around with the svbox_allocator_v1 protocol:
 *
 *   1. the compositor allocates linear buffers and sends their dma-buf descriptors and layout;
 *   2. this program imports them into the guest Vulkan driver with exactly that layout
 *      (VK_EXT_image_drm_format_modifier, explicit row pitch) and renders into them;
 *   3. each one is wrapped in a wl_buffer through the standard zwp_linux_dmabuf_v1 and attached
 *      to an ordinary xdg_toplevel; with zwp_linux_explicit_synchronization_v1 the commit
 *      carries the sync_file of the rendering;
 *   4. the compositor recognises its own buffers and the host GPU samples them in place.
 *
 * On "verify" frames the frame is read back through Vulkan and its CRC sent with
 * svbox_buffer_pool_v1.verify; the compositor answers with the CRC of the same buffer through
 * its CPU mapping and through the host GPU. Four values must agree:
 *
 *     expected pattern == guest Vulkan readback == host CPU readback == host GPU readback
 *
 * The Vulkan and pattern code is the one verified in Stage 2 (svbox-scanout.c), included as is.
 *
 * Build: see tools/stage3/guest/build-wl-zerocopy.sh (wayland-scanner + gcc, inside the guest).
 * A new window has no screen for a moment (its PICO window opens about a second after it is
 * mapped), and a window without a screen is composed, not sampled in place. The run therefore
 * starts with a warm-up of up to --warmup seconds that ends as soon as the compositor reports a
 * direct presentation; warm-up frames are not counted.
 *
 * Run:   svbox-wl-zerocopy [--frames N] [--verify-every K] [--size WxH] [--cpu] [--warmup SECONDS]
 *                          [--hold SECONDS]
 * Exit status: 0 = every verified frame matched, 1 = mismatch or failure, 2 = usage.
 */
#define main svbox_scanout_main
#include "svbox-scanout.c"
#undef main

#include <wayland-client.h>

#include "linux-dmabuf-client.h"
#include "linux-explicit-sync-client.h"
#include "svbox-allocator-client.h"
#include "xdg-shell-client.h"

struct client {
    struct wl_display *display;
    struct wl_compositor *compositor;
    struct xdg_wm_base *wm;
    struct zwp_linux_dmabuf_v1 *dmabuf;
    struct zwp_linux_explicit_synchronization_v1 *explicit_sync;
    struct svbox_allocator_v1 *allocator;
    /* pool */
    uint32_t width, height, stride, format, size_bytes, count;
    int fds[MAX_BUFFERS];
    int pool_done, pool_failed;
    /* window */
    int configured, closed, frame_done;
    /* verification */
    int verdict_ready;
    uint32_t verdict_flags, host_cpu_crc, host_gpu_crc;
    uint32_t released;
};

static void registry_global(void *data, struct wl_registry *registry, uint32_t name, const char *interface, uint32_t version) {
    struct client *c = data;
    if (!strcmp(interface, wl_compositor_interface.name)) c->compositor = wl_registry_bind(registry, name, &wl_compositor_interface, version < 4 ? version : 4);
    else if (!strcmp(interface, xdg_wm_base_interface.name)) c->wm = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
    else if (!strcmp(interface, zwp_linux_dmabuf_v1_interface.name)) c->dmabuf = wl_registry_bind(registry, name, &zwp_linux_dmabuf_v1_interface, version < 3 ? version : 3);
    else if (!strcmp(interface, zwp_linux_explicit_synchronization_v1_interface.name))
        c->explicit_sync = wl_registry_bind(registry, name, &zwp_linux_explicit_synchronization_v1_interface, 1);
    else if (!strcmp(interface, svbox_allocator_v1_interface.name)) c->allocator = wl_registry_bind(registry, name, &svbox_allocator_v1_interface, 1);
}
static void registry_remove(void *data, struct wl_registry *registry, uint32_t name) {
    (void)data, (void)registry, (void)name;
}
static const struct wl_registry_listener registry_listener = {registry_global, registry_remove};

static void wm_ping(void *data, struct xdg_wm_base *wm, uint32_t serial) {
    (void)data;
    xdg_wm_base_pong(wm, serial);
}
static const struct xdg_wm_base_listener wm_listener = {wm_ping};

static void dmabuf_format(void *data, struct zwp_linux_dmabuf_v1 *dmabuf, uint32_t format) {
    (void)data, (void)dmabuf, (void)format;
}
static void dmabuf_modifier(void *data, struct zwp_linux_dmabuf_v1 *dmabuf, uint32_t format, uint32_t hi, uint32_t lo) {
    (void)data, (void)dmabuf, (void)format, (void)hi, (void)lo;
}
static const struct zwp_linux_dmabuf_v1_listener dmabuf_listener = {dmabuf_format, dmabuf_modifier};

static void pool_layout(void *data, struct svbox_buffer_pool_v1 *pool, uint32_t width, uint32_t height, uint32_t stride, uint32_t format, uint32_t mod_hi, uint32_t mod_lo,
                        uint32_t size, uint32_t count) {
    struct client *c = data;
    (void)pool;
    c->width = width, c->height = height, c->stride = stride, c->format = format, c->size_bytes = size, c->count = count;
    if (mod_hi != 0 || mod_lo != 0) c->pool_failed = 1;
}
static void pool_buffer(void *data, struct svbox_buffer_pool_v1 *pool, uint32_t index, int32_t fd) {
    struct client *c = data;
    (void)pool;
    if (index < MAX_BUFFERS) c->fds[index] = fd;
}
static void pool_done(void *data, struct svbox_buffer_pool_v1 *pool) {
    (void)pool;
    ((struct client *)data)->pool_done = 1;
}
static void pool_failed(void *data, struct svbox_buffer_pool_v1 *pool, const char *reason) {
    (void)pool;
    fprintf(stderr, "svbox-wl-zerocopy: the compositor could not allocate buffers: %s\n", reason);
    ((struct client *)data)->pool_failed = 1;
}
static void pool_verified(void *data, struct svbox_buffer_pool_v1 *pool, uint32_t index, uint32_t frame, uint32_t flags, uint32_t host_cpu_crc, uint32_t host_gpu_crc) {
    struct client *c = data;
    (void)pool, (void)index, (void)frame;
    c->verdict_flags = flags, c->host_cpu_crc = host_cpu_crc, c->host_gpu_crc = host_gpu_crc, c->verdict_ready = 1;
}
static const struct svbox_buffer_pool_v1_listener pool_listener = {pool_layout, pool_buffer, pool_done, pool_failed, pool_verified};

static void surface_configure(void *data, struct xdg_surface *surface, uint32_t serial) {
    xdg_surface_ack_configure(surface, serial);
    ((struct client *)data)->configured = 1;
}
static const struct xdg_surface_listener surface_listener = {surface_configure};

static void toplevel_configure(void *data, struct xdg_toplevel *toplevel, int32_t width, int32_t height, struct wl_array *states) {
    (void)data, (void)toplevel, (void)width, (void)height, (void)states;
}
static void toplevel_close(void *data, struct xdg_toplevel *toplevel) {
    (void)toplevel;
    ((struct client *)data)->closed = 1;
}
static const struct xdg_toplevel_listener toplevel_listener = {toplevel_configure, toplevel_close};

static void frame_done(void *data, struct wl_callback *callback, uint32_t time) {
    (void)time;
    wl_callback_destroy(callback);
    ((struct client *)data)->frame_done = 1;
}
static const struct wl_callback_listener frame_listener = {frame_done};

static void buffer_release(void *data, struct wl_buffer *buffer) {
    (void)buffer;
    ((struct client *)data)->released++;
}
static const struct wl_buffer_listener buffer_listener = {buffer_release};

static void wait_for(struct client *c, int *flag, const char *what) {
    while (!*flag && !c->closed && !c->pool_failed) {
        if (wl_display_dispatch(c->display) < 0) {
            errno = 0;
            fprintf(stderr, "svbox-wl-zerocopy: lost the compositor while waiting for %s\n", what);
            exit(1);
        }
    }
}

int main(int argc, char **argv) {
    /* Line-buffered even when stdout is a log file, so progress is visible while it runs. */
    setvbuf(stdout, NULL, _IOLBF, 0);
    uint32_t frames = 240, verify_every = 30, want_w = 1280, want_h = 720, hold = 0, warmup = 5;
    int cpu_mode = 0;
    for (int i = 1; i < argc; ++i) {
        if (!strcmp(argv[i], "--frames") && i + 1 < argc) frames = (uint32_t)atoi(argv[++i]);
        else if (!strcmp(argv[i], "--verify-every") && i + 1 < argc) verify_every = (uint32_t)atoi(argv[++i]);
        else if (!strcmp(argv[i], "--warmup") && i + 1 < argc) warmup = (uint32_t)atoi(argv[++i]);
        else if (!strcmp(argv[i], "--size") && i + 1 < argc && sscanf(argv[++i], "%ux%u", &want_w, &want_h) == 2) continue;
        else if (!strcmp(argv[i], "--hold") && i + 1 < argc) hold = (uint32_t)atoi(argv[++i]);
        else if (!strcmp(argv[i], "--cpu")) cpu_mode = 1;
        else {
            fprintf(stderr, "usage: svbox-wl-zerocopy [--frames N] [--verify-every K] [--size WxH] [--cpu] [--warmup SECONDS] [--hold SECONDS]\n");
            return 2;
        }
    }
    if (frames == 0) frames = 1;
    if (verify_every == 0) verify_every = 1;
    crc_init();

    struct client c = {0};
    for (int i = 0; i < MAX_BUFFERS; ++i) c.fds[i] = -1;
    c.display = wl_display_connect(NULL);
    if (c.display == NULL) die("cannot connect to the Wayland compositor (WAYLAND_DISPLAY)");
    struct wl_registry *registry = wl_display_get_registry(c.display);
    wl_registry_add_listener(registry, &registry_listener, &c);
    wl_display_roundtrip(c.display);
    if (!c.compositor || !c.wm || !c.dmabuf || !c.allocator) {
        errno = 0;
        die("the compositor lacks wl_compositor, xdg_wm_base, zwp_linux_dmabuf_v1 or svbox_allocator_v1");
    }
    xdg_wm_base_add_listener(c.wm, &wm_listener, &c);
    zwp_linux_dmabuf_v1_add_listener(c.dmabuf, &dmabuf_listener, &c);

    /* 1. Buffers allocated by the compositor. */
    struct svbox_buffer_pool_v1 *pool = svbox_allocator_v1_create_pool(c.allocator, want_w, want_h, 3);
    svbox_buffer_pool_v1_add_listener(pool, &pool_listener, &c);
    wait_for(&c, &c.pool_done, "the buffer pool");
    if (c.pool_failed || c.count == 0) return 1;
    printf("pool: %u buffers %ux%u, row pitch %u bytes, fourcc %.4s, modifier LINEAR, %u bytes each (allocated by the compositor)\n", c.count, c.width, c.height, c.stride,
           (const char *)&c.format, c.size_bytes);
    if (c.format != DRM_FORMAT_ABGR8888 || c.stride < c.width * 4) {
        errno = 0;
        die("unsupported buffer layout");
    }

    /* 2. The guest GPU driver imports them with the announced layout. */
    struct gpu gpu = {0};
    uint8_t *maps[MAX_BUFFERS] = {0};
    if (cpu_mode) {
        for (uint32_t i = 0; i < c.count; ++i) {
            maps[i] = mmap(NULL, c.size_bytes, PROT_READ | PROT_WRITE, MAP_SHARED, c.fds[i], 0);
            if (maps[i] == MAP_FAILED) die("mmap of the dma-buf");
        }
        printf("renderer: CPU through mmap of the dma-buf (no guest GPU driver involved)\n");
    } else {
        gpu_init(&gpu, c.width, c.height, c.stride, c.size_bytes, (int)c.count, c.fds);
        printf("renderer: %s, Vulkan %u.%u.%u, explicit DRM-modifier import, sync_file export %s\n", gpu.device_name, VK_VERSION_MAJOR(gpu.api_version),
               VK_VERSION_MINOR(gpu.api_version), VK_VERSION_PATCH(gpu.api_version), gpu.fence_fd_supported ? "available" : "not available");
    }

    /* 3. Standard linux-dmabuf wl_buffers around the same descriptors. */
    struct wl_buffer *buffers[MAX_BUFFERS] = {0};
    for (uint32_t i = 0; i < c.count; ++i) {
        struct zwp_linux_buffer_params_v1 *params = zwp_linux_dmabuf_v1_create_params(c.dmabuf);
        zwp_linux_buffer_params_v1_add(params, c.fds[i], 0, 0, c.stride, 0, 0);
        buffers[i] = zwp_linux_buffer_params_v1_create_immed(params, (int32_t)c.width, (int32_t)c.height, c.format, 0);
        zwp_linux_buffer_params_v1_destroy(params);
        wl_buffer_add_listener(buffers[i], &buffer_listener, &c);
    }

    /* 4. An ordinary top-level window. */
    struct wl_surface *surface = wl_compositor_create_surface(c.compositor);
    struct xdg_surface *xdg = xdg_wm_base_get_xdg_surface(c.wm, surface);
    xdg_surface_add_listener(xdg, &surface_listener, &c);
    struct xdg_toplevel *toplevel = xdg_surface_get_toplevel(xdg);
    xdg_toplevel_add_listener(toplevel, &toplevel_listener, &c);
    xdg_toplevel_set_title(toplevel, "SpatialVBox zero-copy");
    xdg_toplevel_set_app_id(toplevel, "org.spatialvbox.zerocopy");
    struct zwp_linux_surface_synchronization_v1 *sync = c.explicit_sync ? zwp_linux_explicit_synchronization_v1_get_synchronization(c.explicit_sync, surface) : NULL;
    wl_surface_commit(surface);
    wait_for(&c, &c.configured, "the first configure");
    printf("window: xdg_toplevel configured; explicit synchronisation %s\n", sync ? "bound" : "not offered");

    uint8_t *expected = malloc((size_t)c.width * c.height * 4);
    uint32_t verified = 0, passed = 0, fences = 0, direct = 0;
    double start = now_ms();
    int warming = warmup > 0;
    double warm_until = start + warmup * 1000.0;
    for (uint32_t frame = 0; frame < frames && !c.closed;) {
        int index = (int)(frame % c.count);
        int verify = warming || frame % verify_every == 0 || frame == frames - 1;
        uint32_t guest_crc = 0, expected_crc = 0;
        int sync_fd = -1;
        if (cpu_mode) {
            draw_expected(maps[index], c.width, c.height, c.stride, frame);
            if (verify) guest_crc = crc_rgb(maps[index], c.width, c.height, c.stride);
        } else {
            sync_fd = gpu_render(&gpu, index, c.width, c.height, frame, verify);
            if (verify) guest_crc = crc_rgb(gpu.readback_map, c.width, c.height, c.width * 4);
        }
        if (verify) {
            draw_expected(expected, c.width, c.height, c.width * 4, frame);
            expected_crc = crc_rgb(expected, c.width, c.height, c.width * 4);
        }
        if (sync_fd >= 0) {
            if (sync) {
                /* The compositor waits for the rendering, not this client. */
                zwp_linux_surface_synchronization_v1_set_acquire_fence(sync, sync_fd);
                ++fences;
            } else {
                struct pollfd wait = {sync_fd, POLLIN, 0};
                poll(&wait, 1, 5000);
            }
            close(sync_fd);
        }
        c.frame_done = 0;
        wl_callback_add_listener(wl_surface_frame(surface), &frame_listener, &c);
        wl_surface_attach(surface, buffers[index], 0, 0);
        wl_surface_damage_buffer(surface, 0, 0, (int32_t)c.width, (int32_t)c.height);
        wl_surface_commit(surface);
        if (verify) {
            c.verdict_ready = 0;
            svbox_buffer_pool_v1_verify(pool, (uint32_t)index, frame, guest_crc);
            wait_for(&c, &c.verdict_ready, "the pixel check");
            if (warming) {
                int direct_now = (c.verdict_flags & 4) != 0;
                if (direct_now || now_ms() >= warm_until) {
                    warming = 0;
                    printf("warm-up: %s after %.0f ms\n", direct_now ? "the window is on a screen and presented directly" : "NO screen attached, frames will be composed", now_ms() - start);
                    start = now_ms();
                }
                wait_for(&c, &c.frame_done, "the frame callback");
                continue;
            }
            /* flags: 1 host CPU matches, 2 host GPU matches, 4 presented without a copy. */
            int ok = expected_crc == guest_crc && (c.verdict_flags & 3) == 3;
            ++verified;
            passed += (uint32_t)ok;
            direct += (c.verdict_flags & 4) != 0;
            printf("frame %4u: expected %08x  guest-%s %08x  host-cpu %08x  host-gpu %08x  %s -> %s\n", frame, expected_crc, cpu_mode ? "cpu" : "vulkan", guest_crc, c.host_cpu_crc,
                   c.host_gpu_crc, (c.verdict_flags & 4) ? "zero-copy" : "COMPOSED (not direct)", ok ? "MATCH" : "MISMATCH");
        }
        wait_for(&c, &c.frame_done, "the frame callback");
        ++frame;
    }
    double seconds = (now_ms() - start) / 1000.0;
    printf("RESULT pixel_check=%s verified=%u/%u zero_copy_frames=%u/%u frames=%u fps=%.1f sync_file_fences=%u buffers_released=%u renderer=\"%s\" size=%ux%u pitch=%u\n",
           passed == verified ? "PASS" : "FAIL", passed, verified, direct, verified, frames, frames / seconds, fences, c.released, cpu_mode ? "cpu-mmap" : gpu.device_name, c.width, c.height,
           c.stride);
    fflush(stdout);
    /* Keep the window (and its last frame) on screen for screenshots. */
    double until = now_ms() + hold * 1000.0;
    while (now_ms() < until && !c.closed) {
        struct pollfd wait = {wl_display_get_fd(c.display), POLLIN, 0};
        wl_display_flush(c.display);
        if (poll(&wait, 1, 200) > 0) wl_display_dispatch(c.display);
        else wl_display_dispatch_pending(c.display);
    }
    xdg_toplevel_destroy(toplevel);
    xdg_surface_destroy(xdg);
    wl_surface_destroy(surface);
    svbox_buffer_pool_v1_destroy(pool);
    wl_display_roundtrip(c.display);
    wl_display_disconnect(c.display);
    return passed == verified ? 0 : 1;
}
