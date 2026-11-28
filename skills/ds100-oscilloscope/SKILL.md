---
name: ds100-oscilloscope
description: >-
  Control and inspect the ALIENTEK DS100 (正点原子 DS100) Mini Digital Oscilloscope via ds100-cli and the local ds100-bridge HTTP API.
  Use during hardware debugging to adjust oscilloscope parameters (auto-set, timebase, vertical scale, channel, offset, run/pause), capture 480x320 screen frames for visual inspection, read live/simulated waveforms, and analyze exported CSV waveforms (Vpp, Vrms, frequency, duty cycle, rise/fall time, overshoot, FFT spectrum, THD, and anomaly detection).
  Trigger on: "DS100", "示波器", "正点原子示波器", "看波形", "调示波器", "测波形", "oscilloscope", "waveform", "电源纹波", "PWM测量".
---

# ALIENTEK DS100 Oscilloscope AI Skill

Use this skill to operate the **DS100 Studio** Rust host application (`ds100-gui` / `ds100-cli` / `ds100-bridge`) so you can **adjust DS100 parameters**, **capture and visually inspect the oscilloscope screen**, and **extract quantitative DSP waveform measurements** while debugging hardware.

## Architecture (Single-Connection Shared Bridge)

Because Windows USB MSC SCSI access to `ATK-DSO` is exclusive to a single process, the host GUI (`ds100-gui`) embeds a local HTTP bridge (`127.0.0.1:49630..=49639`). Both the GUI and `ds100-cli` share the same device worker without USB contention:

```text
┌───────────┐   CLI / HTTP    ┌──────────────────┐   SPTI SCSI (0xC0)   ┌───────────────┐
│ AI Agent  │ ◄─────────────► │ ds100-bridge     │ ◄──────────────────► │ ALIENTEK      │
│ (ds100-cli│  127.0.0.1:     │ (embedded in     │   or Simulator /     │ DS100         │
│  or curl) │  49630..49639   │  ds100-gui/serve)│   ATK-DSO CSV Drive  │ (rle7 / Stock)│
└───────────┘                 └──────────────────┘                      └───────────────┘
```

## Locating `ds100-cli`

Prefer `ds100-cli` in `PATH`, or use the built release binary at `<repo>/target/release/ds100-cli.exe` on Windows (`<repo>/target/release/ds100-cli` on Linux/macOS), or run `cargo run --release -p ds100-cli --`.

## Hardware Debugging Loop (Recommended Workflow)

### 1. Discover or Start the Bridge
First check if `ds100-gui` or a headless bridge is already running:
```powershell
ds100-cli health
```
If no bridge is running, start headless mode in the background (or ask the user to launch `ds100-gui`):
- For real USB hardware (with `rle7` / `R11` firmware + `PC Remote at startup: ON`):
  ```powershell
  Start-Process -WindowStyle Hidden ds100-cli -ArgumentList "serve"
  ```
- For offline testing / simulation:
  ```powershell
  Start-Process -WindowStyle Hidden ds100-cli -ArgumentList "serve","--demo"
  ```
Wait 1–2 seconds and re-run `ds100-cli health`.

### 2. Connect to Device (If `connected: false`)
```powershell
ds100-cli connect --mode auto
# Or explicitly:
ds100-cli connect --mode usb
ds100-cli connect --mode simulator
```

### 3. Inspect Screen + Trace + Waveform in One Shot
Run `inspect` to save a crisp PNG screenshot and receive structured JSON (screen trace summary, live waveform DSP metrics if supported, device info, and diagnostics):
```powershell
ds100-cli inspect
```
Then **use `read_file` on the returned `screenshot.path`** to visually examine the 480×320 oscilloscope display (timebase, vertical scale, trigger level, waveform shape, ringing, clipping, noise, or menu state).

