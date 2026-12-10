import { describe, expect, it, vi, beforeEach } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';

vi.mock('../lib/bridge', () => ({
  buildXianyuExport: vi.fn(),
  saveTextFile: vi.fn(),
  isTauriRuntime: vi.fn(() => true),
}));

import { buildXianyuExport, isTauriRuntime, saveTextFile } from '../lib/bridge';
import { XianyuExportModal } from '../components/XianyuExportModal';
import type { ExportLink, XianyuExportResult } from '../lib/xianyuExport';

const links: ExportLink[] = [
  { title: 'A', provider: 'quark', shareUrl: 'https://pan/a', shortLinks: [{ channelName: '闲鱼', shortUrl: 'https://t/a' }] },
];
const result = (patch: Partial<XianyuExportResult> = {}): XianyuExportResult => ({
  files: [{ fileName: 'a.csv', content: 'x', rows: 1 }, { fileName: 'b.csv', content: 'y', rows: 1 }],
  exported: 2, skipped: [], warnings: [], ...patch,
});

beforeEach(() => {
  vi.mocked(buildXianyuExport).mockReset().mockResolvedValue(result());
  vi.mocked(saveTextFile).mockReset().mockResolvedValue('/tmp/x');
  vi.mocked(isTauriRuntime).mockReturnValue(true);
});

describe('XianyuExportModal', () => {
  it('展示预览、警告和跳过信息，并保存全部文件', async () => {
    vi.mocked(buildXianyuExport).mockResolvedValue(result({ warnings: ['未填写价格'], skipped: [{ title: 'B', reason: '没有可用的链接' }, { title: 'C', reason: '标题为空' }] }));
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    expect(await screen.findByText('未填写价格')).toBeTruthy();
    expect(screen.getByText(/跳过 2 条（没有可用的链接 等）/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText('已保存 2 / 2 个文件')).toBeTruthy();
    expect(saveTextFile).toHaveBeenCalledTimes(2);
  });

  it('桌面端取消保存对话框时停止后续文件', async () => {
    vi.mocked(saveTextFile).mockResolvedValueOnce(null);
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText('已保存 0 / 2 个文件')).toBeTruthy();
    expect(saveTextFile).toHaveBeenCalledTimes(1);
  });

  it('浏览器下载返回 null 也算已保存', async () => {
    vi.mocked(isTauriRuntime).mockReturnValue(false);
    vi.mocked(saveTextFile).mockResolvedValue(null);
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText('已保存 2 / 2 个文件')).toBeTruthy();
  });

  it('保存失败时显示错误', async () => {
    vi.mocked(saveTextFile).mockRejectedValueOnce(new Error('写入失败'));
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText('写入失败')).toBeTruthy();
  });

  it('生成失败时显示错误并禁用保存', async () => {
    vi.mocked(buildXianyuExport).mockRejectedValue(new Error('请选择导出目标'));
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    expect(await screen.findByText('请选择导出目标')).toBeTruthy();
    expect((screen.getByRole('button', { name: '保存文件' }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('没有可导出文件时禁用保存', async () => {
    vi.mocked(buildXianyuExport).mockResolvedValue(result({ files: [], exported: 0 }));
    render(<XianyuExportModal links={[]} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 0 条/);
    expect((screen.getByRole('button', { name: '保存文件' }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('切换目标会重新生成，卡密组显示文案模板、批量铺货显示账号 ID', async () => {
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    expect(screen.getByText('价格（元）')).toBeTruthy();
    const [target, source] = screen.getAllByRole('combobox');
    fireEvent.change(target, { target: { value: 'listing' } });
    expect(await screen.findByText('闲鱼账号 ID（可留空）')).toBeTruthy();
    fireEvent.change(target, { target: { value: 'card_batch' } });
    expect(await screen.findByText(/发货文案模板/)).toBeTruthy();
    fireEvent.change(screen.getByRole('textbox'), { target: { value: '{url}' } });
    fireEvent.change(source, { target: { value: 'short:闲鱼' } });
    await waitFor(() => expect(vi.mocked(buildXianyuExport).mock.calls.at(-1)?.[1]).toMatchObject({ target: 'card_batch', contentTemplate: '{url}', linkSource: 'short:闲鱼' }));
  });

  it('商品字段可编辑，库存非数字按 0 处理，可复制发货模板示例', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    const [price, stock, image, template] = screen.getAllByRole('textbox') as HTMLInputElement[];
    fireEvent.change(price, { target: { value: '9.9' } });
    fireEvent.change(stock, { target: { value: 'abc' } });
    fireEvent.change(image, { target: { value: 'https://img/1.jpg' } });
    fireEvent.change(template, { target: { value: '7' } });
    await waitFor(() => expect(vi.mocked(buildXianyuExport).mock.calls.at(-1)?.[1]).toMatchObject({ price: '9.9', stock: 0, imageUrl: 'https://img/1.jpg', deliveryTemplateId: '7' }));
    fireEvent.click(screen.getByRole('button', { name: '复制' }));
    expect(await screen.findByText('已复制发货模板示例')).toBeTruthy();
    expect(writeText).toHaveBeenCalledWith('链接：{{custom.link}} 提取码：{{custom.code}}');
  });

  it('批量铺货可填写账号 ID', async () => {
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.change(screen.getAllByRole('combobox')[0], { target: { value: 'listing' } });
    const account = (await screen.findByText('闲鱼账号 ID（可留空）')).parentElement!.querySelector('input')!;
    fireEvent.change(account, { target: { value: 'acc-1' } });
    await waitFor(() => expect(vi.mocked(buildXianyuExport).mock.calls.at(-1)?.[1]).toMatchObject({ accountId: 'acc-1' }));
  });

  it('右上角关闭、底部关闭与遮罩都触发 onClose，点窗口内部不关闭', async () => {
    const onClose = vi.fn();
    render(<XianyuExportModal links={links} fileStem="stem" onClose={onClose} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.click(screen.getByText('导出到闲鱼助手', { selector: 'h2' }));
    expect(onClose).not.toHaveBeenCalled();
    for (const button of screen.getAllByRole('button', { name: '关闭' })) fireEvent.click(button);
    expect(onClose).toHaveBeenCalledTimes(2);
    fireEvent.click(screen.getByRole('dialog'));
    expect(onClose).toHaveBeenCalledTimes(3);
  });
});
