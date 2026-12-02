//! 命令行与状态目录解析（Phase 3 / P3.2）。
//!
//! 支持参数：`--port <n>`（`0` 表示由系统分配随机端口）、`--foreground`、`-h/--help`。
//! 未传 `--port` 时使用 `0`（随机端口）：**绝不**回落到 Node daemon 的
//! 52900..52909 默认段（红线，见 [`crate::FORBIDDEN_NODE_DEFAULT_PORT`]）。
//!
//! 状态目录：**只认 `BB_HOME_RS`**；未设置时默认 `<repo>/.tmp/rs-home`（仓库内，
//! 随 `.gitignore` 忽略），绝不读 `BB_HOME`。同时拒绝把 `%USERPROFILE%\.browser-bridge`
//! 当成本 daemon 的状态目录（即使调用方显式传入）。

use std::path::{Path, PathBuf};

/// 未设置 `BB_HOME_RS` 时的默认状态目录（相对仓库根）。
pub const DEFAULT_HOME_RELATIVE: &str = ".tmp/rs-home";

/// `--port` 缺失/非法时的提示（0 为随机端口的测试/开发用法）。
const PORT_HINT: &str = "--port 需要 0-65535 的整数（0 = 系统分配随机端口）";

/// 解析后的运行参数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunArgs {
    /// 监听端口；0 表示随机端口。
    pub port: u16,
    /// `--foreground`：前台运行（本切片日志始终写 stderr）。
    pub foreground: bool,
}

/// 参数解析结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliAction {
    Run(RunArgs),
    Help,
}

/// 命令行错误。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CliError {
    #[error("未知参数：{0}")]
    UnknownArgument(String),
    #[error("--port 缺少取值；{PORT_HINT}")]
    MissingPortValue,
    #[error("{PORT_HINT}，收到：{0}")]
    InvalidPort(String),
    #[error("拒绝使用真实用户状态目录 {0}（红线：绝不写 %USERPROFILE%\\.browser-bridge）")]
    ForbiddenHome(String),
}

fn parse_port(value: &str) -> Result<u16, CliError> {
    value
        .trim()
        .parse::<u16>()
        .map_err(|_| CliError::InvalidPort(value.to_string()))
}

/// 解析 argv（不含程序名）。
pub fn parse_args(argv: impl IntoIterator<Item = String>) -> Result<CliAction, CliError> {
    let mut port: Option<u16> = None;
    let mut foreground = false;
    let mut iter = argv.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--foreground" => foreground = true,
            "-h" | "--help" => return Ok(CliAction::Help),
            "--port" => {
                let value = iter.next().ok_or(CliError::MissingPortValue)?;
                port = Some(parse_port(&value)?);
            }
            other => {
                if let Some(rest) = other.strip_prefix("--port=") {
                    port = Some(parse_port(rest)?);
                } else {
                    return Err(CliError::UnknownArgument(other.to_string()));
                }
            }
        }
    }
    Ok(CliAction::Run(RunArgs {
        port: port.unwrap_or(0),
        foreground,
    }))
}

/// 状态目录来源（用于 stderr 说明）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeSource {
    Env,
    Default,
}

/// 状态目录解析结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeResolution {
    pub home: PathBuf,
    pub source: HomeSource,
    /// 写 stderr 的说明（绝不包含 token）。
    pub note: String,
}

/// 判定 `path` 是否等于 `<user_profile>/.browser-bridge`（大小写/分隔符不敏感）。
pub fn is_forbidden_home(path: &Path, user_profile: Option<&Path>) -> bool {
    let Some(profile) = user_profile else {
        return false;
    };
    same_path(path, &profile.join(".browser-bridge"))
}

