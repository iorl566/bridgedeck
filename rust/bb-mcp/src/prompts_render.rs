//! prompt 渲染文本（`mcp/prompts.mjs` 的渲染函数逐行移植）。
//!
//! 渲染结果必须与现有实现逐字节一致；`tests/fixtures/oracle-surface.json` 里的
//! `prompts-get-*` 用例覆盖了必填/可选/枚举分支。

use serde_json::{Map, Value};

const OBSERVE_FIRST: &str = "先调 browser_status 确认 daemon 与浏览器实例，再调 browser_observe（read 级）拿带 @eN ref 的页面结构；导航后旧 ref 全部失效，必须重新 observe。";
const SAFETY: &str = "read 级工具（observe/read/extract/screenshot/network.list 等）可直接调用；destructive 级工具（browser_evaluate/browser_settings/browser_pair/browser_session_stop/browser_tab_close/browser_recipe/browser_update）需要在 tools/call 的 params._meta 传 \"browser-bridge/approval\": \"confirmed\" 才会执行。";
const RESOURCE_HINT: &str = "需要完整技能说明时按需读取 resource bridge://skill/SKILL.md；需要复查最近页面快照时读 bridge://observation/latest；需要调试时间线时读 bridge://debug/journal/latest；参考文档用 bridge://skill/references/{name}；超过单段上限时用 ?limit=<1..65536>&cursor=<字符偏移> 续读（nextCursor 来自上次结果）。";
const PAGING: &str = "分页结果（observe/extract/network.list/network.waterfall/screenshot 等）可能带 truncated/cursor；不要假设一次拿全量，按 nextCursor 续读。";

fn arg<'a>(values: &'a Map<String, Value>, name: &str) -> &'a str {
    values.get(name).and_then(Value::as_str).unwrap_or("")
}

/// 按 prompt 名渲染（未知 prompt 返回空串；调用方已校验）。
pub fn render(name: &str, values: &Map<String, Value>) -> String {
    match name {
        "browser_task_brief" => browser_task_brief(values),
        "debug_investigation" => debug_investigation(values),
        "cooperation_handoff" => cooperation_handoff(values),
        "recipe_from_session" => recipe_from_session(values),
        "page_action_plan" => page_action_plan(values),
        "har_analysis" => har_analysis(values),
        "network_diagnosis" => network_diagnosis(values),
        "longshot_recovery" => longshot_recovery(values),
        "video_verify" => video_verify(values),
        _ => String::new(),
    }
}

fn join(lines: &[String]) -> String {
    lines.join("\n")
}

fn browser_task_brief(values: &Map<String, Value>) -> String {
    let task = arg(values, "task");
    let url = arg(values, "url");
    let constraints = arg(values, "constraints");
    let lines: Vec<String> = vec![
        "# 浏览器任务".to_string(),
        format!("任务：{task}"),
        if !url.is_empty() {
            format!("目标 URL：{url}")
        } else {
            "目标页面：沿用当前活动标签页".to_string()
        },
        if !constraints.is_empty() {
            format!("约束：{constraints}")
        } else {
            "约束：无额外约束".to_string()
        },
        String::new(),
        "执行顺序：".to_string(),
        format!(
            "1. {}{}",
            if !url.is_empty() {
                "调 browser_navigate（mutate 级）到目标 URL；"
            } else {
                ""
            },
            OBSERVE_FIRST
        ),
        "2. 用 @eN ref 执行 browser_click / browser_fill / browser_press（mutate 级）；单个动作失败先 observe 再决定是否重试，不要盲目重放可能提交的动作。".to_string(),
        "3. 需要批量已决定动作时用 browser_plan（首个失败即停，不自动重试）。".to_string(),
        "4. 涉及表单提交/删除/付款等不可逆操作前，先用 browser_brief 汇报并等待人工确认。".to_string(),
        format!("5. {PAGING}"),
        String::new(),
        format!("安全：{SAFETY}"),
        format!("资源：{RESOURCE_HINT}"),
    ];
    join(&lines)
}

