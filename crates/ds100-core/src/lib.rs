pub mod diagnostics;
pub mod drawing;
pub mod dsp;
pub mod firmware;
pub mod protocol;
pub mod quick_actions;
pub mod screen;
pub mod storage;
pub mod transport;
pub mod windows_scsi;

pub use diagnostics::{Diagnostics, DiagnosticsSnapshot, Sts1Report};
pub use drawing::{DrawReplay, DrawingSession};
pub use dsp::{
    analyze_waveform, ChannelMetrics, FftPeak, TwoChannelMetrics, WaveformAnalysis, WaveformPoint,
};
pub use firmware::{
    apply_patch_manifest, apply_rle7_patch, codec as firmware_codec, download_official_v48,
    inspect_firmware_image, load_patch_dir, prepare_rle7_from_base, FirmwareInspectReport,
    PatchManifest, BASE_SHA256, BASE_SIZE, FLASH_512K_LIMIT, RLE7_TARGET_SHA256,
    RLE7_TARGET_SIZE, RLE7_V54_TARGET_SHA256, RLE7_V54_TARGET_SIZE, V54_BASE_SHA256,
    V54_BASE_SIZE,
};
pub use protocol::{
    ctrl_action, parse_scope_state, Client, DeviceInfo, ProtocolError, ScopeState, ScreenTile,
    WaveData, CMD_CONTROL, SCREEN_HEIGHT, SCREEN_WIDTH,
};
pub use quick_actions::{execute_action, execute_motion, QuickActionDef, QuickActionId};
pub use screen::{
    extract_screen_trace_summary, rgb565_to_rgba, save_rgb565_png, ChannelTraceSummary,
    ScreenTraceSummary,
};
pub use storage::{
    builtin_demo_csv, find_device_files, load_csv, read_cfg, CsvWaveform, DeviceFileEntry,
};
pub use transport::{SignalConfig, SignalKind, SimulatorStateSnapshot, SimulatorTransport, Transport};
pub use windows_scsi::{find_atk_drives, verify_device_identity, DeviceIdentity, ScsiTransport};
