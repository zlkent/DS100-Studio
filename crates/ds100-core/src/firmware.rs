//! Multi-version DS100 firmware codec, patch application, and image inspection.
//! Note: Official V4.8 base is never bundled; rle7 built-in manifest targets V4.8 (HW 2.4 / BL 4.0) only.

use crate::protocol::ProtocolError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

pub const BASE_SHA256: &str = "5030073c8ffe006d3727e4c13b80ca4aa89c3898a539ae7d4e4a2bf8bb216776";
pub const BASE_SIZE: usize = 427_752;
pub const RLE7_TARGET_SHA256: &str =
    "23fa1a0fe59254cc1acc3e6591fd0849d432f62136166651be3f5d63496ec13e";
pub const RLE7_TARGET_SIZE: usize = 457_344;

pub const V54_BASE_SHA256: &str =
    "ecaf9f390dd4521f020baed55f90a30e5c85cd65001192732e33ee0e581452eb";
pub const V54_BASE_SIZE: usize = 428_160;
pub const RLE7_V54_TARGET_SHA256: &str =
    "219c82c906ff756577022fefd1f16d7c547d9414249c5e4da247beec28796620";
pub const RLE7_V54_TARGET_SIZE: usize = 457_088;
pub const FLASH_512K_LIMIT: usize = 458_752;

