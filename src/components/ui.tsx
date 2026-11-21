//! 通用 UI 原子组件：标题、字段、徽标、进度条、提示框、空状态、主题切换。
//!
//! 这些组件均为受控、无副作用、无外部状态依赖，可在任意页面 / 弹窗中复用。
//! 仅依赖 `lib/constants` 的文案映射与 `lib/types` / `../types` 的类型。

import { memo, type ReactNode } from 'react';
import { AlertTriangle, CheckCircle2, ChevronRight, Database, Monitor, Moon, Search, Sun, XCircle, type LucideIcon } from 'lucide-react';

import { batchStatusLabels, statusLabels } from '../lib/constants';
import type { BatchMonitor, TaskStatus } from '../types';
import type { ThemeMode } from '../lib/types';

/** 主题模式选项（日间 / 夜间 / 自动），供 `ThemeModeControl` 渲染分段控件。 */
const themeModeOptions: Array<{ value: ThemeMode; label: string; icon: typeof Sun }> = [
  { value: 'light', label: '日间', icon: Sun },
  { value: 'dark', label: '夜间', icon: Moon },
  { value: 'system', label: '自动', icon: Monitor },
];

/** 区块标题：主标题 + 可选副标题。 */
export const SectionTitle = memo(function SectionTitle({ title, subtitle }: { title: string; subtitle?: string }) {
  return (
    <div className="section-title">
      <h2>{title}</h2>
      {subtitle ? <p>{subtitle}</p> : null}
    </div>
  );
});

/** 文本 / 密码字段；`onChange` 缺省时只读展示。`wide` 展开为整行宽度。 */
export function Field({
  label,
  onChange,
  secret = false,
  value,
  wide = false,
}: {
  label: string;
  onChange?: (value: string) => void;
  secret?: boolean;
  value: string;
  wide?: boolean;
}) {
  return (
    <label className={`field ${wide ? 'wide-field' : ''}`}>
      <span>{label}</span>
      <input type={secret ? 'password' : 'text'} value={value} readOnly={!onChange} onChange={(event) => onChange?.(event.target.value)} />
    </label>
  );
}

/** 受控下拉选择字段。 */
export function SelectField({
  label,
  onChange,
  options,
  value,
  disabled = false,
}: {
  label: string;
  onChange: (value: string) => void;
  options: Array<{ value: string; label: string }>;
  value: string;
  disabled?: boolean;
}) {
  return (
    <label className={`field select-field${disabled ? ' is-disabled' : ''}`}>
      <span>{label}</span>
      <select value={value} onChange={(event) => onChange(event.target.value)} disabled={disabled}>
        {options.map((option) => (
          <option key={option.value} value={option.value}>{option.label}</option>
        ))}
      </select>
    </label>
  );
}

/** 主题模式分段控件（日间 / 夜间 / 自动）。 */
export function ThemeModeControl({ value, onChange }: { value: ThemeMode; onChange: (mode: ThemeMode) => void }) {
  return (
    <div className="theme-mode-field">
      <span>显示模式</span>
      <div className="segmented-control" role="radiogroup" aria-label="显示模式">
        {themeModeOptions.map((option) => {
          const Icon = option.icon;
          const selected = option.value === value;
          return (
            <button
              aria-checked={selected}
              className={selected ? 'is-selected' : ''}
              key={option.value}
              role="radio"
              type="button"
              onClick={() => onChange(option.value)}
            >
              <Icon size={16} />
              {option.label}
            </button>
          );
        })}
      </div>
    </div>
  );
}

/** 指标卡：标签 + 数值，支持语义色调。 */
export const Metric = memo(function Metric({ label, value, tone = 'neutral' }: { label: string; value: string; tone?: 'neutral' | 'good' | 'warning' | 'danger' | 'info' }) {
  return (
    <div className={`metric metric-${tone}`}>
      <span>{label}</span>
      <strong>{value}</strong>
    </div>
  );
});

/** 通用状态徽标。 */
export const StatusPill = memo(function StatusPill({ tone, label, title }: { tone: 'success' | 'warning' | 'danger' | 'info'; label: string; title?: string }) {
  return <span className={`status-pill ${tone}`} title={title}>{label}</span>;
});

/** 单任务状态徽标：依据 `TaskStatus` 映射色调与文案。 */
export const TaskPill = memo(function TaskPill({ status }: { status: TaskStatus }) {
  const tone = status === 'done' ? 'success' : status === 'manual_required' || status === 'waiting_quota' || status === 'waiting_retry' ? 'warning' : 'info';
  return <StatusPill tone={tone} label={statusLabels[status]} />;
});

