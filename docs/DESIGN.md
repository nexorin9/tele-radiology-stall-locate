# 设计系统说明（远程影像报告卡点定位）

> 硬约束：`uis/UI_BASELINE.md`（冲突时以基线为准）。
> 本文件是**设计令牌的可读副本**：改令牌改 `tokens.css`，改流程改本文件。

---

## 1. 文件分工：一份真源，两份派生物

| 文件 | 角色 | 谁维护 |
|------|------|--------|
| `tokens.css`（**项目根**） | **唯一真源**，108 个令牌，全部声明在此 | 人改这里 |
| `crates/app/ui/tokens.css` | 运行期副本：Tauri 只把 `frontendDist`（`ui/`）暴露给 WebView，项目根文件运行期不可达 | `crates/app/build.rs` 在 cargo 构建时同步（内容一致则不重写） |
| `design-system/default/tokens.json` | 机器可读镜像（W3C DTCG 风格 `$value` / `$type`），供外部工具读取 | `python3 scripts/sync_tokens.py` 生成 |
| `design-system/default/tokens.css` | 指针文件，`@import` 真源；保留只为维持「生成器目录 → 令牌」这条路径 | 手写常量 |
| `design-system/default/MASTER.md` | 生成器初稿的**来源记录**（色板、字体搭配、密度档位） | 生成器产出，不再更新 |

同步命令（改完 `tokens.css` 跑一次）：

```bash
python3 scripts/sync_tokens.py          # 同步两份派生物
python3 scripts/sync_tokens.py --check  # 只校验，不一致退出码 1
```

`build.rs` 的同步是 Rust 侧的兜底，保证不装 Python 的院内机器也能构建出带样式的界面。

---

## 2. 令牌清单

### 2.1 中性层（页面底 / 卡片 / 分隔线 / 文字四级）

| 令牌 | 值 | 用途 |
|------|----|------|
| `--color-bg` | `#F7F8F8` | 页面背景（不用纯白，长时间看不刺眼） |
| `--color-surface` | `#FFFFFF` | 卡片、表格底 |
| `--color-surface-subtle` | `#F1F3F4` | 表头底、骨架底、只读区 |
| `--color-border` | `#E3E7EA` | 1px 分隔线（靠 hairline 分层，不靠大色块） |
| `--color-border-strong` | `#CDD4DA` | 输入框边界、2px 边框 |
| `--color-text` | `#1A1F24` | 主文字（不用纯黑） |
| `--color-text-muted` | `#5B6670` | 说明、时间、来源 |
| `--color-text-placeholder` | `#98A2AC` | 占位文字与禁用态文字 |
| `--color-text-inverse` | `#FFFFFF` | 深底上的文字 |

### 2.2 语义四色 + 主色（状态专用，不得挪作装饰）

| 令牌 | 值 | 场景 |
|------|----|------|
| `--color-primary` | `#175CD3` | 主按钮、选中态、关键数据、焦点环 |
| `--color-danger` | `#B42318` | 违规、失败、必须处理（状态链缺环） |
| `--color-warning` | `#B54708` | 待确认、临界（停留超阈值） |
| `--color-success` | `#067647` | 通过、已闭环（回执已到、条目变绿） |
| `--color-info` | `#175CD3` | 提示、说明（与主色同值，语义位不同） |

每个语义色另配 `hover` / `subtle`（浅底）/ `border`（描边）三档，见 `tokens.css`。

### 2.3 卡点类目色（**不是第五种语义色**）

| 令牌 | 指向 | 用途 |
|------|------|------|
| `--color-stall-missing` | `--color-danger` | 状态链缺环 |
| `--color-stall-timeout` | `--color-warning` | 停留超阈值 |
| `--color-stall-undecidable` | `--color-text-muted` | 判不了（数据缺口 / 状态词未映射） |
| `--color-stall-closed` | `--color-success` | 已闭环、已催办 |

类目色只做**别名**，语义四色仍是唯一定义处；以后要改「超时」的观感，改语义色即可。

### 2.4 交互与状态

| 令牌 | 值 | 用途 |
|------|----|------|
| `--color-ring` | `#175CD3` | 焦点环（与相邻色对比 ≥ 3:1） |
| `--color-row-hover` | `#F5F7F8` | 表格行悬停 |
| `--color-row-selected` | `#EFF8FF` | 表格行选中（与悬停可区分） |
| `--color-disabled-bg` / `--color-disabled-text` | `#EAECF0` / `#98A2AC` | 禁用态 |
| `--color-overlay` | `rgba(16,24,40,.45)` | 抽屉 / 模态遮罩 |

