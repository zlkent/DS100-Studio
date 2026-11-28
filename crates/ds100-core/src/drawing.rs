//! DRW1 incremental drawing stream decoder and session state.

use crate::protocol::{
    parse_tile, ProtocolError, ENC_RAW565, MAX_PAYLOAD, SCREEN_HEIGHT, SCREEN_WIDTH,
};

pub const PACKET_SIZE: usize = 20;
const RECORD_SIZE: usize = 4;
const CMD_CLEAR: u8 = 0;
const CMD_POINT: u8 = 1;
const CMD_FILL: u8 = 2;
const CMD_SPAN: u8 = 3;
const CMD_PRESENT: u8 = 4;
const CMD_VSPAN: u8 = 5;
const FLAG_RESET: u16 = 1;
const FLAG_BASELINE: u8 = 1;

#[derive(Debug, Clone)]
pub struct DrawReplay {
    pub pixels: Vec<u16>,
    pub epoch: Option<u32>,
    pub next_record: u32,
    pub frame_id: Option<u32>,
    pub ready: bool,
    pub last_frame: Option<Vec<u16>>,
}

impl Default for DrawReplay {
    fn default() -> Self {
        Self::new()
    }
}

impl DrawReplay {
    pub fn new() -> Self {
        Self {
            pixels: vec![0u16; SCREEN_WIDTH * SCREEN_HEIGHT],
            epoch: None,
            next_record: 0,
            frame_id: None,
            ready: false,
            last_frame: None,
        }
    }

    pub fn apply(&mut self, data: &[u8]) -> Result<Vec<(u32, Vec<u16>)>, ProtocolError> {
        match self.apply_inner(data) {
            Ok(frames) => Ok(frames),
            Err(err) => {
                self.ready = false;
                self.last_frame = None;
                Err(err)
            }
        }
    }