/** 批次状态徽标：依据批次状态映射色调与文案。 */
export const BatchStatusPill = memo(function BatchStatusPill({ status }: { status: BatchMonitor['status'] }) {
  const tone = status === 'manual_required' || status === 'waiting_quota' || status === 'waiting_retry' || status === 'queued' || status === 'paused' ? 'warning' : 'info';
  return <StatusPill tone={tone} label={batchStatusLabels[status]} />;
});

/** 进度条单元格：轨道填充宽度 + 百分比文字。 */
export const Progress = memo(function Progress({ value }: { value: number }) {
  return (
    <div className="progress-cell">
      <div className="progress-track">
        <span style={{ width: `${value}%` }} />
      </div>
      <em>{value}%</em>
    </div>
  );
});

/** 语义提示框（成功 / 警告 / 危险 / 信息），带图标与标题。 */
export const Callout = memo(function Callout({ tone, title, children }: { tone: 'success' | 'warning' | 'danger' | 'info'; title: string; children: string }) {
  const Icon = tone === 'success' ? CheckCircle2 : tone === 'danger' ? XCircle : tone === 'warning' ? AlertTriangle : Database;
  return (
    <div className={`callout ${tone}`}>
      <Icon size={18} />
      <div>
        <strong>{title}</strong>
        <p>{children}</p>
      </div>
    </div>
  );
});

/** 空状态占位：图标 + 标题 + 描述，可选自定义图标与引导按钮（不传时与旧版一致）。 */
export const EmptyState = memo(function EmptyState({
  title,
  description,
  icon: Icon = CheckCircle2,
  action,
}: {
  title: string;
  description: string;
  icon?: LucideIcon;
  action?: ReactNode;
}) {
  return (
    <div className="empty-state">
      <Icon size={34} />
      <strong>{title}</strong>
      <span>{description}</span>
      {action ? <div className="empty-state-action">{action}</div> : null}
    </div>
  );
});

type Tone = 'neutral' | 'good' | 'warning' | 'danger' | 'info';

/** 统计卡：在 `Metric` 之上加图标与说明；保持 `span 标签 + strong 数值` 结构。 */
export const StatCard = memo(function StatCard({
  label,
  value,
  tone = 'neutral',
  icon: Icon,
  hint,
}: {
  label: string;
  value: string;
  tone?: Tone;
  icon?: LucideIcon;
  hint?: string;
}) {
  return (
    <div className={`metric stat-card metric-${tone}`}>
      {Icon ? <Icon className="stat-card-icon" size={20} aria-hidden="true" /> : null}
      <span>{label}</span>
      <strong>{value}</strong>
      {hint ? <em className="stat-card-hint">{hint}</em> : null}
    </div>
  );
});

/** 小标签（分类 / 套餐 / 平台）。 */
export const Tag = memo(function Tag({ children, tone = 'neutral' }: { children: ReactNode; tone?: 'neutral' | 'info' | 'success' | 'warning' | 'danger' }) {
  return <span className={`tag tag-${tone}`}>{children}</span>;
});

/** 筛选条：分段标签 + 搜索框 + 右侧附加控件（如下拉、按钮）。 */
export function FilterBar({
  tabs,
  activeTab,
  onTabChange,
  search,
  onSearchChange,
  searchPlaceholder = '搜索',
  children,
}: {
  tabs?: Array<{ value: string; label: string; count?: number }>;
  activeTab?: string;
  onTabChange?: (value: string) => void;
  search?: string;
  onSearchChange?: (value: string) => void;
  searchPlaceholder?: string;
  children?: ReactNode;
}) {
  return (
    <div className="filter-bar">
      {tabs ? (
        <div className="segmented-control filter-tabs" role="tablist">
          {tabs.map((tab) => (
            <button
              aria-selected={tab.value === activeTab}
              className={tab.value === activeTab ? 'is-selected' : ''}
              key={tab.value}
              role="tab"
              type="button"
              onClick={() => onTabChange?.(tab.value)}
            >
              {tab.label}
              {tab.count !== undefined ? <em>{tab.count}</em> : null}
            </button>
          ))}
        </div>
      ) : null}
      {onSearchChange ? (
        <label className="filter-search">
          <Search size={16} aria-hidden="true" />
          <input
            aria-label={searchPlaceholder}
            placeholder={searchPlaceholder}
            type="search"
            value={search ?? ''}
            onChange={(event) => onSearchChange(event.target.value)}
          />
        </label>
      ) : null}
      {children ? <div className="filter-extra">{children}</div> : null}
    </div>
  );
}

