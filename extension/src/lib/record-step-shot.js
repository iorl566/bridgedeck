// extension/src/lib/record-step-shot.js —— 录制步骤可选缩略图：仅当录制页是当前窗口的活动标签页时截一张小图。
// 截图走 capture 抑制（截之前 acquire、finally release；失败/超时由 watchdog 兜底），失败不影响录制本身。
import { withOverlaysHidden } from '../overlay-suppress.js';
import { suppressionScope, SUPPRESSION_KINDS } from './suppression-scope.js';

export const MAX_SHOTS = 30;
const SHOT_MAX_WIDTH = 320;

export async function captureStepShot(session, event) {
  if (!session.screenshots || session.shotCount >= MAX_SHOTS) return;
  await suppressionScope.run(session.tabId, { kind: SUPPRESSION_KINDS.RECORD_SHOT, method: 'record.step-shot', owner: 'ops' }, () =>
    withOverlaysHidden(session.tabId, () => captureStepShotInner(session, event)),
  );
}

async function captureStepShotInner(session, event) {
  try {
    const tabs = await chrome.tabs.query({ active: true, windowId: session.windowId });
    if (!tabs.length || tabs[0].id !== session.tabId) return;
    const dataUrl = await chrome.tabs.captureVisibleTab(session.windowId, { format: 'jpeg', quality: 45 });
    // 截图是异步的：期间用户可能切走标签页，切走则丢弃，避免把别的页面录进 trace。
    const after = await chrome.tabs.query({ active: true, windowId: session.windowId });
    if (!after.length || after[0].id !== session.tabId) return;
    const base64 = String(dataUrl || '').split(',')[1] || '';
    if (!base64) return;
    const binary = atob(base64);
    const bytes = Uint8Array.from(binary, (char) => char.charCodeAt(0));
    const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/jpeg' }));
    const scale = Math.min(1, SHOT_MAX_WIDTH / Math.max(1, bitmap.width));
    const canvas = new OffscreenCanvas(
      Math.max(1, Math.round(bitmap.width * scale)),
      Math.max(1, Math.round(bitmap.height * scale)),
    );
    const context = canvas.getContext('2d');
    context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    if (typeof bitmap.close === 'function') bitmap.close();
    const blob = await canvas.convertToBlob({ type: 'image/jpeg', quality: 0.4 });
    const output = new Uint8Array(await blob.arrayBuffer());
    let text = '';
    for (let i = 0; i < output.length; i += 8192) text += String.fromCharCode(...output.subarray(i, i + 8192));
    event.screenshot = 'data:image/jpeg;base64,' + btoa(text);
    session.shotCount += 1;
  } catch {
    // 截图失败不影响录制本身
  }
}
