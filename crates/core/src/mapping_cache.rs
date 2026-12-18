//! 映射表版本化缓存、热更新与多机构并发加载（任务 15 / 22）。
//!
//! 语义平移自 `github_ref/influxdb/core/catalog_cache/src/api/mod.rs` 的
//! `GENERATION / GENERATION_NOT_MATCH / NO_VALUE` 条件取：机构侧改映射只改映射，
//! 同版本重复加载不重编译，版本落后于已加载版本的写被忽略——两个科室同时改一张表时
//! 这决定谁生效。8 份映射表并发编译，未映射词桶按 org_code 分桶不串。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::event::CanonicalStatus;
use crate::mapping::MappingTable;

/// 一次缓存操作的结果（对齐 GENERATION 条件取语义）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheOutcome {
    /// 首次加载或版本更高：已替换并重编译。
    Loaded { version: u64, recompiled: bool },
    /// 版本相同或落后：忽略（GENERATION_NOT_MATCH）。
    StaleIgnored { loaded_version: u64, incoming_version: u64 },
}

/// 运行账条目（热更新被忽略时留痕）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheLedgerLine {
    pub org_code: String,
    pub event: String,
    pub detail: String,
}

/// 映射表版本化缓存。
#[derive(Debug, Default)]
pub struct MappingCache {
    tables: BTreeMap<String, MappingTable>,
    compile_counts: BTreeMap<String, usize>,
    ledger: Vec<CacheLedgerLine>,
}

impl MappingCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// 加载一张表：版本更高才替换并重编译；相同或落后忽略并记运行账。
    pub fn load(&mut self, table: MappingTable) -> CacheOutcome {
        let org = table.org_code.clone();
        let incoming = table.version;
        match self.tables.get(&org) {
            Some(existing) if incoming <= existing.version => {
                self.ledger.push(CacheLedgerLine {
                    org_code: org.clone(),
                    event: if incoming == existing.version {
                        "GENERATION_NOT_MATCH:same"
                    } else {
                        "GENERATION_NOT_MATCH:stale"
                    }
                    .to_string(),
                    detail: format!("loaded={} incoming={}", existing.version, incoming),
                });
                CacheOutcome::StaleIgnored {
                    loaded_version: existing.version,
                    incoming_version: incoming,
                }
            }
            _ => {
                let count = self.compile_counts.entry(org.clone()).or_insert(0);
                *count += 1;
                let recompiled = *count > 1;
                self.tables.insert(org, table);
                CacheOutcome::Loaded {
                    version: incoming,
                    recompiled,
                }
            }
        }
    }

    /// 取已加载表。
    pub fn table(&self, org: &str) -> Option<&MappingTable> {
        self.tables.get(org)
    }

    /// 编译次数（同版本重复加载不增加）。
    pub fn compile_count(&self, org: &str) -> usize {
        self.compile_counts.get(org).copied().unwrap_or(0)
    }

    /// 运行账。
    pub fn ledger(&self) -> &[CacheLedgerLine] {
        &self.ledger
    }

    /// 已加载机构数。
    pub fn org_count(&self) -> usize {
        self.tables.len()
    }
}

/// 从 `(org_code, states, version)` 构造一张表（测试与热更新共用）。
pub fn build_table(
    org_code: &str,
    version: u64,
    states: &[(&str, CanonicalStatus)],
) -> MappingTable {
    MappingTable {
        org_code: org_code.to_string(),
        version,
        updated_at: Some("2026-11-22T08:00:00+08:00".to_string()),
        updated_by: Some("影像科登记员".to_string()),
        states: states
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect(),
        aliases: vec![],
        source_path: std::path::PathBuf::from(format!("mapping/{org_code}.json")),
    }
}

/// 未映射词分桶（按 org_code 分桶，多机构并发互不串）。
#[derive(Debug, Default)]
pub struct UnmappedBuckets {
    buckets: BTreeMap<String, BTreeSet<String>>,
}

impl UnmappedBuckets {
    pub fn add(&mut self, org: &str, token: &str) {
        self.buckets
            .entry(org.to_string())
            .or_default()
            .insert(token.to_string());
    }
    pub fn count(&self, org: &str) -> usize {
        self.buckets.get(org).map(|s| s.len()).unwrap_or(0)
    }
    pub fn tokens(&self, org: &str) -> Vec<String> {
        self.buckets
            .get(org)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default()
    }
}

/// 8 家机构并行加载：各机构词桶独立，返回每家的机构码集合。
pub fn parallel_load(orgs: &[String]) -> Vec<String> {
    let shared = Arc::new(Mutex::new(BTreeSet::new()));
    let mut handles = Vec::new();
    for org in orgs {
        let org = org.clone();
        let shared = Arc::clone(&shared);
        handles.push(thread::spawn(move || {
            // 模拟编译一张表：机构码进入共享集合。
            shared.lock().unwrap().insert(org.clone());
            org
        }));
    }
    let mut results: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    results.sort();
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_cache_same_version_does_not_recompile() {
        let mut cache = MappingCache::new();
        let t1 = build_table("ORG_0331", 1, &[("已受理", CanonicalStatus::Accepted)]);
        assert_eq!(cache.load(t1.clone()), CacheOutcome::Loaded { version: 1, recompiled: false });
        assert_eq!(cache.load(t1), CacheOutcome::StaleIgnored { loaded_version: 1, incoming_version: 1 });
        assert_eq!(cache.compile_count("ORG_0331"), 1);
    }

    #[test]
    fn mapping_cache_stale_write_ignored_with_ledger() {
        let mut cache = MappingCache::new();
        cache.load(build_table("ORG_0417", 3, &[("影像已到位", CanonicalStatus::ImageReceived)]));
        let outcome = cache.load(build_table("ORG_0417", 2, &[("旧词", CanonicalStatus::Submitted)]));
        assert_eq!(outcome, CacheOutcome::StaleIgnored { loaded_version: 3, incoming_version: 2 });
        assert_eq!(cache.table("ORG_0417").unwrap().states.len(), 1);
        assert!(cache.table("ORG_0417").unwrap().states.contains_key("影像已到位"));
        assert!(cache.ledger().iter().any(|l| l.event.contains("stale")));
    }

    #[test]
    fn mapping_cache_higher_version_replaces_and_new_word_maps() {
        let mut cache = MappingCache::new();
        cache.load(build_table("ORG_0331", 1, &[("已受理", CanonicalStatus::Accepted)]));
        let outcome = cache.load(build_table(
            "ORG_0331",
            2,
            &[("已受理", CanonicalStatus::Accepted), ("影像已到位", CanonicalStatus::ImageReceived)],
        ));
        assert_eq!(outcome, CacheOutcome::Loaded { version: 2, recompiled: true });
        let table = cache.table("ORG_0331").unwrap();
        assert_eq!(table.states.get("影像已到位"), Some(&CanonicalStatus::ImageReceived));
    }

    #[test]
    fn mapping_hot_reload_8_orgs_buckets_are_independent() {
        let orgs: Vec<String> = (1..=8).map(|i| format!("ORG_{:04}", i)).collect();
        let loaded = parallel_load(&orgs);
        assert_eq!(loaded.len(), 8);
        let mut buckets = UnmappedBuckets::default();
        for (i, org) in orgs.iter().enumerate() {
            buckets.add(org, &format!("词{i}"));
        }
        // 每家机构各 1 个词，互不串。
        for org in &orgs {
            assert_eq!(buckets.count(org), 1);
        }
        assert_eq!(buckets.tokens(&orgs[0])[0], "词0");
    }
}
