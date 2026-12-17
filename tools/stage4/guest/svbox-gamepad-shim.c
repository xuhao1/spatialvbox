// libsvbox-gamepad.so: the guest half of SpatialVBox's rootless gamepad bridge.
//
// The headset's game controllers are Android input devices. The guest has no /dev/uinput and no
// kernel to ask for a virtual device, so the pad is offered one layer up, where every Linux
// program reads it: as an evdev node. The display core (display-core/rust/src/gamepad.rs) keeps
// the pad's state and listens on a private SOCK_SEQPACKET socket; this preload library makes
// that socket look like `/dev/input/event<N>` to the program it is loaded into:
//
//   open("/dev/input/event0")   connects, says which pad and which `struct input_event` size
//                               this ABI has, and returns the socket itself as the descriptor;
//   read() / poll() / select()  are NOT intercepted: the socket delivers one input_event per
//                               packet, so they behave like the real node (and epoll works);
//   ioctl(EVIOCG*)              is answered from the description the bridge sent (identity
//                               045e:028e "Microsoft X-Box 360 pad", buttons, axes, ranges) and,
//                               for current state, from a fresh snapshot;
//   stat() / fstat()            report a character device 13:64+N, which is how SDL tells two
//                               pads apart.
//
// `/dev/input` in the guest is a private directory bound by PRoot (the app's own /dev/input is
// closed to it); it holds a plain file per pad, so directory scans and inotify see the nodes
// without help. SDL is told not to wait for udev (SDL_JOYSTICK_DISABLE_UDEV=1), which does not
// exist here.
//
// Built for the three ABIs a Steam / Proton session mixes (tools/stage4/build-guest-tools.sh):
// aarch64 for native programs (the ARM64 Proton's Wine), x86_64 and i386 for programs running
// under FEX-Emu (the Steam client, native x86 Linux games).
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/input.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <sys/un.h>
#include <unistd.h>

#define EXPORT __attribute__((visibility("default")))

#define MAX_PADS 4
#define MAX_OPEN 32
#define HELLO_MAGIC 0x50475653u /* "SVGP" */
#define REPLY_MAGIC 0x44475653u /* "SVGD" */
#define PROTOCOL_VERSION 1u
#define KIND_EVENTS 1u
#define KIND_SNAPSHOT 2u
#define KEY_BYTES 96

// Wire format of display-core/rust/src/gamepad.rs (`encode_reply`), little endian, 524 bytes.
struct pad_axis {
    int32_t code, value, min, max, fuzz, flat, resolution;
};
struct pad_reply {
    uint32_t magic, version, present;
    uint16_t bustype, vendor, product, device_version;
    char name[80];
    uint8_t key_bits[KEY_BYTES];
    uint8_t abs_bits[8];
    struct pad_axis axes[8];
    uint8_t key_state[KEY_BYTES];
};
_Static_assert(sizeof(struct pad_reply) == 524, "pad_reply must match the bridge");

struct open_pad {
    int fd;
    int pad;
    struct pad_reply description;
};

static struct open_pad opened[MAX_OPEN];
static int open_pad_count = 0;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;

static int debug(void) {
    static int on = -1;
    if (on < 0) on = getenv("SVBOX_GAMEPAD_DEBUG") != NULL;
    return on;
}

static const char *socket_path(void) {
    const char *path = getenv("SVBOX_GAMEPAD_SOCKET");
    return path && *path ? path : "/run/svbox/gamepad.sock";
}

// Pad index of "/dev/input/event<N>", or -1.
static int pad_of_path(const char *path) {
    static const char prefix[] = "/dev/input/event";
    if (!path || strncmp(path, prefix, sizeof prefix - 1) != 0) return -1;
    const char *digits = path + sizeof prefix - 1;
    if (digits[0] < '0' || digits[0] >= '0' + MAX_PADS || digits[1] != '\0') return -1;
    return digits[0] - '0';
}

static void *next(const char *name) {
    return dlsym(RTLD_NEXT, name);
}

// Connects to the bridge and reads the pad's description. Returns the socket, or -1.
static int bridge_connect(int pad, uint32_t kind, struct pad_reply *reply) {
    int fd = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0);
    if (fd < 0) return -1;
    struct sockaddr_un addr = {.sun_family = AF_UNIX};
    strncpy(addr.sun_path, socket_path(), sizeof addr.sun_path - 1);
    const uint32_t hello[5] = {HELLO_MAGIC, PROTOCOL_VERSION, kind, (uint32_t)sizeof(struct input_event), (uint32_t)pad};
    if (connect(fd, (struct sockaddr *)&addr, sizeof addr) != 0 || send(fd, hello, sizeof hello, MSG_NOSIGNAL) != (ssize_t)sizeof hello ||
        recv(fd, reply, sizeof *reply, MSG_WAITALL) != (ssize_t)sizeof *reply || reply->magic != REPLY_MAGIC) {
        int saved = errno;
        int (*real_close)(int) = next("close");
        real_close(fd);
        errno = saved ? saved : EIO;
        return -1;
    }
    return fd;
}

