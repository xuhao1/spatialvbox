---
translationKey: reference/architecture
sourceRevision: 1
---

# SpatialVBox 系统架构与设计

本页定义 **SpatialVBox**（面向 PICO Space Pro 的独立空间计算机原型）的系统边界、实机基线数据、双进程底座、原生零拷贝图形管线、电源状态机、网络隔离与面向未来虚拟化（AVF / Windows on ARM）的跨操作系统接缝。

## 概述与设计边界 {#overview}

SpatialVBox 的目标是在不依赖外接电脑的前提下，把 **PICO Space Pro（`PUI 6.3.1` / Android 16）** 变成一台真正可用的独立空间计算机：

- **职责范围**：
  - 提供桌面级图形操作体验（默认单虚拟屏 **1080p / `1920×1080`**，可选 2K / 4K 档位，支持蓝牙键鼠与空间窗口缩放）。
  - 提供常驻无头 SSH 开发模式，在关闭/隐藏桌面窗口后，允许 Mac/外部设备上的本地 Vibe Coding 客户端（如 T3 前端、Orca、VS Code Remote-SSH）稳定连入。
  - 提供笔记本级电源策略：默认摘机跟随系统熄屏时间自动休眠省电、戴上快速恢复；支持按需切换或插电自动开启远程开发防休眠。
  - 提供模拟器级网络模式管理（参考 WSL 2 模型）：提供 **`Mirrored`（镜像）**、**`NAT`（隔离转发）**、**`Mesh`（跨网虚拟专网）** 三种核心网络模式与 **`None`（离线沙箱）** 模式，配独立的 DNS 同步、自定义代理档位与 USB 调试桥开关。
  - 抽象跨操作系统执行与显示接缝，使未来官方开放 Android 16 AVF Non-Protected/Custom VM 后，可平滑接入完整 Linux VM 乃至 **Windows on ARM** 等通用 UEFI ARM64 操作系统。
  - 提供**阶段 4 终极压力与高流量验证栈**：以与 Valve ARM64 路线同构的 `Ubuntu ARM64 + FEX-Emu + Steam Big Picture（类 SteamOS 界面）+ Proton / VKD3D-Proton`，在 PICO Space Pro 本地独立脱机运行《赛博朋克 2077》，作为整套空间图形、GPU 加速、输入与内存工程的终极实机验收标杆。
- **非目标与硬边界**：
  - 不依赖 Bootloader 解锁、Root 或绕过设备安全验签（实机为 `ro.boot.flash.locked=1`、`verifiedbootstate=green`、`SELinux=Enforcing`）。
  - 现阶段 PRoot 底座不支持 `systemd`、Docker/Podman 或内核命名空间隔离；这些能力在未来接入 AVF 硬件虚拟化后端时按能力声明自动解锁。
  - 过程排期、任务拆解与验收记录统一维护在飞书过程管理体系，不写入本技术文档正文。

## 实机硬件与运行时基线

以下基线数据在物理真机 **PICO Space Pro（`B3110 / swan`，`PUI 6.3.1-202612040221-RELEASE-user-swan-b19307`）** 上实测取得，是本架构全部容量预算与选型的依据：

