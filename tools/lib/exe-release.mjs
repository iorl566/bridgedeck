// tools/lib/exe-release.mjs —— exe-only 发布制品命名（打包脚本与发布预检共用，单源）。
//
// exe-only 发布只含一个 `bridge.exe`；包名固定为
// BridgeDeck-exe-<version>-win32-x64.zip。命名规则在这里定义，避免打包脚本与预检漂移。
export const EXE_ONLY_PLATFORM = 'win32-x64';
export const EXE_ARTIFACT_PREFIX = 'BridgeDeck-exe-';

/** exe-only 发布包文件名。 */
export function exeOnlyArtifactName(version) {
  return `${EXE_ARTIFACT_PREFIX}${version}-${EXE_ONLY_PLATFORM}.zip`;
}

/** 是否属于 exe-only 制品（宽松前缀判断；用于识别发布模式与拒绝错误命名）。 */
export function isExeArtifactName(name) {
  return String(name || '').toLowerCase().startsWith(EXE_ARTIFACT_PREFIX.toLowerCase());
}

/** 解析规范 exe-only 包名；非规范命名返回 null。 */
export function parseExeArtifactName(name) {
  const match = /^BridgeDeck-exe-(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)-(win32-x64)\.zip$/i.exec(String(name || ''));
  return match ? { version: match[1], platform: match[2] } : null;
}
