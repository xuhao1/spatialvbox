// Output presenter: one EGL context on the vendor (Adreno) driver, one window surface on the
// android.view.Surface handed over by the UI process, one textured draw per presented frame.
//
// Colour: buffers are RGBA_8888 tagged ADATASPACE_SRGB (sRGB primaries and transfer, full range)
// and written without any conversion, so guest pixel values reach the compositor unchanged.
//
// No C++ runtime is used (no exceptions, RTTI, STL), so the library needs no libc++.

#include "presenter.h"

// Extension entry points (EGLImage, swap-with-damage, native client buffers) are exported by the
// platform libEGL / libGLESv2; ask the headers to declare them.
#define EGL_EGLEXT_PROTOTYPES 1
#define GL_GLEXT_PROTOTYPES 1

#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
// gl2ext.h needs the GL types declared above it.
#include <GLES2/gl2ext.h>
#include <android/data_space.h>
#include <android/hardware_buffer.h>
#include <android/log.h>
#include <android/native_window.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define LOG_TAG "SVBoxDisplay"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, LOG_TAG, __VA_ARGS__)
#define LOGW(...) __android_log_print(ANDROID_LOG_WARN, LOG_TAG, __VA_ARGS__)

// Shared with buffers.cpp.
extern "C" AHardwareBuffer* svb_buffer(svb* b, int index);
extern "C" int svb_width(svb* b);
extern "C" int svb_height(svb* b);

namespace {

constexpr int kMaxBuffers = 4;

int64_t NowMicros() {
    timespec ts{};
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return static_cast<int64_t>(ts.tv_sec) * 1000000 + ts.tv_nsec / 1000;
}

void SetError(char* error, int error_len, const char* what, EGLint code = EGL_SUCCESS) {
    if (error == nullptr || error_len <= 0) return;
    if (code != EGL_SUCCESS) {
        snprintf(error, static_cast<size_t>(error_len), "%s (EGL error 0x%x)", what, code);
    } else {
        snprintf(error, static_cast<size_t>(error_len), "%s", what);
    }
}

bool HasExtension(const char* list, const char* name) {
    if (list == nullptr) return false;
    const size_t len = strlen(name);
    for (const char* at = strstr(list, name); at != nullptr; at = strstr(at + 1, name)) {
        const bool starts = at == list || at[-1] == ' ';
        const bool ends = at[len] == ' ' || at[len] == '\0';
        if (starts && ends) return true;
    }
    return false;
}

GLuint Compile(GLenum type, const char* source) {
    GLuint shader = glCreateShader(type);
    glShaderSource(shader, 1, &source, nullptr);
    glCompileShader(shader);
    GLint ok = GL_FALSE;
    glGetShaderiv(shader, GL_COMPILE_STATUS, &ok);
    if (ok != GL_TRUE) {
        char log[512] = {0};
        glGetShaderInfoLog(shader, sizeof(log), nullptr, log);
        LOGW("shader compile failed: %s", log);
        glDeleteShader(shader);
        return 0;
    }
    return shader;
}

// A single triangle covering the viewport. `u_flip` = 1 when drawing to the window (GL's origin
// is bottom-left, the desktop's is top-left), 0 when drawing to an offscreen target for readback.
const char kVertex[] = R"(#version 300 es
uniform float u_flip;
out vec2 v_uv;
void main() {
    vec2 pos = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    v_uv = vec2(pos.x, mix(pos.y, 1.0 - pos.y, u_flip));
    gl_Position = vec4(pos * 2.0 - 1.0, 0.0, 1.0);
}
)";

// Opaque blit. The X11 framebuffer is B,G,R,X in memory and is uploaded as if it were RGBA, so
// the swizzle happens here; the fourth byte is ignored either way.
const char kFragment[] = R"(#version 300 es
precision mediump float;
uniform sampler2D u_tex;
uniform float u_bgr;
in vec2 v_uv;
out vec4 o_color;
void main() {
    vec3 c = texture(u_tex, v_uv).rgb;
    o_color = vec4(mix(c, c.bgr, u_bgr), 1.0);
}
)";

}  // namespace