| 观测项 | 实测基线 | 架构设计含义 |
| :--- | :--- | :--- |
| 内核与页大小 | `Linux 6.12.58-android16-6-maybe-dirty-4k`，`PAGESIZE=4096` | 4KB 标准页；内核已启用 `SECCOMP_FILTER`、`SYNC_FILE`、`DMABUF_HEAPS`、`ANDROID_BINDER_IPC` |
| SoC 与 GPU | `ro.board.platform=canoe`（6×3.63 GHz + 2×4.61 GHz Oryon）；**`Adreno840v2`**；厂商 **Vulkan 1.4.0** | `/dev/kgsl-3d0` 为标准 `gpu_device`（`0666`），应用可访问；`/dev/dri/*` 归属 `mdss_mdp` 仅管显示，客体无 DRM/GBM 3D 节点 |
| 显示模式 | 当前 `4160×2176 @ 90Hz`（`density 320`）；另支持 `8320×2176 @ 72–90Hz`、`7104×3840 @ 72Hz` | Spatial 验收帧率目标 **85–90 FPS**；默认单虚拟屏定为 **1080p（`1920×1080`）**，按需切换 2K/4K |
| 内存与显存 | 总 RAM **15.04 GiB**，空闲 `MemAvailable` 约 **3.0 GB**（另缓存 4.37 GB）；系统常驻 GPU 显存 **3.82 GB**（`spatial.runtime` 2.63 GB + `openxr_runtime` 1.60 GB）；可用 UFS **386 GB / 448 GB** | Linux 稳态 RSS 预算严控在 **3–5 GB** 并内置看门狗；全局桌面纹理显存设软上限 **200 MB** |
| CPUset 拓扑 | `background` / `bg_3rd_app`: `0-1`；`foreground`: `0-3`；`top-app`: `0-5`；`vrforeground` / `tracking` / `camera-daemon`: `6-7` | `:core` 必须以 `ForegroundService` 运行才能拿到 4×3.63 GHz 核心（避免被压在 2 核），且与 6–7 号 XR 追踪核物理隔离 |
| 休眠与功耗 | 摘机触发 `lid_switch`，实测内核深睡 10.4 小时；功耗：佩戴 **3507 mAh/h**、息屏保活 **165.9 mAh/h**、深度休眠 **7.2 mAh/h**；`wifi_sleep_policy=2` | 释放 WakeLock 可实现笔记本级深睡（7.2 mAh/h）；远程开发防休眠功耗仅为佩戴的 1/21；`Asleep` 态下 `wlan0` 仍可通信 |
| 幻影进程上限 | `max_phantom_processes=null`（生效值 **32**） | 桌面与开发工具链极易超限被 `SIGKILL`，首次初始化必须放宽 |
| 第三方 VPN 共存观测（实机以 ClashMi 为例） | 实机当前运行的 `tun0` VPN 默认接管全机 `Uids={0-99999}`（`bypassable=false`），导致同网段 Mac→头显入站走非对称路由而丢包；显式走 `wlan0` 延迟约 `20.4 ms` | 架构不绑定特定代理软件，网络层按**通用无 VPN / 第三方 VPN 共存**设计：原生提供 USB 隧道、局域网 mDNS、用户态跨网隧道与通用自定义代理档位 |

## 总体架构与数据流 {#dataflow}

### 应用形态与统一 `Surface` 接缝

PICO OS 6 上所有图形前端统一收敛到标准 **`android.view.Surface`** 输出接缝，确保底层渲染与运行时核心完全独立于前端形态：

- **主壳（Kotlin Spatial App，SDK 6.3.4，`minSdk 35`）**：控制面板使用默认 `Planar WindowContainer`（Compose 高清 UI）；桌面窗口使用非默认 `Planar WindowContainer`（`materialbackground=0`）；沉浸曲面多屏使用 `Full Space Stage`。
- **清晰度 A/B 与备选前端**：真机对比 `SurfaceRenderTexture`（`VideoComponent`）与 `SpatialLaunchActivity` 混合 `SurfaceView` 的 1080p 文本锐度；若两者在舒适视角下均不满足 12–13px 等宽字体长时阅读要求，则启用薄前端 **OpenXR External Surface 合成层**（仅替换 UI 壳，核心零改动）。
- **零成本 Web 补充面**：Linux 内启动 `code-server`，通过 `pico-cli url launch` 以 PICO 系统浏览器 WebApp 打开，直接获得系统原生矢量字体清晰度。

### 双进程与可插拔跨 OS 底座

```mermaid
flowchart TB
    subgraph UI["UI 进程 (Kotlin · PICO Spatial SDK 6.3.4 · 可随时回收)"]
        Panel["ControlPanel (Planar Compose: 网络 / SSH / 电源 / 监控)"]
        Win["DesktopWindow (Planar / Full Space Stage)"]
        Sink["Surface 承载层 (SurfaceRenderTexture / SurfaceView / 条件性 OpenXR)"]
        Input["归一化输入 (蓝牙键鼠扫描码 / 指针 / 眼手 / IME)"]
        Win --> Sink
    end

    subgraph CORE[":core 常驻进程 (ForegroundService specialUse · Rust/NDK)"]
        Sup["Supervisor (电源状态机 · 看门狗 · RAM 限流 · AVF 观察器)"]
        Disp["DisplayCore (统一输出 Output -> Surface)"]
        WinComp["窗口合成管线 (X11 -> Wayland)"]
        Scanout["整屏扫描管线 ScanoutSink (面向 Windows on ARM / UEFI VM)"]
        Ssh["SSH 入口 (HostExec / PortForward 双模式)"]
        Net["NetManager + PortGate (Mirrored / NAT / Mesh / None · DNS/代理/USB桥)"]
        Exec["ExecBackend 统一接口"]

        Disp --> WinComp
        Disp --> Scanout
    end

    subgraph BACKENDS["可插拔执行地板"]
        B1["ProotBackend (L0 jniLibs + L1 Ubuntu ARM64)"]
        B2["WineContainerBackend (可选过渡: ARM64EC + FEX/Box64)"]
        B3["QemuTcgBackend (VM 与 Windows on ARM 接缝演练)"]
        B4["AvfVmBackend (未来 AVF Linux / Windows on ARM VM)"]
    end

    UI <== "AIDL / Binder (Surface + 无锁输入队列 + 控制 RPC)" ==> CORE
    CORE --> Exec
    Exec --> B1
    Exec --> B2
    Exec --> B3
    Exec --> B4
```

