import { describe, expect, it } from 'vitest';

import {
  XIANYU_TARGETS,
  defaultXianyuOptions,
  parseStock,
  queueItemsToExportLinks,
  toCommandOptions,
} from '../xianyuExport';
import type { QueueItem } from '../../types';

const item = (patch: Partial<QueueItem>): QueueItem => ({
  id: 'q', provider: 'quark', accountId: 'a', sourceUrl: 'https://src', title: '资源', status: 'done', step: '', progress: 100,
  ...patch,
} as QueueItem);

describe('queueItemsToExportLinks', () => {
  it('只保留成功且有分享链接的条目', () => {
    const links = queueItemsToExportLinks([
      item({ id: '1', shareUrl: 'https://pan/1' }),
      item({ id: '2', status: 'waiting_retry', shareUrl: 'https://pan/2' }),
      item({ id: '3', shareUrl: '  ' }),
      item({ id: '4' }),
    ]);
    expect(links).toEqual([
      { title: '资源', provider: 'quark', shareUrl: 'https://pan/1' },
    ]);
  });

  it('短链不参与导出：条目里有短链也只导出原始分享链接', () => {
    const [link] = queueItemsToExportLinks([item({ shareUrl: 'https://pan/1', shortUrl: 'https://t/x' })]);
    expect(link).toEqual({ title: '资源', provider: 'quark', shareUrl: 'https://pan/1' });
  });
});

describe('选项', () => {
  it('toCommandOptions 把空白转成 undefined 并去掉首尾空格', () => {
    const options = { ...defaultXianyuOptions('stem'), price: ' 9.9 ', imageUrl: '  ', deliveryTemplateId: '7' };
    expect(toCommandOptions(options)).toMatchObject({
      target: 'product_template', price: '9.9', imageUrl: undefined, deliveryTemplateId: '7', accountId: undefined, fileStem: 'stem',
    });
  });

  it('库存只接受非负整数，卡密组不传库存', () => {
    expect(['5', ' 12 ', '0'].map(parseStock)).toEqual([5, 12, 0]);
    expect(['', 'abc', '-1', '1.5', '99件'].map(parseStock)).toEqual([undefined, undefined, undefined, undefined, undefined]);
    const base = { ...defaultXianyuOptions('s'), stock: '7' };
    expect(toCommandOptions(base).stock).toBe(7);
    expect(toCommandOptions({ ...base, stock: 'x' }).stock).toBeUndefined();
    expect(toCommandOptions({ ...base, target: 'card_batch' }).stock).toBeUndefined();
  });

  it('三个目标都登记了导入位置', () => {
    expect(XIANYU_TARGETS.map((target) => target.value).sort()).toEqual(['card_batch', 'listing', 'product_template']);
    expect(XIANYU_TARGETS.map((target) => target.label)).toEqual(['商品模板', '卡密组', '批量铺货']);
  });
});
