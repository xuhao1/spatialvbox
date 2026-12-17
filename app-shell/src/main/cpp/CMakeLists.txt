cmake_minimum_required(VERSION 3.22.1)
project(spatialvbox_stage0 C CXX)

# ---- SPIR-V for the GPU micro-benchmark, compiled with the NDK's glslc into C initializer lists.
set(GLSLC "${ANDROID_NDK}/shader-tools/${ANDROID_HOST_TAG}/glslc")
set(SPV_DIR "${CMAKE_CURRENT_BINARY_DIR}/spv")
file(MAKE_DIRECTORY "${SPV_DIR}")
foreach(STAGE vert frag)
    add_custom_command(
        OUTPUT "${SPV_DIR}/bench_${STAGE}.inc"
        COMMAND "${GLSLC}" -O -mfmt=c -fshader-stage=${STAGE}
                -o "${SPV_DIR}/bench_${STAGE}.inc" "${CMAKE_CURRENT_SOURCE_DIR}/shaders/bench.${STAGE}.glsl"
        DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/shaders/bench.${STAGE}.glsl"
        VERBATIM)
endforeach()
add_custom_target(stage0_shaders DEPENDS "${SPV_DIR}/bench_vert.inc" "${SPV_DIR}/bench_frag.inc")

# ---- JNI probe library loaded by the Stage 0 diagnostics panel.
add_library(stage0probe SHARED
    stage0_jni.cpp
    gpu_probe.cpp
    sys_probe.cpp)
add_dependencies(stage0probe stage0_shaders)
target_include_directories(stage0probe PRIVATE "${SPV_DIR}")
target_compile_options(stage0probe PRIVATE -Wall -Wextra -Wno-unused-parameter -Wno-missing-field-initializers)
# Vulkan is resolved at runtime with dlopen so the same code can drive either the system loader
# (vendor driver) or a directly loaded ICD such as Mesa Turnip.
target_link_libraries(stage0probe PRIVATE android nativewindow log dl)

# ---- Stand-alone executable shipped as lib*.so so the installer extracts it to nativeLibraryDir.
# It is the minimal execve() target for the targetSdk 35 W^X gate (PSW-04) and the child process
# used by the phantom-process probe (PSW-01).
add_executable(stage0exec exec_probe.c)
set_target_properties(stage0exec PROPERTIES
    PREFIX "lib"
    OUTPUT_NAME "stage0exec"
    SUFFIX ".so"
    RUNTIME_OUTPUT_DIRECTORY "${CMAKE_LIBRARY_OUTPUT_DIRECTORY}")

# ---- libhardware.so shim so an Android build of Mesa Turnip (optional, see tools/stage0/build-turnip.sh)
# resolves its DT_NEEDED entry inside the app linker namespace.
add_library(hardware SHARED hardware_shim.c)
