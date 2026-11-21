import { describe, it, expect, vi } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/react';
import {
  SectionTitle,
  Field,
  SelectField,
  ThemeModeControl,
  Metric,
  StatusPill,
  TaskPill,
  BatchStatusPill,
  Progress,
  Callout,
  EmptyState,
} from '../components/ui';
import type { TaskStatus } from '../types';
import type { BatchMonitor } from '../types';

describe('SectionTitle', () => {
  it('渲染主标题与副标题', () => {
    render(<SectionTitle title="转存任务" subtitle="配置资源" />);
    expect(screen.getByText('转存任务')).toBeTruthy();
    expect(screen.getByText('配置资源')).toBeTruthy();
  });
  it('无副标题时不渲染 p', () => {
    render(<SectionTitle title="仅标题" />);
    expect(screen.getByText('仅标题')).toBeTruthy();
    expect(screen.queryByText('配置资源')).toBeNull();
  });
});

describe('Field', () => {
  it('可编辑文本字段触发 onChange', () => {
    const onChange = vi.fn();
    render(<Field label="账号" value="a" onChange={onChange} />);
    fireEvent.change(screen.getByLabelText('账号'), { target: { value: 'b' } });
    expect(onChange).toHaveBeenCalledWith('b');
  });
  it('缺省 onChange 时只读且不报错', () => {
    render(<Field label="只读" value="v" />);
    const input = screen.getByLabelText('只读') as HTMLInputElement;
    expect(input.readOnly).toBe(true);
  });
  it('secret 渲染为密码框', () => {
    render(<Field label="密钥" value="s" secret onChange={() => {}} />);
    expect((screen.getByLabelText('密钥') as HTMLInputElement).type).toBe('password');
  });
  it('wide 展开整行宽度', () => {
    render(<Field label="宽" value="v" wide onChange={() => {}} />);
    expect(document.querySelector('.wide-field')).toBeTruthy();
  });
});

describe('SelectField', () => {
  it('disabled 时禁用并附加样式', () => {
    render(<SelectField label="平台" value="x" onChange={() => {}} options={[]} disabled />);
    const select = screen.getByLabelText('平台') as HTMLSelectElement;
    expect(select.disabled).toBe(true);
    expect(select.closest('.select-field')!.className).toContain('is-disabled');
  });
});

describe('ThemeModeControl', () => {
  it('切换到日间触发 onChange', () => {
    const onChange = vi.fn();
    render(<ThemeModeControl value="system" onChange={onChange} />);
    fireEvent.click(screen.getByText('日间'));
    expect(onChange).toHaveBeenCalledWith('light');
  });
});

describe('Metric', () => {
  it.each(['neutral', 'good', 'warning', 'danger', 'info'] as const)('渲染 %s 色调', (tone) => {
    const { container } = render(<Metric label="剩余" value="10" tone={tone} />);
    expect(container.querySelector(`.metric-${tone}`)).toBeTruthy();
  });
  it('缺省色调为 neutral', () => {
    const { container } = render(<Metric label="剩余" value="10" />);
    expect(container.querySelector('.metric-neutral')).toBeTruthy();
  });
});

describe('StatusPill', () => {
  it('渲染 label 与 title', () => {
    render(<StatusPill tone="success" label="成功" title="点击查看" />);
    expect(screen.getByText('成功').getAttribute('title')).toBe('点击查看');
  });
});

describe('TaskPill', () => {
  it.each<[TaskStatus, string]>([
    ['done', 'success'],
    ['manual_required', 'warning'],
    ['waiting_quota', 'warning'],
    ['waiting_retry', 'warning'],
    ['transferring', 'info'],
  ])('状态 %s 映射 %s 色调', (status, tone) => {
    const { container } = render(<TaskPill status={status} />);
    expect(container.querySelector(`.status-pill.${tone}`)).toBeTruthy();
  });
});

describe('BatchStatusPill', () => {
  it.each<[BatchMonitor['status'], string]>([
    ['manual_required', 'warning'],
    ['waiting_quota', 'warning'],
    ['waiting_retry', 'warning'],
    ['queued', 'warning'],
    ['paused', 'warning'],
    ['running', 'info'],
  ])('批次状态 %s 映射 %s 色调', (status, tone) => {
    const { container } = render(<BatchStatusPill status={status} />);
    expect(container.querySelector(`.status-pill.${tone}`)).toBeTruthy();
  });
});

describe('Progress', () => {
  it('渲染填充宽度与百分比', () => {
    const { container } = render(<Progress value={42} />);
    expect(container.querySelector('.progress-track span')!.getAttribute('style')).toContain('width: 42%');
    expect(screen.getByText('42%')).toBeTruthy();
  });
});

describe('Callout', () => {
  it.each(['success', 'danger', 'warning', 'info'] as const)('渲染 %s 色调提示框', (tone) => {
    render(<Callout tone={tone} title="提示">正文内容</Callout>);
    expect(document.querySelector(`.callout.${tone}`)).toBeTruthy();
    expect(screen.getByText('提示')).toBeTruthy();
    expect(screen.getByText('正文内容')).toBeTruthy();
  });
});

