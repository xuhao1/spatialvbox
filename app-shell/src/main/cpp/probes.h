// Entry points of the Stage 0 native probes. Every probe returns one JSON document.
#pragma once

#include <string>

#include "json_writer.h"

// /dev/kgsl-3d0, /dev/dri/* and dma-buf heap access from the app sandbox.
std::string RunKgslProbe();

// Executable-memory rules of the app SELinux domain. `private_dir` is an app-private directory.
std::string RunExecMemProbe(const char* private_dir);

// Linear AHardwareBuffer allocation and handle transfer over a Unix socket in `private_dir`.
std::string RunAhbUdsProbe(const char* private_dir);

// Vulkan capability dump, AHardwareBuffer import, sync_file export and a 1080p micro-benchmark.
// `icd_path` is null to use the system Vulkan loader (vendor driver), or the path of an ICD
// library (for example Mesa Turnip) to drive that driver directly.
std::string RunGpuProbe(const char* icd_path, bool run_benchmark);