核心隔离不变量：

- **UI 生命周期与计算隔离**：通过应用内「隐藏/关闭桌面」按钮进入无头态（`DisplayCore` 停止帧提交，GPU 占用归零，阶段 1 已实测杀 UI 进程后 `:core` 与 SSH 零中断）；重新开窗相当于显示器热插拔，桌面与开发进程不断线。需注意 PICO OS 实机行为：由系统层发起关闭最后窗口（`killProcessIfLast [true]`）会强制停止整个应用包，故无头切出统一经应用内隐藏按钮或最小化操作。
- **合规绕过 `targetSdk ≥ 29` W^X 限制（阶段 0 已实机验证通过）**：Spatial SDK 要求 `minSdk 35`，实机验证 PUI 6.3.1 SELinux 禁止直接 `execve` 应用数据目录文件，但放行 `nativeLibraryDir`（`extractNativeLibs=true`）下的 L0 二进制执行及应用数据目录文件的 `mmap(PROT_EXEC)` 装载（Ubuntu 24.04.5 glibc 2.39 已实机跑通），**无需拆出低 `targetSdk` 伴生 APK**（仅保留为极端 ROM 收紧时的文档备选）。同时强制使用规范路径 `/data/data/<包名>/...`（`canonicalFile`）作为 rootfs 与 `PROOT_L2S_DIR` 根目录，规避 `/data/user/0` 符号链接导致 proot 硬链接解析失败。

### 原生零拷贝图形与四级 GPU 加速管线

```mermaid
flowchart LR
    subgraph LinuxPath["Linux 路径 (PRoot / 未来 AVF Linux)"]
        LApp["Linux 应用 (Vulkan / GL->Zink)"] --> LDrv["Turnip(KGSL) / Wrapper / Venus / llvmpipe"]
        LDrv --> LAHB["宿主分配线性 AHardwareBuffer + sync_file"]
        LAHB --> LComp["DisplayCore (先 X11 DRI3 -> 后 Wayland 合成器)"]
    end

    subgraph WinPath["Windows on ARM / 通用 UEFI VM 路径"]
        WApp["Windows 11 ARM64 (DWM / D3D)"] --> WDrv["UEFI GOP / virtio-gpu (Scanout / gfxstream)"]
        WDrv --> WScan["DisplayCore: ScanoutSink (整屏帧 + 硬件光标 + EDID)"]
    end

    LComp --> Blit["厂商 Adreno 840 EGL 单次 Blit (damage 驱动)"]
    WScan --> Blit
    Blit --> Surf["Android Surface (BufferQueue · sRGB Full Range)"]
    Surf --> PICO["PICO SpatialRuntime / OpenXR Compositor -> 90Hz 上屏"]
```

