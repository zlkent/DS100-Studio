//! Named device quick actions and continuous motion gestures.

use crate::protocol::{Client, ProtocolError, KEY_A, KEY_E, KEY_M, KEY_P};
use crate::transport::Transport;
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickActionId {
    Auto,
    RunPause,
    Channel,
    CenterExit,
    TimeDown,
    TimeUp,
    RangeDown,
    RangeUp,
    Left,
    Right,
    Down,
    Up,
    DoubleP,
    DoubleA,
    DoubleM,
    DoubleE,
}

impl FromStr for QuickActionId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "run_pause" | "run" | "pause" => Ok(Self::RunPause),
            "channel" | "ch" => Ok(Self::Channel),
            "center_exit" | "exit" | "center" => Ok(Self::CenterExit),
            "time_down" | "time-" => Ok(Self::TimeDown),
            "time_up" | "time+" => Ok(Self::TimeUp),
            "range_down" | "range-" => Ok(Self::RangeDown),
            "range_up" | "range+" => Ok(Self::RangeUp),
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            "down" => Ok(Self::Down),
            "up" => Ok(Self::Up),
            "double_p" => Ok(Self::DoubleP),
            "double_a" => Ok(Self::DoubleA),
            "double_m" => Ok(Self::DoubleM),
            "double_e" => Ok(Self::DoubleE),
            other => Err(format!("Unsupported quick action: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ActionStep {
    pub mask: u8,
    pub wheel1: i16,
    pub wheel2: i16,
    pub hold: Duration,
}

#[derive(Debug, Clone)]
pub struct QuickActionDef {
    pub id: QuickActionId,
    pub slug: &'static str,
    pub title: &'static str,
    pub hint: &'static str,
    pub steps: Vec<ActionStep>,
}

fn tap(mask: u8) -> Vec<ActionStep> {
    vec![
        ActionStep {
            mask,
            wheel1: 0,
            wheel2: 0,
            hold: Duration::from_millis(80),
        },
        ActionStep {
            mask: 0,
            wheel1: 0,
            wheel2: 0,
            hold: Duration::from_millis(80),
        },
    ]
}

fn turn(mask: u8, wheel: u8, dir: i16) -> Vec<ActionStep> {
    vec![
        ActionStep {
            mask,
            wheel1: if wheel == 0 { dir } else { 0 },
            wheel2: if wheel == 1 { dir } else { 0 },
            hold: Duration::from_millis(80),
        },
        ActionStep {
            mask: 0,
            wheel1: 0,
            wheel2: 0,
            hold: Duration::from_millis(80),
        },
    ]
}

fn double_tap(mask: u8) -> Vec<ActionStep> {
    vec![
        ActionStep {
            mask,
            wheel1: 0,
            wheel2: 0,
            hold: Duration::from_millis(80),
        },
        ActionStep {
            mask: 0,
            wheel1: 0,
            wheel2: 0,
            hold: Duration::from_millis(100),
        },
        ActionStep {
            mask,
            wheel1: 0,
            wheel2: 0,
            hold: Duration::from_millis(80),
        },
        ActionStep {
            mask: 0,
            wheel1: 0,
            wheel2: 0,
            hold: Duration::from_millis(80),
        },
    ]
}

impl QuickActionId {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::RunPause => "run_pause",
            Self::Channel => "channel",
            Self::CenterExit => "center_exit",
            Self::TimeDown => "time_down",
            Self::TimeUp => "time_up",
            Self::RangeDown => "range_down",
            Self::RangeUp => "range_up",
            Self::Left => "left",
            Self::Right => "right",
            Self::Down => "down",
            Self::Up => "up",
            Self::DoubleP => "double_p",
            Self::DoubleA => "double_a",
            Self::DoubleM => "double_m",
            Self::DoubleE => "double_e",
        }
    }

    pub fn def(&self) -> QuickActionDef {
        match self {
            Self::Auto => QuickActionDef {
                id: *self,
                slug: "auto",
                title: "自动找波形",
                hint: "原机 AUTO：自动匹配合适时基、量程与触发，可能需要数秒。",
                steps: tap(KEY_A),
            },
            Self::RunPause => QuickActionDef {
                id: *self,
                slug: "run_pause",
                title: "运行 / 暂停",
                hint: "切换当前采集 RUN/STOP 状态。",
                steps: tap(KEY_P),
            },
            Self::Channel => QuickActionDef {
                id: *self,
                slug: "channel",
                title: "切换通道",
                hint: "原机 E 双击，切换当前选中通道 (CH A / CH B)。",
                steps: double_tap(KEY_E),
            },
            Self::CenterExit => QuickActionDef {
                id: *self,
                slug: "center_exit",
                title: "退出 / 回中",
                hint: "菜单中退出；波形界面按原机 E 键规则回中。",
                steps: tap(KEY_E),
            },
            Self::TimeDown => QuickActionDef {
                id: *self,
                slug: "time_down",
                title: "时基 −",
                hint: "E + 拨轮 I (-1)，减小一档时基（放大时间细节）。",
                steps: turn(KEY_E, 0, -1),
            },
            Self::TimeUp => QuickActionDef {
                id: *self,
                slug: "time_up",
                title: "时基 +",
                hint: "E + 拨轮 I (+1)，增大一档时基（观测更多周期）。",
                steps: turn(KEY_E, 0, 1),
            },
            Self::RangeDown => QuickActionDef {
                id: *self,
                slug: "range_down",
                title: "量程 −",
                hint: "E + 拨轮 II (-1)，减小当前通道垂直量程 (V/div)。",
                steps: turn(KEY_E, 1, -1),
            },
            Self::RangeUp => QuickActionDef {
                id: *self,
                slug: "range_up",
                title: "量程 +",
                hint: "E + 拨轮 II (+1)，增大当前通道垂直量程 (V/div)。",
                steps: turn(KEY_E, 1, 1),
            },
            Self::Left => QuickActionDef {
                id: *self,
                slug: "left",
                title: "水平 ←",
                hint: "波形向左平移（M + 拨轮 I +1）。",
                steps: turn(KEY_M, 0, 1),
            },
            Self::Right => QuickActionDef {
                id: *self,
                slug: "right",
                title: "水平 →",
                hint: "波形向右平移（M + 拨轮 I -1）。",
                steps: turn(KEY_M, 0, -1),
            },
            Self::Down => QuickActionDef {
                id: *self,
                slug: "down",
                title: "垂直 ↓",
                hint: "M + 拨轮 II (-1)，波形向下平移。",
                steps: turn(KEY_M, 1, -1),
            },
            Self::Up => QuickActionDef {
                id: *self,
                slug: "up",
                title: "垂直 ↑",
                hint: "M + 拨轮 II (+1)，波形向上平移。",
                steps: turn(KEY_M, 1, 1),
            },
            Self::DoubleP => QuickActionDef {
                id: *self,
                slug: "double_p",
                title: "P 双击",
                hint: "发送两次 P 短按。",
                steps: double_tap(KEY_P),
            },
            Self::DoubleA => QuickActionDef {
                id: *self,
                slug: "double_a",
                title: "A 双击",
                hint: "发送两次 A 短按。",
                steps: double_tap(KEY_A),
            },
            Self::DoubleM => QuickActionDef {
                id: *self,
                slug: "double_m",
                title: "M 双击",
                hint: "发送两次 M 短按。",
                steps: double_tap(KEY_M),
            },
            Self::DoubleE => QuickActionDef {
                id: *self,
                slug: "double_e",
                title: "E 双击",
                hint: "发送两次 E 短按（切换通道）。",
                steps: double_tap(KEY_E),
            },
        }
    }

    pub fn is_motion(&self) -> bool {
        matches!(self, Self::Left | Self::Right | Self::Up | Self::Down)
    }

    pub fn all() -> &'static [QuickActionId] {
        &[
            Self::Auto,
            Self::RunPause,
            Self::Channel,
            Self::CenterExit,
            Self::TimeDown,
            Self::TimeUp,
            Self::RangeDown,
            Self::RangeUp,
            Self::Left,
            Self::Right,
            Self::Down,
            Self::Up,
            Self::DoubleP,
            Self::DoubleA,
            Self::DoubleM,
            Self::DoubleE,
        ]
    }
}

