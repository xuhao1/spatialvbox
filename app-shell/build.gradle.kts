plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.compose.compiler)
}

android {
    namespace = "com.spatialvbox.app"
    compileSdk = libs.versions.compileSdk.get().toInt()
    ndkVersion = libs.versions.ndk.get()

    defaultConfig {
        applicationId = "com.spatialvbox.app"
        minSdk = libs.versions.minSdk.get().toInt()
        targetSdk = libs.versions.targetSdk.get().toInt()
        versionCode = 5
        versionName = "0.1.0-stage4"

        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        ndk { abiFilters.add("arm64-v8a") }
        externalNativeBuild {
            cmake {
                arguments += listOf("-DANDROID_STL=c++_static")
                cppFlags += listOf("-std=c++17", "-fno-exceptions", "-fno-rtti")
            }
        }
    }

    externalNativeBuild {
        cmake {
            path = file("src/main/cpp/CMakeLists.txt")
            version = libs.versions.cmake.get()
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_11
        targetCompatibility = JavaVersion.VERSION_11
    }
    kotlinOptions {
        jvmTarget = "11"
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    packaging {
        jniLibs {
            // L0 native tools (proot, proot-loader, ...) are shipped as lib*.so and executed from
            // nativeLibraryDir, so the APK must extract them to disk (extractNativeLibs=true).
            useLegacyPackaging = true
            // Executables disguised as lib*.so must be packaged byte-for-byte.
            keepDebugSymbols += listOf("**/libproot.so", "**/libproot-loader.so", "**/libstage0exec.so")
            // Optional Mesa Turnip ICD built by tools/stage0/build-turnip.sh; already stripped.
            keepDebugSymbols += "**/libvulkan_freedreno.so"
            // Stage 1 L0 tools from :runtime-core (OpenSSH, busybox and their libraries, fetched by
            // tools/stage1/fetch-l0-binaries.sh) and the Rust core: executables and rewritten ELF
            // images that must reach the device unmodified.
            keepDebugSymbols += listOf("**/libsshd*.so", "**/libssh-keygen.so", "**/libsftp-server.so", "**/libbusybox*.so", "**/libspatialvbox_core.so")
            keepDebugSymbols += listOf("**/libcrypto_3.so", "**/libssl_3.so", "**/libz_1.so", "**/libldns.so", "**/libtermux-auth.so")
            keepDebugSymbols += listOf("**/lib*krb5*.so", "**/libk5crypto_3.so", "**/libcom_err_3.so", "**/libresolv_wrapper.so")
            keepDebugSymbols += listOf("**/libandroid-*.so", "**/libpcre2-8.so")
            // Stage 2 display core from :display-core (Rust + NDK C++), already stripped by cargo.
            keepDebugSymbols += "**/libsvbox_display.so"
            // Stage 3 GuestAgent: a static Linux executable for the guest, packaged byte-for-byte.
            keepDebugSymbols += "**/libsvbox_guest_agent.so"
        }
    }
}

dependencies {
    implementation(project(":runtime-core"))
    implementation(project(":display-core"))
    implementation(project(":app-functions"))

    implementation(libs.androidx.core.ktx)
    implementation(platform(libs.spatial.bom))
    implementation(libs.spatial.core)
    implementation(libs.spatial.tracking)
    implementation(libs.spatial.ui.platform)
    implementation(libs.spatial.ui.foundation)
    implementation(libs.spatial.ui.design)
    implementation(libs.androidx.annotation)
    implementation(libs.androidx.appcompat)
    testImplementation(libs.junit)
    // android.jar only ships org.json stubs; the snapshot parser tests need the real classes.
    testImplementation(libs.json)
    androidTestImplementation(libs.androidx.junit)
    androidTestImplementation(libs.androidx.espresso.core)
}

// The Spatial SDK ships its own Compose UI runtime; the AndroidX artifacts must not be on the classpath.
configurations.all {
    resolutionStrategy {
        exclude("androidx.compose.ui", "ui")
        exclude("androidx.compose.ui", "ui-graphics")
        exclude("androidx.compose.ui", "ui-text")
        exclude("androidx.compose.foundation", "foundation")
    }
}
