# 远程影像报告卡点定位

> 把成员院推来的远程诊断单状态流水装配成跨机构状态链，当场指出每张单卡在哪一环、证据是哪两条带时间戳的事件、该找哪个机构——不用再翻工作群、逐机构打电话、导两张表人工对。

上级院（医联体牵头医院）影像科「远程诊断调度岗」每天早班 08:30 要清点一遍全量远程诊断单的进展：哪些单子卡住了、卡在谁那一环、催办单该发给哪家人。现在这件事靠翻群、逐机构打电话、导出两张表人工比对，20–40 分钟才能得出结论，而且结论是口头问出来的，没法核对。

本工具把「卡点定位」这件事接管过来：早班跑一次巡检，窗口里逐条列出卡点，每条都能当场点开成**两条带时间戳的事件**（机构侧原话 + 投递文件行号），调度岗确认后一次幂等写回协同工单系统生成《待读片催办单》。**结论是建议，催办单是草稿，工单系统回了回执号才算数。**

---

## 适用场景 / 目标岗位

| 岗位 | 什么时候用 | 得到什么 |
|------|------------|----------|
| 上级院影像科远程诊断调度岗 | 每工作日 08:30 早班清点 | 一张按停留时长排序的卡点清单，每条带证据事件对与责任机构 |
| 上级院影像科远程诊断调度岗 | 白天被基层追问「我那单到哪了」 | 30 秒内点查单张诊断单当前卡在哪一环 |
| 上级院诊断医师 | 交班前看还有哪些单等自己接单 / 出报告 | 已接单但超阈值未出报告的单子清单 |
| 成员单位影像科登记员 | 收到《待读片催办单》后 | 单子上写明缺哪一环、上一环停在哪、证据是哪两条事件 |
| 医联体办公室 / 信息科 | 每日核查协同时效、排查异常 | 触发器运行账：哪次巡检失败、错在哪、什么时候发生的 |

---

## 能力要点

- **一次巡检就把「卡在哪一环」说清楚**：按 `申请单号 + 机构码` 联合唯一装配 8 态跨机构状态链，缺环、停留超时、未闭环三类卡点分开给出，不把「没做完」和「做漏了」混成一类。
- **每条结论都能点开回原文**：结论带 `from_event_id → to_event_id` 两条事件与投递文件行号，调度岗不用再打电话问「你们到底推到哪一步了」。
- **机构各说各话也能归一**：8 家成员院的状态词由版本化映射表编译成规范态；没见过的词不猜，落进未映射词桶并指出**哪个文件哪一行哪个词**，交回院内补映射。
- **混编、脏行、缺列都不中断**：投递目录里 UTF-8 与 GBK 混编的表格逐行嗅探解码；缺列、时间无法解析、机构名为空的行分别计数落清单，其余行照常装配。
- **该谁负责分清楚**：缺「影像已到位」找成员院，缺「已接单」「报告已出」「已签名」「已回传」找上级院，缺「基层已确认」找成员院——催办单不会发错机构。
- **判不了就说判不了**：同一申请单号出现在两家机构、或状态词没进映射表，一律拒判并给出理由，绝不猜一个结论出来。

---

## 快速开始

### 依赖

- Rust ≥ 1.75（开发用 stable 1.96 验证）
- 无需数据库、无需联网：全部逻辑在本机完成，数据落在本地目录

### 安装

```bash
git clone <本仓库>
cd tele-radiology-stall-locate
cargo build --release
```

### 配置

机构状态词映射表放在 `mapping/<机构码>.json`，一份机构一份，字段如下（`mapping/ORG_0331.json` 为样例）：

```json
{
  "org_code": "ORG_0331",
  "version": 3,
  "updated_at": "2026-11-19T10:20:00+08:00",
  "updated_by": "成员院影像科登记员",
  "states": { "已受理": "Accepted", "已接单": "Assigned" },
  "aliases": ["0331"]
}
```