static struct open_pad *find(int fd) {
    if (fd < 0) return NULL;
    for (int i = 0; i < MAX_OPEN; ++i) {
        if (opened[i].fd == fd + 1) return &opened[i];  // stored +1 so a zeroed slot is free
    }
    return NULL;
}

// Opens pad `pad` as an event stream and remembers the descriptor. -1 with errno on failure.
static int open_pad_node(int pad, int flags) {
    struct pad_reply reply;
    int fd = bridge_connect(pad, KIND_EVENTS, &reply);
    if (fd < 0) {
        // No bridge (the gamepad switch is off): the node is not there.
        if (debug()) fprintf(stderr, "[svbox-gamepad] event%d: bridge not reachable (%s)\n", pad, strerror(errno));
        errno = ENODEV;
        return -1;
    }
    if (!reply.present) {
        int (*real_close)(int) = next("close");
        real_close(fd);
        errno = ENODEV;
        return -1;
    }
    if (flags & O_NONBLOCK) fcntl(fd, F_SETFL, fcntl(fd, F_GETFL) | O_NONBLOCK);
    if (!(flags & O_CLOEXEC)) fcntl(fd, F_SETFD, 0);
    pthread_mutex_lock(&lock);
    for (int i = 0; i < MAX_OPEN; ++i) {
        if (opened[i].fd == 0) {
            opened[i].fd = fd + 1;
            opened[i].pad = pad;
            opened[i].description = reply;
            __atomic_fetch_add(&open_pad_count, 1, __ATOMIC_RELEASE);
            break;
        }
    }
    pthread_mutex_unlock(&lock);
    if (debug()) fprintf(stderr, "[svbox-gamepad] event%d -> fd %d (%s, %04x:%04x)\n", pad, fd, reply.name, reply.vendor, reply.product);
    return fd;
}

// ---- open ---------------------------------------------------------------------------------------

static int needs_mode(int flags) {
    return (flags & O_CREAT) != 0 || (flags & O_TMPFILE) == O_TMPFILE;
}

// Android places the default IPv4 route in a policy routing table (e.g. table 1015) rather than
// RT_TABLE_MAIN, so /proc/net/route lacks a 00000000 default gateway. Redirect reads to the
// synthetic route table SpatialVBox writes from Android LinkProperties so Wine's nsiproxy.so /
// iphlpapi / netprofm report online connectivity on IPv4-only Wi-Fi.
static const char *maybe_redirect_proc_route(const char *path) {
    if (path && path[0] == '/' && path[1] == 'p' && strcmp(path, "/proc/net/route") == 0) {
        static const char kRoute[] = "/run/svbox/proc-net-route";
        if (access(kRoute, R_OK) == 0) return kRoute;
    }
    return path;
}

#define OPEN_BODY(real_name, call)                    \
    int pad = pad_of_path(path);                      \
    if (pad >= 0) return open_pad_node(pad, flags);   \
    path = maybe_redirect_proc_route(path);           \
    static int (*real)() = NULL;                      \
    if (!real) real = next(real_name);                \
    return call;

EXPORT int open(const char *path, int flags, ...) {
    mode_t mode = 0;
    if (needs_mode(flags)) {
        va_list ap;
        va_start(ap, flags);
        mode = va_arg(ap, mode_t);
        va_end(ap);
    }
    OPEN_BODY("open", real(path, flags, mode))
}

EXPORT int open64(const char *path, int flags, ...) {
    mode_t mode = 0;
    if (needs_mode(flags)) {
        va_list ap;
        va_start(ap, flags);
        mode = va_arg(ap, mode_t);
        va_end(ap);
    }
    OPEN_BODY("open64", real(path, flags, mode))
}

EXPORT int __open_2(const char *path, int flags) { OPEN_BODY("__open_2", real(path, flags)) }
EXPORT int __open64_2(const char *path, int flags) { OPEN_BODY("__open64_2", real(path, flags)) }

EXPORT int openat(int dirfd, const char *path, int flags, ...) {
    mode_t mode = 0;
    if (needs_mode(flags)) {
        va_list ap;
        va_start(ap, flags);
        mode = va_arg(ap, mode_t);
        va_end(ap);
    }
    OPEN_BODY("openat", real(dirfd, path, flags, mode))
}

EXPORT int openat64(int dirfd, const char *path, int flags, ...) {
    mode_t mode = 0;
    if (needs_mode(flags)) {
        va_list ap;
        va_start(ap, flags);
        mode = va_arg(ap, mode_t);
        va_end(ap);
    }
    OPEN_BODY("openat64", real(dirfd, path, flags, mode))
}

