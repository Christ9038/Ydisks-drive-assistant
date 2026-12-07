import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const bridge = vi.hoisted(() => ({
  engineSnapshot: vi.fn(),
  engineCreateBatch: vi.fn(),
  enginePauseBatch: vi.fn(),
  engineContinueBatch: vi.fn(),
  engineRetryBatch: vi.fn(),
  engineRetryItem: vi.fn(),
  engineCancelBatch: vi.fn(),
  engineSetAvailableShortLinks: vi.fn(),
  listenEngineEvents: vi.fn(),
}));
vi.mock('../lib/bridge', () => bridge);

import { useBatchEngine, type BatchEngineDeps } from '../hooks/useBatchEngine';
import type { BatchDraft, BatchRecord, HistoryRecord } from '../lib/types';

type Listeners = Parameters<typeof bridge.listenEngineEvents>[0];
let listeners: Listeners;
const unlisten = vi.fn();

const batch = (over: Partial<BatchRecord> = {}): BatchRecord => ({
  id: 'B-1', status: 'running', provider: 'quark', providerAccountName: 'a', ydisksAccountId: '', ydisksAccountName: '',
  targetFolderRef: 'r', shortLinkTargetCount: 0, total: 2, completed: 1, currentIndex: 2, retrying: 0, waitingQuota: 0,
  progress: 50, currentStep: '', createdAt: '', updatedAt: '', localEngine: true, items: [], logs: [], shortLinkTargets: [], ...over,
});

const makeDeps = (over: Partial<BatchEngineDeps> = {}): BatchEngineDeps => ({
  setToast: vi.fn(),
  requestConfirm: vi.fn(),
  onBatchCreated: vi.fn(),
  deductQuotaLocally: vi.fn(),
  syncQuotaFromBackend: vi.fn().mockResolvedValue(undefined),
  reloadProviderAccounts: vi.fn(),
  availableShortLinks: 7,
  ...over,
});

beforeEach(() => {
  vi.clearAllMocks();
  bridge.engineSnapshot.mockResolvedValue({ batches: [batch()], histories: [] });
  bridge.listenEngineEvents.mockImplementation(async (l: Listeners) => {
    listeners = l;
    return unlisten;
  });
  for (const name of ['engineCreateBatch', 'enginePauseBatch', 'engineContinueBatch', 'engineRetryBatch', 'engineRetryItem', 'engineCancelBatch', 'engineSetAvailableShortLinks'] as const) {
    bridge[name].mockResolvedValue(undefined);
  }
});