- **内存分配与同步方向（阶段 0 已实机验证）**：Android 无公开 API 允许客体分配 dma-buf 给宿主厂商驱动导入，且无显式传 stride 参数；因此由**宿主调用 `AHardwareBuffer_allocate` 带 CPU 读写用途位分配线性缓冲并校验 stride（实机 `1920×1080` 下 stride = `1920 px`）**，经私有目录 Unix Socket（权限 `0700`）传递 fd，并以 `sync_file`（`kgsl-timeline-kgsl-3d0_*`）显式同步。因客体 Turnip 的 Android 构建拿不到厂商 gralloc 布局信息，**客体 Turnip 与宿主间须以显式线性布局 dma-buf（`VK_EXT_image_drm_format_modifier` LINEAR）共享缓冲**，并建立驱动读回与宿主读回一致的自动检查。
- **Adreno 840v2 四级 GPU 加速梯子（阶段 0 裁决：从 L1 起步，L2 保底）**（OpenGL 一律由 Zink 压到 Vulkan）：
  1. **L1（首选起步）**：上游 `Mesa Turnip (A8xx KGSL)` + `Zink`（阶段 0 已在 `targetSdk 35` 沙箱实测通过，枚举 `Vulkan 1.4.368` / 175 扩展，VKD3D-Proton 参考清单 0 缺项，直通 `/dev/kgsl-3d0`，支持按需切换 `TU_DEBUG=sysmem`）。
  2. **L2（实用回退）**：Vulkan Wrapper 层转发至实机已验证的厂商 Vulkan `1.4.295` 驱动（185 扩展，宿主线性 AHB + `sync_file` 读回全通，片元密集负载快于早期 Turnip）。
  3. **L3（VM 同构）**：`Venus` / `gfxstream` 序列化至宿主渲染服务，与未来 AVF `virtio-gpu` 同协议族。
  4. **L4（保底）**：`llvmpipe` 纯 CPU 软渲。
- **显示服务器演进**：首版采用嵌入式 X11（Termux:X11 DRI3 路线）快速点亮 1080p XFCE4 桌面；进阶阶段在 `:core` 内嵌 Wayland 合成器（Rust + Smithay，X11 走 Xwayland），实现每个 Linux 顶层窗口对应独立 PICO 空间窗口与分数缩放。

### 三档智能电源状态机（摘机随熄屏休眠 + 无头远程开发）

```mermaid
stateDiagram-v2
    [*] --> ActiveDesktop: 佩戴亮屏 + 打开桌面窗口
    ActiveDesktop --> HeadlessRunning: 关闭桌面窗口 (亮屏) / 防休眠模式息屏
    ActiveDesktop --> GraceTimer: 收到 ACTION_SCREEN_OFF (摘机达到系统熄屏时间)
    GraceTimer --> ActiveDesktop: 15s 缓冲内重新亮屏
    GraceTimer --> LaptopSleep: 标准模式 且 无活跃 SSH
    GraceTimer --> HeadlessRunning: 远程防休眠模式 / 插电自动保活 / 活跃 SSH 延迟
    HeadlessRunning --> LaptopSleep: 活跃 SSH 断开满 5 分钟 / 未插电电量低于 20%
    LaptopSleep --> ActiveDesktop: 收到 ACTION_SCREEN_ON (SIGCONT / Resume vCPU)
```

- **笔记本休眠模式（默认）**：监听 `Intent.ACTION_SCREEN_OFF` 并配套不依赖广播的高优先信号（`DisplayManager.DisplayListener` + `PowerManager.isInteractive` 轮询；阶段 1 实测 `DisplayListener` 比广播早 54–272 ms 触发，可完全兜底 PUI 6.3.1 可能出现的 `INFINITE_DEFER` 广播推迟），经 15 秒防抖后停止合成、触发 `GuestAgent` 落盘 `sync`、按**先跟踪者（`proot`）后被跟踪者**的顺序发送 `SIGSTOP` 冻结客体进程组（未来 VM 改为 ACPI S3 / Pause vCPU）并释放 WakeLock，使头显进入实测 **7.2 mAh/h** 深度休眠；重新亮屏发 `SIGCONT`，阶段 1 真机实测 **4.9–17.5 ms** 恢复全部桌面现场。
- **远程开发防休眠模式（支持插电自动开启）**：摘机后切入纯无头态（GPU 占 0%），保持 `ForegroundService (specialUse)`（不使用 Android 15 起限 6 小时的 `dataSync`）+ `PARTIAL_WAKE_LOCK` + `WifiLock` + 电池白名单，实测息屏保活功耗约 **165.9 mAh/h**；未插电电量低于 20% 自动降级回休眠模式。
- **活跃 SSH 智能延后**：标准模式下若熄屏瞬间检测到活跃外部 SSH 会话（如 T3/Orca 正在编译），延后休眠至会话断开 5 分钟后再睡。

## 关键参数、显存预算与跨 OS 契约

### 显存与内存预算（对齐 PICO SDK 6.3.4 `pitfalls/`）

