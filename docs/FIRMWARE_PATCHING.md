# Firmware Patching & V5.4 (`HW 2.5 / BL 5.0`) Port Guide

[README](../README.md) | [中文说明](../README.zh-CN.md)

> **Important Legal & Safety Notice**:
> - Official ALIENTEK DS100 firmware binaries are copyright Guangzhou Xingyi Electronic Technology Co., Ltd. (ALIENTEK / 正点原子) and are **never included** in this repository.
> - Only patch diffs (`patch.json`) and compiled open-source remote-service hook payloads (`rle7-payload.bin`, `rle7-v54-payload.bin`) are stored under `assets/firmware/`.
> - **Never flash a firmware build meant for a different hardware/bootloader revision.** Back up your files and keep your stock vendor `.bin` handy before upgrading.

---

## 1. Compatibility & SHA-256 Matrix

| Target Hardware / Bootloader | Patch Directory | Base Firmware Required | Base Size | Base SHA-256 | Output Size | Flash Ceiling (512 KiB) | Target SHA-256 | Status |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **HW 2.4 / BL 4.0 / V4.8** | `assets/firmware/rle7/` | Official V4.8 (auto-fetchable or local) | `427,752` B | `5030073c8ffe006d3727e4c13b80ca4aa89c3898a539ae7d4e4a2bf8bb216776` | `457,344` B | `458,752` B | `23fa1a0fe59254cc1acc3e6591fd0849d432f62136166651be3f5d63496ec13e` | Upstream `background-pc-rle7` |
| **HW 2.5 / BL 5.0 / V5.4** | `assets/firmware/rle7-v54/` | Local Official V5.4 (`atk_dso_v_5_4.bin`) | `428,160` B | `ecaf9f390dd4521f020baed55f90a30e5c85cd65001192732e33ee0e581452eb` | `457,856` B | `458,752` B | `a61ac987918ea0da00513e5ab3f379ad665a864fdbc9fbe60450141d017189c0` | Ported `background-pc-rle7-v54` (`screen`, `input`, `waveform`, `control`), **verified on HW 2.5 / BL 5.0** |

`prepare_rle7_from_base` enforces exact `base_size`, `base_sha256`, `payload_sha256`, every original `before` byte slice, the 512 KiB Flash ceiling (`0x08080000 - 0x08010000 = 458,752 B`), and the final `target_sha256` before writing the output `.bin`.

---

## 2. Generating & Inspecting Patched Firmware

### Using the GUI (`固件向导` Tab)
1. Open the **固件向导** tab in `ds100-gui`.
2. Select **`使用 V5.4 rle7`** (for HW 2.5 / BL 5.0 / V5.4) or **`使用 V4.8 rle7`** (for HW 2.4 / BL 4.0 / V4.8).
3. For V5.4, uncheck auto-download V4.8 (auto-unchecked by clicking `使用 V5.4 rle7`) and select your local official V5.4 `.bin` file.
4. Click **生成并校验 atk_dso.bin**.
5. Optionally use **2. 固件镜像检测** to verify the decoded ARM Cortex-M vector table (`SP=0x2002FF90`, `Reset=0x080107C1`).

### Using `ds100-cli`
```bash
# Inspect an encrypted firmware file
ds100-cli firmware inspect path/to/atk_dso_v_5_4.bin

# Build V5.4 patched firmware from local official V5.4 base
ds100-cli firmware prepare \
  --patch assets/firmware/rle7-v54/patch.json \
  --base path/to/atk_dso_v_5_4.bin \
  --output atk_dso.bin
```

---

## 3. Flashing & Enabling PC Remote Mode

> The DS100 bootloader expects the upgrade filename **`atk_dso.bin`** at the root of the upgrade USB drive.

1. Ensure adequate battery charge and back up personal CSV/BMP files from `ATK-DSO`. Keep a copy of your official stock `.bin` for recovery.
2. Power off the oscilloscope completely. Hold **`A`**, then long-press **`P`** until the independent Bootloader upgrade screen appears, and connect USB to your PC.
3. Copy the verified output file named `atk_dso.bin` to the upgrade drive root, then safely eject the drive.
4. Unplug the USB cable and press **`M`** to flash; wait until the device reports upgrade completion.
5. After booting normally into V5.4, open the **USB menu**, set **`PC Remote at startup`** to **`ON`**, save settings, power off, and reboot.
6. Return to the oscilloscope waveform view, plug in USB, and click **连接设备** in **DS100 Studio**.

### Bootloader Recovery
If anything goes wrong after flashing, hold **`A` + long-press `P`** from power-off to re-enter the standalone Bootloader, copy your original stock `.bin` renamed to `atk_dso.bin`, safely eject, unplug USB, and press **`M`** to restore factory firmware.

---

## 4. Technical Summary of the V5.4 Relocation Port (`rle7-v54`)

Official V5.4 (`428,160 B`) grew `+408` bytes compared to V4.8 (`427,752 B`), shifting multiple Flash code sections and `.data`/`.bss` SRAM globals while retaining the exact same 128-byte block obfuscation cipher (`block[22]`) and vector table:

