// svbox-pad-test: a real Linux consumer for the rootless gamepad bridge.
//
//   svbox-pad-test evdev [seconds] [device]   reads /dev/input/event0 the way evtest and Wine's
//                                             evdev backend do: identity, capabilities, absinfo,
//                                             then events;
//   svbox-pad-test sdl [seconds]              uses SDL2's GameController API (what Steam Input,
//                                             Proton's winebus and most native games use). SDL
//                                             is loaded at run time, so no SDL headers are
//                                             needed and the same source builds for every ABI.
//
// It knows nothing about SpatialVBox: with the shim preloaded it sees the pad, without it there
// is no usable device. Output is one line per event, for a test script to compare.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/input.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <time.h>
#include <unistd.h>

static double now(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec + ts.tv_nsec / 1e9;
}

static const char *key_name(int code) {
    switch (code) {
        case BTN_A: return "BTN_A";
        case BTN_B: return "BTN_B";
        case BTN_X: return "BTN_X";
        case BTN_Y: return "BTN_Y";
        case BTN_TL: return "BTN_TL";
        case BTN_TR: return "BTN_TR";
        case BTN_SELECT: return "BTN_SELECT";
        case BTN_START: return "BTN_START";
        case BTN_MODE: return "BTN_MODE";
        case BTN_THUMBL: return "BTN_THUMBL";
        case BTN_THUMBR: return "BTN_THUMBR";
        default: return "KEY_?";
    }
}

static const char *abs_name(int code) {
    switch (code) {
        case ABS_X: return "ABS_X";
        case ABS_Y: return "ABS_Y";
        case ABS_Z: return "ABS_Z";
        case ABS_RX: return "ABS_RX";
        case ABS_RY: return "ABS_RY";
        case ABS_RZ: return "ABS_RZ";
        case ABS_HAT0X: return "ABS_HAT0X";
        case ABS_HAT0Y: return "ABS_HAT0Y";
        default: return "ABS_?";
    }
}

static int bit(const unsigned char *bits, int n) {
    return (bits[n / 8] >> (n % 8)) & 1;
}

