//! 批次引擎的展示层 hook。
//!
//! 转存状态机已全部下沉到 Rust（`ydisks-core::engine`）：推进、限速、转存、短链、额度释放、
//! 归档与落库都在后台完成，关闭页面也不会中断。这里只做三件事：
//! 订阅引擎事件把批次 / 历史渲染出来；把用户操作转成引擎指令；
//! 把引擎的副作用通知（额度扣减 / 同步、账号失效）转给对应的界面域。

import { useEffect, useState } from 'react';

import {
  engineCancelBatch,
  engineContinueBatch,
  engineCreateBatch,
  enginePauseBatch,
  engineRetryBatch,
  engineRetryItem,
  engineSetAvailableShortLinks,
  engineSnapshot,
  listenEngineEvents,
} from '../lib/bridge';
import type { ToastState } from './useToast';
import type { BatchDraft, BatchRecord, HistoryRecord } from '../lib/types';

/** 确认弹窗状态：标题 / 消息 / 确认按钮文案 / 是否危险 / 确认回调。 */
export type ConfirmState = {
  title: string;
  message: string;
  confirmLabel: string;
  danger?: boolean;
  onConfirm: () => void;
};

/** 批次引擎域 hook 的注入依赖。 */
export interface BatchEngineDeps {
  /** Toast 反馈回调。 */
  setToast: (toast: ToastState | null) => void;
  /** 打开确认弹窗（取消批次时请求用户确认）。 */
  requestConfirm: (state: ConfirmState) => void;
  /** 批次创建后的导航回调（跳转到状态页）。 */
  onBatchCreated: () => void;
  /** 本地乐观扣减短链用量（引擎每创建一个短链通知一次）。 */
  deductQuotaLocally: (count: number) => void;
  /** 与线上同步短链额度（一个批次完成后调用）。 */
  syncQuotaFromBackend: () => Promise<void>;
  /** 引擎改动了网盘账号状态后，重新读取账号列表。 */
  reloadProviderAccounts: () => void;
  /** 当前后台剩余短链额度，用于释放 waiting_quota 项。 */
  availableShortLinks?: number;
}

/** 批次引擎域 hook 返回值。 */
export interface BatchEngine {
  batches: BatchRecord[];
  histories: HistoryRecord[];
  createBatch: (draft: BatchDraft) => void;
  pauseBatch: (batchId: string) => void;
  continueBatch: (batchId: string) => void;
  retryBatch: (batchId: string) => void;
  retryQueueItem: (batchId: string, itemId: string) => void;
  cancelBatch: (batchId: string) => void;
}

const errorMessage = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/**
 * 批次引擎域 hook。
 *
 * @param deps 跨域依赖（toast / 确认弹窗 / 路由 / 额度 / 账号刷新）
 */
export function useBatchEngine(deps: BatchEngineDeps): BatchEngine {
  const { setToast, requestConfirm, onBatchCreated, deductQuotaLocally, syncQuotaFromBackend, reloadProviderAccounts, availableShortLinks = 0 } = deps;
  const [batches, setBatches] = useState<BatchRecord[]>([]);
  const [histories, setHistories] = useState<HistoryRecord[]>([]);

  // 订阅引擎事件，并拉取一次快照（事件只在变化时推送）。
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void (async () => {
      try {
        unlisten = await listenEngineEvents({
          onState: setBatches,
          onHistory: setHistories,
          onShortLinkCreated: deductQuotaLocally,
          onBatchCompleted: () => void syncQuotaFromBackend(),
          onAccountsChanged: reloadProviderAccounts,
          onError: (message) => setToast({ message, tone: 'danger' }),
        });
        if (disposed) {
          unlisten();
          return;
        }
        const snapshot = await engineSnapshot();
        if (!disposed) {
          setBatches(snapshot.batches);
          setHistories(snapshot.histories);
        }
      } catch (error) {
        console.warn('连接转存引擎失败', error);
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
    // 回调均为稳定引用或仅在挂载时读取一次，订阅只建立一次。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 后台额度变化时通知引擎，额度恢复后由引擎释放等待额度的资源。
  useEffect(() => {
    void engineSetAvailableShortLinks(availableShortLinks).catch(() => undefined);
  }, [availableShortLinks]);

  const command = (action: () => Promise<unknown>, failure: string) => {
    void action().catch((error) => setToast({ message: `${failure}：${errorMessage(error)}`, tone: 'danger' }));
  };

  const createBatch = (draft: BatchDraft) => {
    void engineCreateBatch(draft)
      .then(() => onBatchCreated())
      .catch((error) => setToast({ message: `创建批次失败：${errorMessage(error)}`, tone: 'danger' }));
  };

  const cancelBatch = (batchId: string) => {
    const batch = batches.find((item) => item.id === batchId);
    if (!batch) {
      return;
    }
    requestConfirm({
      title: '取消批次',
      message: `确认取消当前批次？已完成 ${batch.completed}/${batch.total} 条，未完成项将标记为失败并转入历史记录。`,
      confirmLabel: '取消批次',
      danger: true,
      onConfirm: () => {
        void engineCancelBatch(batchId)
          .then(() => setToast({ message: '批次已取消', tone: 'info' }))
          .catch(() => setToast({ message: '取消失败：无法安全归档批次', tone: 'danger' }));
      },
    });
  };

  return {
    batches,
    histories,
    createBatch,
    pauseBatch: (batchId) => command(() => enginePauseBatch(batchId), '暂停失败'),
    continueBatch: (batchId) => command(() => engineContinueBatch(batchId), '继续失败'),
    retryBatch: (batchId) => command(() => engineRetryBatch(batchId), '重试失败'),
    retryQueueItem: (batchId, itemId) => command(() => engineRetryItem(batchId, itemId), '重试失败'),
    cancelBatch,
  };
}
