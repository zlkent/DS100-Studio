# DS100 Studio — 使用与故障排查指南

简体中文 | [English](USER_GUIDE.md) | [返回首页](../README.zh-CN.md)

---

## 1. 环境要求与源码编译

### Windows 10 / 11
- 无需安装或替换任何第三方驱动（无需 Zadig/WinUSB），程序直接使用系统内置的 **SPTI**（SCSI Pass-Through Interface）通道与 `ATK-DSO` 盘通信。
- 从源码编译：安装 [Rustup](https://rustup.rs/)（`x86_64-pc-windows-msvc`）后执行：
  ```powershell
  cargo test --workspace
  cargo build --workspace --release
  ```
- 输出文件位于 `target\release\ds100-gui.exe` 与 `target\release\ds100-cli.exe`。

### Linux (`x86_64`)
1. 安装 `eframe`/`egui` 与 TLS 所需开发库（Ubuntu / Debian）：
   ```bash
   sudo apt-get update && sudo apt-get install -y \
     libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
     libxkbcommon-dev libssl-dev libgtk-3-dev
   ```
2. 安装 udev 规则以允许非 root 用户对 DS100（`28e9:028f`）发送 `SG_IO` SCSI 指令：
   ```bash
   sudo cp packaging/linux/99-alientek-ds100.rules /etc/udev/rules.d/
   sudo udevadm control --reload-rules && sudo udevadm trigger
   ```
   如设备已插上，请重新拔插一次 USB 线使规则生效。

### macOS (`aarch64` / `x86_64`)
1. 直接运行 `cargo test --workspace && cargo build --workspace --release`。
2. macOS 原生支持：
   - 完整深色桌面界面（`ds100-gui --demo`）
   - 内置交互式信号仿真器 + AI HTTP Bridge + `ds100-cli`
   - 自动发现 `/Volumes/ATK-DSO` 挂载卷，支持加载 `.csv` / `.bmp` 进行 DSP 与 FFT 分析
   - 多版本固件补丁打包与镜像校验
3. 受限于苹果 `IOUSBMassStorageDriver` 对 USB 大容量存储的厂商 SCSI CDB 拦截策略，macOS 下暂无法直连实机进行 `D1RM`/`DRW1` 实时流控。

---

## 2. 界面功能说明

软件启动后自动在后台监听 `127.0.0.1:49630..49639` AI HTTP Bridge，顶部包含 4 个功能页：

### 1. 实时示波（Live）
- **顶部工具栏**：盘符/仿真目标下拉框、异步刷新按钮 `↻`、连接/断开、暂停/恢复画面流、截屏 PNG、可点击复制地址的 `AI Bridge :49630` 状态徽章。
- **左侧画面区**：480×320 RGB565 实时画面，支持勾选 `1:1 原始像素` 与鼠标悬停像素坐标读取。
- **右侧控制面板**：
  - **16 项快捷动作**：`⚡ AUTO 自动波形`、`⏯ 运行 / 暂停`、`🔀 切换通道 (E×2)`、`↩ 退出 / 回中 (E)`、时基 `−`/`+`、量程 `−`/`+`，以及支持按住连发的 `← / → / ↑ / ↓` 位置移动。
  - **原机按键与双拨轮**：独立短按、`按住/松开` 状态锁存与双击按钮（`P`/`A`/`M`/`E`），以及拨轮 I / II 按钮与鼠标滚轮缩放。
  - **仿真信号快速切换**：仿真模式下可一键切换 `1kHz 正弦 + PWM`、`3.3V 电源纹波异常`、`10kHz PWM 20% 占空比`。
  - **AI 协同与设备操作日志**：实时展示 GUI 与 `ds100-cli` / HTTP Bridge 的最近操作记录。

### 2. 波形分析（Analyzer）
- 切换标签页零阻塞，首次进入自动加载内置示例波形并后台异步刷新 `ATK-DSO` 盘内文件。
- 支持读取本地任意 `.csv` / `.bmp` 或点击左侧扫描出的机内文件。
- **视图模式**：时域波形（可开启 `双游标 Δt` 实时显示 `Δt` 和 `1/Δt`）、预缓存 FFT 频谱（dBV）、BMP 截图预览。
- **自动测量面板**：输出 `Vpp`、最大/最小值、`Vavg/RMS`、交流纹波 `AC RMS`、频率、占空比、上升/下降时间、过冲、THD、FFT 主频、双通道相位差与时延、自动异常诊断提示，并可一键导出 JSON 报告。

### 3. 固件向导（Firmware）
- 无论在源码根目录还是直接双击 `target\release\ds100-gui.exe`，都会自动定位 `assets/firmware/rle7-v54/patch.json` 与 `assets/firmware/rle7/patch.json`。
- 支持一键生成/校验 `atk_dso.bin`、解析任意加密固件向量表，并列出 6 步实机升级操作指南（详见 [固件补丁指南](FIRMWARE_PATCHING.md)）。

### 4. 诊断与设置（Diagnostics）
- 实时查看总请求数、接收字节数、`RTT p50 / p95` 延迟、重同步次数、`STS1` 停止报告与分类错误计数。
- 支持自定义默认 PNG 截屏保存目录及一键复制 AI 调试命令示例。

---

## 3. 硬件身份安全校验机制

在发送任何厂商自定义 `0xC0` SCSI 命令前，`ds100-core` 会执行严格的多层硬件指纹校验，防止误向其他硬盘或普通 U 盘写入控制命令：

| 校验项 | Windows 原生 Win32 实现 | Linux 原生 Sysfs 实现 |
| --- | --- | --- |
| 盘符与卷标 | `DRIVE_REMOVABLE` 且卷标为 `ATK-DSO` | `/sys/block/sd*` 挂载点或 `/dev/sdX` |
| 单一物理磁盘 | `IOCTL_STORAGE_GET_DEVICE_NUMBER` 且 `VolumeDiskExtents == 1` | 单一物理块设备节点 |
| 磁盘容量 | `IOCTL_DISK_GET_DRIVE_GEOMETRY_EX` 严格等于 `16,777,216` 字节 | `/sys/block/sd*/size == 32768` 扇区 |
| 磁盘型号 | `SPDRP_FRIENDLYNAME` 等于 `ATK DSO100 USB Device` | `vendor == "ATK"` 且 `model` 以 `DSO100` 开头 |
| USB 父设备 | 溯源匹配 `VID_28E9&PID_028F\ATK-DSO-V1.0.0` | `idVendor=28e9`, `idProduct=028f`, `serial=ATK-DSO-V1.0.0` |

---

## 4. 常见问题排查

1. **连接时提示不支持远程协议 / 原厂固件拒绝命令**
   - 确认示波器已刷写 `rle7` 或 `R11` 远程控制固件（官方原版固件不含 `D1RM` 服务）。
   - 请务必在示波器开机后进入 **USB 菜单**，将 **`PC Remote at startup` 设为 `ON`**，保存后关机重启再插 USB。
2. **启动慢 / 连接慢的旧版对比说明**
   - 本项目已将 Windows 盘符扫描改为先筛选可移动磁盘（避免查询断开的网络映射盘），将 WMI/PowerShell 鉴权替换为纯原生 Win32 FFI（实测仅 ~10 ms），并异步化分析页文件枚举与 FFT 缓存。
3. **Linux 下提示 `Permission denied opening /dev/sdX for SG_IO`**
   - 请将 `packaging/linux/99-alientek-ds100.rules` 复制到 `/etc/udev/rules.d/` 并重载 udev 规则后重新插拔设备。
4. **AI CLI 与 GUI 能否同时运行？**
   - 可以。请保持 `ds100-gui` 连接设备，AI 或脚本直接调用 `ds100-cli` 访问 `127.0.0.1:49630..49639` Bridge，两者共享同一个设备会话，不会出现串口/SCSI 冲突。