- **Flash Shifts Located & Re-linked**:
  - `0x08010000 .. 0x0802D457`: delta `+0`
  - `0x08030580 .. 0x080306D2`: delta `+0x80` (`+128 B`)
  - `0x08035AD4 .. 0x08042DA5`: delta `+0x90` (`+144 B`)
  - `0x0804523C .. 0x08048925`: delta `+0xC0` (`+192 B`)
  - `0x0804C64F .. 0x0804C65B`: delta `+0xBC` (`+188 B`)
  - `0x0804E01C .. 0x0804E0FB`: delta `+0xC0` (`+192 B`)
  - Waveform widget vtable (`0x08072840 -> 0x080729E0`): delta `+0x1A0` (`+416 B`)
- **SRAM Shifts**:
  - `USB_ACTIVE` / `USB_FLAG` (`0x200213F0 -> 0x200213F4`), `BOT_STATE`/`USB_STATE` (`+4`), `NATIVE_TICKS` (`0x20027E90 -> 0x20027E94`), capture ready flag ptr (`0x20027E98 -> 0x20027E9C`), heap bounds (`+4`), while `0x2002BEA4..0x2002FFFF` (LCD DMA descriptors, SCSI buffers, initial SP `0x2002FF90`) remained at `+0`.
- **V5.4 Enhancements (`WAVE_READ` + `CMD_CONTROL` + Trilingual USB Menu)**:
  - **Native Hardware Waveform Data Stream (`CMD_WAVE_READ`, command `3`)**: Reads DMA ring buffers via the active capture `vtable[1]` across all 4 DMA/interleave modes along with `scope + 0x1c` sampling rate and channel calibration (`cal_a` / `cal_b`), with continuous `RUN`-mode ring fallback (`desc[0] == 0 -> ring_len`) and 200 MSa/s 4-way interleave even/odd LSB offset equalization (`vtable3`), returning the 40-byte header + calibrated channel-major `u8` samples directly.
  - **Direct Structured Control (`CMD_CONTROL`, command `10`)**: Exposes screenshot-free readback (64-byte state snapshot) and 21 direct hardware setter actions (`timebase_ui`, channel enable, V/div, AC/DC coupling, 1X/10X/100X probe, offset, invert, trigger mode/source/edge/level, Max Speed, timebase mode, built-in Signal Generator waveform/frequency/duty/amplitude, UI language, persistence, math/FFT mode, and backlight).
  - **Physical `M`-Key Menu Heap Protection**: Frees any active `DRW1` draw queue (`ds100_stream_stop_local`) whenever the native key reader observes a physical `M` key edge, blocks `DRW1` queue allocation while `M` is pressed, and enforces a 16 KiB stock-heap reserve so opening on-device settings/submenus falls back cleanly to zero-heap `CMD_SCREEN_STREAM` without exhausting stock UI allocations.
  - **Automatic USB Menu Localization**: Reads the active DS100 language setting (`0x20020019`: `0 = 简体中文`, `1 = 繁體中文`, `2 = English`) dynamically using glyphs verified against V5.4's built-in font table (`0x08062E8C`), automatically switching the on-device USB settings menu title, options, status messages, and wheel/key hints to match the oscilloscope UI language.
  - **USB Hot-Unplug & Re-Enumeration Recovery**: Fixes V5.4 OTG_FS `USBRST` (`EP1 IN`/`OUT` active disable, all TX/RX FIFO flush, `USBAEP`/`DATA0` reset), `BOMSR 0xFF` (`EP1` + `TXFIFO1` reset without touching `TXFIFO0`), removes the `CLEAR_FEATURE` unconditional `EP1 IN` stall bug (`0x080458C2`), and guards `service_pending_request` / `ds100_stream_tick` on `USB_STATUS == 3` (`USBD_CONFIGURED`) so unplugging mid-stream and re-plugging without rebooting the DS100 cleanly re-enumerates `ATK-DSO`. Uses a 16-entry nibble CRC-32 table in `fast_crc.c` to fit well inside Flash.
- **Stage Placement & Size Budget**:
  - Appended right after V5.4 base end at `0x08078880` (`Stage 0 idle-fastpath`) through `0x0807FC4C` (`Stage 12 steady-writer`), omitting uncalled experimental stages (`acquisition-timing`, `native-rearm-timing`) to fit cleanly within 512 KiB Flash (`457,856 B` vs `458,752 B`, **`896 B` headroom**).
- **Verification**:
  - Verified all 35 base-image patch points, 12 trampoline `+4` returns, 11 inter-stage hook chains, and full literal-pool relocation with Capstone ARM Thumb-2 disassembly (`0` unshifted V4.8 addresses remaining).
  - Verified live on physical **ALIENTEK DS100 (HW 2.5 / Bootloader 5.0 / V5.4)**: achieves `draw-stream` mode at **~28.8 FPS** and **4.3 ms RTT p50** in DS100 Studio.
