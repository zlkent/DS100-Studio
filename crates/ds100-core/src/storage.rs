//! Stock DS100 USB drive file scanning, CFG inspection, and CSV waveform loader.

use crate::protocol::ProtocolError;
use encoding_rs::GB18030;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceFileEntry {
    pub name: String,
    pub path: String,
    pub kind: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CsvWaveform {
    pub format: String,
    pub source: String,
    pub sample_rate_hz: Option<f64>,
    pub sample_count: usize,
    pub xlabel: String,
    pub ylabel: String,
    pub column_names: Vec<String>,
    pub probe_factors: BTreeMap<u8, f64>,
    pub source_units: BTreeMap<u8, String>,
    pub units_verified: bool,
    pub time_s: Vec<f64>,
    pub channels: BTreeMap<u8, Vec<f64>>,
}

pub fn find_device_files(root: &Path) -> Result<Vec<DeviceFileEntry>, ProtocolError> {
    let entries = fs::read_dir(root)
        .map_err(|e| ProtocolError::Protocol(format!("Cannot read drive directory: {e}")))?;
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = ext.to_ascii_lowercase();
        if lower != "csv" && lower != "bmp" {
            continue;
        }
        let meta = entry.metadata().ok();
        out.push(DeviceFileEntry {
            name: path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path: path.to_string_lossy().into_owned(),
            kind: lower,
            size_bytes: meta.map(|m| m.len()).unwrap_or(0),
        });
    }
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(out)
}

pub fn read_cfg(root: &Path) -> Result<(usize, String, Vec<u8>), ProtocolError> {
    let data = fs::read(root.join("CFG"))
        .map_err(|e| ProtocolError::Protocol(format!("Cannot read CFG: {e}")))?;
    if data.len() != 480 {
        return Err(ProtocolError::Protocol(
            "The device configuration does not have the expected 480-byte size.".into(),
        ));
    }
    let sha = hex::encode(Sha256::digest(&data));
    Ok((data.len(), sha, data))
}

fn decode_csv_text(bytes: &[u8]) -> String {
    let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(stripped) {
        s.to_string()
    } else {
        let (cow, _, _) = GB18030.decode(bytes);
        cow.into_owned()
    }
}

pub fn load_csv(path: &Path) -> Result<CsvWaveform, ProtocolError> {
    let data = fs::read(path)
        .map_err(|e| ProtocolError::Protocol(format!("Failed to read CSV file: {e}")))?;
    load_csv_bytes(&data, &path.to_string_lossy())
}

pub fn load_csv_bytes(data: &[u8], source: &str) -> Result<CsvWaveform, ProtocolError> {
    if data.len() > 32 * 1024 * 1024 {
        return Err(ProtocolError::Protocol(
            "The CSV file exceeds the 32 MiB size limit.".into(),
        ));
    }
    let text = decode_csv_text(data);
    let semi = text.matches(';').count();
    let comma = text.matches(',').count();
    let delimiter = if semi > comma { b';' } else { b',' };

    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(text.as_bytes());

    let mut fields_list: Vec<Vec<String>> = Vec::new();
    for rec in reader.records() {
        let record = rec.map_err(|e| ProtocolError::Protocol(format!("CSV parse error: {e}")))?;
        let mut fields: Vec<String> = record.iter().map(|s| s.trim().to_string()).collect();
        while fields.last().is_some_and(|f| f.is_empty()) {
            fields.pop();
        }
        if !fields.is_empty() {
            fields_list.push(fields);
        }
    }

    let ch_re = Regex::new(r"(?i)^CH[AB]\s*\(").unwrap();
    let sr_re = Regex::new(r"(?i)^sampling\s+rate\s*:").unwrap();

    for (idx, fields) in fields_list.iter().enumerate() {
        if fields.iter().any(|f| ch_re.is_match(f)) && fields.iter().any(|f| sr_re.is_match(f)) {
            return parse_stock_csv(fields, &fields_list[idx + 1..], source);
        }
    }

    // Generic numeric CSV fallback
    let mut rows: Vec<Vec<f64>> = Vec::new();
    let mut headers: Vec<Vec<String>> = Vec::new();
    for fields in fields_list {
        let parsed: Result<Vec<f64>, _> = fields.iter().map(|f| f.parse::<f64>()).collect();
        match parsed {
            Ok(vals) if (1..=8).contains(&vals.len()) && vals.iter().all(|v| v.is_finite()) => {
                rows.push(vals);
            }
            _ => headers.push(fields),
        }
    }
    if rows.is_empty() {
        return Err(ProtocolError::Protocol(
            "The CSV file contains no supported numeric sample rows.".into(),
        ));
    }
    let mut counts: HashMap<usize, usize> = HashMap::new();
    for r in &rows {
        *counts.entry(r.len()).or_insert(0) += 1;
    }
    let width = counts
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .map(|(w, _)| w)
        .unwrap_or(1);
    let filtered: Vec<Vec<f64>> = rows.into_iter().filter(|r| r.len() == width).collect();
    if filtered.len() < 2 {
        return Err(ProtocolError::Protocol(
            "The CSV file must contain at least two sample rows.".into(),
        ));
    }

    let names = headers
        .iter()
        .rev()
        .find(|h| h.len() == width)
        .cloned()
        .unwrap_or_else(|| (0..width).map(|i| format!("列 {}", i + 1)).collect());

    let mut channels = BTreeMap::new();
    let (time_s, xlabel, sample_rate_hz) = if width == 1 {
        let ch0: Vec<f64> = filtered.iter().map(|r| r[0]).collect();
        let t: Vec<f64> = (0..ch0.len()).map(|i| i as f64).collect();
        channels.insert(0, ch0);
        (t, "采样点".to_string(), None)
    } else {
        let t: Vec<f64> = filtered.iter().map(|r| r[0]).collect();
        for c in 1..width {
            channels.insert((c - 1) as u8, filtered.iter().map(|r| r[c]).collect());
        }
        let dt = (t[t.len() - 1] - t[0]) / (t.len() - 1) as f64;
        let sr = if dt > 0.0 && dt.is_finite() {
            Some(1.0 / dt)
        } else {
            None
        };
        (t, names[0].clone(), sr)
    };

    Ok(CsvWaveform {
        format: "generic".to_string(),
        source: source.to_string(),
        sample_rate_hz,
        sample_count: time_s.len(),
        xlabel,
        ylabel: "数据值 · 单位见 CSV".to_string(),
        column_names: names,
        probe_factors: BTreeMap::new(),
        source_units: BTreeMap::new(),
        units_verified: false,
        time_s,
        channels,
    })
}

