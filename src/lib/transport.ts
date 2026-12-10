// 传输层：前端与 Rust 核心之间唯一的调用 / 事件通道。
//
// - 桌面（Tauri）：与窗口无关的命令统一走通用命令 `core_invoke_command`（由核心注册表分发），
//   必须使用原生窗口 / 对话框的命令仍是各自的 Tauri 命令；事件走 Tauri 事件。
// - 服务（HTTP）：页面由服务端提供时，服务端在 `window.__YDISKS_TRANSPORT__` 标记 `'http'`，
//   命令走 `POST /api/invoke/{name}`，事件走 SSE `/api/events`。
// 业务代码只通过 `lib/bridge` 使用本模块，不直接依赖 Tauri。

import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { listen as tauriListen } from '@tauri-apps/api/event';

/** 必须在桌面壳里用原生窗口 / 对话框完成的命令；服务模式不提供。 */
export const NATIVE_COMMANDS: ReadonlySet<string> = new Set([
  'open_provider_login_window_command',
  'open_xunlei_review_window_command',
  'close_xunlei_review_window_command',
  'capture_provider_login_command',
  'save_text_file_command',
  'save_binary_file_command',
  'pick_image_folder_command',
  'build_xianyu_export_images_command',
  'read_export_archive_command',
  'save_export_files_command',
  'open_log_dir_command',
  'open_console_command',
]);

/** 事件回调的入参形状（与 Tauri 事件一致）。 */
export interface TransportEvent<T> {
  payload: T;
}

type Win = Window & { __TAURI_INTERNALS__?: unknown; __YDISKS_TRANSPORT__?: string };

const win = (): Win | undefined => (typeof window === 'undefined' ? undefined : (window as Win));

/** 当前是否运行在 Tauri 桌面壳中。 */
export const isTauriShell = (): boolean => {
  const w = win();
  return w !== undefined && '__TAURI_INTERNALS__' in w;
};

/** 当前是否由服务端（HTTP）提供页面。 */
export const isHttpShell = (): boolean => win()?.__YDISKS_TRANSPORT__ === 'http';

/** 是否有可用的 Rust 后端（桌面或服务）。浏览器纯预览为 `false`。 */
export const hasBackend = (): boolean => isTauriShell() || isHttpShell();

/** 当前环境是否有原生窗口 / 对话框能力（仅桌面）；界面据此降级登录与导出方式。 */
export const hasNativeUi = (): boolean => isTauriShell();

/** 窗口事件：服务端返回 401（需要重新登录管理界面）。 */
export const UNAUTHORIZED_EVENT = 'ydisks:unauthorized';

const httpInvoke = async <T>(name: string, args?: Record<string, unknown>): Promise<T> => {
  if (NATIVE_COMMANDS.has(name)) {
    throw { stage: 'transport', code: -501, message: '该操作需要桌面应用，服务模式暂不支持。' };
  }
  let response: Response;
  try {
    response = await fetch(`/api/invoke/${encodeURIComponent(name)}`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      credentials: 'same-origin',
      body: JSON.stringify(args ?? {}),
    });
  } catch (error) {
    throw { stage: 'http', code: -1, message: error instanceof Error ? error.message : String(error) };
  }
  const text = await response.text();
  let body: unknown = null;
  if (text.length > 0) {
    try {
      body = JSON.parse(text);
    } catch {
      body = null;
    }
  }
  if (!response.ok) {
    if (response.status === 401) {
      window.dispatchEvent(new Event(UNAUTHORIZED_EVENT));
    }
    if (body && typeof body === 'object') {
      throw body;
    }
    throw { stage: 'http', code: response.status, message: text || response.statusText };
  }
  return body as T;
};

/** 调用核心命令。参数键为 camelCase。 */
export const invoke = <T>(name: string, args?: Record<string, unknown>): Promise<T> => {
  if (isHttpShell()) {
    return httpInvoke<T>(name, args);
  }
  if (NATIVE_COMMANDS.has(name)) {
    return tauriInvoke<T>(name, args);
  }
  return tauriInvoke<T>('core_invoke_command', { name, args: args ?? {} });
};

// === 事件 ===

let source: EventSource | undefined;
let listenerCount = 0;

/** 订阅核心事件，返回取消订阅函数。 */
export const listen = async <T>(
  event: string,
  handler: (event: TransportEvent<T>) => void,
): Promise<() => void> => {
  if (!isHttpShell()) {
    return tauriListen<T>(event, handler);
  }
  if (!source) {
    source = new EventSource('/api/events');
  }
  const current = source;
  listenerCount += 1;
  const onMessage = (message: Event) => {
    try {
      handler({ payload: JSON.parse((message as MessageEvent<string>).data) as T });
    } catch {
      // 忽略无法解析的事件，避免打断其它订阅。
    }
  };
  current.addEventListener(event, onMessage);
  return () => {
    current.removeEventListener(event, onMessage);
    listenerCount -= 1;
    if (listenerCount === 0 && source === current) {
      current.close();
      source = undefined;
    }
  };
};
