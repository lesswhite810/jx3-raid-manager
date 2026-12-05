// 系统（IE/WinINET）代理设置读取。
//
// Tauri 的 HTTP 插件基于 Rust reqwest，不读取系统代理设置，而 WebView2 会读取。
// 用户开启代理软件后，软件内请求仍按直连发出，直连受限时就表现为「接口获取失败」，
// 因此这里把系统代理读出来，交给请求层显式带上。

import { invokeCommand } from './invoke';

/** 系统代理设置；server 已规范成带协议的地址，如 `http://127.0.0.1:7897` */
export interface SystemProxyInfo {
  enabled: boolean;
  server: string | null;
  autoConfigUrl: string | null;
}

const DISABLED: SystemProxyInfo = { enabled: false, server: null, autoConfigUrl: null };

let cached: Promise<SystemProxyInfo> | null = null;

/**
 * 读取当前用户的系统代理设置。
 *
 * 本次运行内只读一次；读取失败或非 Tauri 环境按「未启用」处理，
 * 由请求层退回直连，不影响正常使用。
 */
export function getSystemProxyInfo(): Promise<SystemProxyInfo> {
  if (!cached) {
    cached = invokeCommand<Partial<SystemProxyInfo> | null>('get_system_proxy')
      .then(info => ({
        enabled: Boolean(info?.enabled),
        server: typeof info?.server === 'string' && info.server.trim() ? info.server.trim() : null,
        autoConfigUrl: typeof info?.autoConfigUrl === 'string' ? info.autoConfigUrl : null,
      }))
      .catch(error => {
        console.warn('读取系统代理设置失败，按直连处理:', error);
        return DISABLED;
      });
  }
  return cached;
}
