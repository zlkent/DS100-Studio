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
| **HW 2.5 / BL 5.0 / V5.4** | `assets/firmware/rle7-v54/` | Local Official V5.4 (`atk_dso_v_5_4.bin`) | `428,160` B | `ecaf9f390dd4521f020baed55f90a30e5c85cd65001192732e33ee0e581452eb` | `455,040` B | `458,752` B | `1c03f5e478d761a366774320e00a13015216cc9589116d436a55b2154c1001be` | Ported `background-pc-rle7-v54`, **verified on live HW 2.5 / BL 5.0 hardware** |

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
- **Stage Placement & Size Budget**:
  - Appended right after V5.4 base end at `0x08078880` (`Stage 0 idle-fastpath`) through `0x0807F180` (`Stage 12 steady-writer`), omitting uncalled experimental stages (`acquisition-timing`, `native-rearm-timing`) to fit cleanly within 512 KiB Flash (`455,040 B` vs `458,752 B`, **`3,712 B` headroom**).
- **Verification**:
  - Verified all 32 base-image patch points, 12 trampoline `+4` returns, 11 inter-stage hook chains, and full literal-pool relocation with Capstone ARM Thumb-2 disassembly (`0` unshifted V4.8 addresses remaining).
  - Verified live on physical **ALIENTEK DS100 (HW 2.5 / Bootloader 5.0 / V5.4)**: achieves `draw-stream` mode at **~28.8 FPS** and **4.3 ms RTT p50** in DS100 Studio.
