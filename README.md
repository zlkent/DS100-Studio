# DS100 Studio — ALIENTEK DS100 Rust Host, AI Bridge & Firmware Patcher

English | [简体中文](README.zh-CN.md)

[![CI](https://github.com/zlkent/DS100-Studio/actions/workflows/ci.yml/badge.svg)](https://github.com/zlkent/DS100-Studio/actions/workflows/ci.yml)
[![Release](https://github.com/zlkent/DS100-Studio/actions/workflows/release.yml/badge.svg)](https://github.com/zlkent/DS100-Studio/actions/workflows/release.yml)
[![License: GPL-3.0-only](https://img.shields.io/badge/License-GPL--3.0--only-blue.svg)](LICENSE)

**DS100 Studio** is a modern, high-performance **Rust** desktop host (`eframe`/`egui`), CLI (`ds100-cli`), embedded HTTP Bridge (`axum`), and AI debugging skill (`ds100-oscilloscope`) for the **ALIENTEK DS100 (正点原子 DS100)** mini digital oscilloscope.

Designed for both **interactive desktop use** and **AI-assisted hardware debugging**, it lets engineers and AI agents control the oscilloscope, inspect live 480×320 screen frames, analyze exported CSV/BMP waveforms, and build/verify patched `rle7` firmware images—including a relocated port for **official V5.4 (HW 2.5 / Bootloader 5.0)**.

---

## Key Features

- **Three Operating Modes**
  1. **Live USB Remote Control (`D1RM` / `DRW1` + `WAVE_READ`)**: Communicates over SCSI vendor CDB `0xC0` (Windows driverless **SPTI** and Linux native **`SG_IO`**) with compatible `rle7` / `R11` firmware—no Zadig/WinUSB driver replacement needed. Streams 480×320 screens at ~28–30 FPS (~4–5 ms median RTT on Windows), maps 16 ergonomic quick actions (`auto`, `run_pause`, `channel`, `center_exit`, `time_up/down`, `range_up/down`, `left/right/up/down`, double-taps), exposes native `P`/`A`/`M`/`E` keys + dual rotary wheels, and on **V5.4 (`rle7-v54`)** additionally streams calibrated live DMA samples via `CMD_WAVE_READ` (`"waveform"`).
  2. **Stock USB Drive Offline Analyzer (No Flashing Required)**: Discovers mounted `ATK-DSO` flash drives on Windows, Linux, and macOS, loads `.csv` and `.bmp` files asynchronously, and renders interactive time-domain plots, dual cursors (`Δt`, `1/Δt`), cached FFT spectra, and full DSP metrics (`Vpp`, `Vrms`, `AC RMS`, frequency, duty cycle, rise/fall time, overshoot, THD, dual-channel phase difference, and automatic anomaly warnings).
  3. **Built-in Interactive Simulator (`--demo`)**: Run the entire GUI, CLI, HTTP Bridge, and DSP closed loop on Windows, Linux, and macOS even without physical hardware connected.

- **Single-Connection Embedded AI Bridge & Skill**
  - `ds100-gui` automatically serves an embedded local HTTP Bridge on `127.0.0.1:49630..49639` so `ds100-cli` and AI agents share the single exclusive USB SCSI connection without contending with the GUI.
  - Prebuilt AI Skill in [`skills/ds100-oscilloscope/SKILL.md`](skills/ds100-oscilloscope/SKILL.md) lets AI coding agents run `inspect` (PNG screenshot + trace pixel summary + DSP telemetry) during circuit bring-up and adjust oscilloscope parameters autonomously.

- **Fast Native Hardware Verification**
  - **Windows**: Native Win32 (`GetDriveTypeW` removable-only prefilter + `CreateFileW` + `SetupAPI` + `CfgMgr32`), scanning in **< 1 ms** and verifying `ATK DSO100 USB Device` / `16 MiB` / `VID_28E9&PID_028F\ATK-DSO-V1.0.0` in **~10 ms** without spawning PowerShell/WMI.
  - **Linux**: Native `/sys/block` + USB sysfs parent verification + `SG_IO` ioctl (includes `99-alientek-ds100.rules` udev rule).

- **Multi-Version `rle7` Firmware Patch Wizard & Inspector**
  - Built-in 128-byte block obfuscation codec, SHA-256 verification, and vector-table inspector (`atk_dso*.bin`).
  - Supports **V4.8** (`assets/firmware/rle7/`, HW 2.4 / Bootloader 4.0) and enhanced **V5.4** (`assets/firmware/rle7-v54/`, build `background-pc-rle7-v54`, `457,088 B` <= 512 KiB Flash ceiling, native `WAVE_READ` data streaming + automatic SC/TC/EN USB menu localization).
  - *No proprietary vendor firmware images are distributed in this repository.*

---

## Cross-Platform Support

| Feature | Windows 10/11 (`x86_64`) | Linux (`x86_64`) | macOS (`aarch64` / `x86_64`) |
| --- | :---: | :---: | :---: |
| Modern Dark-Theme GUI (`ds100-gui`) | Yes | Yes | Yes |
| Built-in Simulator (`--demo`) & AI Bridge | Yes | Yes | Yes |
| Offline CSV/BMP Analyzer + FFT + DSP | Yes | Yes | Yes |
| Auto-Discover `ATK-DSO` USB Flash Files | Yes (Drive Letter) | Yes (Mount / `/dev/sdX`) | Yes (`/Volumes/ATK-DSO`) |
| Firmware Patch Wizard & Inspector | Yes | Yes | Yes |
| Live USB Remote (`D1RM`/`DRW1` SCSI) | Yes (Native SPTI) | Yes (Native `SG_IO` + udev) | No* |

> **\*Note on macOS Live USB SCSI**: Apple's built-in `IOUSBMassStorageDriver` exclusively claims USB Mass Storage (BOT) interfaces and does not expose unprivileged vendor SCSI CDB pass-through to user space without replacing or unloading the system storage kext. On macOS, **DS100 Studio** natively supports the Interactive Simulator, Firmware Wizard, HTTP Bridge/CLI, and automatic `/Volumes/ATK-DSO` discovery for CSV/BMP offline DSP analysis.

---

## Architecture

```text
┌────────────────────┐   CLI / HTTP     ┌────────────────────────────────┐
│   AI Agent / CLI   │ ◄──────────────► │ ds100-bridge (127.0.0.1:49630) │
│    (ds100-cli)     │                  │  Single-owner worker + snapshots│
└────────────────────┘                  └───────────────┬────────────────┘
                                                        │
┌────────────────────┐   In-process Arc<Bridge>         ▼
│ ds100-gui (egui)   │ ◄──────────────────► ┌────────────────────────────┐
│ Live / Analyzer /  │                      │ ds100-core Transport Layer │
│ Firmware / Diag    │                      │ • Win32 SPTI / Linux SG_IO │
└────────────────────┘                      │ • Simulator / Storage/DSP  │
                                            └────────────────────────────┘
```

### Workspace Crates

| Crate | Purpose |
| --- | --- |
| [`crates/ds100-core`](crates/ds100-core) | `D1RM`/`DRW1` protocol, Windows SPTI & Linux `SG_IO` transports, macOS volume discovery, simulator, CSV/BMP storage, FFT/DSP analyzer, firmware codec & patcher |
| [`crates/ds100-bridge`](crates/ds100-bridge) | Single-connection device worker thread (`Arc<Vec<u16>>` zero-copy screen snapshots) and Axum HTTP Bridge (`49630..49639`) |
| [`crates/ds100-cli`](crates/ds100-cli) | JSON-first CLI client & headless bridge daemon (`ds100-cli serve`) for AI agents and scripts |
| [`crates/ds100-gui`](crates/ds100-gui) | Dark-themed native desktop UI (`eframe`/`egui`) with async background loading and cached waveform/FFT plots |

---

## Quick Start

### Option A: Download Prebuilt Releases

Download prebuilt archives from [GitHub Releases](https://github.com/zlkent/DS100-Studio/releases) for:
- Windows (`x86_64`)
- Linux (`x86_64`, includes `99-alientek-ds100.rules`)
- macOS Apple Silicon (`aarch64`) & Intel (`x86_64`)

### Option B: Build from Source

Prerequisites: [Rust](https://rustup.rs/) (stable). On Ubuntu/Debian Linux, install GUI development libraries first:

```bash
sudo apt-get update && sudo apt-get install -y \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libssl-dev libgtk-3-dev
```

Build and test:

```bash
git clone https://github.com/zlkent/DS100-Studio.git
cd DS100-Studio

# Run unit & integration tests
cargo test --workspace

# Build optimized release binaries
cargo build --workspace --release
```

Launch GUI (offline simulator demo or real USB hardware):

```bash
# Offline simulator demo (works on Windows, Linux, and macOS)
./target/release/ds100-gui --demo

# Connect to attached DS100 hardware running rle7 firmware
./target/release/ds100-gui
```

*(On Linux, install the udev rule once so non-root users can send `SG_IO` commands:)*

```bash
sudo cp packaging/linux/99-alientek-ds100.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

---

## AI Skill & CLI Examples

With `ds100-gui` running (or headless via `ds100-cli serve --demo`):

```bash
ds100-cli health
ds100-cli connect --mode auto
ds100-cli state                     # Query live oscilloscope, menu & signal generator state
ds100-cli set coupling dc --ch 1    # Configure channel/trigger/menu directly (no screenshots)
ds100-cli siggen --wave square --freq 10000 --amp 2.5 --duty 40
ds100-cli waveform --count 2000     # Read calibrated DMA samples + DSP metrics JSON
ds100-cli action auto
ds100-cli inspect                   # Saves PNG screenshot + prints trace & DSP metrics JSON
ds100-cli files                     # Lists CSV/BMP files on ATK-DSO drive
ds100-cli csv-analyze /path/to/WAVE0001.CSV
```

Install the AI skill by copying [`skills/ds100-oscilloscope/`](skills/ds100-oscilloscope/) to your agent's skills directory.

---

## Documentation

- [User & Troubleshooting Guide (English)](docs/USER_GUIDE.md)
- [使用与故障排查指南 (简体中文)](docs/USER_GUIDE.zh-CN.md)
- [AI Skill, CLI & HTTP Bridge API Reference](docs/AI_SKILL_AND_API.md)
- [Firmware Patching & V5.4 (HW 2.5 / BL 5.0) Port Guide](docs/FIRMWARE_PATCHING.md)

---

## Automated CI & Releases

- Every push/PR to `main` is tested and release-built across **Windows**, **Ubuntu**, and **macOS** via [`.github/workflows/ci.yml`](.github/workflows/ci.yml).
- Pushing a version tag (`v*`, e.g. `v0.1.0`) triggers [`.github/workflows/release.yml`](.github/workflows/release.yml) to build 4 release archives (`windows-x86_64`, `linux-x86_64`, `macos-aarch64`, `macos-x86_64`), generate `SHA256SUMS.txt`, and publish a GitHub Release automatically.

---

## License & Acknowledgments

- All original Rust crates, CLI, HTTP Bridge, documentation, and AI Skill files in this repository are licensed under **GPL-3.0-only** ([LICENSE](LICENSE)).
- The `D1RM`/`DRW1` SCSI protocol specification and upstream `rle7` firmware patch design originate from [HappyAny/DS100-Remote](https://github.com/HappyAny/DS100-Remote) (GPL-3.0-only). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
- Official ALIENTEK DS100 firmware images remain copyright Guangzhou Xingyi Electronic Technology Co., Ltd. (ALIENTEK / 正点原子) and are **never redistributed** in this repository.