EXPORT int __openat_2(int dirfd, const char *path, int flags) { OPEN_BODY("__openat_2", real(dirfd, path, flags)) }
EXPORT int __openat64_2(int dirfd, const char *path, int flags) { OPEN_BODY("__openat64_2", real(dirfd, path, flags)) }

EXPORT FILE *fopen(const char *path, const char *mode) {
    static FILE *(*real)(const char *, const char *) = NULL;
    if (!real) real = next("fopen");
    return real(maybe_redirect_proc_route(path), mode);
}

EXPORT FILE *fopen64(const char *path, const char *mode) {
    static FILE *(*real)(const char *, const char *) = NULL;
    if (!real) real = next("fopen64");
    return real(maybe_redirect_proc_route(path), mode);
}

EXPORT int close(int fd) {
    static int (*real)(int) = NULL;
    if (!real) real = next("close");
    if (__builtin_expect(__atomic_load_n(&open_pad_count, __ATOMIC_ACQUIRE) > 0, 0)) {
        pthread_mutex_lock(&lock);
        struct open_pad *entry = find(fd);
        if (entry) {
            entry->fd = 0;
            __atomic_fetch_sub(&open_pad_count, 1, __ATOMIC_RELEASE);
        }
        pthread_mutex_unlock(&lock);
    }
    return real(fd);
}

// ---- ioctl: what an evdev device answers ------------------------------------------------------------

static long copy_out(void *arg, size_t size, const void *from, size_t len) {
    size_t n = size < len ? size : len;
    if (arg && n) memcpy(arg, from, n);
    if (arg && size > n) memset((char *)arg + n, 0, size - n);
    return (long)n;
}

static long evdev_ioctl(struct open_pad *entry, unsigned long request, void *arg) {
    const unsigned nr = _IOC_NR(request);
    const size_t size = _IOC_SIZE(request);
    const struct pad_reply *d = &entry->description;
    struct pad_reply fresh;
    // Questions about the present (which keys are down, where an axis is) get a new snapshot.
    if ((nr == 0x18 || (nr >= 0x40 && nr < 0x80)) && (_IOC_DIR(request) & _IOC_READ)) {
        int query = bridge_connect(entry->pad, KIND_SNAPSHOT, &fresh);
        if (query >= 0) {
            int (*real_close)(int) = next("close");
            real_close(query);
            d = &fresh;
        }
    }
    switch (nr) {
        case 0x01: {  // EVIOCGVERSION
            int version = EV_VERSION;
            return copy_out(arg, size, &version, sizeof version) >= 0 ? 0 : -1;
        }
        case 0x02: {  // EVIOCGID
            struct input_id id = {.bustype = d->bustype, .vendor = d->vendor, .product = d->product, .version = d->device_version};
            copy_out(arg, size, &id, sizeof id);
            return 0;
        }
        case 0x06:  // EVIOCGNAME
            return copy_out(arg, size, d->name, strlen(d->name) + 1);
        case 0x07: {  // EVIOCGPHYS
            char phys[32];
            snprintf(phys, sizeof phys, "svbox/gamepad%d", entry->pad);
            return copy_out(arg, size, phys, strlen(phys) + 1);
        }
        case 0x08:  // EVIOCGUNIQ: none, as for most USB pads
            errno = ENOENT;
            return -1;
        case 0x09:  // EVIOCGPROP: no properties
        case 0x19:  // EVIOCGLED
        case 0x1a:  // EVIOCGSND
        case 0x1b:  // EVIOCGSW
            return copy_out(arg, size, "", 0) + (long)size;
        case 0x18:  // EVIOCGKEY: buttons held now
            copy_out(arg, size, d->key_state, sizeof d->key_state);
            return (long)(size < sizeof d->key_state ? size : sizeof d->key_state);
        case 0x84: {  // EVIOCGEFFECTS: no force feedback
            int effects = 0;
            copy_out(arg, size, &effects, sizeof effects);
            return 0;
        }
        case 0x90:  // EVIOCGRAB
        case 0x91:  // EVIOCREVOKE
        case 0xa0:  // EVIOCSCLOCKID
            return 0;
        default:
            break;
    }
    if (nr >= 0x20 && nr < 0x40) {  // EVIOCGBIT(type): what the device has
        const unsigned type = nr - 0x20;
        if (type == 0) {
            const uint8_t types = (1 << EV_SYN) | (1 << EV_KEY) | (1 << EV_ABS);
            copy_out(arg, size, &types, sizeof types);
        } else if (type == EV_KEY) {
            copy_out(arg, size, d->key_bits, sizeof d->key_bits);
        } else if (type == EV_ABS) {
            copy_out(arg, size, d->abs_bits, sizeof d->abs_bits);
        } else {
            copy_out(arg, size, "", 0);
        }
        return (long)size;
    }
    if (nr >= 0x40 && nr < 0x80 && (_IOC_DIR(request) & _IOC_READ)) {  // EVIOCGABS(axis)
        const int code = (int)nr - 0x40;
        for (int i = 0; i < 8; ++i) {
            if (d->axes[i].code == code) {
                struct input_absinfo info = {
                    .value = d->axes[i].value, .minimum = d->axes[i].min, .maximum = d->axes[i].max, .fuzz = d->axes[i].fuzz, .flat = d->axes[i].flat, .resolution = d->axes[i].resolution};
                copy_out(arg, size, &info, sizeof info);
                return 0;
            }
        }
    }
    errno = EINVAL;
    return -1;
}

