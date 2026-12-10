//! 导出到闲鱼助手弹窗：选择目标与默认值，预览结果，逐个文件保存。

import { useEffect, useMemo, useState } from 'react';
import { XCircle } from 'lucide-react';

import { buildXianyuExport, isTauriRuntime, saveTextFile } from '../lib/bridge';
import {
  DELIVERY_TEMPLATE_EXAMPLE,
  XIANYU_TARGETS,
  collectChannelNames,
  defaultXianyuOptions,
  linkSourceOptions,
} from '../lib/xianyuExport';
import type { ExportLink, XianyuExportOptions, XianyuExportResult } from '../lib/xianyuExport';
import { Callout, Field, SelectField } from './ui';

/** 导出到闲鱼助手：`links` 为已选出的成功条目，`fileStem` 为文件名前缀。 */
export function XianyuExportModal({ links, fileStem, onClose }: {
  links: ExportLink[];
  fileStem: string;
  onClose: () => void;
}) {
  const [options, setOptions] = useState<XianyuExportOptions>(() => defaultXianyuOptions(fileStem));
  const [result, setResult] = useState<XianyuExportResult | null>(null);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  const [saving, setSaving] = useState(false);

  const info = XIANYU_TARGETS.find((target) => target.value === options.target) ?? XIANYU_TARGETS[0];
  const channels = useMemo(() => collectChannelNames(links), [links]);
  const set = <K extends keyof XianyuExportOptions>(key: K, value: XianyuExportOptions[K]) =>
    setOptions((current) => ({ ...current, [key]: value }));

  // 选项变化后重新生成预览（纯计算，很快）。
  useEffect(() => {
    let alive = true;
    buildXianyuExport(links, options).then(
      (next) => { if (alive) { setResult(next); setError(''); } },
      (failure: Error) => { if (alive) { setResult(null); setError(failure.message); } },
    );
    return () => { alive = false; };
  }, [links, options]);

  const save = async () => {
    if (!result || result.files.length === 0) return;
    setSaving(true);
    setNotice('');
    try {
      let saved = 0;
      for (const file of result.files) {
        const path = await saveTextFile(file.fileName, file.content);
        // 桌面端用户取消某个文件的保存对话框时，停止后续文件。
        if (path === null && isTauriRuntime()) break;
        saved += 1;
      }
      setNotice(`已保存 ${saved} / ${result.files.length} 个文件`);
    } catch (failure) {
      setError((failure as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const copyExample = async () => {
    await navigator.clipboard.writeText(DELIVERY_TEMPLATE_EXAMPLE);
    setNotice('已复制发货模板示例');
  };

  return (
    <div className="modal-backdrop" role="dialog" aria-modal="true" aria-label="导出到闲鱼助手" onClick={onClose}>
      <div className="xianyu-export-window" onClick={(event) => event.stopPropagation()}>
        <div className="execution-window-head">
          <div>
            <span className="eyebrow">共 {links.length} 条转存成功的资源</span>
            <h2>导出到闲鱼助手</h2>
          </div>
          <button className="icon-button" type="button" aria-label="关闭" onClick={onClose}>
            <XCircle size={18} />
          </button>
        </div>

        <div className="xianyu-export-grid">
          <SelectField
            label="导出为"
            value={options.target}
            options={XIANYU_TARGETS.map((target) => ({ value: target.value, label: target.label }))}
            onChange={(value) => set('target', value as XianyuExportOptions['target'])}
          />
          <SelectField
            label="链接来源"
            value={options.linkSource}
            options={linkSourceOptions(channels)}
            onChange={(value) => set('linkSource', value)}
          />
        </div>
        <p className="modal-hint">保存后，在闲鱼助手的「{info.where}」里上传文件。</p>

        {info.needsProduct ? (
          <div className="xianyu-export-grid">
            <Field label="价格（元）" value={options.price} onChange={(value) => set('price', value)} />
            <Field label="库存" value={String(options.stock)} onChange={(value) => set('stock', Math.max(0, Number.parseInt(value, 10) || 0))} />
            <Field label="商品图片地址" value={options.imageUrl} onChange={(value) => set('imageUrl', value)} wide />
            <Field label="闲鱼助手发货模板 ID" value={options.deliveryTemplateId} onChange={(value) => set('deliveryTemplateId', value)} />
            {options.target === 'listing' ? (
              <Field label="闲鱼账号 ID（可留空）" value={options.accountId} onChange={(value) => set('accountId', value)} />
            ) : null}
          </div>
        ) : (
          <label className="field wide-field">
            <span>发货文案模板（可用 {'{title}'} {'{url}'} {'{code}'} {'{provider}'}）</span>
            <textarea
              className="cookie-modal-textarea"
              value={options.contentTemplate}
              onChange={(event) => set('contentTemplate', event.target.value)}
            />
          </label>
        )}

        {info.needsProduct ? (
          <p className="modal-hint">
            发货模板里用 <code>{DELIVERY_TEMPLATE_EXAMPLE}</code> 引用本次导出的链接和提取码。
            <button className="ghost-button compact" type="button" onClick={copyExample}>复制</button>
          </p>
        ) : null}

        {error ? <Callout tone="danger" title="无法生成文件">{error}</Callout> : null}
        {result?.warnings.map((warning) => (
          <Callout key={warning} tone="warning" title="请留意">{warning}</Callout>
        ))}
        {result ? (
          <p className="modal-hint">
            将导出 {result.exported} 条，生成 {result.files.length} 个文件
            {result.skipped.length > 0 ? `，跳过 ${result.skipped.length} 条（${result.skipped[0].reason}${result.skipped.length > 1 ? ' 等' : ''}）` : ''}。
          </p>
        ) : null}
        {notice ? <Callout tone="success" title="完成">{notice}</Callout> : null}

        <div className="action-row">
          <button
            className="primary-button"
            type="button"
            disabled={saving || !result || result.files.length === 0}
            onClick={save}
          >
            保存文件
          </button>
          <button className="ghost-button" type="button" onClick={onClose}>关闭</button>
        </div>
      </div>
    </div>
  );
}
