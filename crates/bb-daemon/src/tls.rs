//! TLS 远程接入（P1）：自签证书（DER）+ rustls/ring。
//!
//! 为什么用 rustls 而不是系统 SChannel：SChannel 需要把私钥导入 Windows 密钥容器，
//! 在沙箱/无交互环境会被拒（实测 `New-SelfSignedCertificate` 与 PFX 导入都报
//! NTE_PERM）。rustls 直接在进程内使用 PEM/DER 证书，无系统状态，沙箱/CI 都能跑。
//!
//! - 证书生成：优先 `openssl`（PATH 或 Windows 常见 Git 安装位置；也可 `BB_OPENSSL` 指定），
//!    失败再退回 PowerShell（需要可写用户证书存储，仅桌面环境可用）。
//! - 文件：`<home>/remote/identity.cert.der`（证书）、`identity.key.der`（PKCS#8 私钥）；
//! - 指纹：证书 DER 的 SHA-256（配对时人工核对，TOFU）。

use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};

pub const REMOTE_DIR: &str = "remote";
pub const CERT_FILE: &str = "identity.cert.der";
pub const KEY_FILE: &str = "identity.key.der";

/// TLS 层错误（如实分类，便于 CLI/状态页给出可操作提示）。
#[derive(Debug)]
pub enum TlsError {
    /// 平台不支持或缺少生成证书的工具（例如无 openssl/PowerShell）。
    Unsupported(String),
    /// 文件系统/进程错误。
    Io(String),
    /// 证书/私钥解析失败。
    Pkcs12(String),
    /// 握手失败。
    Handshake(String),
}

impl std::fmt::Display for TlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(message) => write!(f, "TLS 不可用：{message}"),
            Self::Io(message) => write!(f, "TLS 文件错误：{message}"),
            Self::Pkcs12(message) => write!(f, "TLS 证书解析失败：{message}"),
            Self::Handshake(message) => write!(f, "TLS 握手失败：{message}"),
        }
    }
}

impl std::error::Error for TlsError {}

/// 远程入口身份：证书 DER + 私钥 DER + 证书指纹。
pub struct RemoteIdentity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub fingerprint: String,
    pub cert_path: PathBuf,
    pub key_path: PathBuf,
}

pub fn remote_dir(home: &Path) -> PathBuf {
    home.join(REMOTE_DIR)
}

/// 安装 rustls 默认加密提供者（ring），只装一次。
fn install_provider() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// 查找 openssl 可执行文件（`BB_OPENSSL` → PATH → 平台常见安装位置）。
///
/// Windows 用 `where.exe` + Git 自带 openssl 路径；Linux/macOS 用 `command -v` / `which`
/// 再兜底常见绝对路径（GitHub Actions 的 ubuntu/macos runner 都有 /usr/bin/openssl）。
fn find_openssl() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("BB_OPENSSL") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    #[cfg(windows)]
    {
        if let Ok(output) = Command::new("where.exe").arg("openssl").output() {
            if output.status.success() {
                if let Some(line) = String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                {
                    return Some(PathBuf::from(line));
                }
            }
        }
        let candidates = [
            r"D:\tools\PortableGit\usr\bin\openssl.exe",
            r"C:\Program Files\Git\usr\bin\openssl.exe",
            r"C:\Program Files\Git\mingw64\bin\openssl.exe",
            r"C:\Program Files (x86)\Git\usr\bin\openssl.exe",
        ];
        candidates
            .iter()
            .map(PathBuf::from)
            .find(|path| path.is_file())
    }
    #[cfg(not(windows))]
    {
        if let Ok(output) = Command::new("sh")
            .args(["-c", "command -v openssl"])
            .output()
        {
            if output.status.success() {
                if let Some(line) = String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                {
                    return Some(PathBuf::from(line));
                }
            }
        }
        let candidates = [
            "/usr/bin/openssl",
            "/usr/local/bin/openssl",
            "/opt/homebrew/bin/openssl",
            "/bin/openssl",
        ];
        candidates
            .iter()
            .map(PathBuf::from)
            .find(|path| path.is_file())
    }
}

