//! Time-domain, edge-timing, FFT spectrum, and anomaly analysis for oscilloscope waveforms.

use rustfft::{num_complex::Complex, FftPlanner};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::f64::consts::PI;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformPoint {
    pub t_s: f64,
    pub v: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FftPeak {
    pub freq_hz: f64,
    pub magnitude_vrms: f64,
    pub magnitude_dbv: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelMetrics {
    pub channel: String,
    pub sample_count: usize,
    pub duration_s: f64,
    pub v_max: f64,
    pub v_min: f64,
    pub v_pp: f64,
    pub v_avg: f64,
    pub v_rms: f64,
    pub v_ac_rms: f64,
    pub dc_offset: f64,
    pub freq_hz: Option<f64>,
    pub period_s: Option<f64>,
    pub duty_cycle_pct: Option<f64>,
    pub rise_time_s: Option<f64>,
    pub fall_time_s: Option<f64>,
    pub overshoot_pct: Option<f64>,
    pub edge_count: usize,
    pub clipping_suspected: bool,
    pub dominant_freq_hz: Option<f64>,
    pub thd_pct: Option<f64>,
    pub fft_peaks: Vec<FftPeak>,
    pub downsampled: Vec<WaveformPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TwoChannelMetrics {
    pub phase_diff_deg: Option<f64>,
    pub time_delay_s: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformAnalysis {
    pub sample_rate_hz: f64,
    pub sample_count: usize,
    pub channels: BTreeMap<String, ChannelMetrics>,
    pub two_channel: Option<TwoChannelMetrics>,
    pub anomalies: Vec<String>,
}

fn downsample(time_s: &[f64], vals: &[f64], max_points: usize) -> Vec<WaveformPoint> {
    let n = time_s.len().min(vals.len());
    if n <= max_points {
        return (0..n)
            .map(|i| WaveformPoint {
                t_s: time_s[i],
                v: vals[i],
            })
            .collect();
    }
    let step = n as f64 / max_points as f64;
    (0..max_points)
        .map(|k| {
            let idx = ((k as f64 * step) as usize).min(n - 1);
            WaveformPoint {
                t_s: time_s[idx],
                v: vals[idx],
            }
        })
        .collect()
}

fn compute_fft(vals: &[f64], sr: f64) -> (Option<f64>, Option<f64>, Vec<FftPeak>) {
    if vals.len() < 16 || sr <= 0.0 || !sr.is_finite() {
        return (None, None, Vec::new());
    }
    let max_n = vals.len().min(65536);
    let n = max_n.next_power_of_two() / if max_n.is_power_of_two() { 1 } else { 2 };
    if n < 16 {
        return (None, None, Vec::new());
    }
    let mean = vals[..n].iter().sum::<f64>() / n as f64;
    let mut buffer: Vec<Complex<f64>> = Vec::with_capacity(n);
    let mut win_sum = 0.0;
    for (i, &v) in vals[..n].iter().enumerate() {
        let w = 0.5 * (1.0 - (2.0 * PI * i as f64 / (n - 1) as f64).cos());
        win_sum += w;
        buffer.push(Complex::new((v - mean) * w, 0.0));
    }
    let mut planner = FftPlanner::new();
    let fft = planner.plan_fft_forward(n);
    fft.process(&mut buffer);

    let half = n / 2;
    let mut bins: Vec<(usize, f64, f64)> = Vec::with_capacity(half);
    for (k, c) in buffer.iter().enumerate().take(half).skip(1) {
        let amp_peak = (2.0 * c.norm()) / win_sum.max(1e-12);
        let vrms = amp_peak / std::f64::consts::SQRT_2;
        let freq = k as f64 * sr / n as f64;
        bins.push((k, freq, vrms));
    }

    bins.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut peaks: Vec<FftPeak> = Vec::new();
    for &(_k, freq, vrms) in &bins {
        if peaks
            .iter()
            .any(|p| (p.freq_hz - freq).abs() < (sr / n as f64) * 2.5)
        {
            continue;
        }
        let dbv = 20.0 * vrms.max(1e-12).log10();
        peaks.push(FftPeak {
            freq_hz: freq,
            magnitude_vrms: vrms,
            magnitude_dbv: dbv,
        });
        if peaks.len() >= 5 {
            break;
        }
    }

    let dominant = peaks.first().map(|p| p.freq_hz);
    let thd_pct = if let Some(f0) = dominant {
        if let Some(f0_amp) = peaks.first().map(|p| p.magnitude_vrms) {
            if f0_amp > 1e-9 && f0 > 0.0 {
                let mut harm_sq = 0.0;
                for h in 2..=5 {
                    let target = f0 * h as f64;
                    if target >= sr * 0.5 {
                        break;
                    }
                    let target_bin = (target * n as f64 / sr).round() as usize;
                    let mut best = 0.0f64;
                    for dk in target_bin.saturating_sub(2)..=(target_bin + 2).min(half - 1) {
                        if dk == 0 {
                            continue;
                        }
                        let amp_peak = (2.0 * buffer[dk].norm()) / win_sum.max(1e-12);
                        let vrms = amp_peak / std::f64::consts::SQRT_2;
                        best = best.max(vrms);
                    }
                    harm_sq += best * best;
                }
                Some((harm_sq.sqrt() / f0_amp) * 100.0)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    (dominant, thd_pct, peaks)
}

fn find_crossings(time_s: &[f64], vals: &[f64], level: f64, hyst: f64) -> (Vec<f64>, Vec<f64>) {
    let mut rising = Vec::new();
    let mut falling = Vec::new();
    let mut state: Option<bool> = None;
    for i in 1..vals.len().min(time_s.len()) {
        let v0 = vals[i - 1];
        let v1 = vals[i];
        match state {
            None => {
                if v0 >= level + hyst {
                    state = Some(true);
                } else if v0 <= level - hyst {
                    state = Some(false);
                }
            }
            Some(false) if v1 >= level + hyst => {
                let frac = if (v1 - v0).abs() > 1e-12 {
                    ((level - v0) / (v1 - v0)).clamp(0.0, 1.0)
                } else {
                    0.5
                };
                rising.push(time_s[i - 1] + frac * (time_s[i] - time_s[i - 1]));
                state = Some(true);
            }
            Some(true) if v1 <= level - hyst => {
                let frac = if (v1 - v0).abs() > 1e-12 {
                    ((level - v0) / (v1 - v0)).clamp(0.0, 1.0)
                } else {
                    0.5
                };
                falling.push(time_s[i - 1] + frac * (time_s[i] - time_s[i - 1]));
                state = Some(false);
            }
            _ => {}
        }
    }
    (rising, falling)
}

fn analyze_single(ch_name: &str, time_s: &[f64], vals: &[f64], sr: f64) -> ChannelMetrics {
    let n = time_s.len().min(vals.len());
    let duration_s = if n >= 2 { time_s[n - 1] - time_s[0] } else { 0.0 };
    let v_max = vals[..n].iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let v_min = vals[..n].iter().copied().fold(f64::INFINITY, f64::min);
    let v_pp = (v_max - v_min).max(0.0);
    let v_avg = vals[..n].iter().sum::<f64>() / n.max(1) as f64;
    let v_rms = (vals[..n].iter().map(|v| v * v).sum::<f64>() / n.max(1) as f64).sqrt();
    let v_ac_rms = (vals[..n]
        .iter()
        .map(|v| (v - v_avg).powi(2))
        .sum::<f64>()
        / n.max(1) as f64)
        .sqrt();

    let mid = 0.5 * (v_max + v_min);
    let hyst = (v_pp * 0.08).max(1e-6);
    let (rising, falling) = if v_pp > 1e-5 {
        find_crossings(time_s, &vals[..n], mid, hyst)
    } else {
        (Vec::new(), Vec::new())
    };
    let edge_count = rising.len() + falling.len();

    let period_s = if rising.len() >= 2 {
        let mut diffs: Vec<f64> = rising.windows(2).map(|w| w[1] - w[0]).collect();
        diffs.sort_by(|a, b| a.total_cmp(b));
        let p = diffs[diffs.len() / 2];
        if p > 0.0 {
            Some(p)
        } else {
            None
        }
    } else if falling.len() >= 2 {
        let mut diffs: Vec<f64> = falling.windows(2).map(|w| w[1] - w[0]).collect();
        diffs.sort_by(|a, b| a.total_cmp(b));
        let p = diffs[diffs.len() / 2];
        if p > 0.0 {
            Some(p)
        } else {
            None
        }
    } else {
        None
    };
    let freq_hz = period_s.map(|p| 1.0 / p);

    // Duty cycle: average high time / period across paired rising->falling
    let duty_cycle_pct = if let Some(p) = period_s {
        let mut duties = Vec::new();
        for &r in &rising {
            if let Some(&f) = falling.iter().find(|&&f| f > r && f - r <= p) {
                duties.push(((f - r) / p) * 100.0);
            }
        }
        if duties.is_empty() {
            None
        } else {
            Some(duties.iter().sum::<f64>() / duties.len() as f64)
        }
    } else {
        None
    };

    // Rise / fall time (10% to 90%)
    let (rise_time_s, fall_time_s) = if v_pp > 1e-4 && edge_count >= 1 {
        let lo = v_min + 0.1 * v_pp;
        let hi = v_min + 0.9 * v_pp;
        let mut rt = None;
        let mut ft = None;
        for i in 1..n {
            if rt.is_none() && vals[i - 1] <= lo && vals[i] > lo {
                let t10 = time_s[i - 1];
                for j in i..n {
                    if vals[j] >= hi {
                        rt = Some((time_s[j] - t10).max(0.0));
                        break;
                    }
                    if vals[j] < lo {
                        break;
                    }
                }
            }
            if ft.is_none() && vals[i - 1] >= hi && vals[i] < hi {
                let t90 = time_s[i - 1];
                for j in i..n {
                    if vals[j] <= lo {
                        ft = Some((time_s[j] - t90).max(0.0));
                        break;
                    }
                    if vals[j] > hi {
                        break;
                    }
                }
            }
            if rt.is_some() && ft.is_some() {
                break;
            }
        }
        (rt, ft)
    } else {
        (None, None)
    };

    // Overshoot check against high plateau (90th percentile of upper half)
    let overshoot_pct = if v_pp > 1e-4 && edge_count >= 2 {
        let mut highs: Vec<f64> = vals[..n].iter().copied().filter(|&v| v > mid).collect();
        if highs.len() >= 8 {
            highs.sort_by(|a, b| a.total_cmp(b));
            let plateau = highs[highs.len() / 2];
            let span = (plateau - v_min).max(1e-6);
            let ov = ((v_max - plateau) / span) * 100.0;
            if ov > 1.0 && ov < 100.0 {
                Some(ov)
            } else {
                Some(0.0)
            }
        } else {
            None
        }
    } else {
        None
    };

    // Clipping detection: significant sample cluster sitting right at v_max or v_min
    let clipping_suspected = if v_pp > 0.2 && n >= 32 {
        let tol = v_pp * 0.005;
        let top_hits = vals[..n].iter().filter(|&&v| (v_max - v).abs() <= tol).count();
        let bot_hits = vals[..n].iter().filter(|&&v| (v - v_min).abs() <= tol).count();
        // Flat top/bottom in square wave is normal; flag when sine-like or huge plateau with THD > 12%
        top_hits > n / 8 && bot_hits > n / 8 && duty_cycle_pct.is_some_and(|d| (45.0..=55.0).contains(&d))
            && rise_time_s.is_some_and(|rt| period_s.is_some_and(|p| rt > p * 0.06))
    } else {
        false
    };

    let (dominant_freq_hz, thd_pct, fft_peaks) = compute_fft(&vals[..n], sr);
    let downsampled = downsample(time_s, &vals[..n], 256);

    ChannelMetrics {
        channel: ch_name.to_string(),
        sample_count: n,
        duration_s,
        v_max,
        v_min,
        v_pp,
        v_avg,
        v_rms,
        v_ac_rms,
        dc_offset: v_avg,
        freq_hz,
        period_s,
        duty_cycle_pct,
        rise_time_s,
        fall_time_s,
        overshoot_pct,
        edge_count,
        clipping_suspected,
        dominant_freq_hz,
        thd_pct,
        fft_peaks,
        downsampled,
    }
}

pub fn analyze_waveform(
    time_s: &[f64],
    channels: &BTreeMap<u8, Vec<f64>>,
    sample_rate_hz: f64,
) -> WaveformAnalysis {
    let mut out_channels = BTreeMap::new();
    let mut anomalies = Vec::new();

    let sr = if sample_rate_hz > 0.0 && sample_rate_hz.is_finite() {
        sample_rate_hz
    } else if time_s.len() >= 2 && time_s[time_s.len() - 1] > time_s[0] {
        (time_s.len() - 1) as f64 / (time_s[time_s.len() - 1] - time_s[0])
    } else {
        1.0
    };

    for (&ch_idx, vals) in channels {
        let name = if ch_idx == 0 {
            "CH A".to_string()
        } else {
            "CH B".to_string()
        };
        let metrics = analyze_single(&name, time_s, vals, sr);

        if metrics.v_pp < 0.015 {
            anomalies.push(format!(
                "{name} 信号峰峰值仅 {:.4} V（近似平直，请检查探头是否接地或未接入信号）",
                metrics.v_pp
            ));
        }
        if metrics.v_avg.abs() > 0.5 && metrics.v_ac_rms > 0.005 && metrics.v_ac_rms < 0.1 * metrics.v_avg.abs() {
            anomalies.push(format!(
                "{name} 存在明显直流偏置 ({:.3} V) 叠加纹波 (AC RMS {:.4} V, Vpp {:.4} V)",
                metrics.v_avg, metrics.v_ac_rms, metrics.v_pp
            ));
        }
        if metrics.clipping_suspected {
            anomalies.push(format!(
                "{name} 疑似存在上下削波失真（顶部/底部平台显著）"
            ));
        }
        if let Some(ov) = metrics.overshoot_pct {
            if ov > 12.0 {
                anomalies.push(format!(
                    "{name} 边沿过冲偏大 ({ov:.1}%)，请检查阻抗匹配或探头接地线长度"
                ));
            }
        }
        if let Some(d) = metrics.duty_cycle_pct {
            if d < 5.0 || d > 95.0 {
                anomalies.push(format!("{name} 占空比极端 ({d:.1}%)"));
            }
        }

        out_channels.insert(name, metrics);
    }

    let two_channel = if let (Some(a), Some(b)) = (channels.get(&0), channels.get(&1)) {
        if let (Some(ma), Some(mb)) = (out_channels.get("CH A"), out_channels.get("CH B")) {
            if let (Some(fa), Some(fb)) = (ma.freq_hz, mb.freq_hz) {
                if (fa - fb).abs() / fa.max(1.0) < 0.05 {
                    let (ra, _) = find_crossings(time_s, a, 0.5 * (ma.v_max + ma.v_min), (ma.v_pp * 0.08).max(1e-6));
                    let (rb, _) = find_crossings(time_s, b, 0.5 * (mb.v_max + mb.v_min), (mb.v_pp * 0.08).max(1e-6));
                    if let (Some(&ta), Some(&tb)) = (ra.first(), rb.first()) {
                        let p = 1.0 / fa;
                        let mut dt = tb - ta;
                        while dt > 0.5 * p {
                            dt -= p;
                        }
                        while dt < -0.5 * p {
                            dt += p;
                        }
                        Some(TwoChannelMetrics {
                            phase_diff_deg: Some((dt / p) * 360.0),
                            time_delay_s: Some(dt),
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    WaveformAnalysis {
        sample_rate_hz: sr,
        sample_count: time_s.len(),
        channels: out_channels,
        two_channel,
        anomalies,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsp_measures_sine_frequency_and_vpp() {
        let sr = 100_000.0;
        let n = 2000;
        let t: Vec<f64> = (0..n).map(|i| i as f64 / sr).collect();
        let ch_a: Vec<f64> = t
            .iter()
            .map(|&x| 1.5 * (2.0 * PI * 1_000.0 * x).sin() + 0.5)
            .collect();
        let mut map = BTreeMap::new();
        map.insert(0u8, ch_a);
        let res = analyze_waveform(&t, &map, sr);
        let m = &res.channels["CH A"];
        assert!((m.v_pp - 3.0).abs() < 0.05);
        assert!((m.v_avg - 0.5).abs() < 0.02);
        assert!((m.freq_hz.unwrap() - 1_000.0).abs() < 15.0);
        assert!((m.dominant_freq_hz.unwrap() - 1_000.0).abs() < 60.0);
    }
}