投递目录默认放 `tests/samples/`（样例）或 `inbox/<机构码>/*.csv`（院内实际投递）。院内实施步骤见 [`docs/院内安装说明.md`](docs/院内安装说明.md)。凭据类配置走环境变量（样例见 [`.env.example`](.env.example)），非密参数见 [`config.toml`](config.toml)：

| 配置项 | 默认值 | 说明 |
|--------|--------|------|
| `TSR_MAPPING_DIR` | `mapping` | 机构映射表目录 |
| `TSR_DROP_DIR` | `inbox` | 投递目录 |
| `TSR_STALL_THRESHOLD_HOURS` | `24` | 停留超时阈值（小时） |
| `TSR_UPSTREAM_ORG` | `UPSTREAM` | 上级院机构码，责任方在上级院一侧时写这个 |
| `REGIONAL_PLATFORM_TOKEN` | 无 | 区域平台读接口令牌（对接任务落地后使用） |
| `REGIONAL_WORKORDER_TOKEN` | 无 | 协同工单写接口令牌（对接任务落地后使用） |

### 构建与验证

```bash
# 单元测试（映射编译 / 编码嗅探 / 状态链判定）
cargo test -p tsr-core

# 端到端竖切：读一份真实形态投递流水，跑出带证据的卡点结论
cargo run -p tsr-cli -- --headless-once --drop tests/samples/drop_2026-11-21.csv

# 断言产物里至少有 1 条带 from_event_id 的结论
grep -c 'from_event_id' out/stalls.csv   # 表头 1 行
grep -E 'EV-[0-9]+' out/stalls.csv | head -3
```

### 主命令速查

```bash
# 巡检一次并把结论写到 out/stalls.csv
cargo run -p tsr-cli -- --headless-once --drop tests/samples/drop_2026-11-21.csv

# 换投递目录与映射表目录
cargo run -p tsr-cli -- --headless-once --drop inbox --mapping-dir mapping

# 调整停留阈值与上级院机构码
cargo run -p tsr-cli -- --headless-once --drop inbox --stall-threshold-hours 12 --upstream-org ORG_0001

# 跑核心库测试
cargo test -p tsr-core
```

---

## 命令 / API / 配置说明

### 关键配置项

| 配置项 | 默认值 | 说明 |
|--------|--------|------|
| `--drop` | 无（必填） | 投递目录或单个投递文件；目录会收全部 `*.csv` |
| `--mapping-dir` | `mapping` | 机构状态词映射表目录，每家机构一份 `<org_code>.json` |
| `--out` | `out/stalls.csv` | 卡点结论落盘路径 |
| `--stall-threshold-hours` | `24` | 停留超时阈值；阈值口径为经验推断，按医联体协议校准 |
| `--upstream-org` | `UPSTREAM` | 上级院机构码，写进「责任机构」列 |

### CLI 子命令 / 接口端点

| 命令或路径 | 用途 | 关键参数 |
|------------|------|----------|
| `tsr-cli --headless-once` | 跑一次全量巡检并落盘卡点结论 | `--drop` `--mapping-dir` `--out` `--stall-threshold-hours` `--upstream-org` |
| `tsr-core::read_drop` | 读入一份投递文件，产出统一事件结构 | 文件路径、映射表登记表 |
| `tsr-core::read_drop_dir` | 读入投递目录下全部 `*.csv` 并合并 | 目录路径、映射表登记表 |
| `tsr-core::StallDetector::detect` | 装配状态链并定位断点，产出带证据的结论 | 事件集、未映射行集、判定基准时刻 |
| `tsr-core::write_stalls_csv` | 把结论写成一行一结论的 CSV | 落盘路径、结论集 |
| 桌面壳命令 `run_inspection` | 窗口内跑一次巡检并回传结论与事件证据 | 投递路径、映射表目录、上级院机构码、阈值 |
| 桌面壳命令 `get_status` | 顶部状态条快照 | 触发器计数、连通态、降级文案、待发数 |
| 桌面壳命令 `query_ledger` / `export_ledger` | 运行账查询与隐私扫描后导出 | 级别、触发器、时间窗、导出路径 |
| 桌面壳命令 `confirm_writeback` | 勾选确认后幂等写回 | `keys[]`、`deadlineHours` |
| 桌面壳命令 `reenable_trigger` | 修好配置后人工恢复触发器 | 触发器名 |

