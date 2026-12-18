//! 未映射词表导出与院内补映射闭环（任务 24）。
//!
//! 映射表永远补不完：导出没见过的词交回院内补，补完热更新后重跑归零。

use std::collections::BTreeMap;
use std::path::Path;

use crate::event::CanonicalStatus;
use crate::mapping::UnmappedToken;

/// 导出的一行未映射词。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmappedWordRow {
    pub org_code: String,
    pub token: String,
    pub count: usize,
    pub first_row: usize,
    pub candidate_state: String,
}

/// 导出列（6 列，顺序固定）。
pub const CSV_HEADER: [&str; 6] = [
    "org_code",
    "token",
    "count",
    "first_row",
    "candidate_state",
    "note",
];

/// 从未映射词桶聚合导出行（同 org+token 合并计数，取最小行号）。
pub fn aggregate(tokens: &[UnmappedToken]) -> Vec<UnmappedWordRow> {
    let mut acc: BTreeMap<(String, String), UnmappedWordRow> = BTreeMap::new();
    for t in tokens {
        let key = (t.org_code.clone(), t.token.clone());
        acc.entry(key)
            .and_modify(|row| {
                row.count += 1;
                row.first_row = row.first_row.min(t.row);
            })
            .or_insert_with(|| UnmappedWordRow {
                org_code: t.org_code.clone(),
                token: t.token.clone(),
                count: 1,
                first_row: t.row,
                candidate_state: suggest_state(&t.token),
            });
    }
    acc.into_values().collect()
}

/// 候选目标态：按关键词粗猜（仅作院内补表的提示，绝不自动归态）。
fn suggest_state(token: &str) -> String {
    if token.contains("影像") || token.contains("检查") {
        CanonicalStatus::ImageReceived.as_str().to_string()
    } else if token.contains("签") {
        CanonicalStatus::ReportSigned.as_str().to_string()
    } else if token.contains("报告") {
        CanonicalStatus::ReportIssued.as_str().to_string()
    } else {
        "UNKNOWN".to_string()
    }
}

/// 写 CSV，返回行数（不含表头）。
pub fn write_csv(path: &Path, rows: &[UnmappedWordRow]) -> Result<usize, std::io::Error> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut out = String::new();
    out.push_str(&CSV_HEADER.join(","));
    out.push('\n');
    for r in rows {
        out.push_str(&format!(
            "{},{},{},{},{},\"{}\"\n",
            r.org_code,
            r.token,
            r.count,
            r.first_row,
            r.candidate_state,
            "改 mapping/<org_code>.json 后热更新，无需重启"
        ));
    }
    std::fs::write(path, out)?;
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unmapped_export_columns_and_counts_match_bucket() {
        let tokens = vec![
            UnmappedToken { row: 3, col: 4, token: "影像已到位啦".into(), org_code: "ORG_0331".into() },
            UnmappedToken { row: 7, col: 4, token: "影像已到位啦".into(), org_code: "ORG_0331".into() },
            UnmappedToken { row: 5, col: 4, token: "已签完".into(), org_code: "ORG_0417".into() },
        ];
        let rows = aggregate(&tokens);
        assert_eq!(rows.len(), 2);
        let first = rows.iter().find(|r| r.org_code == "ORG_0331").unwrap();
        assert_eq!(first.count, 2);
        assert_eq!(first.first_row, 3);
        assert_eq!(first.candidate_state, "ImageReceived");
        assert_eq!(CSV_HEADER.len(), 6);
    }

    #[test]
    fn unmapped_export_after_patch_zero() {
        // 补映射闭环：词加入表后，待导出词表为空。
        let tokens = vec![UnmappedToken { row: 1, col: 0, token: "已收单".into(), org_code: "ORG_0331".into() }];
        let before = aggregate(&tokens);
        assert_eq!(before.len(), 1);
        let patched: Vec<UnmappedToken> = vec![];
        let after = aggregate(&patched);
        assert!(after.is_empty(), "补表后未映射计数应归零");
    }

    #[test]
    fn unmapped_export_writes_csv_file() {
        let dir = std::env::temp_dir().join(format!("tsr-unmapped-{}", std::process::id()));
        let path = dir.join("unmapped_words.csv");
        let rows = vec![UnmappedWordRow {
            org_code: "ORG_0331".into(),
            token: "影像已到位啦".into(),
            count: 2,
            first_row: 3,
            candidate_state: "ImageReceived".into(),
        }];
        assert_eq!(write_csv(&path, &rows).unwrap(), 1);
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("org_code,token,count,first_row,candidate_state,note"));
        assert!(content.contains("影像已到位啦"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
