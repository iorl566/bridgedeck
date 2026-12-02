//! daemon 单实例锁。
//!
//! `~/.browser-bridge/<home>/daemon.lock` 上取进程级独占文件锁：
//! - 进程退出时内核自动释放，崩溃残留文件不会阻塞下次启动；
//! - 自动拉起竞态下，后到的 daemon 拿不到锁会安静退出，不覆盖赢家的 `daemon.json`；
//! - 升级 handover 时用 `BB_HANDOVER_WAIT_MS` 在预算内重试，等旧 daemon 释放锁。

use fs2::FileExt;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 持有的锁；Drop 时解锁并关闭文件（文件本身保留，锁由内核释放）。
pub struct DaemonLock {
    file: File,
    path: PathBuf,
}

impl DaemonLock {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for DaemonLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

fn open_lock(path: &Path) -> std::io::Result<File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    #[cfg(unix)]
    {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

fn try_lock(file: &File) -> std::io::Result<()> {
    file.try_lock_exclusive()
}

/// 尝试获取单实例锁；`wait_ms > 0` 时在预算内重试（升级 handover 用）。
/// 返回 `Ok(None)` 表示预算内始终被别的 daemon 持有。
pub fn acquire_wait(home: &Path, wait_ms: u64) -> std::io::Result<Option<DaemonLock>> {
    let path = home.join("daemon.lock");
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    loop {
        let file = open_lock(&path)?;
        match try_lock(&file) {
            Ok(()) => {
                return Ok(Some(DaemonLock { file, path }));
            }
            Err(error) if is_contended(&error) => {
                if wait_ms > 0 && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    }
}

/// 是否"已被其他进程持有"（Windows 是 ERROR_LOCK_VIOLATION=33，Unix 是 EWOULDBLOCK）。
fn is_contended(error: &std::io::Error) -> bool {
    let contended = fs2::lock_contended_error();
    error.raw_os_error() == contended.raw_os_error()
        || error.kind() == contended.kind()
        || matches!(
            error.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::PermissionDenied
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!(
            "bb-lock-{tag}-{}-{}",
            std::process::id(),
            crate::random::random_token_hex()
        ));
        std::fs::create_dir_all(&home).expect("home");
        home
    }

    // 说明：Windows 的 LockFileEx 语义是"进程级"的，同一进程内二次加锁不会被判冲突，
    // 所以单进程单测只能验证"能拿到锁、文件落盘、释放后仍可再拿"；跨进程互斥由
    // daemon_cli 集成测试（第二个 daemon 同 home 启动应退出）覆盖。
    #[test]
    fn lock_file_is_created_and_reacquirable() {
        let home = temp_home("basic");
        let first = acquire_wait(&home, 0).expect("first").expect("acquired");
        assert!(first.path().exists(), "daemon.lock 应落盘");
        let path = first.path().to_path_buf();
        drop(first);
        let second = acquire_wait(&home, 0).expect("second").expect("reacquired");
        assert_eq!(second.path(), path);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn wait_budget_returns_none_when_unavailable() {
        let home = temp_home("wait");
        let lock = acquire_wait(&home, 0).expect("acquire").expect("acquired");
        assert!(
            acquire_wait(&home, 0).expect("second call").is_none(),
            "锁被持有时预算 0 应返回 None"
        );
        drop(lock);
        assert!(
            acquire_wait(&home, 0).expect("third call").is_some(),
            "释放后可重新获取"
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}