fn debug_investigation(values: &Map<String, Value>) -> String {
    let symptom = arg(values, "symptom");
    let target = arg(values, "target");
    join(&[
        "# 调试调查".to_string(),
        format!("现象：{symptom}"),
        if !target.is_empty() {
            format!("相关目标：{target}")
        } else {
            "相关目标：当前页面".to_string()
        },
        String::new(),
        "建议流程：".to_string(),
        "1. browser_debug_start（mutate 级；bodies=true 可采集响应体）→ 复现操作 → browser_debug_stop。".to_string(),
        "2. browser_debug_analyze 看慢请求/错误/重复 URL；browser_network_list 与 browser_network_waterfall 定位 requestId。".to_string(),
        "3. 需要可回放证据时 browser_debug_evidence 落盘证据包，并读取 resource bridge://debug/evidence/latest 复查。".to_string(),
        "4. 网络问题可 browser_debug_har 导出 HAR 1.2，或用 browser_network_replay_har 重放单条请求。".to_string(),
        "5. 时间线问题用 browser_debug_journal（limit 可选）读请求/控制台/操作合并事件，再读 bridge://debug/journal/latest 复查。".to_string(),
        "6. 性能问题先 browser_trace_start → 复现 → browser_trace_stop，再 browser_trace_summary 看热点/长任务。".to_string(),
        String::new(),
        format!("安全：{SAFETY}"),
        format!("资源：{RESOURCE_HINT}"),
    ])
}

fn cooperation_handoff(values: &Map<String, Value>) -> String {
    let reason = arg(values, "reason");
    let session = arg(values, "session");
    join(&[
        "# 协作交接".to_string(),
        format!("原因：{reason}"),
        format!("会话：{}", if session.is_empty() { "当前会话" } else { session }),
        String::new(),
        "流程：".to_string(),
        "1. 用 browser_brief 生成交接简报（URL/标题/待处理对话框/下一步）。".to_string(),
        "2. 调用 browser_cooperate_sync（read 级）签发 context 收据，再 request-help / borrow 相关动作前先确认 authority 未被换代。".to_string(),
        "3. 人工完成后重新 browser_cooperate_sync，再继续动作；旧 observation 收据已失效时重新 observe。".to_string(),
        "4. 不要跨会话操作被租用的标签页（E_TAB_LEASE_HELD / E_CONTROL_NOT_HELD 时先读 browser_status）。".to_string(),
        String::new(),
        format!("安全：{SAFETY}"),
        format!("资源：{RESOURCE_HINT}"),
    ])
}

fn recipe_from_session(values: &Map<String, Value>) -> String {
    let goal = arg(values, "goal");
    let session = arg(values, "session");
    join(&[
        "# 配方草稿".to_string(),
        format!("目标：{goal}"),
        format!("来源会话：{}", if session.is_empty() { "当前会话" } else { session }),
        String::new(),
        "流程：".to_string(),
        "1. 用 browser_record_start（mutate 级）记录人工操作，完成后 browser_record_stop 并 browser_record_list 复查。".to_string(),
        "2. 用 browser_recipe action=draft/save 生成草稿；human gate 与参数用 params 传入，不要写死敏感值。".to_string(),
        "3. 回放前先 approve（destructive 级，需要 _meta 审批），再 action=run；失败按 E_DEPENDS_FAILED / E_HUMAN_GATE 恢复。".to_string(),
        "4. 配方里禁止放密码；需要凭据时用人工确认 gate。".to_string(),
        String::new(),
        format!("安全：{SAFETY}"),
        format!("资源：{RESOURCE_HINT}"),
    ])
}

