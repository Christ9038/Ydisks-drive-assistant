import { afterEach, describe, expect, it, vi } from 'vitest';

/**
 * 桥接函数逐个走三种情形：没有后端（浏览器预览）、桌面调用成功、桌面调用失败。
 * 没有后端时要么给出默认值、要么给出明确提示，不能去调命令；
 * 调用失败时错误统一经 formatBackendError 转成 Error。命令名与参数由 bridge.test.ts 逐个核对。
 */

const transport = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('../transport', async (importOriginal) => ({ ...(await importOriginal<typeof import('../transport')>()), invoke: transport.invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }));

import * as bridge from '../bridge';

type W = Window & { __TAURI_INTERNALS__?: unknown };
const w = window as W;
type Fn = (...args: unknown[]) => Promise<unknown> | unknown;

// 万能参数与返回值：本身是空数组，取不存在的字段也得到空数组（各函数会对参数 / 结果做 map 等整理）。
const anything = (): unknown => new Proxy([] as unknown[], { get: (t, k) => (k in t ? Reflect.get(t, k) : anything()) });

const fns = Object.entries(bridge as unknown as Record<string, unknown>).filter((entry): entry is [string, Fn] => typeof entry[1] === 'function');
// 不经命令的工具函数与浏览器专用路径，由 bridge.test.ts 单独测。
const SKIP = new Set(['isTauriRuntime', 'waitForNextPaint', 'listenEngineEvents', 'openConsole', 'downloadHistoryCsv', 'saveTextFile', 'saveBinaryFile', 'saveExportFiles', 'buildXianyuExport']);
const call = (fn: Fn) => fn(anything(), anything(), anything(), anything());

afterEach(() => {
  delete w.__TAURI_INTERNALS__;
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

describe('桥接函数', () => {
  it('桌面：调用成功返回结果，失败时转成可读的 Error', async () => {
    w.__TAURI_INTERNALS__ = {};
    for (const [name, fn] of fns.filter(([n]) => !SKIP.has(n))) {
      transport.invoke.mockReset().mockImplementation(async () => anything());
      await expect(Promise.resolve(call(fn)), name).resolves.not.toThrow();
      // 参数为空时直接返回、不发命令的（如没有旧账号要导入）没有失败路径。
      if (transport.invoke.mock.calls.length === 0) continue;
      transport.invoke.mockReset().mockRejectedValue({ message: '后端坏了', stage: 's' });
      const error = await Promise.resolve(call(fn)).then(
        () => null,
        (e: unknown) => e,
      );
      // 多数转成 Error；登录窗口类原样抛出后端载荷（界面要读 stage / code 走二次验证）。
      expect((error as { message?: string } | null)?.message, name).toContain('后端坏了');
    }
  });

  it('没有后端：不调命令，给出默认值或明确提示', async () => {
    transport.invoke.mockReset().mockImplementation(async () => anything());
    for (const [name, fn] of fns.filter(([n]) => !SKIP.has(n))) {
      await Promise.resolve(call(fn)).catch((e: unknown) => expect(e, name).toBeInstanceOf(Error));
    }
    // 带桌面守卫的持久化与网络函数一个命令都不发。
    const guarded = ['list_provider_accounts_command', 'upsert_proxy_command', 'list_proxies_command', 'list_account_networks_command', 'save_batch_command', 'configure_backend_api_key_command'];
    const sent = transport.invoke.mock.calls.map(([command]) => command);
    for (const command of guarded) expect(sent).not.toContain(command);
    expect(await bridge.listProxies()).toEqual([]);
    expect(await bridge.listAccountNetworks()).toEqual({});
    await expect(bridge.upsertProxy('p', 'n', 'u')).rejects.toThrow('仅桌面端支持代理');
  });

  it('账号网络方式：有代理 ID 的代理记录按代理，其余按直连', async () => {
    w.__TAURI_INTERNALS__ = {};
    transport.invoke.mockResolvedValue([
      { accountId: 'a', networkMode: 'proxy', proxyId: 'p1' },
      { accountId: 'b', networkMode: 'proxy', proxyId: null },
      { accountId: 'c', networkMode: 'direct', proxyId: null },
    ]);
    expect(await bridge.listAccountNetworks()).toEqual({ a: { mode: 'proxy', proxyId: 'p1' }, b: { mode: 'direct' }, c: { mode: 'direct' } });
    transport.invoke.mockResolvedValue(undefined);
    await bridge.setAccountNetwork('a', { mode: 'direct' });
    expect(transport.invoke).toHaveBeenLastCalledWith('set_account_network_command', expect.objectContaining({ accountId: 'a' }));
  });

  it('桌面打开统计后台失败时给出可读错误', async () => {
    w.__TAURI_INTERNALS__ = {};
    transport.invoke.mockRejectedValue({ message: '没有默认浏览器' });
    await expect(bridge.openConsole()).rejects.toThrow('没有默认浏览器');
  });

  it('服务模式打开统计后台：弹窗被拦截时提示', async () => {
    (window as Window & { __YDISKS_TRANSPORT__?: string }).__YDISKS_TRANSPORT__ = 'http';
    transport.invoke.mockResolvedValue('https://console.example');
    vi.stubGlobal('open', vi.fn(() => null));
    await expect(bridge.openConsole()).rejects.toThrow('无法打开统计后台');
    delete (window as Window & { __YDISKS_TRANSPORT__?: string }).__YDISKS_TRANSPORT__;
  });
});