### 2.5 字体

| 令牌 | 值 | 说明 |
|------|----|------|
| `--font-sans` | 中文系统字体栈 | `-apple-system, BlinkMacSystemFont, "PingFang SC", "HarmonyOS Sans SC", "Source Han Sans SC", "Microsoft YaHei", system-ui, sans-serif`；**不联网加载任何 webfont**（院内网通常出不去） |
| `--font-mono` | 等宽栈 | 单号、回执号、事件 ID |
| `--font-numeric` | `"tnum" 1` | 数值列等宽（`font-variant-numeric: tabular-nums`） |

字号阶梯（基线 §二，基数 14，正文不小于 12px；**Web 端一律 rem**）：

| 令牌 | 值 | 等效 px | 用途 |
|------|----|---------|------|
| `--text-2xs` | `0.6875rem` | 11px | 辅助标记、单位 |
| `--text-xs` | `0.75rem` | 12px | 表头、辅助说明、标签 |
| `--text-sm` | `0.8125rem` | 13px | 表格正文、紧凑列表 |
| `--text-base` | `0.875rem` | 14px | 正文、表单、按钮 |
| `--text-lg` | `1rem` | 16px | 区块标题 |
| `--text-xl` | `1.25rem` | 20px | 页面内小节标题 |
| `--text-2xl` | `1.625rem` | 26px | 页面主标题 |
| `--text-3xl` | `2rem` | 32px | 概览数字 |

行高：标题 `1.25` / 正文 `1.5` / 表格 `1.35` / 数字卡片 `1.1`；字重只用 `400 / 500 / 600`。

### 2.6 间距、圆角、阴影、动效、布局

| 组 | 令牌 | 值 |
|----|------|-----|
| 间距（4 基数、8 主格） | `--space-1 … --space-10` | 4 / 8 / 12 / 16 / 20 / 24 / 32 / 40 px |
| 圆角 | `--radius-xs / sm / md / lg / full` | 4 / 6 / 8 / 12 / 999 px（按钮 6px） |
| 阴影（卡片 / 浮层 / 模态三级） | `--shadow-card / overlay / modal` | `0 1px 2px` / `0 4px 12px` / `0 12px 32px`（均带 6%–16% 黑色透明） |
| 动效时长 | `--dur-1 / dur-2 / dur-3 / dur-4` | 120 / 180 / 240 / 320 ms |
| 缓动 | `--ease-enter / exit / move` | `cubic-bezier(.2,.8,.2,1)` / `cubic-bezier(.4,0,1,1)` / `ease-in-out` |
| 布局 | `--sidebar-width` / `--content-max-width` | 240 px / 1280 px |
| 抽屉与表格 | `--drawer-width` / `--cell-text-max-width` / `--table-viewport-height` | 480 px / 280 px / 520 px |
| 表格 | `--row-height` / `--row-height-standard` / `--row-height-compact` / `--table-head-height` | 44 / 36 / 32 / 40 px |
| 控件 | `--control-height-sm / md / lg` | 32 / 36 / 44 px |
| 图标 | `--icon-size-sm / md` | 16 / 20 px |

---

## 3. 动效只用在三处（基线 §六「超过三处就是装饰」）

| 位置 | 时长 | 表现 |
|------|------|------|
| 按钮按下 | `--dur-1`（120ms） | `translateY(1px)` + 阴影收紧 |
| 证据抽屉进出 | `--dur-3`（240ms） | `translateX` + `opacity`，`--ease-enter` |
| 清单 ⇄ 运行账视图切换 | `--dur-4`（320ms） | `opacity` + 轻微位移 |

其余一律静态。`--dur-2`（180ms）保留为未使用令牌（悬停 / 展开 / tooltip 备用），不主动铺开。

降级：`@media (prefers-reduced-motion: reduce)` 把四档时长全部归零，只保留颜色与显隐变化。

---

## 4. 图标来源