/** 主从双栏：左侧列表，右侧详情；窄屏上下堆叠。 */
export function MasterDetail({ master, detail }: { master: ReactNode; detail: ReactNode }) {
  return (
    <div className="master-detail">
      <div className="master-pane">{master}</div>
      <div className="detail-pane">{detail}</div>
    </div>
  );
}

/** 选项卡片：图标 + 标题 + 副说明，单选语义（`role="radio"`）。 */
export const OptionCard = memo(function OptionCard({
  title,
  description,
  icon: Icon,
  selected,
  disabled = false,
  onSelect,
}: {
  title: string;
  description?: string;
  icon?: LucideIcon;
  selected: boolean;
  disabled?: boolean;
  onSelect: () => void;
}) {
  return (
    <button
      aria-checked={selected}
      className={`option-card${selected ? ' is-selected' : ''}`}
      disabled={disabled}
      role="radio"
      type="button"
      onClick={onSelect}
    >
      {Icon ? <Icon className="option-card-icon" size={22} aria-hidden="true" /> : null}
      <strong>{title}</strong>
      {description ? <span>{description}</span> : null}
    </button>
  );
});

/** 底部固定操作条：左侧说明，右侧按钮。 */
export function StickyActionBar({ summary, children }: { summary?: ReactNode; children: ReactNode }) {
  return (
    <div className="sticky-action-bar">
      <div className="sticky-action-summary">{summary}</div>
      <div className="sticky-action-buttons">{children}</div>
    </div>
  );
}

/** 容量条：已用 / 总量，超过 90% 转危险色。`total` 为 0 时不渲染进度。 */
export const CapacityBar = memo(function CapacityBar({ used, total, label }: { used: number; total: number; label?: string }) {
  const ratio = total > 0 ? Math.min(100, Math.max(0, (used / total) * 100)) : 0;
  const level = ratio >= 90 ? 'danger' : ratio >= 70 ? 'warning' : 'ok';
  return (
    <div className="capacity-bar">
      {label ? <span className="capacity-label">{label}</span> : null}
      <div className={`progress-track capacity-${level}`} role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(ratio)}>
        <span style={{ width: `${ratio}%` }} />
      </div>
    </div>
  );
});

/** 账号卡：头像 + 名称 + 副信息 + 状态/套餐标签 + 可选容量条；`onSelect` 存在时可点选。 */
export function AccountCard({
  name,
  subtitle,
  avatar,
  badge,
  status,
  capacity,
  selected = false,
  onSelect,
}: {
  name: string;
  subtitle?: string;
  avatar?: ReactNode;
  badge?: ReactNode;
  status?: ReactNode;
  capacity?: { used: number; total: number; label?: string };
  selected?: boolean;
  onSelect?: () => void;
}) {
  const body = (
    <>
      <div className="account-card-avatar">{avatar ?? name.slice(0, 1)}</div>
      <div className="account-card-main">
        <div className="account-card-name">
          <strong>{name}</strong>
          {badge}
        </div>
        {subtitle ? <span>{subtitle}</span> : null}
        {capacity ? <CapacityBar {...capacity} /> : null}
      </div>
      {status ? <div className="account-card-status">{status}</div> : null}
    </>
  );
  return onSelect ? (
    <button className={`account-card${selected ? ' is-selected' : ''}`} type="button" aria-pressed={selected} onClick={onSelect}>{body}</button>
  ) : (
    <div className={`account-card${selected ? ' is-selected' : ''}`}>{body}</div>
  );
}

/** 面包屑：最后一项为当前位置；其余可点击。 */
export function Breadcrumb({ items, onNavigate }: { items: Array<{ key: string; label: string }>; onNavigate: (key: string) => void }) {
  return (
    <nav className="breadcrumb" aria-label="路径">
      {items.map((item, index) => {
        const last = index === items.length - 1;
        return (
          <span className="breadcrumb-item" key={item.key}>
            {last ? <strong aria-current="page">{item.label}</strong> : (
              <button className="link-button" type="button" onClick={() => onNavigate(item.key)}>{item.label}</button>
            )}
            {last ? null : <ChevronRight size={14} aria-hidden="true" />}
          </span>
        );
      })}
    </nav>
  );
}