EXPORT int ioctl(int fd, unsigned long request, ...) {
    va_list ap;
    va_start(ap, request);
    void *arg = va_arg(ap, void *);
    va_end(ap);
    static int (*real)(int, unsigned long, void *) = NULL;
    if (!real) real = next("ioctl");
    if (_IOC_TYPE(request) != 'E') return real(fd, request, arg);
    pthread_mutex_lock(&lock);
    struct open_pad *entry = find(fd);
    struct open_pad copy;
    if (entry) copy = *entry;
    pthread_mutex_unlock(&lock);
    if (!entry) return real(fd, request, arg);
    return (int)evdev_ioctl(&copy, request, arg);
}

// ---- stat: a character device, one device number per pad --------------------------------------------

#define PATCH(st, pad)                                               \
    do {                                                             \
        (st)->st_mode = S_IFCHR | 0660;                              \
        (st)->st_rdev = makedev(13, 64 + (unsigned)(pad));           \
    } while (0)

static int pad_of_fd(int fd) {
    if (__builtin_expect(__atomic_load_n(&open_pad_count, __ATOMIC_ACQUIRE) == 0, 1)) return -1;
    pthread_mutex_lock(&lock);
    struct open_pad *entry = find(fd);
    int pad = entry ? entry->pad : -1;
    pthread_mutex_unlock(&lock);
    return pad;
}

#define STAT_PATH(name, type)                                          \
    EXPORT int name(const char *path, struct type *st) {               \
        static int (*real)(const char *, struct type *) = NULL;        \
        if (!real) real = next(#name);                                 \
        int rc = real(path, st);                                       \
        int pad = rc == 0 ? pad_of_path(path) : -1;                    \
        if (pad >= 0) PATCH(st, pad);                                  \
        return rc;                                                     \
    }
#define STAT_FD(name, type)                                            \
    EXPORT int name(int fd, struct type *st) {                         \
        static int (*real)(int, struct type *) = NULL;                 \
        if (!real) real = next(#name);                                 \
        int rc = real(fd, st);                                         \
        int pad = rc == 0 ? pad_of_fd(fd) : -1;                        \
        if (pad >= 0) PATCH(st, pad);                                  \
        return rc;                                                     \
    }
#define XSTAT_PATH(name, type)                                         \
    EXPORT int name(int version, const char *path, struct type *st) {  \
        static int (*real)(int, const char *, struct type *) = NULL;   \
        if (!real) real = next(#name);                                 \
        if (!real) {                                                   \
            errno = ENOSYS;                                            \
            return -1;                                                 \
        }                                                              \
        int rc = real(version, path, st);                              \
        int pad = rc == 0 ? pad_of_path(path) : -1;                    \
        if (pad >= 0) PATCH(st, pad);                                  \
        return rc;                                                     \
    }
#define XSTAT_FD(name, type)                                           \
    EXPORT int name(int version, int fd, struct type *st) {            \
        static int (*real)(int, int, struct type *) = NULL;            \
        if (!real) real = next(#name);                                 \
        if (!real) {                                                   \
            errno = ENOSYS;                                            \
            return -1;                                                 \
        }                                                              \
        int rc = real(version, fd, st);                                \
        int pad = rc == 0 ? pad_of_fd(fd) : -1;                        \
        if (pad >= 0) PATCH(st, pad);                                  \
        return rc;                                                     \
    }

// glibc 2.33 and later export these as functions; older programs (the Steam runtime) call the
// versioned __xstat family instead.
STAT_PATH(stat, stat)
STAT_PATH(lstat, stat)
STAT_FD(fstat, stat)
STAT_PATH(stat64, stat64)
STAT_PATH(lstat64, stat64)
STAT_FD(fstat64, stat64)
XSTAT_PATH(__xstat, stat)
XSTAT_PATH(__lxstat, stat)
XSTAT_FD(__fxstat, stat)
XSTAT_PATH(__xstat64, stat64)
XSTAT_PATH(__lxstat64, stat64)
XSTAT_FD(__fxstat64, stat64)