> **Firmware Capability (`rle7-v54` vs upstream `rle7`)**:
> - **V5.4 (`rle7-v54`)** supports `DRW1` screen streaming, `INPUT_STATE`, **native hardware waveform data streaming (`CMD_WAVE_READ`, capability `"waveform"`)**, AND **direct structured oscilloscope/menu/signal-generator control (`CMD_CONTROL`, capability `"control"`)**.
> - **IMPORTANT — Prefer Direct APIs Over Screenshot-Into-Menu Scraping**: Always read and configure oscilloscope settings (`timebase_ui`, `vdiv`, `coupling`, `probe`, `offset`, `invert`, `trigger_*`, `max_speed`, `timebase_mode`, `lang`, `math_mode`, `persistence`, `backlight`) and built-in Signal Generator (`siggen`) via `ds100-cli state`, `ds100-cli set ...`, `ds100-cli siggen ...` (or HTTP `GET /state`, `POST /control`, `POST /siggen`), and capture quantitative waveform measurements via `ds100-cli waveform`. Never navigate on-screen menus via screenshots + keystrokes when `"control"` is available!
> - **Upstream V4.8 (`rle7`)** supports `DRW1` screen streaming + `INPUT_STATE` controls (`action` / `input`), while `waveform`/`control` may report unsupported (`inspect` + CSV analysis can be used as fallback).

### 4. Read State, Configure Parameters & Built-in Signal Generator (Direct `CMD_CONTROL`)
Query complete oscilloscope + menu + signal generator state without taking any screenshot:
```powershell
ds100-cli state
```
Configure scope/channel/trigger/menu parameters directly (no menu navigation):
```powershell
ds100-cli set timebase_ui 12                 # Set timebase UI index directly
ds100-cli set ch_enable on --ch 1            # Enable/disable CH A (--ch 1) or CH B (--ch 2)
ds100-cli set vdiv 4 --ch 1                  # Set CH A vertical V/div index (0..12)
ds100-cli set coupling dc --ch 1             # Set coupling: ac | dc
ds100-cli set probe 10x --ch 1               # Set probe ratio: 1x | 10x | 100x
ds100-cli set offset 0 --ch 1                # Set vertical offset ticks
ds100-cli set invert off --ch 1              # Invert trace: on | off
ds100-cli set trigger_mode auto              # auto | normal | single
ds100-cli set trigger_source cha             # cha | chb
ds100-cli set trigger_edge rising            # rising | falling
ds100-cli set trigger_level 0                # Set trigger level ticks
ds100-cli set max_speed on                   # Enable/disable 200 MSa/s interleave
ds100-cli set timebase_mode yt               # yt | zoom | roll
ds100-cli set lang zh                        # UI language: zh | zh-tw | en
ds100-cli set math_mode off                  # off | a+b | a-b | a*b | a/b | fft
ds100-cli set persistence off                # off | short | long
ds100-cli set backlight 80                   # Screen backlight 10..100 %
```
Control the built-in Signal Generator (`OUT` port) directly for closed-loop CH A self-testing:
```powershell
ds100-cli siggen --wave square --freq 10000 --amp 2.5 --duty 40
ds100-cli waveform --count 2000 --mask 1
```
Quick physical-key actions (`action auto`, `action run_pause`, etc.) remain available for one-shot AUTO or legacy firmware:
```powershell
ds100-cli action auto                        # Auto-set timebase, scale & trigger
ds100-cli action run_pause                   # Toggle RUN / STOP
```

### 5. Quantitative Analysis of Saved CSV Waveforms
List files on the mounted `ATK-DSO` drive and analyze any `.csv`:
```powershell
ds100-cli files
ds100-cli csv-analyze E:\WAVE0001.CSV
```
The JSON output provides `v_pp`, `v_max`, `v_min`, `v_avg`, `v_rms`, `v_ac_rms`, `freq_hz`, `period_s`, `duty_cycle_pct`, `rise_time_s`, `fall_time_s`, `overshoot_pct`, `dominant_freq_hz`, `thd_pct`, `fft_peaks`, `two_channel.phase_diff_deg`, and automatic `anomalies` warnings.

---

## CLI & HTTP API Quick Reference

