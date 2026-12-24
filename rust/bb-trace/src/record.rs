//! File-level helpers for `record export` and `trace view`: JS-compatible
//! path resolution, `--out` validation, atomic writes and the trace directory
//! layout (`trace.json` + `states/<id>.txt`).

use std::io::Write;
use std::path::{Component, Path, PathBuf};

use crate::js::JsValue;
use crate::v3::{state_files, trace_json};

/// A rejected `--out` value: message, hint and usage text for the CLI error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutError {
    /// Human-readable message.
    pub message: String,
    /// Hint line.
    pub hint: &'static str,
    /// Usage line.
    pub usage: &'static str,
}

const DIR_HINT: &str = "换成已存在目录下的目录路径，或先创建父目录。";
const DIR_USAGE: &str = "--out <dir>";
const FILE_HINT: &str = "换成已存在目录下的可写文件路径，或先创建父目录。";
const FILE_USAGE: &str = "--out <path>";

/// `path.resolve(cwd, input)` with lexical normalization.
pub fn resolve_path(cwd: &Path, input: &str) -> PathBuf {
    let candidate = if input.starts_with("\\\\") || input.starts_with("//") {
        PathBuf::from(input)
    } else if let Some(rest) = input.strip_prefix('\\').or_else(|| input.strip_prefix('/')) {
        // Root-relative on Windows: keep the current drive.
        let mut base = cwd.components();
        let mut root = PathBuf::new();
        if let Some(prefix) = base.next() {
            root.push(prefix.as_os_str());
        }
        root.push(rest);
        root
    } else if is_drive_absolute(input) {
        PathBuf::from(input)
    } else {
        cwd.join(input)
    };
    normalize(&candidate)
}

