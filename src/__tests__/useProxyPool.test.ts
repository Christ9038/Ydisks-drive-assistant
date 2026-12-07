import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const bridge = vi.hoisted(() => ({
  listProxies: vi.fn(),
  listAccountNetworks: vi.fn(),
  upsertProxy: vi.fn(),
  deleteProxy: vi.fn(),
  setAccountNetwork: vi.fn(),
}));
vi.mock('../lib/bridge', () => bridge);

import { useProxyPool } from '../hooks/useProxyPool';

const p1 = { id: 'p1', name: '一号', maskedUrl: 'http://h:1' };

beforeEach(() => {
  vi.clearAllMocks();
  bridge.listProxies.mockResolvedValue([p1]);
  bridge.listAccountNetworks.mockResolvedValue({ a: { mode: 'proxy', proxyId: 'p1' }, b: { mode: 'proxy', proxyId: 'p2' }, c: { mode: 'direct' } });
  bridge.upsertProxy.mockImplementation(async (id: string, name: string) => ({ id, name, maskedUrl: 'x' }));
  bridge.deleteProxy.mockResolvedValue(undefined);
  bridge.setAccountNetwork.mockResolvedValue(undefined);
});

describe('useProxyPool（代理池与账号网络方式）', () => {
  it('启动读取；新增代理生成新 ID；删除代理时引用它的账号回到直连；保存账号网络方式', async () => {
    // setToast 要是稳定引用（真实调用方如此），否则每次渲染都会重新读取。
    const setToast = vi.fn();
    const { result } = renderHook(() => useProxyPool(setToast));
    await waitFor(() => expect(result.current.proxies).toEqual([p1]));

    let created: { id: string } | undefined;
    await act(async () => {
      created = await result.current.addProxy('二号', 'socks5://h:2');
    });
    expect(created?.id).toMatch(/^proxy-[0-9a-z]+-[0-9a-z]+$/);
    expect(bridge.upsertProxy).toHaveBeenCalledWith(created?.id, '二号', 'socks5://h:2');
    expect(result.current.proxies.map((p) => p.id)).toEqual(['p1', created?.id]);

    await act(() => result.current.removeProxy('p1'));
    expect(bridge.deleteProxy).toHaveBeenCalledWith('p1');
    expect(result.current.proxies.map((p) => p.id)).toEqual([created?.id]);
    expect(result.current.accountNetworks).toEqual({ a: { mode: 'direct' }, b: { mode: 'proxy', proxyId: 'p2' }, c: { mode: 'direct' } });

    await act(() => result.current.changeAccountNetwork('c', { mode: 'proxy', proxyId: 'p2' }));
    expect(bridge.setAccountNetwork).toHaveBeenCalledWith('c', { mode: 'proxy', proxyId: 'p2' });
    expect(result.current.accountNetworks.c).toEqual({ mode: 'proxy', proxyId: 'p2' });
  });

  it('读取失败提示；保存失败抛给调用方且不改本地状态', async () => {
    bridge.listProxies.mockRejectedValue(new Error('数据库被锁'));
    const setToast = vi.fn();
    const { result } = renderHook(() => useProxyPool(setToast));
    await waitFor(() => expect(setToast).toHaveBeenCalledWith({ message: '读取代理设置失败：数据库被锁', tone: 'danger' }));
    bridge.upsertProxy.mockRejectedValue(new Error('地址无效'));
    await expect(result.current.addProxy('x', 'bad')).rejects.toThrow('地址无效');
    bridge.setAccountNetwork.mockRejectedValue(new Error('账号不存在'));
    await expect(result.current.changeAccountNetwork('z', { mode: 'direct' })).rejects.toThrow('账号不存在');
    expect(result.current.proxies).toEqual([]);
    expect(result.current.accountNetworks).toEqual({});
  });
});
