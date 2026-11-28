//! ds100-cli: AI-friendly JSON CLI & headless HTTP bridge daemon for ALIENTEK DS100.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use ds100_bridge::http_api::start_http_bridge;
use ds100_bridge::{BridgeController, BRIDGE_PORT_END, BRIDGE_PORT_START};
use ds100_core::{
    analyze_waveform, download_official_v48, find_atk_drives, inspect_firmware_image, load_csv,
    prepare_rle7_from_base, QuickActionId, SignalKind,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "ds100-cli", version, about = "ALIENTEK DS100 CLI & AI Skill bridge client")]
struct Cli {
    /// Override bridge URL (default: auto-discover 127.0.0.1:49630..49639)
    #[arg(long, global = true)]
    url: Option<String>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Check running DS100 HTTP bridge health
    Health,
    /// Start headless DS100 HTTP bridge daemon
    Serve {
        /// Connect in interactive simulator mode on startup
        #[arg(long)]
        demo: bool,
        /// Connect to a specific ATK-DSO drive on startup (e.g. E:)
        #[arg(long)]
        drive: Option<String>,
        /// Preferred HTTP port (default: auto 49630..49639)
        #[arg(long)]
        port: Option<u16>,
    },
    /// Connect to DS100 USB device or simulator
    Connect {
        #[arg(long, default_value = "auto")]
        mode: String,
        #[arg(long)]
        drive: Option<String>,
    },
    /// Disconnect current device
    Disconnect,
    /// Query device info and protocol diagnostics
    Info,
    /// Query full direct oscilloscope & signal generator state (CMD_CONTROL)
    State,
    /// Set an oscilloscope or menu parameter directly via CMD_CONTROL (no screenshots)
    Set {
        /// Parameter name: timebase_ui, ch_enable, vdiv, coupling, probe, offset, invert, trigger_mode, trigger_edge, trigger_source, trigger_level, max_speed, timebase_mode, lang, persistence, math_mode, backlight
        param: String,
        /// Parameter value (e.g. dc/ac, 1x/10x/100x, auto/normal/single, rising/falling, zh/en, or numeric)
        value: String,
        /// Target channel (1=CH A, 2=CH B) for per-channel parameters
        #[arg(long)]
        ch: Option<u8>,
    },
    /// Configure built-in DS100 signal generator directly via CMD_CONTROL
    Siggen {
        /// Waveform: off, sine, square, triangle, sawtooth
        #[arg(long)]
        wave: Option<String>,
        /// Frequency in Hz
        #[arg(long)]
        freq: Option<u32>,
        /// Peak amplitude in Volts (0.1..3.0)
        #[arg(long)]
        amp: Option<f32>,
        /// Duty cycle in percent (1..99, square wave)
        #[arg(long)]
        duty: Option<f32>,
    },
    /// Execute a named quick action (auto, run_pause, channel, center_exit, time_up, time_down, range_up, range_down, left, right, up, down, ...)
    Action {
        name: String,
        #[arg(long, default_value_t = 1)]
        repeat: u32,
    },
    /// Send raw key mask and wheel steps
    Input {
        /// Comma-separated keys among P,A,M,E
        #[arg(long, default_value = "")]
        keys: String,
        #[arg(long, default_value_t = 0)]
        wheel1: i16,
        #[arg(long, default_value_t = 0)]
        wheel2: i16,
        #[arg(long, default_value_t = 80)]
        hold_ms: u64,
    },
    /// Capture current 480x320 screen as PNG and return path + trace summary
    Screenshot {
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value_t = 1)]
        scale: u32,
    },
    /// Read live waveform (when supported) + DSP metrics
    Waveform {
        #[arg(long, default_value_t = 1024)]
        count: u16,
        #[arg(long, default_value_t = 3)]
        mask: u16,
    },
    /// One-shot AI hardware inspection (screenshot + trace summary + waveform DSP + info)
    Inspect {
        #[arg(long)]
        out_dir: Option<PathBuf>,
        #[arg(long, default_value_t = 2)]
        scale: u32,
    },
    /// List CSV/BMP files on ATK-DSO USB drive
    Files {
        #[arg(long)]
        drive: Option<String>,
    },
    /// Analyze an exported DS100 CSV waveform offline or via bridge
    CsvAnalyze {
        path: PathBuf,
    },
    /// Configure simulator test signal for CH A or CH B
    SimSignal {
        #[arg(long, value_enum)]
        channel: SimChannel,
        #[arg(long, value_enum)]
        kind: SimKind,
        #[arg(long)]
        freq: f64,
        #[arg(long)]
        vpp: f64,
        #[arg(long, default_value_t = 0.0)]
        offset: f64,
        #[arg(long, default_value_t = 50.0)]
        duty: f64,
        #[arg(long, default_value_t = 0.01)]
        noise: f64,
        #[arg(long, default_value_t = 0.0)]
        phase: f64,
    },
    /// Firmware patch generation and image inspection tools
    Firmware {
        #[command(subcommand)]
        sub: FirmwareCmd,
    },
}

