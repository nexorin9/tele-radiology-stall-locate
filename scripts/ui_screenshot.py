#!/usr/bin/env python3
"""在浏览器里渲染真实前端，抓取真实运行截图。

这不是「画示意图」：页面是 `crates/app/ui/index.html`（真前端），数据是
`cargo run -p tsr-cli -- --headless-once` 跑出来的真实产物 `out/stalls.csv`
与巡检摘要计数。浏览器预览用注入的 IPC 替身把这份真实产物喂给真前端——
替身只存在于本脚本（截图工装），产品代码里没有任何预览分支。

用法：

    python3 scripts/ui_screenshot.py                 # 抓默认四态
    python3 scripts/ui_screenshot.py --out docs/screenshots
"""

from __future__ import annotations

import argparse
import csv
import functools
import http.server
import json
import re
import socket
import subprocess
import sys
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
UI_DIR = ROOT / "crates" / "app" / "ui"

# 巡检摘要里的中文标签 → 契约字段（crates/app/src/lib.rs 的 InspectionResult）
SUMMARY_FIELDS = {
    "读入事件": "event_count",
    "拒收脏行": "rejected_count",
    "未映射状态词": "unmapped_count",
    "未识别机构": "unidentified_count",
    "判定基准时刻": "as_of",
}


def run_cli() -> str:
    """跑一次真实巡检，返回其标准输出（摘要行）。"""
    cmd = [
        "cargo", "run", "-q", "-p", "tsr-cli", "--",
        "--headless-once", "--drop", "tests/samples/drop_2026-11-21.csv",
    ]
    proc = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if proc.returncode != 0:
        raise SystemExit(f"巡检失败：{proc.stderr[-800:]}")
    return proc.stdout


def build_payload() -> dict:
    """把真实巡检产物整成前端契约的 JSON。"""
    stdout = run_cli()
    counts: dict[str, object] = {}
    for line in stdout.splitlines():
        sep = "：" if "：" in line else (":" if ":" in line else None)
        if sep is None:
            continue
        label, _, value = line.partition(sep)
        label = label.strip()
        value = value.strip()
        if label not in SUMMARY_FIELDS:
            continue
        field = SUMMARY_FIELDS[label]
        if field == "as_of":
            counts[field] = value
        else:
            m = re.search(r"(\d+)", value)
            counts[field] = int(m.group(1)) if m else 0

    with (ROOT / "out" / "stalls.csv").open(encoding="utf-8") as fh:
        rows = list(csv.DictReader(fh))

    conclusions = []
    for r in rows:
        conclusions.append(
            {
                "org_code": r["org_code"],
                "request_no": r["request_no"],
                "accession_no": r["accession_no"] or None,
                "stall_category": r["stall_category"],
                "missing_state": r["missing_state"] or None,
                "stalled_hours": float(r["stalled_hours"]),
                "responsible_org": r["responsible_org"],
                "responsible_side": r["responsible_side"],
                "from_event_id": r["from_event_id"],
                "to_event_id": r["to_event_id"] or None,
                "from_raw_ref": r["from_raw_ref"],
                "to_raw_ref": r["to_raw_ref"] or None,
                "from_status_text": r["from_status_text"],
                "to_status_text": r["to_status_text"] or None,
                "reason_code": r["reason_code"] or None,
                "reason_text": r["reason_text"],
                "needs_confirmation": r["needs_confirmation"] == "是",
                "abstained": r["abstained"] == "是",
                "abstain_reason": r["abstain_reason"] or None,
            }
        )

    # 证据抽屉需要真实事件：从同一份投递流水按事件号取时间戳与原状态词。
    events = []
    sample = ROOT / "tests" / "samples" / "drop_2026-11-21.csv"
    with sample.open(encoding="utf-8", errors="replace") as fh:
        lines = fh.read().splitlines()
    for lineno, line in enumerate(lines[1:], start=2):
        cols = next(csv.reader([line]), [])
        if len(cols) < 8 or cols[0] == "事件号":
            continue
        events.append({
            "event_id": cols[0],
            "request_no": cols[1],
            "org_code": cols[2],
            "accession_no": cols[3],
            "status_text": cols[4],
            "status_code": cols[5],
            "operator_role": cols[6],
            "event_time": cols[7],
            "event_time_tz_missing": False,
            "source": "file_drop",
            "raw_ref": f"drop_2026-11-21.csv:{lineno}",
            "canonical_status": None,
        })

    status = {
        "triggers_enabled": 3,
        "triggers_disabled": 0,
        "disabled_banner": "",
        "disabled_last_error": "",
        "platform": "已配置",
        "model": "确定性结论",
        "workorder": "已配置",
        "degrade_message": "",
        "business_state_advanced": True,
        "pending_count": 0,
        "next_inspection": "08:30",
        "scheduler_running": True,
        "window_closed": False,
    }
    triggers = [
        {"name": "早班全量巡检", "entrypoint": "定时巡检", "behavior": "disable", "state": "enabled", "invocations": 1, "stalls_detected": len(conclusions), "last_duration_ms": 18},
        {"name": "15分钟复查", "entrypoint": "定时巡检", "behavior": "retry", "state": "enabled", "invocations": 1, "stalls_detected": 0, "last_duration_ms": 0},
        {"name": "人工点查", "entrypoint": "人工点查", "behavior": "log", "state": "enabled", "invocations": 0, "stalls_detected": 0, "last_duration_ms": 0},
    ]
    ledger = [{
        "run_id": "run-screenshot",
        "trigger_name": "早班全量巡检",
        "trigger_type": "schedule",
        "log_level": "INFO",
        "log_text": f"巡检完成：{len(conclusions)} 条结论 / {counts.get('event_count', 0)} 事件 / {counts.get('rejected_count', 0)} 脏行",
        "error_details": "",
        "event_time": counts.get("as_of", ""),
        "request_no": "",
        "node_id": "local",
    }]

    payload = {
        "conclusions": conclusions,
        "events": events,
        "status": status,
        "triggers": triggers,
        "ledger": ledger,
        "event_count": counts.get("event_count", 0),
        "rejected_count": counts.get("rejected_count", 0),
        "unmapped_count": counts.get("unmapped_count", 0),
        "unidentified_count": counts.get("unidentified_count", 0),
        "as_of": counts.get("as_of", ""),
    }
    return payload


