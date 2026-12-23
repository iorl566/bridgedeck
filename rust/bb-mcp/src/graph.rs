//! MCP 资源关系图谱（`mcp/resource-graph.mjs` 的纯 Rust 移植）。
//!
//! 行集合 → 资源节点 + session/template 虚拟节点 + 五类边；稳定指纹用 SHA-256；
//! resources/list 的 `_meta.graph` / `graphDiff` 与 subscribe 回执的 `related` 都从这里派生。

use serde_json::{json, Map, Value};

use crate::index::resource_kind_of;
use crate::sha256;

/// 会话级动态资源种类。
pub const SESSION_SCOPED_KINDS: [&str; 3] = ["observation", "evidence", "journal"];

/// latest 别名（顺序与现有实现一致）。
pub const LATEST_ALIASES: [(&str, &str); 3] = [
    ("observation", "bridge://observation/latest"),
    ("evidence", "bridge://debug/evidence/latest"),
    ("journal", "bridge://debug/journal/latest"),
];

/// 技能主文档。
pub const SKILL_MAIN_URI: &str = "bridge://skill/SKILL.md";

/// 模板声明（顺序与 resources/templates 一致）。
pub const GRAPH_TEMPLATES: [(&str, &str, &str); 4] = [
    (
        "bridge://skill/references/{name}",
        "name",
        "skill-reference",
    ),
    ("bridge://observation/{session}", "session", "observation"),
    ("bridge://debug/evidence/{session}", "session", "evidence"),
    ("bridge://debug/journal/{session}", "session", "journal"),
];

/// 一个图节点。
#[derive(Debug, Clone, PartialEq)]
pub struct GraphNode {
    /// 节点 id（资源节点 = 去查询串 URI；虚拟节点 = `session:` / `template:` 前缀）。
    pub id: String,
    /// 节点种类。
    pub kind: String,
    /// 是否虚拟节点。
    pub virtual_node: bool,
    /// 资源 uri（虚拟节点为 None）。
    pub uri: Option<String>,
    /// 行 name。
    pub name: Option<String>,
    /// 行 title。
    pub title: Option<String>,
    /// 行 mimeType。
    pub mime_type: Option<String>,
    /// 是否动态资源。
    pub dynamic: bool,
    /// 是否 latest 别名。
    pub alias: bool,
    /// 所属会话。
    pub session: Option<String>,
    /// 实例对应模板。
    pub template: Option<String>,
    /// 技能参考名。
    pub reference: Option<String>,
    /// 行优先级。
    pub priority: Option<f64>,
}

/// 一条有向边。
#[derive(Debug, Clone, PartialEq)]
pub struct GraphEdge {
    /// 起点。
    pub from: String,
    /// 终点。
    pub to: String,
    /// 边类型。
    pub edge_type: String,
    /// 权重。
    pub weight: u32,
}

/// 关系图。
#[derive(Debug, Clone, Default)]
pub struct ResourceGraph {
    /// 节点（插入顺序）。
    pub nodes: Vec<GraphNode>,
    /// 边（去重后的插入顺序）。
    pub edges: Vec<GraphEdge>,
    /// 模板声明（uriTemplate 字符串）。
    pub templates: Vec<String>,
    /// 已知会话（按字典序）。
    pub sessions: Vec<String>,
    /// 重复行（被忽略的重复节点 id）。
    pub duplicates: Vec<String>,
    /// 未知种类节点 id。
    pub unknown: Vec<String>,
    /// 图指纹（sha256）。
    pub fingerprint: String,
}

impl ResourceGraph {
    /// 按 id 取节点。
    pub fn node(&self, id: &str) -> Option<&GraphNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    fn has_node(&self, id: &str) -> bool {
        self.nodes.iter().any(|node| node.id == id)
    }
}

struct Parsed {
    base_uri: String,
    kind: &'static str,
    alias: bool,
    session: Option<String>,
    template: Option<String>,
    reference: Option<String>,
}

