import {
  FileInput,
  History,
  KeyRound,
  ListChecks,
  Menu,
  Settings,
  Trash2,
  XCircle,
} from 'lucide-react';
import { listen } from './lib/transport';
import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { LucideIcon } from 'lucide-react';
import { CorePageKey, PageKey, ProviderAccount, ProviderKey, ProviderStatus } from './types';
import { AppContext, type AppContextValue } from './AppContext';
import { liteExtensions, type AppExtensions } from './extensions';
import {
  providerAccountsStorageKey,
  defaultTransferIntervals,
  legacyDemoProviderAccountIds,
  providerLabels,
} from './lib/constants';
import {
  isProviderAccountUsable,
  isXunleiAuthorizationPendingMessage,
  isCredentialErrorMessage,
  isAwaitingProviderLogin,
  providerAccountLabel,
} from './lib/guards';
import { formatBackendError } from './lib/format';
import { createProviderAccount } from './lib/engine';
import {
  loadStoredProviderAccounts,
  loadLegacyBusinessSettings,
  clearLegacyBusinessSettings,
  normalizeTransferIntervals,
} from './lib/storage';
import {
  isTauriRuntime,
  openProviderLogin,
  captureProviderLogin,
  checkProviderLogin,
  listProviderAccountsFromDb,
  upsertProviderAccountToDb,
  deleteProviderAccountFromDb,
  importLegacyAccountsToDb,
  loadBusinessSettings,
  importLegacyBusinessSettings,
  saveTransferIntervals,
  clearProviderCredentialInDb,
  saveProviderCredential,
  openLogDir as openLogDirBridge,
  downloadHistoryCsv,
  openConsole as openConsoleBridge,
} from './lib/bridge';
import {
  ConfirmDialog,
  CookiePasteModal,
  XunleiQrModal,
  XunleiPasswordModal,
} from './components/modals';
import { TasksPage } from './pages/TasksPage';
import { StatusPage } from './pages/StatusPage';
import { HistoryPage } from './pages/HistoryPage';
import { SettingsPage } from './pages/SettingsPage';
import { useThemeMode } from './hooks/useThemeMode';
import { useToast } from './hooks/useToast';
import { useCookieModal } from './hooks/useCookieModal';
import { useApiConnection, type ApiConnectionStatus } from './hooks/useApiConnection';
import { useProxyPool } from './hooks/useProxyPool';
import { useXunleiLogin } from './hooks/useXunleiLogin';
import { useBatchEngine, type ConfirmState } from './hooks/useBatchEngine';
import type { ToastState } from './hooks/useToast';

// 重新导出供测试与外部消费的组件，保持 `../App` 公共 API 稳定。
export { SelectField, ThemeModeControl } from './components/ui';
export { ConfirmDialog } from './components/modals';
import type {
  RustQuarkLoginResult,
  RustProviderLoginEvent,
  HistoryRecord,
  TransferIntervalSettings,
  AccountNetworkChoice,
} from './lib/types';

const corePrimaryPages: CorePageKey[] = ['tasks', 'status', 'history'];

type PageMetaEntry = { label: string; icon: LucideIcon; subtitle?: string };

const corePageMeta: Record<CorePageKey, PageMetaEntry> = {
  tasks: { label: '任务', icon: FileInput, subtitle: '批量转存分享链接，并按需登记 Ydisks 短链' },
  status: { label: '状态', icon: ListChecks, subtitle: '查看运行中、排队中与已暂停的批次' },
  history: { label: '历史记录', icon: History, subtitle: '已完成与失败的批次，可导出 CSV' },
  settings: { label: '设置', icon: Settings, subtitle: '网盘账号、后台连接、风控与外观' },
};

const apiConnectionLabels: Record<ApiConnectionStatus, string> = {
  idle: '待检测',
  checking: '检测中',
  connected: '已连接',
  failed: '未连接',
};

const apiConnectionTones: Record<ApiConnectionStatus, 'success' | 'warning' | 'danger' | 'info'> = {
  idle: 'warning',
  checking: 'info',
  connected: 'success',
  failed: 'danger',
};

