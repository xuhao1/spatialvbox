//! Compiles the NDK layer (display-core/cpp) into the Android build of the crate. Host builds
//! (`cargo test`) contain no C++: the logic under test does not depend on it.

fn main() {
    println!("cargo:rerun-if-changed=../cpp");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("android") {
        return;
    }
    cc::Build::new()
        .cpp(true)
        .files(["../cpp/presenter.cpp", "../cpp/vk_presenter.cpp", "../cpp/buffers.cpp", "../cpp/audio.cpp"])
        .include("../cpp")
        .flag("-std=c++17")
        .flag("-fno-exceptions")
        .flag("-fno-rtti")
        .flag("-fvisibility=hidden")
        .warnings(true)
        .extra_warnings(true)
        // The NDK layer uses no C++ runtime; do not pull libc++ into the library.
        .cpp_link_stdlib(None)
        .compile("svbox_ndk");
    for lib in ["EGL", "GLESv3", "vulkan", "android", "nativewindow", "log", "aaudio"] {
        println!("cargo:rustc-link-lib={lib}");
    }
}
