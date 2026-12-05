// 统一的外部 HTTP 入口：默认直连，直连不通时改用 Windows 系统代理。
//
// Tauri 的 HTTP 插件基于 Rust reqwest，不读取系统（IE/WinINET）代理设置，而 WebView2 会。
// 用户开启代理软件后，软件内请求仍按直连发出，直连受限时就表现为「接口获取失败」，
// 且浏览器的表现与软件不一致，很难排查。这里在直连失败时补上系统代理再试一次。
//
// 顺序刻意是「直连优先」：绝大多数用户直连就能访问这些国内接口，
// 若反过来先走代理，代理进程残留但节点不通的用户每次启动都要先失败一次。

import { fetch as tauriFetch } from '@tauri-apps/plugin-http';
import type { ClientOptions } from '@tauri-apps/plugin-http';
import { getSystemProxyInfo } from './systemProxy';

export type ProxyAwareFetchInit = RequestInit & ClientOptions;

/** 单次尝试的连接超时：直连被静默丢包时尽快切到另一种方式，而不是干等 10 秒 */
const CONNECT_TIMEOUT_MS = 3000;

/** 最近一次成功的连接方式：undefined = 尚未确定，null = 直连，字符串 = 该代理地址 */
let lastWorkingProxy: string | null | undefined;

/**
 * 发起请求：先按上次成功的连接方式尝试，失败后换另一种方式（直连 ↔ 代理）。
 *
 * 记住上次结果是为了避免某条路径不可用时，每个请求都先白等一次超时；
 * 只有全部方式都失败才抛错，抛出的信息会带上用过的代理地址，便于用户反馈定位。
 */
export async function fetchWithSystemProxy(
  input: string,
  init: ProxyAwareFetchInit = {},
): Promise<Response> {
  const proxyInfo = await getSystemProxyInfo();
  const systemProxyUrl = proxyInfo.enabled && proxyInfo.server ? proxyInfo.server : null;

  const candidates: Array<string | null> = [];
  if (systemProxyUrl) {
    if (lastWorkingProxy === undefined) {
      candidates.push(null, systemProxyUrl);
    } else {
      candidates.push(lastWorkingProxy, lastWorkingProxy ? null : systemProxyUrl);
    }
  } else {
    candidates.push(null);
  }

  const connectTimeout = init.connectTimeout ?? CONNECT_TIMEOUT_MS;
  let lastError: unknown;
  for (let index = 0; index < candidates.length; index += 1) {
    const proxyUrl = candidates[index];
    if (init.signal?.aborted) {
      lastError = new Error('请求已取消');
      break;
    }
    try {
      const response = proxyUrl
        ? await tauriFetch(input, { ...init, connectTimeout, proxy: { all: proxyUrl } })
        : await tauriFetch(input, { ...init, connectTimeout });
      // 代理返回错误响应（多半是被分流规则拦截）时也换直连再试，避免把代理拦截当成接口故障
      if (proxyUrl && !response.ok && index < candidates.length - 1) {
        lastError = new Error(`系统代理返回 HTTP ${response.status}`);
        continue;
      }
      lastWorkingProxy = proxyUrl;
      return response;
    } catch (error) {
      lastError = error;
    }
  }

  const detail = lastError instanceof Error ? lastError.message : String(lastError ?? '请求失败');
  throw new Error(
    systemProxyUrl && candidates.length > 1
      ? `${detail}（直连与系统代理 ${systemProxyUrl} 均未成功）`
      : detail,
  );
}
