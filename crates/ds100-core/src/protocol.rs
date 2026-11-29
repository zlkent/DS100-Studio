//! DS100 Remote Protocol v1 (D1RM) implementation.
//! Compatible with HappyAny/DS100-Remote rle7 & R11 firmware patches and the built-in simulator.

use crate::diagnostics::Diagnostics;
use crate::drawing::{DrawReplay, DrawingSession, PACKET_SIZE as DRW_PACKET_SIZE};
use crate::transport::Transport;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use thiserror::Error;

pub const SCREEN_WIDTH: usize = 480;
pub const SCREEN_HEIGHT: usize = 320;
pub const MAGIC: [u8; 4] = *b"D1RM";
pub const VERSION: u8 = 1;
pub const HEADER_SIZE: usize = 20;
pub const CDB_SIZE: usize = 16;
pub const SCREEN_TILE_HEADER_SIZE: usize = 16;
pub const WAVE_HEADER_SIZE: usize = 40;
pub const MAX_PAYLOAD: usize = 16384;

pub const CMD_INFO: u8 = 1;
pub const CMD_SCREEN_READ: u8 = 2;
pub const CMD_WAVE_READ: u8 = 3;
pub const CMD_SET_RUN: u8 = 4;
pub const CMD_SCREEN_STREAM: u8 = 5;
pub const CMD_DRAW_PROFILE: u8 = 6;
pub const CMD_LINK_PROBE: u8 = 7;
pub const CMD_INPUT_STATE: u8 = 8;
pub const CMD_DRAW_STREAM: u8 = 9;
pub const CMD_CONTROL: u8 = 10;

pub mod ctrl_action {
    pub const GET_STATE: u16 = 0;
    pub const SET_TIMEBASE_UI: u16 = 1;
    pub const SET_CHANNEL_ENABLE: u16 = 2;
    pub const SET_VDIV: u16 = 3;
    pub const SET_COUPLING: u16 = 4;
    pub const SET_PROBE: u16 = 5;
    pub const SET_OFFSET: u16 = 6;
    pub const SET_INVERT: u16 = 7;
    pub const SET_TRIGGER_MODE: u16 = 8;
    pub const SET_TRIGGER_EDGE: u16 = 9;
    pub const SET_TRIGGER_SRC_LEVEL: u16 = 10;
    pub const SET_MAX_SPEED: u16 = 11;
    pub const SET_TIMEBASE_MODE: u16 = 12;
    pub const SET_GEN_WAVE: u16 = 13;
    pub const SET_GEN_FREQ: u16 = 14;
    pub const SET_GEN_DUTY: u16 = 15;
    pub const SET_GEN_AMP: u16 = 16;
    pub const SET_LANG: u16 = 17;
    pub const SET_PERSISTENCE: u16 = 18;
    pub const SET_MATH_MODE: u16 = 19;
    pub const SET_BACKLIGHT: u16 = 20;
}

pub const FLAG_RESPONSE: u16 = 1;
pub const FLAG_ERROR: u16 = 2;

pub const ENC_RAW565: u8 = 0;
pub const ENC_RLE565: u8 = 1;
pub const ENC_PALETTE_RLE565: u8 = 2;

pub const KEY_P: u8 = 1;
pub const KEY_A: u8 = 2;
pub const KEY_M: u8 = 4;
pub const KEY_E: u8 = 8;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("{0}")]
    Protocol(String),
    #[error("Menu transition requires a fresh drawing baseline: {0}")]
    MenuTransition(String),
    #[error("Drawing stream unavailable: {0}")]
    DrawingUnavailable(String),
    #[error("Resync required: {0}")]
    ResyncRequired(String),
    #[error("Transport error: {0}")]
    Transport(String),
}

impl ProtocolError {
    pub fn is_recoverable_draw(&self) -> bool {
        match self {
            ProtocolError::ResyncRequired(_) => true,
            ProtocolError::Protocol(s) => {
                s.contains("new baseline") || s.contains("inactive")
            }
            _ => false,
        }
    }
}

pub fn is_supported_command(cmd: u8) -> bool {
    (1..=10).contains(&cmd)
}

pub fn make_cdb(command: u8, sequence: u32, args: [u16; 4]) -> Result<[u8; CDB_SIZE], ProtocolError> {
    if !is_supported_command(command) {
        return Err(ProtocolError::Protocol("The command is not supported.".into()));
    }
    let mut cdb = [0u8; CDB_SIZE];
    cdb[0] = 0xC0;
    cdb[1] = command;
    cdb[2] = VERSION;
    cdb[3] = 0;
    cdb[4..8].copy_from_slice(&sequence.to_le_bytes());
    cdb[8..10].copy_from_slice(&args[0].to_le_bytes());
    cdb[10..12].copy_from_slice(&args[1].to_le_bytes());
    cdb[12..14].copy_from_slice(&args[2].to_le_bytes());
    cdb[14..16].copy_from_slice(&args[3].to_le_bytes());
    Ok(cdb)
}

