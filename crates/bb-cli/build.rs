// crates/bb-cli/build.rs —— 把仓库 skill/（SKILL.md + references/*）编译进 bb-cli。
//
// install-skill 需要自包含：二进制不依赖仓库目录。内容以 Rust 原始字符串字面量写入
// $OUT_DIR/skill_embed.rs（不含绝对路径，保证可复现构建）。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, String)>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".git" {
            continue;
        }
        if path.is_dir() {
            walk(&path, base, out);
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let rel = path
            .strip_prefix(base)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        out.push((rel, text));
    }
}

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let skill = manifest.join("..").join("..").join("skill");
    println!("cargo:rerun-if-changed={}", skill.display());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let mut files = Vec::new();
    walk(&skill, &skill, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut code = String::from(
        "// 由 build.rs 生成；源：仓库 skill/\npub static SKILL_FILES: &[(&str, &str)] = &[\n",
    );
    for (rel, content) in files {
        let mut hashes = String::new();
        // 选一个内容里不出现的 # 数量作为原始字符串定界符
        for count in 3..=8 {
            let delim = "#".repeat(count);
            if !content.contains(&format!("\"{delim}")) {
                hashes = delim;
                break;
            }
        }
        if hashes.is_empty() {
            // 极端情况：退回转义字符串
            code.push_str(&format!("    ({:?}, {:?}),\n", rel, content));
            continue;
        }
        code.push_str(&format!(
            "    ({:?}, r{hashes}\"{content}\"{hashes}),\n",
            rel
        ));
    }
    code.push_str("];\n");

    // 产品版本（Node SKILL_VERSION 与 CLI --version 同源：仓库 package.json）
    let package = manifest.join("..").join("..").join("package.json");
    println!("cargo:rerun-if-changed={}", package.display());
    let package_text = fs::read_to_string(&package).unwrap_or_default();
    let version = package_text
        .split("\"version\"")
        .nth(1)
        .and_then(|rest| rest.split('"').nth(1))
        .unwrap_or("0.0.0");
    code.push_str(&format!(
        "\npub const PRODUCT_VERSION: &str = {version:?};\n"
    ));
    fs::write(out_dir.join("skill_embed.rs"), code).unwrap();
}
