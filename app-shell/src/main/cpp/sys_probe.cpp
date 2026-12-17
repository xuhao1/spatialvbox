// Stage 0 system-level probes that do not need a GPU API:
//   - /dev/kgsl-3d0 access from the app sandbox (PSW-02, Turnip prerequisite)
//   - dma-buf heap access (PSW-02)
//   - executable memory rules for the targetSdk 35 app domain (PSW-04)
//   - linear AHardwareBuffer allocation and fd passing over a private Unix socket (PSW-02 / PSW-03)
#include "probes.h"

#include <android/hardware_buffer.h>
#include <cerrno>
#include <cstring>
#include <fcntl.h>
#include <linux/dma-heap.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/un.h>
#include <unistd.h>

namespace {

std::string ErrnoString(int err) {
    return std::string(strerror(err)) + " (errno " + std::to_string(err) + ")";
}

// ---------------------------------------------------------------------------------------------
// KGSL. Definitions mirror the msm_kgsl.h UAPI used by Mesa's Turnip KGSL backend.
// ---------------------------------------------------------------------------------------------
constexpr unsigned kKgslIocType = 0x09;

struct kgsl_device_getproperty {
    unsigned int type;
    void* value;
    size_t sizebytes;
};
struct kgsl_devinfo {
    unsigned int device_id;
    unsigned int chip_id;
    unsigned int mmu_enabled;
    unsigned long gmem_gpubaseaddr;
    unsigned int gpu_id;
    size_t gmem_sizebytes;
};
struct kgsl_version {
    unsigned int drv_major;
    unsigned int drv_minor;
    unsigned int dev_major;
    unsigned int dev_minor;
};
struct kgsl_gpu_model {
    char gpu_model[32];
};
struct kgsl_drawctxt_create {
    unsigned int flags;
    unsigned int drawctxt_id;
};
struct kgsl_drawctxt_destroy {
    unsigned int drawctxt_id;
};

constexpr unsigned kPropDeviceInfo = 0x1;
constexpr unsigned kPropVersion = 0x8;
constexpr unsigned kPropUcheGmemVaddr = 0x13;
constexpr unsigned kPropHighestBank = 0x17;
constexpr unsigned kPropDeviceBitness = 0x18;
constexpr unsigned kPropUbwcMode = 0x1B;
constexpr unsigned kPropGpuModel = 0x29;
constexpr unsigned kPropVkDeviceId = 0x2A;

constexpr unsigned kContextSaveGmem = 0x00000001;
constexpr unsigned kContextNoGmemAlloc = 0x00000002;
constexpr unsigned kContextPreamble = 0x00000010;

#define IOCTL_KGSL_DEVICE_GETPROPERTY _IOWR(kKgslIocType, 0x2, struct kgsl_device_getproperty)
#define IOCTL_KGSL_DRAWCTXT_CREATE _IOWR(kKgslIocType, 0x13, struct kgsl_drawctxt_create)
#define IOCTL_KGSL_DRAWCTXT_DESTROY _IOW(kKgslIocType, 0x14, struct kgsl_drawctxt_destroy)

bool KgslGetProperty(int fd, unsigned type, void* value, size_t size, int* err) {
    kgsl_device_getproperty req = {type, value, size};
    if (ioctl(fd, IOCTL_KGSL_DEVICE_GETPROPERTY, &req) != 0) {
        *err = errno;
        return false;
    }
    return true;
}

void KgslUintProperty(JsonWriter& json, int fd, unsigned type, const char* name) {
    unsigned int value = 0;
    int err = 0;
    if (KgslGetProperty(fd, type, &value, sizeof(value), &err)) {
        json.Hex(name, value);
    } else {
        json.Field((std::string(name) + "_error").c_str(), ErrnoString(err));
    }
}

void DescribeNode(JsonWriter& json, const char* path) {
    struct stat st;
    if (stat(path, &st) != 0) {
        json.Field("stat_error", ErrnoString(errno));
        return;
    }
    char mode[16];
    snprintf(mode, sizeof(mode), "%04o", static_cast<unsigned>(st.st_mode & 07777));
    json.Field("mode", mode);
    json.Field("owner_uid", static_cast<int64_t>(st.st_uid));
    json.Field("owner_gid", static_cast<int64_t>(st.st_gid));
}

// ---------------------------------------------------------------------------------------------
// Executable memory. Each case maps two AArch64 instructions and calls them:
//   mov w0, #42 ; ret
// ---------------------------------------------------------------------------------------------
constexpr uint32_t kReturn42[] = {0x52800540u, 0xd65f03c0u};

bool CallMapped(void* addr) {
    __builtin___clear_cache(static_cast<char*>(addr), static_cast<char*>(addr) + sizeof(kReturn42));
    auto fn = reinterpret_cast<int (*)()>(addr);
    return fn() == 42;
}

void ReportCase(JsonWriter& json, const char* name, bool ok, int err, const char* note) {
    json.BeginObject(name);
    json.Field("allowed", ok);
    if (!ok) json.Field("error", ErrnoString(err));
    json.Field("meaning", note);
    json.EndObject();
}

bool WriteAll(int fd, const void* data, size_t size) {
    return write(fd, data, size) == static_cast<ssize_t>(size);
}

}  // namespace

