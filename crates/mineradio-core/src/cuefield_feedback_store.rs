//! `cuefield_feedback` 的存储边界：读取统计文件、生成待追加文本并落盘。
//!
//! 纯计算（记录构造、压缩、聚合、JSONL 解析）留在 [`crate::cuefield_feedback`]；
//! 这里只承担 `std::fs` 读写，便于纯核心完全脱离文件系统做单测。

use serde_json::Value;

use crate::cuefield_feedback::{
    build_feedback_record, feedback_stats_from_records, parse_feedback_lines,
};

pub fn read_feedback_stats(file_path: &std::path::Path) -> Result<Value, String> {
    let raw = match std::fs::read_to_string(file_path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.to_string()),
    };
    feedback_stats_from_records(&parse_feedback_lines(&raw))
}

/// `appendCuefieldFeedback(filePath, input, now)` 的纯计算部分：构造记录 + 落盘串。
///
/// 返回 `(record, 要追加的文本)`。文本是 `JSON.stringify(record) + '\n'`。
pub fn append_feedback(input: &Value, created_at_millis: i64) -> Result<(Value, String), String> {
    let record = build_feedback_record(input, created_at_millis)?;
    let mut text = crate::js::js_stringify(&record);
    text.push('\n');
    Ok((record, text))
}

/// `fs.appendFileSync` 的等价：目录不存在先建（`mkdirSync(..., { recursive: true })`）。
pub fn append_feedback_to_file(
    file_path: &std::path::Path,
    input: &Value,
    created_at_millis: i64,
) -> Result<Value, String> {
    let (record, text) = append_feedback(input, created_at_millis)?;
    if let Some(parent) = file_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
    }
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file_path)
        .map_err(|error| error.to_string())?;
    file.write_all(text.as_bytes())
        .map_err(|error| error.to_string())?;
    Ok(record)
}
