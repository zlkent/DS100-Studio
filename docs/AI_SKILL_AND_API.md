# AI Skill, `ds100-cli` & HTTP Bridge API Reference

[README](../README.md) | [中文说明](../README.zh-CN.md)

---

## 1. Installing the AI Skill

Copy [`skills/ds100-oscilloscope/`](../skills/ds100-oscilloscope/) into your AI agent's skill directory:
- **Antigravity**: `~/.gemini/config/skills/ds100-oscilloscope/`
- **Claude Code / Codex / Open-compatible**: `~/.agents/skills/ds100-oscilloscope/` (or workspace `.claude/skills/`)

Make sure `ds100-cli` and `ds100-gui` are built (`cargo build --workspace --release`) and optionally added to `PATH`.

---

## 2. Recommended AI Hardware Debugging Loop

1. **Discover Bridge**: Run `ds100-cli health`. If not running, ask the user to start `ds100-gui` or start headless mode: `ds100-cli serve` (or `ds100-cli serve --demo`).
2. **Connect**: If `"connected": false`, run `ds100-cli connect --mode auto`.
3. **One-Shot Visual + Quantitative Inspection**: Run `ds100-cli inspect`, then inspect the returned `screenshot.path` PNG image directly with vision/file reading AND evaluate the returned `trace_summary` / `waveform.analysis` metrics.
4. **Adjust Oscilloscope Parameters**: Use `ds100-cli action <name> [--repeat N]` (e.g., `auto`, `time_down`, `range_up`, `channel`, `run_pause`), then re-run `ds100-cli inspect` to confirm the updated trace.
5. **High-Precision CSV DSP Analysis**: When the user saves a capture on the `ATK-DSO` flash drive, run `ds100-cli files` + `ds100-cli csv-analyze <path>` to extract physical voltage/timing metrics and FFT harmonics.

> **Note on `rle7` firmware**: `rle7` streams the 480×320 screen (`DRW1`) and accepts remote keys/wheels (`INPUT_STATE`) while reporting `waveform.supported = false`. In `rle7` mode, inspect via `ds100-cli inspect` (PNG + `trace_summary`) and exported `.csv` captures via `ds100-cli csv-analyze`.

---

## 3. `ds100-cli` Command Reference

Global flag: `--url <URL>` (override bridge discovery on `127.0.0.1:49630..=49639`).

| Command | Arguments / Flags | Description |
| --- | --- | --- |
| `health` | — | Query bridge status & capabilities |
| `serve` | `--demo`, `--drive <ROOT>`, `--port <PORT>` | Start headless HTTP bridge daemon |
| `connect` | `--mode <auto\|usb\|simulator>`, `--drive <ROOT>` | Connect device or simulator |
| `disconnect` | — | Disconnect active session |
| `info` | — | Fetch `DeviceInfo`, `screen_mode`, diagnostics, and simulator state |
| `action` | `<NAME>`, `--repeat <N>` | Execute named quick action (see below) |
| `input` | `--keys P,A,M,E`, `--wheel1 <I16>`, `--wheel2 <I16>`, `--hold-ms <U64>` | Send low-level button mask & wheel deltas |
| `screenshot` | `--out <PATH>`, `--scale <1..4>` | Capture 480×320 PNG (optionally scaled) + trace summary |
| `waveform` | `--count <U16>`, `--mask <1..3>` | Read live waveform samples & DSP analysis (when supported) |
| `inspect` | `--out-dir <DIR>`, `--scale <1..4>` | Combined screenshot PNG + trace summary + waveform + info |
| `files` | `--drive <ROOT>` | List `.csv`/`.bmp` files on `ATK-DSO` (falls back to direct scan if bridge offline) |
| `csv-analyze` | `<PATH>` | Offline DSP + FFT analysis of stock or generic oscilloscope CSV |
| `sim-signal` | `--channel <a\|b>`, `--kind <sine\|square\|pwm\|triangle\|noisy-sine>`, `--freq <HZ>`, `--vpp <V>`, `--offset <V>`, `--duty <PCT>`, `--noise <VRMS>`, `--phase <DEG>` | Reconfigure simulator signal generator |
| `firmware inspect` | `<BIN_PATH>` | Decode obfuscated `.bin`, verify SHA-256 & ARM Cortex-M vector table |
| `firmware prepare` | `--patch <JSON>`, `--base <BIN>`, `--output <BIN>` | Apply verified patch manifest + payload and verify target SHA-256 |

### Supported `QuickActionId` Slugs
- **Primary**: `auto`, `run_pause` (`run`/`pause`), `channel` (`ch`), `center_exit` (`exit`/`center`)
- **Scaling**: `time_down` (`time-`), `time_up` (`time+`), `range_down` (`range-`), `range_up` (`range+`)
- **Positioning**: `left`, `right`, `up`, `down`
- **Double-Taps**: `double_p`, `double_a`, `double_m`, `double_e`

---

## 4. HTTP Bridge API (`127.0.0.1:49630..49639`)

All endpoints return JSON (except `/screenshot.png`, which returns `image/png`).

| Method & Path | Request / Query | Response Summary |
| --- | --- | --- |
| `GET /health` | — | `{ service, version, port, connected, mode, drive, streaming, screen_mode, frame_id, fps, capabilities, last_error }` |
| `POST /connect` | `{"mode":"auto\|usb\|simulator","drive":null}` | `{ mode, drive, device_info }` |
| `POST /disconnect` | `{}` | `{ "ok": true }` |
| `GET /info` | — | `{ connected, mode, drive, device_info, diagnostics, sim_state }` |
| `POST /action` | `{"action":"auto","repeat":1}` | `{ ok, action, repeat, elapsed_ms, frame_id, sim_state }` |
| `POST /input` | `{"keys":["E"],"wheel1":1,"wheel2":0,"hold_ms":80}` or `{"steps":[...]}` | `{ ok, frame_id, sim_state }` |
| `GET /screenshot` | `?scale=2&path=...` | `{ path, width, height, scale, frame_id, screen_mode, trace_summary }` |
| `GET /screenshot.png` | `?scale=1` | Raw PNG bytes (`Content-Type: image/png`) |
| `GET /waveform` | `?count=1024&mask=3` | `{ supported, reason, analysis, raw, trace_summary }` |
| `GET /inspect` | `?scale=2&save_dir=...` | `{ mode, screenshot, waveform, device_info, diagnostics, sim_state }` |
| `GET /files` | `?drive=...` | `{ drive, files: [{ name, path, kind, size_bytes }] }` |
| `POST /csv/analyze` | `{"path":"..."}` | `{ format, source, sample_rate_hz, sample_count, analysis }` |
| `POST /simulator/signal` | `{ channel, kind, freq_hz, vpp, offset_v, duty_pct, noise_vrms, phase_deg }` | Updated `SimulatorStateSnapshot` |
| `GET /logs` | — | Array of recent `ActivityEntry` (`timestamp`, `source`, `message`, `ok`) |

---

## 5. AI Agent Safety Rules

1. **Do NOT long-hold `P`** (`hold_ms > 1000` with key `"P"`) unless explicitly asked to power off the oscilloscope.
2. **Never bypass the bridge** to open the raw USB volume while `ds100-gui` or `ds100-cli serve` is running.
3. **Never confuse V4.8 and V5.4 firmware patches** when helping a user prepare firmware updates.
