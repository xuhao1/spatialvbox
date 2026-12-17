// Stand-alone ARM64 executable packaged as libstage0exec.so.
//   libstage0exec.so info          print identity of the exec'd process (proves execve from nativeLibraryDir)
//   libstage0exec.so sleep <sec>   idle child used by the phantom-process probe
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/utsname.h>
#include <unistd.h>

static void print_selinux_context(void) {
    char buf[256] = {0};
    int fd = open("/proc/self/attr/current", O_RDONLY | O_CLOEXEC);
    if (fd >= 0) {
        ssize_t n = read(fd, buf, sizeof(buf) - 1);
        if (n > 0) buf[n] = '\0';
        close(fd);
    }
    printf("selinux=%s\n", buf[0] ? buf : "unknown");
}

int main(int argc, char** argv) {
    const char* mode = argc > 1 ? argv[1] : "info";
    if (strcmp(mode, "sleep") == 0) {
        sleep(argc > 2 ? (unsigned)atoi(argv[2]) : 60);
        return 0;
    }
    struct utsname u;
    uname(&u);
    printf("STAGE0_EXEC_OK\n");
    printf("exe=%s\n", argv[0]);
    printf("pid=%d ppid=%d uid=%d\n", getpid(), getppid(), getuid());
    printf("kernel=%s %s\n", u.release, u.machine);
    printf("pagesize=%ld\n", sysconf(_SC_PAGESIZE));
    print_selinux_context();
    return 0;
}