fn run_openssl(openssl: &Path, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let output = Command::new(openssl)
        .args(args)
        .output()
        .map_err(|error| format!("执行 openssl 失败：{error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "openssl 返回失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// 用 openssl 生成自签证书（证书 DER + PKCS#8 私钥 DER）。
fn generate_with_openssl(cert: &Path, key: &Path) -> Result<(), String> {
    let openssl = find_openssl().ok_or_else(|| "找不到 openssl".to_string())?;
    let dir = cert
        .parent()
        .ok_or_else(|| "证书路径没有父目录".to_string())?;
    let work = dir.join(format!(".gen-{}", crate::random::random_token_hex()));
    fs::create_dir_all(&work).map_err(|error| format!("创建临时目录失败：{error}"))?;
    let pem_key = work.join("key.pem");
    let pem_cert = work.join("cert.pem");
    let key_arg = std::ffi::OsString::from(pem_key.as_os_str());
    let cert_arg = std::ffi::OsString::from(pem_cert.as_os_str());
    let result = (|| -> Result<(), String> {
        run_openssl(
            &openssl,
            &[
                std::ffi::OsStr::new("req"),
                std::ffi::OsStr::new("-x509"),
                std::ffi::OsStr::new("-newkey"),
                std::ffi::OsStr::new("rsa:2048"),
                std::ffi::OsStr::new("-nodes"),
                std::ffi::OsStr::new("-days"),
                std::ffi::OsStr::new("1825"),
                std::ffi::OsStr::new("-subj"),
                std::ffi::OsStr::new("/CN=localhost"),
                std::ffi::OsStr::new("-addext"),
                std::ffi::OsStr::new("subjectAltName=DNS:localhost,IP:127.0.0.1"),
                std::ffi::OsStr::new("-addext"),
                std::ffi::OsStr::new("basicConstraints=critical,CA:FALSE"),
                std::ffi::OsStr::new("-addext"),
                std::ffi::OsStr::new("keyUsage=critical,digitalSignature,keyEncipherment"),
                std::ffi::OsStr::new("-addext"),
                std::ffi::OsStr::new("extendedKeyUsage=serverAuth"),
                std::ffi::OsStr::new("-keyout"),
                key_arg.as_os_str(),
                std::ffi::OsStr::new("-out"),
                cert_arg.as_os_str(),
            ],
        )?;
        let cert_out = std::ffi::OsString::from(cert.as_os_str());
        run_openssl(
            &openssl,
            &[
                std::ffi::OsStr::new("x509"),
                std::ffi::OsStr::new("-in"),
                cert_arg.as_os_str(),
                std::ffi::OsStr::new("-outform"),
                std::ffi::OsStr::new("der"),
                std::ffi::OsStr::new("-out"),
                cert_out.as_os_str(),
            ],
        )?;
        let key_out = std::ffi::OsString::from(key.as_os_str());
        run_openssl(
            &openssl,
            &[
                std::ffi::OsStr::new("pkcs8"),
                std::ffi::OsStr::new("-topk8"),
                std::ffi::OsStr::new("-nocrypt"),
                std::ffi::OsStr::new("-in"),
                key_arg.as_os_str(),
                std::ffi::OsStr::new("-outform"),
                std::ffi::OsStr::new("der"),
                std::ffi::OsStr::new("-out"),
                key_out.as_os_str(),
            ],
        )?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(&work);
    result?;
    if !cert.exists() || !key.exists() {
        return Err("openssl 执行成功但 DER 文件缺失".to_string());
    }
    Ok(())
}

/// PowerShell 兜底：生成自签证书并导出 DER（`Export-Certificate -Type CERT`），
/// 私钥用 `Export-PfxCertificate` 导出后再由 openssl 转 DER（若 openssl 缺失则此路不可用）。
fn generate_with_powershell(cert: &Path, key: &Path) -> Result<(), String> {
    let openssl =
        find_openssl().ok_or_else(|| "PowerShell 兜底也需要 openssl 导出私钥".to_string())?;
    let dir = cert
        .parent()
        .ok_or_else(|| "证书路径没有父目录".to_string())?;
    let work = dir.join(format!(".gen-ps-{}", crate::random::random_token_hex()));
    fs::create_dir_all(&work).map_err(|error| format!("创建临时目录失败：{error}"))?;
    let pfx = work.join("identity.pfx");
    let password = crate::random::random_token_hex();
    let pfx_text = pfx.display().to_string().replace('\'', "''");
    let password_text = password.replace('\'', "''");
    let cert_text = cert.display().to_string().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; \
$cert = New-SelfSignedCertificate -DnsName 'localhost' -CertStoreLocation Cert:\\CurrentUser\\My \
-NotAfter (Get-Date).AddYears(5) -KeyExportPolicy Exportable; \
Export-PfxCertificate -Cert $cert -FilePath '{pfx_text}' \
-Password (ConvertTo-SecureString -String '{password_text}' -Force -AsPlainText) | Out-Null; \
Export-Certificate -Cert $cert -FilePath '{cert_text}' -Type CERT | Out-Null; \
Remove-Item -Path ('Cert:\\CurrentUser\\My\\' + $cert.Thumbprint) -Force"
    );
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .output()
        .map_err(|error| format!("无法执行 powershell.exe：{error}"))?;
    if !output.status.success() {
        let _ = fs::remove_dir_all(&work);
        return Err(format!(
            "PowerShell 生成证书失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let pfx_arg = std::ffi::OsString::from(pfx.as_os_str());
    let password_arg = std::ffi::OsString::from(format!("pass:{password}"));
    let key_arg = std::ffi::OsString::from(key.as_os_str());
    let pem_key = work.join("key.pem");
    let pem_key_arg = std::ffi::OsString::from(pem_key.as_os_str());
    let result = (|| -> Result<(), String> {
        run_openssl(
            &openssl,
            &[
                std::ffi::OsStr::new("pkcs12"),
                std::ffi::OsStr::new("-in"),
                pfx_arg.as_os_str(),
                std::ffi::OsStr::new("-nodes"),
                std::ffi::OsStr::new("-nocerts"),
                std::ffi::OsStr::new("-out"),
                pem_key_arg.as_os_str(),
                std::ffi::OsStr::new("-password"),
                password_arg.as_os_str(),
            ],
        )?;
        run_openssl(
            &openssl,
            &[
                std::ffi::OsStr::new("pkcs8"),
                std::ffi::OsStr::new("-topk8"),
                std::ffi::OsStr::new("-nocrypt"),
                std::ffi::OsStr::new("-in"),
                pem_key_arg.as_os_str(),
                std::ffi::OsStr::new("-outform"),
                std::ffi::OsStr::new("der"),
                std::ffi::OsStr::new("-out"),
                key_arg.as_os_str(),
            ],
        )
    })();
    let _ = fs::remove_dir_all(&work);
    result
}

/// 加载或生成远程入口身份。
pub fn ensure_identity(home: &Path) -> Result<RemoteIdentity, TlsError> {
    let dir = remote_dir(home);
    fs::create_dir_all(&dir)
        .map_err(|error| TlsError::Io(format!("创建 {} 失败：{error}", dir.display())))?;
    let cert = dir.join(CERT_FILE);
    let key = dir.join(KEY_FILE);
    if (!cert.exists() || !key.exists()) && generate_with_openssl(&cert, &key).is_err() {
        generate_with_powershell(&cert, &key).map_err(TlsError::Unsupported)?;
    }
    let cert_der =
        fs::read(&cert).map_err(|error| TlsError::Io(format!("读取证书失败：{error}")))?;
    let key_der = fs::read(&key).map_err(|error| TlsError::Io(format!("读取私钥失败：{error}")))?;
    if key_der.is_empty() {
        return Err(TlsError::Pkcs12("私钥文件为空".to_string()));
    }
    let fingerprint = crate::crypto::sha256_hex(&cert_der);
    Ok(RemoteIdentity {
        cert_der,
        key_der,
        fingerprint,
        cert_path: cert,
        key_path: key,
    })
}

/// TLS 服务端 acceptor（rustls）。
#[derive(Clone)]
pub struct TlsAcceptor {
    config: Arc<rustls::ServerConfig>,
}

impl TlsAcceptor {
    pub fn new(identity: &RemoteIdentity) -> Result<Self, TlsError> {
        install_provider();
        let cert = CertificateDer::from(identity.cert_der.clone());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key_der.clone()));
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .map_err(|error| TlsError::Pkcs12(error.to_string()))?;
        Ok(Self {
            config: Arc::new(config),
        })
    }

    pub fn accept(&self, stream: TcpStream) -> io::Result<ServerStream> {
        let connection = rustls::ServerConnection::new(Arc::clone(&self.config))
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(rustls::StreamOwned::new(connection, stream))
    }
}

/// TLS 客户端 connector（信任指定证书；配对前的 TOFU 由调用方先拿到指纹/证书）。
pub struct TlsConnector {
    config: Arc<rustls::ClientConfig>,
}

impl TlsConnector {
    pub fn trusting(cert_der: &[u8]) -> Result<Self, TlsError> {
        install_provider();
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from(cert_der.to_vec()))
            .map_err(|error| TlsError::Pkcs12(error.to_string()))?;
        let config = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            config: Arc::new(config),
        })
    }

    pub fn connect(&self, server_name: &str, stream: TcpStream) -> io::Result<ClientStream> {
        let name = ServerName::try_from(server_name.to_string())
            .map_err(|error| io::Error::other(error.to_string()))?;
        let connection = rustls::ClientConnection::new(Arc::clone(&self.config), name)
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(rustls::StreamOwned::new(connection, stream))
    }
}

pub type ServerStream = rustls::StreamOwned<rustls::ServerConnection, TcpStream>;
pub type ClientStream = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;

/// 在已建立的 TLS 连接上做一次「健康探测」往返（远程入口自检/测试用）。
pub fn probe_roundtrip<S: Read + Write>(stream: &mut S) -> io::Result<String> {
    stream.write_all(b"PING\n")?;
    stream.flush()?;
    let mut buffer = [0_u8; 5];
    stream.read_exact(&mut buffer)?;
    Ok(String::from_utf8_lossy(&buffer).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn loopback_tls_roundtrip() {
        let home = std::env::temp_dir().join(format!(
            "bb-tls-test-{}-{}",
            std::process::id(),
            crate::random::random_token_hex()
        ));
        let _ = fs::remove_dir_all(&home);
        let identity = match ensure_identity(&home) {
            Ok(identity) => identity,
            Err(error) => {
                eprintln!("跳过 TLS 回环测试：{error}");
                let _ = fs::remove_dir_all(&home);
                return;
            }
        };
        assert_eq!(identity.fingerprint.len(), 64);
        let acceptor = TlsAcceptor::new(&identity).expect("acceptor");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut tls = acceptor.accept(stream).expect("tls accept");
            let mut line = [0_u8; 5];
            tls.read_exact(&mut line).expect("read ping");
            tls.write_all(b"PONG\n").expect("write pong");
            tls.flush().expect("flush");
        });
        let connector = TlsConnector::trusting(&identity.cert_der).expect("connector");
        let stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let mut tls = connector.connect("localhost", stream).expect("tls connect");
        assert_eq!(probe_roundtrip(&mut tls).expect("roundtrip"), "PONG");
        server.join().expect("server thread");
        let _ = fs::remove_dir_all(&home);
    }
}
