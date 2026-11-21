//! 代理池与账号网络方式域：持有代理列表与「账号 → 网络方式」映射。
//!
//! 代理地址（含密码）只存在于 Rust 侧，这里只有脱敏展示。浏览器开发模式下均为空。

import { useCallback, useEffect, useState } from 'react';

import {
  deleteProxy,
  listAccountNetworks,
  listProxies,
  setAccountNetwork,
  upsertProxy,
} from '../lib/bridge';
import { formatBackendError } from '../lib/format';
import type { AccountNetworkChoice, ProxyOption } from '../lib/types';
import type { ToastState } from './useToast';

export interface ProxyPool {
  proxies: ProxyOption[];
  /** accountId → 网络方式；缺省视为直连。 */
  accountNetworks: Record<string, AccountNetworkChoice>;
  /** 新增代理并返回它（地址无效时抛错，调用方展示）。 */
  addProxy: (name: string, url: string) => Promise<ProxyOption>;
  removeProxy: (id: string) => Promise<void>;
  /** 保存账号网络方式；账号须已写入数据库。 */
  changeAccountNetwork: (accountId: string, choice: AccountNetworkChoice) => Promise<void>;
  refresh: () => Promise<void>;
}

const newProxyId = () => `proxy-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;

export function useProxyPool(setToast: (toast: ToastState | null) => void): ProxyPool {
  const [proxies, setProxies] = useState<ProxyOption[]>([]);
  const [accountNetworks, setAccountNetworks] = useState<Record<string, AccountNetworkChoice>>({});

  const refresh = useCallback(async () => {
    try {
      const [nextProxies, nextNetworks] = await Promise.all([listProxies(), listAccountNetworks()]);
      setProxies(nextProxies);
      setAccountNetworks(nextNetworks);
    } catch (error) {
      setToast({ message: `读取代理设置失败：${formatBackendError(error)}`, tone: 'danger' });
    }
  }, [setToast]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const addProxy = useCallback(async (name: string, url: string) => {
    const created = await upsertProxy(newProxyId(), name, url);
    setProxies((current) => [...current, created]);
    return created;
  }, []);

  const removeProxy = useCallback(async (id: string) => {
    await deleteProxy(id);
    setProxies((current) => current.filter((item) => item.id !== id));
    // 后端会把引用该代理的账号恢复为直连，这里同步本地映射。
    setAccountNetworks((current) => Object.fromEntries(
      Object.entries(current).map(([accountId, choice]) => [
        accountId,
        choice.mode === 'proxy' && choice.proxyId === id ? { mode: 'direct' as const } : choice,
      ]),
    ));
  }, []);

  const changeAccountNetwork = useCallback(async (accountId: string, choice: AccountNetworkChoice) => {
    await setAccountNetwork(accountId, choice);
    setAccountNetworks((current) => ({ ...current, [accountId]: choice }));
  }, []);

  return { proxies, accountNetworks, addProxy, removeProxy, changeAccountNetwork, refresh };
}
