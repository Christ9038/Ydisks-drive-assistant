//! 应用上下文：向扩展页面暴露 App 持有的数据与能力。
//!
//! 同为**公开 API**。刻意不暴露 API Key 原值（前端本就不持有，仅有 `hasApiKey`）。

import { createContext, useContext } from 'react';

import type { ConfirmState } from './hooks/useBatchEngine';
import type { ToastState } from './hooks/useToast';
import type { BatchDraft, BatchRecord, DomainOption, QuotaState, ThemeMode, YdisksAccountOption } from './lib/types';
import type { PageKey, ProviderAccount, ShortLinkTarget } from './types';

/** Ydisks 后台资产与额度（API Key 检测成功后加载；未连接时为空列表 / 零额度）。 */
export interface BackendContextValue {
  /** 后台推广账号（含网盘类型名，可用 `providerOfAccountTypeName` 按平台筛选）。 */
  ydisksAccounts: YdisksAccountOption[];
  /** 可用短链域名。 */
  domainOptions: DomainOption[];
  /** 短链渠道（未填域名，调用方按域名选项补齐）。 */
  shortlinkOptions: ShortLinkTarget[];
  /** 短链额度。 */
  quota: QuotaState;
  /** 本地乐观扣减已用短链数（创建短链成功后调用）。 */
  deductQuotaLocally: (count: number) => void;
  /** 从后台同步真实额度（一批操作结束后调用）。 */
  syncQuotaFromBackend: () => void;
}

export interface AppContextValue {
  providerAccounts: ProviderAccount[];
  updateProviderAccount: (accountId: string, updater: (account: ProviderAccount) => ProviderAccount) => void;
  batches: BatchRecord[];
  /** 以与"任务"页相同的流程创建批次（创建后会跳转到状态页）。 */
  createBatch: (draft: BatchDraft) => void;
  hasApiKey: boolean;
  themeMode: ThemeMode;
  setToast: (toast: ToastState | null) => void;
  requestConfirm: (state: ConfirmState) => void;
  /** 切换页面（内置页面键或扩展页面键）。 */
  navigate: (pageKey: PageKey) => void;
  /** 当前页面键（只读；全局扩展可据此避免重复提示）。 */
  activePage: PageKey;
  /** Ydisks 后台资产与额度。 */
  backend: BackendContextValue;
}

export const AppContext = createContext<AppContextValue | null>(null);

/** 在扩展页面 / 设置面板中读取应用上下文；在 `App` 之外调用会抛错。 */
export function useAppContext(): AppContextValue {
  const value = useContext(AppContext);
  if (!value) {
    throw new Error('useAppContext 只能在 <App> 内部使用');
  }
  return value;
}