pub fn execute_action<T: Transport, F: Fn() -> bool>(
    client: &mut Client<T>,
    action: QuickActionId,
    repeat: u32,
    cancelled: &F,
) -> Result<(), ProtocolError> {
    let def = action.def();
    let count = repeat.clamp(1, 32);
    for _ in 0..count {
        let mut active = 0u8;
        let prev_modifier = client.modifier_gesture;
        if action.is_motion() && client.fast_modifiers {
            client.modifier_gesture = true;
        }
        let res = (|| -> Result<(), ProtocolError> {
            for step in &def.steps {
                if cancelled() {
                    return Err(ProtocolError::Protocol(
                        "The quick action was cancelled.".into(),
                    ));
                }
                active = step.mask;
                client.queue_input(step.mask, step.wheel1, step.wheel2)?;
                client.deliver_inputs(cancelled)?;
                client.input_pause(step.hold)?;
            }
            Ok(())
        })();

        if active != 0 {
            let _ = client.queue_input(0, 0, 0);
            let _ = client.flush_inputs();
        }
        client.modifier_gesture = prev_modifier;
        res?;
    }
    Ok(())
}

pub fn execute_motion<T: Transport, F: Fn() -> bool>(
    client: &mut Client<T>,
    action: QuickActionId,
    stopped: &AtomicBool,
    cancelled: &F,
) -> Result<(), ProtocolError> {
    if !action.is_motion() {
        return Err(ProtocolError::Protocol(
            "The continuous motion is not supported.".into(),
        ));
    }
    let step = action.def().steps[0];
    let prev_modifier = client.modifier_gesture;
    client.modifier_gesture = client.fast_modifiers;
    let started = Instant::now();
    let mut next_repeat = started + Duration::from_millis(250);
    let mut active = false;

    let res = (|| -> Result<(), ProtocolError> {
        if cancelled() {
            return Err(ProtocolError::Protocol(
                "The quick action was cancelled.".into(),
            ));
        }
        active = true;
        client.queue_input(step.mask, step.wheel1, step.wheel2)?;
        client.deliver_inputs(cancelled)?;
        loop {
            if cancelled() {
                return Err(ProtocolError::Protocol(
                    "The quick action was cancelled.".into(),
                ));
            }
            let now = Instant::now();
            if stopped.load(Ordering::Relaxed)
                && now.duration_since(started) >= Duration::from_millis(80)
            {
                break;
            }
            if !stopped.load(Ordering::Relaxed) && now >= next_repeat {
                client.queue_input(step.mask, step.wheel1, step.wheel2)?;
                client.deliver_inputs(cancelled)?;
                next_repeat = Instant::now() + Duration::from_millis(40);
            }
            let _ = client.screen(cancelled)?;
            thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    })();

    if active {
        let _ = client.queue_input(0, 0, 0);
        let _ = client.flush_inputs();
    }
    client.modifier_gesture = prev_modifier;
    res
}