fn template_for(kind: &str) -> Option<&'static str> {
    GRAPH_TEMPLATES
        .iter()
        .find(|(_, _, template_kind)| *template_kind == kind)
        .map(|(uri, _, _)| *uri)
}

fn parse_graph_uri(uri: &str) -> Parsed {
    let base_uri = uri.split('?').next().unwrap_or("").to_string();
    let rest = base_uri.strip_prefix("bridge://").unwrap_or("");
    let segments: Vec<&str> = rest.split('/').filter(|item| !item.is_empty()).collect();
    let kind = resource_kind_of(&base_uri);
    let mut session = None;
    let mut alias = false;
    let mut template = None;
    let mut reference = None;
    if kind == "observation" {
        let key = segments.get(1).copied().unwrap_or("");
        if key == "latest" {
            alias = true;
        } else if !key.is_empty() {
            session = Some(key.to_string());
            template = template_for(kind).map(str::to_string);
        }
    } else if kind == "evidence" || kind == "journal" {
        let key = segments.get(2).copied().unwrap_or("");
        if key == "latest" {
            alias = true;
        } else if !key.is_empty() {
            session = Some(key.to_string());
            template = template_for(kind).map(str::to_string);
        }
    } else if kind == "skill-reference" {
        let reference_name = segments.get(2).copied().unwrap_or("");
        reference = if reference_name.is_empty() {
            None
        } else {
            Some(reference_name.to_string())
        };
        template = template_for(kind).map(str::to_string);
    }
    Parsed {
        base_uri,
        kind,
        alias,
        session,
        template,
        reference,
    }
}

fn node_of_row(row: &Value) -> GraphNode {
    let uri = row.get("uri").and_then(Value::as_str).unwrap_or("");
    let parsed = parse_graph_uri(uri);
    let string_field = |name: &str| row.get(name).and_then(Value::as_str).map(str::to_string);
    let priority = row
        .get("annotations")
        .and_then(|annotations| annotations.get("priority"))
        .and_then(Value::as_f64);
    GraphNode {
        id: parsed.base_uri.clone(),
        kind: parsed.kind.to_string(),
        virtual_node: false,
        uri: Some(parsed.base_uri),
        name: string_field("name"),
        title: string_field("title"),
        mime_type: string_field("mimeType"),
        dynamic: SESSION_SCOPED_KINDS.contains(&parsed.kind),
        alias: parsed.alias,
        session: parsed.session,
        template: parsed.template,
        reference: parsed.reference,
        priority,
    }
}

fn virtual_node(id: &str, kind: &str) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        kind: kind.to_string(),
        virtual_node: true,
        uri: None,
        name: None,
        title: None,
        mime_type: None,
        dynamic: false,
        alias: false,
        session: None,
        template: None,
        reference: None,
        priority: None,
    }
}

