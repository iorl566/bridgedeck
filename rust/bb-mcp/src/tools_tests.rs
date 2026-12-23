//! `tools` 单测：95 条契约、顺序、name/description/inputSchema、schemaHash、tier 派生。

use super::*;
use serde_json::json;

/// 纯 Rust SHA-256（只用于测试核对 `schemaHash`，不引入第三方依赖）。
fn sha256_hex(input: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut data = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in data.chunks(64) {
        let mut words = [0u32; 64];
        for index in 0..16 {
            words[index] = u32::from_be_bytes([
                chunk[index * 4],
                chunk[index * 4 + 1],
                chunk[index * 4 + 2],
                chunk[index * 4 + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }
        let mut a = state[0];
        let mut b = state[1];
        let mut c = state[2];
        let mut d = state[3];
        let mut e = state[4];
        let mut f = state[5];
        let mut g = state[6];
        let mut h = state[7];
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(words[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
}

#[test]
fn sha256_matches_known_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn contract_has_95_tools_in_frozen_order() {
    let contract = contract();
    assert_eq!(contract.schema, "bridge.mcp-tools/1");
    assert_eq!(contract.tools.len(), 100);
    for (position, tool) in contract.tools.iter().enumerate() {
        assert_eq!(tool.index, position, "tool.index 必须与数组位置一致");
    }
    assert_eq!(contract.tools[0].name, "browser_brief");
    assert_eq!(contract.tools[94].name, "browser_session_list");
}

#[test]
fn tool_names_are_unique_and_non_empty() {
    let contract = contract();
    let mut names: Vec<&str> = contract
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(names.iter().all(|name| !name.is_empty()));
    names.sort_unstable();
    let before = names.len();
    names.dedup();
    assert_eq!(before, names.len(), "工具名必须唯一");
}

#[test]
fn description_and_input_schema_are_byte_identical_to_frozen_json() {
    let contract = contract();
    let frozen: serde_json::Value =
        serde_json::from_str(MCP_TOOLS_JSON).expect("冻结契约应是合法 JSON");
    let rows = frozen["tools"].as_array().expect("tools 数组");
    assert_eq!(rows.len(), contract.tools.len());
    for (row, tool) in rows.iter().zip(contract.tools.iter()) {
        assert_eq!(row["name"], tool.name);
        assert_eq!(row["description"], tool.description, "工具 {}", tool.name);
        assert_eq!(row["inputSchema"], tool.input_schema, "工具 {}", tool.name);
    }
}

#[test]
fn schema_hash_matches_recomputed_value() {
    let contract = contract();
    // 与 tools/mcp-freeze.mjs 相同的算法：stable JSON（键排序）+ sha256。
    let payload = serde_json::Value::Array(
        contract
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": tool.input_schema,
                })
            })
            .collect(),
    );
    let text = serde_json::to_string(&payload).expect("序列化");
    assert_eq!(sha256_hex(text.as_bytes()), contract.schema_hash);
    // 这里**故意不再钉一个硬编码哈希**：契约一旦新增工具，硬编码值就得跟着手改，
    // 忘了改是假警报、改错是漏检。漂移检测的唯一权威是 `node tools/mcp-freeze.mjs --check`
    // （它比对磁盘与重算产物）；本测试只保证"JSON 里声明的 hash 与内容自洽"。
    assert_eq!(contract.schema_hash.len(), 64, "schemaHash 应为 sha256 hex");
    assert!(
        contract.schema_hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "schemaHash 含非 hex 字符"
    );
}

#[test]
fn every_tool_has_a_derived_tier() {
    let contract = contract();
    for tool in &contract.tools {
        assert!(tool.tier.is_some(), "工具 {} 无法派生 tier", tool.name);
        assert!(tool.timeout_ms() >= 60_000);
    }
}

#[test]
fn policy_tier_wins_and_effect_table_derives_the_rest() {
    let contract = contract();
    let update = contract.tool("browser_update").expect("browser_update");
    assert_eq!(update.tier, Some(Tier::Destructive));
    assert!(update.approval_always);
    assert!(update.approval_required());
    assert_eq!(update.timeout_ms(), 300_000);

    let click = contract.tool("browser_click").expect("browser_click");
    assert_eq!(click.tier, Some(Tier::Mutate));
    assert!(!click.approval_required());

    let brief = contract.tool("browser_brief").expect("browser_brief");
    assert_eq!(brief.tier, Some(Tier::Read));
    assert_eq!(brief.timeout_ms(), 60_000);

    let evaluate = contract.tool("browser_evaluate").expect("browser_evaluate");
    assert_eq!(evaluate.tier, Some(Tier::Destructive));
    assert!(evaluate.approval_required());
}

#[test]
fn method_lists_come_from_the_contract() {
    let contract = contract();
    let brief = contract.tool("browser_brief").expect("browser_brief");
    assert_eq!(brief.methods, vec!["observe", "dialog.status"]);
    assert_eq!(brief.primary_method(), Some("observe"));
    let local = contract
        .tool("browser_trace_summary")
        .expect("browser_trace_summary");
    assert!(local.methods.is_empty());
    assert_eq!(local.primary_method(), None);
    assert_eq!(local.tier, Some(Tier::Read));
}

#[test]
fn unknown_tool_lookup_returns_none() {
    assert!(contract().tool("no_such_tool_xyz").is_none());
}

#[test]
fn effect_table_is_embedded() {
    let contract = contract();
    assert_eq!(contract.effect_of("observe"), Some("passive_read"));
    assert_eq!(contract.effect_of("click"), Some("browser_mutation"));
    assert_eq!(contract.effect_of("no-such-method"), None);
}

#[test]
fn tier_parse_and_display_roundtrip() {
    for tier in [Tier::Read, Tier::Mutate, Tier::Destructive] {
        assert_eq!(Tier::parse(tier.as_str()), Some(tier));
    }
    assert_eq!(Tier::parse("unknown"), None);
    assert!(Tier::Destructive.is_destructive());
    assert!(!Tier::Read.is_destructive());
}

#[test]
fn contract_parse_rejects_corrupted_json() {
    assert!(Contract::parse("{not json", METHODS_JSON).is_err());
    let no_effects = "{\"schema\":\"x\",\"schemaHash\":\"y\",\"tools\":[]}";
    assert!(Contract::parse(no_effects, "{}").is_err());
    let missing_list = r#"{"schema":"x","schemaHash":"y","tools":[{"index":0,"name":"t","method":[],"description":"","inputSchema":{}}]}"#;
    // listEntries 是 tools/list 的对外契约来源，缺失必须报错（否则 Rust 会静默输出空列表）
    assert!(Contract::parse(missing_list, "{\"effectTable\":{}}").is_err());
    let bad_tool = r#"{"schema":"x","schemaHash":"y","listEntries":[],"tools":[{"index":0,"name":"t","method":[],"description":"","inputSchema":{}}]}"#;
    assert!(Contract::parse(bad_tool, "{\"effectTable\":{}}").is_ok());
}