// Plain data, allocated zeroed: every EGL / GL "none" handle is zero.
struct svp {
    ANativeWindow* window;
    EGLDisplay display;
    EGLConfig config;
    EGLContext context;
    EGLSurface surface;
    int out_width;
    int out_height;
    bool swap_with_damage;
    bool high_priority;
    bool image_native_buffer;
    int dataspace_rc;
    int32_t dataspace;

    GLuint program;
    GLint u_flip;
    GLint u_bgr;
    GLuint vao;
    GLuint staging;
    int src_width;
    int src_height;

    // Textures over the scanout buffers of `imported`.
    svb* imported;
    GLuint buffer_tex[kMaxBuffers];
    EGLImageKHR buffer_image[kMaxBuffers];

    GLuint readback_fbo;
    GLuint readback_tex;
    int readback_width;
    int readback_height;

    char info[640];
};

namespace {

void ReleaseBufferTextures(svp* p) {
    for (int i = 0; i < kMaxBuffers; ++i) {
        if (p->buffer_tex[i] != 0) glDeleteTextures(1, &p->buffer_tex[i]);
        if (p->buffer_image[i] != EGL_NO_IMAGE_KHR) eglDestroyImageKHR(p->display, p->buffer_image[i]);
        p->buffer_tex[i] = 0;
        p->buffer_image[i] = EGL_NO_IMAGE_KHR;
    }
    p->imported = nullptr;
}

// Imports the buffers of `buffers` as GL textures (once per buffer set). The texture samples the
// AHardwareBuffer's memory directly: no copy is made, now or per frame.
GLuint BufferTexture(svp* p, svb* buffers, int index) {
    if (buffers == nullptr || index < 0 || index >= kMaxBuffers || index >= svb_count(buffers)) return 0;
    if (!p->image_native_buffer) return 0;
    if (p->imported != buffers) {
        ReleaseBufferTextures(p);
        p->imported = buffers;
    }
    if (p->buffer_tex[index] != 0) return p->buffer_tex[index];
    AHardwareBuffer* ahb = svb_buffer(buffers, index);
    if (ahb == nullptr) return 0;
    EGLClientBuffer client = eglGetNativeClientBufferANDROID(ahb);
    const EGLint attrs[] = {EGL_IMAGE_PRESERVED_KHR, EGL_TRUE, EGL_NONE};
    EGLImageKHR image = eglCreateImageKHR(p->display, EGL_NO_CONTEXT, EGL_NATIVE_BUFFER_ANDROID, client, attrs);
    if (image == EGL_NO_IMAGE_KHR) {
        LOGW("eglCreateImageKHR(AHardwareBuffer %d) failed: 0x%x", index, eglGetError());
        return 0;
    }
    GLuint tex = 0;
    glGenTextures(1, &tex);
    glBindTexture(GL_TEXTURE_2D, tex);
    glEGLImageTargetTexture2DOES(GL_TEXTURE_2D, static_cast<GLeglImageOES>(image));
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    if (glGetError() != GL_NO_ERROR) {
        glDeleteTextures(1, &tex);
        eglDestroyImageKHR(p->display, image);
        return 0;
    }
    p->buffer_image[index] = image;
    p->buffer_tex[index] = tex;
    return tex;
}

void Draw(svp* p, GLuint texture, bool to_window, bool bgr, int width, int height) {
    glViewport(0, 0, width, height);
    glDisable(GL_BLEND);
    glDisable(GL_DEPTH_TEST);
    glDisable(GL_SCISSOR_TEST);
    glUseProgram(p->program);
    glUniform1f(p->u_flip, to_window ? 1.0f : 0.0f);
    glUniform1f(p->u_bgr, bgr ? 1.0f : 0.0f);
    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, texture);
    glBindVertexArray(p->vao);
    glDrawArrays(GL_TRIANGLES, 0, 3);
}

