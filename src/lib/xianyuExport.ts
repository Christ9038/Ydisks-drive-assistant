// 导出到闲鱼助手：前端类型与纯逻辑。文件内容由 Rust 核心的 `build_xianyu_export_command` 生成。

import type { ProviderKey, QueueItem } from '../types';

/** 导出目标，对应闲鱼助手的三个导入入口。 */
export type XianyuTarget = 'card_batch' | 'product_template' | 'listing';

export interface XianyuTargetInfo {
  value: XianyuTarget;
  label: string;
  /** 在闲鱼助手里的导入位置。 */
  where: string;
  /** 是否需要商品信息（价格、图片、发货模板等）。 */
  needsProduct: boolean;
}

export const XIANYU_TARGETS: XianyuTargetInfo[] = [
  { value: 'product_template', label: '商品模板', where: '资源库 → 商品模板导入', needsProduct: true },
  { value: 'card_batch', label: '卡密组', where: '卡密 → 批量导入', needsProduct: false },
  { value: 'listing', label: '批量铺货', where: '商品 → 批量铺货', needsProduct: true },
];

export interface ExportShortLink {
  channelName: string;
  shortUrl: string;
}

/** 待导出的一条资源（与 Rust `ExportLink` 对应）。 */
export interface ExportLink {
  title: string;
  provider: ProviderKey | 'unknown';
  shareUrl: string;
  passcode?: string;
  shortLinks: ExportShortLink[];
}

/** 导出选项（与 Rust `XianyuExportOptions` 对应）；空字符串视为未填写。 */
export interface XianyuExportOptions {
  target: XianyuTarget;
  linkSource: string;
  contentTemplate: string;
  price: string;
  /** 库存输入框的原文；留空或不是整数时不传，由核心用默认值 99。 */
  stock: string;
  postageMode: string;
  imageUrl: string;
  deliveryTemplateId: string;
  accountId: string;
  fileStem: string;
}

/** 与某个 CSV 配套的图片压缩包；内容在保存时才读取。 */
export interface ArchivePlan {
  fileName: string;
  entries: { zipPath: string; fileName: string }[];
  bytes: number;
}

export interface ExportFile {
  fileName: string;
  content: string;
  rows: number;
  archive?: ArchivePlan | null;
}

export interface XianyuExportResult {
  files: ExportFile[];
  exported: number;
  skipped: { title: string; reason: string }[];
  warnings: string[];
}

export const DEFAULT_CONTENT_TEMPLATE = '{title}\n链接：{url}\n提取码：{code}';

/** 闲鱼助手发货模板里引用本次导出的链接与提取码的写法，供用户复制。 */
export const DELIVERY_TEMPLATE_EXAMPLE = '链接：{{custom.link}} 提取码：{{custom.code}}';

export const defaultXianyuOptions = (fileStem: string): XianyuExportOptions => ({
  target: 'product_template',
  linkSource: 'prefer_short',
  contentTemplate: DEFAULT_CONTENT_TEMPLATE,
  price: '',
  stock: '',
  postageMode: 'none',
  imageUrl: '',
  deliveryTemplateId: '',
  accountId: '',
  fileStem,
});

/** 只取转存成功、并且有分享链接的条目。 */
export const queueItemsToExportLinks = (items: QueueItem[]): ExportLink[] =>
  items
    .filter((item) => item.status === 'done' && Boolean(item.shareUrl?.trim()))
    .map((item) => {
      const shortLinks = (item.shortLinks ?? []).map(({ channelName, shortUrl }) => ({ channelName, shortUrl }));
      if (shortLinks.length === 0 && item.shortUrl) {
        shortLinks.push({ channelName: '', shortUrl: item.shortUrl });
      }
      return {
        title: item.title,
        provider: item.provider,
        shareUrl: item.shareUrl ?? '',
        shortLinks,
      };
    });

/** 出现过的短链渠道名（去重，保持首次出现顺序，忽略空名称）。 */
export const collectChannelNames = (links: ExportLink[]): string[] => {
  const names: string[] = [];
  for (const link of links) {
    for (const { channelName } of link.shortLinks) {
      if (channelName && !names.includes(channelName)) names.push(channelName);
    }
  }
  return names;
};

/** 链接来源下拉的选项。 */
export const linkSourceOptions = (channels: string[]): { value: string; label: string }[] => [
  { value: 'prefer_short', label: '优先短链，没有则用原始分享链接' },
  { value: 'original', label: '原始分享链接' },
  ...channels.map((name) => ({ value: `short:${name}`, label: `短链：${name}` })),
];

/** 空字符串转为 undefined，便于 Rust 端按「未填写」处理。 */
const blank = (value: string): string | undefined => (value.trim() ? value.trim() : undefined);

/** 库存：只接受非负整数，其余返回 undefined。 */
export const parseStock = (text: string): number | undefined => (/^\d+$/.test(text.trim()) ? Number.parseInt(text.trim(), 10) : undefined);

/** 前端选项 → 命令参数；卡密组没有库存，不传。 */
export const toCommandOptions = (options: XianyuExportOptions) => ({
  target: options.target,
  linkSource: options.linkSource,
  contentTemplate: blank(options.contentTemplate),
  price: blank(options.price),
  stock: XIANYU_TARGETS.find((target) => target.value === options.target)?.needsProduct ? parseStock(options.stock) : undefined,
  postageMode: blank(options.postageMode),
  imageUrl: blank(options.imageUrl),
  deliveryTemplateId: blank(options.deliveryTemplateId),
  accountId: blank(options.accountId),
  fileStem: blank(options.fileStem),
});
