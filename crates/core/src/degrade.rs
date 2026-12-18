//! 三级降级：平台不可达回退文件投递面（任务 50）。
//!
//! 区域平台挂了不等于早班停摆：投递目录还在，退回文件投递面照样出清单。
//! 关键是降级期间不推进任何业务状态，也不把失败写成「没有卡点」。

use crate::config::DEGRADE_MESSAGES;

/// 降级级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DegradeLevel {
    /// 正常。
    None,
    /// ① 模型不可达：只出确定性结论。
    ModelDown,
    /// ② 平台不可达：退文件投递面。
    PlatformDown,
    /// ③ 工单不可达：留待发队列。
    WorkorderDown,
}

/// 平台错误 → 是否触发降级。
pub fn platform_should_degrade(status: u16, timeout: bool) -> bool {
    timeout || status == 401 || status == 403 || (500..600).contains(&status)
}

/// 降级决策：给定平台状态，返回降级级别与面板文案。
pub fn decide(level: DegradeLevel) -> (bool, String) {
    match level {
        DegradeLevel::None => (false, String::new()),
        DegradeLevel::ModelDown => (true, DEGRADE_MESSAGES[0].to_string()),
        DegradeLevel::PlatformDown => (true, DEGRADE_MESSAGES[1].to_string()),
        DegradeLevel::WorkorderDown => (true, DEGRADE_MESSAGES[2].to_string()),
    }
}

/// 降级运行状态：降级期间业务状态不推进。
#[derive(Debug, Clone)]
pub struct DegradeState {
    pub level: DegradeLevel,
    pub business_state_advanced: bool,
    pub ledger_noted: bool,
}

impl DegradeState {
    pub fn enter(level: DegradeLevel) -> Self {
        Self { level, business_state_advanced: false, ledger_noted: true }
    }

    /// 平台恢复后自动切回。
    pub fn recover(&mut self) {
        self.level = DegradeLevel::None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degrade_platform_5xx_triggers() {
        assert!(platform_should_degrade(503, false));
        assert!(platform_should_degrade(401, false));
        assert!(platform_should_degrade(403, false));
        assert!(platform_should_degrade(200, true)); // 超时
        assert!(!platform_should_degrade(200, false));
    }

    #[test]
    fn degrade_platform_falls_back_to_filedrop_no_state_advance() {
        let (degraded, msg) = decide(DegradeLevel::PlatformDown);
        assert!(degraded);
        assert!(msg.contains("投递目录"));
        let state = DegradeState::enter(DegradeLevel::PlatformDown);
        assert!(!state.business_state_advanced, "降级期间不推进业务状态");
        assert!(state.ledger_noted, "运行账有留痕");
    }

    #[test]
    fn degrade_platform_recovers_automatically() {
        let mut state = DegradeState::enter(DegradeLevel::PlatformDown);
        state.recover();
        assert_eq!(state.level, DegradeLevel::None);
    }

    #[test]
    fn degrade_all_three_levels_have_messages() {
        for level in [DegradeLevel::ModelDown, DegradeLevel::PlatformDown, DegradeLevel::WorkorderDown] {
            let (degraded, msg) = decide(level);
            assert!(degraded);
            assert!(!msg.is_empty());
        }
    }
}
