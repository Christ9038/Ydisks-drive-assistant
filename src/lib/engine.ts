// 账号 / 导入项工厂。批次状态机已迁到 Rust（`ydisks-core::engine`），这里只保留界面创建对象用的工厂。

import type { ImportItem, ProviderAccount, ProviderKey } from '../types';
import { platformNameOf } from './guards';
import type { ParsedResource } from './types';
import { uuidv7 } from './uuid';

/** 创建一个未登录的新账号对象（id 由时间戳+随机串保证唯一）。 */
export const createProviderAccount = (provider: ProviderKey, displayName: string): ProviderAccount => ({
  id: uuidv7(),
  provider,
  platformName: platformNameOf(provider),
  displayName,
  status: 'expired',
  loginName: '未登录',
  purpose: '',
  lastChecked: '-',
  pendingReason: '尚未登录',
  hasCredential: false,
});

/** 由解析资源生成导入项（默认 valid）。 */
export const buildImportItem = (resource: ParsedResource, accountId: string, index: number): ImportItem => ({
  id: uuidv7(),
  provider: resource.provider,
  accountId,
  sourceUrl: resource.sourceUrl,
  title: resource.title,
  valid: true,
});
