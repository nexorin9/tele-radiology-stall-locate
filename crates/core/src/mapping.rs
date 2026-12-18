//! 机构状态词映射表：载入校验 + 编译 + 未映射词桶。
//!
//! 8 家成员院各说各话的状态词，必须先归一才能谈卡点。本模块把外置、版本化的
//! `mapping/<org_code>.json` 编译成「机构状态词 → 8 态规范态」的查找表；
//! 编译不中断——没见过的词落进未映射词桶，交回院内去补，而不是猜。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::CoreError;
use crate::event::CanonicalStatus;

/// 映射表文件（磁盘上的 JSON 形态）。
#[derive(Debug, Clone, Deserialize)]
struct MappingFile {
    org_code: String,
    version: u64,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    updated_by: Option<String>,
    #[serde(default)]
    states: BTreeMap<String, String>,
    #[serde(default)]
    aliases: Vec<String>,
}

/// 已编译的机构映射表。
#[derive(Debug, Clone)]
pub struct MappingTable {
    /// 机构码。
    pub org_code: String,
    /// 版本号（高版本才允许替换已加载的表）。
    pub version: u64,
    /// 维护时间。
    pub updated_at: Option<String>,
    /// 维护人。
    pub updated_by: Option<String>,
    /// 机构状态词 → 规范态。
    pub states: BTreeMap<String, CanonicalStatus>,
    /// 机构别名（同一机构的历史编码）。
    pub aliases: Vec<String>,
    /// 来源文件。
    pub source_path: PathBuf,
}

/// 未映射词：没见过的机构状态词，带定位信息落桶。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmappedToken {
    /// 行号（1 起，指向投递文件中的物理行）。
    pub row: usize,
    /// 列号（0 起，指向投递文件中的列）。
    pub col: usize,
    /// 原词。
    pub token: String,
    /// 机构码。
    pub org_code: String,
}

/// 一次编译的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileOutcome {
    /// 命中映射表，归一到规范态。
    Compiled(CanonicalStatus),
    /// 见过这个词，但没进映射表——落桶，不中断。
    Unmapped(UnmappedToken),
    /// 这家机构根本没有映射表——不能猜。
    UnknownOrg {
        /// 机构码。
        org_code: String,
        /// 原词。
        token: String,
    },
}

/// 映射表登记表：按机构码持有已编译表，并收集未映射词。
#[derive(Debug, Default)]
pub struct MappingRegistry {
    tables: BTreeMap<String, MappingTable>,
    unmapped: Vec<UnmappedToken>,
}

impl MappingRegistry {
    /// 从目录载入全部 `<org_code>.json` 映射表。
    pub fn load_dir(dir: &Path) -> Result<Self, CoreError> {
        let mut registry = MappingRegistry::default();
        if !dir.exists() {
            return Ok(registry);
        }
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| CoreError::io(dir.display().to_string(), e))?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
            .collect();
        entries.sort();
        for path in entries {
            let table = MappingRegistry::load_file(&path)?;
            registry
                .tables
                .insert(table.org_code.clone(), table);
        }
        Ok(registry)
    }

    /// 载入并编译单个映射表文件。
    pub fn load_file(path: &Path) -> Result<MappingTable, CoreError> {
        let path_display = path.display().to_string();
        let raw = std::fs::read_to_string(path)
            .map_err(|e| CoreError::io(path_display.clone(), e))?;
        let file: MappingFile = serde_json::from_str(&raw).map_err(|e| CoreError::MappingJson {
            path: path_display.clone(),
            message: e.to_string(),
        })?;

        if file.version == 0 {
            return Err(CoreError::MappingMissingField {
                path: path_display,
                field: "version（必须 ≥ 1）".to_string(),
            });
        }
        if file.org_code.trim().is_empty() {
            return Err(CoreError::MappingMissingField {
                path: path_display,
                field: "org_code".to_string(),
            });
        }
        if file.states.is_empty() {
            return Err(CoreError::MappingMissingField {
                path: path_display,
                field: "states（至少一条状态词映射）".to_string(),
            });
        }

        let mut states = BTreeMap::new();
        for (token, target) in &file.states {
            let normalized = normalize_token(token);
            let canonical = CanonicalStatus::parse(target).ok_or_else(|| {
                // 语义平移：源解析器报「哪一行哪个词」，这里报映射表里的哪一行哪个词。
                let row = find_line_of_token(&raw, token);
                CoreError::MappingCompile {
                    path: path_display.clone(),
                    row,
                    col: 0,
                    token: normalized.clone(),
                    message: format!("目标状态 {target} 不在 8 态规范链内"),
                }
            })?;
            states.insert(normalized, canonical);
        }

        Ok(MappingTable {
            org_code: file.org_code,
            version: file.version,
            updated_at: file.updated_at,
            updated_by: file.updated_by,
            states,
            aliases: file.aliases,
            source_path: path.to_path_buf(),
        })
    }

    /// 取某机构的已编译表。
    pub fn table(&self, org_code: &str) -> Option<&MappingTable> {
        self.tables.get(org_code)
    }

    /// 已载入的机构数量。
    pub fn org_count(&self) -> usize {
        self.tables.len()
    }

    /// 未映射词桶（只读）。
    pub fn unmapped_tokens(&self) -> &[UnmappedToken] {
        &self.unmapped
    }

    /// 编译一个机构状态词。
    ///
    /// 命中 → 规范态；未命中 → 落桶并返回 [`CompileOutcome::Unmapped`]；机构无表 →
    /// [`CompileOutcome::UnknownOrg`]。任何一种都不抛错，编译不中断。
    pub fn compile(
        &mut self,
        org_code: &str,
        token: &str,
        row: usize,
        col: usize,
    ) -> CompileOutcome {
        let normalized = normalize_token(token);
        let Some(table) = self.tables.get(org_code) else {
            return CompileOutcome::UnknownOrg {
                org_code: org_code.to_string(),
                token: normalized,
            };
        };
        match table.states.get(&normalized) {
            Some(canonical) => CompileOutcome::Compiled(*canonical),
            None => {
                let unmapped = UnmappedToken {
                    row,
                    col,
                    token: normalized,
                    org_code: org_code.to_string(),
                };
                self.unmapped.push(unmapped.clone());
                CompileOutcome::Unmapped(unmapped)
            }
        }
    }
}

