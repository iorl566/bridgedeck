// tools/lib/exe-release.mjs —— exe-only 发布制品命名（打包脚本与发布预检共用，单源）。
//
// exe-only 发布只含单个可执行文件：
//   - Windows: BridgeDeck-exe-<version>-win32-x64.zip（仅 bridge.exe）
//   - Unix:    BridgeDeck-exe-<version>-<platform>-<arch>.tar.gz（仅 bridge）
// Windows 是 0.5.1 起的既有制品；Unix 单文件包从 0.5.3 开始加入。
export const EXE_ONLY_PLATFORM = 'win32-x64';
export const EXE_ARTIFACT_PREFIX = 'BridgeDeck-exe-';
export const EXE_PLATFORMS = Object.freeze(['win32-x64', 'linux-x64', 'linux-arm64', 'darwin-arm64', 'darwin-x64']);
export const UNIX_EXE_PLATFORMS = Object.freeze(['linux-x64', 'linux-arm64', 'darwin-arm64', 'darwin-x64']);

const UNIX_ARTIFACT_PATTERN = /^BridgeDeck-exe-(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)-(linux-x64|linux-arm64|darwin-arm64|darwin-x64)\.tar\.gz$/i;
const WINDOWS_ARTIFACT_PATTERN = /^BridgeDeck-exe-(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)-(win32-x64)\.zip$/i;

/** 单个 exe 制品文件名；platform 必须是 EXE_PLATFORMS 之一。 */
export function exeArtifactName(version, platform = EXE_ONLY_PLATFORM) {
  const key = String(platform || '');
  if (!EXE_PLATFORMS.includes(key)) throw new Error(`unsupported exe platform: ${platform}`);
  return `${EXE_ARTIFACT_PREFIX}${version}-${key}${key === 'win32-x64' ? '.zip' : '.tar.gz'}`;
}

/** Windows exe-only 包文件名（0.5.1/0.5.2 既有命名）。 */
export function exeOnlyArtifactName(version) {
  return exeArtifactName(version, EXE_ONLY_PLATFORM);
}

/** 四个 Unix 单文件包文件名（顺序固定，便于发布清单与测试）。 */
export function unixExeArtifactNames(version) {
  return UNIX_EXE_PLATFORMS.map((platform) => exeArtifactName(version, platform));
}

/** 是否属于 exe-only 制品（宽松前缀判断；用于识别发布模式与拒绝错误命名）。 */
export function isExeArtifactName(name) {
  return String(name || '').toLowerCase().startsWith(EXE_ARTIFACT_PREFIX.toLowerCase());
}

/** 解析规范 exe-only 包名；非规范命名（含错误扩展名）返回 null。 */
export function parseExeArtifactName(name) {
  const text = String(name || '');
  const win = WINDOWS_ARTIFACT_PATTERN.exec(text);
  if (win) return { version: win[1], platform: win[2] };
  const unix = UNIX_ARTIFACT_PATTERN.exec(text);
  if (unix) return { version: unix[1], platform: unix[2] };
  return null;
}
