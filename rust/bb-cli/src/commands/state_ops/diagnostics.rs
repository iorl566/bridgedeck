//! `bridge diagnostics export --output diagnostics.zip`
//! 对齐 外部 main Unreleased：导出脱敏后的 CLI/daemon 检查结果与近期日志；无压缩 ZIP（stored）。
use crate::args::{ArgError, Args};
use serde_json::json;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut n = 0usize;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
};

fn crc32(bytes: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for byte in bytes {
        c = CRC_TABLE[((c ^ u32::from(*byte)) & 0xff) as usize] ^ (c >> 8);
    }
    c ^ 0xffff_ffff
}

fn dos_time() -> (u16, u16) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = (rem / 3600) as u16;
    let minute = ((rem % 3600) / 60) as u16;
    let second = (rem % 60) as u16;
    let (year, month, day) = civil_from_days(days);
    let time = (hour << 11) | (minute << 5) | (second / 2);
    let date = (((year - 1980).max(0) as u16) << 9) | ((month as u16) << 5) | day as u16;
    (time, date)
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

fn make_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let (time, date) = dos_time();
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        let offset = out.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0x0800u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // stored
        out.extend_from_slice(&time.to_le_bytes());
        out.extend_from_slice(&date.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&0x0014u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&time.to_le_bytes());
        central.extend_from_slice(&date.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let central_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn redact_text(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        let sensitive = ["token", "secret", "password", "passwd", "passphrase", "authorization", "jwt", "api_key", "private_key"]
            .iter()
            .any(|word| lower.contains(word));
        if sensitive {
            // 保留键名，值替换；避免日志/诊断包泄露凭据。
            let mut replaced = line.to_string();
            for sep in ['=', ':'] {
                if let Some(index) = replaced.find(sep) {
                    let key = replaced[..index].trim().to_string();
                    replaced = format!("{key}{sep} [REDACTED]");
                    break;
                }
            }
            out.push_str(&replaced);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

fn log_tail(path: &Path, max_bytes: usize) -> Vec<String> {
    let Ok(bytes) = fs::read(path) else { return Vec::new() };
    let start = bytes.len().saturating_sub(max_bytes);
    let text = String::from_utf8_lossy(&bytes[start..]).to_string();
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    if start > 0 && lines.len() > 1 {
        lines.remove(0);
    }
    lines
}

pub fn run(args: &Args) -> Result<i32, ArgError> {
    let sub = args.command_args().first().map(String::as_str).unwrap_or("");
    if sub != "export" {
        return Err(ArgError::with_code(
            "E_ARG_USAGE",
            "用法：bridge diagnostics export --output <diagnostics.zip>",
        ));
    }
    let output = args.flags.text("output").ok_or_else(|| {
        ArgError::with_code("E_ARG_MISSING", "diagnostics export 需要 --output <diagnostics.zip>")
    })?;
    let target: PathBuf = {
        let raw = PathBuf::from(output);
        if raw.is_absolute() {
            raw
        } else {
            std::env::current_dir().unwrap_or_default().join(raw)
        }
    };
    if target.exists() && !args.flags.enabled("overwrite") {
        return Err(ArgError::with_code(
            "E_EXISTS",
            format!("目标文件已存在：{}（加 --overwrite 覆盖）", target.display()),
        ));
    }
    let home = super::home();
    let info = bb_client::discovery::read_daemon_info(&home).ok();
    let log_path = home.join("daemon.log");
    let tail = log_tail(&log_path, 256 * 1024);
    let log_text = redact_text(&tail.join("\n"));
    let generated = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or_default();
    let report = json!({
        "schema": "bridge.diagnostics/1",
        "generatedAtEpoch": generated,
        "cli": "rust",
        "version": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "home": home.display().to_string(),
        "daemon": info.map(|item| json!({"pid": item.pid, "port": item.port, "version": item.version})),
        "logTailLines": tail.len(),
    });
    let entries = vec![
        ("diagnostics.json".to_string(), (report.to_string() + "\n").into_bytes()),
        ("daemon.log".to_string(), (log_text + "\n").into_bytes()),
        (
            "README.txt".to_string(),
            b"BridgeDeck diagnostics bundle\nRedacted: tokens/secrets/passwords/authorization/JWT are replaced with [REDACTED].\nFiles: diagnostics.json, daemon.log.\n".to_vec(),
        ),
    ];
    let zip = make_zip(&entries);
    if let Some(parent) = target.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut file = fs::File::create(&target)
        .map_err(|error| ArgError::with_code("E_IO", format!("写入诊断包失败：{error}")))?;
    file.write_all(&zip)
        .map_err(|error| ArgError::with_code("E_IO", format!("写入诊断包失败：{error}")))?;
    if args.json {
        println!("{}", json!({"ok": true, "result": {"path": target.display().to_string(), "bytes": zip.len(), "files": ["diagnostics.json", "daemon.log", "README.txt"], "redacted": true}}));
    } else if !args.quiet {
        println!("已导出诊断包：{}（{} 字节；已脱敏）", target.display(), zip.len());
    }
    Ok(0)
}
