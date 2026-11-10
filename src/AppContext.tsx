//! 应用上下文：向扩展页面暴露 App 持有的数据与能力。
//!
//! 同为**公开 API**。刻意不暴露 API Key 原值（前端本就不持有，仅有 `hasApiKey`）。

import { createContext, useContext } from 'react';

import type { ConfirmState } from './hooks/useBatchEngine';
import type { ToastState } from './hooks/useToast';
import type { BatchDraft, BatchRecord, ThemeMode } from './lib/types';
import type { PageKey, ProviderAccount } from './types';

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
