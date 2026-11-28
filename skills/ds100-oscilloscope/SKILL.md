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
> - **V5.4 (`rle7-v54`)** supports BOTH 480×320 `DRW1` screen streaming + `INPUT_STATE` controls AND **native hardware waveform data streaming (`CMD_WAVE_READ`, capability `"waveform"`)**, so `ds100-cli waveform` and `ds100-cli inspect` return real calibrated DMA samples directly without relying solely on screenshots or CSV export. It also switches the on-device USB menu language automatically (`简体中文` / `繁體中文` / `English`).
> - **Upstream V4.8 (`rle7`)** supports `DRW1` screen streaming + `INPUT_STATE` controls, while `WAVE_READ` (`waveform`) may report `supported: false`. In that case:
>   1. Rely on `inspect` (`screenshot.path` via `read_file` + `trace_summary` pixel metrics); AND/OR
>   2. When the user saves a `.csv` to the `ATK-DSO` flash drive, run `ds100-cli csv-analyze <path>` for exact physical voltage/time/FFT measurements.

### 4. Adjust Oscilloscope Parameters & Re-Inspect
If the signal is off-screen, too dense, too sparse, or untriggered, adjust via `action`:
```powershell
ds100-cli action auto                 # Auto-set timebase, scale & trigger (may take a few seconds)
ds100-cli action time_down --repeat 2 # Zoom in horizontally (smaller time/div)
ds100-cli action time_up --repeat 2   # Zoom out horizontally (larger time/div)
ds100-cli action range_down           # Zoom in vertically (smaller V/div)
ds100-cli action range_up             # Zoom out vertically (larger V/div)
ds100-cli action channel              # Toggle active channel CH A / CH B (double-tap E)
ds100-cli action run_pause            # Toggle RUN / STOP (short-press P)
ds100-cli action center_exit          # Exit menu or quick-center (short-press E)
ds100-cli action left --repeat 2      # Shift waveform left
ds100-cli action right --repeat 2     # Shift waveform right
ds100-cli action up --repeat 2        # Shift waveform up
ds100-cli action down --repeat 2      # Shift waveform down
```
Always call `ds100-cli inspect` (and inspect the new screenshot with `read_file`) after adjusting parameters to verify the result!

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
| `ds100-cli action <NAME> [--repeat N]` | Execute named quick action (16 actions) |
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