const OFFICIAL_V48_URLS: &[&str] = &[
    "https://raw.githubusercontent.com/alientek-tools/Digital-Oscilloscope_DS100/46670a349c54e7b9f07a6f7e832abee5dfeb4e13/Firmware/atk_dso_v_4_8.bin",
    "https://cdn.jsdelivr.net/gh/alientek-tools/Digital-Oscilloscope_DS100@46670a349c54e7b9f07a6f7e832abee5dfeb4e13/Firmware/atk_dso_v_4_8.bin",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatchEdit {
    pub offset: usize,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatchManifest {
    pub format: String,
    #[serde(default)]
    pub license: String,
    pub build: String,
    pub base_sha256: String,
    pub base_size: usize,
    pub target_sha256: String,
    pub target_size: usize,
    pub payload_file: String,
    pub payload_sha256: String,
    pub changed_original_bytes: usize,
    pub edits: Vec<PatchEdit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FirmwareInspectReport {
    pub path: String,
    pub size_bytes: usize,
    pub sha256: String,
    pub is_official_v48_base: bool,
    pub is_rle7_v48_patched: bool,
    pub is_official_v54_base: bool,
    pub is_rle7_v54_patched: bool,
    pub decoded_ok: bool,
    pub initial_sp: Option<String>,
    pub reset_handler: Option<String>,
    pub vector_table_plausible: bool,
    pub matched_strings: Vec<String>,
    pub compatibility_note: String,
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// 128-byte block obfuscation codec used by ALIENTEK DS100 `atk_dso.bin` images.
pub fn codec(data: &[u8], encode: bool) -> Result<Vec<u8>, ProtocolError> {
    let mut result = data.to_vec();
    for start in (0..data.len()).step_by(128) {
        let block = &data[start..(start + 128).min(data.len())];
        if block.len() <= 22 {
            return Err(ProtocolError::Protocol(
                "The firmware block has no key byte.".into(),
            ));
        }
        let add = block[22];
        let index = if add < 128 { add as usize } else { (add >> 1) as usize };
        if index >= block.len() {
            return Err(ProtocolError::Protocol(
                "The firmware block has no indexed key byte.".into(),
            ));
        }
        let key = block[index];
        for (offset, &value) in block.iter().enumerate() {
            if offset != 22 && offset != index {
                result[start + offset] = if encode {
                    value.wrapping_add(add) ^ key
                } else {
                    (value ^ key).wrapping_sub(add)
                };
            }
        }
    }
    Ok(result)
}

pub fn load_patch_dir(patch_json: &Path) -> Result<(PatchManifest, Vec<u8>), ProtocolError> {
    let meta = fs::metadata(patch_json)
        .map_err(|e| ProtocolError::Protocol(format!("Cannot stat patch manifest: {e}")))?;
    if meta.len() > 65536 {
        return Err(ProtocolError::Protocol(
            "The patch manifest exceeds 64 KiB.".into(),
        ));
    }
    let raw = fs::read_to_string(patch_json)
        .map_err(|e| ProtocolError::Protocol(format!("Failed to read patch.json: {e}")))?;
    let manifest: PatchManifest = serde_json::from_str(&raw)
        .map_err(|e| ProtocolError::Protocol(format!("Invalid patch.json: {e}")))?;
    if manifest.payload_file.contains('/')
        || manifest.payload_file.contains('\\')
        || manifest.payload_file.contains("..")
    {
        return Err(ProtocolError::Protocol(
            "The payload file name is invalid.".into(),
        ));
    }
    let payload_path = patch_json
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(&manifest.payload_file);
    let payload = fs::read(&payload_path)
        .map_err(|e| ProtocolError::Protocol(format!("Failed to read payload file: {e}")))?;
    Ok((manifest, payload))
}

pub fn apply_patch_manifest(
    base: &[u8],
    manifest: &PatchManifest,
    payload: &[u8],
) -> Result<Vec<u8>, ProtocolError> {
    if base.len() != manifest.base_size || sha256_hex(base) != manifest.base_sha256 {
        return Err(ProtocolError::Protocol(
            "The base image does not match the patch manifest's pinned size/SHA-256.".into(),
        ));
    }
    let expected_payload = manifest
        .target_size
        .checked_sub(manifest.base_size)
        .ok_or_else(|| ProtocolError::Protocol("Invalid target_size in patch manifest.".into()))?;
    if payload.len() != expected_payload || sha256_hex(payload) != manifest.payload_sha256 {
        return Err(ProtocolError::Protocol(
            "The patch payload size or SHA-256 differs.".into(),
        ));
    }
    if manifest.edits.is_empty() || manifest.edits.len() > 128 {
        return Err(ProtocolError::Protocol(
            "The patch edit list is invalid.".into(),
        ));
    }

    let plain = codec(base, false)?;
    let mut edited = plain.clone();
    let mut prev_end = 0usize;
    let mut changed = 0usize;

    for edit in &manifest.edits {
        let before = hex::decode(&edit.before)
            .map_err(|_| ProtocolError::Protocol("Invalid hex in patch edit.before.".into()))?;
        let after = hex::decode(&edit.after)
            .map_err(|_| ProtocolError::Protocol("Invalid hex in patch edit.after.".into()))?;
        if before.is_empty()
            || before.len() != after.len()
            || edit.offset < prev_end
            || edit.offset + before.len() > manifest.base_size
        {
            return Err(ProtocolError::Protocol(
                "A patch edit overlaps or exceeds the base image.".into(),
            ));
        }
        if plain[edit.offset..edit.offset + before.len()] != before[..] {
            return Err(ProtocolError::Protocol(
                "The original instruction differs from the patch.".into(),
            ));
        }
        edited[edit.offset..edit.offset + after.len()].copy_from_slice(&after);
        prev_end = edit.offset + before.len();
        changed += before
            .iter()
            .zip(after.iter())
            .filter(|(a, b)| a != b)
            .count();
    }

    if changed != manifest.changed_original_bytes {
        return Err(ProtocolError::Protocol(
            "The original-byte change count differs.".into(),
        ));
    }
    edited.extend_from_slice(payload);
    let output = codec(&edited, true)?;
    if output.len() != manifest.target_size || sha256_hex(&output) != manifest.target_sha256 {
        return Err(ProtocolError::Protocol(
            "The generated image hash differs. No output was written.".into(),
        ));
    }
    Ok(output)
}

pub fn apply_rle7_patch(base: &[u8], patch_json: &Path) -> Result<Vec<u8>, ProtocolError> {
    let (manifest, payload) = load_patch_dir(patch_json)?;
    if manifest.format != "DS100-RLE7-PATCH-1" {
        return Err(ProtocolError::Protocol(
            "The manifest is not a DS100-RLE7-PATCH-1 manifest.".into(),
        ));
    }
    apply_patch_manifest(base, &manifest, &payload)
}

pub fn download_official_v48() -> Result<Vec<u8>, ProtocolError> {
    let mut errors = Vec::new();
    for url in OFFICIAL_V48_URLS {
        match ureq::get(url)
            .set("User-Agent", "DS100-Studio")
            .timeout(std::time::Duration::from_secs(25))
            .call()
        {
            Ok(resp) => {
                let mut buf = Vec::with_capacity(BASE_SIZE);
                use std::io::Read;
                if let Err(e) = resp.into_reader().take((BASE_SIZE + 1) as u64).read_to_end(&mut buf) {
                    errors.push(format!("{url}: {e}"));
                    continue;
                }
                if buf.len() != BASE_SIZE || sha256_hex(&buf) != BASE_SHA256 {
                    errors.push(format!("{url}: hash or size differs from pinned V4.8"));
                    continue;
                }
                return Ok(buf);
            }
            Err(e) => errors.push(format!("{url}: {e}")),
        }
    }
    Err(ProtocolError::Protocol(format!(
        "Official V4.8 download failed ({}). Supply --base manually.",
        errors.join("; ")
    )))
}

pub fn prepare_rle7_from_base(
    base: &[u8],
    patch_json: &Path,
    output_path: &Path,
) -> Result<(PatchManifest, String), ProtocolError> {
    let (manifest, payload) = load_patch_dir(patch_json)?;
    let image = apply_patch_manifest(base, &manifest, &payload)?;
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                ProtocolError::Protocol(format!("Failed to create output directory: {e}"))
            })?;
        }
    }
    if output_path.exists() {
        let existing = fs::read(output_path).map_err(|e| {
            ProtocolError::Protocol(format!("Failed to read existing output file: {e}"))
        })?;
        if existing != image {
            return Err(ProtocolError::Protocol(
                "The output file already exists with different content; refusing to overwrite."
                    .into(),
            ));
        }
    } else {
        fs::write(output_path, &image).map_err(|e| {
            ProtocolError::Protocol(format!("Failed to write firmware image: {e}"))
        })?;
    }
    let readback = fs::read(output_path).map_err(|e| {
        ProtocolError::Protocol(format!("Failed to read back written firmware image: {e}"))
    })?;
    if readback != image {
        return Err(ProtocolError::Protocol(
            "Output readback verification failed.".into(),
        ));
    }
    Ok((manifest.clone(), manifest.target_sha256))
}