// Queues the back buffer. Damage rectangles are converted from source pixels (top-left origin)
// to surface pixels (bottom-left origin) so the consumer may limit its own work to them.
bool Swap(svp* p, const int32_t* rects, int count, int src_width, int src_height) {
    if (p->swap_with_damage && rects != nullptr && count > 0 && count <= 16 && src_width > 0 && src_height > 0) {
        EGLint egl_rects[16 * 4];
        const double sx = static_cast<double>(p->out_width) / src_width;
        const double sy = static_cast<double>(p->out_height) / src_height;
        for (int i = 0; i < count; ++i) {
            const int32_t* r = rects + i * 4;
            int x0 = static_cast<int>(r[0] * sx);
            int y0 = static_cast<int>(r[1] * sy);
            int x1 = static_cast<int>((r[0] + r[2]) * sx + 0.999);
            int y1 = static_cast<int>((r[1] + r[3]) * sy + 0.999);
            if (x1 > p->out_width) x1 = p->out_width;
            if (y1 > p->out_height) y1 = p->out_height;
            egl_rects[i * 4 + 0] = x0;
            egl_rects[i * 4 + 1] = p->out_height - y1;
            egl_rects[i * 4 + 2] = x1 - x0;
            egl_rects[i * 4 + 3] = y1 - y0;
        }
        return eglSwapBuffersWithDamageKHR(p->display, p->surface, egl_rects, count) == EGL_TRUE;
    }
    return eglSwapBuffers(p->display, p->surface) == EGL_TRUE;
}

}  // namespace