    fn apply_inner(&mut self, data: &[u8]) -> Result<Vec<(u32, Vec<u16>)>, ProtocolError> {
        if !(PACKET_SIZE..=MAX_PAYLOAD).contains(&data.len()) {
            return Err(ProtocolError::ResyncRequired(
                "The drawing packet length is invalid.".into(),
            ));
        }
        if &data[0..4] != b"DRW1" {
            return Err(ProtocolError::ResyncRequired(
                "The drawing packet header is invalid.".into(),
            ));
        }
        let epoch = u32::from_le_bytes(data[4..8].try_into().unwrap());
        let first = u32::from_le_bytes(data[8..12].try_into().unwrap());
        let count = u32::from_le_bytes(data[12..16].try_into().unwrap());
        let flags = u16::from_le_bytes(data[16..18].try_into().unwrap());
        if (flags & !FLAG_RESET) != 0 || count > 4096 || data[18..20] != [0, 0] {
            return Err(ProtocolError::ResyncRequired(
                "The drawing packet header is invalid.".into(),
            ));
        }
        let reset = (flags & FLAG_RESET) != 0;
        let (mut ready, mut frame_id) = if reset {
            if first != 0 || count == 0 || self.epoch == Some(epoch) {
                return Err(ProtocolError::ResyncRequired(
                    "A drawing reset requires a new epoch and record zero.".into(),
                ));
            }
            (false, None)
        } else {
            if self.epoch != Some(epoch) || first != self.next_record {
                return Err(ProtocolError::ResyncRequired(
                    "Drawing records are missing or out of order.".into(),
                ));
            }
            (self.ready, self.frame_id)
        };
        if first as u64 + count as u64 > u32::MAX as u64 {
            return Err(ProtocolError::ResyncRequired(
                "The drawing record sequence requires a new epoch.".into(),
            ));
        }

        let mut canvas = self.pixels.clone();
        let mut frames = Vec::new();
        let mut offset = PACKET_SIZE;
        let mut work = 0usize;

        for index in 0..count {
            if offset + RECORD_SIZE > data.len() {
                return Err(ProtocolError::ResyncRequired(
                    "The drawing record header is incomplete.".into(),
                ));
            }
            let command = data[offset];
            let options = data[offset + 1];
            let length = u16::from_le_bytes([data[offset + 2], data[offset + 3]]) as usize;
            offset += RECORD_SIZE;
            if offset + length > data.len() {
                return Err(ProtocolError::ResyncRequired(
                    "The drawing record is incomplete.".into(),
                ));
            }
            let body = &data[offset..offset + length];
            offset += length;

            let allowed_opt = if command == CMD_PRESENT { FLAG_BASELINE } else { 0 };
            if (options & !allowed_opt) != 0 {
                return Err(ProtocolError::ResyncRequired(
                    "The drawing record flags are invalid.".into(),
                ));
            }
            if reset && index == 0 && command != CMD_CLEAR {
                return Err(ProtocolError::ResyncRequired(
                    "A drawing baseline must start with a clear command.".into(),
                ));
            }

            match command {
                CMD_CLEAR => {
                    if length != 2 {
                        return Err(ProtocolError::ResyncRequired(
                            "The clear command length is invalid.".into(),
                        ));
                    }
                    let color = u16::from_le_bytes([body[0], body[1]]);
                    canvas.fill(color);
                    work += canvas.len();
                }
                CMD_POINT => {
                    if length != 6 {
                        return Err(ProtocolError::ResyncRequired(
                            "The point command length is invalid.".into(),
                        ));
                    }
                    let x = u16::from_le_bytes([body[0], body[1]]) as usize;
                    let y = u16::from_le_bytes([body[2], body[3]]) as usize;
                    let color = u16::from_le_bytes([body[4], body[5]]);
                    if x >= SCREEN_WIDTH || y >= SCREEN_HEIGHT {
                        return Err(ProtocolError::ResyncRequired(
                            "The drawing point is outside the screen.".into(),
                        ));
                    }
                    canvas[y * SCREEN_WIDTH + x] = color;
                    work += 1;
                }
                CMD_FILL => {
                    if length != 10 {
                        return Err(ProtocolError::ResyncRequired(
                            "The fill command length is invalid.".into(),
                        ));
                    }
                    let x0 = u16::from_le_bytes([body[0], body[1]]) as usize;
                    let y0 = u16::from_le_bytes([body[2], body[3]]) as usize;
                    let x1 = u16::from_le_bytes([body[4], body[5]]) as usize;
                    let y1 = u16::from_le_bytes([body[6], body[7]]) as usize;
                    let color = u16::from_le_bytes([body[8], body[9]]);
                    if x0 > x1 || y0 > y1 || x1 >= SCREEN_WIDTH || y1 >= SCREEN_HEIGHT {
                        return Err(ProtocolError::ResyncRequired(
                            "The drawing rectangle is invalid.".into(),
                        ));
                    }
                    for row in y0..=y1 {
                        let start = row * SCREEN_WIDTH + x0;
                        let end = row * SCREEN_WIDTH + x1 + 1;
                        canvas[start..end].fill(color);
                    }
                    work += (x1 - x0 + 1) * (y1 - y0 + 1);
                }
                CMD_SPAN | CMD_VSPAN => {
                    if length < 8 {
                        return Err(ProtocolError::ResyncRequired(
                            "The pixel span header is incomplete.".into(),
                        ));
                    }
                    let x = u16::from_le_bytes([body[0], body[1]]) as usize;
                    let y = u16::from_le_bytes([body[2], body[3]]) as usize;
                    let span_len = u16::from_le_bytes([body[4], body[5]]) as usize;
                    let encoding = body[6];
                    let reserved = body[7];
                    if reserved != 0 {
                        return Err(ProtocolError::ResyncRequired(
                            "The pixel span reserved field is invalid.".into(),
                        ));
                    }
                    let (w, h) = if command == CMD_SPAN {
                        (span_len, 1)
                    } else {
                        (1, span_len)
                    };
                    let mut tile_buf = Vec::with_capacity(16 + body.len() - 8);
                    tile_buf.extend_from_slice(&0u32.to_le_bytes());
                    tile_buf.extend_from_slice(&(x as u16).to_le_bytes());
                    tile_buf.extend_from_slice(&(y as u16).to_le_bytes());
                    tile_buf.extend_from_slice(&(w as u16).to_le_bytes());
                    tile_buf.extend_from_slice(&(h as u16).to_le_bytes());
                    tile_buf.push(encoding);
                    tile_buf.push(0);
                    tile_buf.extend_from_slice(&0u16.to_le_bytes());
                    tile_buf.extend_from_slice(&body[8..]);
                    let tile = parse_tile(&tile_buf, SCREEN_WIDTH, SCREEN_HEIGHT)
                        .map_err(|e| ProtocolError::ResyncRequired(e.to_string()))?;
                    if command == CMD_SPAN {
                        let start = y * SCREEN_WIDTH + x;
                        canvas[start..start + span_len].copy_from_slice(&tile.pixels);
                    } else {
                        for (i, &px) in tile.pixels.iter().enumerate() {
                            canvas[(y + i) * SCREEN_WIDTH + x] = px;
                        }
                    }
                    work += span_len;
                }
                CMD_PRESENT => {
                    if length != 4 || frames.len() >= 4 {
                        return Err(ProtocolError::ResyncRequired(
                            "The presentation command is invalid.".into(),
                        ));
                    }
                    let current = u32::from_le_bytes(body.try_into().unwrap());
                    if let Some(prev) = frame_id {
                        let diff = current.wrapping_sub(prev);
                        if diff == 0 || diff >= 0x8000_0000 {
                            return Err(ProtocolError::ResyncRequired(
                                "The drawing frame identifier did not advance.".into(),
                            ));
                        }
                    }
                    if !ready && (options & FLAG_BASELINE) == 0 {
                        return Err(ProtocolError::ResyncRequired(
                            "A complete drawing baseline is required.".into(),
                        ));
                    }
                    if ready && (options & FLAG_BASELINE) != 0 {
                        return Err(ProtocolError::ResyncRequired(
                            "A new baseline requires a new epoch.".into(),
                        ));
                    }
                    ready = true;
                    frame_id = Some(current);
                    frames.push((current, canvas.clone()));
                }
                _ => {
                    return Err(ProtocolError::ResyncRequired(
                        "The drawing operation is not supported.".into(),
                    ));
                }
            }
            if work > 4 * canvas.len() {
                return Err(ProtocolError::ResyncRequired(
                    "The drawing packet exceeds the pixel work limit.".into(),
                ));
            }
        }

        if offset != data.len() {
            return Err(ProtocolError::ResyncRequired(
                "The drawing packet has trailing bytes.".into(),
            ));
        }

        self.pixels = canvas;
        self.epoch = Some(epoch);
        self.next_record = first + count;
        self.ready = ready;
        self.frame_id = frame_id;
        if let Some((_, f)) = frames.last() {
            self.last_frame = Some(f.clone());
        }
        let _ = ENC_RAW565;
        Ok(frames)
    }
}

