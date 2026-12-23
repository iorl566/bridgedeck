//! 技能文档读取：优先读仓库 `skill/` 目录；目录缺席时回退到编译期嵌入的同一份文档。
//!
//! `skill/references/*.md` 的清单按磁盘实时列出（与现有实现一致）；嵌入副本只作为
//! 单文件部署时的兜底，保证 `bridge://skill/SKILL.md` 与参考文档仍可读。

use std::path::Path;

const EMBEDDED_MAIN: &str = include_str!("../../../skill/SKILL.md");

const EMBEDDED_REFERENCES: [(&str, &str); 14] = [
    (
        "audit.md",
        include_str!("../../../skill/references/audit.md"),
    ),
    (
        "cooperation.md",
        include_str!("../../../skill/references/cooperation.md"),
    ),
    (
        "debugging.md",
        include_str!("../../../skill/references/debugging.md"),
    ),
    (
        "environment.md",
        include_str!("../../../skill/references/environment.md"),
    ),
    (
        "extraction.md",
        include_str!("../../../skill/references/extraction.md"),
    ),
    (
        "files.md",
        include_str!("../../../skill/references/files.md"),
    ),
    (
        "help-and-recovery.md",
        include_str!("../../../skill/references/help-and-recovery.md"),
    ),
    (
        "interaction-details.md",
        include_str!("../../../skill/references/interaction-details.md"),
    ),
    (
        "native-dialogs.md",
        include_str!("../../../skill/references/native-dialogs.md"),
    ),
    (
        "recipes.md",
        include_str!("../../../skill/references/recipes.md"),
    ),
    (
        "screenshots-and-canvas.md",
        include_str!("../../../skill/references/screenshots-and-canvas.md"),
    ),
    (
        "step-and-cache.md",
        include_str!("../../../skill/references/step-and-cache.md"),
    ),
    (
        "tabs-and-profiles.md",
        include_str!("../../../skill/references/tabs-and-profiles.md"),
    ),
    (
        "video.md",
        include_str!("../../../skill/references/video.md"),
    ),
];

/// 技能目录是否可用（`SKILL.md` 存在）。
pub fn available(skill_dir: &Path) -> bool {
    skill_dir.join("SKILL.md").is_file()
}

/// 已安装的技能参考文档（`.md`，按名字排序）；目录缺席时回退嵌入清单。
pub fn references(skill_dir: &Path) -> Vec<String> {
    if available(skill_dir) {
        let mut names: Vec<String> = std::fs::read_dir(skill_dir.join("references"))
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.path().is_file())
                    .filter_map(|entry| entry.file_name().to_string_lossy().into_owned().into())
                    .filter(|name| name.ends_with(".md"))
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default();
        names.sort();
        return names;
    }
    EMBEDDED_REFERENCES
        .iter()
        .map(|(name, _)| name.to_string())
        .collect()
}

/// 读取主文档。
pub fn read_main(skill_dir: &Path) -> Option<String> {
    if available(skill_dir) {
        return std::fs::read_to_string(skill_dir.join("SKILL.md")).ok();
    }
    Some(EMBEDDED_MAIN.to_string())
}

/// 读取参考文档（`relative` 只能是 `references/<name>`）。
pub fn read_relative(skill_dir: &Path, relative: &str) -> Option<String> {
    if available(skill_dir) {
        return std::fs::read_to_string(skill_dir.join(relative)).ok();
    }
    let name = relative.strip_prefix("references/")?;
    EMBEDDED_REFERENCES
        .iter()
        .find(|(embedded, _)| *embedded == name)
        .map(|(_, text)| (*text).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_references_are_sorted_and_readable() {
        let names: Vec<&str> = EMBEDDED_REFERENCES.iter().map(|(name, _)| *name).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted, "嵌入清单需按名字排序");
        assert_eq!(names.len(), 14);
        assert!(EMBEDDED_MAIN.contains("browser-bridge"));
        for (name, text) in EMBEDDED_REFERENCES {
            assert!(!text.is_empty(), "{name} 不应为空");
        }
    }

    #[test]
    fn fallback_works_when_directory_is_missing() {
        let missing = Path::new("this-directory-does-not-exist");
        assert!(!available(missing));
        let refs = references(missing);
        assert_eq!(refs.len(), 14);
        assert!(refs.contains(&"environment.md".to_string()));
        assert!(read_main(missing).is_some());
        assert!(read_relative(missing, "references/environment.md").is_some());
        assert!(read_relative(missing, "references/nope.md").is_none());
    }
}