static int run_evdev(double seconds, const char *device) {
    struct stat st;
    if (stat(device, &st) != 0) {
        printf("evdev: stat %s: %s\n", device, strerror(errno));
        return 1;
    }
    printf("evdev: node %s is a %s, device %u:%u\n", device, S_ISCHR(st.st_mode) ? "character device" : "NOT a character device", major(st.st_rdev), minor(st.st_rdev));
    int fd = open(device, O_RDONLY | O_NONBLOCK);
    if (fd < 0) {
        printf("evdev: open %s: %s\n", device, strerror(errno));
        return 1;
    }
    int version = 0;
    struct input_id id = {0};
    char name[128] = "";
    unsigned char types[4] = {0}, keys[KEY_MAX / 8 + 1] = {0}, abs[ABS_MAX / 8 + 1] = {0}, ff[FF_MAX / 8 + 1] = {0};
    if (ioctl(fd, EVIOCGVERSION, &version) != 0 || ioctl(fd, EVIOCGID, &id) != 0 || ioctl(fd, EVIOCGNAME(sizeof name), name) < 0) {
        printf("evdev: not an evdev device (%s)\n", strerror(errno));
        return 1;
    }
    ioctl(fd, EVIOCGBIT(0, sizeof types), types);
    ioctl(fd, EVIOCGBIT(EV_KEY, sizeof keys), keys);
    ioctl(fd, EVIOCGBIT(EV_ABS, sizeof abs), abs);
    ioctl(fd, EVIOCGBIT(EV_FF, sizeof ff), ff);
    printf("evdev: \"%s\" bus %04x vendor %04x product %04x version %04x, driver version %x\n", name, id.bustype, id.vendor, id.product, id.version, version);
    printf("evdev: event types%s%s%s%s\n", bit(types, EV_SYN) ? " EV_SYN" : "", bit(types, EV_KEY) ? " EV_KEY" : "", bit(types, EV_ABS) ? " EV_ABS" : "", bit(types, EV_REL) ? " EV_REL" : "");
    int buttons = 0, axes = 0;
    printf("evdev: buttons");
    for (int code = BTN_MISC; code < KEY_MAX; ++code) {
        if (bit(keys, code)) {
            printf(" %s", key_name(code));
            ++buttons;
        }
    }
    printf(" (%d)\n", buttons);
    for (int code = 0; code < ABS_MAX; ++code) {
        if (!bit(abs, code)) continue;
        struct input_absinfo info = {0};
        if (ioctl(fd, EVIOCGABS(code), &info) != 0) {
            printf("evdev: EVIOCGABS(%s): %s\n", abs_name(code), strerror(errno));
            return 1;
        }
        printf("evdev: axis %-9s value %6d range %6d..%-6d flat %d fuzz %d\n", abs_name(code), info.value, info.minimum, info.maximum, info.flat, info.fuzz);
        ++axes;
    }
    printf("evdev: %d buttons, %d axes, sizeof(struct input_event) = %zu\n", buttons, axes, sizeof(struct input_event));
    fflush(stdout);

    int events = 0, reports = 0;
    const double end = now() + seconds;
    while (now() < end) {
        struct pollfd wait = {.fd = fd, .events = POLLIN};
        if (poll(&wait, 1, 100) <= 0) continue;
        struct input_event batch[16];
        ssize_t got = read(fd, batch, sizeof batch);
        if (got <= 0) {
            if (got < 0 && errno == EAGAIN) continue;
            printf("evdev: read ended (%s)\n", got == 0 ? "end of file" : strerror(errno));
            break;
        }
        if (got % (ssize_t)sizeof(struct input_event) != 0) {
            printf("evdev: SHORT READ of %zd bytes\n", got);
            return 1;
        }
        for (size_t i = 0; i < got / sizeof(struct input_event); ++i) {
            const struct input_event *e = &batch[i];
            if (e->type == EV_KEY) {
                printf("evdev: EV_KEY %s %d\n", key_name(e->code), e->value);
            } else if (e->type == EV_ABS) {
                printf("evdev: EV_ABS %s %d\n", abs_name(e->code), e->value);
            } else if (e->type == EV_SYN) {
                ++reports;
                continue;
            }
            ++events;
            fflush(stdout);
        }
    }
    printf("evdev: done, %d events in %d reports\n", events, reports);
    close(fd);
    return 0;
}

// What this program needs of SDL2 (ABI-stable since 2.0.0).
#define SDL_INIT_JOYSTICK 0x00000200u
#define SDL_INIT_GAMECONTROLLER 0x00002000u
#define SDL_CONTROLLERAXISMOTION 0x650
#define SDL_CONTROLLERBUTTONDOWN 0x651
#define SDL_CONTROLLERBUTTONUP 0x652
#define SDL_CONTROLLERDEVICEADDED 0x653
typedef union {
    uint32_t type;
    struct {
        uint32_t type, timestamp;
        int32_t which;
        uint8_t axis, pad1, pad2, pad3;
        int16_t value;
    } caxis;
    struct {
        uint32_t type, timestamp;
        int32_t which;
        uint8_t button, state;
    } cbutton;
    uint8_t padding[64];
} SdlEvent;

