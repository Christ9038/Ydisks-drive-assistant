//! 历史页：查看已完成 / 失败批次记录，逐条导出 CSV。

import { useState } from 'react';
import { Archive, ArrowLeft, CheckCircle2, History as HistoryIcon, XCircle } from 'lucide-react';

import { providerLabels } from '../lib/constants';
import { providerAccountLabel } from '../lib/guards';
import type { ProviderAccount } from '../types';
import type { HistoryRecord } from '../lib/types';
import { useStatusBar } from '../AppContext';
import { EmptyState, FilterBar, Metric, StatCard, StatusPill } from '../components/ui';
import { BatchLogPanel, ResultsTable } from '../components/tables';
import { XianyuExportModal } from '../components/XianyuExportModal';
import { queueItemsToExportLinks } from '../lib/xianyuExport';

const historyProviderLabel = (history: HistoryRecord) => {
  const provider = history.items.find((item) => item.provider !== 'unknown')?.provider;
  return provider && provider !== 'unknown' ? providerLabels[provider] : '未知平台';
};

const historyAccountLabel = (history: HistoryRecord, accounts: ProviderAccount[]) =>
  history.items.find((item) => item.accountName)?.accountName
  ?? providerAccountLabel(accounts, history.items.find((item) => item.accountId)?.accountId);

const historyDisplayTitle = (history: HistoryRecord, accounts: ProviderAccount[]) =>
  `${historyProviderLabel(history)}转存 · ${historyAccountLabel(history, accounts)}`;

/** 历史页：列出已完成 / 失败批次，点击查看明细并导出 CSV。 */
export function HistoryPage({ accounts, histories, onExport }: {
  accounts: ProviderAccount[];
  histories: HistoryRecord[];
  onExport: (history: HistoryRecord) => void;
}) {
  const [selectedHistoryId, setSelectedHistoryId] = useState<string | null>(null);
  const selectedHistory = histories.find((history) => history.id === selectedHistoryId);
  const [exportingXianyu, setExportingXianyu] = useState(false);
  const [filter, setFilter] = useState('all');
  const [search, setSearch] = useState('');
  const successCount = histories.filter((history) => history.status === 'success').length;
  const failedCount = histories.length - successCount;
  useStatusBar(histories.length > 0 ? `共 ${histories.length} 条 · 成功 ${successCount} · 失败 ${failedCount}` : null);
  const keyword = search.trim().toLowerCase();
  const visible = histories.filter((history) => {
    if (filter === 'success' && history.status !== 'success') return false;
    if (filter === 'failed' && history.status === 'success') return false;
    return !keyword || historyDisplayTitle(history, accounts).toLowerCase().includes(keyword);
  });

  if (selectedHistory) {
    return (
      <div className="stack">
        <div className="detail-head">
          <button className="ghost-button compact" type="button" onClick={() => setSelectedHistoryId(null)}>
            <ArrowLeft size={16} />
            返回
          </button>
          <div>
            <span className="eyebrow">历史结果</span>
            <h2>{historyDisplayTitle(selectedHistory, accounts)}</h2>
          </div>
          <StatusPill tone={selectedHistory.status === 'success' ? 'success' : 'danger'} label={selectedHistory.status === 'success' ? '成功' : '失败'} />
        </div>
        <div className="metric-grid">
          <Metric label="总数" value={String(selectedHistory.total)} />
          <Metric label="完成" value={String(selectedHistory.completed)} tone="good" />
          <Metric label="失败" value={String(selectedHistory.failed)} tone={selectedHistory.failed > 0 ? 'danger' : 'good'} />
          <Metric label="创建时间" value={selectedHistory.createdAt} />
        </div>
        <div className="action-row">
          <button className="ghost-button" type="button" onClick={() => onExport(selectedHistory)}>
            <Archive size={18} />
            导出 CSV
          </button>
          <button className="ghost-button" type="button" onClick={() => setExportingXianyu(true)}>
            <Archive size={18} />
            导出为虚拟商品
          </button>
        </div>
        {exportingXianyu ? (
          <XianyuExportModal
            links={queueItemsToExportLinks(selectedHistory.items)}
            fileStem={`Ydisks-虚拟商品-${selectedHistory.createdAt.replace(/[^\d]/g, '').slice(0, 12) || 'history'}`}
            onClose={() => setExportingXianyu(false)}
          />
        ) : null}
        <ResultsTable items={selectedHistory.items} />
        {selectedHistory.logs?.length ? <BatchLogPanel logs={selectedHistory.logs} /> : null}
      </div>
    );
  }

  return (
    <div className="stack">
      <div className="metric-grid">
        <StatCard icon={HistoryIcon} label="历史批次" value={String(histories.length)} />
        <StatCard icon={CheckCircle2} label="成功" value={String(successCount)} tone="good" />
        <StatCard icon={XCircle} label="失败" value={String(failedCount)} tone={failedCount > 0 ? 'danger' : 'good'} />
      </div>
      {histories.length > 0 ? (
        <>
          <FilterBar
            tabs={[
              { value: 'all', label: '全部', count: histories.length },
              { value: 'success', label: '成功', count: successCount },
              { value: 'failed', label: '失败', count: failedCount },
            ]}
            activeTab={filter}
            onTabChange={setFilter}
            search={search}
            onSearchChange={setSearch}
            searchPlaceholder="搜索平台或账号"
          />
          {visible.length > 0 ? (
            <div className="history-list">
              {visible.map((batch) => (
                <div className="history-item" key={batch.id}>
                  <div>
                    <strong>{historyDisplayTitle(batch, accounts)}</strong>
                    <span>{batch.createdAt}</span>
                  </div>
                  <StatusPill tone={batch.status === 'success' ? 'success' : 'danger'} label={batch.status === 'success' ? '成功' : '失败'} />
                  <div className="history-counts">
                    <span>总数 {batch.total}</span>
                    <span>完成 {batch.completed}</span>
                    <span>失败 {batch.failed}</span>
                  </div>
                  <button className="ghost-button compact" type="button" onClick={() => setSelectedHistoryId(batch.id)}>
                    查看
                  </button>
                </div>
              ))}
            </div>
          ) : (
            <EmptyState title="没有符合条件的记录" description="调整筛选条件或清空搜索。" icon={HistoryIcon} />
          )}
        </>
      ) : (
        <EmptyState title="暂无历史记录" description="批次结束后会进入这里。" icon={HistoryIcon} />
      )}
    </div>
  );
}
