// libsvbox-proot-compat.so: two host-side (arm64) fixes that let FEX-Emu and Wine run inside the
// rootless PRoot guest of an Android app. Both were measured on the headset (PUI 6.3.1,
// SELinux enforcing, kernel without user namespaces); neither is needed in a real VM.
//
// 1. execveat by descriptor. FEX runs every x86 `execve` of the guest by re-executing ITSELF
//    through `execveat(<fd of the FEX binary>, "", argv, envp, AT_EMPTY_PATH)`. PRoot 5.1.107
//    translates paths, not descriptors, and answers ENOSYS ("execveat() with non-AT_FDCWD fd is
//    not currently supported"): `FEX /usr/bin/uname` works, an x86 shell cannot start a second
//    program. The shim interposes libc's `syscall()` (how FEX issues the call) and turns the
//    descriptor form into the path form PRoot understands:
//
//        execveat(fd, "", argv, envp, AT_EMPTY_PATH)  ->  execve(readlink("/proc/self/fd/<fd>"), argv, envp)
//
// 2. Executable pages of a modified private file mapping. Wine maps a PE file writable, applies
//    relocations, then makes its code sections executable with `mprotect(PROT_EXEC)`. Android's
//    SELinux policy does not give apps `execmod` on their own files, so that call fails with
//    EACCES ("failed to set 60000020 protection on ... section .text, noexec filesystem?") and
//    every Windows program dies at start, natively and under FEX alike (FEX passes the guest's
//    protection on to the host). Anonymous executable memory IS allowed to apps (it is what
//    every JIT uses), so the shim interposes `mprotect()` and, on exactly that failure, replaces
//    the pages by an anonymous copy of themselves before retrying.
//
// 3. One libwayland symbol. GE-Proton's ARM64 Wine is built against libwayland 1.23 (the Steam
//    Linux Runtime 4 it expects, a container this kernel cannot start) and its Wayland driver
//    refuses to load on Ubuntu 24.04's libwayland 1.22: "undefined symbol:
//    wl_display_create_queue_with_name". That function is `wl_display_create_queue` plus a name
//    for debug output, so the shim provides it on top of the library that is installed.
//
// 4. Bounded sched_yield(). On PICO Android kernels with `byted_sched_opt`, repeated `sched_yield`
//    (aarch64 syscall 124) calls from Wine's `NtYieldExecution` / `SwitchToThread` / `Sleep(0)` or
//    Turnip spin loops escalate into kernel `inject_sleep` stalls (0.3-1.3 ms per call, observed up
//    to 3.2 s `sleep_max`, triggering 120 s engine watchdog kills in Cyberpunk 2077). Replacing
//    `SYS_sched_yield` with a short ARM64 `yield` spin followed by bounded `nanosleep` yields the
//    core cleanly under contention while avoiding `inject_sleep` completely. Toggleable via
//    `SVBOX_FAST_YIELD=0` for A/B testing (enabled by default).
//
// 5. Event-driven futex_waitv() emulation for Wine FSYNC (`WINEFSYNC=1`). Android's app seccomp
//    returns ENOSYS for `futex_waitv` (aarch64 syscall 449) even on Linux 6.12, forcing GE-Proton
//    back to single-threaded `wineserver` pipe/socket synchronization (~25-30% CPU + PRoot ptrace
//    traps). When `WINEFSYNC=1` is requested (and `SVBOX_FSYNC_EMU != 0`), single-futex waits
//    (`nr == 1`) map 1-to-1 onto native kernel `SYS_futex(FUTEX_WAIT_BITSET)`, and multi-futex
//    waits (`nr > 1`) use a zero-polling Dekker shared generation futex in `/dev/shm` woken by
//    intercepted `SYS_futex(FUTEX_WAKE*)` calls across `wine` and `wineserver`.
//
// The shim is added as a DT_NEEDED entry in front of libc to the FEX binary and to Wine's
// loader (tools/stage4/guest/install-fex.sh and install-proton.sh, with patchelf), so it is in
// those processes no matter what a program does to its environment (Steam replaces LD_PRELOAD).
//
// Build: tools/stage4/build-guest-tools.sh, or in the guest: gcc -O2 -fPIC -shared -o libsvbox-proot-compat.so svbox-proot-compat.c -ldl
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

typedef long (*syscall_fn)(long, ...);

