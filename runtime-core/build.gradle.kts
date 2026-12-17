plugins {
    alias(libs.plugins.android.library)
    alias(libs.plugins.kotlin.android)
}

// The runtime core is a Rust crate (runtime-core/rust). It is cross-compiled here into one
// executable that is packaged as lib/arm64-v8a/libspatialvbox_core.so, because nativeLibraryDir
// is the only place an app may execve() from. Kotlin in this module is only Android glue.
val rustDir = layout.projectDirectory.dir("rust")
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
    description = "Cross-compiles the Rust runtime core for arm64-v8a (release profile)."
    cargoEnvironment()
    val hostTag = if (System.getProperty("os.name").lowercase().contains("mac")) "darwin-x86_64" else "linux-x86_64"
    val api = libs.versions.minSdk.get()
    inputs.dir(rustDir.dir("src"))
    // The wire protocol of the GuestAgent is compiled into the core.
    inputs.dir(rootProject.layout.projectDirectory.dir("guest-agent/src"))
    inputs.files(rustDir.file("Cargo.toml"), rustDir.file("Cargo.lock"))
    outputs.file(rustDir.file("target/$rustTarget/release/spatialvbox-core"))
    doFirst {
        val linker = File(android.ndkDirectory, "toolchains/llvm/prebuilt/$hostTag/bin/aarch64-linux-android$api-clang")
        check(linker.exists()) { "NDK linker not found: $linker" }
        environment("CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER", linker.path)
    }
    commandLine(cargoBin, "build", "--release", "--locked", "--target", rustTarget)
}

val packageRustCore by tasks.registering(Copy::class) {
    group = "rust"
    description = "Stages the Rust core under a lib*.so name so the installer extracts it."
    from(cargoBuildArm64.map { rustDir.file("target/$rustTarget/release/spatialvbox-core") })
    into(rustJniLibs.map { it.dir("arm64-v8a") })
    rename { "libspatialvbox_core.so" }
}

val cargoTest by tasks.registering(Exec::class) {
    group = "verification"
    description = "Runs the Rust core's unit tests on the host."
    cargoEnvironment()
    inputs.dir(rustDir.dir("src"))
    inputs.files(rustDir.file("Cargo.toml"), rustDir.file("Cargo.lock"))
    outputs.upToDateWhen { false }
    commandLine(cargoBin, "test", "--locked")
}

// The GuestAgent (guest-agent/, Rust) is a guest program: a static Linux ARM64 executable. It is
// packaged like the other native tools, as lib*.so, and the core copies it into the guest. The
// same crate also builds for Windows ARM64 (tools/stage3/build-guest-agent.sh windows).
val agentDir = rootProject.layout.projectDirectory.dir("guest-agent")
val agentTarget = "aarch64-unknown-linux-musl"

val cargoBuildGuestAgent by tasks.registering(Exec::class) {
    group = "rust"
    description = "Builds the GuestAgent for Linux ARM64 (static, musl)."
    workingDir = agentDir.asFile
    environment("PATH", "${File(cargoHome, "bin")}${File.pathSeparator}${System.getenv("PATH")}")
    inputs.dir(agentDir.dir("src"))
    inputs.files(agentDir.file("Cargo.toml"), agentDir.file("Cargo.lock"))
    outputs.file(agentDir.file("target/$agentTarget/release/svbox-guest-agent"))
    commandLine(rootProject.layout.projectDirectory.file("tools/stage3/build-guest-agent.sh").asFile.path, "linux")
}

val packageGuestAgent by tasks.registering(Copy::class) {
    group = "rust"
    description = "Stages the GuestAgent under a lib*.so name so the installer extracts it."
    from(cargoBuildGuestAgent.map { agentDir.file("target/$agentTarget/release/svbox-guest-agent") })
    into(rustJniLibs.map { it.dir("arm64-v8a") })
    rename { "libsvbox_guest_agent.so" }
}

val cargoTestGuestAgent by tasks.registering(Exec::class) {
    group = "verification"
    description = "Runs the GuestAgent's unit tests on the host."
    workingDir = agentDir.asFile
    environment("PATH", "${File(cargoHome, "bin")}${File.pathSeparator}${System.getenv("PATH")}")
    inputs.dir(agentDir.dir("src"))
    outputs.upToDateWhen { false }
    commandLine(cargoBin, "test", "--locked")
}

android {
    namespace = "com.spatialvbox.runtime"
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
    buildFeatures {
        aidl = true
    }
    sourceSets["main"].jniLibs.srcDir(rustJniLibs)
}

// Every variant packages the Rust core, and the Kotlin unit-test task also runs `cargo test`.
tasks.named("preBuild") { dependsOn(packageRustCore, packageGuestAgent) }
tasks.matching { it.name == "testDebugUnitTest" }.configureEach { dependsOn(cargoTest, cargoTestGuestAgent) }

dependencies {
    // The display core runs inside the `:core` process next to the daemon's Android glue.
    api(project(":display-core"))
    implementation(libs.androidx.core.ktx)
    testImplementation(libs.junit)
}
