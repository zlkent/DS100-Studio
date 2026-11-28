# DS100 Studio — User & Troubleshooting Guide

[简体中文](USER_GUIDE.zh-CN.md) | English | [Back to README](../README.md)

---

## 1. Prerequisites & Building

### Windows 10 / 11
- No extra USB driver is needed. Windows uses built-in SCSI Pass-Through Interface (**SPTI**) over the USB Mass Storage (`ATK-DSO`) volume.
- To build from source: install [Rustup](https://rustup.rs/) (`x86_64-pc-windows-msvc`) and run:
  ```powershell
  cargo test --workspace
  cargo build --workspace --release
  ```
- Binaries are written to `target\release\ds100-gui.exe` and `target\release\ds100-cli.exe`.

### Linux (`x86_64`)
1. Install system dependencies (for `eframe`/`egui` & TLS):
   ```bash
   sudo apt-get update && sudo apt-get install -y \
     libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
     libxkbcommon-dev libssl-dev libgtk-3-dev
   ```
2. Install udev permissions so non-root users can send vendor SCSI `SG_IO` ioctls to the DS100 (`28e9:028f`):
   ```bash
   sudo cp packaging/linux/99-alientek-ds100.rules /etc/udev/rules.d/
   sudo udevadm control --reload-rules && sudo udevadm trigger
   ```
   Replug the DS100 USB cable if it was already connected.

### macOS (`aarch64` / `x86_64`)
1. Run `cargo test --workspace && cargo build --workspace --release`.
2. Supported out of the box on macOS:
   - Full dark-theme GUI (`ds100-gui --demo`)
   - Built-in interactive signal simulator + AI HTTP Bridge + `ds100-cli`
   - Automatic discovery of `/Volumes/ATK-DSO` for loading `.csv` and `.bmp` exports from stock or patched devices
   - Multi-version `rle7` firmware generation & image inspection
3. Live USB SCSI pass-through (`D1RM`/`DRW1`) is not supported on macOS because Apple's `IOUSBMassStorageDriver` restricts vendor SCSI CDBs.

---

## 2. GUI Walkthrough

DS100 Studio starts with an embedded HTTP Bridge (`127.0.0.1:49630..49639`) and 4 navigation tabs:

### Tab 1: Live Oscilloscope (`实时示波`)
- **Top Toolbar**:
  - Target selector (`USB (E:\)` / Linux `/dev/sdX` or mount point / `内置仿真器 (Demo)`)
  - Refresh drive button (`↻`, asynchronous scan—never blocks UI)
  - Connect / Disconnect, Pause / Resume Stream (`⏸`/`▶`), PNG Screenshot (`📸`), and clickable `AI Bridge :49630` badge.
- **Left Viewport**: 480×320 RGB565 oscilloscope display mirror with `1:1 原始像素` toggle and hover pixel coordinates.
- **Right Control Panel**:
  - **16 Quick Actions**: `AUTO 自动波形`, `运行 / 暂停`, `切换通道 (E×2)`, `退出 / 回中 (E)`, Timebase `−`/`+`, Vertical Range `−`/`+`, and hold-to-repeat `← / → / ↑ / ↓` position controls.
  - **Native Keypad & Dual Wheels**: Individual single-tap, sticky `按住/松开` hold toggles, and double-tap triggers for keys `P`, `A`, `M`, `E`, plus Wheel I / II buttons and scroll-wheel support.
  - **Simulator Presets** (visible in Simulator mode): 1 kHz Sine + PWM, 3.3 V Power Ripple Anomaly, and 10 kHz 20% Duty PWM.
  - **AI Activity Log**: Live log showing every action performed by GUI or `ds100-cli`/HTTP Bridge.

### Tab 2: Waveform Analyzer (`波形分析`)
- Opens instantly without blocking UI I/O; lazily loads the `10kHz PWM` demo on first visit and refreshes `ATK-DSO` files asynchronously.
- Supports local `.csv` / `.bmp` files as well as direct clicks on files stored on the `ATK-DSO` flash drive.
- **Plot Tabs**: Time Domain (`时域波形` with draggable dual cursors `X1`/`X2`, readout of `Δt` and `1/Δt`), cached FFT Spectrum (`FFT 频谱` in dBV), and BMP Preview (`BMP 截图`).
- **DSP Metrics & Anomaly Card**: Computes `Vpp`, `Vmax/Vmin`, `Vavg/RMS`, `AC RMS` ripple, frequency, duty cycle, rise/fall time, overshoot, THD, dominant FFT peak, two-channel phase delay, and exports JSON reports.

### Tab 3: Firmware Wizard (`固件向导`)
- Auto-detects `assets/firmware/rle7-v54/patch.json` and `assets/firmware/rle7/patch.json` whether launched from repo root or `target/release/`.
- Builds verified `atk_dso.bin` images, inspects encrypted firmware headers/vector tables, and displays the 6-step bootloader flashing checklist. See [Firmware Patching Guide](FIRMWARE_PATCHING.md).

### Tab 4: Diagnostics & Settings (`诊断与设置`)
- Live SCSI telemetry: total request count, total RX bytes, RTT latency (`p50` / `p95` ms), resync count, `STS1` stop reports, and categorized error counters.
- Configurable default PNG screenshot output directory and one-click copy of `ds100-cli` / `curl` commands.

---

## 3. Hardware Identity Security Model

Before sending any vendor `0xC0` SCSI command, `ds100-core` strictly verifies that the target device is a genuine ALIENTEK DS100 so accidental commands are never sent to another hard disk or USB flash drive:

| Check | Windows Native Win32 (`kernel32` + `setupapi` + `cfgmgr32`) | Linux Native Sysfs |
| --- | --- | --- |
| Drive Type / Label | `DRIVE_REMOVABLE` & volume label `ATK-DSO` | `/sys/block/sd*` mounted or raw `/dev/sdX` |
| Single Physical Disk | `IOCTL_STORAGE_GET_DEVICE_NUMBER` & `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS == 1` | Single block disk node |
| Size | `IOCTL_DISK_GET_DRIVE_GEOMETRY_EX` == `16,777,216` B (16 MiB) | `/sys/block/sd*/size == 32768` sectors |
| Inquiry Vendor/Model | `SPDRP_FRIENDLYNAME` == `ATK DSO100 USB Device` | `vendor == "ATK"`, `model` starts with `DSO100` |
| USB Parent ID & Serial | `VID_28E9&PID_028F\ATK-DSO-V1.0.0` | `idVendor == 28e9`, `idProduct == 028f`, `serial == ATK-DSO-V1.0.0` |

---

## 4. Troubleshooting

1. **No `ATK-DSO` drive appears / Connection says stock firmware rejected command**:
   - Ensure the DS100 has `rle7` or `R11` firmware installed (stock firmware does not serve `D1RM` SCSI commands).
   - On the oscilloscope, go to the **USB menu**, enable **`PC Remote at startup: ON`**, save settings, power off, and power back on before connecting USB.
2. **Error opening `ATK-DSO` volume while another app is connected**:
   - Windows SPTI and Linux `SG_IO` allow only one active SCSI remote session cleanly. Keep `ds100-gui` open and let `ds100-cli` / AI tools talk through the embedded HTTP Bridge instead of opening the drive directly.
3. **Linux `Permission denied opening /dev/sdX for SG_IO`**:
   - Install `packaging/linux/99-alientek-ds100.rules` into `/etc/udev/rules.d/` and reload udev rules, then replug USB.
4. **Screen freezes or shows black lines on USB drive file open**:
   - When connected over USB remote stream, opening a file on `ATK-DSO` competes slightly with display refresh; DS100 Studio pauses non-live texture uploads outside the Live tab and loads files asynchronously to keep the UI responsive.
