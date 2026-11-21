import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));

import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { listen as tauriListen } from '@tauri-apps/api/event';
import { NATIVE_COMMANDS, UNAUTHORIZED_EVENT, hasBackend, hasNativeUi, invoke, isHttpShell, isTauriShell, listen } from '../transport';

type W = Record<string, unknown>;
const w = () => window as unknown as W;
const setShell = (shell: 'none' | 'tauri' | 'http') => {
  delete w().__TAURI_INTERNALS__;
  delete w().__YDISKS_TRANSPORT__;
  if (shell === 'tauri') w().__TAURI_INTERNALS__ = {};
  if (shell === 'http') w().__YDISKS_TRANSPORT__ = 'http';
};

beforeEach(() => {
  vi.clearAllMocks();
  setShell('none');
});
afterEach(() => {
  setShell('none');
  vi.unstubAllGlobals();
});

describe('环境判断', () => {
  it('区分浏览器预览 / 桌面 / 服务', () => {
    expect([hasBackend(), hasNativeUi(), isTauriShell(), isHttpShell()]).toEqual([false, false, false, false]);
    setShell('tauri');
    expect([hasBackend(), hasNativeUi(), isTauriShell(), isHttpShell()]).toEqual([true, true, true, false]);
    setShell('http');
    expect([hasBackend(), hasNativeUi(), isTauriShell(), isHttpShell()]).toEqual([true, false, false, true]);
  });
});

describe('桌面传输', () => {
  beforeEach(() => setShell('tauri'));

  it('核心命令走通用入口，参数带上命令名', async () => {
    vi.mocked(tauriInvoke).mockResolvedValue({ ok: 1 });
    await expect(invoke('list_proxies_command')).resolves.toEqual({ ok: 1 });
    expect(tauriInvoke).toHaveBeenCalledWith('core_invoke_command', { name: 'list_proxies_command', args: {} });
    await invoke('engine_pause_batch_command', { batchId: 'B-1' });
    expect(tauriInvoke).toHaveBeenLastCalledWith('core_invoke_command', { name: 'engine_pause_batch_command', args: { batchId: 'B-1' } });
  });

  it('原生命令保持各自的 Tauri 命令', async () => {
    vi.mocked(tauriInvoke).mockResolvedValue(null);
    for (const name of NATIVE_COMMANDS) {
      await invoke(name, { x: 1 });
      expect(tauriInvoke).toHaveBeenLastCalledWith(name, { x: 1 });
    }
  });

  it('事件走 Tauri 事件', async () => {
    const off = vi.fn();
    vi.mocked(tauriListen).mockResolvedValue(off);
    const handler = vi.fn();
    await expect(listen('engine-state', handler)).resolves.toBe(off);
    expect(tauriListen).toHaveBeenCalledWith('engine-state', handler);
  });
});

describe('HTTP 传输', () => {
  beforeEach(() => setShell('http'));
  const respond = (status: number, body: string, statusText = '') =>
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue({ ok: status < 400, status, statusText, text: () => Promise.resolve(body) }));

  it('POST /api/invoke/{name}，返回 JSON 结果', async () => {
    respond(200, '{"a":1}');
    await expect(invoke('engine_snapshot_command')).resolves.toEqual({ a: 1 });
    expect(fetch).toHaveBeenCalledWith('/api/invoke/engine_snapshot_command', expect.objectContaining({ method: 'POST', body: '{}', credentials: 'same-origin' }));
    respond(200, '');
    await expect(invoke('delete_proxy_command', { id: 'p' })).resolves.toBeNull();
    expect(JSON.parse((vi.mocked(fetch).mock.calls[0][1] as RequestInit).body as string)).toEqual({ id: 'p' });
    respond(200, 'not json');
    await expect(invoke('x')).resolves.toBeNull();
  });

  it('错误体原样抛出（供 formatBackendError 使用）', async () => {
    respond(400, '{"stage":"invoke","code":-400,"message":"参数无效"}');
    await expect(invoke('x')).rejects.toEqual({ stage: 'invoke', code: -400, message: '参数无效' });
  });

  it('非 JSON 错误体与网络失败归一化', async () => {
    respond(502, 'bad gateway', 'Bad Gateway');
    await expect(invoke('x')).rejects.toEqual({ stage: 'http', code: 502, message: 'bad gateway' });
    respond(500, '', 'Server Error');
    await expect(invoke('x')).rejects.toEqual({ stage: 'http', code: 500, message: 'Server Error' });
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new Error('offline')));
    await expect(invoke('x')).rejects.toEqual({ stage: 'http', code: -1, message: 'offline' });
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue('boom'));
    await expect(invoke('x')).rejects.toEqual({ stage: 'http', code: -1, message: 'boom' });
  });

  it('401 触发未授权事件', async () => {
    const seen = vi.fn();
    window.addEventListener(UNAUTHORIZED_EVENT, seen);
    respond(401, '{"stage":"auth","code":401,"message":"请登录"}');
    await expect(invoke('x')).rejects.toMatchObject({ code: 401 });
    expect(seen).toHaveBeenCalled();
    window.removeEventListener(UNAUTHORIZED_EVENT, seen);
  });

  it('原生命令在服务模式直接拒绝', async () => {
    respond(200, '{}');
    await expect(invoke('save_text_file_command')).rejects.toMatchObject({ code: -501 });
    expect(fetch).not.toHaveBeenCalled();
  });

  it('SSE：多个订阅共用一个连接，全部取消后关闭', async () => {
    const listeners = new Map<string, Set<(e: Event) => void>>();
    const close = vi.fn();
    const created: unknown[] = [];
    class FakeSource {
      constructor(public url: string) { created.push(this); }
      addEventListener(n: string, f: (e: Event) => void) { (listeners.get(n) ?? listeners.set(n, new Set()).get(n)!).add(f); }
      removeEventListener(n: string, f: (e: Event) => void) { listeners.get(n)?.delete(f); }
      close = close;
    }
    vi.stubGlobal('EventSource', FakeSource);
    const a = vi.fn();
    const b = vi.fn();
    const offA = await listen('engine-state', a);
    const offB = await listen('engine-history', b);
    expect(created).toHaveLength(1);
    expect((created[0] as FakeSource).url).toBe('/api/events');
    listeners.get('engine-state')!.forEach((f) => f({ data: '[1]' } as MessageEvent));
    expect(a).toHaveBeenCalledWith({ payload: [1] });
    listeners.get('engine-history')!.forEach((f) => f({ data: '{bad' } as MessageEvent)); // 解析失败被忽略
    expect(b).not.toHaveBeenCalled();
    offA();
    expect(close).not.toHaveBeenCalled();
    offB();
    expect(close).toHaveBeenCalledTimes(1);
    await listen('engine-state', a); // 关闭后再订阅会新建连接
    expect(created).toHaveLength(2);
  });
});
