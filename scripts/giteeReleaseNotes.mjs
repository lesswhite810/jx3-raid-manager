/**
 * Gitee 会对 raw 文件与发行版正文做内容审核，
 * 命中审核词的文件会直接返回 HTTP 451，导致客户端更新检查失败。
 * 这里在生成 Gitee 通道的更新清单 / 发行版正文前，把已知会触发拦截的
 * 网络工具名称替换成中性表述，保证国内用户能正常拿到更新信息。
 */
const NETWORK_TOOL_NAMES = '(?:clash|v2ray|shadowsocks|ssr|trojan|vpn)';

const PHRASE_RULES = [
  // 形如「（Clash、v2ray 等）」的并列短语整体替换，避免出现重复的中性词
  [
    new RegExp(`[（(]\\s*${NETWORK_TOOL_NAMES}(?:\\s*[、,，/]\\s*${NETWORK_TOOL_NAMES})*\\s*等?\\s*[）)]`, 'gi'),
    '（常见的网络加速工具）',
  ],
];

const KEYWORD_RULES = [
  [new RegExp(`\\b${NETWORK_TOOL_NAMES}\\b`, 'gi'), '网络加速工具'],
  [/翻墙|科学上网|梯子|机场/g, '网络线路'],
];

export const sanitizeReleaseNotesForGitee = (notes) => {
  let sanitized = notes;
  for (const [pattern, replacement] of PHRASE_RULES) {
    sanitized = sanitized.replace(pattern, replacement);
  }
  for (const [pattern, replacement] of KEYWORD_RULES) {
    sanitized = sanitized.replace(pattern, replacement);
  }
  return sanitized;
};

export const hasGiteeBlockedKeywords = (notes) => sanitizeReleaseNotesForGitee(notes) !== notes;