### CLI Commands
| Command | Description |
| --- | --- |
| `ds100-cli health` | Discover bridge and print status JSON |
| `ds100-cli serve [--demo \| --drive E:] [--port 49630]` | Start headless HTTP bridge daemon |
| `ds100-cli connect [--mode auto\|usb\|simulator] [--drive E:]` | Connect to USB DS100 or simulator |
| `ds100-cli disconnect` | Disconnect device |
| `ds100-cli info` | Device capabilities, screen mode, diagnostics |
| `ds100-cli state` | Read full direct oscilloscope, menu & signal generator state (`CMD_CONTROL`) |
| `ds100-cli set <PARAM> <VALUE> [--ch 1\|2]` | Direct parameter/menu configuration without screenshots |
| `ds100-cli siggen [--wave ...] [--freq ...] [--amp ...] [--duty ...]` | Configure built-in DS100 signal generator directly |
| `ds100-cli action <NAME> [--repeat N]` | Execute named quick action (`auto`, `run_pause`, etc.) |
| `ds100-cli input [--keys P,A,M,E] [--wheel1 N] [--wheel2 N] [--hold-ms 80]` | Raw key/wheel sequence |
| `ds100-cli screenshot [--out PATH] [--scale 1\|2]` | Capture screen PNG + trace summary |
| `ds100-cli waveform [--count 1024] [--mask 3]` | Read live waveform + DSP metrics |
| `ds100-cli inspect [--out-dir DIR] [--scale 2]` | Combined screenshot + trace + DSP + info |
| `ds100-cli files [--drive E:]` | List `.csv`/`.bmp` files on `ATK-DSO` |
| `ds100-cli csv-analyze <PATH>` | Parse stock/generic CSV & compute DSP/FFT |
| `ds100-cli sim-signal --channel A\|B --kind ... --freq ... --vpp ...` | Configure simulator waveform |
| `ds100-cli firmware inspect <BIN>` | Decode & verify `.bin` firmware metadata |
| `ds100-cli firmware prepare [--patch PATH] [--base PATH] [--output PATH]` | Generate patched `atk_dso.bin` |

### HTTP Bridge Endpoints (`127.0.0.1:49630..49639`)
- `GET /health`
- `POST /connect` (`{"mode":"auto|usb|simulator","drive":null}`)
- `POST /disconnect`
- `GET /info`
- `GET /state`
- `POST /control` (`{"param":"coupling","ch":1,"value":"dc"}` or `{"action":13,"a":2,"b":0,"c":0}`)
- `POST /siggen` (`{"wave":"square","freq_hz":10000,"amp_v":2.5,"duty_pct":50}`)
- `POST /action` (`{"action":"auto","repeat":1}`)
- `POST /input` (`{"keys":["M"],"wheel1":1,"wheel2":0,"hold_ms":80}`)
- `GET /screenshot?scale=2&path=...` | `GET /screenshot.png`
- `GET /waveform?count=1024&mask=3`
- `GET /inspect?scale=2&save_dir=...`
- `GET /files`
- `POST /csv/analyze` (`{"path":"..."}`)
- `POST /simulator/signal`
- `GET /logs`

---

## Hardware Debugging Interpretation Guide
- **Power Rail / LDO / Buck Ripple**: Check `v_avg` (DC rail accuracy), `v_ac_rms` & `v_pp` (ripple amplitude), and `fft_peaks` (switching frequency & harmonics). If ripple > 50–100 mVpp on 3.3 V logic rail, inspect decoupling capacitors / inductor saturation.
- **PWM / Gate Drive**: Check `freq_hz`, `duty_cycle_pct`, `rise_time_s`, `fall_time_s`, and `overshoot_pct`. High overshoot (>15%) indicates excessive probe ground lead inductance or missing gate resistor.
- **Clipping / Saturation**: If `clipping_suspected: true` or `trace_summary.ch_a.near_rail_clipping: true`, send `ds100-cli action range_up` to increase V/div before judging amplitude.
- **Flat Line / Unconnected Probe**: If `v_pp < 0.015 V` or `flat_line_suspected: true`, try `action auto` or `action range_down`, and verify probe connection / AC vs DC coupling.

## Safety Rules
- **NEVER** long-hold key `P` via `/input` (`hold_ms > 1000` with `P` held) unless intentionally powering off the oscilloscope.
- **NEVER** open the `ATK-DSO` raw SCSI volume directly when `ds100-gui` or `ds100-cli serve` is already running; always go through the bridge.
- **Firmware Compatibility**:
  - `assets/firmware/rle7/patch.json` is strictly for official V4.8 (HW 2.4 / Bootloader 4.0).
  - `assets/firmware/rle7-v54/patch.json` is ported & verified for HW 2.5 / Bootloader 5.0 / V5.4 hardware (`ecaf9f39...`, build `background-pc-rle7-v54`, `457,088 B` <= 512 KiB flash ceiling, `"capabilities":["screen","input","waveform"]`, ~28.8 FPS `draw-stream` + live `WAVE_READ` + auto ZH/EN USB menu). Always advise the user to back up personal waveforms and keep official `atk_dso_v_5_4.bin` ready for bootloader recovery (`A + long-press P`).