// Tauri 桥接层（invoke 包装 / 持久化 / 后台 API / 导出）已抽离至 src/lib/bridge.ts。

/**
 * 桌面助手入口：UI 负责展示与任务操作，后台资产和链接创建优先交给 Rust 侧。
 */
function App({ extensions = liteExtensions }: { extensions?: AppExtensions } = {}) {
  const [activePage, setActivePage] = useState<PageKey>('tasks');
  const [dedupeEnabled, setDedupeEnabled] = useState(true);
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const { themeMode, setThemeMode } = useThemeMode();
  const [transferIntervals, setTransferIntervals] = useState<TransferIntervalSettings>({ ...defaultTransferIntervals });
  const transferSettingsRevisionRef = useRef(0);
  const desktopRuntime = isTauriRuntime();
  const [providerAccounts, setProviderAccounts] = useState<ProviderAccount[]>([]);
  const [accountsHydrated, setAccountsHydrated] = useState(!desktopRuntime);
  const [confirmState, setConfirmState] = useState<ConfirmState | null>(null);
  const { toast, setToast } = useToast();
  const proxyPool = useProxyPool(setToast);
  const {
    apiKey,
    hasApiKey,
    apiConnectionStatus,
    apiError,
    quotaState,
    ydisksAccounts,
    domainOptions,
    shortlinkOptions,
    detectApiKey: handleDetectApiKey,
    setApiKeyDraft,
    clearApiKeyImmediately,
    deductQuotaLocally,
    syncQuotaFromBackend,
  } = useApiConnection(setToast);

  const externalCredentials = extensions.credentials === 'external';
  const apiKeySaved = apiConnectionStatus === 'connected' && hasApiKey;
  const apiStatusLabel = hasApiKey ? apiConnectionLabels[apiConnectionStatus] : '未连接';
  const apiStatusTone = hasApiKey ? apiConnectionTones[apiConnectionStatus] : 'danger';
  const apiStatusTitle = apiConnectionStatus === 'failed' && apiError ? apiError : undefined;
  const extensionPages = useMemo(() => extensions.pages ?? [], [extensions.pages]);
  // 导航：内置主导航在前，扩展 primary 页紧随其后；footer 扩展页排在设置按钮之前。
  const navPages = useMemo(() => {
    const byOrder = (a: { order?: number }, b: { order?: number }) => (a.order ?? 0) - (b.order ?? 0);
    const extensionNav = (placement: 'primary' | 'footer') => extensionPages
      .filter((entry) => (entry.placement ?? 'primary') === placement)
      .sort(byOrder)
      .map((entry): { key: PageKey } & PageMetaEntry => ({ key: entry.key, label: entry.label, icon: entry.icon }));
    return {
      primary: [
        ...corePrimaryPages.map((key) => ({ key: key as PageKey, ...corePageMeta[key] })),
        ...extensionNav('primary'),
      ],
      footer: extensionNav('footer'),
    };
  }, [extensionPages]);
  const currentExtension = extensionPages.find((entry) => entry.key === activePage);
  const contextPanel = currentExtension?.panel?.() ?? null;
  const [statusText, setStatusText] = useState<string | null>(null);
  const currentMeta: PageMetaEntry = corePageMeta[activePage as CorePageKey]
    ?? extensionPages.find((entry) => entry.key === activePage)
    ?? corePageMeta.tasks;
  const connectedAccountCount = providerAccounts.filter(isProviderAccountUsable).length;

  // 启动时从 SQLite 加载账号；若 DB 为空且 localStorage 仍有旧数据则一次性迁移。
  useEffect(() => {
    if (!isTauriRuntime()) {
      return undefined;
    }
    let cancelled = false;
    void (async () => {
      try {
        const dbAccounts = await listProviderAccountsFromDb();
        if (cancelled) {
          return;
        }
        if (dbAccounts.length === 0) {
          const legacy = loadStoredProviderAccounts();
          if (legacy.length > 0) {
            await importLegacyAccountsToDb(legacy);
            window.localStorage.removeItem(providerAccountsStorageKey);
            const migrated = await listProviderAccountsFromDb();
            if (!cancelled) {
              setProviderAccounts(migrated);
            }
            return;
          }
        }
        setProviderAccounts((current) => {
          if (current.length === 0) return dbAccounts;
          const currentIds = new Set(current.map((account) => account.id));
          return [...current, ...dbAccounts.filter((account) => !currentIds.has(account.id))];
        });
      } catch (error) {
        console.warn('加载网盘账号失败', error);
        setToast({ message: '加载网盘账号失败，已暂停账号数据同步', tone: 'danger' });
      } finally {
        if (!cancelled) {
          setAccountsHydrated(true);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  // 账号展示元数据变更时同步到 SQLite；浏览器开发模式不持久化业务数据。
  const knownAccountIdsRef = useRef<Set<string>>(new Set());
  const accountWriteQueueRef = useRef<Promise<void>>(Promise.resolve());
  useEffect(() => {
    if (!accountsHydrated) {
      return;
    }
    const realAccounts = providerAccounts.filter((account) => !legacyDemoProviderAccountIds.has(account.id));
    if (realAccounts.length !== providerAccounts.length) {
      setProviderAccounts(realAccounts);
      return;
    }
    if (!isTauriRuntime()) return;
    const currentIds = new Set(realAccounts.map((account) => account.id));
    accountWriteQueueRef.current = accountWriteQueueRef.current.catch(() => undefined).then(async () => {
      try {
        for (const account of realAccounts) {
          await upsertProviderAccountToDb(account);
        }
        for (const previousId of knownAccountIdsRef.current) {
          if (!currentIds.has(previousId)) {
            await deleteProviderAccountFromDb(previousId);
          }
        }
        knownAccountIdsRef.current = currentIds;
      } catch (error) {
        console.warn('同步网盘账号失败', error);
      }
    });
  }, [accountsHydrated, providerAccounts]);

  useEffect(() => {
    if (!isTauriRuntime()) {
      return undefined;
    }

    let unlisten: (() => void) | undefined;
    void listen<RustProviderLoginEvent>('provider-login-complete', (event) => {
      const { accountId, provider, result } = event.payload;
      setProviderAccounts((current) => current.map((account) => (
        account.id === accountId
          ? {
              ...account,
              hasCredential: result.hasCredential,
              status: 'connected',
              loginName: result.loginName || `${providerLabels[provider]}已登录账号`,
              pendingReason: undefined,
              lastChecked: '刚刚',
            }
          : account
      )));
      setToast({ message: `${providerLabels[provider]}账号已登录`, tone: 'success' });
    }).then((dispose) => {
      unlisten = dispose;
    });

    return () => {
      unlisten?.();
    };
  }, []);

  // 以下三个回调只触及 state setter，保持引用稳定，供 AppContext 使用而不引发无谓重渲染。
  const selectPage = useCallback((pageKey: PageKey) => {
    setActivePage(pageKey);
    setSidebarOpen(false);
  }, []);

  const requestConfirm = useCallback((state: ConfirmState) => {
    setConfirmState(state);
  }, []);

  const updateProviderAccount = useCallback((accountId: string, updater: (account: ProviderAccount) => ProviderAccount) => {
    setProviderAccounts((current) => current.map((account) => account.id === accountId ? updater(account) : account));
  }, []);

  // 引擎在后台把失效账号标记为需要人工处理后，重新读取账号状态（保留本地其它账号）。
  const reloadProviderAccounts = useCallback(() => {
    void listProviderAccountsFromDb()
      .then((dbAccounts) => {
        const byId = new Map(dbAccounts.map((account) => [account.id, account]));
        setProviderAccounts((current) => current.map((account) => byId.get(account.id) ?? account));
      })
      .catch((error) => console.warn('刷新网盘账号失败', error));
  }, []);

  const updateTransferInterval = (provider: ProviderKey, seconds: number) => {
    const previous = transferIntervals;
    const next = normalizeTransferIntervals({ ...transferIntervals, [provider]: seconds });
    const revision = ++transferSettingsRevisionRef.current;
    setTransferIntervals(next);
    void saveTransferIntervals(next)
      .catch((error) => {
        if (transferSettingsRevisionRef.current === revision) setTransferIntervals(previous);
        setToast({ message: `保存转存间隔失败：${formatBackendError(error)}`, tone: 'danger' });
      });
  };

  useEffect(() => {
    if (!isTauriRuntime()) return;
    const legacy = loadLegacyBusinessSettings();
    const settingsPromise = legacy.apiKey || legacy.transferIntervals
      ? importLegacyBusinessSettings(legacy.apiKey, legacy.transferIntervals).then((settings) => {
          clearLegacyBusinessSettings();
          return settings;
        })
      : loadBusinessSettings();
    void settingsPromise
      .then((settings) => {
        if (transferSettingsRevisionRef.current === 0) setTransferIntervals(settings.transferIntervals);
      })
      .catch((error) => setToast({ message: `加载业务设置失败：${formatBackendError(error)}`, tone: 'danger' }));
  }, []);

  const {
    batches,
    histories,
    createBatch,
    pauseBatch,
    continueBatch,
    retryBatch,
    retryQueueItem,
    cancelBatch,
  } = useBatchEngine({
    setToast,
    requestConfirm,
    onBatchCreated: () => selectPage('status'),
    deductQuotaLocally,
    syncQuotaFromBackend,
    reloadProviderAccounts,
    availableShortLinks: Math.max(quotaState.maxLinks - quotaState.usedLinks, 0),
  });

  // createBatch 每次渲染都会重建（闭包了最新状态）；通过 ref 转发给稳定包装，避免上下文值抖动。
  const createBatchRef = useRef(createBatch);
  createBatchRef.current = createBatch;
  const createBatchStable = useCallback((draft: Parameters<typeof createBatch>[0]) => createBatchRef.current(draft), []);

  const appContextValue = useMemo<AppContextValue>(() => ({
    providerAccounts,
    updateProviderAccount,
    batches,
    createBatch: createBatchStable,
    hasApiKey,
    themeMode,
    setToast,
    requestConfirm,
    navigate: selectPage,
    activePage,
    setStatusText,
    backend: {
      ydisksAccounts,
      domainOptions,
      shortlinkOptions,
      quota: quotaState,
      deductQuotaLocally,
      syncQuotaFromBackend,
    },
  }), [providerAccounts, updateProviderAccount, batches, createBatchStable, hasApiKey, themeMode, setToast, requestConfirm, selectPage, activePage, setStatusText,
    ydisksAccounts, domainOptions, shortlinkOptions, quotaState, deductQuotaLocally, syncQuotaFromBackend]);

  const clearApiKey = () => {
    requestConfirm({
      title: '清除 API Key',
      message: '确认清除 Rust 后台保存的 API Key？清除后需要重新填写并检测。',
      confirmLabel: '清除密钥',
      danger: true,
      onConfirm: clearApiKeyImmediately,
    });
  };

  const exportHistoryCsv = async (history: HistoryRecord) => {
    setToast({ message: '正在导出 CSV...', tone: 'info' });
    try {
      const exportableHistory = {
        ...history,
        items: history.items.map((item) => ({
          ...item,
          accountName: item.accountName ?? providerAccountLabel(providerAccounts, item.accountId),
        })),
      };
      const savedPath = await downloadHistoryCsv(exportableHistory);
      if (savedPath) {
        setToast({ message: `已导出到 ${savedPath}`, tone: 'success' });
      } else if (!isTauriRuntime()) {
        setToast({ message: 'CSV 已下载', tone: 'success' });
      } else {
        setToast({ message: '已取消导出', tone: 'info' });
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : formatBackendError(error);
      setToast({ message: `导出失败：${message}`, tone: 'danger' });
    }
  };

  const openLogDir = async () => {
    if (!isTauriRuntime()) {
      setToast({ message: '请在桌面端运行', tone: 'danger' });
      return;
    }
    try {
      const logDir = await openLogDirBridge();
      setToast({ message: `已打开日志目录：${logDir}`, tone: 'success' });
    } catch (error) {
      const message = error instanceof Error ? error.message : formatBackendError(error);
      setToast({ message: `打开日志目录失败：${message}`, tone: 'danger' });
    }
  };

  const openConsole = async () => {
    try {
      await openConsoleBridge();
    } catch (error) {
      const message = error instanceof Error ? error.message : formatBackendError(error);
      setToast({ message: `打开统计后台失败：${message}`, tone: 'danger' });
    }
  };

  const {
    cookieModalAccount,
    cookieDraft,
    cookieError,
    cookieSaving,
    openCookieModal: handleProviderCookiePaste,
    closeCookieModal,
    resetCookieModal,
    isCookieModalOpenFor,
    setCookieDraft,
    submitCookieModal,
  } = useCookieModal(providerAccounts, updateProviderAccount, saveProviderCredential);

  const {
    xunleiQrAccount,
    xunleiQr,
    xunleiQrError,
    xunleiQrLoading,
    openXunleiAuthorization,
    xunleiLoginAccount,
    xunleiUsername,
    xunleiPassword,
    xunleiCreditKey,
    xunleiReviewUrl,
    xunleiRawReviewUrl,
    xunleiLoginError,
    xunleiLoginSaving,
    openXunleiPasswordLogin,
    closeXunleiPasswordLogin,
    submitXunleiPasswordLogin,
    openXunleiReviewUrl,
    resetXunleiQrModal,
    setXunleiQrError,
    clearXunleiLoginError,
    setXunleiUsername,
    setXunleiPassword,
    setXunleiCreditKey,
  } = useXunleiLogin(providerAccounts, updateProviderAccount, setToast);

  const handleProviderAdd = (provider: ProviderKey, displayName: string, network?: AccountNetworkChoice) => {
    const nextDisplayName = displayName.trim();
    if (!nextDisplayName) {
      return;
    }
    const pendingReason = provider === 'xunlei'
      ? '请填写迅雷账号和密码登录。'
      : `请在${providerLabels[provider]}官方窗口完成登录，登录成功后会自动保存。`;
    const account = {
      ...createProviderAccount(provider, nextDisplayName),
      status: 'manual_required' as ProviderStatus,
      pendingReason,
      lastChecked: '刚刚',
    };
    setProviderAccounts((current) => [...current, account]);
    void (async () => {
      try {
        // 登录窗口与后续请求按账号的网络方式出站：账号必须先落库，再写入网络方式，最后才能发起登录。
        await upsertProviderAccountToDb(account);
        if (network?.mode === 'proxy') {
          await proxyPool.changeAccountNetwork(account.id, network);
        }
        if (provider === 'xunlei') {
          openXunleiPasswordLogin(account);
          return;
        }
        await openProviderLogin(account);
      } catch (error) {
        updateProviderAccount(account.id, (current) => ({
          ...current,
          pendingReason: formatBackendError(error),
          lastChecked: '刚刚',
        }));
      }
    })();
  };

  const handleProviderDelete = (accountId: string) => {
    const account = providerAccounts.find((item) => item.id === accountId);
    if (!account) {
      return;
    }
    if (isCookieModalOpenFor(accountId)) {
      resetCookieModal();
    }
    setProviderAccounts((current) => current.filter((item) => item.id !== accountId));
  };

  const handleProviderLogin = async (accountId: string) => {
    const account = providerAccounts.find((item) => item.id === accountId);
    if (!account) {
      return;
    }

    updateProviderAccount(accountId, (current) => ({
      ...current,
      status: 'manual_required',
      pendingReason: current.provider === 'xunlei'
        ? '请填写迅雷账号和密码登录。'
        : `请在${providerLabels[current.provider]}官方窗口完成登录，登录成功后会自动保存。`,
      lastChecked: '刚刚',
    }));

    try {
      if (account.provider === 'xunlei') {
        openXunleiPasswordLogin(account);
      } else {
        await openProviderLogin(account);
      }
    } catch (error) {
      updateProviderAccount(accountId, (current) => ({
        ...current,
        status: 'manual_required',
        pendingReason: formatBackendError(error),
        lastChecked: '刚刚',
      }));
    }
  };

  const handleProviderCheck = async (accountId: string) => {
    const account = providerAccounts.find((item) => item.id === accountId);
    if (!account) {
      return;
    }

    try {
      const awaitingLogin = isAwaitingProviderLogin(account);
      let result: RustQuarkLoginResult;
      if (account.provider === 'xunlei' && awaitingLogin) {
        openXunleiPasswordLogin(account);
        updateProviderAccount(accountId, (current) => ({
          ...current,
          status: 'manual_required',
          pendingReason: '请填写迅雷账号和密码登录。',
          lastChecked: '刚刚',
        }));
        return;
      } else {
        result = account.hasCredential && !awaitingLogin
          ? await checkProviderLogin(account)
          : await captureProviderLogin(account);
      }
      updateProviderAccount(accountId, (current) => ({
        ...current,
        hasCredential: result.hasCredential,
        status: 'connected',
        loginName: result.loginName || '已登录账号',
        pendingReason: undefined,
        lastChecked: '刚刚',
      }));
      if (account.provider === 'xunlei') {
        resetXunleiQrModal();
      }
    } catch (error) {
      const message = formatBackendError(error);
      const isXunleiPending = account.provider === 'xunlei' && isXunleiAuthorizationPendingMessage(message);
      if (isXunleiPending) {
        clearXunleiLoginError();
        updateProviderAccount(accountId, (current) => ({
          ...current,
          status: 'manual_required',
          pendingReason: '请填写迅雷账号和密码登录。',
          lastChecked: '刚刚',
        }));
        return;
      }
      if (account.provider === 'xunlei') {
        setXunleiQrError(message);
      }
      updateProviderAccount(accountId, (current) => ({
        ...current,
        status: 'manual_required',
        pendingReason: message.includes('请先打开')
          ? `请先点击“重新登录”打开${providerLabels[current.provider]}官方窗口。`
          : message,
        lastChecked: '刚刚',
      }));
    }
  };

  const handleProviderClear = (accountId: string) => {
    if (isCookieModalOpenFor(accountId)) {
      resetCookieModal();
    }
    void clearProviderCredentialInDb(accountId).then(() => {
      updateProviderAccount(accountId, (account) => ({
        ...account,
        hasCredential: false,
        status: 'expired',
        loginName: '未登录',
        pendingReason: '本地会话已清理',
        lastChecked: '刚刚',
      }));
    }).catch((error) => setToast({ message: `清理会话失败：${formatBackendError(error)}`, tone: 'danger' }));
  };


  const page = useMemo(() => {
    switch (activePage) {
      case 'tasks':
        return (
          <TasksPage
            accounts={providerAccounts}
            dedupeEnabled={dedupeEnabled}
            domainOptions={domainOptions}
            quota={quotaState}
            shortLinkTargets={shortlinkOptions}
            ydisksAccounts={ydisksAccounts}
            hasBackendApiKey={hasApiKey}
            onCreateBatch={createBatch}
            onProviderCredentialError={(accountId, message) => updateProviderAccount(accountId, (current) => ({
              ...current,
              status: 'manual_required',
              pendingReason: message,
              lastChecked: '刚刚',
            }))}
            onToggleDedupe={() => setDedupeEnabled((value) => !value)}
          />
        );
      case 'status':
        return (
          <StatusPage
            accounts={providerAccounts}
            batches={batches}
            onCancel={cancelBatch}
            onContinue={continueBatch}
            onPause={pauseBatch}
            onRetry={retryBatch}
            onRetryItem={retryQueueItem}
          />
        );
      case 'history':
        return <HistoryPage accounts={providerAccounts} histories={histories} onExport={exportHistoryCsv} />;
      case 'settings':
        return (
          <SettingsPage
            apiError={apiError}
            apiStatusLabel={apiStatusLabel}
            apiStatusTitle={apiStatusTitle}
            apiStatusTone={apiStatusTone}
            connectedAccountCount={connectedAccountCount}
            providers={providerAccounts}
            quota={quotaState}
            themeMode={themeMode}
            transferIntervals={transferIntervals}
            onClearApiKey={externalCredentials ? undefined : clearApiKey}
            onDetectApiKey={handleDetectApiKey}
            proxies={proxyPool.proxies}
            accountNetworks={proxyPool.accountNetworks}
            onProxyAdd={proxyPool.addProxy}
            onProxyDelete={proxyPool.removeProxy}
            onAccountNetworkChange={proxyPool.changeAccountNetwork}
            onProviderAdd={handleProviderAdd}
            onProviderCheck={handleProviderCheck}
            onProviderClear={handleProviderClear}
            onProviderDelete={handleProviderDelete}
            onProviderCookiePaste={handleProviderCookiePaste}
            onProviderLogin={handleProviderLogin}
            onThemeModeChange={setThemeMode}
            onTransferIntervalChange={updateTransferInterval}
            onOpenLogDir={openLogDir}
            extraSections={(extensions.settingsSections ?? []).map((section) => (
              <Fragment key={section.key}>{section.render()}</Fragment>
            ))}
          />
        );
      default:
        return extensionPages.find((entry) => entry.key === activePage)?.render() ?? null;
    }
  }, [extensionPages, extensions.settingsSections, activePage, apiError, apiKey, apiStatusLabel, apiStatusTitle, apiStatusTone, batches, connectedAccountCount, dedupeEnabled, domainOptions, hasApiKey, histories, providerAccounts, proxyPool, quotaState, shortlinkOptions, themeMode, transferIntervals, ydisksAccounts]);


  return (
    <AppContext.Provider value={appContextValue}>
    <div className={`app-shell ${sidebarOpen ? 'is-sidebar-open' : ''} ${contextPanel ? 'has-panel' : ''}`}>
      <button
        aria-label="关闭导航菜单"
        className="sidebar-scrim"
        type="button"
        onClick={() => setSidebarOpen(false)}
      />
      <aside className="sidebar">
        <div className="brand-block">
          <div className="brand-mark">
            <img src={extensions.brand?.logo ?? '/icon.png'} alt={extensions.brand?.title ?? 'Ydisks批量转存助手'} />
          </div>
          <div>
            <div className="brand-title">{extensions.brand?.title ?? 'Ydisks批量转存助手'}</div>
            <div className="brand-subtitle">{extensions.brand?.subtitle ?? 'ASSISTANT'}</div>
          </div>
          <button className="mobile-close-button" type="button" aria-label="关闭导航菜单" onClick={() => setSidebarOpen(false)}>
            <XCircle size={18} />
          </button>
        </div>

        <nav className="nav-list" aria-label="主导航">
          {navPages.primary.map(({ key: pageKey, icon: Icon, label }) => (
            <button
              key={pageKey}
              className={`nav-item ${pageKey === activePage ? 'is-active' : ''}`}
              type="button"
              onClick={() => selectPage(pageKey)}
            >
              <Icon size={19} />
              <span>{label}</span>
            </button>
          ))}
        </nav>

        <div className="sidebar-footer">
          {navPages.footer.map(({ key: pageKey, icon: Icon, label }) => (
            <button
              key={pageKey}
              className={`settings-nav-button ${pageKey === activePage ? 'is-active' : ''}`}
              type="button"
              onClick={() => selectPage(pageKey)}
            >
              <Icon size={18} />
              {label}
            </button>
          ))}
          <button
            className={`settings-nav-button ${activePage === 'settings' ? 'is-active' : ''}`}
            type="button"
            onClick={() => selectPage('settings')}
          >
            <Settings size={18} />
            设置
          </button>
        </div>
      </aside>

      {contextPanel ? <section className="context-panel" aria-label="上下文面板">{contextPanel}</section> : null}

      <main className="workspace">
        <header className="topbar">
          <div className="topbar-title">
            <button className="mobile-menu-button" type="button" aria-label="打开导航菜单" onClick={() => setSidebarOpen(true)}>
              <Menu size={20} />
            </button>
            <div>
              <h1>{currentMeta.label}</h1>
              {currentMeta.subtitle ? <p className="topbar-subtitle">{currentMeta.subtitle}</p> : null}
            </div>
          </div>
          <div className="topbar-actions">
            <div className="topbar-key">
              <KeyRound size={16} />
              {externalCredentials ? null : (
                <input
                  aria-label="API Key"
                  onChange={(event) => setApiKeyDraft(event.target.value)}
                  placeholder={hasApiKey ? '••••••••••••' : 'API Key'}
                  type="password"
                  value={apiKey}
                />
              )}
              <span className={`topbar-key-status ${hasApiKey ? 'is-connected' : 'is-disconnected'}`}>
                <span className="topbar-key-status-dot" aria-hidden="true" />
                {apiConnectionStatus === 'checking' ? '检测中' : hasApiKey ? '已连接' : '未连接'}
              </span>
              <button type="button" onClick={handleDetectApiKey} disabled={apiConnectionStatus === 'checking'}>
                {apiConnectionStatus === 'checking' ? '检测中' : '检测'}
              </button>
            </div>
            {externalCredentials ? null : (
            <button
              type="button"
              className="icon-button"
              aria-label="清除 API Key"
              title="清除 API Key"
              onClick={clearApiKeyImmediately}
              disabled={!apiKey && !hasApiKey}
            >
              <Trash2 size={19} strokeWidth={2.1} />
            </button>
            )}
            <button className="ghost-button compact topbar-console-button" type="button" onClick={openConsole}>
              打开统计后台
            </button>
          </div>
        </header>

        <div className="content-grid content-grid-single">
          <section className="page-panel">{page}</section>
        </div>
        <footer className="statusbar">
          <span className="statusbar-text">{statusText ?? ''}</span>
          <span className="statusbar-version">
            {extensions.brand?.subtitle ?? 'ASSISTANT'} · v{__APP_VERSION__}
          </span>
        </footer>
      </main>
      {cookieModalAccount ? (
        <CookiePasteModal
          account={cookieModalAccount}
          error={cookieError}
          saving={cookieSaving}
          value={cookieDraft}
          onChange={setCookieDraft}
          onClose={closeCookieModal}
          onSubmit={submitCookieModal}
        />
      ) : null}
      {xunleiQrAccount ? (
        <XunleiQrModal
          account={xunleiQrAccount}
          error={xunleiQrError}
          loading={xunleiQrLoading}
          qr={xunleiQr}
          onClose={resetXunleiQrModal}
          onRefresh={() => void openXunleiAuthorization(xunleiQrAccount)}
          onSubmit={() => void handleProviderCheck(xunleiQrAccount.id)}
        />
      ) : null}
      {xunleiLoginAccount ? (
        <XunleiPasswordModal
          account={xunleiLoginAccount}
          creditKey={xunleiCreditKey}
          error={xunleiLoginError}
          password={xunleiPassword}
          rawReviewUrl={xunleiRawReviewUrl}
          reviewUrl={xunleiReviewUrl}
          saving={xunleiLoginSaving}
          username={xunleiUsername}
          onChangeCreditKey={setXunleiCreditKey}
          onChangePassword={setXunleiPassword}
          onChangeUsername={setXunleiUsername}
          onClose={closeXunleiPasswordLogin}
          onOpenReviewUrl={() => void openXunleiReviewUrl()}
          onSubmit={() => void submitXunleiPasswordLogin()}
        />
      ) : null}
      {toast ? (
        <div className={`toast toast-${toast.tone}`} role="status">
          {toast.message}
        </div>
      ) : null}
      {confirmState ? (
        <ConfirmDialog
          title={confirmState.title}
          message={confirmState.message}
          confirmLabel={confirmState.confirmLabel}
          danger={confirmState.danger}
          onConfirm={() => {
            const handler = confirmState.onConfirm;
            setConfirmState(null);
            handler();
          }}
          onClose={() => setConfirmState(null)}
        />
      ) : null}
      {(extensions.globals ?? []).map((global) => (
        <Fragment key={global.key}>{global.render()}</Fragment>
      ))}
    </div>
    </AppContext.Provider>
  );
}

export default App;
