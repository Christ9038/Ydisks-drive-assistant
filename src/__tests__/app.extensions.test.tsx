//! 扩展点测试：向 `App` 注入页面 / 设置面板 / 品牌，并通过 `useAppContext` 读取应用能力。
//!
//! bridge 与 Tauri 事件整体 mock（同 app.test.tsx），浏览器模式（isTauriRuntime=false）运行。

import { describe, it, expect, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import { Boxes } from 'lucide-react';

const bridge = vi.hoisted(() => ({
  isTauriRuntime: vi.fn(() => false),
  waitForNextPaint: vi.fn(() => Promise.resolve()),
  transferProviderShare: vi.fn(() => Promise.resolve({ shareUrl: 'https://share/x', savedFids: ['f1'], title: '资源' })),
  listProviderFolders: vi.fn(() => Promise.resolve([])),
  openProviderLogin: vi.fn(() => Promise.resolve()),
  startXunleiLogin: vi.fn(() => Promise.resolve({ userCode: 'UC1', qrcodeSvg: '<svg/>', qrcodeUrl: 'https://qr', expiresIn: 120 })),
  checkXunleiLogin: vi.fn(() => Promise.resolve({ status: 'pending' })),
  openXunleiReviewWindow: vi.fn(() => Promise.resolve()),
  closeXunleiReviewWindow: vi.fn(() => Promise.resolve()),
  loginXunleiPassword: vi.fn(() => Promise.resolve()),
  captureProviderLogin: vi.fn(() => Promise.resolve({ hasCredential: true, loginName: 'login-user', cookieCount: 3 })),
  checkProviderLogin: vi.fn(() => Promise.resolve({ hasCredential: true, loginName: 'checked-user', cookieCount: 3 })),
  saveProviderCredential: vi.fn(() => Promise.resolve({ hasCredential: true, loginName: 'saved-user', cookieCount: 3 })),
  clearProviderCredentialInDb: vi.fn(() => Promise.resolve()),
  loadBusinessSettings: vi.fn(() => Promise.resolve({ transferIntervals: { quark: 4, baidu: 4, xunlei: 4 }, hasApiKey: false })),
  importLegacyBusinessSettings: vi.fn(() => Promise.resolve({ transferIntervals: { quark: 4, baidu: 4, xunlei: 4 }, hasApiKey: false })),
  saveTransferIntervals: vi.fn((value) => Promise.resolve(value)),
  configureBackendApiKey: vi.fn(() => Promise.resolve({ maxLinks: 100, usedLinks: 0, remainingLinks: 100, shortlinkAccessStatus: 'ACTIVE' })),
  clearBackendApiKey: vi.fn(() => Promise.resolve()),
  listProviderAccountsFromDb: vi.fn(() => Promise.resolve([] as ProviderAccount[])),
  upsertProviderAccountToDb: vi.fn(() => Promise.resolve()),
  deleteProviderAccountFromDb: vi.fn(() => Promise.resolve()),
  importLegacyAccountsToDb: vi.fn(() => Promise.resolve(0)),
  engineSnapshot: vi.fn(() => Promise.resolve({ batches: [], histories: [] as unknown[] })),
  engineCreateBatch: vi.fn(() => Promise.resolve({})),
  enginePauseBatch: vi.fn(() => Promise.resolve()),
  engineContinueBatch: vi.fn(() => Promise.resolve()),
  engineRetryBatch: vi.fn(() => Promise.resolve()),
  engineRetryItem: vi.fn(() => Promise.resolve()),
  engineCancelBatch: vi.fn(() => Promise.resolve(true)),
  engineSetAvailableShortLinks: vi.fn(() => Promise.resolve()),
  listenEngineEvents: vi.fn(() => Promise.resolve(() => {})),
  parseImport: vi.fn(() => Promise.resolve({ accepted: [] as ParsedResource[], filtered: 0 })),
  createBackendLinks: vi.fn(() => Promise.resolve({ originalLinkId: 'L1', shortLinks: [] })),
  loadBackendAssets: vi.fn(() => Promise.resolve({
    quota: { maxLinks: 100, usedLinks: 0, remainingLinks: 100, shortlinkAccessStatus: 'ACTIVE' },
    accounts: [], channels: [], domains: [],
  })),
  loadBackendQuota: vi.fn(() => Promise.resolve({ maxLinks: 100, usedLinks: 0, remainingLinks: 100, shortlinkAccessStatus: 'ACTIVE' })),
  openLogDir: vi.fn(() => Promise.resolve('/logs')),
  openConsole: vi.fn(() => Promise.resolve()),
  downloadHistoryCsv: vi.fn((_history: HistoryRecord) => Promise.resolve('/out/history.csv' as string | null)),
}));
vi.mock('../lib/bridge', () => bridge);

const eventApi = vi.hoisted(() => ({ listen: vi.fn((_event: string, _cb: (e: { payload: unknown }) => void) => Promise.resolve(() => {})) }));
vi.mock('@tauri-apps/api/event', () => eventApi);

import App from '../App';
import { useAppContext, useStatusBar } from '../AppContext';
import type { AppExtensions } from '../extensions';
import type { HistoryRecord, ParsedResource } from '../lib/types';
import type { ProviderAccount } from '../types';

function ProbePage() {
  const ctx = useAppContext();
  return (
    <div>
      <span data-testid="probe-accounts">{ctx.providerAccounts.length}</span>
      <span data-testid="probe-theme">{ctx.themeMode}</span>
      <span data-testid="probe-key">{String(ctx.hasApiKey)}</span>
      <span data-testid="probe-backend">{`${ctx.backend.ydisksAccounts.length}/${ctx.backend.shortlinkOptions.length}/${ctx.backend.quota.maxLinks}`}</span>
      <button type="button" onClick={() => ctx.setToast({ message: '来自扩展的提示', tone: 'success' })}>弹出提示</button>
      <button type="button" onClick={() => ctx.navigate('history')}>去历史页</button>
    </div>
  );
}

const extensions: AppExtensions = {
  pages: [
    { key: 'pro-b', label: '扩展B', icon: Boxes, order: 2, render: () => <div>扩展B内容</div> },
    { key: 'pro-a', label: '扩展A', icon: Boxes, order: 1, render: () => <ProbePage /> },
    { key: 'pro-footer', label: '底部扩展', icon: Boxes, placement: 'footer', render: () => <div>底部扩展内容</div> },
  ],
  settingsSections: [{ key: 'pro-section', render: () => <section>扩展设置面板</section> }],
  brand: { title: '测试品牌', subtitle: 'PRO', logo: '/brand.png' },
};

describe('App 扩展点', () => {
  it("credentials: 'external' 隐藏 API Key 输入与清除入口，默认仍显示", () => {
    const { unmount } = render(<App />);
    expect(screen.getByLabelText('API Key')).toBeTruthy();
    expect(screen.getByLabelText('清除 API Key')).toBeTruthy();
    unmount();
    render(<App extensions={{ credentials: 'external' }} />);
    expect(screen.queryByLabelText('API Key')).toBeNull();
    expect(screen.queryByLabelText('清除 API Key')).toBeNull();
  });

  it('未传 extensions 时与 Lite 默认一致（无扩展导航，默认品牌）', () => {
    render(<App />);
    expect(screen.getByText('Ydisks批量转存助手', { selector: '.brand-title' })).toBeTruthy();
    expect(screen.queryByText('扩展A')).toBeNull();
    expect(screen.getAllByRole('button', { name: /任务|状态|历史记录/ }).length).toBeGreaterThanOrEqual(3);
  });

  it('扩展页面按 order 排在内置导航之后，并可切换渲染', () => {
    render(<App extensions={extensions} />);
    const labels = Array.from(document.querySelectorAll('.nav-list .nav-item')).map((node) => node.textContent);
    expect(labels).toEqual(['任务', '状态', '历史记录', '扩展A', '扩展B']);

    fireEvent.click(screen.getByRole('button', { name: '扩展B' }));
    expect(screen.getByText('扩展B内容')).toBeTruthy();
    expect(screen.getByRole('heading', { level: 1, name: '扩展B' })).toBeTruthy();
  });

  it('footer 扩展页位于设置按钮之前的底部区域', () => {
    render(<App extensions={extensions} />);
    const footer = document.querySelector('.sidebar-footer') as HTMLElement;
    expect(Array.from(footer.querySelectorAll('button')).map((node) => node.textContent?.trim())).toEqual(['底部扩展', '设置']);
    fireEvent.click(screen.getByRole('button', { name: '底部扩展' }));
    expect(screen.getByText('底部扩展内容')).toBeTruthy();
  });

  it('扩展页通过 useAppContext 读取数据并调用 setToast / navigate', () => {
    render(<App extensions={extensions} />);
    fireEvent.click(screen.getByRole('button', { name: '扩展A' }));
    expect(screen.getByTestId('probe-accounts').textContent).toBe('0');
    expect(screen.getByTestId('probe-theme').textContent).toMatch(/light|dark|system/);
    expect(screen.getByTestId('probe-key').textContent).toBe('false');
    // 未连接后台：资产为空、额度为 0。
    expect(screen.getByTestId('probe-backend').textContent).toBe('0/0/0');

    fireEvent.click(screen.getByRole('button', { name: '弹出提示' }));
    expect(screen.getByRole('status').textContent).toBe('来自扩展的提示');

    fireEvent.click(screen.getByRole('button', { name: '去历史页' }));
    expect(screen.getByRole('heading', { level: 1, name: '历史记录' })).toBeTruthy();
  });

  it('设置页末尾渲染扩展设置面板', () => {
    render(<App extensions={extensions} />);
    fireEvent.click(screen.getByRole('button', { name: /设置/ }));
    expect(screen.getByText('扩展设置面板')).toBeTruthy();
  });

  it('全局扩展在任意页面都渲染，且可使用 AppContext', () => {
    function GlobalProbe() {
      const { activePage, setToast } = useAppContext();
      return (
        <button type="button" data-testid="global-probe" onClick={() => setToast({ message: '来自全局扩展', tone: 'success' })}>
          {activePage}
        </button>
      );
    }
    render(<App extensions={{ ...extensions, globals: [{ key: 'probe', render: () => <GlobalProbe /> }] }} />);
    expect(screen.getByTestId('global-probe').textContent).toBe('tasks');
    fireEvent.click(screen.getByRole('button', { name: /设置/ }));
    expect(screen.getByTestId('global-probe').textContent).toBe('settings');
    fireEvent.click(screen.getByTestId('global-probe'));
    expect(screen.getByRole('status').textContent).toBe('来自全局扩展');
  });

  it('品牌信息覆盖标题 / 副标题 / 图标', () => {
    render(<App extensions={extensions} />);
    expect(screen.getByText('测试品牌', { selector: '.brand-title' })).toBeTruthy();
    expect(screen.getByText('PRO', { selector: '.brand-subtitle' })).toBeTruthy();
    expect(document.querySelector('.brand-mark img')?.getAttribute('src')).toBe('/brand.png');
  });

  it('未注册的页面键渲染为空而不崩溃（回退到任务页标题）', () => {
    function Navigator() {
      const ctx = useAppContext();
      return <button type="button" onClick={() => ctx.navigate('ghost')}>去幽灵页</button>;
    }
    render(<App extensions={{ pages: [{ key: 'nav', label: '导航器', icon: Boxes, render: () => <Navigator /> }] }} />);
    fireEvent.click(screen.getByRole('button', { name: '导航器' }));
    fireEvent.click(screen.getByRole('button', { name: '去幽灵页' }));
    expect(screen.getByRole('heading', { level: 1, name: '任务' })).toBeTruthy();
  });

  it('在 App 之外使用 useAppContext 会抛出明确错误', () => {
    const spy = vi.spyOn(console, 'error').mockImplementation(() => {});
    expect(() => render(<ProbePage />)).toThrow('useAppContext 只能在 <App> 内部使用');
    spy.mockRestore();
  });

  it('页头显示内置页面的副标题与底部状态栏版本', () => {
    render(<App extensions={extensions} />);
    expect(document.querySelector('.topbar-subtitle')?.textContent).toContain('批量转存');
    expect(document.querySelector('.statusbar-version')?.textContent).toMatch(/v\d/);
    expect(document.querySelector('.context-panel')).toBeNull();
    expect(document.querySelector('.app-shell.has-panel')).toBeNull();
  });

  it('扩展页声明 panel 时出现上下文面板，并可用 useStatusBar 写状态栏', () => {
    function Page() {
      useStatusBar('共 3 项');
      return <div>页面主体</div>;
    }
    render(<App extensions={{ pages: [{
      key: 'withpanel', label: '带面板', icon: Boxes, subtitle: '扩展副标题',
      panel: () => <div>账号列表</div>, render: () => <Page />,
    }] }} />);
    expect(document.querySelector('.context-panel')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: '带面板' }));
    expect(document.querySelector('.context-panel')?.textContent).toContain('账号列表');
    expect(document.querySelector('.app-shell.has-panel')).toBeTruthy();
    expect(document.querySelector('.topbar-subtitle')?.textContent).toBe('扩展副标题');
    expect(document.querySelector('.statusbar-text')?.textContent).toBe('共 3 项');
    fireEvent.click(screen.getByRole('button', { name: '任务' }));
    expect(document.querySelector('.statusbar-text')?.textContent).toBe('');
    expect(document.querySelector('.context-panel')).toBeNull();
  });
});