fn is_drive_absolute(input: &str) -> bool {
    let bytes = input.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                // Never pop above the root/prefix; `pop` returns false there.
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

fn starts_with_separator(text: &str) -> bool {
    text.ends_with('\\') || text.ends_with('/')
}

fn parent_of(path: &Path) -> PathBuf {
    path.parent()
        .map(Path::to_path_buf)
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Validate a trace **directory** target (`record export --out`).
///
/// An existing directory is a valid target (re-export overwrites
/// `trace.json`); an existing file, an empty path, a trailing separator on a
/// missing path, or a missing parent are rejected before any RPC.
pub fn check_trace_out(cwd: &Path, out: Option<&str>) -> Result<PathBuf, OutError> {
    let text = out.unwrap_or("");
    if text.trim().is_empty() {
        return Err(OutError {
            message: "--out 需要非空目录路径".to_string(),
            hint: DIR_HINT,
            usage: DIR_USAGE,
        });
    }
    let target = resolve_path(cwd, text);
    let metadata = std::fs::metadata(&target).ok();
    if let Some(metadata) = &metadata {
        if metadata.is_dir() {
            return Ok(target);
        }
        return Err(OutError {
            message: format!("--out 指向已存在的文件，需要目录路径：{text}"),
            hint: DIR_HINT,
            usage: DIR_USAGE,
        });
    }
    // The directory does not exist yet: the file-target rules apply to the
    // resolved target (so a trailing separator on a new directory is accepted,
    // exactly like path.resolve followed by assertUsableOut).
    check_file_out(cwd, Some(&target.display().to_string()))
}

/// Validate a **file** target (`trace view --out`): `assertUsableOut`.
pub fn check_file_out(cwd: &Path, out: Option<&str>) -> Result<PathBuf, OutError> {
    let text = out.unwrap_or("");
    if text.trim().is_empty() {
        return Err(OutError {
            message: "--out 需要非空路径".to_string(),
            hint: FILE_HINT,
            usage: FILE_USAGE,
        });
    }
    if starts_with_separator(text) {
        return Err(OutError {
            message: format!("--out 不能以目录分隔符结尾：{text}"),
            hint: FILE_HINT,
            usage: FILE_USAGE,
        });
    }
    let target = resolve_path(cwd, text);
    if std::fs::metadata(&target).is_ok_and(|metadata| metadata.is_dir()) {
        return Err(OutError {
            message: format!("--out 指向目录，需要文件路径：{text}"),
            hint: FILE_HINT,
            usage: FILE_USAGE,
        });
    }
    let parent = parent_of(&target);
    if !std::fs::metadata(&parent).is_ok_and(|metadata| metadata.is_dir()) {
        return Err(OutError {
            message: format!("--out 的父目录不存在或不是目录：{}", parent.display()),
            hint: FILE_HINT,
            usage: FILE_USAGE,
        });
    }
    Ok(target)
}

/// Atomic write: a unique sibling temp file followed by a rename, so a failed
/// write never leaves a truncated target.
pub fn write_file_atomic(file: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = file.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let file_name = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("out");
    let parent = file.parent().filter(|value| !value.as_os_str().is_empty());
    let suffix = format!(
        ".tmp-{}-{:08x}",
        std::process::id(),
        (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.subsec_nanos())
            .unwrap_or(0))
    );
    let temp = match parent {
        Some(parent) => parent.join(format!(".{file_name}{suffix}")),
        None => PathBuf::from(format!(".{file_name}{suffix}")),
    };
    let write_result = (|| -> std::io::Result<()> {
        let mut handle = std::fs::File::create(&temp)?;
        handle.write_all(content.as_bytes())?;
        handle.sync_all().ok();
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp, file) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

/// `record export` human-readable line.
pub fn export_text(result: &JsValue) -> String {
    format!(
        "已导出录制：{}（Trace v{}：{} 步，{} 个状态）",
        result
            .get("tracePath")
            .map(crate::js::js_string)
            .unwrap_or_default(),
        result
            .get("traceVersion")
            .map(crate::js::js_string)
            .unwrap_or_default(),
        result
            .get("steps")
            .map(crate::js::js_string)
            .unwrap_or_default(),
        result
            .get("states")
            .map(crate::js::js_string)
            .unwrap_or_default()
    )
}

/// Write a Trace v3 directory: `states/<id>.txt` for each state, then
/// `trace.json` (pretty JSON plus a trailing newline). Existing files in an
/// existing directory are overwritten; stale files are left alone, matching
/// the JavaScript exporter.
pub fn write_trace_dir(trace: &JsValue, out_dir: &Path) -> std::io::Result<()> {
    let states_dir = out_dir.join("states");
    std::fs::create_dir_all(&states_dir)?;
    for (id, body) in state_files(trace) {
        write_file_atomic(&states_dir.join(format!("{id}.txt")), &body)?;
    }
    write_file_atomic(&out_dir.join("trace.json"), &trace_json(trace))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_normalizes_relative_segments() {
        let cwd = Path::new("D:\\work");
        assert_eq!(
            resolve_path(cwd, "trace/../out"),
            Path::new("D:\\work").join("out")
        );
        let second = if cfg!(windows) {
            PathBuf::from("D:\\x\\y")
        } else {
            PathBuf::from("D:/x/y")
        };
        assert_eq!(resolve_path(cwd, "D:/x/./y"), second);
    }

    #[test]
    fn trace_out_rejects_existing_file_and_missing_parent() {
        let dir = std::env::temp_dir().join(format!("bb-trace-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("file.txt");
        std::fs::write(&file, "x").unwrap();
        let text = file.to_string_lossy().to_string();
        let error = check_trace_out(&dir, Some(&text)).unwrap_err();
        assert_eq!(
            error.message,
            format!("--out 指向已存在的文件，需要目录路径：{text}")
        );
        assert_eq!(error.usage, "--out <dir>");
        let missing = dir.join("nope").join("deep");
        let text = missing.to_string_lossy().to_string();
        let error = check_trace_out(&dir, Some(&text)).unwrap_err();
        assert!(error
            .message
            .starts_with("--out 的父目录不存在或不是目录："));
        assert_eq!(error.usage, "--out <path>");
        assert!(check_trace_out(&dir, Some(&dir.to_string_lossy())).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_out_rejects_directory_and_empty() {
        let dir = std::env::temp_dir().join(format!("bb-trace-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let text = dir.to_string_lossy().to_string();
        let error = check_file_out(&dir, Some(&text)).unwrap_err();
        assert_eq!(
            error.message,
            format!("--out 指向目录，需要文件路径：{text}")
        );
        assert_eq!(error.usage, "--out <path>");
        let error = check_file_out(&dir, Some("")).unwrap_err();
        assert_eq!(error.message, "--out 需要非空路径");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