fn same_path(left: &Path, right: &Path) -> bool {
    let normalize = |path: &Path| {
        path.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    normalize(left) == normalize(right)
}

/// 纯解析函数（便于单测不碰真实环境）：`BB_HOME_RS` 优先，否则仓库内默认目录。
pub fn home_from_parts(
    bb_home_rs: Option<&str>,
    current_dir: Option<&Path>,
    manifest_dir: &Path,
    user_profile: Option<&Path>,
) -> Result<HomeResolution, CliError> {
    let resolved = match bb_home_rs.map(str::trim).filter(|text| !text.is_empty()) {
        Some(raw) => {
            let path = PathBuf::from(raw);
            let path = if path.is_absolute() {
                path
            } else {
                current_dir.map(|dir| dir.join(&path)).unwrap_or(path)
            };
            HomeResolution {
                home: path,
                source: HomeSource::Env,
                note: format!("BB_HOME_RS={}", raw),
            }
        }
        None => {
            let repo_root = Path::new(manifest_dir)
                .ancestors()
                .nth(2)
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(manifest_dir));
            let home = repo_root.join(DEFAULT_HOME_RELATIVE);
            HomeResolution {
                home: home.clone(),
                source: HomeSource::Default,
                note: format!(
                    "BB_HOME_RS 未设置，使用默认仓库内目录 {}（本 daemon 只认 BB_HOME_RS，不读 BB_HOME）",
                    home.display()
                ),
            }
        }
    };
    if is_forbidden_home(&resolved.home, user_profile) {
        return Err(CliError::ForbiddenHome(resolved.home.display().to_string()));
    }
    Ok(resolved)
}

fn user_profile() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// 从真实环境解析状态目录（red line：只读 `BB_HOME_RS`）。
pub fn resolve_home() -> Result<HomeResolution, CliError> {
    let bb_home_rs =
        std::env::var_os("BB_HOME_RS").map(|value| value.to_string_lossy().into_owned());
    let current_dir = std::env::current_dir().ok();
    let profile = user_profile();
    home_from_parts(
        bb_home_rs.as_deref(),
        current_dir.as_deref(),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        profile.as_deref(),
    )
}

