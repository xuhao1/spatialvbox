// Shared buffers for the ScanoutSink: linear AHardwareBuffers whose dma-buf file descriptors are
// handed to the guest GPU driver together with an explicit layout.
//
// Why the host allocates: Android has no public API that lets a guest-allocated dma-buf be
// imported by the vendor driver, while a host AHardwareBuffer can be sampled by the vendor EGL
// with no copy and mapped by the CPU for verification. The buffer is allocated with CPU usage
// bits, which makes it linear (Stage 0: stride equals width at 1920x1080), and the stride that
// results is read back and sent to the guest; nothing is assumed.
//
// Getting the dma-buf fd with public API only: AHardwareBuffer_sendHandleToUnixSocket writes the
// buffer's native handle to a socket, file descriptors as SCM_RIGHTS. Sending it to our own
// socketpair yields those descriptors; the pixel buffer is the one large enough to hold the image.

#include "presenter.h"

#include <android/hardware_buffer.h>
#include <android/log.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

#define LOG_TAG "SVBoxDisplay"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, LOG_TAG, __VA_ARGS__)
#define LOGW(...) __android_log_print(ANDROID_LOG_WARN, LOG_TAG, __VA_ARGS__)

namespace {

constexpr int kMaxBuffers = 4;
constexpr int kMaxHandleFds = 16;

void SetError(char* error, int error_len, const char* what, int code = 0) {
    if (error == nullptr || error_len <= 0) return;
    if (code != 0) {
        snprintf(error, static_cast<size_t>(error_len), "%s (%d: %s)", what, code, strerror(code < 0 ? -code : code));
    } else {
        snprintf(error, static_cast<size_t>(error_len), "%s", what);
    }
}

int64_t FdSize(int fd) {
    const off_t end = lseek(fd, 0, SEEK_END);
    if (end > 0) return static_cast<int64_t>(end);
    struct stat st {};
    if (fstat(fd, &st) == 0) return static_cast<int64_t>(st.st_size);
    return -1;
}

// Returns the dma-buf fd holding the pixels of `buffer` (caller owns it), or -1.
int ExportDmabuf(AHardwareBuffer* buffer, int64_t min_bytes, int64_t* size_out) {
    int pair[2] = {-1, -1};
    if (socketpair(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0, pair) != 0) return -1;
    int chosen = -1;
    if (AHardwareBuffer_sendHandleToUnixSocket(buffer, pair[0]) == 0) {
        char data[4096];
        alignas(cmsghdr) char control[CMSG_SPACE(sizeof(int) * kMaxHandleFds)];
        iovec iov{data, sizeof(data)};
        msghdr msg{};
        msg.msg_iov = &iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control;
        msg.msg_controllen = sizeof(control);
        if (recvmsg(pair[1], &msg, MSG_CMSG_CLOEXEC) >= 0) {
            int64_t chosen_size = 0;
            for (cmsghdr* cmsg = CMSG_FIRSTHDR(&msg); cmsg != nullptr; cmsg = CMSG_NXTHDR(&msg, cmsg)) {
                if (cmsg->cmsg_level != SOL_SOCKET || cmsg->cmsg_type != SCM_RIGHTS) continue;
                const int count = static_cast<int>((cmsg->cmsg_len - CMSG_LEN(0)) / sizeof(int));
                for (int i = 0; i < count; ++i) {
                    int fd = -1;
                    memcpy(&fd, CMSG_DATA(cmsg) + i * sizeof(int), sizeof(int));
                    const int64_t size = FdSize(fd);
                    // The handle also carries small metadata buffers; the image is the first
                    // descriptor big enough for it.
                    if (chosen < 0 && size >= min_bytes) {
                        chosen = fd;
                        chosen_size = size;
                    } else {
                        close(fd);
                    }
                }
            }
            if (size_out != nullptr) *size_out = chosen_size;
        }
    }
    close(pair[0]);
    close(pair[1]);
    return chosen;
}

}  // namespace

struct svb {
    int count;
    int width;
    int height;
    int stride_pixels;
    int64_t size_bytes;
    AHardwareBuffer* buffers[kMaxBuffers];
    int fds[kMaxBuffers];
};