### 错误与降级

| 场景 | 表现 | 处理方式 |
|------|------|----------|
| 投递文件里有脏行（列数不足 / 超出 / 时间无法解析） | 该行被拒收，其余行照常装配 | 按原因分类计数，在巡检摘要里显示「拒收脏行 N 行」 |
| 机构名为空 | 落入「未识别机构」桶 | 不参与状态链装配，且禁止该批自动写回 |
| 状态词未进映射表 | 该行判不了 | 落未映射词桶，结论给出词与所在行号，提示补 `mapping/<org>.json` |
| 机构没有映射表 | 同上，按未映射处理 | 不猜目标态，避免误判责任方 |
| 同一申请单号出现在两家机构 | 判不了（歧义） | 隔离进「歧义待核」桶，出结论但标 `abstained`，不进入写回队列 |
| 状态链已到「基层已确认」 | 不出结论 | 已闭环的单不进清单 |
| 停住但未超阈值 | 不出结论 | 仍在时限内，不打扰调度岗 |

### 对接现有系统

下列对接面共用**同一份内部事件结构**，字段规范逐字段落盘在 [`docs/interfaces/`](docs/interfaces/)；凭据一律从环境变量读取，**仓库里不出现任何真实令牌**：

| 对端 | 方向 | 协议 | 凭据环境变量 |
|------|------|------|--------------|
| 区域协同平台（只读事件视图） | 读 | SQL 只读视图 | `DB_URL` / `DB_USER` / `DB_PASSWORD` |
| 区域协同平台（正式接口） | 读 | HTTP/JSON + Bearer | `REGIONAL_PLATFORM_TOKEN` |
| 成员院前置机 | 读 | HL7 v2 `ORM^O01` / `ORU^R01` | 落盘目录或 MLLP |
| 影像设备 | 读 | DICOM 元数据（`AccessionNumber` / `AE Title`） | DICOM 节点配置 |
| 协同工单系统 | 写 | HTTP POST + `Idempotency-Key` | `REGIONAL_WORKORDER_TOKEN` |
| 归因模型端点 | 读 | OpenAI-compatible | `MODEL_BASE_URL` / `MODEL_API_KEY` / `MODEL_NAME` |

---

## 典型场景

### 场景 1：早班 08:30 全量清点

1. 桌面窗口打开（托盘常驻，窗口可关，巡检照跑）；
2. 触发器命中事件到达入口，自动拉区域平台事件流水并读投递目录；
3. 本地事件库按 `申请单号 + 机构码` 装配状态链，标出缺环与停留超阈值的单子；
4. 主屏清单按停留时长排序，每行给卡点类目、缺失环节、责任机构与证据按钮；
5. 调度岗逐条勾选确认后一次幂等写回，生成《待读片催办单》。

```bash
# 早班巡检一次（与窗口里点「运行巡检」同一条路径）
cargo run -p tsr-cli -- --headless-once --drop inbox --out out/stalls.csv
grep 'STALLED_TIMEOUT' out/stalls.csv | wc -l   # 超阈值未推进的单子数
```

### 场景 2：基层打电话问「我那单到哪了」

1. 调度岗在窗口里输入申请单号点查；
2. 同步返回这一单当前卡在哪一环、上一环停在什么时间、证据是哪两条事件；
3. 答复基层时可以直接报事件时间，不必再翻群核对。

```bash
# 巡检结论里按申请单号找证据（结论可点回原文行号）
grep 'RD-20261121-001' out/stalls.csv
```

### 场景 3：拿到一张《待读片催办单》要补原因

1. 催办单上的证据事件对指向投递文件的具体行；
2. 打开那一行看机构侧原话（如「片子已到」）；
3. 若发现是新说法导致没归上态，在 `mapping/<机构码>.json` 补词后热更新，未映射计数归零。

