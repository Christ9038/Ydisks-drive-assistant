import { describe, it, expect } from 'vitest';
import { createProviderAccount, buildImportItem } from '../engine';

const uuidV7Pattern = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

describe('工厂函数（结构断言）', () => {
  it('createProviderAccount 生成未登录账号', () => {
    const acc = createProviderAccount('quark', '主');
    expect(acc.provider).toBe('quark');
    expect(acc.platformName).toBe('夸克网盘');
    expect(acc.status).toBe('expired');
    expect(acc.id).toMatch(uuidV7Pattern);
  });
  it('buildImportItem 复制资源字段并标记 valid', () => {
    const item = buildImportItem({ title: '课程', sourceUrl: 'https://pan.quark.cn/s/a', provider: 'quark' }, 'acc-1', 0);
    expect(item.title).toBe('课程');
    expect(item.accountId).toBe('acc-1');
    expect(item.valid).toBe(true);
    expect(item.id).toMatch(uuidV7Pattern);
  });
});