| 虚拟屏档位 | 单缓冲（RGBA8） | 三缓冲合计 | 定位与红线约束 |
| :--- | :--- | :--- | :--- |
| **`1920×1080`（1080p）** | 约 8 MB | **约 24 MB** | **默认单虚拟屏推荐**（与 `SurfaceRenderTexture` 默认值一致，极省显存） |
| `2560×1440`（2K） | 约 15 MB | 约 44 MB | 可选高分生产力档 |
| `3840×2160`（4K） | 约 33 MB | 约 100 MB | 单屏高分上限（全局桌面总显存软上限 **200 MB**，远低于单纹理 256 MB 硬上限） |

针对 SDK 6.3.4 官方 `experience/pitfalls/` 的强制约束：

- **渲染目标与材质（`PERF-K071`）**：桌面窗口关闭磨砂玻璃（`materialbackground=0`），禁用动态光、阴影与全屏后处理；`VideoMaterial` 使用 `BlendingMode.OPAQUE`。
- **防主线程阻塞（`PERF-K011` / `PERF-K010` / `PERF-K062`）**：像素只走 `BufferQueue`，输入事件经无锁队列异步送 `:core`，控制面板 HUD 刷新限频不超过 1–2 Hz；桌面屏幕实体数量恒定，资源 `toGlobal()` 后关窗必显式 `close()`。
- **视角清晰度与色域**：按 `LocalPhysicalLengthConverter.dpToLength()` 算窗口张角匹配目标 PPD，禁止外部无 mipmap 纹理被缩小采样；显式调用 `ANativeWindow_setBuffersDataSpace` 设定 sRGB Full Range（`SurfaceView` 路径须显式调用 `setFormat(PixelFormat.RGBA_8888)`，规避其默认 `RGB_565` 导致灰阶色带）；客体 GPU 上下文设为低优先级并配 UI 进程独立硬件光标实体防拖尾与晕动。

### 模拟器级网络模式与安全契约（参考 WSL 2 模型）

对标 **WSL 2** 的 `networkingMode`（`mirrored` / `nat` / `virtioproxy` / `none`）设计 **3 种核心体验模式 + 1 种离线模式**，在当前 PRoot 与未来 AVF / Windows on ARM 虚拟机之间保持完全一致的用户心智与配置语义：

| 网络模式 | 对标概念 | 用户体验 | 现阶段（PRoot）实现 | 未来（AVF / WoA 虚拟机）实现 |
| :--- | :--- | :--- | :--- | :--- |
| **`Mirrored`（默认）** | WSL 2 `mirrored` | 与头显共享同一张网卡和 `localhost`：开箱直出上网、头显浏览器直访 `127.0.0.1`、局域网经 mDNS（`_ssh._tcp`）直连头显 IP | 共用宿主网络栈 + `NetManager` 同步 DNS + `PortGate` 管入站放行 | 宿主 `PortGate` + `localhostForwarding` + 接口与 DNS 镜像同步 |
| **`NAT`** | WSL 2 `nat` / `virtioproxy`（`gvproxy`/`slirp`） | 经典虚拟机隔离网络：外部默认完全不可直连，仅白名单勾选端口（如 `8022` SSH、`3000` Web）经映射暴露；适合公共 Wi-Fi 与多实例隔离 | 应用层隔离（Guest 服务仅绑 `127.0.0.1`，拒绝外部入站，仅经 `PortGate` 逐端口白名单转发） | 标准 `virtio-net` + 用户态 `gvproxy`/`slirp`（免 Root、不占 `VpnService`，Linux 与 WoA 原生通吃） |
| **`Mesh`** | 跨网虚拟局域网（替代废弃的 L2 `Bridged`） | 为虚拟电脑分配专属固定 IP（如 `100.x.y.z`）：切 Wi-Fi 或出门不变 IP、不依赖路由器、不抢 Android 唯一 VPN 槽位 | Guest 内用户态 `tailscaled --tun=userspace-networking` | Guest 内原生 Tailscale / WireGuard（VM 真内核 TUN）或宿主隧道转发 |
| **`None`** | WSL 2 `none` | 完全断网的离线沙箱：仅保留本地空间图形操作（可选仅放行 USB `adb forward`），适合离线运行未知代码或省电 | 关闭所有对外监听，仅保留私有 Unix Socket 显示与控制 | 卸载 `virtio-net`，仅保留 `vsock` + `virtio-gpu` + `virtio-input` |