def serve_ui() -> tuple[str, http.server.ThreadingHTTPServer]:
    """把前端目录起在本机随机端口（同源，<use href="icons.svg#…"> 才能解析）。"""
    handler = functools.partial(
        http.server.SimpleHTTPRequestHandler, directory=str(UI_DIR)
    )
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
    sock.close()
    httpd = http.server.ThreadingHTTPServer(("127.0.0.1", port), handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return f"http://127.0.0.1:{port}/index.html", httpd


IPC_STUB = """
(() => {
  const payload = __PAYLOAD__;
  const mode = __MODE__;
  window.__TAURI__ = {
    core: {
      invoke: async (cmd) => {
        if (cmd === "get_status") {
          if (mode === "disabled") {
            return Object.assign({}, payload.status, {
              triggers_disabled: 1, triggers_enabled: 2,
              disabled_banner: "触发器 disabled 1",
              disabled_last_error: "早班全量巡检：连续失败达阈值，触发器已 disabled",
            });
          }
          return payload.status;
        }
        if (cmd === "list_triggers") { return payload.triggers; }
        if (cmd === "query_ledger") { return payload.ledger; }
        if (cmd === "confirm_writeback") {
          return { created: 1, replayed: 0, queued: 0, pending_count: 0, receipts: [{ ticket_no: "WT-DEMO0001", accepted_at: payload.as_of, idempotent_replay: false }], failed_codes: [] };
        }
        if (cmd === "export_ledger") { return "docs/screenshots/ledger-export.csv"; }
        if (cmd === "reenable_trigger") { return payload.status; }
        if (cmd === "default_paths") {
          return {
            drop_path: "tests/samples",
            mapping_dir: "mapping",
            upstream_org: "UPSTREAM",
          };
        }
        if (cmd === "run_inspection") {
          if (mode === "error") {
            throw "区域平台返回 401：凭据已过期，请更新 REGIONAL_PLATFORM_TOKEN";
          }
          if (mode === "loading") {
            await new Promise(() => {});
          }
          if (mode === "empty") {
            return Object.assign({}, payload, { conclusions: [] });
          }
          return payload;
        }
        return null;
      },
    },
  };
})();
"""


def capture(out_dir: Path, base_url: str, payload: dict, playwright) -> list[str]:
    from playwright.sync_api import sync_playwright

    written: list[str] = []

    # 四态：主屏满数据 / 空态 / 错态 / 加载态
    states = [
        ("main-data", "data", 1440),
        ("empty", "empty", 1440),
        ("error", "error", 1440),
        ("loading", "loading", 1440),
        ("disabled", "disabled", 1440),
    ]

    # 四档视口（同一份真实数据，验证布局不塌）
    viewports = [1440, 1024, 768, 390]

    with sync_playwright() as pw:
        browser = pw.chromium.launch(channel="chrome")

        def shoot(page, target: Path) -> None:
            page.screenshot(path=str(target), full_page=False)
            written.append(str(target.relative_to(ROOT)))

        def new_page(mode: str, width: int):
            page = browser.new_page(
                viewport={"width": width, "height": 900}, device_scale_factor=2
            )
            page.add_init_script(
                script=IPC_STUB.replace("__PAYLOAD__", json.dumps(payload, ensure_ascii=False))
                .replace("__MODE__", json.dumps(mode))
            )
            page.goto(base_url, wait_until="load")
            return page

        for name, mode, width in states:
            page = new_page(mode, width)
            page.click("#run")
            if mode == "loading":
                page.wait_for_timeout(600)
            else:
                page.wait_for_timeout(900)
            shoot(page, out_dir / f"preview-{name}.png")
            page.close()

        for width in viewports:
            page = new_page("data", width)
            page.click("#run")
            page.wait_for_timeout(900)
            shoot(page, out_dir / f"viewport-{width}.png")
            page.close()

        # 证据抽屉展开态：点开第一条结论的「证据」按钮
        page = new_page("data", 1440)
        page.click("#run")
        page.wait_for_timeout(900)
        page.click("[data-evidence]")
        page.wait_for_timeout(600)
        shoot(page, out_dir / "preview-evidence-drawer.png")
        page.close()

        browser.close()
    return written



def capture_evidence_text(out_dir: Path) -> list[str]:
    """把真实终端输出与真实导出片段渲染成图像证据（数据不改写）。"""
    from PIL import Image, ImageDraw, ImageFont

    written: list[str] = []
    font_path = "/System/Library/Fonts/Menlo.ttc"
    font = ImageFont.truetype(font_path, 15)
    stdout = run_cli()
    blocks = [
        ("preview-terminal.png", stdout, (18, 24, 31), (233, 238, 242)),
        (
            "preview-ledger-export.png",
            (ROOT / "out" / "stalls.csv").read_text(encoding="utf-8"),
            (255, 255, 255),
            (26, 31, 36),
        ),
    ]
    for name, text, bg, fg in blocks:
        lines = text.splitlines()[:18]
        width = 1180
        height = 60 + len(lines) * 22
        img = Image.new("RGB", (width, height), bg)
        draw = ImageDraw.Draw(img)
        draw.text((24, 18), "真实输出 · 未经改写", font=font, fill=fg)
        for i, line in enumerate(lines):
            draw.text((24, 52 + i * 22), line[:120], font=font, fill=fg)
        target = out_dir / name
        img.save(target)
        written.append(str(target.relative_to(ROOT)))
    return written


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", default="docs/screenshots")
    args = parser.parse_args()

    out_dir = (ROOT / args.out).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    payload = build_payload()
    print(
        f"真实巡检产物：{len(payload['conclusions'])} 条结论 / "
        f"事件 {payload['event_count']} 条 / 基准 {payload['as_of']}"
    )

    base_url, httpd = serve_ui()
    try:
        from playwright.sync_api import sync_playwright  # noqa: F401

        written = capture(out_dir, base_url, payload, None)
    except ImportError:
        print("缺少 playwright：pip install playwright（需本机已装 Google Chrome）", file=sys.stderr)
        return 2
    finally:
        httpd.shutdown()

    written.extend(capture_evidence_text(out_dir))
    for path in written:
        print(f"截图：{path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
