import { describe, expect, it } from 'vitest';

import {
  XIANYU_TARGETS,
  collectChannelNames,
  defaultXianyuOptions,
  channelOfSource,
  isChannelSource,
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
      item({ id: '1', shareUrl: 'https://pan/1', shortLinks: [{ channelName: '闲鱼', domain: 'd', shortUrl: 'https://t/1', channelId: 'c' }] }),
      item({ id: '2', status: 'waiting_retry', shareUrl: 'https://pan/2' }),
      item({ id: '3', shareUrl: '  ' }),
      item({ id: '4' }),
    ]);
    expect(links).toEqual([
      { title: '资源', provider: 'quark', shareUrl: 'https://pan/1', shortLinks: [{ channelName: '闲鱼', shortUrl: 'https://t/1' }] },
    ]);
  });

  it('没有 shortLinks 时用单个 shortUrl 兜底', () => {
    const [link] = queueItemsToExportLinks([item({ shareUrl: 'https://pan/1', shortUrl: 'https://t/x' })]);
    expect(link.shortLinks).toEqual([{ channelName: '', shortUrl: 'https://t/x' }]);
    const [bare] = queueItemsToExportLinks([item({ shareUrl: 'https://pan/1' })]);
    expect(bare.shortLinks).toEqual([]);
  });
});

describe('渠道与选项', () => {
  it('collectChannelNames 去重并忽略空名称', () => {
    const links = [
      { title: 'a', provider: 'quark' as const, shareUrl: 'u', shortLinks: [{ channelName: 'A', shortUrl: '1' }, { channelName: '', shortUrl: '2' }] },
      { title: 'b', provider: 'quark' as const, shareUrl: 'u', shortLinks: [{ channelName: 'B', shortUrl: '3' }, { channelName: 'A', shortUrl: '4' }] },
    ];
    expect(collectChannelNames(links)).toEqual(['A', 'B']);
  });

  it('链接来源只有原始链接和指定渠道的短链，默认原始链接', () => {
    expect(defaultXianyuOptions('s').linkSource).toBe('original');
    expect(isChannelSource('short:A')).toBe(true);
    expect(isChannelSource('original')).toBe(false);
    expect(channelOfSource('short:A')).toBe('A');
    expect(channelOfSource('original')).toBe('');
  });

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
    expect(XIANYU_TARGETS.every((target) => target.where.includes('→'))).toBe(true);
  });
});