```bash
# 补映射后重跑，未映射词归零
cargo run -p tsr-cli -- --headless-once --drop inbox
# 巡检摘要里「未映射状态词」应为 0 行
```

---

## 输出样例

### 巡检摘要（终端）

```text
远程影像报告卡点定位 · 巡检摘要
──────────────────────────────
投递文件      : 1 个（tests/samples/drop_2026-11-21.csv）
读入事件      : 24 条
编码嗅探      : UTF-8 29 行 / GBK·GB18030 2 行（逐行嗅探）
跳过标题行    : 1 行
拒收脏行      : 2 行（缺列 / 时间无法解析）
未映射状态词  : 1 行（判不了，待院内补映射）
未识别机构    : 1 行（机构码为空，禁止自动写回）
重复事件      : 1 条（按事件号去重）
判定基准时刻  : 2026-11-21 23:02:00 +0800
──────────────────────────────
卡点结论      : 5 条
  · [停留超阈值] ORG_0331 RD-20261121-001 缺「报告已出」 停留 24.9 h → 责任方 UPSTREAM（上级院）
      证据：EV-0004 drop_2026-11-21.csv:6 → —
  · [判不了] ORG_0331 RD-20261121-004 缺「—」 停留 0.0 h → 责任方 ORG_0331（成员院）
      证据：EV-0020 drop_2026-11-21.csv:22 → EV-0021 drop_2026-11-21.csv:23
      拒判理由：状态词「已收单待排片」未映射（drop_2026-11-21.csv:23），补 mapping/ORG_0331.json 后可重判
──────────────────────────────
结论已写入    : out/stalls.csv（5 条结论）
```

### 卡点结论（`out/stalls.csv`，一行一结论）

```csv
org_code,request_no,accession_no,stall_category,stall_category_zh,missing_state,missing_state_zh,stalled_hours,responsible_org,responsible_side,from_event_id,to_event_id,from_raw_ref,to_raw_ref,from_status_text,to_status_text,reason_code,reason_text,needs_confirmation,abstained,abstain_reason
ORG_0331,RD-20261121-001,ACC-1001,STALLED_TIMEOUT,停留超阈值,ReportIssued,报告已出,24.87,UPSTREAM,upstream,EV-0004,,drop_2026-11-21.csv:6,,已接单,,READ_NOT_STARTED,已接单但超阈值仍未出报告,是,否,
ORG_0331,RD-20261121-003,ACC-1003,STALLED_TIMEOUT,停留超阈值,ReceivedConfirmed,基层已确认,25.37,ORG_0331,member,EV-0019,,drop_2026-11-21.csv:21,,报告已回传,,RECEIPT_NOT_CONFIRMED,报告已回传但基层未确认接收,是,否,
```

### 规模实测（千条级压力集）

`tests/stress/events_1000.csv` 为固定种子的合成压力集，只测吞吐与鲁棒性，不参与准确率判定。实测结果见 `reports/perf-scale.md`：

```text
事件条数      : 1000
总耗时        : 17.8 ms   （阈值 < 10 s）
单条均值      : 0.018 ms  （阈值 < 10 ms）
单条 P95      : 0.025 ms
```

> 样例数据为**脱敏合成**，机构码 / 申请单号 / 检查号均非真实业务标识；压力集与金标准夹具严格隔离。

### 投递样例（`tests/samples/drop_2026-11-21.csv`）

```csv
某县人民医院 远程诊断申请状态流水（脱敏样例）
事件号,申请单号,机构码,检查号,状态,状态码,操作角色,发生时间
EV-0001,RD-20261121-001,ORG_0331,ACC-1001,已提交,SUBMITTED,submitter,2026-11-20T21:30:00+08:00
EV-0002,RD-20261121-001,ORG_0331,ACC-1001,已受理,ACCEPTED,registrar,2026-11-20T21:55:00+08:00
```

> 该样例刻意包含：UTF-8 与 GBK 混编（整文件按 UTF-8 解会失败）、标题行、缺列行、时间无法解析行、机构名为空行、未映射状态词行、跨机构同号行、重复事件行。

