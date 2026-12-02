# SBOM 摘要

> 由 `node tools/sbom.mjs` 生成；完整清单见 `cargo.sbom.cdx.json`。

| 项 | 值 |
| --- | --- |
| Cargo.lock sha256 | `48ee108757c786b6c0ff04e9b2ee31583abaf52ec4534bec6f6939153fac88e3` |
| Rust 包总数 | 55（工作区 12 + 第三方 43） |
| Node 直接依赖声明 | 4 条 |
| CycloneDX 组件数 | 59 |

## 第三方 Rust 依赖（全部为传递依赖，来自 crates.io）

- bb 0.1.0
- cc 1.12.0
- cfg-if 1.0.5
- find-msvc-tools 0.1.16
- fs2 0.4.3
- getrandom 0.2.17
- itoa 1.0.19
- libc 0.2.191
- memchr 2.8.3
- once_cell 1.21.4
- proc-macro2 1.0.107
- quote 1.0.47
- ring 0.17.14
- rustls 0.23.46
- rustls-pki-types 1.16.0
- rustls-webpki 0.103.17
- serde 1.0.229
- serde_core 1.0.229
- serde_derive 1.0.229
- serde_json 1.0.154
- shlex 2.0.1
- subtle 2.6.1
- syn 3.0.10
- thiserror 2.0.21
- thiserror-impl 2.0.21
- unicode-ident 1.0.27
- untrusted 0.9.0
- wasi 0.11.1+wasi-snapshot-preview1
- winapi 0.3.9
- winapi-i686-pc-windows-gnu 0.4.0
- winapi-x86_64-pc-windows-gnu 0.4.0
- windows_aarch64_gnullvm 0.52.6
- windows_aarch64_msvc 0.52.6
- windows_i686_gnu 0.52.6
- windows_i686_gnullvm 0.52.6
- windows_i686_msvc 0.52.6
- windows_x86_64_gnu 0.52.6
- windows_x86_64_gnullvm 0.52.6
- windows_x86_64_msvc 0.52.6
- windows-sys 0.52.0
- windows-targets 0.52.6
- zeroize 1.9.2
- zmij 1.0.23

## 工作区 crate

- bb-audit 0.1.0
- bb-browser 0.1.0
- bb-cli 0.1.0
- bb-client 0.1.0
- bb-daemon 0.1.0
- bb-ipc 0.1.0
- bb-mcp 0.1.0
- bb-remote 0.1.0
- bb-schema 0.1.0
- bb-security 0.1.0
- bb-transfer 0.1.0
- bb-update 0.1.0

## 已知限制（如实声明）

1. **许可证字段未填**：Cargo.lock 不含许可证信息，要填需要解析每个 crate 的 Cargo.toml（或接入 `cargo metadata`）。
   目前许可证审计由 `deny.toml` 的 allowlist 在 CI 侧兜底。
2. **npm 侧只有声明范围**：完整解析树需要读 `pnpm-lock.yaml`，本轮未做。
3. **不是可复现构建证明**：SBOM 只说明依赖，不说明"同源码产出同二进制"。
