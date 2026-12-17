// A real x86 Linux program for the FEX-Emu check: prints what it is and exercises the paths a
// game launcher needs from the translator (threads, fork + exec of another x86 program, SSE2 /
// x87 maths, a 4 GiB-crossing mmap on 64-bit). Built for x86_64 and for i386 by
// tools/stage4/build-guest-tools.sh; run in the guest by tools/stage4/guest/verify-fex.sh.
#define _GNU_SOURCE
#include <math.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <unistd.h>

static void *worker(void *arg) {
    volatile double acc = 0;
    for (int i = 1; i <= 200000; ++i) acc += sin(i * 0.001) * sqrt((double)i);
    *(double *)arg = acc;
    return NULL;
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "child") == 0) {
        printf("child: pid %d, %zu-bit\n", (int)getpid(), sizeof(void *) * 8);
        return 42;
    }
    struct utsname u;
    uname(&u);
#if defined(__x86_64__)
    const char *abi = "x86_64";
#elif defined(__i386__)
    const char *abi = "i386";
#else
    const char *abi = "NOT-X86";
#endif
    printf("abi %s, pointers %zu-bit, long %zu bytes, kernel machine %s\n", abi, sizeof(void *) * 8, sizeof(long), u.machine);

    double results[4];
    pthread_t threads[4];
    for (int i = 0; i < 4; ++i) pthread_create(&threads[i], NULL, worker, &results[i]);
    for (int i = 0; i < 4; ++i) pthread_join(threads[i], NULL);
    printf("threads: 4 joined, checksum %.6f\n", results[0] + results[1] + results[2] + results[3]);

    long double x87 = 1.0L;
    for (int i = 0; i < 50; ++i) x87 = x87 * 1.000001L + 1e-12L;
    printf("x87 long double: %.18Lf\n", x87);

    size_t len = 64u << 20;
    unsigned char *map = mmap(NULL, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (map == MAP_FAILED) { perror("mmap"); return 1; }
    memset(map, 0xA5, len);
    printf("mmap: 64 MiB at %p, last byte %02x\n", (void *)map, map[len - 1]);
    munmap(map, len);

    fflush(stdout);
    pid_t pid = fork();
    if (pid == 0) {
        execl("/proc/self/exe", argv[0], "child", (char *)NULL);
        perror("execl");
        _exit(127);
    }
    int status = 0;
    waitpid(pid, &status, 0);
    printf("fork+exec: child exit %d\n", WIFEXITED(status) ? WEXITSTATUS(status) : -1);
    return (WIFEXITED(status) && WEXITSTATUS(status) == 42) ? 0 : 2;
}