/// `--help` 文本。
pub fn help_text() -> String {
    format!(
        "bb-daemon（Rust 影子 daemon，Phase 3 首个切片）

用法：
  bb-daemon [--port <n>] [--foreground]

说明：
  --port      监听端口（0 = 系统分配随机端口；未传时用 0）
  --foreground 前台运行（日志写 stderr；token 不打印）
  状态目录    BB_HOME_RS（只认该变量；未设置时默认 <repo>/{DEFAULT_HOME_RELATIVE}）
  红线        不监听 52900..52909（Node 默认端口段）、不读 BB_HOME、
              不写 %USERPROFILE%\\.browser-bridge、不接扩展连接
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn manifest() -> &'static Path {
        Path::new("C:/repo/crates/bb-daemon")
    }

    fn profile() -> PathBuf {
        PathBuf::from("C:\\Users\\example")
    }

    #[test]
    fn parses_default_port_as_ephemeral_and_never_52900() {
        let action = parse_args(argv(&["--foreground"])).expect("应解析成功");
        assert_eq!(
            action,
            CliAction::Run(RunArgs {
                port: 0,
                foreground: true
            })
        );
        assert_ne!(0, crate::FORBIDDEN_NODE_DEFAULT_PORT);
    }

    #[test]
    fn parses_port_forms_and_foreground() {
        assert_eq!(
            parse_args(argv(&["--port", "45678"])).expect("解析"),
            CliAction::Run(RunArgs {
                port: 45_678,
                foreground: false
            })
        );
        assert_eq!(
            parse_args(argv(&["--port=45679", "--foreground"])).expect("解析"),
            CliAction::Run(RunArgs {
                port: 45_679,
                foreground: true
            })
        );
        assert_eq!(
            parse_args(argv(&["--port", "0"])).expect("解析"),
            CliAction::Run(RunArgs {
                port: 0,
                foreground: false
            })
        );
    }

    #[test]
    fn help_flags_win() {
        assert_eq!(parse_args(argv(&["-h"])).expect("解析"), CliAction::Help);
        assert_eq!(
            parse_args(argv(&["--help", "--port", "1"])).expect("解析"),
            CliAction::Help
        );
    }

    #[test]
    fn rejects_missing_invalid_and_unknown_arguments() {
        assert_eq!(
            parse_args(argv(&["--port"])).expect_err("缺值"),
            CliError::MissingPortValue
        );
        assert_eq!(
            parse_args(argv(&["--port", "abc"])).expect_err("非法"),
            CliError::InvalidPort("abc".to_string())
        );
        assert_eq!(
            parse_args(argv(&["--port", "70000"])).expect_err("越界"),
            CliError::InvalidPort("70000".to_string())
        );
        assert_eq!(
            parse_args(argv(&["--stop"])).expect_err("未知参数"),
            CliError::UnknownArgument("--stop".to_string())
        );
    }

    #[test]
    fn env_home_wins_and_relative_path_resolves_against_cwd() {
        let cwd = Path::new("C:/work");
        let resolved = home_from_parts(
            Some("relative-home"),
            Some(cwd),
            manifest(),
            Some(&profile()),
        )
        .expect("应解析");
        assert_eq!(resolved.source, HomeSource::Env);
        assert_eq!(resolved.home, PathBuf::from("C:/work/relative-home"));
        assert!(resolved.note.contains("BB_HOME_RS"));
        assert!(!resolved.note.contains("BB_HOME="));
    }

    #[test]
    fn absolute_env_home_is_kept() {
        let resolved = home_from_parts(
            Some("C:\\tmp\\rs-home-x"),
            None,
            manifest(),
            Some(&profile()),
        )
        .expect("应解析");
        assert_eq!(resolved.home, PathBuf::from("C:\\tmp\\rs-home-x"));
    }

    #[test]
    fn blank_env_home_falls_back_to_repo_default() {
        let resolved = home_from_parts(
            Some("   "),
            Some(Path::new("C:/work")),
            manifest(),
            Some(&profile()),
        )
        .expect("应解析");
        assert_eq!(resolved.source, HomeSource::Default);
        // 默认 home 基于 manifest 里的项目根（测试用 C:/repo）；比较时统一分隔符，
        // 否则 Windows 反斜杠与 Linux/macOS 正斜杠会得到不同字面量。
        assert_eq!(
            resolved.home.to_string_lossy().replace('\\', "/"),
            "C:/repo/.tmp/rs-home"
        );
        assert!(resolved.note.contains("只认 BB_HOME_RS"));
    }

    #[test]
    fn real_user_home_is_refused_even_when_explicit() {
        let real = profile().join(".browser-bridge");
        let error = home_from_parts(
            Some(real.to_string_lossy().as_ref()),
            None,
            manifest(),
            Some(&profile()),
        )
        .expect_err("必须拒绝真实用户目录");
        assert!(matches!(error, CliError::ForbiddenHome(_)));
    }

    #[test]
    fn forbidden_home_check_is_case_and_separator_insensitive() {
        let profile = profile();
        assert!(is_forbidden_home(
            Path::new("c:/users/EXAMPLE/.browser-bridge/"),
            Some(&profile)
        ));
        assert!(!is_forbidden_home(
            Path::new("C:/tmp/.browser-bridge"),
            Some(&profile)
        ));
        assert!(!is_forbidden_home(
            Path::new("C:/Users/example"),
            Some(&profile)
        ));
        assert!(!is_forbidden_home(Path::new("C:/any"), None));
    }

    #[test]
    fn node_default_port_range_is_forbidden() {
        for port in [52_900_u16, 52_901, 52_905, 52_909] {
            assert!(crate::is_forbidden_node_port(port), "{port}");
        }
        for port in [0_u16, 1, 52_899, 52_910, 65_535] {
            assert!(!crate::is_forbidden_node_port(port), "{port}");
        }
    }

    #[test]
    fn help_text_documents_red_lines_and_home() {
        let text = help_text();
        assert!(text.contains("BB_HOME_RS"));
        assert!(text.contains("不读 BB_HOME"));
        assert!(text.contains("52900"));
        assert!(text.contains(".browser-bridge"));
    }
}
