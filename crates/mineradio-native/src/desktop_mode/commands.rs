//! 旧 stdin 控制协议（保留不删，等阶段 3 产品确认）：`L|seq|0/1`、`V|seq|0/1`、`Z|seq`、`Q`。
//!
//! 解析是纯函数；`IconLayerGuard` 的 `apply_command` / `ack_json` 也在这里，ACK 字段名与
//! 渲染端 `parseNativeIconLayerLayout` / `parseDesktopNativeAck` 对齐。

use serde_json::{json, Value};

use super::IconLayerGuard;

// ---------------------------------------------------------------------------
// 控制协议（对应 C# guard 的 stdin 行协议）
// ---------------------------------------------------------------------------

/// 图标层 watcher 的控制命令。
///
/// 协议与 C# guard 一致：
/// `L|seq|0/1` 锁、`V|seq|0/1` 图标可见、`Z|seq` 保序、`Q` 停止；
/// 每行回一个 ACK JSON。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlCommand {
    Lock { seq: u64, locked: bool },
    Visible { seq: u64, visible: bool },
    EnsureOrder { seq: u64 },
    Shutdown,
}

/// 解析一行控制命令；非法行返回 `None`（Electron 侧也是「坏行忽略」）。
pub fn parse_control_line(line: &str) -> Option<ControlCommand> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut parts = line.split('|');
    let verb = parts.next()?;
    match verb {
        "Q" => {
            // `Q` 后面不允许再跟东西。
            if parts.next().is_some() {
                return None;
            }
            Some(ControlCommand::Shutdown)
        }
        "L" | "V" => {
            let seq = parse_seq(parts.next()?)?;
            let flag = parts.next()?;
            if parts.next().is_some() {
                return None;
            }
            let flag = match flag {
                "0" => false,
                "1" => true,
                _ => return None,
            };
            Some(if verb == "L" {
                ControlCommand::Lock { seq, locked: flag }
            } else {
                ControlCommand::Visible { seq, visible: flag }
            })
        }
        "Z" => {
            let seq = parse_seq(parts.next()?)?;
            if parts.next().is_some() {
                return None;
            }
            Some(ControlCommand::EnsureOrder { seq })
        }
        _ => None,
    }
}

fn parse_seq(token: &str) -> Option<u64> {
    if token.len() > 19 {
        return None;
    }
    token.parse::<u64>().ok()
}

impl IconLayerGuard {
    /// 处理一条控制命令并返回 ACK（`Q` 由调用方在还原后再回包）。
    pub fn apply_command(&mut self, command: ControlCommand, main: isize) -> Value {
        self.main_window_id = main;
        match command {
            ControlCommand::Lock { seq, locked } => {
                self.control_sequence = seq;
                self.native_locked = locked;
                self.ack_json(true)
            }
            ControlCommand::Visible { seq, visible } => {
                self.control_sequence = seq;
                match self.set_icons_visible(visible) {
                    Ok(_) => self.ack_json(true),
                    Err(error) => error.to_json(),
                }
            }
            ControlCommand::EnsureOrder { seq } => {
                self.control_sequence = seq;
                match self.ensure_order(main) {
                    Ok(()) => self.ack_json(true),
                    Err(error) => error.to_json(),
                }
            }
            ControlCommand::Shutdown => self.ack_json(true),
        }
    }

    /// ACK / 布局 JSON。字段名与 `parseNativeIconLayerLayout` / `parseDesktopNativeAck` 对齐。
    pub fn ack_json(&self, ok: bool) -> Value {
        let icons: Vec<Value> = crate::desktop::read_icon_positions()
            .into_iter()
            .map(|(x, y)| json!({ "x": x, "y": y, "width": 0, "height": 0 }))
            .collect();
        json!({
            "ok": ok,
            "watcher": true,
            "nativeLayerApplied": self.transparency_applied,
            "nativeBackgroundKeyApplied": self.background_keyed,
            "compositionMode": "layered-color-key",
            "nativeLayerLocked": self.native_locked,
            "desktopIconsVisible": self.desktop_icons_visible,
            "controlSequence": self.control_sequence,
            "shieldWindowId": "0",
            "iconHostWindowId": self.host.shell_view.to_string(),
            "listViewWindowId": self.host.list_view.to_string(),
            "mainWindowId": self.main_window_id.to_string(),
            "topLevelHostWindowId": self.host.top_level.to_string(),
            "topLevelHostClass": self.host.top_level_class_name(),
            "processId": self.host.process_id,
            "physicalPixels": self.physical.to_json(),
            "icons": icons,
            "iconCount": icons.len(),
        })
    }
}
