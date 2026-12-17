---
translationKey: guide/quickstart
sourceRevision: 1
---

# SpatialVBox 快速上手

本教程面向参与 **SpatialVBox** 原型研发与实机验证的开发者，说明如何准备本机工具链、运行单源文档站检查，以及连接 PICO Space Pro 进行基础基线验证与开发调试。

## 你将学会

- 核对本机 PICO 工具链、Python/Node 与飞书 CLI 环境
- 本地预览并运行 SOAR DevFlow 文档质量门禁
- 通过 `pico-cli` 连接 PICO Space Pro 并建立 USB 开发隧道与只读基线检查

## 开始之前 {#prerequisites}

开始前请确认具备以下环境：

- **开发主机**：macOS（已安装 `Python >= 3.10`、`Node >= 18`、`npm`、`pico-cli 1.0+` 与 `lark-cli`）。
- **物理设备**：已开启开发者模式并通过 USB-C 连接主机的 **PICO Space Pro（`PUI 6.3.1`）**。
- **本地 SDK**：已安装 PICO Spatial SDK `6.3.4`（`minSdk 35`）与 Android Studio 2025.1+。

## 分步操作 {#steps}

```mermaid
flowchart LR
  A["1. 校验本机与设备环境"] --> B["2. 校验与构建文档站"]
  B --> C["3. 建立 USB 调试与端口转发"]
  C --> D["4. 执行只读基线探针"]
```

1. **校验本机与 PICO 环境**：
   在仓库根目录执行环境自检，确认 `pico-cli`、知识库与设备连接状态正常：

   ```bash
   pico-cli doctor --format json
   pico-cli device list --format json
   ```

   预期输出：目标 PICO Space Pro 设备状态为在线，CLI 与基础工具检查通过。

2. **运行文档站检查与本地构建**：
   修改 `docs/site/` 文档后，先跑确定性质量门禁再执行 VitePress 构建：

   ```bash
   python3 .agents/skills/soar-devflow-docs/scripts/check_docs.py --check
   cd docs/site && npm install && npm run build
   ```

   如需本地实时预览文档站，可执行 `cd docs/site && npm run docs:dev`。

3. **建立 USB 开发端口隧道（零网络依赖兜底）**：
   插线开发或遇到局域网隔离/第三方全局 VPN 拦截入站时，可直接使用 USB 端口转发连入头显 SSH（默认端口 `8022`）：

   ```bash
   adb forward tcp:8022 tcp:8022
   ssh -p 8022 dev@127.0.0.1
   ```

   预期结果：本地终端及 T3 / Orca 客户端以低延迟（实测 0.6–2.3 ms）稳定接入头显开发环境。

4. **检查系统状态与幻影进程限制**：
   启动桌面或 Vibe Coding 负载前，先核对系统状态与 `max_phantom_processes`：

   ```bash
   pico-cli app-function system status --format json
   adb shell "device_config get activity_manager max_phantom_processes"
   ```

   若返回 `null`（即系统默认上限 32），在进入开发测试前需按架构规范经用户授权一次性放宽限制，避免子进程被系统 `SIGKILL`。

## 出了问题怎么办 {#troubleshooting}

| 现象 | 可能原因 | 处理方式 |
| :--- | :--- | :--- |
| Mac 无法 ping 或 SSH 头显局域网 IP | 路由器 AP 隔离、当前处于 `NAT`/`None` 模式，或第三方全局 VPN（如 ClashMi）接管全部 UID 导致非对称路由 | 确认网络模式为 `Mirrored`（或 `NAT` 已放行 `8022`）、改用 `usbBridge`（`adb forward`）或 `Mesh` 模式，或在 VPN 客户端为本应用开启分应用旁路 |
| 编译或运行 Agent 时子进程突然被杀 | Android 幻影进程上限默认为 32，或内存触碰 LMK 红线 | 放宽 `max_phantom_processes` 并将 Linux 稳态 RSS 控制在 3–5 GB 安全区 |
| `check_docs.py` 报 Vue 模板或单源错误 | 正文出现未转义尖括号，或在站外新建了长 Markdown 文件 | 用行内代码或实体转义尖括号；所有技术正文只维护在 `docs/site/` 内 |
| 摘机后 SSH 立即断开 | 设备处于默认的笔记本休眠模式，跟随系统熄屏时间冻结客体 | 插电并在控制面板切换为「远程开发防休眠模式」 |

## 原理与相关说明

关于实机硬件基线、默认 1080p 原生零拷贝图形管线、电源状态机与未来 AVF / Windows on ARM 演进架构，见 [系统架构与设计](../reference/architecture.md#overview)。
