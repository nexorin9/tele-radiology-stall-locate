//! 远程影像报告卡点定位 · 核心库。
//!
//! 主路径：**投递流水 → 映射编译 → 状态链装配 → 断点定位 → 带证据的结论**。
//!
//! - [`event`]：内部统一事件结构与 8 态规范链；
//! - [`mapping`]：机构状态词映射表的载入校验、编译与未映射词桶；
//! - [`drop`]：文件投递读入（UTF-8 / GBK 混编、脏行、缺列、空机构名）；
//! - [`chain`]：跨机构状态链装配、缺环检测、停留分级与证据事件对；
//! - [`event_store`] / [`state` 相关]：本地 append-only 事件库、去重、索引与状态机；
//! - [`mapping_cache`] / [`mapping_error`] / [`entity`] / [`evidence`] / [`chain_edges`] / [`unmapped_export`]：核心差异化加深；
//! - [`triggers`] / [`model_gateway`]：三入口触发器与单一 ModelGateway；
//! - [`integrations`] / [`writeback`] / [`ledger`] / [`confirmation`] / [`config`] / [`degrade`]：取数、写回与闭环设施。

pub mod chain;
pub mod chain_edges;
pub mod config;
pub mod confirmation;
pub mod degrade;
pub mod drop;
pub mod entity;
pub mod error;
pub mod event;
pub mod event_store;
pub mod evidence;
pub mod gold;
pub mod integrations;
pub mod ledger;
pub mod mapping;
pub mod mapping_cache;
pub mod mapping_error;
pub mod model_gateway;
pub mod stress;
pub mod triggers;
pub mod unmapped_export;
pub mod writeback;

pub use chain::{
    reason_text_for, write_stalls_csv, ResponsibleSide, StallCategory, StallConclusion,
    StallDetector, STALLS_CSV_HEADER,
};
pub use drop::{
    read_drop, read_drop_dir, DropBatch, EncodingCounts, RejectReason, RejectedRow,
    UnidentifiedRow, UnmappedRow,
};
pub use error::CoreError;
pub use event::{cst_offset, fallback_event_id, sha256_hex, CanonicalStatus, Event, EventSource};
pub use mapping::{CompileOutcome, MappingRegistry, MappingTable, UnmappedToken};
