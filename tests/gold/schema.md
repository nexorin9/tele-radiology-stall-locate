# 金标准标注模板（schema）

每条夹具 `tests/gold/cases/<case_id>.json` 字段：

| 字段 | 类型 | 说明 |
|---|---|---|
| `case_id` | string | 唯一编号 `case-NNN` |
| `input.events[]` | array | 事件流水：`event_id / org_code / request_no / status（规范态）/ event_time` |
| `expected_verdict.stall_category` | string\|null | 期望卡点类目；`null` 表示应判「无卡点」或「判不了」 |
| `expected_verdict.responsible_org` | string\|null | 期望责任机构 |
| `expected_verdict.reason_code` | string\|null | 期望原因类目（封闭表内） |
| `expected_basis.from_event_id` | string\|null | 证据起点事件 ID |
| `expected_basis.to_event_id` | string\|null | 证据终点事件 ID |
| `expected_stalled_duration` | number\|null | 停留时长期望值（小时） |
| `is_negative` | bool | `true` = 负样本（应判不出 / 应判错 / 无卡点） |
| `annotator` | string | 标注人角色 |
| `annotated_at` | string | 标注时间 |
| `note` | string | 场景说明；含「判不了」标记应拒判类 |

## 负样本六类（≥50%）

1. 其实没卡，只是还没到约定时限（链连续）
2. 卡在基层自己那一环（错判代价 = 催办发错机构）
3. 跨机构重复单（联合唯一键冲突）
4. 机构漏报事件（应判数据缺口）
5. 非远程诊断单混入（对象不匹配）
6. 状态词未映射（应判判不了）