> **为什么不提供纯 L2 `Bridged` 桥接**：无 Root Android 应用无权操作 `wlan0` 网桥或 `macvlan`，且 Wi-Fi 802.11 协议对单客户端多 MAC 桥接天然不兼容（WSL 2 官方亦已将 `bridged` 标为弃用）。其“局域网直连 + 独立固定 IP”诉求由 **`Mirrored`** 与 **`Mesh`** 组合覆盖。

与网络模式解耦的 **3 个正交开关**（对标 WSL 2 的 `dnsTunneling`、`autoProxy`、`localhostForwarding`）：

- **`dnsSync`（DNS 自动同步）**：监听 `ConnectivityManager.NetworkCallback`，动态把当前网络 `LinkProperties` 的有效上游 DNS 写入 Guest，切 Wi-Fi 不断网。
- **`autoProxy`（通用代理配置档）**：提供 `关闭（直连）` 与 `自定义 HTTP/SOCKS 代理地址`（自动生成局域网与私网 `NO_PROXY`），不绑定任何特定代理软件；若头显同时运行了占用全机 `VpnService` 的第三方 VPN（如实机测到的 ClashMi），只需在 VPN 客户端侧为本应用开启分应用旁路并填入本地代理端口即可和平共存。
- **`usbBridge`（USB 直连桥）**：插 USB-C 线时一键映射 `8022` 与常用开发端口（`adb forward`），实测延迟 0.6–2.3 ms，完全独立于无线网络与 VPN 状态。

**无 Root 安全基线**：Guest 服务默认仅绑 `127.0.0.1`，对外暴露一律经宿主四层网关 `PortGate` 按来源网段白名单控制；SSH 仅公钥认证（主机密钥持久化在宿主层，默认端口 `8022`）；所有内部显示、GPU 与控制通道强制使用应用私有目录 Unix Domain Socket，规避 Android `127.0.0.1` 跨应用可见风险。

### 面向 AVF 与 Windows on ARM 的 7 大演进接缝

| 抽象接缝 | 现阶段（PRoot Ubuntu） | 未来 AVF Linux VM | 未来 Windows on ARM / UEFI VM |
| :--- | :--- | :--- | :--- |
| `ExecBackend` | `ProotBackend` | `AvfVmBackend` | 通用 VMM + EDK2 UEFI |
| `DisplayCore` | `WindowedCompositor`（X11→Wayland） | Wayland 跨域 / `ScanoutSink` | `ScanoutSink`（`virtio-gpu` 整屏 + 硬件光标 + EDID） |
| `GuestAgent` | Linux ARM64 守护进程（Unix Socket） | 同上（切 `vsock`） | Windows ARM64 同协议编译版（`vsock`/TCP） |
| `SshEntry` | `HostExecMode`（L0 `sshd` + 客体 SFTP + `rescue`） | `PortForwardMode`（转 VM `:22`） | `PortForwardMode`（转 Windows OpenSSH `:22`） |
| `NetAttachment` | `Mirrored` / 应用层 `NAT` / 用户态 `Mesh` / `None` | `PortGate` + `virtio-net`（`gvproxy`/`slirp`/NAT/Mesh/`None`） | `virtio-net` + `gvproxy`/`slirp`（`Mirrored`/`NAT`/`Mesh`/`None`） |
| `GpuTransport` | Turnip → Wrapper → Venus → llvmpipe | Venus / gfxstream | `virtio-gpu` 2D Scanout / 宿主 gfxstream |
| `StorageProvider` | 应用私有目录 + bind mount | ext4 镜像 + `virtio-fs` | RAW/QCOW2 镜像 + `virtio-fs`（WinFsp） |

> **迁移铁律**：PRoot 下的文件属主为伪造值，不可直接把 PRoot 目录树打包转成未来 VM 磁盘镜像；系统层须由声明式清单（包列表 + dotfiles）重建，仅迁移 `/home` 与 `/workspace` 用户数据。

### 终极压力与高流量验证栈：Steam Big Picture + 《赛博朋克 2077》（阶段 4）

为全面检验图形零拷贝、Adreno 840v2 Vulkan 加速、蓝牙手柄透传、音频同步与 15 GiB 内存预算，并在社区演示中获得最高传播度与可信度，阶段 4 选定**「Ubuntu ARM64 + FEX-Emu + Steam Big Picture（类 SteamOS 模式）+ Proton / VKD3D-Proton」纯头显脱机直跑《赛博朋克 2077》**路线（而非整机 x86_64 SteamOS QEMU 软模拟）：

