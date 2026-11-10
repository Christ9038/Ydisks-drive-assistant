export type ProviderKey = 'quark' | 'baidu' | 'xunlei';

export type ProviderStatus = 'connected' | 'expired' | 'manual_required';

export type TaskStatus =
  | 'pending'
  | 'waiting_quota'
  | 'awaiting_login'
  | 'transferring'
  | 'sharing'
  | 'creating_original'
  | 'creating_shortlink'
  | 'manual_required'
  | 'waiting_retry'
  | 'done';

/** 内置页面键。 */
export type CorePageKey =
  | 'tasks'
  | 'status'
  | 'history'
  | 'settings';

/** 页面键：内置页面或扩展页面（`string & {}` 保留内置键的自动补全）。 */
// eslint-disable-next-line @typescript-eslint/ban-types
export type PageKey = CorePageKey | (string & {});

export interface ProviderAccount {
  id: string;
  provider: ProviderKey;
  platformName: string;
  displayName: string;
  status: ProviderStatus;
  loginName: string;
  purpose: string;
  lastChecked: string;
  pendingReason?: string;
  /** Rust 返回的脱敏标志；Cookie/Token 本身永不进入前端状态。 */
  hasCredential: boolean;
}

export interface ImportItem {
  id: string;
  provider: ProviderKey | 'unknown';
  accountId?: string;
  sourceUrl: string;
  title: string;
  valid: boolean;
  duplicated?: boolean;
}

export interface QueueItem extends ImportItem {
  status: TaskStatus;
  step: string;
  progress: number;
  accountName?: string;
  shareUrl?: string;
  originalLinkId?: string;
  shortUrl?: string;
  shortLinks?: ShortLinkResult[];
  error?: string;
}

export interface ShortLinkTarget {
  id: string;
  channelId: string;
  channelName: string;
  domain: string;
  ydisksAccountId: string;
  ydisksAccountName: string;
  enabled: boolean;
}

export interface ShortLinkResult {
  channelId?: string;
  channelName: string;
  domain: string;
  shortUrl: string;
}

export interface BatchMonitor {
  id: string;
  status: 'running' | 'queued' | 'paused' | 'waiting_quota' | 'manual_required' | 'waiting_retry';
  provider: ProviderKey;
  providerAccountName: string;
  ydisksAccountId: string;
  ydisksAccountName: string;
  targetFolderRef: string;
  shortLinkTargetCount: number;
  total: number;
  completed: number;
  currentIndex: number;
  queuePosition?: number;
  retrying: number;
  waitingQuota: number;
  progress: number;
  currentStep: string;
  createdAt: string;
  updatedAt: string;
}

export interface HistoryBatch {
  id: string;
  status: 'success' | 'failed';
  createdAt: string;
  total: number;
  completed: number;
  failed: number;
}