describe('useBatchEngine（Rust 引擎的展示层）', () => {
  it('启动时拉取快照并渲染，事件推送后更新', async () => {
    const { result } = renderHook(() => useBatchEngine(makeDeps()));
    await waitFor(() => expect(result.current.batches).toHaveLength(1));
    act(() => listeners.onState([batch({ id: 'B-2' }), batch()]));
    expect(result.current.batches.map((b) => b.id)).toEqual(['B-2', 'B-1']);
    const history = { id: 'H-1', status: 'success' } as HistoryRecord;
    act(() => listeners.onHistory([history]));
    expect(result.current.histories).toEqual([history]);
  });

  it('把引擎副作用通知转给额度 / 账号 / toast', async () => {
    const deps = makeDeps();
    renderHook(() => useBatchEngine(deps));
    await waitFor(() => expect(bridge.listenEngineEvents).toHaveBeenCalled());
    act(() => listeners.onShortLinkCreated(1));
    expect(deps.deductQuotaLocally).toHaveBeenCalledWith(1);
    act(() => listeners.onBatchCompleted());
    expect(deps.syncQuotaFromBackend).toHaveBeenCalled();
    act(() => listeners.onAccountsChanged());
    expect(deps.reloadProviderAccounts).toHaveBeenCalled();
    act(() => listeners.onError('归档失败'));
    expect(deps.setToast).toHaveBeenCalledWith({ message: '归档失败', tone: 'danger' });
  });

  it('额度变化时通知引擎', async () => {
    const { rerender } = renderHook(({ n }) => useBatchEngine(makeDeps({ availableShortLinks: n })), { initialProps: { n: 3 } });
    await waitFor(() => expect(bridge.engineSetAvailableShortLinks).toHaveBeenCalledWith(3));
    rerender({ n: 9 });
    await waitFor(() => expect(bridge.engineSetAvailableShortLinks).toHaveBeenCalledWith(9));
  });

  it('创建批次成功后导航，失败时提示', async () => {
    const deps = makeDeps();
    const { result } = renderHook(() => useBatchEngine(deps));
    await act(async () => result.current.createBatch({} as BatchDraft));
    await waitFor(() => expect(deps.onBatchCreated).toHaveBeenCalled());
    bridge.engineCreateBatch.mockRejectedValueOnce(new Error('db: 写入失败'));
    await act(async () => result.current.createBatch({} as BatchDraft));
    await waitFor(() => expect(deps.setToast).toHaveBeenCalledWith({ message: '创建批次失败：db: 写入失败', tone: 'danger' }));
  });

  it('暂停 / 继续 / 重试转成引擎指令，失败有提示', async () => {
    const deps = makeDeps();
    const { result } = renderHook(() => useBatchEngine(deps));
    act(() => result.current.pauseBatch('B-1'));
    act(() => result.current.continueBatch('B-1'));
    act(() => result.current.retryBatch('B-1'));
    act(() => result.current.retryQueueItem('B-1', 'I-1'));
    expect(bridge.enginePauseBatch).toHaveBeenCalledWith('B-1');
    expect(bridge.engineContinueBatch).toHaveBeenCalledWith('B-1');
    expect(bridge.engineRetryBatch).toHaveBeenCalledWith('B-1');
    expect(bridge.engineRetryItem).toHaveBeenCalledWith('B-1', 'I-1');
    bridge.enginePauseBatch.mockRejectedValueOnce(new Error('x'));
    act(() => result.current.pauseBatch('B-1'));
    await waitFor(() => expect(deps.setToast).toHaveBeenCalledWith({ message: '暂停失败：x', tone: 'danger' }));
  });

  it('取消批次先确认，确认后才调用引擎', async () => {
    const deps = makeDeps();
    const { result } = renderHook(() => useBatchEngine(deps));
    await waitFor(() => expect(result.current.batches).toHaveLength(1));
    act(() => result.current.cancelBatch('missing'));
    expect(deps.requestConfirm).not.toHaveBeenCalled();
    act(() => result.current.cancelBatch('B-1'));
    const confirm = (deps.requestConfirm as ReturnType<typeof vi.fn>).mock.calls[0][0];
    expect(confirm.message).toContain('已完成 1/2 条');
    expect(bridge.engineCancelBatch).not.toHaveBeenCalled();
    await act(async () => confirm.onConfirm());
    expect(bridge.engineCancelBatch).toHaveBeenCalledWith('B-1');
    await waitFor(() => expect(deps.setToast).toHaveBeenCalledWith({ message: '批次已取消', tone: 'info' }));
    bridge.engineCancelBatch.mockRejectedValueOnce(new Error('db'));
    await act(async () => confirm.onConfirm());
    await waitFor(() => expect(deps.setToast).toHaveBeenCalledWith({ message: '取消失败：无法安全归档批次', tone: 'danger' }));
  });

  it('卸载时取消订阅', async () => {
    const { unmount } = renderHook(() => useBatchEngine(makeDeps()));
    await waitFor(() => expect(bridge.engineSnapshot).toHaveBeenCalled());
    unmount();
    expect(unlisten).toHaveBeenCalled();
  });

  it('连不上引擎只记日志；通知引擎可用额度失败忽略', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    bridge.listenEngineEvents.mockRejectedValue(new Error('引擎未启动'));
    bridge.engineSetAvailableShortLinks.mockRejectedValue(new Error('x'));
    const { result } = renderHook(() => useBatchEngine(makeDeps()));
    await waitFor(() => expect(warn).toHaveBeenCalledWith('连接转存引擎失败', expect.any(Error)));
    expect(bridge.engineSetAvailableShortLinks).toHaveBeenCalledWith(7);
    expect(result.current.batches).toEqual([]);
    warn.mockRestore();
  });
});
