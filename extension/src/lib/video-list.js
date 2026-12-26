// src/lib/video-list.js —— 录制列表/过期清理（从 video.js 拆出，控制单文件复杂度）。
import { log } from '../log.js';
import { listRecords, deleteRecord } from './video-store.js';
import { scanEncodedRecordings, clearEncodedParts } from './opfs-encoded-store.js';
import { journalFields } from '../video-record-fields.js';
import { recordingStateOf, stateEvidenceOf } from './video-state.js';
import { inspectRecordSeal, summarizeSealCheck } from './video-seal.js';
import { summarizeRecovery } from './video-recovery.js';
import { stalePartsPlan, summarizeStaleCleanup } from './video-restore.js';

const VIDEO_TTL_MS = 24 * 60 * 60 * 1000;

export async function pruneExpired(ttlOverride) {
  let ttl = Number(ttlOverride);
  if (!Number.isFinite(ttl) || ttl < 0) {
    ttl = VIDEO_TTL_MS;
    try {
      const stored = await chrome.storage.local.get('bb.video.ttlMs');
      const custom = Number(stored && stored['bb.video.ttlMs']);
      if (Number.isFinite(custom) && custom >= 0) ttl = custom;
    } catch {
 // 用默认
    }
  }
  const records = await listRecords();
  const now = Date.now();
  let removed = 0;
  for (const record of records) {
    const at = Number(record.endedAt) || Number(record.startedAt) || 0;
    if (at > 0 && now - at > ttl) {
      await deleteRecord(record.id);
      removed += 1;
    }
  }
  return { removed, ttlMs: ttl };
}

/** 过期清理：IDB 记录 + OPFS 残留分片目录（stalePartsPlan 决定去留，逐条核对后再删）。 */
export async function videoPrune(params = {}) {
  const pruned = await pruneExpired(params.ttlMs);
  const removed = pruned.removed;
  const records = await listRecords();
  let cleanup = null;
  let partsRemoved = 0;
  let partsFailed = 0;
  try {
    const recordings = await scanEncodedRecordings();
    if (recordings.length) {
      const stale = stalePartsPlan(recordings, { now: Date.now(), ttlMs: pruned.ttlMs });
      for (const item of stale.remove) {
        const ok = await clearEncodedParts(item.recordingId).catch(() => false);
        if (ok) partsRemoved += 1;
        else partsFailed += 1;
      }
      cleanup = summarizeStaleCleanup(stale);
    }
  } catch {
    cleanup = null;
  }
  if (removed) log('已清理过期录制 ' + removed + ' 条');
  if (partsRemoved) log('已清理过期分片目录 ' + partsRemoved + ' 个');
  return {
    ok: true,
    removed,
    remaining: records.length,
    ...(cleanup ? { cleanup, parts_removed: partsRemoved, ...(partsFailed ? { parts_failed: partsFailed } : {}) } : {}),
  };
}

export async function listVideos() {
  await pruneExpired();
  const records = await listRecords();
  return {
    ok: true,
    recordings: records
      .map((item) => ({
        id: item.id,
        tabId: item.tabId,
        url: item.url,
        title: item.title,
        startedAt: item.startedAt,
        endedAt: item.endedAt,
        mime: item.mime,
        bytes: item.bytes,
        ...(item.completeness ? { completeness: item.completeness } : {}),
        ...(item.stop_reason ? { stop_reason: item.stop_reason } : {}),
        ...(Number.isInteger(item.chunk_count) ? { chunk_count: item.chunk_count } : {}),
        ...(Array.isArray(item.fragments) ? { fragments: item.fragments } : {}),
        ...(item.durability ? { durability: item.durability } : {}),
        ...(Number.isInteger(item.durability_parts) ? { durability_parts: item.durability_parts } : {}),
        ...(item.durability_policy ? { durability_policy: item.durability_policy } : {}),
        ...(item.fsync_supported !== undefined ? { fsync_supported: item.fsync_supported === true } : {}),
        ...(item.storage_persisted !== undefined ? { storage_persisted: item.storage_persisted === true } : {}),
        ...(item.storage_quota != null ? { storage_quota: item.storage_quota } : {}),
        recording_state: recordingStateOf(item),
        ...(item.recovered === true ? { recovered: true } : {}),
        ...(item.sealed === true && item.seal ? { seal: item.seal } : {}),
        ...(item.sealed === true || item.seal ? { seal_check: summarizeSealCheck(inspectRecordSeal(item)) } : {}),
        ...(item.budget_degradation ? { budget_degradation: item.budget_degradation } : {}),
        ...(item.segment_manifest ? { segment_manifest: item.segment_manifest } : {}),
        ...(item.recording_state_evidence ? { recording_state_evidence: stateEvidenceOf(item) } : {}),
        ...(item.recovery ? { recovery: summarizeRecovery(item.recovery) } : {}),
        ...journalFields(item),
 // 持久化会话摘要（只加字段；老记录没有 persist_* 时不出现在列表里）。
        ...(item.persist_state
          ? {
            persistence: {
              state: item.persist_state,
              segments: Number(item.persist_segments) || 0,
              bytes: Number(item.persist_bytes) || 0,
              journal_entries: Number(item.persist_journal_entries) || 0,
              journal_valid: Array.isArray(item.persist_journal_missing) ? item.persist_journal_missing.length === 0 : null,
              frames: Number(item.persist_frames) || 0,
              frames_playable: item.persist_frames_playable === true ? true : (item.persist_frames_playable === false ? false : null),
              seal_ok: item.persist_seal_ok === true ? true : (item.persist_seal_ok === false ? false : null),
            },
          }
          : {}),
      }))
      .sort((a, b) => (b.startedAt || 0) - (a.startedAt || 0)),
  };
}
export async function discardVideo(params = {}) {
  const id = String(params.recording || '');
  await deleteRecord(id);
  return { ok: true, recordingId: id };
}