fn page_action_plan(values: &Map<String, Value>) -> String {
    let goal = arg(values, "goal");
    let constraints = arg(values, "constraints");
    join(&[
        "# 页面动作计划".to_string(),
        format!("目标状态：{goal}"),
        if !constraints.is_empty() {
            format!("约束：{constraints}")
        } else {
            "约束：无额外约束".to_string()
        },
        String::new(),
        "要求：".to_string(),
        "1. 先 observe 一次，输出「步骤 → 目标 ref → 期望断言」；每一步必须能映射到具体工具。".to_string(),
        "2. 用 browser_plan 串行执行已决定步骤；首个失败即停，不自动重试，失败后用 observe 复核页面事实。".to_string(),
        "3. 断言用 expect 参数（feature floor 1.9），失败码 E_EXPECT_FAILED。".to_string(),
        "4. 任何 destructive 步骤单独列出来，等人工确认后再执行。".to_string(),
        String::new(),
        format!("安全：{SAFETY}"),
        format!("资源：{RESOURCE_HINT}"),
    ])
}

fn har_analysis(values: &Map<String, Value>) -> String {
    let source = arg(values, "source");
    let focus = arg(values, "focus");
    join(&[
        "# HAR 分析".to_string(),
        format!("来源：{source}"),
        format!(
            "重点：{}",
            if focus.is_empty() {
                "timings（queueing/TTFB/download 三段耗时）"
            } else {
                focus
            }
        ),
        String::new(),
        "流程：".to_string(),
        "1. source=latest 时先用 browser_debug_har 从当前会话导出 HAR 1.2（read 级，写本地文件）；已有文件用 browser_debug_har_import 校验格式并映射可重放入口。".to_string(),
        "2. 用 browser_network_waterfall 看 queueing/TTFB/download 三段耗时；结果是分页的（limit + cursor），跨 frame 的条目单独统计，streaming 未完成（没有 response end）的不要伪造为已完成。".to_string(),
        "3. 失败/4xx/5xx 用 browser_network_list（分页）按 requestId 过滤，再用 browser_debug_analyze 汇总慢请求/错误/重复 URL。".to_string(),
        "4. 需要重放单条请求时 browser_network_replay_har（file + entry/filter；需要 har 特性 floor）。重放会再次发出请求，有副作用时先人工确认。".to_string(),
        "5. 输出：慢请求 Top N（requestId + 三段耗时）、错误码分布、可重放候选、是否值得 browser_debug_archive 落盘；随后读取 bridge://debug/evidence/latest 复查。".to_string(),
        String::new(),
        PAGING.to_string(),
        format!("安全：{SAFETY}"),
        format!("资源：{RESOURCE_HINT}"),
    ])
}

fn network_diagnosis(values: &Map<String, Value>) -> String {
    let symptom = arg(values, "symptom");
    let url = arg(values, "url");
    let layer = arg(values, "layer");
    join(&[
        "# 网络诊断".to_string(),
        format!("现象：{symptom}"),
        format!("目标：{}", if url.is_empty() { "当前页面" } else { url }),
        format!(
            "怀疑层：{}",
            if layer.is_empty() {
                "不预设（先看事实，再收敛到具体层）"
            } else {
                layer
            }
        ),
        String::new(),
        "流程：".to_string(),
        "1. browser_debug_start（mutate 级；bodies=true 才采集响应体）→ 复现 → browser_debug_stop；不要在没有复现的情况下猜结论。".to_string(),
        "2. browser_network_list 拿 requestId/状态码/耗时；browser_network_waterfall 区分排队/TTFB/下载与跨 frame 归属。".to_string(),
        "3. WebSocket 场景看 browser_network_list 的 ws 帧视图（分页）确认帧方向、opcode 与关闭码，不要只看 HTTP 列表。".to_string(),
        "4. 规则类问题（CORS/缓存/重定向）先 browser_rule_list 看当前 DNR 规则，再考虑 browser_rule_add（mutate 级；离线评估与下发同源）。".to_string(),
        "5. 需要可回放证据：browser_debug_har 导出 → 读 bridge://debug/journal/latest 复查时间线 → browser_debug_evidence 落盘。".to_string(),
        "6. 汇报：失败层（dns/tls/http/websocket/cache）、首个失败请求、可重放验证结果、以及是否与页面脚本错误相关（browser_debug_analyze）。".to_string(),
        String::new(),
        PAGING.to_string(),
        format!("安全：{SAFETY}"),
        format!("资源：{RESOURCE_HINT}"),
    ])
}