pub fn make_response(
    command: u8,
    sequence: u32,
    payload: &[u8],
    error: bool,
) -> Result<Vec<u8>, ProtocolError> {
    if payload.len() > MAX_PAYLOAD {
        return Err(ProtocolError::Protocol(
            "The response payload exceeds the size limit.".into(),
        ));
    }
    let flags = FLAG_RESPONSE | if error { FLAG_ERROR } else { 0 };
    let crc = crc32fast::hash(payload);
    let mut out = Vec::with_capacity(HEADER_SIZE + payload.len());
    out.extend_from_slice(&MAGIC);
    out.push(VERSION);
    out.push(command);
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&sequence.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

pub fn parse_response(data: &[u8], command: u8, sequence: u32) -> Result<Vec<u8>, ProtocolError> {
    if data.len() < HEADER_SIZE {
        return Err(ProtocolError::Protocol(
            "The response header is incomplete.".into(),
        ));
    }
    if data[0..4] != MAGIC || data[4] != VERSION {
        return Err(ProtocolError::Protocol(
            "The device does not implement remote protocol version 1.".into(),
        ));
    }
    let reply = data[5];
    let flags = u16::from_le_bytes([data[6], data[7]]);
    let seq = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
    let length = u32::from_le_bytes([data[12], data[13], data[14], data[15]]) as usize;
    let crc = u32::from_le_bytes([data[16], data[17], data[18], data[19]]);

    if reply != command
        || seq != sequence
        || (flags & FLAG_RESPONSE) == 0
        || (flags & !(FLAG_RESPONSE | FLAG_ERROR)) != 0
    {
        return Err(ProtocolError::Protocol(
            "The response does not match the request.".into(),
        ));
    }
    if length > MAX_PAYLOAD || data.len() < HEADER_SIZE + length {
        return Err(ProtocolError::Protocol(
            "The response length is invalid.".into(),
        ));
    }
    let payload = &data[HEADER_SIZE..HEADER_SIZE + length];
    if crc32fast::hash(payload) != crc {
        return Err(ProtocolError::Protocol(
            "The response CRC does not match the payload.".into(),
        ));
    }
    if (flags & FLAG_ERROR) != 0 {
        return Err(ProtocolError::Protocol(
            String::from_utf8_lossy(payload).into_owned(),
        ));
    }
    Ok(payload.to_vec())
}

#[derive(Debug, Clone)]
pub struct ScreenTile {
    pub frame_id: u32,
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u16>,
}

pub fn parse_tile(
    payload: &[u8],
    screen_width: usize,
    screen_height: usize,
) -> Result<ScreenTile, ProtocolError> {
    if payload.len() < SCREEN_TILE_HEADER_SIZE {
        return Err(ProtocolError::Protocol(
            "The screen tile header is incomplete.".into(),
        ));
    }
    let frame_id = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    let x = u16::from_le_bytes([payload[4], payload[5]]) as usize;
    let y = u16::from_le_bytes([payload[6], payload[7]]) as usize;
    let width = u16::from_le_bytes([payload[8], payload[9]]) as usize;
    let height = u16::from_le_bytes([payload[10], payload[11]]) as usize;
    let encoding = payload[12];
    let reserved = payload[13];
    let flags = u16::from_le_bytes([payload[14], payload[15]]);

    let count = width.saturating_mul(height);
    if width == 0
        || height == 0
        || x + width > screen_width
        || y + height > screen_height
        || reserved != 0
        || flags != 0
    {
        return Err(ProtocolError::Protocol(
            "The screen tile rectangle is invalid.".into(),
        ));
    }

    let body = &payload[SCREEN_TILE_HEADER_SIZE..];
    let pixels = match encoding {
        ENC_RAW565 => {
            if body.len() != count * 2 {
                return Err(ProtocolError::Protocol(
                    "The RGB565 tile length is invalid.".into(),
                ));
            }
            body.chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect()
        }
        ENC_RLE565 => {
            if body.len() % 4 != 0 {
                return Err(ProtocolError::Protocol(
                    "The RLE tile contains an incomplete run.".into(),
                ));
            }
            let mut out = Vec::with_capacity(count);
            for chunk in body.chunks_exact(4) {
                let run_len = u16::from_le_bytes([chunk[0], chunk[1]]) as usize;
                let value = u16::from_le_bytes([chunk[2], chunk[3]]);
                if run_len == 0 || out.len() + run_len > count {
                    return Err(ProtocolError::Protocol(
                        "The RLE run exceeds the tile size.".into(),
                    ));
                }
                out.resize(out.len() + run_len, value);
            }
            if out.len() != count {
                return Err(ProtocolError::Protocol(
                    "The RLE tile does not contain all pixels.".into(),
                ));
            }
            out
        }
        ENC_PALETTE_RLE565 => {
            if body.is_empty() || !(1..=16).contains(&body[0]) || body.len() < 1 + (body[0] as usize) * 2 {
                return Err(ProtocolError::Protocol("The pixel palette is invalid.".into()));
            }
            let palette_count = body[0] as usize;
            let mut palette = [0u16; 16];
            for (i, item) in palette.iter_mut().enumerate().take(palette_count) {
                let base = 1 + i * 2;
                *item = u16::from_le_bytes([body[base], body[base + 1]]);
            }
            let mut offset = 1 + palette_count * 2;
            let mut out = Vec::with_capacity(count);
            while offset < body.len() {
                let token = body[offset];
                offset += 1;
                let index = (token >> 4) as usize;
                let mut run_len = ((token & 15) + 1) as usize;
                if index >= palette_count {
                    return Err(ProtocolError::Protocol(
                        "The palette index is invalid.".into(),
                    ));
                }
                if (token & 15) == 15 {
                    if offset >= body.len() {
                        return Err(ProtocolError::Protocol(
                            "The palette run is incomplete.".into(),
                        ));
                    }
                    let mut extra = body[offset] as usize;
                    offset += 1;
                    if (extra & 128) != 0 {
                        if offset >= body.len() || !(1..128).contains(&body[offset]) {
                            return Err(ProtocolError::Protocol(
                                "The palette run length is invalid.".into(),
                            ));
                        }
                        extra = (extra & 127) | ((body[offset] as usize) << 7);
                        offset += 1;
                    }
                    run_len = 16 + extra;
                }
                if out.len() + run_len > count {
                    return Err(ProtocolError::Protocol(
                        "The palette run exceeds the tile size.".into(),
                    ));
                }
                out.resize(out.len() + run_len, palette[index]);
            }
            if out.len() != count {
                return Err(ProtocolError::Protocol(
                    "The palette tile does not contain all pixels.".into(),
                ));
            }
            out
        }
        _ => {
            return Err(ProtocolError::Protocol(
                "The screen tile encoding is not supported.".into(),
            ));
        }
    };

    Ok(ScreenTile {
        frame_id,
        x,
        y,
        width,
        height,
        pixels,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveData {
    pub dt_s: f64,
    pub t0_s: f64,
    pub sample_count: usize,
    pub time_s: Vec<f64>,
    pub channels: BTreeMap<u8, Vec<f64>>,
}

pub fn parse_wave(payload: &[u8]) -> Result<WaveData, ProtocolError> {
    if payload.len() < WAVE_HEADER_SIZE {
        return Err(ProtocolError::Protocol(
            "The waveform header is incomplete.".into(),
        ));
    }
    let count = u32::from_le_bytes(payload[0..4].try_into().unwrap()) as usize;
    let mask = u32::from_le_bytes(payload[4..8].try_into().unwrap());
    let dt = f64::from_le_bytes(payload[8..16].try_into().unwrap());
    let t0 = f64::from_le_bytes(payload[16..24].try_into().unwrap());
    let scale_a = f32::from_le_bytes(payload[24..28].try_into().unwrap()) as f64;
    let zero_a = f32::from_le_bytes(payload[28..32].try_into().unwrap()) as f64;
    let scale_b = f32::from_le_bytes(payload[32..36].try_into().unwrap()) as f64;
    let zero_b = f32::from_le_bytes(payload[36..40].try_into().unwrap()) as f64;

    if !(1..=4096).contains(&count)
        || !(1..=3).contains(&mask)
        || !dt.is_finite()
        || !t0.is_finite()
        || !scale_a.is_finite()
        || !zero_a.is_finite()
        || !scale_b.is_finite()
        || !zero_b.is_finite()
        || dt <= 0.0
    {
        return Err(ProtocolError::Protocol(
            "The waveform metadata is invalid.".into(),
        ));
    }

    let enabled: Vec<u8> = [0u8, 1u8]
        .into_iter()
        .filter(|ch| (mask & (1 << ch)) != 0)
        .collect();
    if payload.len() != WAVE_HEADER_SIZE + count * enabled.len() {
        return Err(ProtocolError::Protocol(
            "The waveform sample length is invalid.".into(),
        ));
    }

    let mut channels = BTreeMap::new();
    let scales = [(scale_a, zero_a), (scale_b, zero_b)];
    let raw = &payload[WAVE_HEADER_SIZE..];
    for (row, &ch) in enabled.iter().enumerate() {
        let (scale, zero) = scales[ch as usize];
        let slice = &raw[row * count..(row + 1) * count];
        let volts = slice.iter().map(|&b| (b as f64) * scale + zero).collect();
        channels.insert(ch, volts);
    }
    let time_s = (0..count).map(|i| t0 + (i as f64) * dt).collect();
    Ok(WaveData {
        dt_s: dt,
        t0_s: t0,
        sample_count: count,
        time_s,
        channels,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScopeState {
    pub version: u8,
    pub ch1_enabled: bool,
    pub ch2_enabled: bool,
    pub math_enabled: bool,
    pub active_channels: u8,
    pub trigger_mode: u8,
    pub trigger_source: u8,
    pub trigger_edge: u8,
    pub timebase_mode: u8,
    pub max_speed: u8,
    pub lang: u8,
    pub timebase_ui: i16,
    pub timebase_raw: u8,
    pub ch1_coupling_dc: bool,
    pub ch2_coupling_dc: bool,
    pub ch1_probe: u8,
    pub ch2_probe: u8,
    pub ch1_invert: bool,
    pub ch2_invert: bool,
    pub ch1_vdiv: u8,
    pub ch2_vdiv: u8,
    pub persistence: u8,
    pub ch1_offset: i16,
    pub ch2_offset: i16,
    pub trigger_level: i16,
    pub math_mode: u8,
    pub gen_wave: u8,
    pub gen_freq_hz: u32,
    pub gen_amp_v: f32,
    pub gen_duty_pct: f32,
    pub sample_rate_hz: u32,
    pub backlight_pct: f32,
    pub low_power_dim: u8,
    pub low_power_off: u8,
}

pub fn parse_scope_state(payload: &[u8]) -> Result<ScopeState, ProtocolError> {
    if payload.len() < 48 {
        return Err(ProtocolError::Protocol(
            "The scope state payload is incomplete.".into(),
        ));
    }
    let active_channels = payload[1];
    let duty_x100 = i16::from_le_bytes([payload[36], payload[37]]);
    let backlight_frac = f32::from_le_bytes([payload[42], payload[43], payload[44], payload[45]]);
    Ok(ScopeState {
        version: payload[0],
        ch1_enabled: (active_channels & 1) != 0,
        ch2_enabled: (active_channels & 2) != 0,
        math_enabled: (active_channels & 4) != 0,
        active_channels,
        trigger_mode: payload[2],
        trigger_source: payload[3],
        trigger_edge: payload[4],
        timebase_mode: payload[5],
        max_speed: payload[6],
        lang: payload[7],
        timebase_ui: i16::from_le_bytes([payload[8], payload[9]]),
        timebase_raw: payload[10],
        ch1_coupling_dc: payload[11] != 0,
        ch2_coupling_dc: payload[12] != 0,
        ch1_probe: payload[13],
        ch2_probe: payload[14],
        ch1_invert: payload[15] != 0,
        ch2_invert: payload[16] != 0,
        ch1_vdiv: payload[17],
        ch2_vdiv: payload[18],
        persistence: payload[19],
        ch1_offset: i16::from_le_bytes([payload[20], payload[21]]),
        ch2_offset: i16::from_le_bytes([payload[22], payload[23]]),
        trigger_level: i16::from_le_bytes([payload[24], payload[25]]),
        math_mode: payload[26],
        gen_wave: payload[27],
        gen_freq_hz: u32::from_le_bytes([payload[28], payload[29], payload[30], payload[31]]),
        gen_amp_v: f32::from_le_bytes([payload[32], payload[33], payload[34], payload[35]]),
        gen_duty_pct: duty_x100 as f32 / 100.0,
        sample_rate_hz: u32::from_le_bytes([payload[38], payload[39], payload[40], payload[41]]),
        backlight_pct: (backlight_frac * 100.0).clamp(0.0, 100.0),
        low_power_dim: payload[46],
        low_power_off: payload[47],
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DrawStreamConfig {
    pub command: u8,
    pub packet_bytes: usize,
    pub format: String,
    pub queue_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenStreamConfig {
    pub command: u8,
    pub max_rows: usize,
    pub encoding: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputConfig {
    pub command: u8,
    pub keys: Vec<String>,
    pub wheels: usize,
    pub lease_ms: u64,
    #[serde(default)]
    pub key_ack: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub protocol: u8,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub software: Option<String>,
    #[serde(default)]
    pub hardware: Option<String>,
    #[serde(default)]
    pub build: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    pub screen_width: usize,
    pub screen_height: usize,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub draw_stream: Option<DrawStreamConfig>,
    #[serde(default)]
    pub screen_stream: Option<ScreenStreamConfig>,
    #[serde(default)]
    pub stream_stats: Option<serde_json::Value>,
    #[serde(default)]
    pub input: Option<InputConfig>,
}

pub struct Client<T: Transport> {
    pub transport: T,
    sequence: u32,
    pub diagnostics: Arc<Diagnostics>,
    pub stream_stats_supported: bool,
    pub stream_rows: Option<usize>,
    pub input_supported: bool,
    pub draw_config: Option<DrawStreamConfig>,
    pub draw_session: Option<DrawingSession>,
    pub draw_retry_at: Option<Instant>,
    pub screen_mode: String,
    inputs: Mutex<VecDeque<(u8, i16, i16)>>,
    menu_transition: bool,
    menu_transition_until: Instant,
    pub input_keys: u8,
    pub menu_resets: u64,
    pub modifier_gesture: bool,
    pub fast_modifiers: bool,
    menu_scan: Option<Vec<u16>>,
    menu_scan_tiles: VecDeque<(usize, usize, usize)>,
    menu_readouts_dirty: bool,
    m_wheel_used: bool,
    pub modifier_ready_at: Instant,
    last_input_ack: Instant,
    pub key_ready_at: Instant,
    pub e_pressed_at: Instant,
    e_wheel_used: bool,
    input_readback: bool,
    pub reported_key_ack: bool,
    reported_keys: u8,
    physical_keys: u8,
    e_press_pending: bool,
    pub on_menu_preview: Option<Box<dyn FnMut(&[u16]) + Send>>,
    pub on_input_frame: Option<Box<dyn FnMut(&[u16], f64) + Send>>,
    pub on_draw_sync: Option<Box<dyn FnMut(bool) + Send>>,
}

impl<T: Transport> Client<T> {
    pub fn new(transport: T) -> Self {
        let now = Instant::now();
        Self {
            transport,
            sequence: 0,
            diagnostics: Arc::new(Diagnostics::new()),
            stream_stats_supported: false,
            stream_rows: None,
            input_supported: false,
            draw_config: None,
            draw_session: None,
            draw_retry_at: None,
            screen_mode: "legacy".to_string(),
            inputs: Mutex::new(VecDeque::new()),
            menu_transition: false,
            menu_transition_until: now,
            input_keys: 0,
            menu_resets: 0,
            modifier_gesture: false,
            fast_modifiers: false,
            menu_scan: None,
            menu_scan_tiles: VecDeque::new(),
            menu_readouts_dirty: false,
            m_wheel_used: false,
            modifier_ready_at: now,
            last_input_ack: now,
            key_ready_at: now,
            e_pressed_at: now,
            e_wheel_used: false,
            input_readback: false,
            reported_key_ack: false,
            reported_keys: 0,
            physical_keys: 0,
            e_press_pending: false,
            on_menu_preview: None,
            on_input_frame: None,
            on_draw_sync: None,
        }
    }

    pub fn request_raw(&mut self, command: u8, args: [u16; 4]) -> Result<Vec<u8>, ProtocolError> {
        self.sequence = self.sequence.wrapping_add(1);
        let seq = self.sequence;
        let started = Instant::now();
        let cdb = make_cdb(command, seq, args)?;
        match self.transport.exchange(&cdb) {
            Ok(packet) => {
                let received = packet.len();
                match parse_response(&packet, command, seq) {
                    Ok(payload) => {
                        if command == CMD_DRAW_STREAM && args[0] == 0 && self.stream_stats_supported {
                            if let Err(err) = self.diagnostics.record_stop(&payload) {
                                self.diagnostics.record_request(
                                    started.elapsed().as_secs_f64(),
                                    received,
                                    Some(&err),
                                );
                                return Err(ProtocolError::Protocol(err));
                            }
                        }
                        self.diagnostics
                            .record_request(started.elapsed().as_secs_f64(), received, None);
                        Ok(payload)
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        self.diagnostics.record_request(
                            started.elapsed().as_secs_f64(),
                            received,
                            Some(&msg),
                        );
                        Err(err)
                    }
                }
            }
            Err(err) => {
                let msg = err.to_string();
                self.diagnostics
                    .record_request(started.elapsed().as_secs_f64(), 0, Some(&msg));
                Err(err)
            }
        }
    }

    pub fn request(&mut self, command: u8, args: [u16; 4]) -> Result<Vec<u8>, ProtocolError> {
        if command != CMD_INPUT_STATE {
            self.flush_inputs()?;
            self.renew_input_lease()?;
        }
        if command == CMD_DRAW_STREAM && (args[0] == 1 || args[0] == 2) && self.menu_transition {
            return Err(ProtocolError::MenuTransition(
                "A native menu transition requires a fresh drawing baseline.".into(),
            ));
        }
        if command == CMD_DRAW_STREAM && args[0] == 2 {
            if let Some(session) = &self.draw_session {
                if session.replay.is_none() {
                    return Err(ProtocolError::MenuTransition(
                        "The drawing stream requires a new baseline.".into(),
                    ));
                }
            }
        }
        self.request_raw(command, args)
    }

    pub fn info(&mut self) -> Result<DeviceInfo, ProtocolError> {
        let payload = self.request(CMD_INFO, [0; 4])?;
        let info: DeviceInfo = serde_json::from_slice(&payload).map_err(|_| {
            ProtocolError::Protocol("The device information is not valid UTF-8 JSON.".into())
        })?;
        if info.protocol != VERSION {
            return Err(ProtocolError::Protocol(
                "The device information has no supported protocol version.".into(),
            ));
        }
        if info.screen_width != SCREEN_WIDTH || info.screen_height != SCREEN_HEIGHT {
            return Err(ProtocolError::Protocol(
                "The device screen dimensions are not supported.".into(),
            ));
        }

        self.stream_rows = None;
        self.draw_config = None;
        self.draw_session = None;
        self.draw_retry_at = None;
        self.screen_mode = "legacy".to_string();
        self.menu_transition = false;
        self.input_keys = 0;

        if let Some(draw) = &info.draw_stream {
            if draw.command != CMD_DRAW_STREAM
                || draw.packet_bytes != 4096
                || draw.format != "DRW1"
                || draw.queue_bytes != 16384
            {
                return Err(ProtocolError::Protocol(
                    "The drawing stream configuration is invalid.".into(),
                ));
            }
            self.draw_config = Some(draw.clone());
            self.screen_mode = "draw-stream".to_string();
        }
        if let Some(stream) = &info.screen_stream {
            if stream.command != CMD_SCREEN_STREAM
                || !(1..=16).contains(&stream.max_rows)
                || stream.encoding != "rle565"
            {
                return Err(ProtocolError::Protocol(
                    "The fast screen configuration is invalid.".into(),
                ));
            }
            self.stream_rows = Some(stream.max_rows);
        }
        self.stream_stats_supported = info.stream_stats.is_some();
        if let Some(stats) = &info.stream_stats {
            let valid = stats.get("command").and_then(|v| v.as_u64()) == Some(9)
                && stats.get("action").and_then(|v| v.as_u64()) == Some(0)
                && stats.get("layout").and_then(|v| v.as_str()) == Some("STS1")
                && stats.get("bytes").and_then(|v| v.as_u64()) == Some(64);
            if !valid {
                return Err(ProtocolError::Protocol(
                    "The stream statistics configuration is invalid.".into(),
                ));
            }
        }
        self.input_supported = false;
        self.reported_key_ack = false;
        if let Some(inputs) = &info.input {
            if inputs.command != CMD_INPUT_STATE
                || inputs.keys != ["P", "A", "M", "E"]
                || inputs.wheels != 2
                || inputs.lease_ms != 600
            {
                return Err(ProtocolError::Protocol(
                    "The device input configuration is invalid.".into(),
                ));
            }
            self.input_supported = info.capabilities.iter().any(|c| c == "input");
            match inputs.key_ack.as_deref() {
                None => self.reported_key_ack = false,
                Some("reported-v1") => self.reported_key_ack = true,
                Some(_) => {
                    return Err(ProtocolError::Protocol(
                        "The key acknowledgement format is not supported.".into(),
                    ))
                }
            }
        }
        self.fast_modifiers = info.source.as_deref() == Some("simulator")
            || info.build.as_deref().is_some_and(|b| {
                b.starts_with("background-pc-rle7")
                    || matches!(
                        b,
                        "background-r9-bounded-follow"
                            | "background-r10-input-ready"
                            | "background-r11-input-ack"
                            | "background-r12-usb-pllsai"
                            | "background-r19-minimal-opt"
                            | "background-r20-resilient"
                            | "background-r21-usb-optin"
                            | "background-r22-usb-english"
                            | "background-r23-idle-fastpath"
                    )
            });
        Ok(info)
    }

    pub fn queue_input(&self, keys: u8, wheel1: i16, wheel2: i16) -> Result<(), ProtocolError> {
        if !self.input_supported {
            return Err(ProtocolError::Protocol(
                "The connected firmware has no key and wheel input service.".into(),
            ));
        }
        if keys > 15 || !(-127..=127).contains(&wheel1) || !(-127..=127).contains(&wheel2) {
            return Err(ProtocolError::Protocol(
                "The key mask or wheel delta is invalid.".into(),
            ));
        }
        let mut q = self.inputs.lock().unwrap();
        if q.len() >= 64 {
            return Err(ProtocolError::Protocol(
                "The pending input queue is full.".into(),
            ));
        }
        q.push_back((keys, wheel1, wheel2));
        Ok(())
    }

    pub fn has_pending_input(&self) -> bool {
        !self.inputs.lock().unwrap().is_empty()
    }

    fn send_input(&mut self, keys: u8, wheel1: i16, wheel2: i16) -> Result<(i16, i16), ProtocolError> {
        let payload = self.request_raw(
            CMD_INPUT_STATE,
            [keys as u16, wheel1 as u16, wheel2 as u16, 0],
        )?;
        if payload.len() != 8 {
            return Err(ProtocolError::Protocol(
                "The input acknowledgement length is invalid.".into(),
            ));
        }
        let mask = u16::from_le_bytes([payload[0], payload[1]]);
        let lease = u16::from_le_bytes([payload[2], payload[3]]);
        let pending1 = i16::from_le_bytes([payload[4], payload[5]]);
        let pending2 = i16::from_le_bytes([payload[6], payload[7]]);
        let accepted = if self.reported_key_ack { mask & 15 } else { mask };
        if accepted != keys as u16 || lease != 600 || (self.reported_key_ack && (mask & 0xf000) != 0) {
            return Err(ProtocolError::Protocol(
                "The device did not acknowledge the requested input state.".into(),
            ));
        }
        if self.reported_key_ack {
            self.physical_keys = ((mask >> 4) & 15) as u8;
            self.reported_keys = ((mask >> 8) & 15) as u8;
        }
        let old = self.input_keys;
        self.input_keys = keys;
        let now = Instant::now();
        self.last_input_ack = now;
        if keys != old {
            self.key_ready_at = now + Duration::from_millis(80);
        }
        if (keys & 12) != 0 && keys != old {
            self.modifier_ready_at = now + Duration::from_millis(80);
        }
        if (keys & 4) != 0 && (old & 4) == 0 {
            self.m_wheel_used = false;
        }
        if (keys & 8) != 0 && (old & 8) == 0 {
            self.e_pressed_at = now;
            self.e_wheel_used = false;
            self.e_press_pending = true;
        }
        Ok((pending1, pending2))
    }

    fn wait_native_key_edge(&mut self) -> Result<(), ProtocolError> {
        if !self.reported_key_ack {
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_secs(12);
        while self.reported_keys != (self.input_keys | self.physical_keys) {
            if Instant::now() >= deadline {
                return Err(ProtocolError::Protocol(
                    "The native key controller did not read the requested edge.".into(),
                ));
            }
            self.input_pause(Duration::from_millis(1))?;
            self.send_input(self.input_keys, 0, 0)?;
        }
        if self.e_press_pending && (self.input_keys & 8) != 0 {
            self.e_pressed_at = Instant::now();
            self.e_press_pending = false;
        }
        Ok(())
    }

    pub fn renew_input_lease(&mut self) -> Result<(), ProtocolError> {
        if self.input_keys != 0 && self.last_input_ack.elapsed() >= Duration::from_millis(100) {
            self.send_input(self.input_keys, 0, 0)?;
        }
        Ok(())
    }

    pub fn input_pause(&mut self, duration: Duration) -> Result<(), ProtocolError> {
        let mut remaining = duration;
        while remaining > Duration::from_micros(10) {
            let before = Instant::now();
            self.renew_input_lease()?;
            let (pixels_opt, streaming) = self.poll_draw_active_raw()?;
            if let Some(pixels) = pixels_opt {
                if let Some(cb) = &mut self.on_input_frame {
                    cb(&pixels, before.elapsed().as_secs_f64());
                }
            }
            let spent = before.elapsed();
            let step = if streaming {
                Duration::from_millis(1)
            } else {
                Duration::from_millis(5)
            };
            let rem_after = remaining.saturating_sub(spent);
            let delay = step.min(rem_after);
            if !delay.is_zero() {
                thread::sleep(delay);
            }
            let total = spent + delay;
            remaining = remaining.saturating_sub(total.max(Duration::from_micros(100)));
        }
        Ok(())
    }

    fn poll_draw_active_raw(&mut self) -> Result<(Option<Vec<u16>>, bool), ProtocolError> {
        let ready = self
            .draw_session
            .as_ref()
            .and_then(|s| s.replay.as_ref())
            .is_some_and(|r| r.ready);
        if !ready || self.screen_mode != "draw-stream" {
            return Ok((None, false));
        }
        let payload = match self.request_raw(CMD_DRAW_STREAM, [2, 0, 0, 0]) {
            Ok(p) => p,
            Err(err) if err.is_recoverable_draw() => {
                if let Some(s) = &mut self.draw_session {
                    s.replay = None;
                    s.resyncs += 1;
                }
                self.diagnostics.record_resync(&err.to_string());
                return Ok((None, false));
            }
            Err(err) => return Err(err),
        };
        let count = if payload.len() >= DRW_PACKET_SIZE {
            u32::from_le_bytes(payload[12..16].try_into().unwrap())
        } else {
            0
        };
        let session = self.draw_session.as_mut().unwrap();
        let frames = match session.replay.as_mut().unwrap().apply(&payload) {
            Ok(f) => f,
            Err(err) if err.is_recoverable_draw() => {
                session.replay = None;
                session.resyncs += 1;
                self.diagnostics.record_resync(&err.to_string());
                return Ok((None, false));
            }
            Err(err) => return Err(err),
        };
        let pixels = session.accept_frames(&frames);
        Ok((pixels, count != 0))
    }

    pub fn drain_before_stop(&mut self) -> Result<(), ProtocolError> {
        let ready = self
            .draw_session
            .as_ref()
            .and_then(|s| s.replay.as_ref())
            .is_some_and(|r| r.ready);
        if !ready {
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_millis(300);
        for _ in 0..128 {
            let payload = match self.request_raw(CMD_DRAW_STREAM, [2, 0, 0, 0]) {
                Ok(p) => p,
                Err(err) if err.is_recoverable_draw() => {
                    if let Some(s) = &mut self.draw_session {
                        s.replay = None;
                    }
                    return Ok(());
                }
                Err(err) => return Err(err),
            };
            let count = if payload.len() >= DRW_PACKET_SIZE {
                u32::from_le_bytes(payload[12..16].try_into().unwrap())
            } else {
                0
            };
            let session = self.draw_session.as_mut().unwrap();
            let frames = match session.replay.as_mut().unwrap().apply(&payload) {
                Ok(f) => f,
                Err(err) if err.is_recoverable_draw() => {
                    session.replay = None;
                    return Ok(());
                }
                Err(err) => return Err(err),
            };
            let has_frames = !frames.is_empty();
            session.accept_frames(&frames);
            if has_frames || count == 0 || Instant::now() >= deadline {
                return Ok(());
            }
        }
        Ok(())
    }

    fn prepare_menu_release(&mut self) -> Result<(), ProtocolError> {
        if self.draw_session.is_none() {
            return Ok(());
        }
        self.drain_before_stop()?;
        self.request_raw(CMD_DRAW_STREAM, [0, 0, 0, 0])?;
        if let Some(s) = &mut self.draw_session {
            s.replay = None;
        }
        self.menu_scan = None;
        self.menu_resets += 1;
        self.menu_transition = true;
        self.screen_mode = "menu-readback".to_string();
        self.menu_transition_until = Instant::now() + Duration::from_millis(50);
        Ok(())
    }

    pub fn flush_inputs(&mut self) -> Result<(), ProtocolError> {
        loop {
            let next = {
                let mut q = self.inputs.lock().unwrap();
                q.pop_front()
            };
            let Some((mut keys, mut wheel1, mut wheel2)) = next else {
                return Ok(());
            };
            if self.fast_modifiers {
                let replay_not_ready = self
                    .draw_session
                    .as_ref()
                    .and_then(|s| s.replay.as_ref())
                    .is_some_and(|r| !r.ready);
                if replay_not_ready && (keys != self.input_keys || wheel1 != 0 || wheel2 != 0) {
                    self.inputs.lock().unwrap().push_front((keys, wheel1, wheel2));
                    return Ok(());
                }
                if keys != self.input_keys {
                    let now = Instant::now();
                    if self.key_ready_at > now {
                        self.input_pause(self.key_ready_at - now)?;
                    }
                    if (self.input_keys & 8) != 0 && (keys & 8) == 0 && self.e_wheel_used {
                        let target = self.e_pressed_at + Duration::from_millis(500);
                        let now = Instant::now();
                        if target > now {
                            self.input_pause(target - now)?;
                        }
                    }
                }
                if wheel1 != 0 || wheel2 != 0 {
                    if (keys & 8) != 0 && (wheel1.abs() > 1 || wheel2.abs() > 1) {
                        let a = wheel1.signum();
                        let b = wheel2.signum();
                        self.inputs
                            .lock()
                            .unwrap()
                            .push_front((keys, wheel1 - a, wheel2 - b));
                        wheel1 = a;
                        wheel2 = b;
                    }
                    if (keys & 12) != 0 {
                        if self.input_keys != keys {
                            self.send_input(keys, 0, 0)?;
                            self.wait_native_key_edge()?;
                        }
                        let now = Instant::now();
                        if self.modifier_ready_at > now {
                            self.input_pause(self.modifier_ready_at - now)?;
                        }
                        self.modifier_ready_at = Instant::now();
                    }
                    let mut pending = self.send_input(keys, wheel1, wheel2)?;
                    let mut consumed = false;
                    for _ in 0..100 {
                        if pending.0 == 0 && pending.1 == 0 {
                            consumed = true;
                            break;
                        }
                        self.input_pause(Duration::from_millis(5))?;
                        pending = self.send_input(keys, 0, 0)?;
                    }
                    if !consumed {
                        return Err(ProtocolError::Protocol(
                            "The native GUI did not consume the wheel event.".into(),
                        ));
                    }
                    if (keys & 4) != 0 {
                        self.m_wheel_used = true;
                    }
                    if (keys & 8) != 0 {
                        self.e_wheel_used = true;
                    }
                    if (keys & 12) != 0 {
                        self.menu_readouts_dirty = true;
                    }
                    continue;
                }
                if (self.input_keys & 4) != 0 && (keys & 4) == 0 && !self.m_wheel_used {
                    self.prepare_menu_release()?;
                }
                self.send_input(keys, 0, 0)?;
                self.wait_native_key_edge()?;
                let _ = &mut keys;
                continue;
            }
            if self.draw_session.is_some()
                && !self.modifier_gesture
                && ((keys & 4) != 0 || (self.input_keys & 4) != 0)
            {
                if !self.menu_transition {
                    self.drain_before_stop()?;
                    self.request_raw(CMD_DRAW_STREAM, [0, 0, 0, 0])?;
                    if let Some(s) = &mut self.draw_session {
                        s.replay = None;
                    }
                    self.menu_scan = None;
                    self.menu_resets += 1;
                }
                self.menu_transition = true;
                self.screen_mode = "menu-readback".to_string();
                self.menu_transition_until = Instant::now() + Duration::from_millis(50);
            }
            if (keys & 4) != 0 && (wheel1 != 0 || wheel2 != 0) {
                self.menu_readouts_dirty = true;
            }
            self.send_input(keys, wheel1, wheel2)?;
        }
    }

    pub fn deliver_inputs<F: Fn() -> bool>(&mut self, cancelled: &F) -> Result<(), ProtocolError> {
        while self.has_pending_input() {
            if cancelled() {
                return Err(ProtocolError::Protocol(
                    "The input operation was cancelled.".into(),
                ));
            }
            self.flush_inputs()?;
            if self.has_pending_input() {
                let before = Instant::now();
                if let Some(pixels) = self.screen(cancelled)? {
                    if let Some(cb) = &mut self.on_input_frame {
                        cb(&pixels, before.elapsed().as_secs_f64());
                    }
                }
            }
        }
        Ok(())
    }

    pub fn screen<F: Fn() -> bool>(
        &mut self,
        cancelled: &F,
    ) -> Result<Option<Vec<u16>>, ProtocolError> {
        self.flush_inputs()?;
        let recovery_needed = self.fast_modifiers
            && self.input_keys != 0
            && self
                .draw_session
                .as_ref()
                .is_some_and(|s| s.replay.is_none() && s.last_pixels.is_some());
        if recovery_needed {
            if !self.input_readback {
                self.request_raw(CMD_DRAW_STREAM, [0, 0, 0, 0])?;
                self.menu_scan = None;
                self.input_readback = true;
            }
            self.screen_mode = "input-recovery".to_string();
            return self.menu_readback(cancelled);
        }
        if self.input_readback {
            self.input_readback = false;
            self.menu_scan = None;
        }
        if self.menu_transition
            && (self.input_keys & 4) == 0
            && Instant::now() >= self.menu_transition_until
        {
            self.menu_transition = false;
        }
        if self.draw_config.is_some()
            && !self.menu_transition
            && self.draw_retry_at.is_none_or(|t| Instant::now() >= t)
        {
            if self.draw_session.is_none() {
                self.draw_session = Some(DrawingSession::new());
            }
            self.screen_mode = "draw-stream".to_string();
            match self.draw_next_frame(cancelled) {
                Ok(res) => {
                    self.draw_retry_at = None;
                    return Ok(res);
                }
                Err(ProtocolError::MenuTransition(_)) => return Ok(None),
                Err(ProtocolError::DrawingUnavailable(_)) => {
                    self.draw_session = None;
                    self.draw_retry_at = Some(Instant::now() + Duration::from_millis(800));
                    self.screen_mode = if self.stream_rows.is_some() {
                        "screen-stream".to_string()
                    } else {
                        "legacy".to_string()
                    };
                }
                Err(err) => return Err(err),
            }
        }
        if self.menu_transition {
            self.screen_mode = "menu-readback".to_string();
            if (self.input_keys & 4) != 0 {
                return self.menu_readback(cancelled);
            }
            self.menu_scan = None;
            thread::sleep(Duration::from_millis(2));
            return Ok(None);
        }

        let mut output = vec![0u16; SCREEN_WIDTH * SCREEN_HEIGHT];
        let mut frame_id: Option<u32> = None;

        if let Some(max_rows) = self.stream_rows {
            let mut y = 0usize;
            while y < SCREEN_HEIGHT {
                if cancelled() {
                    return Err(ProtocolError::Protocol(
                        "The screen request was cancelled.".into(),
                    ));
                }
                let height = max_rows.min(SCREEN_HEIGHT - y);
                let payload = self.request(
                    CMD_SCREEN_STREAM,
                    [0, y as u16, SCREEN_WIDTH as u16, height as u16],
                )?;
                let tile = parse_tile(&payload, SCREEN_WIDTH, SCREEN_HEIGHT)?;
                if tile.x != 0 || tile.y != y || tile.width != SCREEN_WIDTH || !(1..=height).contains(&tile.height) {
                    return Err(ProtocolError::Protocol(
                        "The fast screen tile does not match the requested rows.".into(),
                    ));
                }
                match frame_id {
                    None => frame_id = Some(tile.frame_id),
                    Some(fid) if fid != tile.frame_id => {
                        return Err(ProtocolError::Protocol(
                            "The frame identifier changed during the screen scan.".into(),
                        ));
                    }
                    _ => {}
                }
                let start = y * SCREEN_WIDTH;
                let end = start + tile.height * SCREEN_WIDTH;
                output[start..end].copy_from_slice(&tile.pixels);
                y += tile.height;
            }
            return Ok(Some(output));
        }

        for y in (0..SCREEN_HEIGHT).step_by(8) {
            for x in (0..SCREEN_WIDTH).step_by(64) {
                if cancelled() {
                    return Err(ProtocolError::Protocol(
                        "The screen request was cancelled.".into(),
                    ));
                }
                let width = 64usize.min(SCREEN_WIDTH - x);
                let payload =
                    self.request(CMD_SCREEN_READ, [x as u16, y as u16, width as u16, 8])?;
                let tile = parse_tile(&payload, SCREEN_WIDTH, SCREEN_HEIGHT)?;
                if (tile.x, tile.y, tile.width, tile.height) != (x, y, width, 8) {
                    return Err(ProtocolError::Protocol(
                        "The screen tile does not match the requested rectangle.".into(),
                    ));
                }
                match frame_id {
                    None => frame_id = Some(tile.frame_id),
                    Some(fid) if fid != tile.frame_id => {
                        return Err(ProtocolError::Protocol(
                            "The frame identifier changed during the screen scan.".into(),
                        ));
                    }
                    _ => {}
                }
                for row in 0..8 {
                    let dst = (y + row) * SCREEN_WIDTH + x;
                    let src = row * width;
                    output[dst..dst + width].copy_from_slice(&tile.pixels[src..src + width]);
                }
            }
        }
        Ok(Some(output))
    }

    fn draw_next_frame<F: Fn() -> bool>(
        &mut self,
        cancelled: &F,
    ) -> Result<Option<Vec<u16>>, ProtocolError> {
        let idle_start = Instant::now();
        let mut failures = 0u32;
        loop {
            if cancelled() {
                return Err(ProtocolError::Protocol(
                    "The screen request was cancelled.".into(),
                ));
            }
            let start = self
                .draw_session
                .as_ref()
                .is_some_and(|s| s.replay.is_none());
            if start {
                self.notify_draw_sync(true);
                if let Some(s) = &mut self.draw_session {
                    s.replay = Some(DrawReplay::new());
                }
            }
            let was_ready = self
                .draw_session
                .as_ref()
                .and_then(|s| s.replay.as_ref())
                .is_some_and(|r| r.ready);

            let cmd_arg = if start { 1 } else { 2 };
            let result = (|| -> Result<(Vec<u16>, bool, bool), ProtocolError> {
                let payload = self.request(CMD_DRAW_STREAM, [cmd_arg, 0, 0, 0])?;
                let count = if payload.len() >= DRW_PACKET_SIZE {
                    u32::from_le_bytes(payload[12..16].try_into().unwrap())
                } else {
                    0
                };
                let session = self.draw_session.as_mut().unwrap();
                let frames = session.replay.as_mut().unwrap().apply(&payload)?;
                let accepted = session.accept_frames(&frames);
                let is_ready = session.replay.as_ref().is_some_and(|r| r.ready);
                Ok((accepted.unwrap_or_default(), !frames.is_empty(), is_ready && count == 0))
            })();

            match result {
                Ok((pixels, has_frames, idle_empty)) => {
                    if has_frames {
                        self.notify_draw_sync(false);
                        let now = Instant::now();
                        if self.input_keys != 0 && !was_ready {
                            self.key_ready_at = now + Duration::from_millis(80);
                        }
                        if (self.input_keys & 12) != 0 && !was_ready {
                            self.modifier_ready_at = now + Duration::from_millis(80);
                            if (self.input_keys & 8) != 0 {
                                self.e_pressed_at = now;
                            }
                        }
                        return Ok(Some(pixels));
                    }
                    let ready_now = self
                        .draw_session
                        .as_ref()
                        .and_then(|s| s.replay.as_ref())
                        .is_some_and(|r| r.ready);
                    if ready_now && idle_start.elapsed() >= Duration::from_millis(50) {
                        return Ok(None);
                    }
                    if idle_empty {
                        thread::sleep(Duration::from_millis(2));
                    }
                }
                Err(err) => {
                    let text = err.to_string();
                    if text.contains("heap has no room") {
                        self.notify_draw_sync(false);
                        return Err(ProtocolError::DrawingUnavailable(text));
                    }
                    if !err.is_recoverable_draw() || failures >= 2 {
                        return Err(err);
                    }
                    if let Some(s) = &mut self.draw_session {
                        s.replay = None;
                        s.resyncs += 1;
                    }
                    failures += 1;
                    self.diagnostics.record_resync(&text);
                    if self.input_keys != 0 {
                        self.notify_draw_sync(false);
                        return Err(ProtocolError::MenuTransition(
                            "Use live readback until the held keys are released.".into(),
                        ));
                    }
                }
            }
        }
    }

    fn notify_draw_sync(&mut self, active: bool) {
        let changed = self
            .draw_session
            .as_mut()
            .is_some_and(|s| s.set_syncing(active));
        if changed {
            self.diagnostics.record_sync(active);
            if let Some(cb) = &mut self.on_draw_sync {
                cb(active);
            }
        }
    }

    fn menu_readback<F: Fn() -> bool>(
        &mut self,
        cancelled: &F,
    ) -> Result<Option<Vec<u16>>, ProtocolError> {
        if self.menu_scan.is_none() {
            let prev = self
                .draw_session
                .as_ref()
                .and_then(|s| s.last_pixels.clone())
                .unwrap_or_else(|| vec![0u16; SCREEN_WIDTH * SCREEN_HEIGHT]);
            self.menu_scan = Some(prev);
            let rows: Vec<usize> = (144..200).step_by(8).collect();
            let mut side = rows.clone();
            for y in (0..SCREEN_HEIGHT).step_by(8) {
                if !rows.contains(&y) {
                    side.push(y);
                }
            }
            let mut tiles = VecDeque::new();
            for y in side {
                tiles.push_back((416, y, 64));
            }
            for y in (0..SCREEN_HEIGHT).step_by(8) {
                for x in (0..416).step_by(64) {
                    tiles.push_back((x, y, 64usize.min(416 - x)));
                }
            }
            self.menu_scan_tiles = tiles;
        }

        if self.menu_readouts_dirty {
            self.menu_readouts_dirty = false;
            for y in [0usize, 8] {
                for x in (0..SCREEN_WIDTH).step_by(64) {
                    if !self.read_menu_tile(x, y, 64usize.min(SCREEN_WIDTH - x))? {
                        return Ok(None);
                    }
                }
            }
            for y in [144usize, 152, 176, 184, 192] {
                if !self.read_menu_tile(416, y, 64)? {
                    return Ok(None);
                }
            }
        }

        for _ in 0..8 {
            if cancelled() {
                return Err(ProtocolError::Protocol(
                    "The screen request was cancelled.".into(),
                ));
            }
            let Some((x, y, w)) = self.menu_scan_tiles.pop_front() else {
                break;
            };
            if !self.read_menu_tile(x, y, w)? {
                return Ok(None);
            }
            if self.menu_scan_tiles.is_empty() {
                let output = self.menu_scan.take().unwrap();
                if let Some(s) = &mut self.draw_session {
                    s.last_pixels = Some(output.clone());
                }
                return Ok(Some(output));
            }
        }

        if let Some(cb) = &mut self.on_menu_preview {
            if let Some(scan) = &self.menu_scan {
                let mut preview = self
                    .draw_session
                    .as_ref()
                    .and_then(|s| s.last_pixels.clone())
                    .unwrap_or_else(|| scan.clone());
                preview[..16 * SCREEN_WIDTH].copy_from_slice(&scan[..16 * SCREEN_WIDTH]);
                for y in 0..SCREEN_HEIGHT {
                    let row_start = y * SCREEN_WIDTH + 416;
                    preview[row_start..row_start + 64].copy_from_slice(&scan[row_start..row_start + 64]);
                }
                cb(&preview);
            }
        }
        Ok(None)
    }

    fn read_menu_tile(&mut self, x: usize, y: usize, width: usize) -> Result<bool, ProtocolError> {
        let payload = self.request(CMD_SCREEN_READ, [x as u16, y as u16, width as u16, 8])?;
        let tile = parse_tile(&payload, SCREEN_WIDTH, SCREEN_HEIGHT)?;
        if self.input_keys == 0 {
            self.menu_scan = None;
            return Ok(false);
        }
        if (tile.x, tile.y, tile.width, tile.height) != (x, y, width, 8) {
            return Err(ProtocolError::Protocol(
                "The menu tile does not match the requested rectangle.".into(),
            ));
        }
        if let Some(scan) = &mut self.menu_scan {
            for row in 0..8 {
                let dst = (y + row) * SCREEN_WIDTH + x;
                let src = row * width;
                scan[dst..dst + width].copy_from_slice(&tile.pixels[src..src + width]);
            }
        }
        Ok(true)
    }

    pub fn waveform(&mut self, count: u16, mask: u16) -> Result<WaveData, ProtocolError> {
        let payload = self.request(CMD_WAVE_READ, [count, mask, 0, 0])?;
        parse_wave(&payload)
    }

    pub fn set_run(&mut self, running: bool) -> Result<(), ProtocolError> {
        let val = u8::from(running);
        let payload = self.request(CMD_SET_RUN, [val as u16, 0, 0, 0])?;
        if payload != [val] {
            return Err(ProtocolError::Protocol(
                "The device did not acknowledge the requested run state.".into(),
            ));
        }
        Ok(())
    }

    pub fn scope_control(
        &mut self,
        action: u16,
        a: u16,
        b: u16,
        c: u16,
    ) -> Result<ScopeState, ProtocolError> {
        let payload = self.request(CMD_CONTROL, [action, a, b, c])?;
        parse_scope_state(&payload)
    }

    pub fn scope_state(&mut self) -> Result<ScopeState, ProtocolError> {
        self.scope_control(ctrl_action::GET_STATE, 0, 0, 0)
    }

    pub fn close(&mut self) {
        if self.draw_session.is_some() {
            let _ = self.request(CMD_DRAW_STREAM, [0, 0, 0, 0]);
            self.draw_session = None;
        }
        self.transport.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdb_and_response_roundtrip() {
        let cdb = make_cdb(CMD_INFO, 0x12345678, [1, 2, 3, 4]).unwrap();
        assert_eq!(cdb[0], 0xC0);
        assert_eq!(cdb[1], CMD_INFO);
        assert_eq!(cdb[2], VERSION);
        assert_eq!(u32::from_le_bytes(cdb[4..8].try_into().unwrap()), 0x12345678);

        let pkt = make_response(CMD_INFO, 0x12345678, b"hello", false).unwrap();
        let out = parse_response(&pkt, CMD_INFO, 0x12345678).unwrap();
        assert_eq!(out, b"hello");

        let mut corrupted = pkt.clone();
        corrupted[21] ^= 0xFF;
        assert!(parse_response(&corrupted, CMD_INFO, 0x12345678).is_err());
    }

    #[test]
    fn tile_decoders_raw_rle_and_palette() {
        // RAW565
        let mut raw = vec![0u8; 16 + 8];
        raw[0..4].copy_from_slice(&1u32.to_le_bytes());
        raw[8..10].copy_from_slice(&2u16.to_le_bytes()); // width 2
        raw[10..12].copy_from_slice(&2u16.to_le_bytes()); // height 2
        raw[16..24].copy_from_slice(&[1, 0, 2, 0, 3, 0, 4, 0]);
        let t = parse_tile(&raw, 480, 320).unwrap();
        assert_eq!(t.pixels, vec![1, 2, 3, 4]);

        // RLE565
        let mut rle = vec![0u8; 16 + 8];
        rle[8..10].copy_from_slice(&2u16.to_le_bytes());
        rle[10..12].copy_from_slice(&2u16.to_le_bytes());
        rle[12] = ENC_RLE565;
        rle[16..20].copy_from_slice(&[3, 0, 0xAA, 0xBB]);
        rle[20..24].copy_from_slice(&[1, 0, 0xCC, 0xDD]);
        let t2 = parse_tile(&rle, 480, 320).unwrap();
        assert_eq!(t2.pixels, vec![0xBBAA, 0xBBAA, 0xBBAA, 0xDDCC]);

        // PALETTE_RLE565
        let mut pal = vec![0u8; 16];
        pal[8..10].copy_from_slice(&20u16.to_le_bytes());
        pal[10..12].copy_from_slice(&1u16.to_le_bytes());
        pal[12] = ENC_PALETTE_RLE565;
        pal.push(2); // 2 palette entries
        pal.extend_from_slice(&0x1111u16.to_le_bytes());
        pal.extend_from_slice(&0x2222u16.to_le_bytes());
        // run of 18 of index 0 -> token = (0<<4)|15, extra = 2
        pal.push(15);
        pal.push(2);
        // run of 2 of index 1 -> token = (1<<4)|1
        pal.push((1 << 4) | 1);
        let t3 = parse_tile(&pal, 480, 320).unwrap();
        assert_eq!(t3.pixels.len(), 20);
        assert!(t3.pixels[..18].iter().all(|&p| p == 0x1111));
        assert!(t3.pixels[18..].iter().all(|&p| p == 0x2222));
    }

    #[test]
    fn parse_scope_state_roundtrip() {
        let mut raw = [0u8; 64];
        raw[0] = 1;
        raw[1] = 0b011; // CH1 + CH2
        raw[2] = 1; // Normal
        raw[3] = 2; // CH2 trigger source
        raw[4] = 2; // Falling edge
        raw[5] = 0; // YT
        raw[6] = 1; // Max speed on
        raw[7] = 0; // Simplified Chinese
        raw[8..10].copy_from_slice(&12i16.to_le_bytes());
        raw[10] = 14;
        raw[11] = 1;
        raw[12] = 0;
        raw[13] = 3; // 10X
        raw[14] = 0; // 1X
        raw[15] = 0;
        raw[16] = 1; // CH2 invert
        raw[17] = 4;
        raw[18] = 6;
        raw[19] = 2;
        raw[20..22].copy_from_slice(&(-25i16).to_le_bytes());
        raw[22..24].copy_from_slice(&40i16.to_le_bytes());
        raw[24..26].copy_from_slice(&(-10i16).to_le_bytes());
        raw[26] = 5; // FFT
        raw[27] = 2; // Square
        raw[28..32].copy_from_slice(&50_000u32.to_le_bytes());
        raw[32..36].copy_from_slice(&2.5f32.to_le_bytes());
        raw[36..38].copy_from_slice(&3500i16.to_le_bytes()); // 35.0%
        raw[38..42].copy_from_slice(&200_000_000u32.to_le_bytes());
        raw[42..46].copy_from_slice(&0.80f32.to_le_bytes());
        raw[46] = 1;
        raw[47] = 2;

        let st = parse_scope_state(&raw).unwrap();
        assert_eq!(st.version, 1);
        assert!(st.ch1_enabled && st.ch2_enabled && !st.math_enabled);
        assert_eq!(st.trigger_mode, 1);
        assert_eq!(st.trigger_source, 2);
        assert_eq!(st.trigger_edge, 2);
        assert_eq!(st.max_speed, 1);
        assert_eq!(st.timebase_ui, 12);
        assert!(st.ch1_coupling_dc && !st.ch2_coupling_dc);
        assert_eq!(st.ch1_probe, 3);
        assert!(st.ch2_invert);
        assert_eq!(st.ch1_offset, -25);
        assert_eq!(st.ch2_offset, 40);
        assert_eq!(st.trigger_level, -10);
        assert_eq!(st.math_mode, 5);
        assert_eq!(st.gen_wave, 2);
        assert_eq!(st.gen_freq_hz, 50_000);
        assert!((st.gen_amp_v - 2.5).abs() < 1e-5);
        assert!((st.gen_duty_pct - 35.0).abs() < 1e-3);
        assert_eq!(st.sample_rate_hz, 200_000_000);
        assert!((st.backlight_pct - 80.0).abs() < 0.1);
    }

    #[test]
    fn drawing_unavailable_falls_back_temporarily_without_clearing_draw_config() {
        struct HeapFullMockTransport;
        impl Transport for HeapFullMockTransport {
            fn exchange(&mut self, cdb: &[u8; 16]) -> Result<Vec<u8>, ProtocolError> {
                let cmd = cdb[1];
                let seq = u32::from_le_bytes(cdb[4..8].try_into().unwrap());
                let a = u16::from_le_bytes(cdb[8..10].try_into().unwrap());
                let b = u16::from_le_bytes(cdb[10..12].try_into().unwrap());
                let c = u16::from_le_bytes(cdb[12..14].try_into().unwrap());
                let d = u16::from_le_bytes(cdb[14..16].try_into().unwrap());
                match cmd {
                    CMD_INFO => {
                        let json = br#"{"protocol":1,"model":"mock","screen_width":480,"screen_height":320,"capabilities":["screen"],"draw_stream":{"command":9,"packet_bytes":4096,"format":"DRW1","queue_bytes":16384},"screen_stream":{"command":5,"max_rows":16,"encoding":"rle565"}}"#;
                        make_response(cmd, seq, json, false)
                    }
                    CMD_DRAW_STREAM => make_response(
                        cmd,
                        seq,
                        b"The stock heap has no room for the drawing queue.",
                        true,
                    ),
                    CMD_SCREEN_STREAM => {
                        let mut p = Vec::new();
                        p.extend_from_slice(&1u32.to_le_bytes());
                        p.extend_from_slice(&a.to_le_bytes());
                        p.extend_from_slice(&b.to_le_bytes());
                        p.extend_from_slice(&c.to_le_bytes());
                        p.extend_from_slice(&d.to_le_bytes());
                        p.push(ENC_RLE565);
                        p.push(0);
                        p.extend_from_slice(&0u16.to_le_bytes());
                        let mut left = (c as usize) * (d as usize);
                        while left > 0 {
                            let run = left.min(0xFFFF) as u16;
                            p.extend_from_slice(&run.to_le_bytes());
                            p.extend_from_slice(&0x1234u16.to_le_bytes());
                            left -= run as usize;
                        }
                        make_response(cmd, seq, &p, false)
                    }
                    _ => make_response(cmd, seq, b"unsupported", true),
                }
            }
            fn close(&mut self) {}
        }

        let mut client = Client::new(HeapFullMockTransport);
        client.info().unwrap();
        assert!(client.draw_config.is_some());
        let frame = client.screen(&|| false).unwrap().unwrap();
        assert_eq!(frame.len(), SCREEN_WIDTH * SCREEN_HEIGHT);
        assert!(frame.iter().all(|&px| px == 0x1234));
        assert!(client.draw_config.is_some());
        assert!(client.draw_retry_at.is_some());
        assert_eq!(client.screen_mode, "screen-stream");
    }
}