extern "C" {

svp* svp_create(ANativeWindow* window, int width, int height, char* error, int error_len) {
    if (window == nullptr || width <= 0 || height <= 0) {
        SetError(error, error_len, "invalid window or size");
        return nullptr;
    }
    svp* p = static_cast<svp*>(calloc(1, sizeof(svp)));
    if (p == nullptr) {
        SetError(error, error_len, "out of memory");
        return nullptr;
    }
    p->window = window;
    ANativeWindow_acquire(window);
    p->out_width = width;
    p->out_height = height;

    // Buffer geometry, format and colour space are set before the first buffer is dequeued.
    ANativeWindow_setBuffersGeometry(window, width, height, AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM);
    p->dataspace_rc = ANativeWindow_setBuffersDataSpace(window, ADATASPACE_SRGB);
    p->dataspace = ANativeWindow_getBuffersDataSpace(window);

    p->display = eglGetDisplay(EGL_DEFAULT_DISPLAY);
    if (p->display == EGL_NO_DISPLAY || eglInitialize(p->display, nullptr, nullptr) != EGL_TRUE) {
        SetError(error, error_len, "eglInitialize failed", eglGetError());
        svp_destroy(p);
        return nullptr;
    }
    const char* egl_ext = eglQueryString(p->display, EGL_EXTENSIONS);
    const EGLint config_attrs[] = {
        EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT, EGL_SURFACE_TYPE, EGL_WINDOW_BIT,
        EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8,
        EGL_DEPTH_SIZE, 0, EGL_STENCIL_SIZE, 0, EGL_SAMPLES, 0, EGL_NONE,
    };
    EGLint found = 0;
    if (eglChooseConfig(p->display, config_attrs, &p->config, 1, &found) != EGL_TRUE || found < 1) {
        SetError(error, error_len, "no RGBA8888 ES3 window config", eglGetError());
        svp_destroy(p);
        return nullptr;
    }
    // The blit must never wait behind guest rendering: ask for a high-priority context where
    // the driver offers priorities (the guest's own contexts stay at the default level).
    p->high_priority = HasExtension(egl_ext, "EGL_IMG_context_priority");
    EGLint context_attrs[5] = {EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE, EGL_NONE, EGL_NONE};
    if (p->high_priority) {
        context_attrs[2] = EGL_CONTEXT_PRIORITY_LEVEL_IMG;
        context_attrs[3] = EGL_CONTEXT_PRIORITY_HIGH_IMG;
    }
    p->context = eglCreateContext(p->display, p->config, EGL_NO_CONTEXT, context_attrs);
    if (p->context == EGL_NO_CONTEXT) {
        SetError(error, error_len, "eglCreateContext failed", eglGetError());
        svp_destroy(p);
        return nullptr;
    }
    p->surface = eglCreateWindowSurface(p->display, p->config, window, nullptr);
    if (p->surface == EGL_NO_SURFACE) {
        SetError(error, error_len, "eglCreateWindowSurface failed", eglGetError());
        svp_destroy(p);
        return nullptr;
    }
    if (eglMakeCurrent(p->display, p->surface, p->surface, p->context) != EGL_TRUE) {
        SetError(error, error_len, "eglMakeCurrent failed", eglGetError());
        svp_destroy(p);
        return nullptr;
    }
    // Frames are paced by the scheduler; never block the render thread in the buffer queue.
    eglSwapInterval(p->display, 0);
    p->swap_with_damage = HasExtension(egl_ext, "EGL_KHR_swap_buffers_with_damage");
    p->image_native_buffer = HasExtension(egl_ext, "EGL_ANDROID_get_native_client_buffer") &&
                             HasExtension(egl_ext, "EGL_ANDROID_image_native_buffer") &&
                             HasExtension(reinterpret_cast<const char*>(glGetString(GL_EXTENSIONS)), "GL_OES_EGL_image");

    GLuint vs = Compile(GL_VERTEX_SHADER, kVertex);
    GLuint fs = Compile(GL_FRAGMENT_SHADER, kFragment);
    p->program = glCreateProgram();
    glAttachShader(p->program, vs);
    glAttachShader(p->program, fs);
    glLinkProgram(p->program);
    GLint linked = GL_FALSE;
    glGetProgramiv(p->program, GL_LINK_STATUS, &linked);
    glDeleteShader(vs);
    glDeleteShader(fs);
    if (vs == 0 || fs == 0 || linked != GL_TRUE) {
        SetError(error, error_len, "blit shader failed to build");
        svp_destroy(p);
        return nullptr;
    }
    p->u_flip = glGetUniformLocation(p->program, "u_flip");
    p->u_bgr = glGetUniformLocation(p->program, "u_bgr");
    glUseProgram(p->program);
    glUniform1i(glGetUniformLocation(p->program, "u_tex"), 0);
    glGenVertexArrays(1, &p->vao);

    EGLint priority = 0;
    if (p->high_priority) eglQueryContext(p->display, p->context, EGL_CONTEXT_PRIORITY_LEVEL_IMG, &priority);
    snprintf(p->info, sizeof(p->info),
             "{\"renderer\":\"%s\",\"gl_version\":\"%s\",\"egl_vendor\":\"%s\",\"surface\":\"%dx%d\",\"format\":%d,"
             "\"dataspace\":%d,\"dataspace_is_srgb_full_range\":%s,\"set_dataspace_rc\":%d,\"swap_with_damage\":%s,"
             "\"context_priority_high\":%s,\"ahb_import\":%s}",
             reinterpret_cast<const char*>(glGetString(GL_RENDERER)), reinterpret_cast<const char*>(glGetString(GL_VERSION)),
             eglQueryString(p->display, EGL_VENDOR), ANativeWindow_getWidth(window), ANativeWindow_getHeight(window),
             ANativeWindow_getFormat(window), p->dataspace, p->dataspace == ADATASPACE_SRGB ? "true" : "false", p->dataspace_rc,
             p->swap_with_damage ? "true" : "false", (p->high_priority && priority == EGL_CONTEXT_PRIORITY_HIGH_IMG) ? "true" : "false",
             p->image_native_buffer ? "true" : "false");
    LOGI("presenter ready: %s", p->info);
    return p;
}

void svp_destroy(svp* p) {
    if (p == nullptr) return;
    if (p->display != EGL_NO_DISPLAY) {
        if (p->context != EGL_NO_CONTEXT && eglGetCurrentContext() == p->context) {
            ReleaseBufferTextures(p);
            if (p->staging != 0) glDeleteTextures(1, &p->staging);
            if (p->readback_tex != 0) glDeleteTextures(1, &p->readback_tex);
            if (p->readback_fbo != 0) glDeleteFramebuffers(1, &p->readback_fbo);
            if (p->vao != 0) glDeleteVertexArrays(1, &p->vao);
            if (p->program != 0) glDeleteProgram(p->program);
        }
        eglMakeCurrent(p->display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
        if (p->surface != EGL_NO_SURFACE) eglDestroySurface(p->display, p->surface);
        if (p->context != EGL_NO_CONTEXT) eglDestroyContext(p->display, p->context);
        // The display connection is process wide and cheap; it is left initialised.
        eglReleaseThread();
    }
    if (p->window != nullptr) ANativeWindow_release(p->window);
    free(p);
}

const char* svp_info(svp* p) { return p != nullptr ? p->info : "{}"; }

int svp_set_source_size(svp* p, int width, int height) {
    if (p == nullptr || width <= 0 || height <= 0) return -1;
    if (p->staging != 0 && p->src_width == width && p->src_height == height) return 0;
    if (p->staging != 0) glDeleteTextures(1, &p->staging);
    glGenTextures(1, &p->staging);
    glBindTexture(GL_TEXTURE_2D, p->staging);
    glTexStorage2D(GL_TEXTURE_2D, 1, GL_RGBA8, width, height);
    // 1:1 when the surface matches the mode; linear when the window shows a scaled desktop
    // during a tier switch.
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    p->src_width = width;
    p->src_height = height;
    return glGetError() == GL_NO_ERROR ? 0 : -1;
}

int svp_upload(svp* p, int x, int y, int width, int height, const void* pixels, int stride_pixels) {
    if (p == nullptr || p->staging == 0 || pixels == nullptr) return -1;
    if (x < 0 || y < 0 || width <= 0 || height <= 0 || x + width > p->src_width || y + height > p->src_height) return -1;
    glBindTexture(GL_TEXTURE_2D, p->staging);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
    glPixelStorei(GL_UNPACK_ROW_LENGTH, stride_pixels);
    glTexSubImage2D(GL_TEXTURE_2D, 0, x, y, width, height, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
    glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
    return 0;
}

int svp_present_staging(svp* p, int bgr, const int32_t* rects, int count) {
    if (p == nullptr || p->staging == 0) return -1;
    const int64_t start = NowMicros();
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
    Draw(p, p->staging, true, bgr != 0, p->out_width, p->out_height);
    if (!Swap(p, rects, count, p->src_width, p->src_height)) {
        LOGW("eglSwapBuffers failed: 0x%x", eglGetError());
        return -2;
    }
    return static_cast<int>(NowMicros() - start);
}

int svp_present_buffer(svp* p, svb* buffers, int index, const int32_t* rects, int count) {
    if (p == nullptr) return -1;
    GLuint texture = BufferTexture(p, buffers, index);
    if (texture == 0) return -3;
    const int64_t start = NowMicros();
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
    Draw(p, texture, true, false, p->out_width, p->out_height);
    if (!Swap(p, rects, count, svb_width(buffers), svb_height(buffers))) {
        LOGW("eglSwapBuffers failed: 0x%x", eglGetError());
        return -2;
    }
    return static_cast<int>(NowMicros() - start);
}

void svp_release_buffers(svp* p) {
    if (p != nullptr) ReleaseBufferTextures(p);
}

int svp_readback(svp* p, svb* buffers, int index, int bgr, int width, int height, void* out_rgba) {
    if (p == nullptr || out_rgba == nullptr || width <= 0 || height <= 0) return -1;
    GLuint texture = buffers != nullptr ? BufferTexture(p, buffers, index) : p->staging;
    if (texture == 0) return -3;
    if (p->readback_tex == 0 || p->readback_width != width || p->readback_height != height) {
        if (p->readback_tex != 0) glDeleteTextures(1, &p->readback_tex);
        if (p->readback_fbo == 0) glGenFramebuffers(1, &p->readback_fbo);
        glGenTextures(1, &p->readback_tex);
        glBindTexture(GL_TEXTURE_2D, p->readback_tex);
        glTexStorage2D(GL_TEXTURE_2D, 1, GL_RGBA8, width, height);
        p->readback_width = width;
        p->readback_height = height;
    }
    glBindFramebuffer(GL_FRAMEBUFFER, p->readback_fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, p->readback_tex, 0);
    if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) {
        glBindFramebuffer(GL_FRAMEBUFFER, 0);
        return -4;
    }
    // Exact texel centres: nearest sampling so the readback is the source, bit for bit.
    glBindTexture(GL_TEXTURE_2D, texture);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
    Draw(p, texture, false, bgr != 0, width, height);
    glPixelStorei(GL_PACK_ALIGNMENT, 4);
    glReadPixels(0, 0, width, height, GL_RGBA, GL_UNSIGNED_BYTE, out_rgba);
    glBindTexture(GL_TEXTURE_2D, texture);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
    // The readback target is evidence tooling, not steady-state memory: free it right away.
    glDeleteTextures(1, &p->readback_tex);
    p->readback_tex = 0;
    return glGetError() == GL_NO_ERROR ? 0 : -5;
}

}  // extern "C"