- **唯一来源**：`crates/app/ui/icons.svg`（本地 Lucide sprite，ISC 许可）。
- 用法：`<svg class="icon" aria-hidden="true"><use href="icons.svg#i-alert-triangle"></use></svg>`。
- 线宽统一 `1.5`，颜色继承 `currentColor`，尺寸两档 16 / 20 px（走 `--icon-size-*`）。
- **禁止** emoji 当图标、禁止在业务代码里另写 SVG 路径、禁止引 CDN 图标库（院内无外网）。
- 已收录 27 枚：状态（`alert-triangle` / `unlink` / `circle-check` / `circle-x` / `circle-alert` / `circle-slash`）、机构与来源（`hospital` / `file-text` / `inbox` / `database` / `plug`）、动作（`refresh-cw` / `search` / `download` / `send` / `pencil` / `check` / `x` / `chevron-right` / `panel-right` / `list-checks` / `scroll-text` / `bell` / `timer` / `clock` / `shield-check` / `loader-circle`）。

---

## 5. 生成器初稿 → 基线覆盖（逐条偏离与理由）

生成器（`cf_ui_ref.py --design-system`，query: `dense clinical operations table triage console`）给出的是通用「临床蓝 + 健康绿」风格，与基线冲突处一律以基线为准：

| 令牌 | 生成器初稿 | 基线值（本项目采用） | 偏离理由 |
|------|-----------|----------------------|----------|
| `--color-background` | `#F0F9FF` | `#F7F8F8` | 基线页面底不用带蓝倾向的浅色；长时间盯屏以中性灰更省眼 |
| `--color-foreground` | `#0C4A6E` | `#1A1F24` | 基线主文字不用纯黑也不用深蓝；深蓝正文在 13px 下偏糊 |
| `--color-border` | `#BAE6FD` | `#E3E7EA` | 蓝边会让密集表格出现横向条纹，干扰数据 |
| `--color-muted-foreground` | `#475569` | `#5B6670` | 基线次要文字值 |
| `--color-primary` | `#0284C7` | `#175CD3` | 主色只用于主按钮/选中态/关键数据，需要与信息色拉开 |
| `--color-destructive` | `#DC2626` | `#B42318` | 基线 danger 值；纯饱和红被基线明令禁止 |
| 语义 warning / success / info | 缺 | `#B54708` / `#067647` / `#175CD3` | 生成器只给了 accent，缺四色中的三色，按基线补齐 |
| `--font-heading` / `--font-body` | `Outfit` / `Work Sans` | 中文系统字体栈 | 院内网通常出不去，联网 webfont 会导致界面掉字体；且 Outfit/Work Sans 无中文字形 |
| 字号阶梯 | 无 | `--text-2xs … --text-3xl` | 基线 §二 阶梯 8 档，基数 14 |
| 间距 | `--space-xs … --space-3xl` | `--space-1 … --space-10`（4 基数） | 基线 §三 以 4 为基数、8 为主格；生成器命名保留为别名指向基线阶梯 |
| 圆角 | 无 | `--radius-xs … --radius-full` | 按钮 6px、卡片 8px（基线 §五） |
| 阴影 | 无 | `--shadow-card / overlay / modal` | 卡片/浮层/模态三级，靠 hairline + 轻阴影分层 |
| 动效时长 | 无 | `--dur-1 … --dur-4` | 基线 §六 四档 120/180/240/320ms |

相对 `uis/UI_BASELINE.md` 本项目自身的偏离（均已在 Phase 2 `docs/ui-stack.md` 记录并批准）：

| 项 | 基线 | 本项目 | 理由 |
|----|------|--------|------|
| 表格行高 | 36 / 32 / 44 px | 主表用 **44 px** | 每行末尾有「看 2 条事件」动作，需要 44px 命中区 |
| 动效使用处 | 未限 | 只用 120 / 240 / 320 三处 | 超过三处即装饰；180ms 留作未使用令牌 |
| 页面结构 | 左侧栏 240px | 主屏为「顶部状态条 + 清单 + 运行摘要」三段 | 一屏一个主角是清单，240px 侧栏留给任务 44 的运行账页 |

---

## 6. 体检与自检

```bash
# UI 体检（禁 emoji 图标、禁裸色值与裸字号、查焦点态与降级、查视觉证据）
python3 ../cf_ui_ref.py --audit .

# 令牌同步自检（真源与两份派生物是否一致）
python3 scripts/sync_tokens.py --check
```

业务代码里的颜色、字号、间距必须全部走 `var(--…)`；允许的裸值只有 `0`、`1px`、`100%`。