| 维度 | 选型与实现要点 | 架构与传播价值 |
| :--- | :--- | :--- |
| **x86/x86_64 转译** | 首选 **FEX-Emu**（含标准 x86/x86_64 RootFS，原生覆盖 32 位 Steam 客户端与 64 位游戏），配 `Box64 + Wine WoW64` 作为对照备选 | 与 Valve 官方 ARM64 SteamOS / Deckard 技术路线同构，避开全系统 x86_64 TCG 模拟的极低帧率瓶颈 |
| **类 SteamOS 交互体验** | 在 `Full Space Stage` 曲面巨幕中直接启动 **Steam Big Picture** + 蓝牙手柄直通，隐藏常规桌面窗口边框 | 视觉与操作体验等同悬浮在空中的巨幕 SteamOS 掌机，展示冲击力远高于普通窗口模式 |
| **DX12→Vulkan 图形栈** | `Proton` + **`VKD3D-Proton`** 承接《赛博朋克 2077》DX12 调用，落至阶段 2 验证的 Adreno 840v2（L1 Turnip / L2 Vulkan Wrapper）管线 | 实弹压测复杂着色器编译、大显存纹理与 90Hz 空间合成器帧调度隔离 |
| **15 GiB 内存红线策略（Game Profile）** | 游戏态自动卸载重型桌面、浏览器与 IDE，仅留轻量 WM + Steam Big Picture；游戏内固定 **`720p (1280×720)` + FSR 2/3 Performance/Balanced + Low 预设** + 异步着色器缓存预热 | 适配系统 XR Runtime 常驻 3.82 GB 显存后的 7–8 GB 可用内存空间，严防 Android LMK 杀进程 |
| **零串流硬核自证** | 同屏开启 **MangoHud**（显示 `Adreno 840v2` / Turnip 或 Wrapper / `VKD3D-Proton` / `FEX-Emu` / FPS / RAM / VRAM），进入夜之城后可一键切至 SpatialVBox **`None` 离线沙箱模式**继续跑图 | 用硬实时指标与断网实玩彻底打消“PC 串流伪造”质疑，直接打穿技术社区高互动场景 |
| **AVF / ARM64 SteamOS 演进** | 未来开放 Android 16 AVF Non-Protected/Custom VM 后，整套 `FEX-Emu + Steam Big Picture + Proton` 栈平滑平移至 KVM Linux VM，并可直接引导 ARM64 SteamOS / Bazzite-ARM | 消除 PRoot 系统调用损耗，解锁原生 `Gamescope` 与完整内核态硬件加速 |

## 模块目录规划与语言栈约束

全项目遵循 **「核心引擎 Rust、必要底层接口 C++（NDK）、薄 Kotlin 承接 SpatialUI 与 Android 系统框架」** 的分层原则，确保零 GC 停顿、低 RSS 占用与跨 OS 复用：

- `app-shell/`（**Kotlin** + 必要 JNI）：PICO Spatial SDK 6.3.4 主壳，负责 `WindowContainer` / `Stage`、Compose 控制面板、归一化输入、`Surface` 生命周期及 Android 宿主系统回调（`ForegroundService` / AIDL / `DisplayManager` / `ConnectivityManager` / `NsdManager`）。阶段 0 隔离在 `stage0/` 子包下的真机探针与 C++ NDK 探测代码（`gpu_probe.cpp` / `sys_probe.cpp`）已满足该分层标准，无需返工。
- `runtime-core/`（**Rust 核心** + 薄 Kotlin Android 胶水）：常驻 `:core` 进程；电源状态机、`PortGate` 四层转发与白名单、`ProotBackend` 进程托管、`/proc` 进程树 `SIGSTOP`/`SIGCONT` 冻结恢复、RAM/PSS 看门狗、私有 Unix Socket 控制面与 SSH 会话监管均以 Rust（`aarch64-linux-android`）实现，仅系统框架绑定留薄 Kotlin 层。
- `display-core/`（**Rust 核心 + 必要 C++ NDK**）：原生显示与合成核心（先 X11 DRI3，后 Rust Smithay Wayland + `ScanoutSink`）；高通/Android NDK C API（`AHardwareBuffer` / `ANativeWindow` / Vulkan / EGL / `sync_file` / KGSL）使用必要 C++ 桥接层直出 `Surface`。
- `guest-agent/`（**Rust**）：跨平台 Guest 守护进程（同时编译 Linux ARM64 与 Windows ARM64 双目标），负责动态分辨率、剪贴板、服务状态与休眠协调。
- `docs/site/`：SOAR DevFlow 单源技术文档站（VitePress）。