fn parse_stock_csv(
    fields: &[String],
    rows: &[Vec<String>],
    source: &str,
) -> Result<CsvWaveform, ProtocolError> {
    let spec = Regex::new(
        r"(?i)^CH([AB])\s*\(\s*(V|mV|uV|µV|μV)\s*\)\s*probe\s*:\s*[Xx×]?\s*([0-9]+(?:\.[0-9]+)?)$",
    )
    .unwrap();
    let sr_re = Regex::new(r"(?i)^sampling\s+rate\s*:").unwrap();

    let mut columns: Vec<(u8, String, f64)> = Vec::new();
    let mut sample_rate: Option<f64> = None;

    for field in fields {
        if let Some(cap) = spec.captures(field) {
            let ch_idx = if cap[1].eq_ignore_ascii_case("A") { 0 } else { 1 };
            let unit = cap[2].to_string();
            let probe: f64 = cap[3].parse().map_err(|_| {
                ProtocolError::Protocol("The CSV probe factor is invalid.".into())
            })?;
            if probe <= 0.0 || !probe.is_finite() {
                return Err(ProtocolError::Protocol(
                    "The CSV probe factor must be greater than zero.".into(),
                ));
            }
            columns.push((ch_idx, unit, probe));
        } else if sr_re.is_match(field) {
            let rhs = field.split_once(':').map(|x| x.1.trim()).unwrap_or("");
            let sr: f64 = rhs.parse().map_err(|_| {
                ProtocolError::Protocol("The CSV sampling rate is invalid.".into())
            })?;
            sample_rate = Some(sr);
        } else {
            return Err(ProtocolError::Protocol(
                "The DS100 CSV header contains an unsupported channel or unit.".into(),
            ));
        }
    }

    if columns.is_empty() || columns.len() > 2 {
        return Err(ProtocolError::Protocol(
            "The DS100 CSV channel header is invalid.".into(),
        ));
    }
    if columns.len() == 2 && columns[0].0 == columns[1].0 {
        return Err(ProtocolError::Protocol(
            "The DS100 CSV channel header contains duplicate channels.".into(),
        ));
    }
    let sr = sample_rate.ok_or_else(|| {
        ProtocolError::Protocol("The CSV sampling rate is missing.".into())
    })?;
    if !sr.is_finite() || sr <= 0.0 {
        return Err(ProtocolError::Protocol(
            "The CSV sampling rate must be finite and greater than zero.".into(),
        ));
    }

    let mut channels: BTreeMap<u8, Vec<f64>> = BTreeMap::new();
    for (ch, _, _) in &columns {
        channels.insert(*ch, Vec::with_capacity(rows.len()));
    }

    let mut sample_count = 0usize;
    for row in rows {
        if row.len() != columns.len() {
            return Err(ProtocolError::Protocol(
                "The DS100 CSV contains an invalid sample row.".into(),
            ));
        }
        for (col_idx, (ch, unit, _)) in columns.iter().enumerate() {
            let val: f64 = row[col_idx].parse().map_err(|_| {
                ProtocolError::Protocol("The DS100 CSV contains an invalid sample row.".into())
            })?;
            if !val.is_finite() {
                return Err(ProtocolError::Protocol(
                    "The DS100 CSV contains a non-finite sample.".into(),
                ));
            }
            let mult = match unit.to_ascii_lowercase().as_str() {
                "v" => 1.0,
                "mv" => 1e-3,
                _ => 1e-6,
            };
            channels.get_mut(ch).unwrap().push(val * mult);
        }
        sample_count += 1;
    }

    if sample_count < 2 {
        return Err(ProtocolError::Protocol(
            "The CSV file must contain at least two sample rows.".into(),
        ));
    }

    let time_s: Vec<f64> = (0..sample_count).map(|i| i as f64 / sr).collect();
    let mut probe_factors = BTreeMap::new();
    let mut source_units = BTreeMap::new();
    for (ch, unit, probe) in &columns {
        probe_factors.insert(*ch, *probe);
        source_units.insert(*ch, unit.clone());
    }

    Ok(CsvWaveform {
        format: "ds100-stock".to_string(),
        source: source.to_string(),
        sample_rate_hz: Some(sr),
        sample_count,
        xlabel: "时间 / s".to_string(),
        ylabel: "电压 / V（按 CSV 单位）".to_string(),
        column_names: fields[..columns.len()].to_vec(),
        probe_factors,
        source_units,
        units_verified: true,
        time_s,
        channels,
    })
}