/// 状态词归一：去首尾空白、全角空格转半角。
pub fn normalize_token(token: &str) -> String {
    token.trim().replace('\u{3000}', " ").trim().to_string()
}

/// 在映射表原文里定位某个词所在的行号（1 起）。找不到时返回 0。
fn find_line_of_token(raw: &str, token: &str) -> usize {
    raw.lines()
        .position(|line| line.contains(token))
        .map(|i| i + 1)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_table(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(body.as_bytes()).unwrap();
        path
    }

    #[test]
    fn compile_maps_word_to_canonical_state() {
        let mut reg = MappingRegistry::default();
        let table = MappingTable {
            org_code: "ORG_0331".into(),
            version: 1,
            updated_at: None,
            updated_by: None,
            states: [("已受理".to_string(), CanonicalStatus::Accepted)]
                .into_iter()
                .collect(),
            aliases: vec![],
            source_path: PathBuf::new(),
        };
        reg.tables.insert("ORG_0331".to_string(), table);
        let out = reg.compile("ORG_0331", " 已受理 ", 3, 4);
        assert_eq!(out, CompileOutcome::Compiled(CanonicalStatus::Accepted));
        assert!(reg.unmapped_tokens().is_empty());
    }

    #[test]
    fn unknown_word_lands_in_bucket_without_interrupting() {
        let mut reg = MappingRegistry::default();
        let table = MappingTable {
            org_code: "ORG_0331".into(),
            version: 1,
            updated_at: None,
            updated_by: None,
            states: [("已受理".to_string(), CanonicalStatus::Accepted)]
                .into_iter()
                .collect(),
            aliases: vec![],
            source_path: PathBuf::new(),
        };
        reg.tables.insert("ORG_0331".to_string(), table);
        let out = reg.compile("ORG_0331", "已收单待排片", 7, 4);
        match out {
            CompileOutcome::Unmapped(t) => {
                assert_eq!(t.row, 7);
                assert_eq!(t.col, 4);
                assert_eq!(t.token, "已收单待排片");
                assert_eq!(t.org_code, "ORG_0331");
            }
            other => panic!("期望未映射，实际 {other:?}"),
        }
        assert_eq!(reg.unmapped_tokens().len(), 1);
    }

    #[test]
    fn unknown_org_is_reported_without_guessing() {
        let mut reg = MappingRegistry::default();
        let out = reg.compile("ORG_9999", "已受理", 1, 0);
        assert!(matches!(out, CompileOutcome::UnknownOrg { .. }));
        assert!(reg.unmapped_tokens().is_empty());
    }

    #[test]
    fn invalid_target_state_reports_row_and_token() {
        let dir = std::env::temp_dir().join("tsr-mapping-test");
        std::fs::create_dir_all(&dir).unwrap();
        let body = r#"{
  "org_code": "ORG_0331",
  "version": 2,
  "updated_at": "2026-11-19T10:20:00+08:00",
  "updated_by": "影像科登记员",
  "states": {
    "已受理": "Accepted",
    "已归档": "Archived"
  },
  "aliases": []
}"#;
        let path = write_table(&dir, "ORG_0331.json", body);
        let err = MappingRegistry::load_file(&path).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("已归档"), "错误消息应含原词：{msg}");
        assert!(msg.contains("行"), "错误消息应含行号：{msg}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_version_is_rejected() {
        let dir = std::env::temp_dir().join("tsr-mapping-test-ver");
        std::fs::create_dir_all(&dir).unwrap();
        let body = r#"{"org_code":"ORG_0331","states":{"已受理":"Accepted"}}"#;
        let path = write_table(&dir, "ORG_0331.json", body);
        let err = MappingRegistry::load_file(&path).unwrap_err();
        assert!(err.to_string().contains("version"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
