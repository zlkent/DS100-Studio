//! Bounded local protocol telemetry and STS1 report decoding.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::Instant;

const LATENCY_CAP: usize = 512;
const RESYNC_CAP: usize = 32;
const STOP_CAP: usize = 16;
const SYNC_CAP: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Sts1Report {
    pub elapsed_ms: u32,
    pub epochs: u32,
    pub early_attempts: u32,
    pub early_drains: u32,
    pub waits: u32,
    pub wait_ms: u32,
    pub deadlines: u32,
    pub overflow_faults: u32,
    pub geometry_faults: u32,
    pub peak_queue_bytes: u32,
    pub queue_capacity: u32,
    pub last_fault: u32,
    pub lease_age_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResyncEvent {
    pub elapsed_s: f64,
    pub reason: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticsSnapshot {
    pub requests: u64,
    pub received_bytes: u64,
    pub errors: BTreeMap<String, u64>,
    pub resync_events: Vec<ResyncEvent>,
    pub sync_intervals_seconds: Vec<f64>,
    pub stop_reports: Vec<Sts1Report>,
    pub latency_p50_ms: Option<f64>,
    pub latency_p95_ms: Option<f64>,
    pub latency_samples: usize,
}

pub fn classify_error(text: &str) -> String {
    let lower = text.to_lowercase();
    if lower.contains("crc") || lower.contains("checksum") {
        return "crc".to_string();
    }
    if lower.contains("sequence") || lower.contains("identifier") {
        return "sequence".to_string();
    }
    if lower.contains("geometry") || lower.contains("coordinate") {
        return "geometry".to_string();
    }
    if lower.contains("overflow") {
        return "queue_overflow".to_string();
    }
    if lower.contains("timeout") || lower.contains("timed out") {
        return "transport_timeout".to_string();
    }
    if lower.contains("inactive") {
        return "inactive".to_string();
    }
    if lower.contains("new baseline") {
        return "baseline_required".to_string();
    }
    "protocol".to_string()
}

pub fn parse_sts1(payload: &[u8]) -> Result<Option<Sts1Report>, String> {
    if payload.is_empty() {
        return Ok(None);
    }
    if payload.len() != 64 {
        return Err("The STS1 reply length is invalid.".to_string());
    }
    let mut words = [0u32; 16];
    for (i, chunk) in payload.chunks_exact(4).enumerate() {
        words[i] = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    if words[0] != 0x31535453 || words[1] != 1 || words[15] != 0 {
        return Err("The STS1 reply header is invalid.".to_string());
    }
    if !matches!(words[12], 4096 | 8192 | 16384) {
        return Err("The STS1 queue capacity is invalid.".to_string());
    }
    Ok(Some(Sts1Report {
        elapsed_ms: words[2],
        epochs: words[3],
        early_attempts: words[4],
        early_drains: words[5],
        waits: words[6],
        wait_ms: words[7],
        deadlines: words[8],
        overflow_faults: words[9],
        geometry_faults: words[10],
        peak_queue_bytes: words[11],
        queue_capacity: words[12],
        last_fault: words[13],
        lease_age_ms: words[14],
    }))
}

#[derive(Debug)]
struct Inner {
    started_at: Instant,
    requests: u64,
    received_bytes: u64,
    errors: BTreeMap<String, u64>,
    latencies: VecDeque<f64>,
    resync_events: VecDeque<ResyncEvent>,
    stop_reports: VecDeque<Sts1Report>,
    sync_intervals: VecDeque<f64>,
    sync_started: Option<Instant>,
}

#[derive(Debug)]
pub struct Diagnostics {
    inner: Mutex<Inner>,
}

impl Default for Diagnostics {
    fn default() -> Self {
        Self::new()
    }
}

impl Diagnostics {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                started_at: Instant::now(),
                requests: 0,
                received_bytes: 0,
                errors: BTreeMap::new(),
                latencies: VecDeque::with_capacity(LATENCY_CAP),
                resync_events: VecDeque::with_capacity(RESYNC_CAP),
                stop_reports: VecDeque::with_capacity(STOP_CAP),
                sync_intervals: VecDeque::with_capacity(SYNC_CAP),
                sync_started: None,
            }),
        }
    }

    pub fn record_request(&self, elapsed_s: f64, received: usize, error: Option<&str>) {
        let mut g = self.inner.lock().unwrap();
        g.requests += 1;
        g.received_bytes += received as u64;
        if g.latencies.len() == LATENCY_CAP {
            g.latencies.pop_front();
        }
        g.latencies.push_back(elapsed_s);
        if let Some(err) = error {
            let key = classify_error(err);
            *g.errors.entry(key).or_insert(0) += 1;
        }
    }

    pub fn record_resync(&self, text: &str) {
        let mut g = self.inner.lock().unwrap();
        if g.resync_events.len() == RESYNC_CAP {
            g.resync_events.pop_front();
        }
        let elapsed_s = g.started_at.elapsed().as_secs_f64();
        g.resync_events.push_back(ResyncEvent {
            elapsed_s,
            reason: classify_error(text),
            text: text.to_string(),
        });
    }

    pub fn record_sync(&self, active: bool) {
        let mut g = self.inner.lock().unwrap();
        if active {
            g.sync_started = Some(Instant::now());
        } else if let Some(started) = g.sync_started.take() {
            if g.sync_intervals.len() == SYNC_CAP {
                g.sync_intervals.pop_front();
            }
            g.sync_intervals.push_back(started.elapsed().as_secs_f64());
        }
    }

    pub fn record_stop(&self, payload: &[u8]) -> Result<(), String> {
        if let Some(report) = parse_sts1(payload)? {
            let mut g = self.inner.lock().unwrap();
            if g.stop_reports.len() == STOP_CAP {
                g.stop_reports.pop_front();
            }
            g.stop_reports.push_back(report);
        }
        Ok(())
    }

    pub fn snapshot(&self) -> DiagnosticsSnapshot {
        let g = self.inner.lock().unwrap();
        let mut ordered: Vec<f64> = g.latencies.iter().copied().collect();
        ordered.sort_by(|a, b| a.total_cmp(b));
        let percentile = |p: f64| -> Option<f64> {
            if ordered.is_empty() {
                None
            } else {
                let idx = (((ordered.len() - 1) as f64) * p) as usize;
                Some(ordered[idx.min(ordered.len() - 1)] * 1000.0)
            }
        };
        DiagnosticsSnapshot {
            requests: g.requests,
            received_bytes: g.received_bytes,
            errors: g.errors.clone(),
            resync_events: g.resync_events.iter().cloned().collect(),
            sync_intervals_seconds: g.sync_intervals.iter().copied().collect(),
            stop_reports: g.stop_reports.iter().cloned().collect(),
            latency_p50_ms: percentile(0.5),
            latency_p95_ms: percentile(0.95),
            latency_samples: ordered.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sts1_valid_and_invalid() {
        let mut buf = [0u8; 64];
        buf[0..4].copy_from_slice(&0x31535453u32.to_le_bytes());
        buf[4..8].copy_from_slice(&1u32.to_le_bytes());
        buf[8..12].copy_from_slice(&123u32.to_le_bytes()); // elapsed_ms
        buf[48..52].copy_from_slice(&16384u32.to_le_bytes()); // queue_capacity
        let rep = parse_sts1(&buf).unwrap().unwrap();
        assert_eq!(rep.elapsed_ms, 123);
        assert_eq!(rep.queue_capacity, 16384);

        buf[48..52].copy_from_slice(&999u32.to_le_bytes());
        assert!(parse_sts1(&buf).is_err());
    }
}
