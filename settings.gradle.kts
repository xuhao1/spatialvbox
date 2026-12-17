pluginManagement {
    repositories {
        google {
            content {
                includeGroupByRegex("com\\.android.*")
                includeGroupByRegex("com\\.google.*")
                includeGroupByRegex("androidx.*")
            }
        }
        mavenCentral()
        gradlePluginPortal()
        maven {
            url = uri("https://artifact.bytedance.com/repository/Volcengine")
            name = "Volcengine"
        }
    }
}
dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
        maven {
            url = uri("https://artifact.bytedance.com/repository/Volcengine")
            name = "Volcengine"
        }
    }
}

rootProject.name = "SpatialVBox"

// Module map (see docs/site/reference/architecture.md, "模块目录规划"):
//   :app-shell     Kotlin + PICO Spatial SDK 6.3.4 UI shell (WindowContainer / Stage / Compose panel / input).
//   :runtime-core  Resident `:core` process: Supervisor, power state machine, PortGate, NetManager, ExecBackend.
//   :display-core  Native display/compositor core that submits frames to an android.view.Surface.
//   guest-agent/   Rust crate (Linux ARM64 + Windows ARM64). Not a Gradle module; built with Cargo from Stage 3.
include(":app-shell")
include(":runtime-core")
include(":display-core")
// :app-functions  Android 16 App Functions service and metadata (compiled against API 36.1).
include(":app-functions")
