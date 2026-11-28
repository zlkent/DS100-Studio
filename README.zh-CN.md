# DS100 Studio — 正点原子 DS100 Rust 上位机、AI Skill 与固件助手

[English](README.md) | 简体中文

[![CI](https://github.com/zlkent/DS100-Studio/actions/workflows/ci.yml/badge.svg)](https://github.com/zlkent/DS100-Studio/actions/workflows/ci.yml)
[![Release](https://github.com/zlkent/DS100-Studio/actions/workflows/release.yml/badge.svg)](https://github.com/zlkent/DS100-Studio/actions/workflows/release.yml)
[![License: GPL-3.0-only](https://img.shields.io/badge/License-GPL--3.0--only-blue.svg)](LICENSE)

**DS100 Studio** 是基于 **Rust**（`eframe`/`egui` + `axum` + 原生 SCSI 直通）构建的现代化 **正点原子 ALIENTEK DS100** 数字示波器上位机套件，原生集成 **`ds100-cli`** 与 **`ds100-oscilloscope` AI Skill**。

它不仅适合日常硬件调试、实时看波形和离线分析，还能让 AI Coding Agent 直接控制示波器参数、读取 480×320 屏幕截图并定量测量电源纹波、PWM 与信号完整性；同时内置适用于 **官方 V4.8（硬件 2.4 / 引导 4.0）** 及已移植并在实机验证通过的 **官方 V5.4（硬件 2.5 / 引导 5.0）** `rle7` 远程控制固件补丁向导。

---

## 核心特性

- **三种工作模式全面覆盖**
  1. **USB 实时远程控制模式（`D1RM` / `DRW1` + `WAVE_READ`）**：通过免驱 SCSI 自定义指令 `0xC0`（Windows 原生 **SPTI** / Linux 原生 **`SG_IO`**）与 `rle7` / `R11` 固件通信，无需替换 WinUSB 驱动。支持约 28–30 FPS 的 480×320 屏幕实时镜像、16 项快捷动作（`AUTO`、运行/暂停、切通道、退出/回中、时基±、量程±、四向连续平移等）以及原机 `P/A/M/E` 按键与双拨轮交互；**V5.4（`rle7-v54`）更直接支持 `CMD_WAVE_READ` 硬件实时波形数据流与 GUI 波形分析直传**。
  2. **原厂 U 盘离线波形分析模式（免刷机可用）**：自动发现挂载的 `ATK-DSO` 盘符并异步加载 `.csv` / `.bmp`，支持交互式缩放、双游标（`Δt`、`1/Δt`）、预缓存 FFT 频谱与完整 DSP 自动测量（`Vpp`、`Vrms`、`AC RMS`、频率、占空比、上升/下降时间、过冲、THD、双通道相位差及异常提示）。
  3. **内置交互式仿真模式（`--demo`）**：无需连接实机即可在 Windows / Linux / macOS 上完整体验上位机界面、HTTP Bridge 与 AI 调试闭环。

- **单连接无冲突 AI Bridge 与 Skill**
  - `ds100-gui` 启动后自动在 `127.0.0.1:49630..49639` 开启本地 HTTP Bridge。
  - `ds100-cli` 自动发现运行中的 Bridge 并透传命令，无需关闭 GUI 争夺 USB 句柄，GUI 画面实时同步刷新。
  - 内置 [`skills/ds100-oscilloscope/SKILL.md`](skills/ds100-oscilloscope/SKILL.md)，支持 AI 执行 `ds100-cli inspect` 获取 PNG 截图 + 轨迹像素摘要 + DSP 测量数据并自动调参。

- **极致轻快的原生硬件鉴权**
  - **Windows**：纯 Win32 FFI（`GetDriveTypeW` 跳过网络盘/固定盘 + `CreateFileW` + `SetupAPI` + `CfgMgr32`），`< 1 ms` 完成盘符扫描，`~10 ms` 完成严格硬件身份校验（`ATK DSO100 USB Device` / `16 MiB` / `VID_28E9&PID_028F\ATK-DSO-V1.0.0`），彻底告别 PowerShell/WMI 冷启动卡顿。
  - **Linux**：基于 `/sys/block` 与 USB sysfs 祖先节点严格校验 + 原生 `SG_IO` `ioctl`，仓库自带 `99-alientek-ds100.rules` udev 规则。

- **多版本 `rle7` 固件补丁向导与校验**
  - 纯 Rust 128 字节块加解密、SHA-256 严格核对与向量表检查。
  - 内置 **V4.8**（`assets/firmware/rle7/`）与增强移植版 **V5.4**（`assets/firmware/rle7-v54/`，`background-pc-rle7-v54`，`457,088 B` 小于 512 KiB Flash 上限，新增硬件 `WAVE_READ` 波形数据流与随系统语言自动切换的中/繁/英 USB 菜单）补丁清单。
  - *本仓库不包含、不分发任何原厂加密底包镜像。*

---

## 跨平台支持矩阵

| 功能模块 | Windows 10/11 (`x86_64`) | Linux (`x86_64`) | macOS (`aarch64` / `x86_64`) |
| --- | :---: | :---: | :---: |
| 现代化深色桌面界面 (`ds100-gui`) | 支持 | 支持 | 支持 |
| 内置仿真器 (`--demo`) 与 AI Bridge | 支持 | 支持 | 支持 |
| 离线 CSV / BMP 波形分析 + FFT + DSP | 支持 | 支持 | 支持 |
| 自动扫描 `ATK-DSO` 盘内导出文件 | 支持 (盘符) | 支持 (挂载点 / `/dev/sdX`) | 支持 (`/Volumes/ATK-DSO`) |
| 多版本固件补丁向导与镜像检测 | 支持 | 支持 | 支持 |
| USB 实时远程控屏 (`D1RM`/`DRW1` SCSI) | 支持 (原生 SPTI) | 支持 (原生 `SG_IO` + udev) | 不支持* |

> **\*macOS 实时 USB SCSI 说明**：macOS 系统自带的 `IOUSBMassStorageDriver` 会独占 USB 大容量存储（BOT）接口并限制普通用户态发送厂商自定义 SCSI CDB。因此 macOS 版本原生支持仿真器、离线 `/Volumes/ATK-DSO` CSV/BMP DSP 分析、固件打包校验以及 AI Bridge/CLI 完整工作流，但暂不支持直连真机 `D1RM`/`DRW1` 实时流控。

---

## 系统架构与目录结构

```text
┌────────────────────┐   CLI / HTTP     ┌────────────────────────────────┐
│   AI Agent / CLI   │ ◄──────────────► │ ds100-bridge (127.0.0.1:49630) │
│    (ds100-cli)     │                  │      单连接互斥工作器 + 帧快照  │
└────────────────────┘                  └───────────────┬────────────────┘
                                                        │
┌────────────────────┐   进程内共享状态                  ▼
│ ds100-gui (egui)   │ ◄──────────────────► ┌────────────────────────────┐
│ 实时/分析/固件/诊断│                      │ ds100-core 核心协议与传输层 │
└────────────────────┘                      │ • Win32 SPTI / Linux SG_IO │
                                            │ • 仿真器 / 存储解析 / FFT   │
                                            └────────────────────────────┘
```

| 目录 / Crate | 说明 |
| --- | --- |
| [`crates/ds100-core`](crates/ds100-core) | `D1RM`/`DRW1` 协议、Windows SPTI / Linux `SG_IO` / macOS 卷发现、仿真器、CSV/BMP 存储、FFT/DSP、固件编解码 |
| [`crates/ds100-bridge`](crates/ds100-bridge) | 单设备工作线程（`Arc<Vec<u16>>` 零拷贝帧快照）与 Axum HTTP Bridge 服务（`49630..49639`） |
| [`crates/ds100-cli`](crates/ds100-cli) | 面向 AI Skill 与自动化脚本的 JSON 命令行客户端及无头服务（`ds100-cli serve`） |
| [`crates/ds100-gui`](crates/ds100-gui) | 现代化深色桌面端（异步扫描/加载、缓存波形/FFT 曲线、锁定深色对比度） |
| [`assets/firmware`](assets/firmware) | V4.8 与 V5.4 `rle7` 补丁清单及 payload（不含官方原厂固件） |
| [`packaging/linux`](packaging/linux) | Linux 非 root 串口/SCSI 访问 udev 规则（`99-alientek-ds100.rules`） |
| [`skills/ds100-oscilloscope`](skills/ds100-oscilloscope) | AI 调试示波器 Skill 说明文件 |

---

## 快速开始

### 方式一：直接下载预编译安装包

前往 [GitHub Releases](https://github.com/zlkent/DS100-Studio/releases) 下载对应系统压缩包：
- **Windows** (`x86_64`)
- **Linux** (`x86_64`，包内含 `99-alientek-ds100.rules`)
- **macOS** Apple Silicon (`aarch64`) / Intel (`x86_64`)

### 方式二：从源码编译运行

需提前安装 [Rust](https://rustup.rs/)（stable 工具链）。在 Ubuntu/Debian 上需安装图形依赖：

```bash
sudo apt-get update && sudo apt-get install -y \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libssl-dev libgtk-3-dev
```

克隆并编译：

```bash
git clone https://github.com/zlkent/DS100-Studio.git
cd DS100-Studio

# 运行测试
cargo test --workspace

# 编译 Release 可执行文件
cargo build --workspace --release
```

启动桌面上位机：

```bash
# 离线演示模式（Windows / Linux / macOS 通用）
./target/release/ds100-gui --demo

# 连接已刷写 rle7 补丁的实机（Windows / Linux）
./target/release/ds100-gui
```

*Linux 用户请先安装 udev 规则以允许普通用户发送 `SG_IO` 指令：*

```bash
sudo cp packaging/linux/99-alientek-ds100.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

---

## AI Skill 常用命令示例

启动 `ds100-gui`（或在后台运行 `ds100-cli serve --demo`）后即可执行：

```bash
ds100-cli health
ds100-cli connect --mode auto
ds100-cli state                     # 查询示波器、菜单与信号发生器完整状态（无需截图）
ds100-cli set coupling dc --ch 1    # 直接下发通道 / 触发 / 菜单参数设置
ds100-cli siggen --wave square --freq 10000 --amp 2.5 --duty 40
ds100-cli waveform --count 2000     # 直接拉取硬件 DMA 波形流与 DSP 测量指标
ds100-cli action auto
ds100-cli inspect                   # 保存高清 PNG 截图并输出波形/测量 JSON
ds100-cli files                     # 列出 ATK-DSO 盘上的 CSV/BMP 文件
ds100-cli csv-analyze E:\WAVE0001.CSV
```

将 [`skills/ds100-oscilloscope/`](skills/ds100-oscilloscope/) 复制到你的 AI Agent 技能目录即可启用硬件协同调试能力。

---

## 详细文档导航

- [使用与故障排查指南（简体中文）](docs/USER_GUIDE.zh-CN.md)
- [User & Troubleshooting Guide (English)](docs/USER_GUIDE.md)
- [AI Skill、CLI 与 HTTP Bridge API 参考文档](docs/AI_SKILL_AND_API.md)
- [固件补丁指南与 V5.4（硬件 2.5 / 引导 5.0）移植说明](docs/FIRMWARE_PATCHING.md)

---

## 自动编译与发布流程

- 提交到 `main` 或发起 Pull Request 时，[`.github/workflows/ci.yml`](.github/workflows/ci.yml) 会自动在 **Windows / Ubuntu / macOS** 三平台执行全量测试与 Release 编译。
- 推送版本标签（例如 `git tag v0.1.0 && git push origin v0.1.0`）时，[`.github/workflows/release.yml`](.github/workflows/release.yml) 会自动编译 4 个目标平台产物、生成 `SHA256SUMS.txt` 并发布 GitHub Release。

---

## 开源协议与致谢

- 本项目自研 Rust 上位机、CLI、Bridge、文档及 Skill 采用 **GPL-3.0-only** 许可证（见 [LICENSE](LICENSE)）。
- `D1RM`/`DRW1` 协议规范及 `rle7` 固件补丁设计源于开源项目 [HappyAny/DS100-Remote](https://github.com/HappyAny/DS100-Remote)（GPL-3.0-only），详见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
- 正点原子 DS100 官方固件底包版权归原厂（广州星翼电子科技有限公司）所有，本仓库不分发任何原厂二进制镜像。
