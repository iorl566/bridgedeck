// 录制启动查询围栏：已停止的录制不得被迟到的 bb.record.status 回包复活（S2）。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const SOURCE = fs.readFileSync(path.join(ROOT, 'extension', 'content', 'record-capture.js'), 'utf8');

const sliceBetween = (start, end) => {
  const from = SOURCE.indexOf(start);
  assert.ok(from >= 0, '找不到起点：' + start);
  const to = SOURCE.indexOf(end, from);
  assert.ok(to > from, '找不到终点：' + end);
  return SOURCE.slice(from, to);
};

test('围栏状态：本地递增 queryId + 当前 activeRecordRequestId + stopped', () => {
  assert.match(SOURCE, /let recordStatusQueryId = 0;/, '缺少本地递增 queryId');
  assert.match(SOURCE, /let activeRecordRequestId = 0;/, '缺少 activeRecordRequestId');
  assert.match(SOURCE, /let recordStatusStopped = false;/, '缺少 stopped 状态');
  const begin = sliceBetween('const beginRecordStatusQuery', 'const invalidateRecordStatusQueries');
  assert.match(begin, /recordStatusQueryId \+= 1;/, 'queryId 没有本地递增');
  assert.match(begin, /activeRecordRequestId = recordStatusQueryId;/, '没有把新 queryId 记为当前请求');
  assert.match(begin, /recordStatusStopped = false;/, '新查询没有复位 stopped');
});

test('回包校验：过期 queryId 或已停止一律丢弃', () => {
  const fence = sliceBetween('const isCurrentRecordStatusQuery', 'const on = (target, type, handler, options)');
  assert.match(fence, /if \(recordStatusStopped\) return false;/, '回包没有先判停止态');
  assert.match(fence, /if \(Number\(queryId\) !== activeRecordRequestId\) return false;/, '回包没有比对当前 queryId');
  assert.match(fence, /Array\.isArray\(reply\.stopped\) && reply\.stopped\.includes\(reply\.requestId\)/, '缺少 worker 侧 requestId/stopped 对账');
});

test('停止即作废在途查询：stop() 先推进栅栏再走早退路径', () => {
  const stop = sliceBetween('const stop = () => {', 'window.__bb_record_capture = {');
  const invalidateAt = stop.indexOf('invalidateRecordStatusQueries();');
  const earlyReturnAt = stop.indexOf('if (!state || !state.active) return');
  assert.ok(invalidateAt >= 0, 'stop() 没有作废在途查询');
  assert.ok(earlyReturnAt >= 0, 'stop() 早退路径不见了');
  assert.ok(invalidateAt < earlyReturnAt, 'stop() 必须先作废查询再早退（否则未启动的文档不会被栅栏）');
  const invalidate = sliceBetween('const invalidateRecordStatusQueries', 'const isCurrentRecordStatusQuery');
  assert.match(invalidate, /recordStatusStopped = true;/, '作废没有置 stopped');
  assert.match(invalidate, /activeRecordRequestId = 0;/, '作废没有清空当前请求');
});

test('启动查询：带 queryId 发出，回包先过围栏再 start', () => {
  assert.match(
    SOURCE,
    /chrome\.runtime\.sendMessage\(\{ type: 'bb\.record\.status', queryId: statusQueryId \}/,
    '启动查询没有带 queryId',
  );
  const sendAt = SOURCE.indexOf("type: 'bb.record.status', queryId: statusQueryId");
  const fenceAt = SOURCE.indexOf('if (!isCurrentRecordStatusQuery(statusQueryId, reply)) return;');
  const startAt = SOURCE.indexOf('if (reply && reply.active === true) start(', sendAt);
  assert.ok(fenceAt > sendAt, '回包没有 queryId 围栏校验');
  assert.ok(startAt > fenceAt, '围栏校验必须早于 start()，否则迟到回包会复活录制');
  assert.match(SOURCE, /start\(\{ startedAt: reply\.startedAt, requestId: reply\.requestId \}\)/, 'start 没有带上回包 requestId');
  assert.doesNotMatch(
    SOURCE,
    /sendMessage\(\{ type: 'bb\.record\.status' \}, \(reply\) =>/,
    '旧的免围栏查询仍然存在',
  );
});

test('start() 也会收口围栏并记录 requestId', () => {
  const start = sliceBetween('const start = (options = {}) => {', 'connectRecordPort();');
  assert.match(start, /requestId: options\.requestId != null \? options\.requestId : null/, 'start 没有记录 requestId');
  assert.match(start, /activeRecordRequestId = 0;/, 'start 没有清空在途查询');
  assert.match(start, /recordStatusStopped = false;/, 'start 没有复位 stopped');
});