static syscall_fn real_syscall(void) {
    static syscall_fn real;
    if (!real) real = (syscall_fn)dlsym(RTLD_NEXT, "syscall");
    return real;
}

static int debug(void) {
    static int on = -1;
    if (on < 0) on = getenv("SVBOX_COMPAT_DEBUG") != NULL;
    return on;
}

static int fd_path(int fd, char *out, size_t len) {
    char link[48];
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t n = readlink(link, out, len - 1);
    if (n <= 0) return -1;
    out[n] = '\0';
    // A deleted file cannot be executed by path; let the kernel (or the tracer) answer.
    return strstr(out, " (deleted)") ? -1 : 0;
}

// ---- 2. execmod ---------------------------------------------------------------------------------

// Replaces [addr, addr + len) by anonymous memory with the same contents, readable and writable.
static int make_anonymous(void *addr, size_t len) {
    void *copy = mmap(NULL, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (copy == MAP_FAILED) return -1;
    // The range may be write-only or inaccessible right now; reading needs no SELinux permission.
    if (real_syscall()(SYS_mprotect, addr, len, PROT_READ) != 0) {
        munmap(copy, len);
        return -1;
    }
    memcpy(copy, addr, len);
    // Moving the copy over the range is atomic for other threads: they see the old pages or the
    // new ones, with the same bytes.
    if (mremap(copy, len, len, MREMAP_MAYMOVE | MREMAP_FIXED, addr) == MAP_FAILED) {
        munmap(copy, len);
        return -1;
    }
    return 0;
}

static long compat_mprotect(void *addr, size_t len, int prot) {
    syscall_fn real = real_syscall();
    long rc = real(SYS_mprotect, addr, len, prot);
    if (rc == 0 || errno != EACCES || !(prot & PROT_EXEC) || len == 0) return rc;
    const size_t page = (size_t)sysconf(_SC_PAGESIZE);
    if (((uintptr_t)addr & (page - 1)) != 0) {
        errno = EACCES;
        return rc;
    }
    const size_t rounded = (len + page - 1) & ~(page - 1);
    if (make_anonymous(addr, rounded) != 0) {
        errno = EACCES;
        return -1;
    }
    rc = real(SYS_mprotect, addr, rounded, prot);
    if (debug()) fprintf(stderr, "[svbox-proot-compat] execmod: %p +%zu -> anonymous copy, mprotect %s\n", addr, rounded, rc == 0 ? "ok" : "still refused");
    return rc;
}

int mprotect(void *addr, size_t len, int prot) {
    return (int)compat_mprotect(addr, len, prot);
}

// ---- 4. bounded sched_yield() -------------------------------------------------------------------

static int fast_yield_enabled(void) {
    static int enabled = -1;
    int e = __atomic_load_n(&enabled, __ATOMIC_RELAXED);
    if (e < 0) {
        const char *v = getenv("SVBOX_FAST_YIELD");
        e = (!v || strcmp(v, "0") != 0) ? 1 : 0;
        __atomic_store_n(&enabled, e, __ATOMIC_RELAXED);
    }
    return e;
}

static inline uint64_t read_cntvct(void) {
#if defined(__aarch64__)
    uint64_t v;
    __asm__ __volatile__("mrs %0, cntvct_el0" : "=r"(v));
    return v;
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
#endif
}

static uint64_t yield_window_ticks(void) {
    static uint64_t ticks = 0;
    uint64_t t = __atomic_load_n(&ticks, __ATOMIC_RELAXED);
    if (!t) {
#if defined(__aarch64__)
        uint64_t freq = 0;
        __asm__ __volatile__("mrs %0, cntfrq_el0" : "=r"(freq));
        // 500 us window; fallback to 19.2 MHz if counter freq ever reads 0.
        t = (freq ? freq : 19200000ULL) / 2000ULL;
#else
        t = 500000ULL;
#endif
        __atomic_store_n(&ticks, t, __ATOMIC_RELAXED);
    }
    return t;
}

static int compat_sched_yield(void) {
    if (!fast_yield_enabled()) {
        return (int)real_syscall()(SYS_sched_yield);
    }
    static __thread uint32_t burst = 0;
    static __thread uint64_t last_tick = 0;
    const uint64_t now = read_cntvct();
    if (now - last_tick > yield_window_ticks()) {
        burst = 0;
    }
    last_tick = now;
    if (burst < 1024u) ++burst;
    const uint32_t n = burst;
    if (n <= 15) {
#if defined(__aarch64__)
        __asm__ __volatile__("yield\nyield\nyield\nyield" ::: "memory");
#endif
        return 0;
    }
    if (n < 128) {
        if ((n & 3u) != 0) {
#if defined(__aarch64__)
            __asm__ __volatile__("yield\nyield\nyield\nyield" ::: "memory");
#endif
            return 0;
        }
        struct timespec ts = { 0, 10000 }; // 10 us -> clean reschedule without inject_sleep
        (void)real_syscall()(SYS_nanosleep, &ts, NULL);
        return 0;
    }
    struct timespec ts = { 0, 100000 }; // 100 us idle-spin backoff
    (void)real_syscall()(SYS_nanosleep, &ts, NULL);
    return 0;
}

int sched_yield(void) {
    return compat_sched_yield();
}

// ---- 5. event-driven futex_waitv() emulation for WINEFSYNC=1 ------------------------------------

#ifndef __NR_futex_waitv
#define __NR_futex_waitv 449
#endif
#ifndef FUTEX_WAKE
#define FUTEX_WAKE 1
#endif
#ifndef FUTEX_WAKE_OP
#define FUTEX_WAKE_OP 5
#endif
#ifndef FUTEX_WAIT_BITSET
#define FUTEX_WAIT_BITSET 9
#endif
#ifndef FUTEX_WAKE_BITSET
#define FUTEX_WAKE_BITSET 10
#endif
#ifndef FUTEX_PRIVATE_FLAG
#define FUTEX_PRIVATE_FLAG 128
#endif
#ifndef FUTEX_CLOCK_REALTIME
#define FUTEX_CLOCK_REALTIME 256
#endif
#ifndef FUTEX_BITSET_MATCH_ANY
#define FUTEX_BITSET_MATCH_ANY 0xffffffffu
#endif
#ifndef FUTEX_32
#define FUTEX_32 2
#endif

struct svbox_futex_waitv {
    uint64_t val;
    uint64_t uaddr;
    uint32_t flags;
    uint32_t __reserved;
};

#define SVBOX_MW_SLOTS 32
#define SVBOX_MW_MAX_ADDRS 8

struct svbox_mw_slot {
    uint32_t seq;
    uint32_t n_addrs; // 0 = wildcard (when nr > SVBOX_MW_MAX_ADDRS)
    uint32_t addrs[SVBOX_MW_MAX_ADDRS]; // (uaddr & 0xfffu), page-offset invariant across processes
};

struct svbox_mw_shm {
    uint32_t claimed_mask;
    uint32_t active_mask;
    uint32_t overflow_waiters;
    uint32_t overflow_seq;
    struct svbox_mw_slot slots[SVBOX_MW_SLOTS];
};

_Static_assert(sizeof(struct svbox_mw_shm) <= 4096, "svbox_mw_shm must fit in one 4 KiB page");

static int fsync_emu_enabled(void) {
    static int enabled = -1;
    int e = __atomic_load_n(&enabled, __ATOMIC_RELAXED);
    if (e < 0) {
        const char *wf = getenv("WINEFSYNC");
        const char *em = getenv("SVBOX_FSYNC_EMU");
        e = (wf && atoi(wf) != 0 && (!em || strcmp(em, "0") != 0)) ? 1 : 0;
        __atomic_store_n(&enabled, e, __ATOMIC_RELAXED);
    }
    return e;
}

static struct svbox_mw_shm *get_mw_shm(void) {
    static struct svbox_mw_shm *cached = NULL;
    struct svbox_mw_shm *p = __atomic_load_n(&cached, __ATOMIC_ACQUIRE);
    if (p) return p;

    char path[128];
    const char *pfx = getenv("WINEPREFIX");
    // Hash WINEPREFIX so separate prefixes never share multi-wait slots.
    uint64_t h = 1469598103934665603ULL;
    if (pfx) {
        for (const unsigned char *s = (const unsigned char *)pfx; *s; ++s) {
            h ^= (uint64_t)*s;
            h *= 1099511628211ULL;
        }
    }
    snprintf(path, sizeof path, "/dev/shm/svbox-fsync-mw-%016llx", (unsigned long long)h);
    int fd = open(path, O_RDWR | O_CREAT | O_CLOEXEC, 0600);
    if (fd < 0) return NULL;
    if (ftruncate(fd, 4096) != 0) {
        close(fd);
        return NULL;
    }
    void *m = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    close(fd);
    if (m == MAP_FAILED) return NULL;

    struct svbox_mw_shm *expected = NULL;
    if (!__atomic_compare_exchange_n(&cached, &expected, (struct svbox_mw_shm *)m, 0,
                                    __ATOMIC_RELEASE, __ATOMIC_ACQUIRE)) {
        munmap(m, 4096);
        return expected;
    }
    return (struct svbox_mw_shm *)m;
}

static int claim_mw_slot(struct svbox_mw_shm *mw) {
    uint32_t cur = __atomic_load_n(&mw->claimed_mask, __ATOMIC_RELAXED);
    while (cur != 0xffffffffu) {
        int idx = __builtin_ctz(~cur);
        uint32_t next = cur | (1u << idx);
        if (__atomic_compare_exchange_n(&mw->claimed_mask, &cur, next, 1,
                                        __ATOMIC_ACQUIRE, __ATOMIC_RELAXED)) {
            return idx;
        }
    }
    return -1;
}

static long compat_futex_waitv(const struct svbox_futex_waitv *waiters, unsigned int nr,
                               unsigned int flags, const struct timespec *timeout, int clockid) {
    syscall_fn real = real_syscall();
    static int kernel_waitv = -1;
    int kw = __atomic_load_n(&kernel_waitv, __ATOMIC_RELAXED);
    if (kw != 0) {
        long rc = real(__NR_futex_waitv, waiters, (long)nr, (long)flags, timeout, (long)clockid);
        if (rc == 0 || errno != ENOSYS) {
            if (kw < 0) __atomic_store_n(&kernel_waitv, 1, __ATOMIC_RELAXED);
            return rc;
        }
        __atomic_store_n(&kernel_waitv, 0, __ATOMIC_RELAXED);
    }
    if (!fsync_emu_enabled()) {
        errno = ENOSYS;
        return -1;
    }
    if (!waiters || nr == 0 || nr > 128 || flags != 0) {
        errno = EINVAL;
        return -1;
    }
    if (timeout && clockid != CLOCK_MONOTONIC && clockid != CLOCK_REALTIME) {
        errno = EINVAL;
        return -1;
    }
    const int clk_flag = (timeout && clockid == CLOCK_REALTIME) ? FUTEX_CLOCK_REALTIME : 0;

    // Fast path (95%+ of waits): single futex -> direct native kernel FUTEX_WAIT_BITSET.
    if (nr == 1) {
        if ((waiters[0].flags & 0x3u) != FUTEX_32) {
            errno = EINVAL;
            return -1;
        }
        const int priv = (waiters[0].flags & FUTEX_PRIVATE_FLAG) ? FUTEX_PRIVATE_FLAG : 0;
        const int op = FUTEX_WAIT_BITSET | priv | clk_flag;
        return real(SYS_futex, (void *)(uintptr_t)waiters[0].uaddr, (long)op,
                    (long)(uint32_t)waiters[0].val, timeout, (long)0,
                    (long)(uint32_t)FUTEX_BITSET_MATCH_ANY);
    }

    // Multi-futex wait (alertable single wait or WaitForMultipleObjects):
    // 1. Lock-free pre-check before claiming any shared slot.
    for (unsigned int i = 0; i < nr; ++i) {
        if ((waiters[i].flags & 0x3u) != FUTEX_32) {
            errno = EINVAL;
            return -1;
        }
        if (__atomic_load_n((uint32_t *)(uintptr_t)waiters[i].uaddr, __ATOMIC_ACQUIRE) !=
            (uint32_t)waiters[i].val) {
            errno = EAGAIN;
            return -1;
        }
    }

    struct svbox_mw_shm *mw = get_mw_shm();
    if (!mw) {
        errno = ENOMEM;
        return -1;
    }
    const int wait_op = FUTEX_WAIT_BITSET | clk_flag;
    const int idx = claim_mw_slot(mw);
    if (idx >= 0) {
        struct svbox_mw_slot *slot = &mw->slots[idx];
        const uint32_t bit = 1u << idx;
        if (nr <= SVBOX_MW_MAX_ADDRS) {
            for (unsigned int i = 0; i < nr; ++i) {
                slot->addrs[i] = (uint32_t)(waiters[i].uaddr & 0xfffu);
            }
            __atomic_store_n(&slot->n_addrs, nr, __ATOMIC_RELEASE);
        } else {
            __atomic_store_n(&slot->n_addrs, 0u, __ATOMIC_RELEASE); // wildcard
        }

        // Publish slot in active_mask before Dekker re-check.
        __atomic_fetch_or(&mw->active_mask, bit, __ATOMIC_SEQ_CST);
        long result = -1;
        int out_errno = 0;
        for (;;) {
            const uint32_t s = __atomic_load_n(&slot->seq, __ATOMIC_ACQUIRE);
            __atomic_thread_fence(__ATOMIC_SEQ_CST);
            int changed = -1;
            for (unsigned int i = 0; i < nr; ++i) {
                if (__atomic_load_n((uint32_t *)(uintptr_t)waiters[i].uaddr, __ATOMIC_ACQUIRE) !=
                    (uint32_t)waiters[i].val) {
                    changed = (int)i;
                    break;
                }
            }
            if (changed >= 0) {
                result = (long)changed;
                break;
            }
            long rc = real(SYS_futex, &slot->seq, (long)wait_op, (long)s, timeout, (long)0,
                           (long)(uint32_t)FUTEX_BITSET_MATCH_ANY);
            int saved_errno = errno;
            for (unsigned int i = 0; i < nr; ++i) {
                if (__atomic_load_n((uint32_t *)(uintptr_t)waiters[i].uaddr, __ATOMIC_ACQUIRE) !=
                    (uint32_t)waiters[i].val) {
                    changed = (int)i;
                    break;
                }
            }
            if (changed >= 0) {
                result = (long)changed;
                break;
            }
            if (rc != 0 && (saved_errno == ETIMEDOUT || saved_errno == EINTR)) {
                result = -1;
                out_errno = saved_errno;
                break;
            }
        }
        __atomic_fetch_and(&mw->active_mask, ~bit, __ATOMIC_RELEASE);
        __atomic_fetch_and(&mw->claimed_mask, ~bit, __ATOMIC_RELEASE);
        if (result < 0) errno = out_errno;
        return result;
    }

    // Overflow fallback (>32 concurrent multi-waiters).
    for (;;) {
        const uint32_t s = __atomic_load_n(&mw->overflow_seq, __ATOMIC_ACQUIRE);
        __atomic_fetch_add(&mw->overflow_waiters, 1u, __ATOMIC_SEQ_CST);
        int changed = -1;
        for (unsigned int i = 0; i < nr; ++i) {
            if (__atomic_load_n((uint32_t *)(uintptr_t)waiters[i].uaddr, __ATOMIC_ACQUIRE) !=
                (uint32_t)waiters[i].val) {
                changed = (int)i;
                break;
            }
        }
        if (changed >= 0) {
            __atomic_fetch_sub(&mw->overflow_waiters, 1u, __ATOMIC_RELEASE);
            return (long)changed;
        }
        long rc = real(SYS_futex, &mw->overflow_seq, (long)wait_op, (long)s, timeout, (long)0,
                       (long)(uint32_t)FUTEX_BITSET_MATCH_ANY);
        int saved_errno = errno;
        __atomic_fetch_sub(&mw->overflow_waiters, 1u, __ATOMIC_RELEASE);
        for (unsigned int i = 0; i < nr; ++i) {
            if (__atomic_load_n((uint32_t *)(uintptr_t)waiters[i].uaddr, __ATOMIC_ACQUIRE) !=
                (uint32_t)waiters[i].val) {
                return (long)i;
            }
        }
        if (rc != 0 && (saved_errno == ETIMEDOUT || saved_errno == EINTR)) {
            errno = saved_errno;
            return -1;
        }
    }
}

static long compat_futex(long a0, long a1, long a2, long a3, long a4, long a5) {
    syscall_fn real = real_syscall();
    long rc = real(SYS_futex, a0, a1, a2, a3, a4, a5);
    if (fsync_emu_enabled()) {
        const int cmd = (int)a1 & 0x7f;
        if (cmd == FUTEX_WAKE || cmd == FUTEX_WAKE_BITSET || cmd == FUTEX_WAKE_OP) {
            struct svbox_mw_shm *mw = get_mw_shm();
            if (mw) {
                __atomic_thread_fence(__ATOMIC_SEQ_CST);
                uint32_t mask = __atomic_load_n(&mw->active_mask, __ATOMIC_ACQUIRE);
                uint32_t ovf = __atomic_load_n(&mw->overflow_waiters, __ATOMIC_RELAXED);
                if (mask || ovf) {
                    int saved_errno = errno;
                    const uint32_t key = (uint32_t)((uintptr_t)a0 & 0xfffu);
                    while (mask) {
                        int idx = __builtin_ctz(mask);
                        mask &= mask - 1u;
                        struct svbox_mw_slot *slot = &mw->slots[idx];
                        uint32_t n = __atomic_load_n(&slot->n_addrs, __ATOMIC_ACQUIRE);
                        int hit = (n == 0);
                        if (!hit) {
                            if (n > SVBOX_MW_MAX_ADDRS) n = SVBOX_MW_MAX_ADDRS;
                            for (uint32_t i = 0; i < n; ++i) {
                                if (slot->addrs[i] == key) {
                                    hit = 1;
                                    break;
                                }
                            }
                        }
                        if (hit) {
                            __atomic_fetch_add(&slot->seq, 1u, __ATOMIC_RELEASE);
                            (void)real(SYS_futex, &slot->seq, (long)FUTEX_WAKE, (long)INT_MAX, 0, 0, 0);
                        }
                    }
                    if (ovf) {
                        __atomic_fetch_add(&mw->overflow_seq, 1u, __ATOMIC_RELEASE);
                        (void)real(SYS_futex, &mw->overflow_seq, (long)FUTEX_WAKE, (long)INT_MAX, 0, 0, 0);
                    }
                    errno = saved_errno;
                }
            }
        }
    }
    return rc;
}

// ---- 1. execveat, and both through syscall() ----------------------------------------------------

long syscall(long number, ...) {
    va_list ap;
    va_start(ap, number);
    long a0 = va_arg(ap, long), a1 = va_arg(ap, long), a2 = va_arg(ap, long);
    long a3 = va_arg(ap, long), a4 = va_arg(ap, long), a5 = va_arg(ap, long);
    va_end(ap);
    syscall_fn real = real_syscall();
    if (number == SYS_mprotect) return compat_mprotect((void *)a0, (size_t)a1, (int)a2);
    if (number == SYS_sched_yield) return compat_sched_yield();
    if (number == __NR_futex_waitv) {
        return compat_futex_waitv((const struct svbox_futex_waitv *)a0, (unsigned int)a1,
                                  (unsigned int)a2, (const struct timespec *)a3, (int)a4);
    }
    if (number == SYS_futex) return compat_futex(a0, a1, a2, a3, a4, a5);
    if (number == SYS_execveat && (int)a0 != AT_FDCWD && a1 != 0) {
        const char *path = (const char *)a1;
        char target[PATH_MAX];
        int have = 0;
        if (path[0] == '/') {
            have = snprintf(target, sizeof target, "%s", path) < (int)sizeof target;
        } else if (fd_path((int)a0, target, sizeof target) == 0) {
            if (path[0] == '\0') {
                have = (a4 & AT_EMPTY_PATH) != 0;
            } else {
                size_t used = strlen(target);
                have = snprintf(target + used, sizeof target - used, "/%s", path) < (int)(sizeof target - used);
            }
        }
        if (have) {
            if (debug()) fprintf(stderr, "[svbox-proot-compat] execveat fd %d -> %s\n", (int)a0, target);
            return real(SYS_execve, target, a2, a3);
        }
    }
    return real(number, a0, a1, a2, a3, a4, a5);
}

// ---- 3. libwayland 1.23 symbol on libwayland 1.22 ------------------------------------------------

struct wl_display;
struct wl_event_queue;

struct wl_event_queue *wl_display_create_queue_with_name(struct wl_display *display, const char *name) {
    typedef struct wl_event_queue *(*create_fn)(struct wl_display *);
    typedef struct wl_event_queue *(*create_named_fn)(struct wl_display *, const char *);
    static create_fn create;
    static create_named_fn create_named;
    if (!create && !create_named) {
        // The caller's own libwayland (already loaded, this only takes a reference to it).
        void *lib = dlopen("libwayland-client.so.0", RTLD_NOW | RTLD_GLOBAL);
        if (lib) {
            // A newer library has the real thing: use it (dlsym on the handle skips this shim).
            create_named = (create_named_fn)dlsym(lib, "wl_display_create_queue_with_name");
            create = (create_fn)dlsym(lib, "wl_display_create_queue");
        }
    }
    if (create_named) return create_named(display, name);
    return create ? create(display) : NULL;
}