---

## 概念 / 实测对照

### 视觉目标

`docs/concepts/` 存放结构化视觉目标卡（起始态 / 首个可用瞬间 / 成形态）。

- **起始态**：早班打开窗口，顶栏一行状态条（触发器状态、平台连通态、今日卡点数），中部空清单给下一步动作（投递目录没东西 → 提示把表格放进来）。
- **首个可用瞬间**：清单出现第一条卡点，右侧证据抽屉已能展开两条带时间戳的事件。
- **成形态**：清单按停留时长排序、每行可勾选，底部运行摘要可查。

视觉基线：令牌先行、一屏一个主角、七态齐备；主色与语义四色、字号阶梯、8px 间距栅格统一走项目根 `tokens.css`（令牌清单见 `docs/DESIGN.md`）。

### 实测证据

`docs/screenshots/` 存放**真实运行截图**：真实 CLI 会话输出、真实界面渲染、真实导出报告片段。

- `preview-main-data.png` / `preview-empty.png` / `preview-error.png` / `preview-loading.png`：用真实巡检产物（`out/stalls.csv`，5 条卡点结论）渲染真实前端的主屏满数据 / 空态 / 错态 / 加载态四张。
- `viewport-1440.png` / `viewport-1024.png` / `viewport-768.png` / `viewport-390.png`：同一份真实数据在四档视口下的渲染，验证窄屏不塌。
- `preview-evidence-drawer.png`：证据抽屉展开态，两条事件的真实时间戳、机构侧原话与投递文件行号。
- `preview-disabled.png`：触发器 disabled 自曝态（红字、最后一次错误、重新启用动作同屏）。
- `preview-terminal.png` / `preview-ledger-export.png`：真实 CLI 回显与真实导出报告片段。

![主屏满数据（真实渲染）](docs/screenshots/preview-main-data.png)

采集命令：`python3 scripts/ui_screenshot.py`（先跑真实巡检取 `out/stalls.csv` 与统一事件，再用真前端渲染；IPC 替身只在截图工装里，产品代码没有预览分支）。

**概念与实测的差距**：视觉目标卡写成于界面实现之前，实测截图是本版本真跑出来的画面。一致的：令牌化配色、四档视口不塌、七态齐备、证据抽屉能回指到事件。仍有差距的：视觉目标参照 Stripe Dashboard 的密度，本版本受原生表格与 1440 窗口限制，首屏行数略少；托盘角标替代了独立气泡窗口。不靠事后效果图抹平差距。

---

## 架构与数据流

```
   区域平台事件视图 ─┐
   投递目录 CSV ────┤   (逐行嗅探 UTF-8 / GBK)
   平台 REST ───────┼──► 取数适配层 ──► 统一事件结构 Event
   HL7 v2 / DICOM ──┘        │                │
                              ▼                ▼
                     机构映射表编译        append-only 事件库
                     (未映射→词桶)              │
                              │                 ▼
                              └──────► 状态链装配（8 态，缺环检测）
                                              │
                                    确定性判定 │ 停留超时分级
                                              ▼
                                    卡点结论（卡点 + 证据事件对 + 责任机构）
                                              │
                                              ▼
                              人工逐条确认 ──► 幂等写回（待发队列）
                                              │        │
                                              │        └──► 回执作为新事件回流
                                              ▼
                                    运行账（run_id / 错误详情）

桌面壳：窗口 ──IPC──► Runtime（触发器 / 事件库 / 待发队列 / 降级状态）
        └─关窗► 托盘常驻 ──定时巡检继续跑──► 托盘角标与运行账
```

### 关键不变量

- **判定基准可复现**：判定「当前时刻」取批次内最新事件时间，不取墙上时钟——同一份流水跑两次，结论逐条相同。
- **失败不静默改数据**：脏行、缺列、编码异常、时间无法解析一律拒收计数，不猜、不补、不丢弃。
- **证据必须可回指**：每条结论都带 `from_event_id → to_event_id` 与原文定位（投递文件行号 / 平台事件 ID），回指不成立的结论不进入写回队列。
- **联合唯一键**：`(申请单号, 机构码)` 唯一；同一申请单号落到两个机构一律拒判，不猜归属。
- **判不了就不判**：未映射状态词、歧义实体、机构缺表都走拒判路径，结论标 `abstained` 并写明理由。
- **产物三层语义**：卡点结论＝建议；催办单＝草稿；工单系统回执号＝已生效事实。

