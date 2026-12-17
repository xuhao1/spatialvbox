# SpatialVBox

面向 **PICO Space Pro（PICO OS 6 / Android 16）** 的独立空间计算机原型项目：结合原生 1080p 空间桌面、无头 SSH Vibe Coding（支持 T3 / Orca 接入）、笔记本级熄屏休眠策略与面向未来 AVF / Windows on ARM 的跨操作系统演进底座。

## 在头显上运行 Windows 版《赛博朋克 2077》

游戏在头显本地运行。FEX 将 x86-64 指令转译到 ARM64，Wine 提供 Windows 兼容环境，VKD3D-Proton 将 Direct3D 12 调用转换为 Vulkan，Mesa Turnip 驱动 Adreno GPU。

- [游戏安装与启动指南](tools/stage4/cyberpunk2077/README.md) · [快速上手](docs/site/guide/quickstart.md) · [架构说明](docs/site/reference/architecture.md)
- 仓库不含游戏本体、账号或存档。请使用自己拥有的游戏副本。当前版本是实验原型，性能和兼容性取决于固件、游戏版本与设备温度。
- 运行设备脚本前，用 `adb devices` 查询序列号，将 `STAGE0_SERIAL` 和 `STAGE1_SERIAL` 设为该值。接受位置参数的脚本请显式传入序列号。

## 本地构建文档站

```bash
cd docs/site && npm install && npm run build
```

## 构建与真机运行（阶段 2 基线）

工程为多模块 Gradle 项目：`app-shell/`（PICO Spatial SDK 6.3.4 主壳：控制面板 + 阶段 0 诊断页）、`runtime-core/`（常驻 `:core` 进程：Rust 核心 + 薄 Kotlin 胶水，含 L0 OpenSSH / proot）、`display-core/`（原生显示核心：Rust 核心 + 必要 NDK C++，把 Linux 桌面单次 Blit 进 `Surface`）、`guest-agent/`（跨平台 Rust GuestAgent：Linux ARM64 与 Windows ARM64）、`app-functions/`（Android 16 App Functions 服务与元数据）。

```bash
export JAVA_HOME="/Applications/Android Studio.app/Contents/jbr/Contents/Home"
rustup target add aarch64-linux-android      # 一次性
tools/stage0/fetch-l0-binaries.sh            # proot 等 L0 二进制（按 SHA256 固定，不入库）
tools/stage1/fetch-l0-binaries.sh            # OpenSSH / BusyBox 及依赖库（按 SHA256 固定，不入库）
./gradlew assembleDebug testDebugUnitTest    # 交叉编译 Rust 核心并打包，同时跑 cargo test 与 Kotlin 单测
pico-cli app install app-shell/build/outputs/apk/debug/app-shell-debug.apk --replace --device <serial>
pico-cli app launch com.spatialvbox.app --device <serial>
```

首次启动会从 `tools/stage0/push-rootfs.sh` 推送的压缩包安装 Ubuntu 24.04 ARM64 客体。在控制面板 SSH 页粘贴公钥后，电脑端执行 `adb forward tcp:8022 tcp:8022`，即可 `ssh -p 8022 dev@127.0.0.1`（`rescue@` 为 L0 救援 shell）。

### 原生桌面与 GPU（阶段 2）

客体里的桌面与 GPU 组件一次性安装（经 SSH 入口，均按固定版本 / SHA256）：

```bash
tools/stage2/build-turnip-guest.sh            # 用 Docker 为客体（glibc）构建 Mesa Turnip（KGSL），与阶段 0 同一提交
tools/stage2/provision-guest.sh <私钥>         # Xvfb、XFCE4、Mesa（Zink / llvmpipe）、vulkan-tools、glmark2、Turnip、svbox-scanout
tools/stage2/install-code-server.sh <私钥>     # code-server 4.146.0
```

之后在控制面板 **Desktop** 页点 “Start desktop” 和 “Open desktop window”，即可在空间窗口里使用 1080p XFCE4 桌面；窗口顶部的 “Close Desktop (Keep Headless)” 只拔掉显示输出，Linux、桌面程序与 SSH 继续运行。同一页可切换 1080p / 2K / 4K、显示后端（RenderTexture / SurfaceView）、GPU 档位（L1–L4），并一键在系统浏览器里打开 code-server。

## 许可

SpatialVBox 原创代码采用 [MIT 许可](LICENSE)。第三方代码、补丁涉及的上游源码、SDK、工具及游戏素材适用各自的许可。
