import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

import { sanitizeReleaseNotesForGitee } from './giteeReleaseNotes.mjs';

const API_BASE = 'https://gitee.com/api/v5';
const DEFAULT_REPO = 'lesswhite/jx3-raid-manager';

/**
 * GITEE_PUSH_URL 形如 https://user:token@gitee.com/owner/repo.git，
 * 取出 token 与 owner/repo，供 Gitee OpenAPI 调用。
 */
export const parseGiteePushUrl = (pushUrl) => {
  if (!pushUrl) return null;
  let parsed;
  try {
    parsed = new URL(pushUrl);
  } catch {
    return null;
  }
  const token = decodeURIComponent(parsed.password || '');
  const repoPath = parsed.pathname.replace(/^\/+/, '').replace(/\.git$/i, '');
  const repo = repoPath.split('/').filter(Boolean).slice(0, 2).join('/');
  if (!token || !repo) return null;
  return { token, repo };
};

export const buildGiteeReleaseAssets = (assetsDir, version) => {
  const expected = [
    `JX3RaidManager_${version}_x64-setup.exe`,
    `JX3RaidManager_${version}_x64-setup.exe.sig`,
    `JX3RaidManager_v${version}.exe`,
    'latest.json',
  ];
  const present = new Set(fs.readdirSync(assetsDir));
  return expected
    .filter(name => present.has(name))
    .map(name => path.join(assetsDir, name));
};

const request = async (pathname, { token, method = 'GET', body, form } = {}) => {
  const url = new URL(`${API_BASE}${pathname}`);
  if (token) url.searchParams.set('access_token', token);

  const init = { method };
  if (form) {
    init.body = form;
  } else if (body !== undefined) {
    init.headers = { 'Content-Type': 'application/json;charset=UTF-8' };
    init.body = JSON.stringify(body);
  }

  const response = await fetch(url, init);
  if (response.status === 404) return { status: 404, data: null };
  const text = await response.text();
  let data = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = text;
    }
  }
  if (!response.ok) {
    const detail = typeof data === 'object' && data ? JSON.stringify(data) : String(data ?? '');
    throw new Error(`Gitee API ${method} ${pathname} 失败 (${response.status}): ${detail.slice(0, 300)}`);
  }
  return { status: response.status, data };
};

const ensureRelease = async ({ token, repo, version, body }) => {
  const tag = `v${version}`;
  const existing = await request(`/repos/${repo}/releases/tags/${tag}`, { token });
  if (existing.data?.id) {
    const updated = await request(`/repos/${repo}/releases/${existing.data.id}`, {
      token,
      method: 'PATCH',
      body: { tag_name: tag, name: tag, body, prerelease: false },
    });
    return { release: updated.data ?? existing.data, created: false };
  }

  const created = await request(`/repos/${repo}/releases`, {
    token,
    method: 'POST',
    body: { tag_name: tag, name: tag, body, target_commitish: 'master', prerelease: false },
  });
  return { release: created.data, created: true };
};

const replaceAttachments = async ({ token, repo, releaseId, files }) => {
  const listing = await request(`/repos/${repo}/releases/${releaseId}/attach_files`, { token });
  const existing = Array.isArray(listing.data) ? listing.data : [];
  const wanted = new Set(files.map(file => path.basename(file)));

  for (const attachment of existing) {
    if (!wanted.has(attachment.name)) continue;
    await request(`/repos/${repo}/releases/${releaseId}/attach_files/${attachment.id}`, {
      token,
      method: 'DELETE',
    });
    console.log(`已删除 Gitee 发行版旧附件: ${attachment.name}`);
  }

  const uploaded = [];
  for (const file of files) {
    const form = new FormData();
    form.append('file', new Blob([fs.readFileSync(file)]), path.basename(file));
    const result = await request(`/repos/${repo}/releases/${releaseId}/attach_files`, {
      token,
      method: 'POST',
      form,
    });
    uploaded.push({ name: path.basename(file), url: result.data?.browser_download_url ?? '' });
    console.log(`已上传 Gitee 发行版附件: ${path.basename(file)}`);
  }
  return uploaded;
};

export const publishGiteeRelease = async ({
  token,
  repo = DEFAULT_REPO,
  version,
  assetsDir,
  notesPath = path.resolve('release-notes', `v${version}.md`),
} = {}) => {
  if (!token) return { status: 'skipped', reason: 'missing_gitee_token' };
  if (!version) throw new Error('缺少版本号');

  const rawNotes = fs.existsSync(notesPath) ? fs.readFileSync(notesPath, 'utf8').trim() : `v${version}`;
  const body = sanitizeReleaseNotesForGitee(rawNotes);

  const { release, created } = await ensureRelease({ token, repo, version, body });
  if (!release?.id) throw new Error('Gitee 发行版创建失败');

  const files = assetsDir && fs.existsSync(assetsDir) ? buildGiteeReleaseAssets(assetsDir, version) : [];
  if (files.length === 0) console.warn('未找到可上传的发行版附件，仅创建发行版');
  const uploaded = files.length > 0
    ? await replaceAttachments({ token, repo, releaseId: release.id, files })
    : [];

  return {
    status: created ? 'created' : 'updated',
    releaseId: release.id,
    pageUrl: `https://gitee.com/${repo}/releases/tag/v${version}`,
    uploaded,
  };
};

const parseCliOptions = (args) => {
  const options = {};
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index];
    if (arg === '--version') options.version = args[index + 1];
    if (arg === '--assets-dir') options.assetsDir = args[index + 1];
    if (arg === '--repo') options.repo = args[index + 1];
  }
  return options;
};

const isCli = process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url;
if (isCli) {
  const options = parseCliOptions(process.argv.slice(2));
  const credentials = parseGiteePushUrl(process.env.GITEE_PUSH_URL);
  try {
    const summary = await publishGiteeRelease({
      token: process.env.GITEE_TOKEN || credentials?.token,
      repo: options.repo || credentials?.repo || DEFAULT_REPO,
      version: options.version,
      assetsDir: options.assetsDir,
    });
    process.stdout.write(`${JSON.stringify(summary)}\n`);
  } catch (error) {
    process.stderr.write(`Gitee 发行版同步失败: ${error instanceof Error ? error.message : error}\n`);
    process.exitCode = 1;
  }
}
