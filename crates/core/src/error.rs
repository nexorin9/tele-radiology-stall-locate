//! 核心库错误类型。
//!
//! 错误消息一律带上「哪个文件、第几行、第几个词」，让院内补映射时能直接定位到原词，
//! 而不是只丢一句「表格式错误」。

use thiserror::Error;

/// 核心库错误。
#[derive(Debug, Error)]
pub enum CoreError {
    /// 读文件失败。
    #[error("读取投递文件失败：{path}：{source}")]
    Io {
        /// 出错文件路径。
        path: String,
        /// 底层 IO 错误。
        #[source]
        source: std::io::Error,
    },
    /// 映射表不是合法 JSON。
    #[error("映射表 {path} 不是合法 JSON：{message}")]
    MappingJson {
        /// 映射表路径。
        path: String,
        /// 解析错误信息。
        message: String,
    },
    /// 映射表缺必填字段。
    #[error("映射表 {path} 缺少必填字段 {field}")]
    MappingMissingField {
        /// 映射表路径。
        path: String,
        /// 缺失字段名。
        field: String,
    },
    /// 映射表内容非法，精确报出位置。
    #[error("映射表 {path} 第 {row} 行第 {col} 列（{token}）：{message}")]
    MappingCompile {
        /// 映射表路径。
        path: String,
        /// 行号（1 起）。
        row: usize,
        /// 列号（0 起）。
        col: usize,
        /// 出错的原词。
        token: String,
        /// 错误说明。
        message: String,
    },
}

impl CoreError {
    /// 读文件失败。
    pub fn io(path: impl Into<String>, source: std::io::Error) -> Self {
        CoreError::Io {
            path: path.into(),
            source,
        }
    }
}
