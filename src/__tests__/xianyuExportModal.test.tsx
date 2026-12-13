import { describe, expect, it, vi, beforeEach } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';

vi.mock('../lib/bridge', () => ({
  buildXianyuExport: vi.fn(),
  saveTextFile: vi.fn(),
  saveBinaryFile: vi.fn(),
  readExportArchive: vi.fn(),
  pickImageFolder: vi.fn(),
  saveExportFiles: vi.fn(),
  isTauriRuntime: vi.fn(() => true),
}));

import { buildXianyuExport, isTauriRuntime, pickImageFolder, readExportArchive, saveBinaryFile, saveExportFiles, saveTextFile } from '../lib/bridge';
import { XianyuExportModal } from '../components/XianyuExportModal';
import type { ExportLink, XianyuExportResult } from '../lib/xianyuExport';

const links: ExportLink[] = [
  { title: 'A', provider: 'quark', shareUrl: 'https://pan/a' },
];
const result = (patch: Partial<XianyuExportResult> = {}): XianyuExportResult => ({
  files: [{ fileName: 'a.csv', content: 'x', rows: 1 }, { fileName: 'b.csv', content: 'y', rows: 1 }],
  exported: 2, skipped: [], warnings: [], firstRows: [], ...patch,
});

beforeEach(() => {
  vi.mocked(buildXianyuExport).mockReset().mockResolvedValue(result());
  vi.mocked(saveTextFile).mockReset().mockResolvedValue('/tmp/x');
  vi.mocked(isTauriRuntime).mockReturnValue(true);
  vi.mocked(pickImageFolder).mockReset().mockResolvedValue('/pics');
  vi.mocked(readExportArchive).mockReset().mockResolvedValue('QUJD');
  vi.mocked(saveBinaryFile).mockReset().mockResolvedValue('/tmp/a.zip');
});

