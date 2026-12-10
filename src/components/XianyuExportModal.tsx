//! 导出为虚拟商品弹窗：选择目标与默认值，预览结果，保存文件。

import { useEffect, useMemo, useState } from 'react';
import { XCircle } from 'lucide-react';

import { buildXianyuExport, isTauriRuntime, pickImageFolder, readExportArchive, saveBinaryFile, saveExportFiles, saveTextFile } from '../lib/bridge';
import {
  DELIVERY_TEMPLATE_EXAMPLE,
  XIANYU_TARGETS,
  FOLDER_SAVE_THRESHOLD,
  channelOfSource,
  collectChannelNames,
  defaultXianyuOptions,
  isChannelSource,
  parseStock,
} from '../lib/xianyuExport';
import type { ExportLink, XianyuExportOptions, XianyuExportResult } from '../lib/xianyuExport';
import { Callout, Field, SelectField } from './ui';

/** 导出为虚拟商品：`links` 为已选出的成功条目，`fileStem` 为文件名前缀。 */
export function XianyuExportModal({ links: initialLinks, fileStem, onClose }: {
  links: ExportLink[];
  fileStem: string;
  onClose: () => void;
}) {
  // 打开时取一份快照：父组件重新渲染（引擎事件）不会让预览和实际保存的内容变化。
  const [links] = useState(initialLinks);
  const [options, setOptions] = useState<XianyuExportOptions>(() => defaultXianyuOptions(fileStem));
  const [result, setResult] = useState<XianyuExportResult | null>(null);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  const [saving, setSaving] = useState(false);
  // 商品图片文件夹：按标题找同名图片，打成 ZIP 与 CSV 一起导出。
  const [imageDir, setImageDir] = useState('');
  // 正在按最新选项重新生成：这段时间里手里的 result 是旧配置，不能保存。
  const [building, setBuilding] = useState(true);
  // 已经保存过的文件名：取消或失败后再点保存只写剩下的。
  const [savedNames, setSavedNames] = useState<string[]>([]);

  const info = XIANYU_TARGETS.find((target) => target.value === options.target) ?? XIANYU_TARGETS[0];
  const channels = useMemo(() => collectChannelNames(links), [links]);
  const set = <K extends keyof XianyuExportOptions>(key: K, value: XianyuExportOptions[K]) =>
    setOptions((current) => ({ ...current, [key]: value }));

  // 选项变化后重新生成预览（纯计算，很快）。
  useEffect(() => {
    let alive = true;
    setBuilding(true);
    // 稍等一下再生成：连续输入价格等内容时不必每敲一个字就把全部链接重新算一遍（链接可能有十万条）。
    const timer = setTimeout(() => {
      buildXianyuExport(links, options, info.needsProduct ? imageDir : '').then(
        (next) => { if (alive) { setResult(next); setError(''); setBuilding(false); setSavedNames([]); } },
        (failure: Error) => { if (alive) { setResult(null); setError(failure.message); setBuilding(false); } },
      );
    }, 300);
    return () => { alive = false; clearTimeout(timer); };
  }, [links, options, imageDir, info.needsProduct]);

  const pending = result?.files.filter((file) => !savedNames.includes(file.fileName)) ?? [];

  const save = async () => {
    if (!result || building || pending.length === 0) return;
    setSaving(true);
    setNotice('');
    const desktop = isTauriRuntime();
    const done: string[] = [];
    let where = '';
    try {
      // 文件很多（数据量大时会拆成几百个）：只选一次文件夹，整批写入。
      if (desktop && pending.length > FOLDER_SAVE_THRESHOLD) {
        const dir = await pickImageFolder();
        if (dir) {
          const count = await saveExportFiles(dir, pending, imageDir);
          done.push(...pending.map((file) => file.fileName));
          where = `（共 ${count} 个文件，位置：${dir}）`;
        }
      } else for (const file of pending) {
        const path = await saveTextFile(file.fileName, file.content);
        // 桌面端用户取消某个文件的保存对话框时停止；浏览器下载返回 null 也算已保存。
        if (path === null && desktop) break;
        // 配套的图片压缩包：保存时才读取图片。
        if (file.archive) {
          const archivePath = await saveBinaryFile(file.archive.fileName, await readExportArchive(imageDir, file.archive.entries));
          if (archivePath === null && desktop) break;
        }
        done.push(file.fileName);
        // 浏览器连续触发多个下载容易被拦截，错开一点时间。
        if (!desktop && done.length < pending.length) await new Promise((resolve) => setTimeout(resolve, 300));
      }
    } catch (failure) {
      setError((failure as Error).message);
    } finally {
      const all = [...savedNames, ...done];
      setSavedNames(all);
      setSaving(false);
      const left = result.files.length - all.length;
      setNotice(left === 0 ? `已保存 ${all.length} 个文件${where}` : `已保存 ${all.length} 个文件，还剩 ${left} 个未保存，可再点“保存剩余文件”`);
    }
  };

  const chooseImageDir = async () => {
    try {
      const dir = await pickImageFolder();
      if (dir) setImageDir(dir);
    } catch (failure) {
      setError((failure as Error).message);
    }
  };

  const copyExample = async () => {
    await navigator.clipboard.writeText(DELIVERY_TEMPLATE_EXAMPLE);
    setNotice('已复制发货模板示例');
  };

  return (
    <div className="modal-backdrop" role="dialog" aria-modal="true" aria-label="导出为虚拟商品" onClick={onClose}>
      <div className="xianyu-export-window" onClick={(event) => event.stopPropagation()}>
        <div className="execution-window-head">
          <div>
            <span className="eyebrow">共 {links.length} 条转存成功的资源</span>
            <h2>导出为虚拟商品</h2>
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
            label="链接类型"
            value={isChannelSource(options.linkSource) ? 'short' : 'original'}
            options={[
              { value: 'original', label: '原始分享链接' },
              ...(channels.length > 0 ? [{ value: 'short', label: '短链（按渠道）' }] : []),
            ]}
            onChange={(value) => set('linkSource', value === 'short' ? `short:${channels[0]}` : 'original')}
          />
          {isChannelSource(options.linkSource) ? (
            <SelectField
              label="短链渠道"
              value={channelOfSource(options.linkSource)}
              options={channels.map((name) => ({ value: name, label: name }))}
              onChange={(value) => set('linkSource', `short:${value}`)}
            />
          ) : null}
        </div>
        {channels.length === 0 ? <p className="modal-hint">这批记录没有短链（转存时没有选择渠道），只能导出原始分享链接。</p> : null}
        <p className="modal-hint">保存后，到虚拟商品管理工具的「{info.where}」里上传文件。</p>

        {info.needsProduct ? (
          <div className="xianyu-export-grid">
            <Field label="价格（元）" value={options.price} onChange={(value) => set('price', value)} />
            <Field label="库存（留空按 99）" value={options.stock} onChange={(value) => set('stock', value)} />
            <Field label="公共图片地址（没有同名图片的商品使用）" value={options.imageUrl} onChange={(value) => set('imageUrl', value)} wide />
            <div className="field wide-field">
              <span>商品图片文件夹（图片文件名 = 商品标题，如「标题.jpg」）</span>
              <div className="action-row">
                <button className="ghost-button compact" type="button" disabled={!isTauriRuntime()} onClick={chooseImageDir}>选择文件夹</button>
                {imageDir ? <button className="ghost-button compact" type="button" onClick={() => setImageDir('')}>清除</button> : null}
                <span className="modal-hint">{imageDir || '未选择'}</span>
              </div>
            </div>
            <Field label="发货模板 ID" value={options.deliveryTemplateId} onChange={(value) => set('deliveryTemplateId', value)} />
            {options.target === 'listing' ? (
              <Field label="账号 ID（可留空）" value={options.accountId} onChange={(value) => set('accountId', value)} />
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

        {info.needsProduct && options.stock.trim() !== '' && parseStock(options.stock) === undefined ? (
          <Callout tone="warning" title="库存不是整数">将按默认值 99 导出。</Callout>
        ) : null}
        {result && result.files.length > 1 && !isTauriRuntime() ? (
          <p className="modal-hint">会连续下载 {result.files.length} 个文件，若浏览器提示“阻止多个下载”，请选择允许。</p>
        ) : null}
        {error ? <Callout tone="danger" title="无法生成文件">{error}</Callout> : null}
        {result?.warnings.map((warning) => (
          <Callout key={warning} tone="warning" title="请留意">{warning}</Callout>
        ))}
        {result?.files.some((file) => file.archive) ? (
          <p className="modal-hint">
            按标题匹配到 {result.files.reduce((sum, file) => sum + (file.archive?.entries.length ?? 0), 0)} 张图片，保存时每个 CSV 会配一个图片压缩包，导入时一起上传。
          </p>
        ) : null}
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
            disabled={saving || building || !result || pending.length === 0}
            onClick={save}
          >
            {savedNames.length > 0 ? `保存剩余文件（${pending.length}）` : '保存文件'}
          </button>
          <button className="ghost-button" type="button" onClick={onClose}>关闭</button>
        </div>
      </div>
    </div>
  );
}
