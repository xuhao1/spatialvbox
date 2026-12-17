plugins {
    alias(libs.plugins.android.library)
    alias(libs.plugins.kotlin.android)
}

// The display core is a Rust crate (display-core/rust) plus a small NDK layer in C++
// (display-core/cpp) that the crate's build script compiles. Cargo produces one shared library,
// libsvbox_display.so, loaded over JNI. Kotlin in this module only declares the native methods.
val rustDir = layout.projectDirectory.dir("rust")
val cppDir = layout.projectDirectory.dir("cpp")
val rustJniLibs = layout.buildDirectory.dir("rustJniLibs")
val cargoHome = File(System.getenv("CARGO_HOME") ?: "${System.getProperty("user.home")}/.cargo")
val cargoBin = System.getenv("CARGO") ?: File(cargoHome, "bin/cargo").path
val rustTarget = "aarch64-linux-android"

fun Exec.cargoEnvironment() {
    workingDir = rustDir.asFile
    // Gradle daemons may start without the user's shell profile; make rustc findable.
    environment("PATH", "${File(cargoHome, "bin")}${File.pathSeparator}${System.getenv("PATH")}")
}

val cargoBuildArm64 by tasks.registering(Exec::class) {
    group = "rust"
    description = "Cross-compiles the display core (Rust + NDK C++) for arm64-v8a."
    cargoEnvironment()
    val hostTag = if (System.getProperty("os.name").lowercase().contains("mac")) "darwin-x86_64" else "linux-x86_64"
    val api = libs.versions.minSdk.get()
    inputs.dir(rustDir.dir("src"))
    inputs.dir(rustDir.dir("protocols"))
    inputs.dir(rustDir.dir("assets"))
    inputs.dir(cppDir)
    inputs.files(rustDir.file("Cargo.toml"), rustDir.file("Cargo.lock"), rustDir.file("build.rs"))
    outputs.file(rustDir.file("target/$rustTarget/release/libsvbox_display.so"))
    doFirst {
        val bin = File(android.ndkDirectory, "toolchains/llvm/prebuilt/$hostTag/bin")
        val clang = File(bin, "aarch64-linux-android$api-clang")
        check(clang.exists()) { "NDK compiler not found: $clang" }
        environment("CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER", clang.path)
        // Used by the `cc` crate for display-core/cpp.
        environment("CC_aarch64_linux_android", clang.path)
        environment("CXX_aarch64_linux_android", File(bin, "aarch64-linux-android$api-clang++").path)
        environment("AR_aarch64_linux_android", File(bin, "llvm-ar").path)
    }
    commandLine(cargoBin, "build", "--release", "--locked", "--target", rustTarget)
}

val packageRustDisplay by tasks.registering(Copy::class) {
    group = "rust"
    description = "Stages libsvbox_display.so for packaging."
    from(cargoBuildArm64.map { rustDir.file("target/$rustTarget/release/libsvbox_display.so") })
    into(rustJniLibs.map { it.dir("arm64-v8a") })
}

val cargoTest by tasks.registering(Exec::class) {
    group = "verification"
    description = "Runs the display core's unit tests on the host."
    cargoEnvironment()
    inputs.dir(rustDir.dir("src"))
    inputs.files(rustDir.file("Cargo.toml"), rustDir.file("Cargo.lock"))
    outputs.upToDateWhen { false }
    commandLine(cargoBin, "test", "--locked")
}

android {
    namespace = "com.spatialvbox.display"
    compileSdk = libs.versions.compileSdk.get().toInt()
    ndkVersion = libs.versions.ndk.get()

    defaultConfig {
        minSdk = libs.versions.minSdk.get().toInt()
        ndk { abiFilters.add("arm64-v8a") }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_11
        targetCompatibility = JavaVersion.VERSION_11
    }
    kotlinOptions {
        jvmTarget = "11"
    }
    sourceSets["main"].jniLibs.srcDir(rustJniLibs)
}

// Every variant packages the display core, and the Kotlin unit-test task also runs `cargo test`.
tasks.named("preBuild") { dependsOn(packageRustDisplay) }
tasks.matching { it.name == "testDebugUnitTest" }.configureEach { dependsOn(cargoTest) }

dependencies {
    testImplementation(libs.junit)
}
