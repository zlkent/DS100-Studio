//! Transport abstraction and high-fidelity interactive DS100 simulator.

use crate::protocol::{
    ctrl_action, make_response, DeviceInfo, InputConfig, ProtocolError, CMD_CONTROL, CMD_INFO,
    CMD_INPUT_STATE, CMD_SCREEN_READ, CMD_SET_RUN, CMD_WAVE_READ, ENC_RAW565, KEY_A, KEY_E, KEY_M,
    KEY_P, SCREEN_HEIGHT, SCREEN_TILE_HEADER_SIZE, SCREEN_WIDTH, WAVE_HEADER_SIZE,
};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub trait Transport: Send {
    fn exchange(&mut self, cdb: &[u8; 16]) -> Result<Vec<u8>, ProtocolError>;
    fn close(&mut self);
}

impl Transport for Box<dyn Transport> {
    fn exchange(&mut self, cdb: &[u8; 16]) -> Result<Vec<u8>, ProtocolError> {
        (**self).exchange(cdb)
    }

    fn close(&mut self) {
        (**self).close();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    Sine,
    Square,
    Pwm,
    Triangle,
    NoisySine,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalConfig {
    pub kind: SignalKind,
    pub freq_hz: f64,
    pub vpp: f64,
    pub offset_v: f64,
    pub duty_pct: f64,
    pub noise_vrms: f64,
    pub phase_deg: f64,
}

impl SignalConfig {
    pub fn default_ch_a() -> Self {
        Self {
            kind: SignalKind::Sine,
            freq_hz: 1_000.0,
            vpp: 2.8,
            offset_v: 0.0,
            duty_pct: 50.0,
            noise_vrms: 0.02,
            phase_deg: 0.0,
        }
    }

    pub fn default_ch_b() -> Self {
        Self {
            kind: SignalKind::Pwm,
            freq_hz: 2_000.0,
            vpp: 3.3,
            offset_v: 1.65,
            duty_pct: 35.0,
            noise_vrms: 0.02,
            phase_deg: 45.0,
        }
    }

    pub fn sample_at(&self, t_s: f64, idx: usize) -> f64 {
        let phase = 2.0 * PI * self.freq_hz * t_s + self.phase_deg.to_radians();
        let cycles = (self.freq_hz * t_s + self.phase_deg / 360.0).rem_euclid(1.0);
        let amp = self.vpp * 0.5;
        let base = match self.kind {
            SignalKind::Sine => amp * phase.sin(),
            SignalKind::Square => {
                if cycles < 0.5 {
                    amp
                } else {
                    -amp
                }
            }
            SignalKind::Pwm => {
                let d = (self.duty_pct / 100.0).clamp(0.01, 0.99);
                if cycles < d {
                    amp
                } else {
                    -amp
                }
            }
            SignalKind::Triangle => amp * (1.0 - 4.0 * (cycles - 0.5).abs()),
            SignalKind::NoisySine => {
                let harmonic = 0.18 * amp * (phase * 7.0).sin() + 0.09 * amp * (phase * 19.0).cos();
                amp * phase.sin() + harmonic
            }
        };
        // Deterministic pseudo-random noise
        let noise = if self.noise_vrms > 0.0 {
            let h = ((idx as u64).wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) >> 32) as f64
                / (u32::MAX as f64);
            (h * 2.0 - 1.0) * self.noise_vrms * 1.732
        } else {
            0.0
        };
        self.offset_v + base + noise
    }
}

const TIMEBASE_TABLE_US: &[(f64, &str)] = &[
    (0.05, "50ns"),
    (0.1, "100ns"),
    (0.2, "200ns"),
    (0.5, "500ns"),
    (1.0, "1us"),
    (2.0, "2us"),
    (5.0, "5us"),
    (10.0, "10us"),
    (20.0, "20us"),
    (50.0, "50us"),
    (100.0, "100us"),
    (200.0, "200us"),
    (500.0, "500us"),
    (1_000.0, "1ms"),
    (2_000.0, "2ms"),
    (5_000.0, "5ms"),
    (10_000.0, "10ms"),
    (20_000.0, "20ms"),
    (50_000.0, "50ms"),
];

const VSCALE_TABLE_MV: &[(f64, &str)] = &[
    (50.0, "50mV"),
    (100.0, "100mV"),
    (200.0, "200mV"),
    (500.0, "500mV"),
    (1000.0, "1.0V"),
    (2000.0, "2.0V"),
    (5000.0, "5.0V"),
    (10000.0, "10V"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimulatorStateSnapshot {
    pub running: bool,
    pub active_channel: u8,
    pub timebase_label: String,
    pub timebase_us_per_div: f64,
    pub ch_a_scale_label: String,
    pub ch_b_scale_label: String,
    pub ch_a_offset_div: f32,
    pub ch_b_offset_div: f32,
    pub h_offset_div: f32,
    pub menu_open: bool,
    pub signals: [SignalConfig; 2],
}

#[derive(Debug)]
pub struct SimulatorShared {
    pub running: bool,
    pub active_channel: u8,
    pub timebase_idx: usize,
    pub ch_scale_idx: [usize; 2],
    pub ch_offset_div: [f32; 2],
    pub h_offset_div: f32,
    pub menu_open: bool,
    pub signals: [SignalConfig; 2],
    pub ch_enabled: [bool; 2],
    pub trigger_mode: u8,
    pub trigger_source: u8,
    pub trigger_edge: u8,
    pub trigger_level: i16,
    pub timebase_mode: u8,
    pub max_speed: u8,
    pub lang: u8,
    pub ch_coupling_dc: [bool; 2],
    pub ch_probe: [u8; 2],
    pub ch_invert: [bool; 2],
    pub persistence: u8,
    pub math_mode: u8,
    pub backlight_pct: u8,
    pub gen_wave: u8,
    pub gen_freq_hz: u32,
    pub gen_amp_v: f32,
    pub gen_duty_x100: i16,
}

impl Default for SimulatorShared {
    fn default() -> Self {
        Self {
            running: true,
            active_channel: 0,
            timebase_idx: 11, // 200us/div
            ch_scale_idx: [4, 4], // 1.0V/div
            ch_offset_div: [0.5, -1.2],
            h_offset_div: 0.0,
            menu_open: false,
            signals: [SignalConfig::default_ch_a(), SignalConfig::default_ch_b()],
            ch_enabled: [true, true],
            trigger_mode: 0,
            trigger_source: 1,
            trigger_edge: 1,
            trigger_level: 0,
            timebase_mode: 0,
            max_speed: 1,
            lang: 0,
            ch_coupling_dc: [true, true],
            ch_probe: [0, 0],
            ch_invert: [false, false],
            persistence: 0,
            math_mode: 0,
            backlight_pct: 80,
            gen_wave: 1,
            gen_freq_hz: 1_000,
            gen_amp_v: 2.8,
            gen_duty_x100: 5_000,
        }
    }
}

impl SimulatorShared {
    pub fn snapshot(&self) -> SimulatorStateSnapshot {
        let (tb_us, tb_lbl) = TIMEBASE_TABLE_US[self.timebase_idx];
        let (_, sa_lbl) = VSCALE_TABLE_MV[self.ch_scale_idx[0]];
        let (_, sb_lbl) = VSCALE_TABLE_MV[self.ch_scale_idx[1]];
        SimulatorStateSnapshot {
            running: self.running,
            active_channel: self.active_channel,
            timebase_label: tb_lbl.to_string(),
            timebase_us_per_div: tb_us,
            ch_a_scale_label: sa_lbl.to_string(),
            ch_b_scale_label: sb_lbl.to_string(),
            ch_a_offset_div: self.ch_offset_div[0],
            ch_b_offset_div: self.ch_offset_div[1],
            h_offset_div: self.h_offset_div,
            menu_open: self.menu_open,
            signals: self.signals.clone(),
        }
    }

    fn auto_fit(&mut self) {
        // Fit timebase to CH A period (or CH B if CH A is flat)
        let sig = if self.signals[0].vpp > 0.05 {
            &self.signals[0]
        } else {
            &self.signals[1]
        };
        let target_total_us = (2.5 / sig.freq_hz.max(1.0)) * 1_000_000.0;
        let target_per_div = target_total_us / 10.0;
        let mut best_tb = 11usize;
        let mut best_diff = f64::INFINITY;
        for (i, (us, _)) in TIMEBASE_TABLE_US.iter().enumerate() {
            let d = (us.ln() - target_per_div.max(0.01).ln()).abs();
            if d < best_diff {
                best_diff = d;
                best_tb = i;
            }
        }
        self.timebase_idx = best_tb;

        for ch in 0..2 {
            let target_v_div = (self.signals[ch].vpp.max(0.1) * 1000.0) / 3.2;
            let mut best_sc = 4usize;
            for (i, (mv, _)) in VSCALE_TABLE_MV.iter().enumerate() {
                if *mv >= target_v_div {
                    best_sc = i;
                    break;
                }
                best_sc = i;
            }
            self.ch_scale_idx[ch] = best_sc;
            let v_per_div = VSCALE_TABLE_MV[best_sc].0 / 1000.0;
            self.ch_offset_div[ch] = if ch == 0 { 1.0 } else { -1.5 }
                - (self.signals[ch].offset_v / v_per_div) as f32;
        }
        self.h_offset_div = 0.0;
        self.running = true;
    }
}

pub struct SimulatorTransport {
    pub shared: Arc<Mutex<SimulatorShared>>,
    frame_id: u32,
    image: Vec<u16>,
    keys: u8,
    e_last_release: Option<Instant>,
    started: Instant,
    frozen_phase_s: f64,
}

impl Default for SimulatorTransport {
    fn default() -> Self {
        Self::new(Arc::new(Mutex::new(SimulatorShared::default())))
    }
}

impl SimulatorTransport {
    pub fn new(shared: Arc<Mutex<SimulatorShared>>) -> Self {
        Self {
            shared,
            frame_id: 0,
            image: vec![0u16; SCREEN_WIDTH * SCREEN_HEIGHT],
            keys: 0,
            e_last_release: None,
            started: Instant::now(),
            frozen_phase_s: 0.0,
        }
    }

    fn rgb565(r: u8, g: u8, b: u8) -> u16 {
        (((r as u16) >> 3) << 11) | (((g as u16) >> 2) << 5) | ((b as u16) >> 3)
    }

    fn render_frame(&mut self) {
        self.frame_id = self.frame_id.wrapping_add(1).max(1);
        let st = self.shared.lock().unwrap().clone_inner();
        let phase_t = if st.running {
            self.frozen_phase_s = self.started.elapsed().as_secs_f64();
            self.frozen_phase_s
        } else {
            self.frozen_phase_s
        };

        let bg = Self::rgb565(11, 15, 23);
        let top_bg = Self::rgb565(22, 29, 43);
        let side_bg = Self::rgb565(19, 25, 37);
        let grid_c = Self::rgb565(36, 44, 59);
        let axis_c = Self::rgb565(64, 77, 102);
        let cha_c = Self::rgb565(251, 191, 36); // #FBBF24
        let chb_c = Self::rgb565(45, 212, 191); // #2DD4BF
        let text_c = Self::rgb565(226, 232, 240);
        let green_c = Self::rgb565(34, 197, 94);
        let amber_c = Self::rgb565(245, 158, 11);
        let accent_c = Self::rgb565(56, 189, 248);

        self.image.fill(bg);

        // Waveform plot box: x=[0..416), y=[24..296) -> 10 divs x ~41px, 8 divs x 34px
        let plot_w = 416usize;
        let plot_top = 24usize;
        let plot_bot = 296usize;
        let plot_h = plot_bot - plot_top; // 272 (34px per div)

        // Top bar & bottom bar & right sidebar
        fill_rect(&mut self.image, 0, 0, SCREEN_WIDTH, plot_top, top_bg);
        fill_rect(&mut self.image, 0, plot_bot, SCREEN_WIDTH, SCREEN_HEIGHT, top_bg);
        fill_rect(&mut self.image, plot_w, plot_top, SCREEN_WIDTH, plot_bot, side_bg);

        // Grid lines
        for d in 0..=10 {
            let x = (d * (plot_w - 1)) / 10;
            let c = if d == 5 { axis_c } else { grid_c };
            draw_vline(&mut self.image, x, plot_top, plot_bot - 1, c);
        }
        for d in 0..=8 {
            let y = plot_top + (d * (plot_h - 1)) / 8;
            let c = if d == 4 { axis_c } else { grid_c };
            draw_hline(&mut self.image, 0, plot_w - 1, y, c);
        }

        let (tb_us, tb_lbl) = TIMEBASE_TABLE_US[st.timebase_idx];
        let total_t_s = (tb_us * 10.0) * 1e-6;
        let px_per_div_y = plot_h as f64 / 8.0;
        let mid_y = plot_top as f64 + plot_h as f64 * 0.5;

        // Render CH B then CH A so CH A sits cleanly on top
        for (ch, color) in [(1usize, chb_c), (0usize, cha_c)] {
            let v_per_div = VSCALE_TABLE_MV[st.ch_scale_idx[ch]].0 / 1000.0;
            let mut prev_y: Option<i32> = None;
            for x in 0..plot_w {
                let frac = x as f64 / plot_w as f64;
                let t = phase_t * 0.25 + (frac - 0.5 - st.h_offset_div as f64 / 10.0) * total_t_s;
                let v = st.signals[ch].sample_at(t, x);
                let div_y = v / v_per_div + st.ch_offset_div[ch] as f64;
                let y = (mid_y - div_y * px_per_div_y).round() as i32;
                let yc = y.clamp(plot_top as i32 + 1, plot_bot as i32 - 2);
                if let Some(py) = prev_y {
                    draw_line(&mut self.image, x as i32 - 1, py, x as i32, yc, color);
                    draw_line(&mut self.image, x as i32 - 1, py + 1, x as i32, yc + 1, color);
                }
                prev_y = Some(yc);
            }
        }

        // Top status bar text
        draw_text(
            &mut self.image,
            8,
            8,
            if st.running { "RUN" } else { "STOP" },
            if st.running { green_c } else { amber_c },
        );
        draw_text(&mut self.image, 44, 8, &format!("H:{tb_lbl}/div"), text_c);
        draw_text(
            &mut self.image,
            150,
            8,
            &format!("CH{}", if st.active_channel == 0 { "A" } else { "B" }),
            if st.active_channel == 0 { cha_c } else { chb_c },
        );
        draw_text(&mut self.image, 190, 8, "DS100 SIM", accent_c);
        if st.menu_open {
            fill_rect(&mut self.image, 280, 2, 412, 22, accent_c);
            draw_text(&mut self.image, 288, 8, "MENU OPEN", bg);
        }

        // Right sidebar readouts
        draw_text(&mut self.image, 422, 32, "CH A", cha_c);
        draw_text(
            &mut self.image,
            422,
            46,
            VSCALE_TABLE_MV[st.ch_scale_idx[0]].1,
            text_c,
        );
        draw_text(
            &mut self.image,
            422,
            60,
            &format!("{:.0}Hz", st.signals[0].freq_hz),
            text_c,
        );
        draw_text(
            &mut self.image,
            422,
            74,
            &format!("{:.1}Vpp", st.signals[0].vpp),
            text_c,
        );

        draw_text(&mut self.image, 422, 114, "CH B", chb_c);
        draw_text(
            &mut self.image,
            422,
            128,
            VSCALE_TABLE_MV[st.ch_scale_idx[1]].1,
            text_c,
        );
        draw_text(
            &mut self.image,
            422,
            142,
            &format!("{:.0}Hz", st.signals[1].freq_hz),
            text_c,
        );
        draw_text(
            &mut self.image,
            422,
            156,
            &format!("{:.1}Vpp", st.signals[1].vpp),
            text_c,
        );

        draw_text(&mut self.image, 422, 200, "TRIG", accent_c);
        draw_text(&mut self.image, 422, 214, "AUTO", text_c);
        draw_text(&mut self.image, 422, 228, "EDGE+", text_c);

        // Bottom bar
        draw_text(
            &mut self.image,
            8,
            304,
            &format!(
                "SIMULATOR FRAME {}  |  POS H:{:+.1} A:{:+.1} B:{:+.1}",
                self.frame_id, st.h_offset_div, st.ch_offset_div[0], st.ch_offset_div[1]
            ),
            text_c,
        );
    }
}

impl SimulatorShared {
    fn clone_inner(&self) -> Self {
        Self {
            running: self.running,
            active_channel: self.active_channel,
            timebase_idx: self.timebase_idx,
            ch_scale_idx: self.ch_scale_idx,
            ch_offset_div: self.ch_offset_div,
            h_offset_div: self.h_offset_div,
            menu_open: self.menu_open,
            signals: self.signals.clone(),
            ch_enabled: self.ch_enabled,
            trigger_mode: self.trigger_mode,
            trigger_source: self.trigger_source,
            trigger_edge: self.trigger_edge,
            trigger_level: self.trigger_level,
            timebase_mode: self.timebase_mode,
            max_speed: self.max_speed,
            lang: self.lang,
            ch_coupling_dc: self.ch_coupling_dc,
            ch_probe: self.ch_probe,
            ch_invert: self.ch_invert,
            persistence: self.persistence,
            math_mode: self.math_mode,
            backlight_pct: self.backlight_pct,
            gen_wave: self.gen_wave,
            gen_freq_hz: self.gen_freq_hz,
            gen_amp_v: self.gen_amp_v,
            gen_duty_x100: self.gen_duty_x100,
        }
    }

    fn encode_scope_state(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        out[0] = 1;
        out[1] = (if self.ch_enabled[0] { 1 } else { 0 })
            | (if self.ch_enabled[1] { 2 } else { 0 })
            | (if self.math_mode != 0 { 4 } else { 0 });
        out[2] = self.trigger_mode;
        out[3] = self.trigger_source;
        out[4] = self.trigger_edge;
        out[5] = self.timebase_mode;
        out[6] = self.max_speed;
        out[7] = self.lang;
        out[8..10].copy_from_slice(&(self.timebase_idx as i16).to_le_bytes());
        out[10] = self.timebase_idx as u8;
        out[11] = u8::from(self.ch_coupling_dc[0]);
        out[12] = u8::from(self.ch_coupling_dc[1]);
        out[13] = self.ch_probe[0];
        out[14] = self.ch_probe[1];
        out[15] = u8::from(self.ch_invert[0]);
        out[16] = u8::from(self.ch_invert[1]);
        out[17] = self.ch_scale_idx[0] as u8;
        out[18] = self.ch_scale_idx[1] as u8;
        out[19] = self.persistence;
        out[20..22].copy_from_slice(&((self.ch_offset_div[0] * 25.0) as i16).to_le_bytes());
        out[22..24].copy_from_slice(&((self.ch_offset_div[1] * 25.0) as i16).to_le_bytes());
        out[24..26].copy_from_slice(&self.trigger_level.to_le_bytes());
        out[26] = self.math_mode;
        out[27] = self.gen_wave;
        out[28..32].copy_from_slice(&self.gen_freq_hz.to_le_bytes());
        out[32..36].copy_from_slice(&self.gen_amp_v.to_le_bytes());
        out[36..38].copy_from_slice(&self.gen_duty_x100.to_le_bytes());
        let sr_hz: u32 = if self.max_speed != 0 { 200_000_000 } else { 100_000_000 };
        out[38..42].copy_from_slice(&sr_hz.to_le_bytes());
        out[42..46].copy_from_slice(&(self.backlight_pct as f32 / 100.0).to_le_bytes());
        out
    }
}

impl Transport for SimulatorTransport {
    fn exchange(&mut self, cdb: &[u8; 16]) -> Result<Vec<u8>, ProtocolError> {
        let opcode = cdb[0];
        let command = cdb[1];
        let version = cdb[2];
        let flags = cdb[3];
        let sequence = u32::from_le_bytes(cdb[4..8].try_into().unwrap());
        let a = u16::from_le_bytes(cdb[8..10].try_into().unwrap());
        let b = u16::from_le_bytes(cdb[10..12].try_into().unwrap());
        let c = u16::from_le_bytes(cdb[12..14].try_into().unwrap());
        let d = u16::from_le_bytes(cdb[14..16].try_into().unwrap());

        if opcode != 0xC0 || version != 1 || flags != 0 {
            return make_response(command, sequence, b"The command header is invalid.", true);
        }

        match command {
            CMD_INFO => {
                let info = DeviceInfo {
                    protocol: 1,
                    model: "DS100 protocol simulator".to_string(),
                    software: Some("ds100-sim-1.0".to_string()),
                    hardware: Some("simulator".to_string()),
                    build: Some("simulator".to_string()),
                    source: Some("simulator".to_string()),
                    screen_width: SCREEN_WIDTH,
                    screen_height: SCREEN_HEIGHT,
                    capabilities: vec![
                        "screen".into(),
                        "waveform".into(),
                        "run".into(),
                        "input".into(),
                        "control".into(),
                    ],
                    draw_stream: None,
                    screen_stream: None,
                    stream_stats: None,
                    input: Some(InputConfig {
                        command: CMD_INPUT_STATE,
                        keys: vec!["P".into(), "A".into(), "M".into(), "E".into()],
                        wheels: 2,
                        lease_ms: 600,
                        key_ack: Some("reported-v1".into()),
                    }),
                };
                let payload = serde_json::to_vec(&info).unwrap();
                make_response(command, sequence, &payload, false)
            }
            CMD_INPUT_STATE => {
                let wheel1 = b as i16;
                let wheel2 = c as i16;
                if a > 15 || !(-127..=127).contains(&wheel1) || !(-127..=127).contains(&wheel2) || d != 0 {
                    return make_response(command, sequence, b"The input state is invalid.", true);
                }
                let keys_u8 = a as u8;
                let prev = self.keys;
                let mut st = self.shared.lock().unwrap();
                // P press -> run/pause toggle
                if (keys_u8 & KEY_P) != 0 && (prev & KEY_P) == 0 {
                    st.running = !st.running;
                }
                // A press -> AUTO
                if (keys_u8 & KEY_A) != 0 && (prev & KEY_A) == 0 {
                    st.auto_fit();
                }
                // M press -> menu toggle if no wheel
                if (keys_u8 & KEY_M) != 0 && (prev & KEY_M) == 0 && wheel1 == 0 && wheel2 == 0 {
                    // Toggle menu on release in real device; track clean press
                }
                if (prev & KEY_M) != 0 && (keys_u8 & KEY_M) == 0 && wheel1 == 0 && wheel2 == 0 {
                    st.menu_open = !st.menu_open;
                }
                // E release double tap -> channel toggle
                if (prev & KEY_E) != 0 && (keys_u8 & KEY_E) == 0 && wheel1 == 0 && wheel2 == 0 {
                    let now = Instant::now();
                    if let Some(last) = self.e_last_release {
                        if now.duration_since(last).as_millis() <= 450 {
                            st.active_channel = 1 - st.active_channel;
                            self.e_last_release = None;
                        } else {
                            self.e_last_release = Some(now);
                        }
                    } else {
                        self.e_last_release = Some(now);
                    }
                }
                // Wheel actions with modifiers
                if (keys_u8 & KEY_E) != 0 {
                    if wheel1 != 0 {
                        let next = (st.timebase_idx as isize + wheel1 as isize)
                            .clamp(0, TIMEBASE_TABLE_US.len() as isize - 1) as usize;
                        st.timebase_idx = next;
                    }
                    if wheel2 != 0 {
                        let ch = st.active_channel as usize;
                        let next = (st.ch_scale_idx[ch] as isize + wheel2 as isize)
                            .clamp(0, VSCALE_TABLE_MV.len() as isize - 1) as usize;
                        st.ch_scale_idx[ch] = next;
                    }
                } else if (keys_u8 & KEY_M) != 0 {
                    if wheel1 != 0 {
                        st.h_offset_div = (st.h_offset_div - wheel1 as f32 * 0.25).clamp(-4.0, 4.0);
                    }
                    if wheel2 != 0 {
                        let ch = st.active_channel as usize;
                        st.ch_offset_div[ch] =
                            (st.ch_offset_div[ch] + wheel2 as f32 * 0.25).clamp(-3.5, 3.5);
                    }
                }
                drop(st);
                self.keys = keys_u8;

                // reported-v1: bits 0..3 accepted, bits 8..11 reported merged state
                let status_word: u16 = (keys_u8 as u16) | ((keys_u8 as u16) << 8);
                let mut payload = Vec::with_capacity(8);
                payload.extend_from_slice(&status_word.to_le_bytes());
                payload.extend_from_slice(&600u16.to_le_bytes());
                payload.extend_from_slice(&0i16.to_le_bytes());
                payload.extend_from_slice(&0i16.to_le_bytes());
                make_response(command, sequence, &payload, false)
            }
            CMD_SCREEN_READ => {
                let (x, y, w, h) = (a as usize, b as usize, c as usize, d as usize);
                if w == 0 || h == 0 || w * h > 512 || x + w > SCREEN_WIDTH || y + h > SCREEN_HEIGHT {
                    return make_response(
                        command,
                        sequence,
                        b"The screen rectangle is invalid.",
                        true,
                    );
                }
                if x == 0 && y == 0 {
                    self.render_frame();
                }
                let mut payload = Vec::with_capacity(SCREEN_TILE_HEADER_SIZE + w * h * 2);
                payload.extend_from_slice(&self.frame_id.to_le_bytes());
                payload.extend_from_slice(&(x as u16).to_le_bytes());
                payload.extend_from_slice(&(y as u16).to_le_bytes());
                payload.extend_from_slice(&(w as u16).to_le_bytes());
                payload.extend_from_slice(&(h as u16).to_le_bytes());
                payload.push(ENC_RAW565);
                payload.push(0);
                payload.extend_from_slice(&0u16.to_le_bytes());
                for row in 0..h {
                    let start = (y + row) * SCREEN_WIDTH + x;
                    for &px in &self.image[start..start + w] {
                        payload.extend_from_slice(&px.to_le_bytes());
                    }
                }
                make_response(command, sequence, &payload, false)
            }
            CMD_WAVE_READ => {
                let count = a as usize;
                if !(1..=4096).contains(&count) || !(1..=3).contains(&b) || c != 0 || d != 0 {
                    return make_response(
                        command,
                        sequence,
                        b"The waveform request is invalid.",
                        true,
                    );
                }
                let st = self.shared.lock().unwrap().clone_inner();
                let total_s = (TIMEBASE_TABLE_US[st.timebase_idx].0 * 10.0) * 1e-6;
                let dt = total_s / count as f64;
                let scale_a = ((VSCALE_TABLE_MV[st.ch_scale_idx[0]].0 / 1000.0) * 8.0 / 255.0) as f32;
                let zero_a = -((VSCALE_TABLE_MV[st.ch_scale_idx[0]].0 / 1000.0) * 4.0) as f32;
                let scale_b = ((VSCALE_TABLE_MV[st.ch_scale_idx[1]].0 / 1000.0) * 8.0 / 255.0) as f32;
                let zero_b = -((VSCALE_TABLE_MV[st.ch_scale_idx[1]].0 / 1000.0) * 4.0) as f32;

                let mut payload = Vec::with_capacity(WAVE_HEADER_SIZE + count * 2);
                payload.extend_from_slice(&(count as u32).to_le_bytes());
                payload.extend_from_slice(&(b as u32).to_le_bytes());
                payload.extend_from_slice(&dt.to_le_bytes());
                payload.extend_from_slice(&0.0f64.to_le_bytes());
                payload.extend_from_slice(&scale_a.to_le_bytes());
                payload.extend_from_slice(&zero_a.to_le_bytes());
                payload.extend_from_slice(&scale_b.to_le_bytes());
                payload.extend_from_slice(&zero_b.to_le_bytes());

                for ch in 0..2 {
                    if (b & (1 << ch)) != 0 {
                        let (sc, zr) = if ch == 0 {
                            (scale_a as f64, zero_a as f64)
                        } else {
                            (scale_b as f64, zero_b as f64)
                        };
                        for i in 0..count {
                            let t = i as f64 * dt;
                            let v = st.signals[ch].sample_at(t, i);
                            let code = ((v - zr) / sc).round().clamp(0.0, 255.0) as u8;
                            payload.push(code);
                        }
                    }
                }
                make_response(command, sequence, &payload, false)
            }
            CMD_SET_RUN => {
                if a > 1 || b != 0 || c != 0 || d != 0 {
                    return make_response(command, sequence, b"The run state is invalid.", true);
                }
                self.shared.lock().unwrap().running = a == 1;
                make_response(command, sequence, &[a as u8], false)
            }
            CMD_CONTROL => {
                let mut st = self.shared.lock().unwrap();
                let ch_idx = match b {
                    1 => Some(0usize),
                    2 => Some(1usize),
                    _ => None,
                };
                match a {
                    ctrl_action::GET_STATE => {}
                    ctrl_action::SET_TIMEBASE_UI => {
                        st.timebase_idx = (b as usize).min(TIMEBASE_TABLE_US.len() - 1);
                    }
                    ctrl_action::SET_CHANNEL_ENABLE => {
                        let Some(idx) = ch_idx else {
                            return make_response(command, sequence, b"Control failed.", true);
                        };
                        st.ch_enabled[idx] = c != 0;
                    }
                    ctrl_action::SET_VDIV => {
                        let Some(idx) = ch_idx else {
                            return make_response(command, sequence, b"Control failed.", true);
                        };
                        st.ch_scale_idx[idx] = (c as usize).min(VSCALE_TABLE_MV.len() - 1);
                    }
                    ctrl_action::SET_COUPLING => {
                        let Some(idx) = ch_idx else {
                            return make_response(command, sequence, b"Control failed.", true);
                        };
                        st.ch_coupling_dc[idx] = (c & 1) != 0;
                    }
                    ctrl_action::SET_PROBE => {
                        let Some(idx) = ch_idx else {
                            return make_response(command, sequence, b"Control failed.", true);
                        };
                        st.ch_probe[idx] = c as u8;
                    }
                    ctrl_action::SET_OFFSET => {
                        let Some(idx) = ch_idx else {
                            return make_response(command, sequence, b"Control failed.", true);
                        };
                        st.ch_offset_div[idx] = (c as i16 as f32 / 25.0).clamp(-4.0, 4.0);
                    }
                    ctrl_action::SET_INVERT => {
                        let Some(idx) = ch_idx else {
                            return make_response(command, sequence, b"Control failed.", true);
                        };
                        st.ch_invert[idx] = (c & 1) != 0;
                    }
                    ctrl_action::SET_TRIGGER_MODE => {
                        if b > 2 {
                            return make_response(command, sequence, b"Control failed.", true);
                        }
                        st.trigger_mode = b as u8;
                    }
                    ctrl_action::SET_TRIGGER_EDGE => {
                        if b != 1 && b != 2 {
                            return make_response(command, sequence, b"Control failed.", true);
                        }
                        st.trigger_edge = b as u8;
                    }
                    ctrl_action::SET_TRIGGER_SRC_LEVEL => {
                        if b != 1 && b != 2 {
                            return make_response(command, sequence, b"Control failed.", true);
                        }
                        st.trigger_source = b as u8;
                        if d == 0 {
                            st.trigger_level = c as i16;
                        }
                    }
                    ctrl_action::SET_MAX_SPEED => {
                        st.max_speed = (b & 1) as u8;
                    }
                    ctrl_action::SET_TIMEBASE_MODE => {
                        if b > 2 {
                            return make_response(command, sequence, b"Control failed.", true);
                        }
                        st.timebase_mode = b as u8;
                    }
                    ctrl_action::SET_GEN_WAVE => {
                        if b > 4 {
                            return make_response(command, sequence, b"Control failed.", true);
                        }
                        st.gen_wave = b as u8;
                        st.signals[0].kind = match b {
                            1 => SignalKind::Sine,
                            2 | 4 => SignalKind::Square,
                            3 => SignalKind::Triangle,
                            _ => st.signals[0].kind,
                        };
                    }
                    ctrl_action::SET_GEN_FREQ => {
                        let hz = ((c as u32) << 16) | (b as u32);
                        st.gen_freq_hz = hz;
                        st.signals[0].freq_hz = hz.max(1) as f64;
                    }
                    ctrl_action::SET_GEN_DUTY => {
                        let duty = (b as i16).clamp(100, 9900);
                        st.gen_duty_x100 = duty;
                        st.signals[0].duty_pct = duty as f64 / 100.0;
                    }
                    ctrl_action::SET_GEN_AMP => {
                        let mv = b.clamp(100, 3000);
                        st.gen_amp_v = mv as f32 / 1000.0;
                        st.signals[0].vpp = st.gen_amp_v as f64;
                    }
                    ctrl_action::SET_LANG => {
                        if b > 2 {
                            return make_response(command, sequence, b"Control failed.", true);
                        }
                        st.lang = b as u8;
                    }
                    ctrl_action::SET_PERSISTENCE => {
                        if b > 2 {
                            return make_response(command, sequence, b"Control failed.", true);
                        }
                        st.persistence = b as u8;
                    }
                    ctrl_action::SET_MATH_MODE => {
                        if b > 5 {
                            return make_response(command, sequence, b"Control failed.", true);
                        }
                        st.math_mode = b as u8;
                    }
                    ctrl_action::SET_BACKLIGHT => {
                        st.backlight_pct = b.clamp(10, 100) as u8;
                    }
                    _ => {
                        return make_response(command, sequence, b"Control failed.", true);
                    }
                }
                let payload = st.encode_scope_state();
                make_response(command, sequence, &payload, false)
            }
            _ => make_response(command, sequence, b"The command is not supported.", true),
        }
    }

    fn close(&mut self) {}
}

fn fill_rect(buf: &mut [u16], x0: usize, y0: usize, x1: usize, y1: usize, color: u16) {
    for y in y0..y1.min(SCREEN_HEIGHT) {
        let row = y * SCREEN_WIDTH;
        for x in x0..x1.min(SCREEN_WIDTH) {
            buf[row + x] = color;
        }
    }
}

fn draw_hline(buf: &mut [u16], x0: usize, x1: usize, y: usize, color: u16) {
    if y >= SCREEN_HEIGHT {
        return;
    }
    let row = y * SCREEN_WIDTH;
    for x in x0..=x1.min(SCREEN_WIDTH - 1) {
        buf[row + x] = color;
    }
}

fn draw_vline(buf: &mut [u16], x: usize, y0: usize, y1: usize, color: u16) {
    if x >= SCREEN_WIDTH {
        return;
    }
    for y in y0..=y1.min(SCREEN_HEIGHT - 1) {
        buf[y * SCREEN_WIDTH + x] = color;
    }
}

fn draw_line(buf: &mut [u16], mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: u16) {
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        if x0 >= 0 && x0 < SCREEN_WIDTH as i32 && y0 >= 0 && y0 < SCREEN_HEIGHT as i32 {
            buf[y0 as usize * SCREEN_WIDTH + x0 as usize] = color;
        }
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

// Compact 5x7 ASCII bitmap font for simulator HUD
fn glyph_5x7(ch: char) -> [u8; 5] {
    match ch.to_ascii_uppercase() {
        '0' => [0x3E, 0x51, 0x49, 0x45, 0x3E],
        '1' => [0x00, 0x42, 0x7F, 0x40, 0x00],
        '2' => [0x42, 0x61, 0x51, 0x49, 0x46],
        '3' => [0x21, 0x41, 0x45, 0x4B, 0x31],
        '4' => [0x18, 0x14, 0x12, 0x7F, 0x10],
        '5' => [0x27, 0x45, 0x45, 0x45, 0x39],
        '6' => [0x3C, 0x4A, 0x49, 0x49, 0x30],
        '7' => [0x01, 0x71, 0x09, 0x05, 0x03],
        '8' => [0x36, 0x49, 0x49, 0x49, 0x36],
        '9' => [0x06, 0x49, 0x49, 0x29, 0x1E],
        'A' => [0x7E, 0x11, 0x11, 0x11, 0x7E],
        'B' => [0x7F, 0x49, 0x49, 0x49, 0x36],
        'C' => [0x3E, 0x41, 0x41, 0x41, 0x22],
        'D' => [0x7F, 0x41, 0x41, 0x22, 0x1C],
        'E' => [0x7F, 0x49, 0x49, 0x49, 0x41],
        'F' => [0x7F, 0x09, 0x09, 0x09, 0x01],
        'G' => [0x3E, 0x41, 0x49, 0x49, 0x7A],
        'H' => [0x7F, 0x08, 0x08, 0x08, 0x7F],
        'I' => [0x00, 0x41, 0x7F, 0x41, 0x00],
        'L' => [0x7F, 0x40, 0x40, 0x40, 0x40],
        'M' => [0x7F, 0x02, 0x0C, 0x02, 0x7F],
        'N' => [0x7F, 0x04, 0x08, 0x10, 0x7F],
        'O' => [0x3E, 0x41, 0x41, 0x41, 0x3E],
        'P' => [0x7F, 0x09, 0x09, 0x09, 0x06],
        'R' => [0x7F, 0x09, 0x19, 0x29, 0x46],
        'S' => [0x46, 0x49, 0x49, 0x49, 0x31],
        'T' => [0x01, 0x01, 0x7F, 0x01, 0x01],
        'U' => [0x3F, 0x40, 0x40, 0x40, 0x3F],
        'V' => [0x1F, 0x20, 0x40, 0x20, 0x1F],
        'Z' => [0x61, 0x51, 0x49, 0x45, 0x43],
        '.' => [0x00, 0x60, 0x60, 0x00, 0x00],
        ':' => [0x00, 0x36, 0x36, 0x00, 0x00],
        '/' => [0x20, 0x10, 0x08, 0x04, 0x02],
        '+' => [0x08, 0x08, 0x3E, 0x08, 0x08],
        '-' => [0x08, 0x08, 0x08, 0x08, 0x08],
        '|' => [0x00, 0x00, 0x7F, 0x00, 0x00],
        _ => [0x00, 0x00, 0x00, 0x00, 0x00],
    }
}

fn draw_text(buf: &mut [u16], mut x: usize, y: usize, text: &str, color: u16) {
    for ch in text.chars() {
        let g = glyph_5x7(ch);
        for (col_idx, &bits) in g.iter().enumerate() {
            let px = x + col_idx;
            if px >= SCREEN_WIDTH {
                return;
            }
            for row in 0..7 {
                if (bits & (1 << row)) != 0 {
                    let py = y + row;
                    if py < SCREEN_HEIGHT {
                        buf[py * SCREEN_WIDTH + px] = color;
                    }
                }
            }
        }
        x += 6;
        if x >= SCREEN_WIDTH {
            break;
        }
    }
}