---

## 安全与合规边界

- 本产品只做**协调**：判断一张远程诊断单卡在流程哪一环、该找哪个机构，**不生成、不改写、不代签任何诊断意见或诊疗报告**。
- 结论为**建议**，必须由调度岗逐条勾选确认后才写回；模型与程序都无权把结论直接变成业务事实。
- 本地只落事件流水与协调记录，**不落患者可识别明细**；审计导出前会自动过一遍隐私扫描。
- 凭据（平台令牌、工单令牌、数据库口令、模型密钥）一律从环境变量读取，不写进配置文件、不进仓库。

---

## 验收与自检

| 验收项 | 命令 | 期望结果 |
|--------|------|----------|
| 核心库单元测试 | `cargo test -p tsr-core` | 全部通过（映射编译 / 编码嗅探 / 状态链判定） |
| 端到端竖切 | `cargo run -p tsr-cli -- --headless-once --drop tests/samples/drop_2026-11-21.csv` | 生成 `out/stalls.csv`，≥ 1 条结论含 `from_event_id` 与投递文件行号 |
| 结论可回指 | `grep -E 'EV-[0-9]+' out/stalls.csv` | 每条结论的 `from_raw_ref` 指向 `drop_2026-11-21.csv:<行号>` |
| 混编解码 | `file tests/samples/drop_2026-11-21.csv` | 非 UTF-8（Non-ISO extended-ASCII），逐行嗅探后中文正常 |
| 拒收脏行 | `grep '拒收脏行' <(cargo run -p tsr-cli -- --headless-once --drop tests/samples/drop_2026-11-21.csv)` | 拒收 2 行（缺列 1、时间无法解析 1） |
| 拒判不瞎猜 | `grep 'abstained' out/stalls.csv` | 歧义单与未映射单均标拒判并写明理由 |
| 映射表可补 | 在 `mapping/ORG_0331.json` 补词后重跑 | 未映射状态词计数归零，新词正确归态 |
| 全工作区测试 | `cargo test --workspace` | 126 passed / 0 failed（core 122 + 桌面壳 4） |
| 金标准对拍 | `cargo test -p tsr-core gold` | precision ≥ 0.90 / recall ≥ 0.85 / 拒判率 ≥ 0.15 |
| 规模性能 | `cargo run -p tsr-core --bin bench_scale` | 报告落 `reports/perf-scale.md` |
| 压力集复现 | 两次 `gen_events` 同 seed 的文件 SHA-256 一致 | 可重跑、可核对 |
| 界面与发布态 | `python3 ../cf_ui_ref.py --audit .` | 0 error（禁 emoji 图标、禁裸色值与裸字号） |
| 令牌同步 | `python3 scripts/sync_tokens.py --check` | 真源 108 个令牌，两份派生物一致 |

---

## 项目结构

