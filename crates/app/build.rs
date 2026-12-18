use std::path::PathBuf;

/// 把项目根的 `tokens.css`（唯一真源）同步到前端资源目录 `crates/app/ui/`。
///
/// 为什么要这一步：Tauri 只把 `frontendDist`（本项目为 `ui/`）目录里的文件暴露给
/// WebView，项目根的 `tokens.css` 在运行期不可达。同步副本保证界面加载的是同一份
/// 令牌，且改样式只需改项目根那一份。
///
/// 内容一致时不重写文件，避免 cargo 因文件时间戳变化反复重跑 build.rs。
fn main() {
    println!("cargo:rerun-if-changed=../../tokens.css");

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let source = manifest_dir.join("../../tokens.css");
    let target = manifest_dir.join("ui/tokens.css");

    let Ok(contents) = std::fs::read_to_string(&source) else {
        // 读不到真源就保持现状：宁可沿用上一份副本，也不让构建悄悄产出空样式。
        println!("cargo:warning=未找到 ../../tokens.css，跳过令牌同步");
        return;
    };

    let needs_write = match std::fs::read_to_string(&target) {
        Ok(existing) => existing != contents,
        Err(_) => true,
    };

    if needs_write {
        if let Err(err) = std::fs::write(&target, &contents) {
            println!("cargo:warning=令牌同步失败：{err}");
        } else {
            println!("cargo:rerun-if-changed=ui/tokens.css");
        }
    }

    tauri_build::build()
}