pub fn inspect_firmware_image(path: &Path) -> Result<FirmwareInspectReport, ProtocolError> {
    let data = fs::read(path)
        .map_err(|e| ProtocolError::Protocol(format!("Cannot read firmware image: {e}")))?;
    let sha = sha256_hex(&data);
    let is_official_v48 = data.len() == BASE_SIZE && sha == BASE_SHA256;
    let is_rle7_v48 = data.len() == RLE7_TARGET_SIZE && sha == RLE7_TARGET_SHA256;
    let is_official_v54 = data.len() == V54_BASE_SIZE && sha == V54_BASE_SHA256;
    let is_rle7_v54 = data.len() == RLE7_V54_TARGET_SIZE && sha == RLE7_V54_TARGET_SHA256;

    let (decoded_ok, sp, reset, vec_ok, strings) = match codec(&data, false) {
        Ok(plain) if plain.len() >= 16 => {
            let sp_val = u32::from_le_bytes(plain[0..4].try_into().unwrap());
            let rst_val = u32::from_le_bytes(plain[4..8].try_into().unwrap());
            let sp_ok = (0x2000_0000..=0x2004_0000).contains(&sp_val);
            let rst_ok = (0x0800_0000..=0x0810_0000).contains(&rst_val) && (rst_val & 1) == 1;
            let strings = extract_interesting_strings(&plain);
            (
                true,
                Some(format!("0x{sp_val:08X}")),
                Some(format!("0x{rst_val:08X}")),
                sp_ok && rst_ok,
                strings,
            )
        }
        _ => (false, None, None, false, Vec::new()),
    };

    let note = if is_official_v48 {
        "已识别：正点原子 DS100 官方 V4.8 底包（适配硬件 2.4 / 引导 4.0）。注意：硬件 2.5 / 引导 5.0 机器请勿刷入！".to_string()
    } else if is_rle7_v48 {
        "已识别：V4.8 rle7 远程控制补丁固件（仅限硬件 2.4 / 引导 4.0）。".to_string()
    } else if is_official_v54 {
        "已识别：正点原子 DS100 官方 V5.4 底包（HW 2.5 / BL 5.0）。可搭配 assets/firmware/rle7-v54/patch.json 生成 V5.4 rle7 补丁固件，并保留作 Bootloader 救砖恢复底包。".to_string()
    } else if is_rle7_v54 {
        "已识别：V5.4 rle7 移植版远程控制补丁固件（background-pc-rle7-v54，适配 V5.4 底包，未超 512 KiB Flash 上限）。注意：已完成全量静态反汇编校验，尚待实机验证；请保留官方 V5.4 底包以备 A+长按P 恢复。".to_string()
    } else if vec_ok {
        "已完成 128 字节块解码并校验 ARM Cortex-M 向量表有效。未知构建哈希，刷写前请核对硬件与引导版本。".to_string()
    } else {
        "未能确认标准 DS100 向量表结构，请核对文件是否为加密的 atk_dso*.bin 升级包。".to_string()
    };

    Ok(FirmwareInspectReport {
        path: path.to_string_lossy().into_owned(),
        size_bytes: data.len(),
        sha256: sha,
        is_official_v48_base: is_official_v48,
        is_rle7_v48_patched: is_rle7_v48,
        is_official_v54_base: is_official_v54,
        is_rle7_v54_patched: is_rle7_v54,
        decoded_ok,
        initial_sp: sp,
        reset_handler: reset,
        vector_table_plausible: vec_ok,
        matched_strings: strings,
        compatibility_note: note,
    })
}