extern "C" {

AHardwareBuffer* svb_buffer(svb* b, int index) {
    return (b != nullptr && index >= 0 && index < b->count) ? b->buffers[index] : nullptr;
}

int svb_width(svb* b) { return b != nullptr ? b->width : 0; }
int svb_height(svb* b) { return b != nullptr ? b->height : 0; }

svb* svb_alloc(int width, int height, int count, char* error, int error_len) {
    if (width <= 0 || height <= 0 || count <= 0 || count > kMaxBuffers) {
        SetError(error, error_len, "invalid buffer request");
        return nullptr;
    }
    svb* b = static_cast<svb*>(calloc(1, sizeof(svb)));
    if (b == nullptr) {
        SetError(error, error_len, "out of memory");
        return nullptr;
    }
    for (int i = 0; i < kMaxBuffers; ++i) b->fds[i] = -1;
    b->width = width;
    b->height = height;

    AHardwareBuffer_Desc desc{};
    desc.width = static_cast<uint32_t>(width);
    desc.height = static_cast<uint32_t>(height);
    desc.layers = 1;
    desc.format = AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM;
    // CPU usage is what makes the allocation linear and mappable; the GPU bits let the vendor
    // driver sample it and the guest driver render into it.
    desc.usage = AHARDWAREBUFFER_USAGE_CPU_READ_OFTEN | AHARDWAREBUFFER_USAGE_CPU_WRITE_RARELY |
                 AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE | AHARDWAREBUFFER_USAGE_GPU_FRAMEBUFFER;

    for (int i = 0; i < count; ++i) {
        const int rc = AHardwareBuffer_allocate(&desc, &b->buffers[i]);
        if (rc != 0 || b->buffers[i] == nullptr) {
            SetError(error, error_len, "AHardwareBuffer_allocate failed", rc);
            svb_free(b);
            return nullptr;
        }
        b->count = i + 1;
        AHardwareBuffer_Desc actual{};
        AHardwareBuffer_describe(b->buffers[i], &actual);
        // Row pitch as the CPU mapping reports it: the authoritative layout.
        void* address = nullptr;
        int32_t bytes_per_pixel = 0;
        int32_t bytes_per_stride = 0;
        const int lock_rc = AHardwareBuffer_lockAndGetInfo(b->buffers[i], AHARDWAREBUFFER_USAGE_CPU_READ_OFTEN, -1, nullptr, &address,
                                                           &bytes_per_pixel, &bytes_per_stride);
        if (lock_rc != 0 || address == nullptr) {
            SetError(error, error_len, "AHardwareBuffer_lockAndGetInfo failed", lock_rc);
            svb_free(b);
            return nullptr;
        }
        AHardwareBuffer_unlock(b->buffers[i], nullptr);
        if (bytes_per_pixel != 4 || bytes_per_stride <= 0 || bytes_per_stride % 4 != 0 ||
            static_cast<uint32_t>(bytes_per_stride) != actual.stride * 4u) {
            SetError(error, error_len, "buffer is not a linear 32-bit layout");
            svb_free(b);
            return nullptr;
        }
        const int stride_pixels = bytes_per_stride / 4;
        if (i == 0) {
            b->stride_pixels = stride_pixels;
        } else if (stride_pixels != b->stride_pixels) {
            SetError(error, error_len, "buffers of one set have different strides");
            svb_free(b);
            return nullptr;
        }
        int64_t size = 0;
        b->fds[i] = ExportDmabuf(b->buffers[i], static_cast<int64_t>(bytes_per_stride) * height, &size);
        if (b->fds[i] < 0) {
            SetError(error, error_len, "no dma-buf descriptor large enough for the image in the buffer handle");
            svb_free(b);
            return nullptr;
        }
        if (i == 0) {
            b->size_bytes = size;
        } else if (size != b->size_bytes) {
            SetError(error, error_len, "buffers of one set have different sizes");
            svb_free(b);
            return nullptr;
        }
    }
    LOGI("scanout buffers: %d x %dx%d RGBA8888, stride %d px, %lld bytes each", count, width, height, b->stride_pixels,
         static_cast<long long>(b->size_bytes));
    return b;
}

void svb_free(svb* b) {
    if (b == nullptr) return;
    for (int i = 0; i < kMaxBuffers; ++i) {
        if (b->fds[i] >= 0) close(b->fds[i]);
        if (b->buffers[i] != nullptr) AHardwareBuffer_release(b->buffers[i]);
    }
    free(b);
}

int svb_count(svb* b) { return b != nullptr ? b->count : 0; }
int svb_stride_pixels(svb* b) { return b != nullptr ? b->stride_pixels : 0; }
int64_t svb_size_bytes(svb* b) { return b != nullptr ? b->size_bytes : 0; }
int svb_fd(svb* b, int index) { return (b != nullptr && index >= 0 && index < b->count) ? b->fds[index] : -1; }

int svb_lock(svb* b, int index, const void** pixels) {
    if (b == nullptr || index < 0 || index >= b->count || pixels == nullptr) return -1;
    void* address = nullptr;
    const int rc = AHardwareBuffer_lock(b->buffers[index], AHARDWAREBUFFER_USAGE_CPU_READ_OFTEN, -1, nullptr, &address);
    if (rc != 0) return rc;
    *pixels = address;
    return 0;
}

int svb_unlock(svb* b, int index) {
    if (b == nullptr || index < 0 || index >= b->count) return -1;
    return AHardwareBuffer_unlock(b->buffers[index], nullptr);
}

}  // extern "C"
