# 基准与性能回归

性能数字随机器/浏览器/页面变化，仓库不承诺具体毫秒数；这里只保留**可复跑的方法**和回归流程。

## 1. 跑哪些

```powershell
# 热路径预算（读取 tools/perf-baseline.json，按容差比较）
node tools/performance-budget.mjs

# 刷新基线（确认是环境变化后才更新）
node tools/performance-budget.mjs --update

# CLI 自检（404 项，含冷启动/参数/JSON 契约）
node tests/cli/selftest.mjs

# 全量真实浏览器 E2E（222 项）
node tools/e2e.mjs

# 浮层 DOM 自检（不启动完整浏览器）
node tools/overlay-dom-selftest.mjs
```

## 2. 建议的对比口径

- 同一台机器、同一浏览器版本、同一页面 fixture；
- 先 `bridge session stop --all` + 重启 daemon，避免残留会话/调试器影响；
- 连续跑 3 次取中位数，记录 p50/p95；
- 记录 CLI 版本、扩展版本、协议版本（`bridge status --json`）。

## 3. 回归规则

- 性能预算失败先排除环境噪声（后台会话、CPU 占用、杀毒扫描）；
- 确认是回退再更新 `tools/perf-baseline.json`，并在发版说明里写原因；
- CI 的共享 runner 噪声大，性能类断言在 CI 会自动放宽/跳过（见测试内的 `CI` 分支）。

## 4. 已知成本点

- Node 冷启动是固定成本；SEA/快照能省几十 ms，但发布复杂，暂不默认。
- 首次观察（VOM）比纯 CDP DOM 读慢；复用 `--observation`、`--node-scope`、`--fast` 可减少重复工作。
- 超长截图受 CDP 分块与编码限制，优先 `--stream`。