#[derive(Clone, ValueEnum)]
enum SimChannel {
    A,
    B,
}

#[derive(Clone, ValueEnum)]
enum SimKind {
    Sine,
    Square,
    Pwm,
    Triangle,
    NoisySine,
}

#[derive(Subcommand)]
enum FirmwareCmd {
    /// Generate a patched atk_dso.bin from patch.json and base firmware
    Prepare {
        #[arg(long)]
        patch: Option<PathBuf>,
        #[arg(long)]
        base: Option<PathBuf>,
        #[arg(long, default_value = "firmware-output/atk_dso.bin")]
        output: PathBuf,
    },
    /// Inspect an encrypted atk_dso*.bin image (hash, vector table, strings)
    Inspect {
        path: PathBuf,
    },
}

fn discover_bridge(override_url: Option<&str>) -> Result<String> {
    if let Some(u) = override_url {
        let base = u.trim_end_matches('/').to_string();
        let resp = ureq::get(&format!("{base}/health"))
            .timeout(Duration::from_millis(800))
            .call()
            .with_context(|| format!("Cannot reach DS100 bridge at {base}"))?;
        let val: serde_json::Value = resp.into_json()?;
        if val.get("service").and_then(|s| s.as_str()) != Some("ds100-bridge") {
            bail!("Service at {base} is not ds100-bridge");
        }
        return Ok(base);
    }

    for port in BRIDGE_PORT_START..=BRIDGE_PORT_END {
        let base = format!("http://127.0.0.1:{port}");
        if let Ok(resp) = ureq::get(&format!("{base}/health"))
            .timeout(Duration::from_millis(300))
            .call()
        {
            if let Ok(val) = resp.into_json::<serde_json::Value>() {
                if val.get("service").and_then(|s| s.as_str()) == Some("ds100-bridge") {
                    return Ok(base);
                }
            }
        }
    }
    bail!(
        "No running ds100-bridge found on ports {BRIDGE_PORT_START}..={BRIDGE_PORT_END}. Start `ds100-gui` or `ds100-cli serve --demo` first."
    )
}

fn http_get_json(url: &str) -> Result<serde_json::Value> {
    match ureq::get(url).timeout(Duration::from_secs(20)).call() {
        Ok(resp) => Ok(resp.into_json()?),
        Err(ureq::Error::Status(code, resp)) => {
            let txt = resp.into_string().unwrap_or_default();
            bail!("HTTP {code}: {txt}");
        }
        Err(e) => Err(e.into()),
    }
}

fn http_post_json(url: &str, body: serde_json::Value) -> Result<serde_json::Value> {
    match ureq::post(url)
        .timeout(Duration::from_secs(20))
        .send_json(body)
    {
        Ok(resp) => Ok(resp.into_json()?),
        Err(ureq::Error::Status(code, resp)) => {
            let txt = resp.into_string().unwrap_or_default();
            bail!("HTTP {code}: {txt}");
        }
        Err(e) => Err(e.into()),
    }
}

