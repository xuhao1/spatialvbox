// Minimal stand-in for the platform's libhardware.so, which is outside the app linker namespace.
// Mesa's Android build of Turnip links against it only to look up the gralloc HAL; reporting
// "no such module" makes it fall back to its generic paths so the ICD can be loaded for the
// Stage 0 L1 probe.
#include <errno.h>

struct hw_module_t;

__attribute__((visibility("default")))
int hw_get_module(const char* id, const struct hw_module_t** module) {
    (void)id;
    if (module) *module = 0;
    return -ENOENT;
}