std::string RunKgslProbe() {
    JsonWriter json;
    json.BeginObject();

    const char* kgsl = "/dev/kgsl-3d0";
    json.BeginObject("kgsl");
    json.Field("path", kgsl);
    DescribeNode(json, kgsl);
    int fd = open(kgsl, O_RDWR | O_CLOEXEC);
    if (fd < 0) {
        json.Field("open_rdwr", false);
        json.Field("open_error", ErrnoString(errno));
    } else {
        json.Field("open_rdwr", true);
        int err = 0;
        kgsl_devinfo info = {};
        if (KgslGetProperty(fd, kPropDeviceInfo, &info, sizeof(info), &err)) {
            json.BeginObject("device_info");
            json.Hex("chip_id", info.chip_id);
            json.Field("device_id", info.device_id);
            json.Field("mmu_enabled", info.mmu_enabled != 0);
            json.Hex("gpu_id", info.gpu_id);
            json.Hex("gmem_gpubaseaddr", info.gmem_gpubaseaddr);
            json.Field("gmem_sizebytes", static_cast<uint64_t>(info.gmem_sizebytes));
            json.EndObject();
        } else {
            json.Field("device_info_error", ErrnoString(err));
        }
        kgsl_version version = {};
        if (KgslGetProperty(fd, kPropVersion, &version, sizeof(version), &err)) {
            char buf[64];
            snprintf(buf, sizeof(buf), "drv %u.%u dev %u.%u", version.drv_major, version.drv_minor,
                     version.dev_major, version.dev_minor);
            json.Field("version", buf);
        } else {
            json.Field("version_error", ErrnoString(err));
        }
        kgsl_gpu_model model = {};
        if (KgslGetProperty(fd, kPropGpuModel, &model, sizeof(model), &err)) {
            model.gpu_model[sizeof(model.gpu_model) - 1] = '\0';
            json.Field("gpu_model", model.gpu_model);
        } else {
            json.Field("gpu_model_error", ErrnoString(err));
        }
        KgslUintProperty(json, fd, kPropVkDeviceId, "vk_device_id");
        KgslUintProperty(json, fd, kPropUbwcMode, "ubwc_mode");
        KgslUintProperty(json, fd, kPropHighestBank, "highest_bank_bit");
        KgslUintProperty(json, fd, kPropDeviceBitness, "device_bitness");
        uint64_t uche_gmem = 0;
        if (KgslGetProperty(fd, kPropUcheGmemVaddr, &uche_gmem, sizeof(uche_gmem), &err)) {
            json.Hex("uche_gmem_vaddr", uche_gmem);
        } else {
            json.Field("uche_gmem_vaddr_error", ErrnoString(err));
        }

        // A draw context is the first stateful object a userspace driver creates. Creating and
        // destroying one shows the ioctl surface is usable, not merely that open() succeeds.
        kgsl_drawctxt_create create = {kContextSaveGmem | kContextNoGmemAlloc | kContextPreamble, 0};
        if (ioctl(fd, IOCTL_KGSL_DRAWCTXT_CREATE, &create) == 0) {
            json.Field("drawctxt_create", true);
            json.Field("drawctxt_id", create.drawctxt_id);
            kgsl_drawctxt_destroy destroy = {create.drawctxt_id};
            json.Field("drawctxt_destroy", ioctl(fd, IOCTL_KGSL_DRAWCTXT_DESTROY, &destroy) == 0);
        } else {
            json.Field("drawctxt_create", false);
            json.Field("drawctxt_create_error", ErrnoString(errno));
        }
        close(fd);
    }
    json.EndObject();

    json.BeginArray("dri_nodes");
    for (const char* node : {"/dev/dri/card0", "/dev/dri/renderD128"}) {
        json.BeginObject();
        json.Field("path", node);
        int dri = open(node, O_RDWR | O_CLOEXEC);
        json.Field("open_rdwr", dri >= 0);
        if (dri < 0) json.Field("open_error", ErrnoString(errno)); else close(dri);
        json.EndObject();
    }
    json.EndArray();

    json.BeginObject("dma_heap_system");
    int heap = open("/dev/dma_heap/system", O_RDONLY | O_CLOEXEC);
    json.Field("open", heap >= 0);
    if (heap < 0) {
        json.Field("open_error", ErrnoString(errno));
    } else {
        dma_heap_allocation_data alloc = {};
        alloc.len = 4096;
        alloc.fd_flags = O_RDWR | O_CLOEXEC;
        if (ioctl(heap, DMA_HEAP_IOCTL_ALLOC, &alloc) == 0) {
            json.Field("alloc_4k", true);
            close(static_cast<int>(alloc.fd));
        } else {
            json.Field("alloc_4k", false);
            json.Field("alloc_error", ErrnoString(errno));
        }
        close(heap);
    }
    json.EndObject();

    json.EndObject();
    return json.str();
}