fn resolve_default_patch() -> PathBuf {
    let candidates = [
        PathBuf::from("assets/firmware/rle7/patch.json"),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("assets/firmware/rle7/patch.json")))
            .unwrap_or_else(|| PathBuf::from("assets/firmware/rle7/patch.json")),
    ];
    for c in candidates {
        if c.exists() {
            return c;
        }
    }
    PathBuf::from("assets/firmware/rle7/patch.json")
}

fn print_json(val: &serde_json::Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(val)?);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let url_ref = cli.url.as_deref();

    match cli.command {
        Commands::Serve { demo, drive, port } => {
            let ctrl = BridgeController::start();
            if demo {
                ctrl.connect("simulator", None, "cli-serve")
                    .await
                    .map_err(|e| anyhow::anyhow!(e))?;
            } else if let Some(d) = drive {
                ctrl.connect("usb", Some(d), "cli-serve")
                    .await
                    .map_err(|e| anyhow::anyhow!(e))?;
            }
            let (bound_port, _handle) = start_http_bridge(Arc::clone(&ctrl), port).await?;
            let snap = ctrl.snapshot();
            print_json(&json!({
                "service": "ds100-bridge",
                "port": bound_port,
                "url": format!("http://127.0.0.1:{bound_port}"),
                "connected": snap.connected,
                "mode": snap.mode,
            }))?;
            tokio::signal::ctrl_c().await?;
            ctrl.shutdown();
            Ok(())
        }
        Commands::Health => {
            let base = discover_bridge(url_ref)?;
            let val = http_get_json(&format!("{base}/health"))?;
            print_json(&val)
        }
        Commands::Connect { mode, drive } => {
            let base = discover_bridge(url_ref)?;
            let val = http_post_json(
                &format!("{base}/connect"),
                json!({ "mode": mode, "drive": drive }),
            )?;
            print_json(&val)
        }
        Commands::Disconnect => {
            let base = discover_bridge(url_ref)?;
            let val = http_post_json(&format!("{base}/disconnect"), json!({}))?;
            print_json(&val)
        }
        Commands::Info => {
            let base = discover_bridge(url_ref)?;
            let val = http_get_json(&format!("{base}/info"))?;
            print_json(&val)
        }
        Commands::State => {
            let base = discover_bridge(url_ref)?;
            let val = http_get_json(&format!("{base}/state"))?;
            print_json(&val)
        }
        Commands::Set { param, value, ch } => {
            let base = discover_bridge(url_ref)?;
            let val = http_post_json(
                &format!("{base}/control"),
                json!({
                    "param": param,
                    "value": value,
                    "ch": ch,
                }),
            )?;
            print_json(&val)
        }
        Commands::Siggen {
            wave,
            freq,
            amp,
            duty,
        } => {
            let base = discover_bridge(url_ref)?;
            let val = http_post_json(
                &format!("{base}/siggen"),
                json!({
                    "wave": wave,
                    "freq_hz": freq,
                    "amp_v": amp,
                    "duty_pct": duty,
                }),
            )?;
            print_json(&val)
        }
        Commands::Action { name, repeat } => {
            let _: QuickActionId = name.parse().map_err(|e: String| anyhow::anyhow!(e))?;
            let base = discover_bridge(url_ref)?;
            let val = http_post_json(
                &format!("{base}/action"),
                json!({ "action": name, "repeat": repeat }),
            )?;
            print_json(&val)
        }
        Commands::Input {
            keys,
            wheel1,
            wheel2,
            hold_ms,
        } => {
            let key_list: Vec<String> = keys
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let base = discover_bridge(url_ref)?;
            let val = http_post_json(
                &format!("{base}/input"),
                json!({
                    "keys": key_list,
                    "wheel1": wheel1,
                    "wheel2": wheel2,
                    "hold_ms": hold_ms
                }),
            )?;
            print_json(&val)
        }
        Commands::Screenshot { out, scale } => {
            let base = discover_bridge(url_ref)?;
            let mut url = format!("{base}/screenshot?scale={scale}");
            if let Some(p) = out {
                let abs = if p.is_absolute() {
                    p
                } else {
                    std::env::current_dir()?.join(p)
                };
                url.push_str(&format!("&path={}", urlencoding_simple(&abs.to_string_lossy())));
            }
            let val = http_get_json(&url)?;
            print_json(&val)
        }
        Commands::Waveform { count, mask } => {
            let base = discover_bridge(url_ref)?;
            let val = http_get_json(&format!("{base}/waveform?count={count}&mask={mask}"))?;
            print_json(&val)
        }
        Commands::Inspect { out_dir, scale } => {
            let base = discover_bridge(url_ref)?;
            let dir = match out_dir {
                Some(d) => {
                    if d.is_absolute() {
                        d
                    } else {
                        std::env::current_dir()?.join(d)
                    }
                }
                None => std::env::temp_dir().join("ds100-inspect"),
            };
            let url = format!(
                "{base}/inspect?scale={scale}&save_dir={}",
                urlencoding_simple(&dir.to_string_lossy())
            );
            let val = http_get_json(&url)?;
            print_json(&val)
        }
        Commands::Files { drive } => {
            if let Ok(base) = discover_bridge(url_ref) {
                let mut url = format!("{base}/files");
                if let Some(d) = drive {
                    url.push_str(&format!("?drive={}", urlencoding_simple(&d)));
                }
                let val = http_get_json(&url)?;
                print_json(&val)
            } else {
                let drives = if let Some(d) = drive {
                    vec![d]
                } else {
                    find_atk_drives()
                };
                let Some(root) = drives.first() else {
                    return print_json(&json!({ "drive": null, "files": [] }));
                };
                let files = ds100_core::find_device_files(std::path::Path::new(root))?;
                print_json(&json!({ "drive": root, "files": files }))
            }
        }
        Commands::CsvAnalyze { path } => {
            let wf = load_csv(&path)?;
            let sr = wf.sample_rate_hz.unwrap_or(1.0);
            let analysis = analyze_waveform(&wf.time_s, &wf.channels, sr);
            print_json(&json!({
                "format": wf.format,
                "source": wf.source,
                "sample_rate_hz": wf.sample_rate_hz,
                "sample_count": wf.sample_count,
                "probe_factors": wf.probe_factors,
                "source_units": wf.source_units,
                "analysis": analysis
            }))
        }
        Commands::SimSignal {
            channel,
            kind,
            freq,
            vpp,
            offset,
            duty,
            noise,
            phase,
        } => {
            let base = discover_bridge(url_ref)?;
            let ch_num = match channel {
                SimChannel::A => 0,
                SimChannel::B => 1,
            };
            let kind_val = match kind {
                SimKind::Sine => SignalKind::Sine,
                SimKind::Square => SignalKind::Square,
                SimKind::Pwm => SignalKind::Pwm,
                SimKind::Triangle => SignalKind::Triangle,
                SimKind::NoisySine => SignalKind::NoisySine,
            };
            let val = http_post_json(
                &format!("{base}/simulator/signal"),
                json!({
                    "channel": ch_num,
                    "kind": kind_val,
                    "freq_hz": freq,
                    "vpp": vpp,
                    "offset_v": offset,
                    "duty_pct": duty,
                    "noise_vrms": noise,
                    "phase_deg": phase
                }),
            )?;
            print_json(&val)
        }
        Commands::Firmware { sub } => match sub {
            FirmwareCmd::Prepare {
                patch,
                base,
                output,
            } => {
                let patch_path = patch.unwrap_or_else(resolve_default_patch);
                let base_bytes = match base {
                    Some(p) => std::fs::read(&p)
                        .with_context(|| format!("Failed to read base firmware: {}", p.display()))?,
                    None => download_official_v48()?,
                };
                let (manifest, target_sha) =
                    prepare_rle7_from_base(&base_bytes, &patch_path, &output)?;
                print_json(&json!({
                    "ok": true,
                    "format": manifest.format,
                    "build": manifest.build,
                    "output": output.to_string_lossy(),
                    "target_size": manifest.target_size,
                    "target_sha256": target_sha,
                    "warning": "Verify your hardware & bootloader revision before flashing atk_dso.bin."
                }))
            }
            FirmwareCmd::Inspect { path } => {
                let report = inspect_firmware_image(&path)?;
                print_json(&serde_json::to_value(report)?)
            }
        },
    }
}

fn urlencoding_simple(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