fn extract_interesting_strings(plain: &[u8]) -> Vec<String> {
    let mut found = Vec::new();
    let mut cur = Vec::new();
    let keywords = ["ATK", "DSO", "DS100", "V4.", "V5.", "2.4", "2.5", "USB", "ALIENTEK", "rle", "D1RM"];
    for &b in plain {
        if (0x20..=0x7E).contains(&b) {
            cur.push(b);
        } else {
            if cur.len() >= 4 {
                let s = String::from_utf8_lossy(&cur);
                if keywords.iter().any(|k| s.contains(k)) && !found.contains(&s.to_string()) {
                    found.push(s.to_string());
                    if found.len() >= 32 {
                        break;
                    }
                }
            }
            cur.clear();
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_roundtrip() {
        let mut plain = vec![0xAAu8; 256];
        for (i, b) in plain.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(3).wrapping_add(7);
        }
        plain[22] = 17;
        plain[150] = 200; // index >= 128 -> key at 100
        let enc = codec(&plain, true).unwrap();
        let dec = codec(&enc, false).unwrap();
        assert_eq!(dec, plain);
    }

    #[test]
    fn manifest_rejects_wrong_base() {
        let manifest: PatchManifest = serde_json::from_str(include_str!(
            "../../../assets/firmware/rle7/patch.json"
        ))
        .unwrap();
        assert_eq!(manifest.base_size, BASE_SIZE);
        assert_eq!(manifest.target_sha256, RLE7_TARGET_SHA256);
        let fake_base = vec![0u8; BASE_SIZE];
        let payload = vec![0u8; RLE7_TARGET_SIZE - BASE_SIZE];
        assert!(apply_patch_manifest(&fake_base, &manifest, &payload).is_err());
    }

    #[test]
    fn v54_manifest_and_payload_integrity() {
        let manifest: PatchManifest = serde_json::from_str(include_str!(
            "../../../assets/firmware/rle7-v54/patch.json"
        ))
        .unwrap();
        let payload: &[u8] = include_bytes!("../../../assets/firmware/rle7-v54/rle7-v54-payload.bin");
        assert_eq!(manifest.format, "DS100-RLE7-PATCH-1");
        assert_eq!(manifest.build, "background-pc-rle7-v54");
        assert_eq!(manifest.base_sha256, V54_BASE_SHA256);
        assert_eq!(manifest.base_size, V54_BASE_SIZE);
        assert_eq!(manifest.target_sha256, RLE7_V54_TARGET_SHA256);
        assert_eq!(manifest.target_size, RLE7_V54_TARGET_SIZE);
        assert!(manifest.target_size <= FLASH_512K_LIMIT);
        assert_eq!(manifest.target_size % 128, 0);
        assert_eq!(payload.len(), manifest.target_size - manifest.base_size);
        assert_eq!(sha256_hex(payload), manifest.payload_sha256);
        let fake_base = vec![0u8; V54_BASE_SIZE];
        assert!(apply_patch_manifest(&fake_base, &manifest, payload).is_err());
    }
}