```
tele-radiology-stall-locate/
├── Cargo.toml                 # Cargo 工作区：core 库 / cli 巡检通道 / app 桌面壳
├── .gitignore                 # 排除 target/、out/、logs/、data/、各类缓存与 score.json
├── README.md                  # 本文件：面向医院用户的产品说明
├── qrcode.jpg                 # 公众号二维码
├── tokens.css                 # 设计令牌唯一真源：颜色 / 字号 / 间距 / 圆角 / 阴影 / 动效
├── design-system/             # 设计系统目录：令牌主文档 + 令牌指针 + JSON 镜像
│   └── default/               #   MASTER.md（初稿来源）、tokens.css（指针）、tokens.json（镜像）
├── scripts/                   # 开发脚本（不参与运行时）
│   ├── sync_tokens.py         #   把 tokens.css 同步成前端副本与 JSON 镜像
│   └── ui_screenshot.py       #   用真实巡检产物渲染真实前端并采集运行截图
├── mapping/                   # 机构状态词映射表：每家机构一份 <org_code>.json（版本化）
│   ├── ORG_0331.json          #   样例机构一的映射表（含自由文本状态词 → 8 态规范态）
│   └── ORG_0417.json          #   样例机构二的映射表（同一环节用不同说法）
├── crates/
│   ├── core/                  # 核心库 tsr-core
│   │   ├── src/event.rs       #   统一事件结构、8 态规范链、事件 ID 兜底哈希
│   │   ├── src/mapping.rs     #   映射表载入校验、编译管线、未映射词桶
│   │   ├── src/drop.rs        #   文件投递读入：编码嗅探、标题行、脏行、缺列、空机构名
│   │   ├── src/chain.rs       #   状态链装配、缺环检测、停留分级、证据事件对、结论落盘
│   │   ├── src/error.rs       #   带定位信息的错误类型
│   │   ├── src/event_store.rs #   append-only 事件库：去重、索引、幂等重放
│   │   ├── src/mapping_cache.rs / mapping_error.rs / entity.rs / evidence.rs
│   │   │                       #   热更新、精确报错、歧义拒绝、回指完整性
│   │   ├── src/triggers.rs    #   三入口触发器、调度、失败三态与禁用自曝
│   │   ├── src/model_gateway.rs / integrations.rs / writeback.rs / ledger.rs
│   │   │                       #   模型契约、四路取数、幂等写回、运行账
│   │   ├── src/gold.rs / stress.rs / bin/
│   │   │                       #   金标准对拍、合成压力集、生成器与基准
│   │   └── src/lib.rs         #   模块导出
│   ├── cli/                   # 巡检通道 tsr-cli（运维与排障用）
│   │   └── src/main.rs        #   --headless-once 一次巡检，结论落 out/stalls.csv
│   └── app/                   # 桌面壳 tsr-app（Tauri v2）
│       ├── src/lib.rs         #   巡检命令与默认路径
│       ├── src/main.rs        #   入口
│       ├── tauri.conf.json    #   窗口与打包配置
│       └── ui/                #   窗口前端（静态资源，打进安装包）
│           ├── index.html     #   窗口页面：左导航 / 状态卡 / 清单 / 运行账 / 证据抽屉
│           ├── app.js         #   IPC 交互：筛选勾选、确认写回、证据回指、账本导出
│           ├── app.css        #   商业控制台样式：布局、组件与七态（颜色字号一律走令牌）
│           ├── tokens.css     #   令牌副本（构建时由 build.rs 从项目根 tokens.css 同步）
│           ├── icons.svg      #   本地 Lucide SVG sprite：图标唯一来源（禁 emoji 当图标）
│           └── tray.png       #   托盘常驻图标（关窗后继续巡检）
├── config.toml                # 非密配置样例（机构码 / 阈值 / 调度 / 目录）
├── .env.example               # 全部环境变量名，值留空
├── tests/
│   ├── samples/               # 真实形态样例（编码混编与脏行）
│   │   └── drop_2026-11-21.csv
│   ├── gold/                  # 60 例人工金标准（负样本 40 例），不参与压力判定
│   └── stress/                # 固定种子合成压力集，只测吞吐与鲁棒性
├── reports/                   # 金标准混淆矩阵与规模性能实测
├── docs/
│   ├── concepts/              # 视觉目标卡（设计意图）
│   ├── interfaces/            # 五份接口字段规范（与实现逐字段对齐）
│   ├── DESIGN.md              # 设计系统说明
│   ├── 院内安装说明.md        # 绿色部署、凭据、排障与隐私边界
│   └── screenshots/           # 真实运行截图（实测证据）
└── out/                       # 运行时产物目录（结论 CSV 等，已被 .gitignore 排除）
```

---

## License

MIT

---

## 关注我们

欢迎扫码关注公众号，获取项目更新与交流加群：

![关注我们](qrcode.jpg)