std::string RunExecMemProbe(const char* private_dir) {
    JsonWriter json;
    json.BeginObject();
    const long page = sysconf(_SC_PAGESIZE);
    json.Field("page_size", static_cast<int64_t>(page));

    {  // Anonymous RW -> RX (what a W^X-respecting JIT such as FEX-Emu does).
        void* p = mmap(nullptr, page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        bool ok = false;
        int err = errno;
        if (p != MAP_FAILED) {
            memcpy(p, kReturn42, sizeof(kReturn42));
            if (mprotect(p, page, PROT_READ | PROT_EXEC) == 0) ok = CallMapped(p); else err = errno;
            munmap(p, page);
        }
        ReportCase(json, "anon_rw_then_rx", ok, err, "JIT with W^X discipline (execmem)");
    }
    {  // Anonymous RWX in one mapping.
        void* p = mmap(nullptr, page, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        bool ok = false;
        int err = errno;
        if (p != MAP_FAILED) {
            memcpy(p, kReturn42, sizeof(kReturn42));
            ok = CallMapped(p);
            munmap(p, page);
        }
        ReportCase(json, "anon_rwx", ok, err, "simultaneous write+execute mapping");
    }
    {  // File in the app data directory mapped PROT_EXEC: how a loader maps guest ELF segments.
        std::string path = std::string(private_dir) + "/stage0-exec-map.bin";
        bool ok = false;
        int err = 0;
        int fd = open(path.c_str(), O_CREAT | O_TRUNC | O_RDWR | O_CLOEXEC, 0600);
        if (fd < 0) {
            err = errno;
        } else {
            if (!WriteAll(fd, kReturn42, sizeof(kReturn42)) || ftruncate(fd, page) != 0) {
                err = errno;
            } else {
                void* p = mmap(nullptr, page, PROT_READ | PROT_EXEC, MAP_PRIVATE, fd, 0);
                if (p == MAP_FAILED) {
                    err = errno;
                } else {
                    ok = CallMapped(p);
                    munmap(p, page);
                }
            }
            close(fd);
            unlink(path.c_str());
        }
        ReportCase(json, "app_data_file_mmap_exec", ok, err,
                   "mmap(PROT_EXEC) of a file under the app data dir (guest ELF loading)");
    }
    {  // memfd mapped PROT_EXEC.
        bool ok = false;
        int err = 0;
        int fd = static_cast<int>(syscall(SYS_memfd_create, "stage0-exec", 0u));
        if (fd < 0) {
            err = errno;
        } else {
            if (!WriteAll(fd, kReturn42, sizeof(kReturn42)) || ftruncate(fd, page) != 0) {
                err = errno;
            } else {
                void* p = mmap(nullptr, page, PROT_READ | PROT_EXEC, MAP_PRIVATE, fd, 0);
                if (p == MAP_FAILED) {
                    err = errno;
                } else {
                    ok = CallMapped(p);
                    munmap(p, page);
                }
            }
            close(fd);
        }
        ReportCase(json, "memfd_mmap_exec", ok, err, "mmap(PROT_EXEC) of a memfd");
    }

    json.EndObject();
    return json.str();
}

std::string RunAhbUdsProbe(const char* private_dir) {
    JsonWriter json;
    json.BeginObject();

    constexpr uint32_t kWidth = 1920, kHeight = 1080;
    AHardwareBuffer_Desc desc = {};
    desc.width = kWidth;
    desc.height = kHeight;
    desc.layers = 1;
    desc.format = AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM;
    // CPU read/write usage is what forces a CPU-mappable (linear, non-UBWC) layout from gralloc.
    desc.usage = AHARDWAREBUFFER_USAGE_CPU_READ_OFTEN | AHARDWAREBUFFER_USAGE_CPU_WRITE_OFTEN |
                 AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE | AHARDWAREBUFFER_USAGE_GPU_FRAMEBUFFER;

    AHardwareBuffer* buffer = nullptr;
    int rc = AHardwareBuffer_allocate(&desc, &buffer);
    json.BeginObject("linear_allocation");
    json.Field("requested", "1920x1080 R8G8B8A8_UNORM CPU_READ_OFTEN|CPU_WRITE_OFTEN|GPU_SAMPLED_IMAGE|GPU_FRAMEBUFFER");
    json.Field("allocate_rc", rc);
    uint64_t sent_id = 0;
    if (rc == 0) {
        AHardwareBuffer_Desc got = {};
        AHardwareBuffer_describe(buffer, &got);
        json.Field("stride_pixels", got.stride);
        json.Field("stride_equals_width", got.stride == kWidth);
        json.Hex("usage", got.usage);
        AHardwareBuffer_getId(buffer, &sent_id);
        json.Field("buffer_id", sent_id);

        void* addr = nullptr;
        int32_t bytes_per_pixel = 0, bytes_per_stride = 0;
        int lock_rc = AHardwareBuffer_lockAndGetInfo(buffer, AHARDWAREBUFFER_USAGE_CPU_WRITE_OFTEN, -1, nullptr,
                                                     &addr, &bytes_per_pixel, &bytes_per_stride);
        json.Field("cpu_lock_rc", lock_rc);
        if (lock_rc == 0) {
            json.Field("bytes_per_pixel", bytes_per_pixel);
            json.Field("bytes_per_stride", bytes_per_stride);
            // Marker pixels read back on the receiving side of the socket.
            auto* row0 = static_cast<uint32_t*>(addr);
            row0[0] = 0xA1B2C3D4u;
            auto* last = reinterpret_cast<uint32_t*>(static_cast<uint8_t*>(addr) +
                                                     static_cast<size_t>(bytes_per_stride) * (kHeight - 1));
            last[kWidth - 1] = 0x11223344u;
            int32_t fence = -1;
            json.Field("cpu_unlock_rc", AHardwareBuffer_unlock(buffer, &fence));
            if (fence >= 0) close(fence);
        }
    }
    json.EndObject();

    {  // GPU-only usage for comparison: the vendor allocator is free to pick a compressed layout.
        AHardwareBuffer_Desc gpu_desc = desc;
        gpu_desc.usage = AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE | AHARDWAREBUFFER_USAGE_GPU_FRAMEBUFFER;
        AHardwareBuffer* gpu_buffer = nullptr;
        int gpu_rc = AHardwareBuffer_allocate(&gpu_desc, &gpu_buffer);
        json.BeginObject("gpu_only_allocation");
        json.Field("allocate_rc", gpu_rc);
        if (gpu_rc == 0) {
            AHardwareBuffer_Desc got = {};
            AHardwareBuffer_describe(gpu_buffer, &got);
            json.Field("stride_pixels", got.stride);
            void* addr = nullptr;
            int lock_rc = AHardwareBuffer_lock(gpu_buffer, AHARDWAREBUFFER_USAGE_CPU_READ_RARELY, -1, nullptr, &addr);
            json.Field("cpu_lock_rc", lock_rc);
            if (lock_rc == 0) AHardwareBuffer_unlock(gpu_buffer, nullptr);
            AHardwareBuffer_release(gpu_buffer);
        }
        json.EndObject();
    }

    // Private-directory Unix domain socket carrying the buffer handle (SCM_RIGHTS under the hood).
    json.BeginObject("private_unix_socket");
    std::string path = std::string(private_dir) + "/stage0-display.sock";
    json.Field("path", path);
    unlink(path.c_str());
    int server = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    sockaddr_un addr = {};
    addr.sun_family = AF_UNIX;
    strncpy(addr.sun_path, path.c_str(), sizeof(addr.sun_path) - 1);
    bool listening = server >= 0 && bind(server, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) == 0 &&
                     listen(server, 1) == 0;
    json.Field("bind_listen", listening);
    if (!listening) {
        json.Field("error", ErrnoString(errno));
    } else {
        struct stat st;
        if (stat(path.c_str(), &st) == 0) {
            char mode[16];
            snprintf(mode, sizeof(mode), "%04o", static_cast<unsigned>(st.st_mode & 07777));
            json.Field("socket_mode", mode);
            json.Field("socket_owner_uid", static_cast<int64_t>(st.st_uid));
        }
        int client = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
        bool connected = client >= 0 && connect(client, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) == 0;
        json.Field("connect", connected);
        int accepted = connected ? accept4(server, nullptr, nullptr, SOCK_CLOEXEC) : -1;
        if (connected && accepted >= 0 && buffer != nullptr) {
            int send_rc = AHardwareBuffer_sendHandleToUnixSocket(buffer, client);
            json.Field("ahb_send_rc", send_rc);
            AHardwareBuffer* received = nullptr;
            int recv_rc = AHardwareBuffer_recvHandleFromUnixSocket(accepted, &received);
            json.Field("ahb_recv_rc", recv_rc);
            if (recv_rc == 0 && received != nullptr) {
                uint64_t received_id = 0;
                AHardwareBuffer_getId(received, &received_id);
                json.Field("same_buffer_id", received_id == sent_id);
                void* mapped = nullptr;
                int32_t bpp = 0, bps = 0;
                if (AHardwareBuffer_lockAndGetInfo(received, AHARDWAREBUFFER_USAGE_CPU_READ_OFTEN, -1, nullptr,
                                                   &mapped, &bpp, &bps) == 0) {
                    auto* first = static_cast<uint32_t*>(mapped);
                    auto* last = reinterpret_cast<uint32_t*>(static_cast<uint8_t*>(mapped) +
                                                             static_cast<size_t>(bps) * (kHeight - 1));
                    json.Field("pixels_match_after_transfer",
                               first[0] == 0xA1B2C3D4u && last[kWidth - 1] == 0x11223344u);
                    AHardwareBuffer_unlock(received, nullptr);
                }
                AHardwareBuffer_release(received);
            }
        }
        if (accepted >= 0) close(accepted);
        if (client >= 0) close(client);
    }
    if (server >= 0) close(server);
    unlink(path.c_str());
    json.EndObject();

    {  // Abstract-namespace sockets are reachable by any app that knows the name; report availability only.
        int abstract_fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
        sockaddr_un abstract_addr = {};
        abstract_addr.sun_family = AF_UNIX;
        const char name[] = "spatialvbox-stage0-probe";
        memcpy(abstract_addr.sun_path + 1, name, sizeof(name) - 1);
        socklen_t len = static_cast<socklen_t>(offsetof(sockaddr_un, sun_path) + 1 + sizeof(name) - 1);
        bool ok = abstract_fd >= 0 && bind(abstract_fd, reinterpret_cast<sockaddr*>(&abstract_addr), len) == 0;
        json.Field("abstract_namespace_bind", ok);
        if (abstract_fd >= 0) close(abstract_fd);
    }

    if (buffer != nullptr) AHardwareBuffer_release(buffer);
    json.EndObject();
    return json.str();
}
