import { beforeEach, describe, expect, it, vi } from 'vitest';

const { fetchMock, proxyInfoMock } = vi.hoisted(() => ({
  fetchMock: vi.fn(),
  proxyInfoMock: vi.fn(),
}));

vi.mock('@tauri-apps/plugin-http', () => ({ fetch: fetchMock }));
vi.mock('./systemProxy', () => ({ getSystemProxyInfo: proxyInfoMock }));

const PROXY_URL = 'http://127.0.0.1:7897';
const URL_UNDER_TEST = 'https://www.jx3api.com/active/calendar?num=0';

const loadHelper = async () => {
  const module = await import('./httpFetch');
  return module.fetchWithSystemProxy;
};

describe('fetchWithSystemProxy', () => {
  beforeEach(() => {
    vi.resetModules();
    fetchMock.mockReset();
    proxyInfoMock.mockReset();
  });

  it('默认直连：系统代理开着但直连成功时不做多余请求', async () => {
    proxyInfoMock.mockResolvedValue({ enabled: true, server: PROXY_URL, autoConfigUrl: null });
    fetchMock.mockResolvedValueOnce({ ok: true, status: 200 });

    const fetchWithSystemProxy = await loadHelper();
    await fetchWithSystemProxy(URL_UNDER_TEST);

    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(fetchMock.mock.calls[0][1]).not.toHaveProperty('proxy');
    expect(fetchMock.mock.calls[0][1]).toEqual(expect.objectContaining({ connectTimeout: 3000 }));
  });

  it('直连失败后自动改用系统代理', async () => {
    proxyInfoMock.mockResolvedValue({ enabled: true, server: PROXY_URL, autoConfigUrl: null });
    fetchMock
      .mockRejectedValueOnce(new Error('direct blocked'))
      .mockResolvedValueOnce({ ok: true, status: 200 });

    const fetchWithSystemProxy = await loadHelper();
    const response = await fetchWithSystemProxy(URL_UNDER_TEST);

    expect(response.ok).toBe(true);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(fetchMock.mock.calls[1][1]).toEqual(
      expect.objectContaining({ proxy: { all: PROXY_URL } }),
    );
  });

  it('代理返回错误响应时回退直连，不把代理拦截当成接口故障', async () => {
    proxyInfoMock.mockResolvedValue({ enabled: true, server: PROXY_URL, autoConfigUrl: null });
    fetchMock
      // 第一次请求：直连失败 → 代理成功，记住代理
      .mockRejectedValueOnce(new Error('direct blocked'))
      .mockResolvedValueOnce({ ok: true, status: 200 })
      // 第二次请求：代理被分流规则拦截 → 回退直连
      .mockResolvedValueOnce({ ok: false, status: 403 })
      .mockResolvedValueOnce({ ok: true, status: 200 });

    const fetchWithSystemProxy = await loadHelper();
    await fetchWithSystemProxy(URL_UNDER_TEST);
    const response = await fetchWithSystemProxy(URL_UNDER_TEST);

    expect(response.ok).toBe(true);
    expect(fetchMock).toHaveBeenCalledTimes(4);
    expect(fetchMock.mock.calls[3][1]).not.toHaveProperty('proxy');
  });

  it('记住可用路径：代理成功后下次先走代理', async () => {
    proxyInfoMock.mockResolvedValue({ enabled: true, server: PROXY_URL, autoConfigUrl: null });
    fetchMock
      .mockRejectedValueOnce(new Error('direct blocked'))
      .mockResolvedValueOnce({ ok: true, status: 200 })
      .mockResolvedValueOnce({ ok: true, status: 200 });

    const fetchWithSystemProxy = await loadHelper();
    await fetchWithSystemProxy(URL_UNDER_TEST);
    await fetchWithSystemProxy(URL_UNDER_TEST);

    expect(fetchMock).toHaveBeenCalledTimes(3);
    expect(fetchMock.mock.calls[2][1]).toEqual(
      expect.objectContaining({ proxy: { all: PROXY_URL } }),
    );
  });

  it('未启用系统代理时只走直连', async () => {
    proxyInfoMock.mockResolvedValue({ enabled: false, server: null, autoConfigUrl: null });
    fetchMock.mockRejectedValue(new Error('offline'));

    const fetchWithSystemProxy = await loadHelper();
    await expect(fetchWithSystemProxy(URL_UNDER_TEST)).rejects.toThrow('offline');

    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(fetchMock.mock.calls[0][1]).not.toHaveProperty('proxy');
  });

  it('直连与代理都失败时在错误信息里带上代理地址', async () => {
    proxyInfoMock.mockResolvedValue({ enabled: true, server: PROXY_URL, autoConfigUrl: null });
    fetchMock.mockRejectedValue(new Error('offline'));

    const fetchWithSystemProxy = await loadHelper();
    await expect(fetchWithSystemProxy(URL_UNDER_TEST)).rejects.toThrow(
      /直连与系统代理 http:\/\/127\.0\.0\.1:7897 均未成功/,
    );
  });
});
