#!/usr/bin/env python3
"""从项目根 `tokens.css` 同步两份派生物。

真源只有一个：`tokens.css`（项目根）。派生两份：

1. `crates/app/ui/tokens.css` —— 供 Tauri WebView 加载（运行期只暴露 frontendDist 目录）。
   `crates/app/build.rs` 在 cargo 构建时也会做同样的同步，纯 Rust 环境无需本脚本。
2. `design-system/default/tokens.json` —— 机器可读镜像（W3C DTCG 风格 `$value` / `$type`）。

用法：

    python3 scripts/sync_tokens.py          # 同步并打印结果
    python3 scripts/sync_tokens.py --check  # 只校验是否已同步（不一致则退出码 1）

幂等：内容一致时不写文件，避免无谓的文件时间戳变动。
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "tokens.css"
CSS_TARGET = ROOT / "crates" / "app" / "ui" / "tokens.css"
JSON_TARGET = ROOT / "design-system" / "default" / "tokens.json"

# 注释先剥掉，声明就能跨行取值（字体栈就是折行写的）。
COMMENT_RE = re.compile(r"/\*.*?\*/", re.DOTALL)
# 一条声明：`--x: 值;`。值里不含分号，所以到第一个分号为止。
DECL_RE = re.compile(r"(--[a-z0-9-]+)\s*:\s*([^;]+);", re.IGNORECASE | re.DOTALL)


def parse_tokens(css_text: str) -> dict[str, str]:
    """取**顶层** `:root` 块里的自定义属性声明。

    两条容易踩的坑，这里都堵住：

    1. `@media (prefers-reduced-motion: reduce)` 里也有一份 `:root`，那是动效时长的
       **覆盖值**（0ms），不是令牌定义（120ms）；只认顶层 `:root`，否则镜像里 120ms 会变 0ms。
    2. 声明值可以折行（中文系统字体栈就是），按行解析会把 `--font-sans` 整条漏掉；
       这里按块解析，值到分号为止。
    """
    text = COMMENT_RE.sub(" ", css_text)
    tokens: dict[str, str] = {}
    depth = 0
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == "{":
            selector = text[text.rfind("}", 0, i) + 1 : i].strip()
            if depth == 0 and selector.replace(" ", "").startswith(":root"):
                close_depth = 1
                j = i + 1
                while j < n and close_depth > 0:
                    if text[j] == "{":
                        close_depth += 1
                    elif text[j] == "}":
                        close_depth -= 1
                    j += 1
                block = text[i + 1 : j - 1]
                for m in DECL_RE.finditer(block):
                    tokens[m.group(1)] = m.group(2).strip()
                return tokens
            depth += 1
        elif ch == "}":
            depth -= 1
        i += 1
    return tokens


def to_dtcg(tokens: dict[str, str]) -> dict:
    """把 CSS 声明转成 DTCG 风格的 JSON；引用 var() 的值标 type: reference。"""
    out: dict[str, dict] = {}
    for name, value in tokens.items():
        if value.startswith("var("):
            typ = "reference"
        elif value.startswith("#") and len(value) in (4, 7):
            typ = "color"
        elif value.endswith("ms"):
            typ = "duration"
        elif re.fullmatch(r"-?\d+(\.\d+)?(px|rem)", value):
            typ = "dimension"
        elif re.fullmatch(r"-?\d+(\.\d+)?", value):
            typ = "number"
        else:
            typ = "other"
        out[name] = {"$value": value, "$type": typ}
    return out


def write_if_changed(path: Path, content: str, check_only: bool) -> str:
    """返回 '一致' / '已更新' / '待更新'。"""
    if path.exists() and path.read_text(encoding="utf-8") == content:
        return "一致"
    if check_only:
        return "待更新"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    return "已更新"


def main() -> int:
    check_only = "--check" in sys.argv
    if not SOURCE.is_file():
        print(f"错误：找不到真源 {SOURCE}", file=sys.stderr)
        return 2

    css = SOURCE.read_text(encoding="utf-8")
    tokens = parse_tokens(css)
    if len(tokens) < 40:
        print(f"错误：只解析出 {len(tokens)} 个令牌，令牌文件可能格式异常", file=sys.stderr)
        return 2

    json_text = json.dumps(to_dtcg(tokens), ensure_ascii=False, indent=2) + "\n"

    ok_css = write_if_changed(CSS_TARGET, css, check_only)
    ok_json = write_if_changed(JSON_TARGET, json_text, check_only)

    if check_only and (ok_css != "一致" or ok_json != "一致"):
        print("派生物与真源不一致，请运行 python3 scripts/sync_tokens.py")
        return 1

    print(f"真源：tokens.css（{len(tokens)} 个令牌）")
    print(f"副本：crates/app/ui/tokens.css {ok_css}")
    print(f"镜像：design-system/default/tokens.json {ok_json}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