/// 由 resources/list 的行构建关系图（`buildResourceGraph`）。
pub fn build(rows: &[Value]) -> ResourceGraph {
    let mut graph = ResourceGraph::default();
    for (uri, _, _) in GRAPH_TEMPLATES {
        graph.templates.push(uri.to_string());
    }
    for row in rows {
        let uri = row.get("uri").and_then(Value::as_str).unwrap_or("");
        if uri.trim().is_empty() {
            continue;
        }
        let node = node_of_row(row);
        if graph.has_node(&node.id) {
            graph.duplicates.push(node.id.clone());
            continue;
        }
        graph.nodes.push(node);
    }
    for (uri, _, _) in GRAPH_TEMPLATES {
        let id = format!("template:{uri}");
        if !graph.has_node(&id) {
            let mut node = virtual_node(&id, "template");
            node.template = Some(uri.to_string());
            node.title = Some(uri.to_string());
            graph.nodes.push(node);
        }
    }
    // 模板实例边 + 会话归属边。
    let snapshot: Vec<GraphNode> = graph.nodes.clone();
    for node in snapshot {
        if node.virtual_node {
            continue;
        }
        if let (Some(template), false) = (&node.template, node.alias) {
            graph.add_edge(
                &node.id,
                &format!("template:{template}"),
                "template-instance",
                1,
            );
        }
        if let Some(session) = &node.session {
            let session_id = format!("session:{session}");
            if !graph.has_node(&session_id) {
                let mut virtual_session = virtual_node(&session_id, "session");
                virtual_session.session = Some(session.clone());
                virtual_session.title = Some(format!("会话 {session}"));
                graph.nodes.push(virtual_session);
            }
            graph.add_edge(&node.id, &session_id, "session-scope", 1);
        }
    }
    // 同会话兄弟边。
    let mut by_session: Vec<(String, Vec<String>)> = Vec::new();
    for node in &graph.nodes {
        let Some(session) = &node.session else {
            continue;
        };
        if !SESSION_SCOPED_KINDS.contains(&node.kind.as_str()) {
            continue;
        }
        match by_session.iter_mut().find(|(name, _)| name == session) {
            Some((_, list)) => list.push(node.id.clone()),
            None => by_session.push((session.clone(), vec![node.id.clone()])),
        }
    }
    for (_, list) in &by_session {
        for i in 0..list.len() {
            for j in (i + 1)..list.len() {
                graph.add_edge(&list[i], &list[j], "session-sibling", 2);
                graph.add_edge(&list[j], &list[i], "session-sibling", 2);
            }
        }
    }
    // latest 影子边。
    for (kind, alias_uri) in LATEST_ALIASES {
        if !graph.has_node(alias_uri) {
            continue;
        }
        let targets: Vec<String> = graph
            .nodes
            .iter()
            .filter(|node| {
                !node.virtual_node && !node.alias && node.kind == kind && node.session.is_some()
            })
            .map(|node| node.id.clone())
            .collect();
        for target in targets {
            graph.add_edge(alias_uri, &target, "latest-shadow", 1);
        }
    }
    // 技能参考 → 主文档。
    if graph.has_node(SKILL_MAIN_URI) {
        let references: Vec<String> = graph
            .nodes
            .iter()
            .filter(|node| node.kind == "skill-reference")
            .map(|node| node.id.clone())
            .collect();
        for reference in references {
            graph.add_edge(&reference, SKILL_MAIN_URI, "skill-parent", 1);
        }
    }
    graph.unknown = graph
        .nodes
        .iter()
        .filter(|node| !node.virtual_node && node.kind == "unknown")
        .map(|node| node.id.clone())
        .collect();
    let mut sessions: Vec<String> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == "session")
        .filter_map(|node| node.session.clone())
        .collect();
    sessions.sort();
    graph.sessions = sessions;
    graph.fingerprint = fingerprint(&graph.nodes, &graph.edges);
    graph
}

impl ResourceGraph {
    fn add_edge(&mut self, from: &str, to: &str, edge_type: &str, weight: u32) -> bool {
        if !self.has_node(from) || !self.has_node(to) {
            return false;
        }
        let key = format!("{from}\u{0}{to}\u{0}{edge_type}");
        if self
            .edges
            .iter()
            .any(|edge| format!("{}\u{0}{}\u{0}{}", edge.from, edge.to, edge.edge_type) == key)
        {
            return false;
        }
        self.edges.push(GraphEdge {
            from: from.to_string(),
            to: to.to_string(),
            edge_type: edge_type.to_string(),
            weight,
        });
        true
    }
}

/// 图的稳定指纹（`graphFingerprint`）：排序后的节点 id + 排序后的边三元组。
pub fn fingerprint(nodes: &[GraphNode], edges: &[GraphEdge]) -> String {
    let mut node_ids: Vec<&str> = nodes.iter().map(|node| node.id.as_str()).collect();
    node_ids.sort_unstable();
    let mut triples: Vec<String> = edges
        .iter()
        .map(|edge| format!("{}|{}|{}", edge.from, edge.edge_type, edge.to))
        .collect();
    triples.sort();
    let mut text = String::from("nodes\n");
    text.push_str(&node_ids.join("\n"));
    text.push_str("\nedges\n");
    text.push_str(&triples.join("\n"));
    sha256::hex_digest(text.as_bytes())
}