pub fn builtin_demo_csv(preset: &str) -> CsvWaveform {
    let count = 2048usize;
    let sr = 1_000_000.0;
    let time_s: Vec<f64> = (0..count).map(|i| i as f64 / sr).collect();
    let mut channels = BTreeMap::new();
    let (label, mut ch_a, mut ch_b) = (
        preset.to_string(),
        Vec::with_capacity(count),
        Vec::with_capacity(count),
    );
    match preset {
        "power_ripple" => {
            for (i, &t) in time_s.iter().enumerate() {
                let ripple = 0.045 * (2.0 * PI * 120_000.0 * t).sin()
                    + 0.015 * (2.0 * PI * 240_000.0 * t).cos()
                    + (((i % 7) as f64 - 3.0) * 0.002);
                ch_a.push(3.30 + ripple);
                ch_b.push(1.80 + 0.012 * (2.0 * PI * 120_000.0 * t + 0.6).sin());
            }
            channels.insert(0, ch_a);
            channels.insert(1, ch_b);
        }
        "phase_sine" => {
            for &t in &time_s {
                ch_a.push(2.0 * (2.0 * PI * 5_000.0 * t).sin());
                ch_b.push(1.5 * (2.0 * PI * 5_000.0 * t - 60f64.to_radians()).sin());
            }
            channels.insert(0, ch_a);
            channels.insert(1, ch_b);
        }
        _ => {
            // 10kHz PWM switching with slight ringing
            let freq = 10_000.0;
            for &t in &time_s {
                let cyc = (t * freq).fract();
                let ring = if cyc < 0.08 {
                    0.35 * (-cyc * 55.0).exp() * (2.0 * PI * 180_000.0 * t).sin()
                } else {
                    0.0
                };
                let v_a = if cyc < 0.38 { 3.30 + ring } else { 0.0 };
                let v_b = 1.65 + 1.45 * (2.0 * PI * freq * t).sin();
                ch_a.push(v_a);
                ch_b.push(v_b);
            }
            channels.insert(0, ch_a);
            channels.insert(1, ch_b);
        }
    }
    let _ = PathBuf::new();
    CsvWaveform {
        format: "ds100-demo".to_string(),
        source: format!("builtin://{label}"),
        sample_rate_hz: Some(sr),
        sample_count: count,
        xlabel: "时间 / s".to_string(),
        ylabel: "电压 / V".to_string(),
        column_names: vec!["CHA (V)".into(), "CHB (V)".into()],
        probe_factors: BTreeMap::from([(0, 1.0), (1, 1.0)]),
        source_units: BTreeMap::from([(0, "V".into()), (1, "V".into())]),
        units_verified: true,
        time_s,
        channels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_csv_parses_mv_without_double_probe_scaling() {
        let raw = "CHA(mV) probe:X10, CHB(V) probe:x1, sampling rate:1000000\n500, 1.5\n1500, 2.5\n500, 1.5\n";
        let wf = load_csv_bytes(raw.as_bytes(), "test.csv").unwrap();
        assert_eq!(wf.format, "ds100-stock");
        assert_eq!(wf.sample_rate_hz, Some(1_000_000.0));
        assert!((wf.channels[&0][0] - 0.5).abs() < 1e-9);
        assert!((wf.channels[&0][1] - 1.5).abs() < 1e-9);
        assert!((wf.channels[&1][0] - 1.5).abs() < 1e-9);
        assert_eq!(wf.probe_factors[&0], 10.0);
    }
}
