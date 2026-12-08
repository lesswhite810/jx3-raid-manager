import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, expect, test } from 'vitest';

import { buildGiteeReleaseAssets, parseGiteePushUrl } from './sync-gitee-release.mjs';

const fixtureRoots = [];
const createFixture = () => {
  const root = mkdtempSync(join(tmpdir(), 'jx3-gitee-release-'));
  fixtureRoots.push(root);
  return root;
};
afterEach(() => {
  for (const root of fixtureRoots.splice(0)) {
    rmSync(root, { recursive: true, force: true });
  }
});

test('从 GITEE_PUSH_URL 中解析出 token 与仓库', () => {
  expect(parseGiteePushUrl('https://lesswhite:abcd1234@gitee.com/lesswhite/jx3-raid-manager.git')).toEqual({
    token: 'abcd1234',
    repo: 'lesswhite/jx3-raid-manager',
  });
  expect(parseGiteePushUrl('https://gitee.com/lesswhite/jx3-raid-manager.git')).toBeNull();
  expect(parseGiteePushUrl('')).toBeNull();
});

test('只挑选当前版本的发行版附件', () => {
  const dir = createFixture();
  for (const name of [
    'JX3RaidManager_2.2.15_x64-setup.exe',
    'JX3RaidManager_2.2.15_x64-setup.exe.sig',
    'JX3RaidManager_v2.2.15.exe',
    'latest.json',
    'JX3RaidManager_v2.2.14.exe',
  ]) {
    writeFileSync(join(dir, name), 'x');
  }

  const assets = buildGiteeReleaseAssets(dir, '2.2.15').map(file => file.split(/[\\/]/).pop());

  expect(assets).toEqual([
    'JX3RaidManager_2.2.15_x64-setup.exe',
    'JX3RaidManager_2.2.15_x64-setup.exe.sig',
    'JX3RaidManager_v2.2.15.exe',
    'latest.json',
  ]);
});