/// 直接邻居（`neighbors`；按边插入顺序；同一条边双向只取一次）。
pub fn neighbors<'a>(
    graph: &'a ResourceGraph,
    id: &str,
    types: Option<&[&str]>,
    limit: usize,
) -> Vec<(&'a GraphNode, &'a GraphEdge, &'static str)> {
    if graph.node(id).is_none() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for edge in &graph.edges {
        if let Some(allowed) = types {
            if !allowed.contains(&edge.edge_type.as_str()) {
                continue;
            }
        }
        let other_id = if edge.from == id {
            Some((edge.to.as_str(), "out"))
        } else if edge.to == id {
            Some((edge.from.as_str(), "in"))
        } else {
            None
        };
        let Some((other_id, direction)) = other_id else {
            continue;
        };
        let Some(other) = graph.node(other_id) else {
            continue;
        };
        out.push((other, edge, direction));
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// 邻居 URI 列表（只返回资源节点，不含虚拟节点；用于订阅建议）。
pub fn related_uris(
    graph: &ResourceGraph,
    uri: &str,
    depth: usize,
    types: Option<&[&str]>,
) -> Vec<(String, String, usize, String)> {
    let start = uri.split('?').next().unwrap_or("").to_string();
    if graph.node(&start).is_none() {
        return Vec::new();
    }
    let max_depth = depth.clamp(1, 4);
    let mut seen = std::collections::BTreeSet::new();
    seen.insert(start.clone());
    let mut found: Vec<(String, String, usize, String)> = Vec::new();
    let mut frontier = vec![start];
    for level in 0..max_depth {
        let mut next = Vec::new();
        for id in &frontier {
            for (other, edge, _) in neighbors(graph, id, types, 512) {
                if seen.contains(&other.id) {
                    continue;
                }
                seen.insert(other.id.clone());
                if !other.virtual_node {
                    if let Some(other_uri) = &other.uri {
                        found.push((
                            other_uri.clone(),
                            other.kind.clone(),
                            level + 1,
                            edge.edge_type.clone(),
                        ));
                    }
                }
                next.push(other.id.clone());
                if found.len() >= 32 {
                    return found;
                }
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    found
}

fn connected_components(graph: &ResourceGraph) -> usize {
    if graph.nodes.is_empty() {
        return 0;
    }
    let mut parent: Vec<usize> = (0..graph.nodes.len()).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let index_of = |id: &str| graph.nodes.iter().position(|node| node.id == id);
    for edge in &graph.edges {
        if let (Some(a), Some(b)) = (index_of(&edge.from), index_of(&edge.to)) {
            let ra = find(&mut parent, a);
            let rb = find(&mut parent, b);
            if ra != rb {
                parent[rb] = ra;
            }
        }
    }
    let mut roots = std::collections::BTreeSet::new();
    for index in 0..graph.nodes.len() {
        roots.insert(find(&mut parent, index));
    }
    roots.len()
}

/// 图谱摘要（`summarizeGraph`）。
pub fn summarize(graph: &ResourceGraph) -> Value {
    let mut by_kind = Map::new();
    let mut by_edge = Map::new();
    let mut dynamic = 0usize;
    let mut virtual_nodes = 0usize;
    let mut degree: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for node in &graph.nodes {
        let count = by_kind.get(&node.kind).and_then(Value::as_u64).unwrap_or(0);
        by_kind.insert(node.kind.clone(), Value::from(count + 1));
        if node.virtual_node {
            virtual_nodes += 1;
        } else if node.dynamic {
            dynamic += 1;
        }
    }
    for edge in &graph.edges {
        let count = by_edge
            .get(&edge.edge_type)
            .and_then(Value::as_u64)
            .unwrap_or(0);
        by_edge.insert(edge.edge_type.clone(), Value::from(count + 1));
        *degree.entry(edge.from.as_str()).or_insert(0) += 1;
        *degree.entry(edge.to.as_str()).or_insert(0) += 1;
    }
    let mut orphans: Vec<String> = graph
        .nodes
        .iter()
        .filter(|node| {
            !node.virtual_node && degree.get(node.id.as_str()).copied().unwrap_or(0) == 0
        })
        .map(|node| node.id.clone())
        .collect();
    orphans.sort();
    json!({
        "nodes": graph.nodes.len(),
        "edges": graph.edges.len(),
        "sessions": graph.sessions.len(),
        "templates": graph.templates.len(),
        "byKind": Value::Object(by_kind),
        "byEdge": Value::Object(by_edge),
        "dynamic": dynamic,
        "staticNodes": graph.nodes.len() - virtual_nodes - dynamic,
        "virtualNodes": virtual_nodes,
        "components": connected_components(graph),
        "orphans": orphans,
        "unknown": graph.unknown,
        "duplicates": graph.duplicates,
        "fingerprint": graph.fingerprint,
    })
}

fn node_field(node: &GraphNode, field: &str) -> Value {
    match field {
        "kind" => json!(node.kind),
        "dynamic" => json!(node.dynamic),
        "alias" => json!(node.alias),
        "session" => json!(node.session),
        "template" => json!(node.template),
        "mimeType" => json!(node.mime_type),
        "priority" => json!(node.priority),
        _ => Value::Null,
    }
}

/// 两张图的差量（`diffResourceGraphs`）。
pub fn diff(before: Option<&ResourceGraph>, after: &ResourceGraph) -> Value {
    let (nodes_added, nodes_removed, nodes_changed, edges_added, edges_removed, unchanged) =
        match before {
            None => {
                let mut ids: Vec<&str> = after.nodes.iter().map(|node| node.id.as_str()).collect();
                ids.sort_unstable();
                let nodes_added: Vec<String> = ids.into_iter().map(str::to_string).collect();
                (
                    nodes_added,
                    Vec::new(),
                    Vec::new(),
                    after.edges.len(),
                    0usize,
                    after.nodes.is_empty() && after.edges.is_empty(),
                )
            }
            Some(previous) => {
                let mut nodes_added: Vec<String> = Vec::new();
                let mut nodes_removed: Vec<String> = Vec::new();
                let mut nodes_changed: Vec<Value> = Vec::new();
                let mut next_ids: Vec<&str> =
                    after.nodes.iter().map(|node| node.id.as_str()).collect();
                next_ids.sort_unstable();
                for id in next_ids {
                    match previous.node(id) {
                        None => nodes_added.push(id.to_string()),
                        Some(old_node) => {
                            let new_node = after.node(id).expect("node exists");
                            let mut changes = Map::new();
                            for field in [
                                "kind", "dynamic", "alias", "session", "template", "mimeType",
                                "priority",
                            ] {
                                let old_value = node_field(old_node, field);
                                let new_value = node_field(new_node, field);
                                if old_value != new_value {
                                    changes.insert(
                                        field.to_string(),
                                        json!({"from": old_value, "to": new_value}),
                                    );
                                }
                            }
                            if !changes.is_empty() {
                                nodes_changed
                                    .push(json!({"id": id, "changes": Value::Object(changes)}));
                            }
                        }
                    }
                }
                let mut previous_ids: Vec<&str> =
                    previous.nodes.iter().map(|node| node.id.as_str()).collect();
                previous_ids.sort_unstable();
                for id in previous_ids {
                    if after.node(id).is_none() {
                        nodes_removed.push(id.to_string());
                    }
                }
                let edge_key = |edge: &GraphEdge| {
                    format!("{}\u{0}{}\u{0}{}", edge.from, edge.edge_type, edge.to)
                };
                let previous_edges: std::collections::BTreeSet<String> =
                    previous.edges.iter().map(edge_key).collect();
                let next_edges: std::collections::BTreeSet<String> =
                    after.edges.iter().map(edge_key).collect();
                let edges_added = next_edges.difference(&previous_edges).count();
                let edges_removed = previous_edges.difference(&next_edges).count();
                let unchanged = nodes_added.is_empty()
                    && nodes_removed.is_empty()
                    && nodes_changed.is_empty()
                    && edges_added == 0
                    && edges_removed == 0;
                (
                    nodes_added,
                    nodes_removed,
                    nodes_changed,
                    edges_added,
                    edges_removed,
                    unchanged,
                )
            }
        };
    json!({
        "nodesAdded": nodes_added,
        "nodesRemoved": nodes_removed,
        "nodesChanged": nodes_changed,
        "edgesAdded": edges_added,
        "edgesRemoved": edges_removed,
        "unchanged": unchanged,
        "before": before.map(|graph| graph.fingerprint.clone()),
        "after": after.fingerprint,
        "fingerprintChanged": before.map(|graph| graph.fingerprint != after.fingerprint).unwrap_or(true),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(uri: &str) -> Value {
        json!({"uri": uri, "name": uri, "title": uri, "mimeType": "application/json", "annotations": {"priority": 0.9}})
    }

    #[test]
    fn builds_expected_nodes_edges_for_fresh_rows() {
        let rows = vec![
            row("bridge://skill/SKILL.md"),
            row("bridge://update/state"),
            row("bridge://protocol/summary"),
            row("bridge://observation/latest"),
            row("bridge://debug/evidence/latest"),
            row("bridge://debug/journal/latest"),
        ];
        let graph = build(&rows);
        let summary = summarize(&graph);
        assert_eq!(summary["nodes"], 10);
        assert_eq!(summary["templates"], 4);
        assert_eq!(summary["byKind"]["template"], 4);
        assert_eq!(summary["byKind"]["skill-main"], 1);
        assert_eq!(summary["dynamic"], 3);
        assert_eq!(summary["staticNodes"], 3);
        assert_eq!(summary["virtualNodes"], 4);
        assert_eq!(summary["components"], 10);
        assert_eq!(summary["fingerprint"].as_str().unwrap().len(), 64);
        let orphans = summary["orphans"].as_array().unwrap();
        assert_eq!(orphans.len(), 6);
        assert_eq!(summary["orphans"][0], "bridge://debug/evidence/latest");
        let first = diff(None, &graph);
        assert_eq!(first["nodesAdded"].as_array().unwrap().len(), 10);
        assert_eq!(first["edgesAdded"], 0);
        assert_eq!(first["unchanged"], false);
        let again = diff(Some(&graph), &graph);
        assert_eq!(again["unchanged"], true);
        assert_eq!(again["fingerprintChanged"], false);
    }

    #[test]
    fn session_graph_has_scope_sibling_and_shadow_edges() {
        let rows = vec![
            row("bridge://skill/SKILL.md"),
            row("bridge://observation/latest"),
            row("bridge://observation/s1"),
            row("bridge://debug/journal/s1"),
        ];
        let graph = build(&rows);
        let summary = summarize(&graph);
        assert_eq!(summary["byEdge"]["session-scope"], 2);
        assert_eq!(summary["byEdge"]["session-sibling"], 2);
        assert_eq!(summary["byEdge"]["latest-shadow"], 1);
        assert_eq!(summary["byEdge"]["template-instance"], 2);
        assert_eq!(summary["sessions"], 1);
        let related = related_uris(&graph, "bridge://observation/latest", 1, None);
        let uris: Vec<&str> = related.iter().map(|(uri, _, _, _)| uri.as_str()).collect();
        assert_eq!(uris, vec!["bridge://observation/s1"], "{uris:?}");
    }

    #[test]
    fn duplicate_rows_are_reported() {
        let rows = vec![
            row("bridge://skill/SKILL.md"),
            row("bridge://skill/SKILL.md"),
        ];
        let graph = build(&rows);
        assert_eq!(
            graph.duplicates,
            vec!["bridge://skill/SKILL.md".to_string()]
        );
        assert_eq!(graph.nodes.len(), 1 + 4); // 1 行节点 + 4 模板节点
    }
}
