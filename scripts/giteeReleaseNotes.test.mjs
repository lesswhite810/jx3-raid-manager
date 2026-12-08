import { expect, test } from 'vitest';

import { hasGiteeBlockedKeywords, sanitizeReleaseNotesForGitee } from './giteeReleaseNotes.mjs';

test('替换会触发 Gitee 内容审核的网络工具名称', () => {
  const notes = '开着代理软件（Clash、v2ray 等）时无法获取数据，VPN 也会受影响。';

  expect(sanitizeReleaseNotesForGitee(notes)).toBe(
    '开着代理软件（常见的网络加速工具）时无法获取数据，网络加速工具 也会受影响。'
  );
  expect(hasGiteeBlockedKeywords(notes)).toBe(true);
});

test('改写正文里单独出现的工具名称', () => {
  const notes = '使用 v2ray 或 翻墙 时无法更新';

  expect(sanitizeReleaseNotesForGitee(notes)).toBe('使用 网络加速工具 或 网络线路 时无法更新');
});

test('普通发布说明保持原样', () => {
  const notes = '## 修复 bug\n\n- 修复副本扫描漏记问题';

  expect(sanitizeReleaseNotesForGitee(notes)).toBe(notes);
  expect(hasGiteeBlockedKeywords(notes)).toBe(false);
});