describe('XianyuExportModal', () => {
  it('展示预览、警告和跳过信息，并保存全部文件', async () => {
    vi.mocked(buildXianyuExport).mockResolvedValue(result({ warnings: ['未填写价格'], skipped: [{ title: 'B', reason: '没有可用的链接' }, { title: 'C', reason: '标题为空' }] }));
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    expect(await screen.findByText('未填写价格')).toBeTruthy();
    expect(screen.getByText(/跳过 2 条（没有可用的链接 等）/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText('已保存 2 个文件')).toBeTruthy();
    expect(saveTextFile).toHaveBeenCalledTimes(2);
  });

  it('桌面端取消保存对话框时停止后续文件，之后可以只保存剩余的', async () => {
    vi.mocked(saveTextFile).mockResolvedValueOnce(null);
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText(/已保存 0 个文件，还剩 2 个未保存/)).toBeTruthy();
    expect(saveTextFile).toHaveBeenCalledTimes(1);
    // 一个都没保存成功，按钮仍叫“保存文件”
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText('已保存 2 个文件')).toBeTruthy();
    expect(saveTextFile).toHaveBeenCalledTimes(3);
  });

  it('只取消第二个文件时，已保存的第一个不会重复保存', async () => {
    vi.mocked(saveTextFile).mockResolvedValueOnce('/tmp/a').mockResolvedValueOnce(null);
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText(/已保存 1 个文件，还剩 1 个未保存/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '保存剩余文件（1）' }));
    expect(await screen.findByText('已保存 2 个文件')).toBeTruthy();
    expect(vi.mocked(saveTextFile).mock.calls.map((call) => call[0])).toEqual(['a.csv', 'b.csv', 'b.csv']);
  });

  it('浏览器下载返回 null 也算已保存，并提示可能被拦截', async () => {
    vi.mocked(isTauriRuntime).mockReturnValue(false);
    vi.mocked(saveTextFile).mockResolvedValue(null);
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    expect(screen.getByText(/阻止多个下载/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText('已保存 2 个文件')).toBeTruthy();
  });

  it('浏览器里文件太多时不下载，提示改用桌面版', async () => {
    vi.mocked(isTauriRuntime).mockReturnValue(false);
    vi.mocked(buildXianyuExport).mockResolvedValue(result({ files: Array.from({ length: 21 }, (_, n) => ({ fileName: `f${n}.csv`, content: 'x', rows: 1 })) }));
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText(/浏览器一次下载太多会被拦截/)).toBeTruthy();
    expect(saveTextFile).not.toHaveBeenCalled();
  });

  it('结果带图片压缩包却没有图片文件夹时不保存', async () => {
    const archive = { fileName: 'a-图片.zip', entries: [{ zipPath: 'images/001.jpg', fileName: 'A.jpg' }], bytes: 4 };
    vi.mocked(buildXianyuExport).mockResolvedValue(result({ files: [{ fileName: 'a.csv', content: 'x', rows: 1, archive }] }));
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText('商品图片文件夹丢失，请重新选择图片文件夹')).toBeTruthy();
    expect(saveTextFile).not.toHaveBeenCalled();
  });

  it('保存期间选项变了：不把新预览里同名文件标成已保存', async () => {
    let finish: (path: string) => void = () => {};
    vi.mocked(saveTextFile).mockReset().mockReturnValueOnce(new Promise((resolve) => { finish = resolve; })).mockResolvedValue('/tmp/x');
    vi.mocked(buildXianyuExport).mockReset().mockImplementation(async () => result());
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    await waitFor(() => expect(saveTextFile).toHaveBeenCalledTimes(1));
    fireEvent.change(screen.getAllByRole('textbox')[0], { target: { value: '9.9' } });
    await waitFor(() => expect(vi.mocked(buildXianyuExport).mock.calls.length).toBeGreaterThan(1));
    finish('/tmp/a.csv');
    expect(await screen.findByText(/保存期间导出设置已改变/)).toBeTruthy();
  });

  it('重新生成期间不能保存，打开后父组件换了 links 也不会重新生成', async () => {
    let release: (value: XianyuExportResult) => void = () => {};
    vi.mocked(buildXianyuExport).mockReset().mockResolvedValueOnce(result()).mockReturnValueOnce(new Promise((resolve) => { release = resolve; }));
    const { rerender } = render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    const save = screen.getByRole('button', { name: '保存文件' }) as HTMLButtonElement;
    expect(save.disabled).toBe(false);
    fireEvent.change(screen.getAllByRole('textbox')[0], { target: { value: '9.9' } });
    await waitFor(() => expect(save.disabled).toBe(true));
    release(result());
    await waitFor(() => expect(save.disabled).toBe(false));
    const calls = vi.mocked(buildXianyuExport).mock.calls.length;
    rerender(<XianyuExportModal links={[...links]} fileStem="stem" onClose={() => {}} />);
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(vi.mocked(buildXianyuExport).mock.calls.length).toBe(calls);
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
    const [target] = screen.getAllByRole('combobox');
    fireEvent.change(target, { target: { value: 'listing' } });
    expect(await screen.findByText('账号 ID（可留空）')).toBeTruthy();
    fireEvent.change(target, { target: { value: 'card_batch' } });
    expect(await screen.findByText(/发货文案模板/)).toBeTruthy();
    fireEvent.change(screen.getByRole('textbox'), { target: { value: '{url}' } });
    await waitFor(() => expect(vi.mocked(buildXianyuExport).mock.calls.at(-1)?.[1]).toMatchObject({ target: 'card_batch', contentTemplate: '{url}' }));
    // 导出的都是原始分享链接，没有链接类型 / 渠道选项
    expect(screen.queryByText('链接类型')).toBeNull();
    expect(screen.queryByText('短链渠道')).toBeNull();
  });

  it('商品字段可编辑，库存非整数时提示并不传，可复制发货模板示例', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    const [price, stock, image, template] = screen.getAllByRole('textbox') as HTMLInputElement[];
    fireEvent.change(price, { target: { value: '9.9' } });
    fireEvent.change(stock, { target: { value: 'abc' } });
    fireEvent.change(image, { target: { value: 'https://img/1.jpg' } });
    fireEvent.change(template, { target: { value: '7' } });
    expect(await screen.findByText('库存不是整数')).toBeTruthy();
    await waitFor(() => expect(vi.mocked(buildXianyuExport).mock.calls.at(-1)?.[1]).toMatchObject({ price: '9.9', stock: 'abc', imageUrl: 'https://img/1.jpg', deliveryTemplateId: '7' }));
    fireEvent.change(stock, { target: { value: '5' } });
    await waitFor(() => expect(screen.queryByText('库存不是整数')).toBeNull());
    fireEvent.click(screen.getByRole('button', { name: '复制' }));
    expect(await screen.findByText('已复制发货模板示例')).toBeTruthy();
    expect(writeText).toHaveBeenCalledWith('链接：{{custom.link}} 提取码：{{custom.code}}');
  });

  it('批量铺货可填写账号 ID', async () => {
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.change(screen.getAllByRole('combobox')[0], { target: { value: 'listing' } });
    const account = (await screen.findByText('账号 ID（可留空）')).parentElement!.querySelector('input')!;
    fireEvent.change(account, { target: { value: 'acc-1' } });
    await waitFor(() => expect(vi.mocked(buildXianyuExport).mock.calls.at(-1)?.[1]).toMatchObject({ accountId: 'acc-1' }));
  });

  it('右上角关闭、底部关闭与遮罩都触发 onClose，点窗口内部不关闭', async () => {
    const onClose = vi.fn();
    render(<XianyuExportModal links={links} fileStem="stem" onClose={onClose} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.click(screen.getByText('导出为虚拟商品', { selector: 'h2' }));
    expect(onClose).not.toHaveBeenCalled();
    for (const button of screen.getAllByRole('button', { name: '关闭' })) fireEvent.click(button);
    expect(onClose).toHaveBeenCalledTimes(2);
    fireEvent.click(screen.getByRole('dialog'));
    expect(onClose).toHaveBeenCalledTimes(3);
  });

  it('选择图片文件夹后带着文件夹重新生成，保存时把 CSV 和图片压缩包一起存', async () => {
    const archive = { fileName: 'a-图片.zip', entries: [{ zipPath: 'images/001.jpg', fileName: 'A.jpg' }], bytes: 4 };
    vi.mocked(buildXianyuExport).mockResolvedValue(result({ files: [{ fileName: 'a.csv', content: 'x', rows: 1, archive }, { fileName: 'b.csv', content: 'y', rows: 1, archive: null }], exported: 2, firstRows: [{ index: 0, title: 'A' }, { index: 1, title: 'B' }] }));
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.click(screen.getByRole('button', { name: '选择文件夹' }));
    expect(await screen.findByText('/pics')).toBeTruthy();
    await waitFor(() => expect(vi.mocked(buildXianyuExport).mock.calls.at(-1)?.[2]).toBe('/pics'));
    expect(await screen.findByText(/按商品序号匹配到 1 张图片/)).toBeTruthy();
    // 提示出前几个商品对应的文件夹序号；可以选用多张图
    expect(await screen.findByText(/0 = A；1 = B/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText(/每个商品用哪几张图/), { target: { value: '0-1' } });
    await waitFor(() => expect(vi.mocked(buildXianyuExport).mock.calls.at(-1)?.[1].imageNumbers).toBe('0-1'));
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText('已保存 2 个文件')).toBeTruthy();
    expect(readExportArchive).toHaveBeenCalledWith('/pics', archive.entries);
    expect(saveBinaryFile).toHaveBeenCalledWith('a-图片.zip', 'QUJD');
    // 清除后回到不带图片文件夹
    fireEvent.click(screen.getByRole('button', { name: '清除' }));
    await waitFor(() => expect(vi.mocked(buildXianyuExport).mock.calls.at(-1)?.[2]).toBe(''));
  });

  it('取消图片文件夹选择不改变状态；选择出错时提示；取消压缩包保存时停止', async () => {
    vi.mocked(pickImageFolder).mockResolvedValueOnce(null).mockRejectedValueOnce(new Error('对话框异常'));
    const archive = { fileName: 'a-图片.zip', entries: [{ zipPath: 'images/001.jpg', fileName: 'A.jpg' }], bytes: 4 };
    vi.mocked(buildXianyuExport).mockResolvedValue(result({ files: [{ fileName: 'a.csv', content: 'x', rows: 1, archive }, { fileName: 'b.csv', content: 'y', rows: 1, archive: null }] }));
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    fireEvent.click(screen.getByRole('button', { name: '选择文件夹' }));
    await waitFor(() => expect(pickImageFolder).toHaveBeenCalledTimes(1));
    expect(screen.getByText('未选择')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '选择文件夹' }));
    expect(await screen.findByText('对话框异常')).toBeTruthy();
    // 先成功选一次，再在保存压缩包时取消
    vi.mocked(pickImageFolder).mockResolvedValueOnce('/pics');
    fireEvent.click(screen.getByRole('button', { name: '选择文件夹' }));
    await screen.findByText('/pics');
    // 先等带着图片文件夹的那次重新生成发出并完成，再点保存（否则按钮还没进入“生成中”，点击落在旧状态上）。
    await waitFor(() => expect(vi.mocked(buildXianyuExport).mock.calls.at(-1)?.[2]).toBe('/pics'));
    vi.mocked(saveBinaryFile).mockResolvedValueOnce(null);
    await new Promise((resolve) => setTimeout(resolve, 400));
    await waitFor(() => expect((screen.getByRole('button', { name: '保存文件' }) as HTMLButtonElement).disabled).toBe(false));
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    expect(await screen.findByText(/已保存 0 个文件，还剩 2 个未保存/)).toBeTruthy();
  });

  it('不在桌面端时不能选择图片文件夹', async () => {
    vi.mocked(isTauriRuntime).mockReturnValue(false);
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    expect((screen.getByRole('button', { name: '选择文件夹' }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('连续修改选项只在停下后重新生成一次', async () => {
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 2 条/);
    const before = vi.mocked(buildXianyuExport).mock.calls.length;
    const price = screen.getByText('价格（元）').closest('label')!.querySelector('input')!;
    for (const value of ['1', '12', '12.', '12.5']) fireEvent.change(price, { target: { value } });
    await waitFor(() => expect(vi.mocked(buildXianyuExport).mock.calls.length).toBe(before + 1));
    expect(vi.mocked(buildXianyuExport).mock.calls.at(-1)?.[1]).toMatchObject({ price: '12.5' });
  });

  it('文件很多时桌面端只选一次文件夹，整批写入', async () => {
    const many = Array.from({ length: 5 }, (_, n) => ({ fileName: `f${n}.csv`, content: 'x', rows: 1 }));
    vi.mocked(buildXianyuExport).mockResolvedValue(result({ files: many, exported: 5 }));
    vi.mocked(saveExportFiles).mockReset().mockResolvedValue(5);
    render(<XianyuExportModal links={links} fileStem="stem" onClose={() => {}} />);
    await screen.findByText(/将导出 5 条/);
    // 先取消选文件夹：什么都没保存，可以再点
    vi.mocked(pickImageFolder).mockResolvedValueOnce(null);
    fireEvent.click(screen.getByRole('button', { name: '保存文件' }));
    await waitFor(() => expect(pickImageFolder).toHaveBeenCalledTimes(1));
    expect(saveExportFiles).not.toHaveBeenCalled();
    fireEvent.click(await screen.findByRole('button', { name: '保存文件' }));
    expect(await screen.findByText(/已保存 5 个文件（共 5 个文件，位置：\/pics）/)).toBeTruthy();
    expect(saveExportFiles).toHaveBeenCalledWith('/pics', many, '');
    expect(saveTextFile).not.toHaveBeenCalled();
  });
});
