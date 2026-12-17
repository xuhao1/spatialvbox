# Cyberpunk 2077 上机套件（SpatialVBox 阶段 4，`PSW-14`）

这个目录是把《赛博朋克 2077》（Steam AppID `1091500`，Windows 版）在 PICO Space Pro 上的 SpatialVBox 里跑起来所需的全部脚本和配置。

**现状更新（2026-12-07 真机实测已完成）**：已在 PICO Space Pro（Adreno 840 Turnip）上通过 `svbox-steamcmd` 完整下载安装 63 GB《赛博朋克 2077》（Patch 2.5），在游戏模式零拷贝 `client-dmabuf` 下实机跑通启动、主菜单（28–31 FPS）、实时 3D 夜之城基准测试（El Coyote Cojo → 街巷 → 日间大道 → H3 巨厦，8–12 FPS、0 CPU 拷贝）与离线证明（`Network: none`）。

## 这台头显上和 PC 不一样的三件事

1. **Steam 图形客户端（含大屏幕模式）起不来。** 它要求内核有用户命名空间（`CONFIG_USER_NS`），PICO 的内核没有，客户端只会弹出 “Steam now requires user namespaces to be enabled”。这不是配置问题，应用层绕不过去。
2. **登录和下载用 `steamcmd`。** Valve 的命令行客户端不需要容器，已在头显上实测完整下载 63 GB 游戏本体。账号密码和令牌验证码只输入给 `steamcmd` 自己。
3. **游戏不经过 Steam 客户端启动。** 用 Game Mode 的“自定义命令”直接启动 `Cyberpunk2077.exe`（`--launcher-skip -skipStartScreen`）。**已在本机实测验证**：Steam 版《赛博朋克 2077》（Patch 2.5）可完全脱离 Steam 客户端，并在 `Network: none` 离线模式下冷启动与渲染。

## 目录内容

| 文件 | 作用 |
| :--- | :--- |
| `settings-720p-low.json` | 目标画质：1280×720、FSR（有 FSR 3 用 3，否则 2.1）性能档、全低、关光追、30 帧上限 |
| `apply-settings.py` | 把上面的目标合并进游戏自己写出的 `UserSettings.json`，逐项报告改了什么、哪些选项这个版本里没有 |
| `UserSettings.template.json` | 按游戏文件结构写的模板（只含本套件关心的选项），游戏从未启动过时用 `--from-template` |
| `launch-options.txt` | Steam 启动选项（一行）。本机不走 Steam 客户端时，`run.sh` 设置同样的环境变量 |
| `run.sh` | 客体内启动游戏：环境变量、着色器缓存目录、`--launcher-skip -skipStartScreen` |
| `prewarm.sh` | 建缓存目录、套用画质、可选地先启动一次让 VKD3D-Proton 编译管线 |
| `compatibilitytool/` | Steam 兼容工具 “SpatialVBox Proton (ARM64, no container)”：把游戏交给原生 ARM64 Wine，不依赖容器 |
| `telemetry.py` | 在电脑上运行的遥测与演示采集：帧率、内存、GPU、温度、网络模式、离线校验、画面截取 |

## 步骤

以下命令里，`电脑$` 在连着头显的电脑上、仓库根目录下执行；`客体#` 在头显的 Linux 里执行（桌面终端，或 `ssh -p 8022 dev@<头显>`）。

### 1. 准备客体（一次）

```bash
电脑$ tools/stage4/provision-guest.sh      # Turnip、FEX-Emu、GE-Proton、MangoHud、手柄桥
电脑$ tools/stage4/install-steam.sh        # steamcmd、兼容工具、本套件 → /opt/svbox/stage4/cyberpunk2077
```

### 2. 登录 Steam 并下载（约 70 GB）

```bash
客体# svbox-steamcmd --install 1091500 "/workspace/steamapps/common/Cyberpunk 2077"
```

它先问账号名，然后 `steamcmd` 自己提示输入密码和 Steam 令牌验证码，接着下载 **Windows 版**。下载期间保持头显供电；`/workspace` 目前约有 370 GB 可用。中断后重跑同一条命令会续传。

也可以在 PC 上用 Steam 下载好，把整个 `Cyberpunk 2077` 目录用 SFTP 拷到同一位置：

