//! 前端扩展点：让外部构建（如闭源的 Pro 版）在不修改 Lite 代码的前提下，
//! 向 `App` 注入额外页面、设置面板与品牌信息。
//!
//! 这是一份**公开 API**：下游依赖此文件的形状，修改时需保持向后兼容或同步下游。

import type { LucideIcon } from 'lucide-react';
import type { ReactNode } from 'react';

/** 扩展页面：出现在侧边栏导航并在被选中时渲染。 */
export interface ExtensionPage {
  /** 页面唯一键；不得与内置页面键（tasks / status / history / settings）重复。 */
  key: string;
  /** 导航与顶栏标题。 */
  label: string;
  icon: LucideIcon;
  /** 导航位置：`primary` 排在内置主导航之后（默认），`footer` 排在设置按钮之前。 */
  placement?: 'primary' | 'footer';
  /** 同一位置内的排序，数值小的在前；默认 0，相同则保持注册顺序。 */
  order?: number;
  /** 页头标题下方的一句话说明（可选，扩展 API v1.3）。 */
  subtitle?: string;
  /**
   * 上下文面板（可选，扩展 API v1.3）：提供后在图标栏与页面之间出现一栏，
   * 适合放账号列表 / 分类 / 筛选等「选择范围」的内容。
   */
  panel?: () => ReactNode;
  /** 页面内容；需要应用数据/能力时在其中使用 `useAppContext()`。 */
  render: () => ReactNode;
}

/** 追加到设置页末尾的设置面板。 */
export interface SettingsSection {
  key: string;
  render: () => ReactNode;
}

/**
 * 全局扩展：不论当前在哪个页面都会渲染（挂在 `AppContext` 内、页面布局之外），
 * 用于常驻的事件监听、全局提示等。组件自身负责定位，不渲染内容时返回 `null`。
 */
export interface GlobalExtension {
  key: string;
  render: () => ReactNode;
}

/** 品牌信息：覆盖侧边栏标题 / 副标题 / 图标。 */
export interface BrandInfo {
  title: string;
  subtitle?: string;
  /** 图标 URL，默认 `/icon.png`。 */
  logo?: string;
}

/** `App` 的扩展入口。 */
export interface AppExtensions {
  pages?: ExtensionPage[];
  settingsSections?: SettingsSection[];
  /** 常驻的全局组件（可选，新增于扩展 API v1.1，旧下游不受影响）。 */
  globals?: GlobalExtension[];
  brand?: BrandInfo;
  /**
   * 后台凭证来源（可选，新增于扩展 API v1.2）：默认 `apiKey`（用户在顶栏填写 API Key）；
   * `external` 表示宿主自己提供凭证（如账户登录），界面隐藏 API Key 输入与清除入口，只显示连接状态。
   */
  credentials?: 'apiKey' | 'external';
}

/** Lite 默认扩展：空。 */
export const liteExtensions: AppExtensions = {};

/** 内置页面键，扩展页面键不得与之冲突。 */
export const corePageKeys = ['tasks', 'status', 'history', 'settings'] as const;