fn longshot_recovery(values: &Map<String, Value>) -> String {
    let failure = arg(values, "failure");
    let url = arg(values, "url");
    let why = match failure {
        "stale" => "分片过期或被后续滚动重拍覆盖：先确认当前视口与 DPR，再用 staleAttempts 重拍；不要拼接近似重复的分片。",
        "gap" => "中间缺片：先读 manifest 的缺片索引，只补缺失段；仍缺则降级为分段截图并如实报告。",
        "crash" => "浏览器/扩展重启：从 IndexedDB tile 索引恢复；标 recovered 的分片要重新校验像素高度再拼接，无法校验的整页丢弃。",
        "dpi-budget" => "分数 DPR 或超长页预算：分数 DPR 只允许 1–3，>40000px 必须分段；命中像素/内存预算时先降 scale 再重试，不要静默裁剪。",
        _ => "",
    };
    join(&[
        "# 长截图恢复".to_string(),
        format!("失败形态：{failure}"),
        format!("页面：{}", if url.is_empty() { "当前标签页" } else { url }),
        format!("判断：{why}"),
        String::new(),
        "流程：".to_string(),
        "1. browser_status / browser_tabs 确认 daemon、标签页与窗口大小；browser_screenshot 先取一张视口截图确认 DPR 与页面高度。".to_string(),
        "2. browser_longshot_recover（capture.stream 特性 floor，1.9）按失败形态恢复：stale 重拍、gap 补片、crash 从 tile 索引恢复、dpi-budget 降 scale 后分段。".to_string(),
        "3. 恢复后用 browser_screenshot 的 stream/segmented 读回校验总高度与分片连续性；E_CAPTURE_STALE 时重新截图而不是重放旧坐标。".to_string(),
        "4. 仍无法恢复时退回「分段截图 + 明示缺口」，不要把缺片拼成看似完整的长图。".to_string(),
        "5. 结论写入 bridge://debug/journal/latest 复查；需要存档时 browser_debug_archive。".to_string(),
        String::new(),
        format!("安全：{SAFETY}"),
        format!("资源：{RESOURCE_HINT}"),
    ])
}

fn video_verify(values: &Map<String, Value>) -> String {
    let recording = arg(values, "recording");
    let checks = arg(values, "checks");
    join(&[
        "# 视频校验".to_string(),
        format!("录制：{recording}"),
        format!(
            "校验项：{}",
            if checks.is_empty() {
                "all（时长 / 帧完整性 / sidx-faststart）"
            } else {
                checks
            }
        ),
        String::new(),
        "流程：".to_string(),
        "1. browser_video_list 定位录制 id；browser_video_status 看实时状态（recording/paused/finalizing/sealed/recovered/failed），未 seal 时先别校验时长。".to_string(),
        "2. browser_video_info 读 duration/尺寸/分段数/seal 状态；时长与预期对不上时先修分片，不要直接裁剪。".to_string(),
        "3. 不完整或崩溃后的录制用 browser_video_recover 生成修复计划（缺片/截断/校验和不匹配分别列出）；recovered 分片要重新校验时长再合并。".to_string(),
        "4. sidx/faststart 能否流式播放由 video.verify（feature floor video，1.9）判定；不通过时回到 recover 重新 seal，不要手改容器头。".to_string(),
        "5. 需要裁剪/分段/合并时用 browser_video_trim / browser_video_split / browser_video_merge（mutate 级本地工具）；保留原始录制，完成后用 browser_video_info 复核。".to_string(),
        "6. 汇报：总时长、分片数、缺失/恢复片段、能否流式播放、下一步（保留/重录/清理）。".to_string(),
        String::new(),
        format!("安全：{SAFETY}"),
        format!("资源：{RESOURCE_HINT}"),
    ])
}