```bash
电脑$ sftp -P 8022 dev@<头显>      # put -r "Cyberpunk 2077" /workspace/steamapps/common/
```

### 3. 第一次启动，生成配置文件

在控制面板 **Game** 页把启动器选成“自定义命令”，命令填：

```
/opt/svbox/stage4/cyberpunk2077/run.sh
```

点 **Launch Game Mode**。等价的命令行：

```bash
电脑$ tools/stage1/s1.py game_set active=true launcher=Command command=/opt/svbox/stage4/cyberpunk2077/run.sh
```

Game Mode 会关掉 XFCE4 和 code-server，切到 Wayland 合成器、Turnip 零拷贝呈现、低延迟音频、手柄桥和 MangoHud。游戏窗口出现在主屏。第一次启动要创建 Wine 前缀（约 1 分钟）并编译着色器，进主菜单后直接退出游戏。

### 4. 套用 720p 低画质

```bash
客体# /opt/svbox/stage4/cyberpunk2077/prewarm.sh
```

它找到游戏写出的 `UserSettings.json`，按 `settings-720p-low.json` 修改并逐项打印。看到 `MISSING` 或 `REFUSED` 的选项，说明这个游戏版本里名字或取值不同，请在游戏的设置菜单里手动调，并把输出反馈回来以便修正套件。原文件备份为 `UserSettings.json.svbox-backup`。

### 5. 进夜之城，切到离线，录制

1. 再次 **Launch Game Mode**，读档进入夜之城。左上角 MangoHud 显示 `Turnip Adreno (TM) 840`、Mesa 版本、`FEX-Emu … · GE-Proton…`、`VKD3D-Proton …`、帧率、帧时间、RAM、VRAM、温度、网络模式。
2. 电脑上开遥测（只读，戴着头显也可以跑）：

   ```bash
   电脑$ tools/stage4/cyberpunk2077/telemetry.py --seconds 900 --capture-every 30
   ```

3. 在桌面窗口顶部的条上点 **Offline proof**（或 Game 页同名开关，或 `tools/stage1/s1.py game_offline enabled=true`）。虚拟机的网络模式变成 `None`，MangoHud 的 Network 一行变成 `none`，遥测日志每分钟写一条 `OFFLINE CHECK`（客体内访问 Steam 商店必须失败、DNS 必须解析不了，同时游戏仍在出帧）。
4. 画面录制用头显自带的录屏；`telemetry.py --capture-every N` 另存从头显 GPU 读回的游戏帧（PNG，含 MangoHud）。
5. 结束：再点一次 **Offline proof** 恢复网络，Game 页点 **Leave Game Mode**，桌面、音频、网络等设置全部回到进入前的值。

遥测输出在 `docs/validation/stage4-assets/telemetry/`：一份 CSV、一份日志和截取的帧。

## 6. 第一次启动最可能遇到的问题

这些都**还没有在本机验证**，按可能性排列：

- **内存。** 头显 15.4 GB 内存里，PICO 的 XR 运行时和系统界面常驻约 8 GB，实测可用约 4 GB，另有约 1.3 GB 可回收的后台进程。游戏的 PC 最低配置是 12 GB 系统内存。超出的部分只能靠 zram 换页（实测尚有约 15 GB 交换空间空闲），会卡顿，也可能被系统的低内存管理杀掉。先关掉头显上其他应用。
- **Direct3D 功能级别。** 本机的 VKD3D-Proton 在 Turnip 上报告的最高功能级别是 `12_0`（替身程序实测）。游戏若要求 `12_1` 或更高会直接报错退出。
- **x86 指令集与反作弊以外的启动器。** 游戏是 x86_64 程序，在 ARM64 Wine 里由 FEX 翻译；`run.sh` 用 `--launcher-skip` 跳过 REDlauncher（一个内嵌网页的程序，在这里很可能起不来）。
- **帧率。** 没有数据。替身程序（一个三角形）在 Game Mode 里 84 帧，那只说明呈现链路没有瓶颈，不代表游戏。请以遥测为准。
- **着色器编译卡顿。** 头几分钟正常；缓存保存在 `/workspace/steamapps/shadercache/svbox/1091500/`，第二次启动会好很多。

遇到问题时最有用的三样东西：`/tmp/svbox-game-session.log`、`/tmp/svbox-proton-run.log`（都在客体里）和遥测日志。