describe('EmptyState', () => {
  it('渲染标题与描述', () => {
    render(<EmptyState title="无数据" description="请新建任务" />);
    expect(screen.getByText('无数据')).toBeTruthy();
    expect(screen.getByText('请新建任务')).toBeTruthy();
  });
});

import { fireEvent as fe, render as rd, screen as sc } from '@testing-library/react';
import { Inbox } from 'lucide-react';
import { AccountCard, Breadcrumb, CapacityBar, EmptyState as ES, FilterBar, MasterDetail, OptionCard, StatCard, StickyActionBar, Tag } from '../components/ui';

describe('Phase 3 组件', () => {
  it('EmptyState 不传新属性时保持旧结构，传入后显示动作', () => {
    const { container, rerender } = rd(<ES title="空" description="说明" />);
    expect(container.querySelector('.empty-state-action')).toBeNull();
    rerender(<ES title="空" description="说明" icon={Inbox} action={<button type="button">去创建</button>} />);
    expect(sc.getByRole('button', { name: '去创建' })).toBeTruthy();
  });

  it('StatCard 保持 metric 结构并支持提示', () => {
    const { container } = rd(<StatCard label="总数" value="12" tone="good" hint="较昨日 +2" icon={Inbox} />);
    const el = container.querySelector('.metric.metric-good')!;
    expect(el.querySelector('span')?.textContent).toBe('总数');
    expect(el.querySelector('strong')?.textContent).toBe('12');
    expect(el.querySelector('.stat-card-hint')?.textContent).toBe('较昨日 +2');
  });

  it('FilterBar 切换标签与搜索', () => {
    const onTab = vi.fn();
    const onSearch = vi.fn();
    rd(<FilterBar tabs={[{ value: 'a', label: '全部', count: 3 }, { value: 'b', label: '失败' }]} activeTab="a" onTabChange={onTab} search="" onSearchChange={onSearch} searchPlaceholder="搜索批次"><span>额外</span></FilterBar>);
    fe.click(sc.getByRole('tab', { name: '失败' }));
    expect(onTab).toHaveBeenCalledWith('b');
    fe.change(sc.getByLabelText('搜索批次'), { target: { value: 'x' } });
    expect(onSearch).toHaveBeenCalledWith('x');
    expect(sc.getByRole('tab', { name: /全部/ }).getAttribute('aria-selected')).toBe('true');
    expect(sc.getByText('额外')).toBeTruthy();
  });

  it('MasterDetail / StickyActionBar / Tag 渲染内容', () => {
    rd(<><MasterDetail master={<p>列表</p>} detail={<p>详情</p>} /><StickyActionBar summary="已选 2 项"><button type="button">提交</button></StickyActionBar><Tag tone="info">VIP</Tag></>);
    expect(sc.getByText('列表')).toBeTruthy();
    expect(sc.getByText('详情')).toBeTruthy();
    expect(sc.getByText('已选 2 项')).toBeTruthy();
    expect(sc.getByText('VIP').className).toContain('tag-info');
  });

  it('OptionCard 单选语义并可禁用', () => {
    const onSelect = vi.fn();
    rd(<><OptionCard title="夸克" description="扫码" selected onSelect={onSelect} /><OptionCard title="百度" selected={false} disabled onSelect={onSelect} /></>);
    expect(sc.getByRole('radio', { name: /夸克/ }).getAttribute('aria-checked')).toBe('true');
    fe.click(sc.getByRole('radio', { name: /夸克/ }));
    fe.click(sc.getByRole('radio', { name: /百度/ }));
    expect(onSelect).toHaveBeenCalledTimes(1);
  });

  it('CapacityBar 按比例并在高占用时变色，total 为 0 不溢出', () => {
    const { container, rerender } = rd(<CapacityBar used={95} total={100} />);
    expect(container.querySelector('.capacity-danger')).toBeTruthy();
    rerender(<CapacityBar used={75} total={100} label="75 / 100" />);
    expect(container.querySelector('.capacity-warning')).toBeTruthy();
    rerender(<CapacityBar used={5} total={0} />);
    expect(container.querySelector('[role=progressbar]')?.getAttribute('aria-valuenow')).toBe('0');
  });

  it('AccountCard 可点选并展示容量；Breadcrumb 导航', () => {
    const onSelect = vi.fn();
    const onNav = vi.fn();
    rd(<><AccountCard name="张三" subtitle="夸克" badge={<Tag>VIP</Tag>} status="正常" capacity={{ used: 1, total: 10 }} selected onSelect={onSelect} />
      <Breadcrumb items={[{ key: 'root', label: '根目录' }, { key: 'a', label: '电影' }]} onNavigate={onNav} /></>);
    fe.click(sc.getByRole('button', { name: /张三/ }));
    expect(onSelect).toHaveBeenCalled();
    fe.click(sc.getByRole('button', { name: '根目录' }));
    expect(onNav).toHaveBeenCalledWith('root');
    expect(sc.getByText('电影').getAttribute('aria-current')).toBe('page');
  });
});