## 如何复现与验证 {#verification}

### 基线复现命令（只读）

可在连接 PICO Space Pro 的宿主 Mac 上直接复现第 2 节核心观测：

```bash
# 设备与系统状态
pico-cli app-function system status --format json

# 内存、显存与 CPUset 拓扑
adb shell "head -n 6 /proc/meminfo && dumpsys gpu | head -n 15 && grep . /dev/cpuset/*/cpus"

# 电源休眠、功耗与内核特性
adb shell "dumpsys power | grep -E 'mWakefulness=|mLastSleepReason=|NonDoze|Deep' -A 2"
adb shell "zcat /proc/config.gz | grep -E 'SECCOMP_FILTER|SYNC_FILE|DMABUF_HEAPS|GUNYAH|KVM'"

# 网络路由、策略表与本地代理监听检查（以实机当前第三方 VPN 为例）
adb shell "ip rule && ip route show table 1028 && ss -tln | grep 7890"
```

### 验收指标与工具链门禁

- **文档门禁**：`python3 .agents/skills/soar-devflow-docs/scripts/check_docs.py --check` 与 `cd docs/site && npm run build`。
- **空间帧率门禁**：桌面窗口运行期通过 `pico-cli scene-inspector hierarchy` 验证实体数恒定，并运行 `pico-app-performance-check` 确认平均帧率处于 **85–90 FPS**。
- **清晰度门禁**：默认 1080p 窗口在舒适视角下 12–13px 等宽字体可长时间清晰阅读，sRGB 灰阶无视频色域压缩。
- **电源与无头门禁**：标准休眠模式摘机后心跳出现真实挂起且待机功耗回落至 ~7 mAh/h，戴上 100ms 内恢复；防休眠模式浸泡期间 `CLOCK_MONOTONIC` 与 `CLOCK_BOOTTIME` 差值无异常增长，T3/Orca SSH 稳定不断线。
- **阶段 4 游戏终极门禁**：Game Profile 下《赛博朋克 2077》（720p + FSR + Low）在 SpatialVBox `Full Space Stage` 巨幕通过 Steam Big Picture 成功启动并进入夜之城实玩，MangoHud 实时显示 Adreno 840v2 与 VKD3D-Proton 指标，且切至 `None` 离线模式仍可稳定运行无 LMK 闪退。

## 已知局限与待真机实测项

以下 4 项涉及设备写操作或装包验证，在原型启动前需通过最小实机闸门逐一实测确认：

1. **放宽幻影进程上限后的持久性与长时保活浸泡**：确认 `device_config` 放宽 32 进程限制是否跨重启保留，以及持 `PARTIAL_WAKE_LOCK` 摘机数小时是否被 ROM 额外策略冻结。
2. **Adreno 840v2 Turnip 实机成熟度**：确认当前社区 A8xx Mesa Turnip 与线性 AHB/`sync_file` 在 `Adreno840v2` 上的稳定性，以决定首版从 L1（Turnip）还是 L2（Vulkan Wrapper）起步。
3. **模拟器网络模式切换与第三方 VPN 共存回归（非架构前置）**：验证 `Mirrored` / `NAT` / `Mesh` / `None` 四档模式与 3 个正交开关（`dnsSync` / `autoProxy` / `usbBridge`）在直连 Wi-Fi、局域网 mDNS、USB `adb forward`、用户态 Tailscale 及第三方全局 VPN（如 ClashMi）分应用旁路场景下的兼容性。
4. **`targetSdk 35` 下 `jniLibs` proot-loader 与 1080p 清晰度 A/B**：验证 PUI 6.3.1 SELinux 对 `nativeLibraryDir` 执行 + `mmap` 装载 Ubuntu 二进制的放行情况，以及 `SurfaceRenderTexture` vs 混合 `SurfaceView` 的实际文字锐度差异。

操作步骤与环境准备见 [快速上手](../guide/quickstart.md#steps)。
