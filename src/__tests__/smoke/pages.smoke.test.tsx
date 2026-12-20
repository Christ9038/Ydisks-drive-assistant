// 冒烟测试（发布门禁 2/4 的界面部分）：按桌面模式启动完整应用，逐个打开每个页面，
// 确认都能渲染出标题与内容、没有未捕获的异常。界面与桥接层用真实代码，只替换 Tauri 调用。
import { act, fireEvent, render, waitFor, within } from '@testing-library/react';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';

const unexpected: string[] = [];

vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn((command: string, payload?: { name?: string; args?: Record<string, unknown> }) => {
    const name = command === 'core_invoke_command' ? (payload?.name ?? '') : command;
    const settings = { transferIntervals: { quark: 4, baidu: 4, xunlei: 4 }, hasApiKey: false };
    const replies: Record<string, unknown> = {
      get_business_settings_command: settings,
      list_provider_accounts_command: [
        { id: 'a1', provider: 'quark', displayName: '冒烟账号', status: 'connected', loginName: 'u', purpose: '', lastChecked: '', hasCredential: true },
      ],
      upsert_provider_account_command: null,
      list_proxies_command: [],
      list_account_networks_command: [],
      engine_snapshot_command: { batches: [], histories: [] },
      engine_set_available_short_links_command: null,
    };
    if (name in replies) return Promise.resolve(replies[name]);
    unexpected.push(name);
    return Promise.reject(new Error(`冒烟测试没有准备命令 ${name}`));
  }),
}));

const errors: unknown[] = [];
const onError = (event: ErrorEvent) => errors.push(event.error);
const onRejection = (event: PromiseRejectionEvent) => errors.push(event.reason);

beforeAll(() => {
  Object.assign(window, { __TAURI_INTERNALS__: {} });
  window.addEventListener('error', onError);
  window.addEventListener('unhandledrejection', onRejection);
});
afterAll(() => {
  Reflect.deleteProperty(window, '__TAURI_INTERNALS__');
  window.removeEventListener('error', onError);
  window.removeEventListener('unhandledrejection', onRejection);
});

describe('冒烟：全部页面', () => {
  it('每个页面都能打开', async () => {
    const { default: App } = await import('../../App');
    render(<App />);
    const rail = () => within(document.querySelector('aside.sidebar') as HTMLElement);
    for (const page of ['任务', '状态', '历史记录', '设置', '任务']) {
      await act(async () => {
        fireEvent.click(rail().getByRole('button', { name: page }));
      });
      await waitFor(() => expect(document.querySelector('header.topbar h1')?.textContent).toBe(page));
      expect(document.querySelector('.content-grid')?.textContent?.length ?? 0, page).toBeGreaterThan(20);
    }
    // 确认走的是桌面模式（读到了账号），不是没有后端的空壳。
    await act(async () => {
      fireEvent.click(rail().getByRole('button', { name: '设置' }));
    });
    await waitFor(() => expect(document.body.textContent).toContain('冒烟账号'));
    expect(unexpected).toEqual([]);
    expect(errors).toEqual([]);
  }, 30_000);
});