static int run_sdl(double seconds) {
    void *sdl = NULL;
    const char *names[] = {"libSDL2-2.0.so.0", "libSDL2-2.0.so", "libSDL2.so"};
    char why[512] = "";
    for (unsigned i = 0; i < sizeof names / sizeof names[0] && !sdl; ++i) {
        sdl = dlopen(names[i], RTLD_NOW);
        // The first name is the one every distribution ships; its error is the telling one.
        if (!sdl && !why[0]) snprintf(why, sizeof why, "%s", dlerror());
    }
    if (!sdl) {
        printf("sdl: cannot load SDL2: %s\n", why);
        return 1;
    }
    int (*init)(uint32_t) = dlsym(sdl, "SDL_Init");
    const char *(*get_error)(void) = dlsym(sdl, "SDL_GetError");
    int (*num_joysticks)(void) = dlsym(sdl, "SDL_NumJoysticks");
    int (*is_controller)(int) = dlsym(sdl, "SDL_IsGameController");
    void *(*controller_open)(int) = dlsym(sdl, "SDL_GameControllerOpen");
    const char *(*controller_name)(void *) = dlsym(sdl, "SDL_GameControllerName");
    const char *(*joystick_name)(int) = dlsym(sdl, "SDL_JoystickNameForIndex");
    const char *(*axis_name)(int) = dlsym(sdl, "SDL_GameControllerGetStringForAxis");
    const char *(*button_name)(int) = dlsym(sdl, "SDL_GameControllerGetStringForButton");
    int (*poll_event)(SdlEvent *) = dlsym(sdl, "SDL_PollEvent");
    void (*delay)(uint32_t) = dlsym(sdl, "SDL_Delay");
    void (*get_version)(uint8_t *) = dlsym(sdl, "SDL_GetVersion");
    void (*quit)(void) = dlsym(sdl, "SDL_Quit");
    int (*set_hint)(const char *, const char *) = dlsym(sdl, "SDL_SetHint");
    if (!init || !num_joysticks || !is_controller || !controller_open || !poll_event) {
        printf("sdl: this SDL2 lacks the GameController API\n");
        return 1;
    }
    uint8_t version[3] = {0};
    if (get_version) get_version(version);
    // Background events: the test has no window, so it never has "focus".
    if (set_hint) set_hint("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", "1");
    if (init(SDL_INIT_JOYSTICK | SDL_INIT_GAMECONTROLLER) != 0) {
        printf("sdl: SDL_Init failed: %s\n", get_error ? get_error() : "?");
        return 1;
    }
    const int count = num_joysticks();
    printf("sdl: SDL %d.%d.%d, %zu-bit, %d joystick(s)\n", version[0], version[1], version[2], sizeof(void *) * 8, count);
    void *controller = NULL;
    for (int i = 0; i < count; ++i) {
        printf("sdl: joystick %d \"%s\" is %s game controller\n", i, joystick_name ? joystick_name(i) : "?", is_controller(i) ? "a" : "NOT a");
        if (!controller && is_controller(i)) controller = controller_open(i);
    }
    if (!controller) {
        printf("sdl: no game controller found\n");
        quit();
        return 1;
    }
    printf("sdl: opened \"%s\"\n", controller_name ? controller_name(controller) : "?");
    fflush(stdout);
    int events = 0;
    const double end = now() + seconds;
    while (now() < end) {
        SdlEvent event;
        while (poll_event(&event)) {
            if (event.type == SDL_CONTROLLERAXISMOTION) {
                printf("sdl: axis %s %d\n", axis_name ? axis_name(event.caxis.axis) : "?", event.caxis.value);
            } else if (event.type == SDL_CONTROLLERBUTTONDOWN || event.type == SDL_CONTROLLERBUTTONUP) {
                printf("sdl: button %s %d\n", button_name ? button_name(event.cbutton.button) : "?", event.cbutton.state);
            } else {
                continue;
            }
            ++events;
            fflush(stdout);
        }
        delay(5);
    }
    printf("sdl: done, %d controller events\n", events);
    quit();
    return 0;
}

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "evdev";
    const double seconds = argc > 2 ? atof(argv[2]) : 5.0;
    setvbuf(stdout, NULL, _IOLBF, 0);
    if (strcmp(mode, "sdl") == 0) return run_sdl(seconds);
    return run_evdev(seconds, argc > 3 ? argv[3] : "/dev/input/event0");
}
