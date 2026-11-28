# Third-Party Notices

This project (`ds100-studio` / `ds100-core` / `ds100-bridge` / `ds100-cli` / `ds100-gui`) is licensed under **GPL-3.0-only** (see `LICENSE`).

## 1. HappyAny/DS100-Remote
- Source: https://github.com/HappyAny/DS100-Remote
- License: GPL-3.0-only
- Components used / ported:
  - The `D1RM` v1 SCSI-over-USB-MSC protocol specification, `DRW1` incremental drawing stream specification, Windows `ATK-DSO` volume/USB identity verification flow, and `INPUT_STATE` / `reported-v1` control semantics.
  - The `rle7` firmware patch files in `assets/firmware/rle7/` (`patch.json` and `rle7-payload.bin`) for official V4.8, and the relocated V5.4 port in `assets/firmware/rle7-v54/` (`patch.json` and `rle7-v54-payload.bin`, build `background-pc-rle7-v54` for HW 2.5 / Bootloader 5.0 / V5.4), which contain binary diffs and compiled hook payloads only and never redistribute the vendor firmware image.

## 2. Official ALIENTEK DS100 Firmware Base
- Official ALIENTEK firmware images (`atk_dso_v_4_8.bin`, SHA-256 `5030073c8ffe006d3727e4c13b80ca4aa89c3898a539ae7d4e4a2bf8bb216776`; and `atk_dso_v_5_4.bin`, SHA-256 `ecaf9f390dd4521f020baed55f90a30e5c85cd65001192732e33ee0e581452eb`) are NOT bundled or redistributed with this project.
- All rights to the original ALIENTEK DS100 firmware remain with its original copyright holder (Guangzhou Xingyi Electronic Technology / ALIENTEK).
- When using the firmware patch wizard, the user supplies their own local base binary copy (required for V5.4) or chooses to fetch the pinned official V4.8 binary from `openedv/Digital-Oscilloscope_DS100`.
- This project is an independent community tool and is not affiliated with or endorsed by ALIENTEK.
