# 02 · 区域平台 REST 读接口

> 与 `crates/core/src/integrations.rs::RestAdapter` / `field_specs()["region-platform-rest"]` 对齐。

`GET /api/v1/telemedicine-imaging-requests`，Bearer `REGIONAL_PLATFORM_TOKEN`，游标分页。

| 字段 | 类型 | 映射到 Event | 说明 |
|------|------|--------------|------|
| `request_no` | String | `request_no` | 申请单号 |
| `org_code` | String | `org_code` | 机构码 |
| `accession_no` | String? | `accession_no` | 检查号 |
| `status_code` | String? | `status_code` | 机构状态码 |
| `status_text` | String | `status_text` | 机构侧原话，未映射时保留在结论里 |
| `event_time` | String | `event_time` | ISO-8601 带时区 |
| `operator_role` | String? | `operator_role` | 操作角色 |
| `event_id` | String | `event_id` | 平台事件 ID，去重优先键 |

## 失败码与处置

| 码 | 触发 | 处置 |
|----|------|------|
| `HTTP_401` / `HTTP_403` | 令牌过期 / 无权限 | 更新令牌；平台不可达降级到投递目录 |
| `HTTP_5XX` | 服务端错误 | 退文件投递面，运行账留痕，不推进业务状态 |
| `HTTP_TIMEOUT` | 408 / 504 | 同上；恢复后自动切回 |
| `CURSOR_INVALID` | 游标失效 | 从头重取，按 `event_id` 去重 |