#[derive(Debug, Default)]
pub struct DrawingSession {
    pub replay: Option<DrawReplay>,
    pub presentations: u64,
    pub changed_frames: u64,
    pub last_pixels: Option<Vec<u16>>,
    pub last_frame_id: Option<u32>,
    pub resyncs: u64,
    syncing: bool,
}

impl DrawingSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_syncing(&mut self, active: bool) -> bool {
        if self.syncing != active {
            self.syncing = active;
            true
        } else {
            false
        }
    }

    pub fn accept_frames(&mut self, frames: &[(u32, Vec<u16>)]) -> Option<Vec<u16>> {
        for (fid, pixels) in frames {
            self.presentations += 1;
            if self.last_pixels.as_ref() != Some(pixels) {
                self.changed_frames += 1;
            }
            self.last_pixels = Some(pixels.clone());
            self.last_frame_id = Some(*fid);
        }
        frames.last().map(|(_, p)| p.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_rec(cmd: u8, flags: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![cmd, flags];
        v.extend_from_slice(&(body.len() as u16).to_le_bytes());
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn draw_replay_baseline_and_fill() {
        let mut recs = Vec::new();
        recs.extend(make_rec(CMD_CLEAR, 0, &0x001Fu16.to_le_bytes()));
        let mut fill_body = Vec::new();
        for v in [10u16, 20, 12, 21, 0xFFFF] {
            fill_body.extend_from_slice(&v.to_le_bytes());
        }
        recs.extend(make_rec(CMD_FILL, 0, &fill_body));
        recs.extend(make_rec(CMD_PRESENT, FLAG_BASELINE, &1u32.to_le_bytes()));

        let mut pkt = Vec::new();
        pkt.extend_from_slice(b"DRW1");
        pkt.extend_from_slice(&1u32.to_le_bytes()); // epoch
        pkt.extend_from_slice(&0u32.to_le_bytes()); // first
        pkt.extend_from_slice(&3u32.to_le_bytes()); // count
        pkt.extend_from_slice(&FLAG_RESET.to_le_bytes());
        pkt.extend_from_slice(&[0u8; 2]);
        pkt.extend_from_slice(&recs);

        let mut replay = DrawReplay::new();
        let frames = replay.apply(&pkt).unwrap();
        assert_eq!(frames.len(), 1);
        assert!(replay.ready);
        assert_eq!(frames[0].1[0], 0x001F);
        assert_eq!(frames[0].1[20 * SCREEN_WIDTH + 10], 0xFFFF);
    }
}
