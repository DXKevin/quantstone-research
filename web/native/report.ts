import { DailyReview } from './daily-review';
import { AttributionPanel } from './attribution';
import { reportName, experimentSummary } from './shared/experiment';
import { simulationControls } from './simulation-controls';
import { ReportRange } from './report-range';
import { snapshotButton } from './snapshot';
import { ReturnAnalysis } from './returns';
import { tradingAxis } from './shared/trading-axis';
type Row = Record<string, any>;
type Payload = { job: Row; progress: Row | null; summary: Row | null };
const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const node = (tag: string, text = '') => {
  const n = document.createElement(tag);
  n.textContent = text;
  return n;
};
document.querySelectorAll('body>header nav a').forEach((a) => {
  const selected =
    a.getAttribute('href') ===
    (location.pathname.startsWith('/simulations/') ? '/simulations' : '/strategies');
  a.classList.toggle('active', selected);
  if (selected) a.setAttribute('aria-current', 'page');
  else a.removeAttribute('aria-current');
});
const id = location.pathname.split('/')[2],
  base = '/api/native/runs/' + encodeURIComponent(id);
let data: Payload | undefined,
  tab = 'overview',
  page = 1,
  pages = 1,
  generation = 0,
  logChannel = 'logs',
  timer: ReturnType<typeof setTimeout> | undefined;
const comparisonLink = document.getElementById('compare-reports') as HTMLAnchorElement | null;
if (comparisonLink) {
  comparisonLink.hidden = location.pathname.startsWith('/simulations/');
  comparisonLink.href = '/compare?run=' + encodeURIComponent(id);
}
snapshotButton($('snapshot'), base);
const analysis = new ReturnAnalysis($('returns'));
const attribution = new AttributionPanel($('attribution'), base);
const dailyReview = new DailyReview($('daily-review'), base, id);
const reportRange = new ReportRange(
  $<HTMLCanvasElement>('report-range'),
  $<HTMLInputElement>('from'),
  $<HTMLInputElement>('to'),
  charts,
);
let performanceTab = 'overview';
const hidden = new Set<string>(),
  colors = ['#e65c62', '#7094bb', '#609c7b'],
  names = ['策略收益', '基准收益', '超额收益'];
const active = (s: string) => ['starting', 'running', 'cancelling'].includes(s);
const fmt = (v: unknown, percent = false) =>
  v == null || !Number.isFinite(Number(v))
    ? '—'
    : percent
      ? (Number(v) * 100).toFixed(2) + '%'
      : Number(v).toLocaleString('zh-CN', { maximumFractionDigits: 2 });
const time = (v: unknown) =>
  typeof v === 'string' ? v.replace('T', ' ').replace(/(?:\+08:00|Z)$/, '') : '—';
const price = (v: unknown) =>
  v == null || !Number.isFinite(Number(v))
    ? '—'
    : Number(v).toLocaleString('zh-CN', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
const formatLogLine = (line: string) =>
  line.replace(
    /(成交价\s*)([-+]?\d+(?:\.\d+)?)(?=\s*元)/g,
    (_, prefix, value) => prefix + price(value),
  );
async function api(path: string, method = 'GET') {
  const r = await fetch(path, {
    method,
    headers: { 'Content-Type': 'application/json' },
    ...(method === 'POST' ? { body: '{}' } : {}),
  });
  const v = await r.json();
  if (!r.ok) throw Error(v.detail || '请求失败');
  return v;
}
function fail(e: unknown) {
  $('notice').textContent = String(e instanceof Error ? e.message : e);
  $('notice').hidden = false;
}
function logView(root: HTMLElement, text: string, level: 'info' | 'warning' | 'error') {
  root.replaceChildren();
  root.classList.add('log-stream');
  const lines = text.split(/\r?\n/);
  for (const line of lines) {
    const item = node('div');
    item.className = 'log-entry ' + level;
    const badge = node('span', { info: '信息', warning: '警告', error: '错误' }[level]);
    badge.className = 'log-level';
    item.append(badge, node('span', line || ' '));
    root.append(item);
  }
}
const act = (f: () => Promise<void>) => () => {
  void f().catch(fail);
};
const specs: [string, string, boolean][] = [
  ['total_return', '策略收益', true],
  ['benchmark_return', '基准收益', true],
  ['annualized_return', '策略年化收益', true],
  ['benchmark_annualized_return', '基准年化收益', true],
  ['alpha', 'Alpha', false],
  ['beta', 'Beta', false],
  ['sharpe', 'Sharpe', false],
  ['sortino', 'Sortino', false],
  ['information_ratio', 'Information Ratio', false],
  ['annualized_volatility', 'Volatility', false],
  ['max_drawdown', '最大回撤', true],
  ['tracking_error', 'Tracking Error', false],
  ['downside_risk', 'Downside Risk', false],
  ['positive_day_rate', '胜率', true],
  ['trade_win_rate', '次胜率', true],
];
for (const [key, label] of specs) {
  const cell = node('div');
  cell.append(node('small', label));
  const b = node('strong', '—');
  b.id = 'metric-' + key;
  cell.append(b);
  $('metrics').append(cell);
}
for (let i = 0; i < names.length; i++) {
  const b = node('button', names[i]);
  b.style.color = colors[i];
  b.onclick = () => {
    hidden.has(names[i]) ? hidden.delete(names[i]) : hidden.add(names[i]);
    b.style.opacity = hidden.has(names[i]) ? '.35' : '1';
    charts();
  };
  $('legend').append(b);
}
function allDates(): string[] {
  const dates = data?.summary?.axis_dates;
  return Array.isArray(dates) && dates.length
    ? dates
    : (data?.summary?.equity_curve || []).map((r: Row) => r.date);
}
function axisRows(): Row[] {
  const actual = new Map<string, Row>(
    (data?.summary?.equity_curve || []).map((r: Row) => [r.date, r]),
  );
  return allDates().map(
    (date) => actual.get(date) || { date, net_value: null, benchmark_net_value: null },
  );
}
function visible() {
  const rows = axisRows();
  const a = $<HTMLInputElement>('from').value,
    b = $<HTMLInputElement>('to').value;
  return rows.filter((r) => (!a || r.date >= a) && (!b || r.date <= b));
}
function setup(canvas: HTMLCanvasElement) {
  const w = canvas.clientWidth,
    h = canvas.clientHeight,
    dpr = devicePixelRatio || 1;
  canvas.width = w * dpr;
  canvas.height = h * dpr;
  const c = canvas.getContext('2d')!;
  c.scale(dpr, dpr);
  c.font = '12px sans-serif';
  return { c, w, h, left: 72, right: w - 22, top: 20, bottom: h - 32 };
}
function plot(
  canvas: HTMLCanvasElement,
  series: { name: string; color: string; values: (number | null)[] }[],
  rows: Row[],
  bars = false,
  log = false,
) {
  const { c, w, h, left, right, top, bottom } = setup(canvas);
  c.clearRect(0, 0, w, h);
  const panel = canvas.parentElement;
  if (panel) {
    let cross = panel.querySelector<HTMLElement>('[data-crosshair="' + canvas.id + '"]');
    if (!cross) {
      cross = document.createElement('div');
      cross.dataset.crosshair = canvas.id;
      cross.className = 'chart-crosshair';
      panel.append(cross);
    }
    cross.style.left = canvas.offsetLeft + 'px';
    cross.style.top = canvas.offsetTop + 'px';
    cross.style.height = canvas.clientHeight + 'px';
    cross.hidden = true;
  }
  if (!rows.length) {
    c.fillStyle = '#7c8ca2';
    c.fillText('等待已提交的交易日数据', left, 40);
    return;
  }
  const trans = (v: number) => (log ? Math.log1p(v) : v);
  const available = series
    .flatMap((s) => s.values)
    .filter((v): v is number => v !== null && Number.isFinite(v) && (!log || v > -1))
    .map(trans);
  let low = Math.min(0, ...available),
    high = Math.max(0, ...available);
  if (low === high) {
    low -= 0.01;
    high += 0.01;
  }
  const pad = (high - low) * 0.08;
  low -= pad;
  high += pad;
  const y = (v: number) => bottom - ((trans(v) - low) / (high - low)) * (bottom - top);
  const axis = tradingAxis(
    rows.map((r) => r.date),
    left + 5,
    right - 5,
  );
  const x = (i: number) => (rows.length === 1 ? (left + right) / 2 : axis.x(rows[i].date));
  if (canvas.id === 'curve' && data?.summary?.metrics) {
    const m = data.summary.metrics,
      a = allDates().indexOf(m.max_drawdown_start),
      b = allDates().indexOf(m.max_drawdown_end);
    if (a >= 0 && b > a) {
      const start = rows.findIndex((r) => r.date >= m.max_drawdown_start),
        end = rows.reduce((last, r, i) => (r.date <= m.max_drawdown_end ? i : last), -1);
      if (start >= 0 && end >= start) {
        c.fillStyle = '#edf3fb';
        c.fillRect(x(start), top, Math.max(1, x(end) - x(start)), bottom - top);
        c.fillStyle = '#7587a0';
        c.textAlign = 'center';
        c.fillText('最大回撤区间 · ' + (b - a) + ' 个交易日', (x(start) + x(end)) / 2, top + 14);
      }
    }
  }
  for (let i = 0; i <= 4; i++) {
    const v = low + ((high - low) * i) / 4,
      yy = bottom - ((bottom - top) * i) / 4;
    c.strokeStyle = '#cbd7e5';
    c.lineWidth = 1;
    c.beginPath();
    c.moveTo(left, yy);
    c.lineTo(right, yy);
    c.stroke();
    if (canvas.id !== 'turnover') {
      c.fillStyle = '#617894';
      c.textAlign = 'right';
      c.fillText(fmt(log ? Math.expm1(v) : v, true), left - 9, yy + 4);
    }
  }
  const tickCount = Math.min(5, rows.length);
  for (let i = 0; i < tickCount; i++) {
    const j = Math.round((i * (rows.length - 1)) / Math.max(1, tickCount - 1));
    const xx = x(j);
    c.strokeStyle = '#d9e2ed';
    c.lineWidth = 1;
    c.beginPath();
    c.moveTo(xx, top);
    c.lineTo(xx, bottom);
    c.stroke();
    c.textAlign = i === 0 ? 'left' : i === tickCount - 1 ? 'right' : 'center';
    c.fillStyle = '#617894';
    c.fillText(rows[j].date, xx, h - 9);
  }
  for (let k = 0; k < series.length; k++) {
    const s = series[k];
    c.strokeStyle = s.color;
    c.lineWidth = 1.25;
    c.beginPath();
    let connected = false;
    for (let i = 0; i < rows.length; i++) {
      const v = s.values[i];
      if (v === null || !Number.isFinite(v) || (log && v <= -1)) {
        connected = false;
        continue;
      }
      if (bars) {
        const bw = Math.max(0.5, Math.min(10, ((right - left) / rows.length) * 0.7));
        c.fillStyle = canvas.id === 'daily' ? (v >= 0 ? '#df5058' : '#57936f') : s.color;
        const yy = y(v),
          zero = y(0);
        c.fillRect(x(i) - bw / 2, Math.min(yy, zero), bw, Math.max(0.7, Math.abs(yy - zero)));
      } else {
        connected ? c.lineTo(x(i), y(v)) : c.moveTo(x(i), y(v));
        connected = true;
      }
    }
    if (!bars) c.stroke();
  }
  canvas.onmousemove = (e) => {
    const j = Math.max(
      0,
      Math.min(
        rows.length - 1,
        Math.round(((e.offsetX - left) / (right - left)) * (rows.length - 1)),
      ),
    );
    const panel = canvas.parentElement,
      cross = panel?.querySelector<HTMLElement>('[data-crosshair="' + canvas.id + '"]');
    if (cross) {
      cross.style.left = canvas.offsetLeft + Math.max(left, Math.min(right, e.offsetX)) + 'px';
      cross.hidden = false;
    }
    const tip = $('tooltip');
    tip.replaceChildren();
    const date = node('strong', rows[j].date);
    date.className = 'tooltip-date';
    tip.append(date);
    for (const s of series) {
      const line = node('div');
      line.className = 'tooltip-line';
      const dot = node('i');
      dot.className = 'tooltip-dot';
      dot.style.backgroundColor = s.color;
      line.append(dot, node('span', s.name), node('b', fmt(s.values[j], canvas.id !== 'turnover')));
      tip.append(line);
    }
    tip.style.left = Math.min(innerWidth - 360, Math.max(10, e.clientX + 12)) + 'px';
    tip.style.top = Math.max(10, e.clientY - 40) + 'px';
    tip.hidden = false;
  };
  canvas.onmouseleave = () => {
    const cross = canvas.parentElement?.querySelector<HTMLElement>(
      '[data-crosshair="' + canvas.id + '"]',
    );
    if (cross) cross.hidden = true;
    $('tooltip').hidden = true;
  };
}
function charts() {
  if (tab !== 'overview' || performanceTab !== 'overview') return;
  const axis = axisRows();
  reportRange.update(axis as { date: string; net_value: unknown }[]);
  const rows = visible();
  const values = rows.map((r) => (r.net_value == null ? null : Number(r.net_value) - 1)),
    bench = rows.map((r) =>
      r.benchmark_net_value == null ? null : Number(r.benchmark_net_value) - 1,
    );
  plot(
    $<HTMLCanvasElement>('curve'),
    names
      .map((name, i) => ({
        name,
        color: colors[i],
        values:
          i === 0
            ? values
            : i === 1
              ? bench
              : rows.map((r) =>
                  r.excess_net_value == null ? null : Number(r.excess_net_value) - 1,
                ),
      }))
      .filter((s) => !hidden.has(s.name)),
    rows,
    false,
    $<HTMLSelectElement>('scale').value === 'log',
  );
  const daily = new Map<string, unknown>(
    (data?.summary?.daily_trade_totals || []).map((r: Row) => [r.date, r.daily_return]),
  );
  plot(
    $<HTMLCanvasElement>('daily'),
    [
      {
        name: '日收益',
        color: colors[0],
        values: rows.map((r) =>
          daily.has(r.date) ? (daily.get(r.date) == null ? null : Number(daily.get(r.date))) : null,
        ),
      },
    ],
    rows,
    true,
  );
  const amounts = new Map<string, Row>(
    (data?.summary?.daily_trade_totals || []).map((r: Row) => [r.date, r]),
  );
  plot(
    $<HTMLCanvasElement>('turnover'),
    [
      {
        name: '买入金额',
        color: colors[0],
        values: rows.map((r) =>
          amounts.has(r.date) ? Number(amounts.get(r.date)?.buy || 0) : null,
        ),
      },
      {
        name: '卖出金额',
        color: colors[2],
        values: rows.map((r) =>
          amounts.has(r.date) ? -Number(amounts.get(r.date)?.sell || 0) : null,
        ),
      },
    ],
    rows,
    true,
  );
}
function table(rows: Row[], fields: [string, string][]): HTMLElement {
  const t = node('table'),
    head = node('tr');
  for (const [, label] of fields) head.append(node('th', label));
  t.append(head);
  for (const r of rows) {
    const tr = node('tr');
    for (const [key] of fields) {
      const v = key === 'fees' ? r.total_fees : r[key];
      tr.append(
        node(
          'td',
          key === 'timestamp'
            ? time(v)
            : key === 'side'
              ? { buy: '买入', sell: '卖出' }[String(v)] || String(v)
              : key === 'symbol'
                ? [v, r.name || r.symbol_name].filter(Boolean).join(' ')
                : key === 'price'
                  ? price(v)
                  : v == null
                    ? '—'
                    : String(v),
        ),
      );
    }
    t.append(tr);
  }
  return t;
}
let renderedDetailsKey = '';

function dayDetails(section: string, row: Row, version: number): HTMLDetailsElement {
  const group = document.createElement('details');
  const summary = node(
    'summary',
    section === 'trades'
      ? row.date + ' · 共 ' + row.count + ' 笔'
      : row.date + ' · 持仓 ' + fmt(row.position_count) + ' 只 · 市值 ' + fmt(row.market_value),
  );
  const content = node('div');
  group.append(summary, content);
  let loaded = false;
  let loading = false;
  group.ontoggle = async () => {
    if (!group.open || loaded || loading) return;
    loading = true;
    content.replaceChildren(node('p', '正在加载当日明细…'));
    try {
      const query = new URLSearchParams({
        start: row.date,
        end: row.date,
        page: '1',
        page_size: '1',
      });
      const result = await api(base + '/report/' + section + '?' + query);
      if (version !== generation || !group.isConnected) return;
      const rows = section === 'trades' ? result.items : result.items[0]?.positions || [];
      content.replaceChildren(
        table(
          rows,
          section === 'trades'
            ? [
                ['timestamp', '时间'],
                ['symbol', '代码 / 名称'],
                ['side', '方向'],
                ['quantity', '数量'],
                ['price', '价格'],
                ['fees', '交易费用'],
                ['realized_pnl', '已实现盈亏'],
              ]
            : [
                ['symbol', '代码 / 名称'],
                ['quantity', '数量'],
                ['sellable', '可卖数量'],
                ['market_value', '市值'],
                ['unrealized_pnl', '持仓盈亏'],
              ],
        ),
      );
      loaded = true;
    } catch (error) {
      if (!group.isConnected) return;
      const retry = node('button', '重试');
      retry.onclick = () => {
        group.open = false;
        group.open = true;
      };
      content.replaceChildren(node('p', String(error)), retry);
    } finally {
      loading = false;
    }
  };
  return group;
}

async function details() {
  if (tab === 'overview' || tab === 'attribution' || tab === 'daily-review') return;
  const target = tab;
  const key = [
    target,
    page,
    logChannel,
    $<HTMLInputElement>('detail-from').value,
    $<HTMLInputElement>('detail-to').value,
    data?.progress?.last_completed_date,
    data?.job.status,
  ].join('|');
  if (key === renderedDetailsKey) return;
  const version = ++generation;
  if (target === 'logs' && logChannel === 'errors') {
    const root = $('rows');
    logView(root, data?.job.error || '暂无错误', 'error');
    $('pages').textContent = '';
    return;
  }
  const query = new URLSearchParams({
    page: String(page),
    page_size: '30',
    days_only: String(target === 'trades' || target === 'positions'),
    start: $<HTMLInputElement>('detail-from').value,
    end: $<HTMLInputElement>('detail-to').value,
  });
  $('rows').replaceChildren(node('p', '正在加载…'));
  const v = await api(base + '/report/' + (target === 'logs' ? logChannel : target) + '?' + query);
  if (version !== generation || target !== tab) return;
  renderedDetailsKey = key;
  page = v.page;
  pages = v.pages;
  $<HTMLInputElement>('page').value = String(page);
  $('pages').textContent = `/ ${pages} 页 · ${v.total} 条`;
  $<HTMLButtonElement>('previous').disabled = page <= 1;
  $<HTMLButtonElement>('next').disabled = page >= pages;
  const root = $('rows');
  root.replaceChildren();
  root.classList.toggle('log-stream', target === 'logs');
  if (!v.items.length) {
    root.append(node('p', '暂无记录'));
    return;
  }
  if (target === 'trades' || target === 'positions') {
    for (const [index, row] of v.items.entries()) {
      const group = dayDetails(target, row, version);
      root.append(group);
      if (target === 'trades' && index === 0) group.open = true;
    }
  } else {
    const level = logChannel === 'warnings' ? 'warning' : 'info';
    logView(
      $('rows'),
      v.items
        .map((r: Row) =>
          formatLogLine(time(r.time || r.timestamp) + '  ' + String(r.message || '')),
        )
        .join('\n'),
      level,
    );
  }
}
async function refresh() {
  try {
    data = await api(base + '/report');
    const { job, progress, summary } = data!;
    $('title').textContent = reportName(job);
    const benchmarkSymbol = summary?.benchmark?.symbol;
    const benchmarkNames: Record<string, string> = {
      '000300.SH': '沪深300',
      '000905.SH': '中证500',
      '000852.SH': '中证1000',
      '000001.SH': '上证指数',
      '399001.SZ': '深证成指',
      '399006.SZ': '创业板指',
      '000688.SH': '科创50',
    };
    const benchmarkLabel = benchmarkSymbol
      ? [benchmarkNames[benchmarkSymbol], benchmarkSymbol].filter(Boolean).join(' · ')
      : '未提供基准数据';
    $('report-benchmark').textContent = '基准：' + benchmarkLabel;
    const experiment = job.experiment;
    $('experiment-summary').textContent = experimentSummary(experiment) || '查看日期、资金与备注';
    $('experiment-notes').textContent = experiment?.notes || '';
    $('experiment-notes').parentElement!.hidden = !experiment?.notes;
    const config = job.parameters || job.config || summary?.request || {};
    $('experiment-config').textContent =
      `策略：${job.report_metadata?.name || job.program} · 日期：${config.start || '—'} — ${config.end || '—'} · 初始资金：${fmt(config.initial_cash)} 元 · 基准：${benchmarkLabel}`;
    $<HTMLAnchorElement>('back').href = '/strategies/' + (job.strategy_project || job.program);
    $('status').textContent =
      (
        {
          starting: '启动中',
          running: '运行中',
          cancelling: '取消中',
          completed: '已完成',
          cancelled: '已取消',
          failed: '失败',
          interrupted: '已中断',
          waiting_data: '等待数据',
        } as Row
      )[job.status] || job.status;
    $('demo').hidden = job.report_metadata?.source !== 'demo';
    $('cancel').hidden = !active(job.status);
    $('export').hidden = job.status !== 'completed';
    $<HTMLAnchorElement>('export').href = base + '/export.xlsx';
    const seconds = Math.max(
      0,
      Math.floor(
        job.finished_at
          ? job.finished_at - job.created_at
          : active(job.status)
            ? Date.now() / 1000 - job.created_at
            : Number(progress?.elapsed_seconds || 0),
      ),
    );
    $('elapsed').textContent = `耗时 ${Math.floor(seconds / 60)}分${seconds % 60}秒`;
    $('progress').textContent = progress?.last_completed_date
      ? `已提交至 ${progress.last_completed_date}`
      : '等待任务数据';
    if (job.error) fail(job.error);
    for (const [key, , pct] of specs)
      $('metric-' + key).textContent = fmt(summary?.performance?.[key], pct);
    simulationControls(job, refresh);
    dailyReview.update(
      (summary?.equity_curve || []).map((r: Row) => r.date),
      `${progress?.last_completed_date || ''}:${job.status}`,
    );
    attribution.update(`${progress?.last_completed_date || ''}:${job.status}`);
    analysis.update(summary?.equity_curve || [], summary?.return_analysis);
    charts();
    await details();
  } catch (e) {
    fail(e);
  } finally {
    if (timer) clearTimeout(timer);
    if (!data || active(data.job.status) || data.job.kind === 'simulation')
      timer = setTimeout(
        () => {
          void refresh();
        },
        document.hidden ? 10000 : active(data?.job.status) ? 1000 : 5000,
      );
  }
}
for (const b of document.querySelectorAll<HTMLButtonElement>('[data-tab]'))
  b.onclick = () => {
    tab = b.dataset.tab!;
    renderedDetailsKey = '';
    generation++;
    page = 1;
    $('overview').hidden = tab !== 'overview' || performanceTab !== 'overview';
    $('performance-tabs').hidden = tab !== 'overview';
    $('returns').hidden = tab !== 'overview' || performanceTab !== 'returns';
    if (!$('returns').hidden) analysis.show();
    $('details').hidden = tab === 'overview' || tab === 'attribution' || tab === 'daily-review';
    $('daily-review').hidden = tab !== 'daily-review';
    if (tab === 'daily-review') dailyReview.show();
    else dailyReview.hide();
    $('attribution').hidden = tab !== 'attribution';
    if (tab === 'attribution') attribution.show();
    else attribution.hide();
    $('log-channels').hidden = tab !== 'logs';
    document
      .querySelectorAll('[data-tab]')
      .forEach((x) => x.classList.toggle('primary', (x as HTMLElement).dataset.tab === tab));
    charts();
    void details().catch(fail);
  };
$('cancel').onclick = act(async () => {
  await api(base + '/cancel', 'POST');
  if (timer) clearTimeout(timer);
  await refresh();
});
$('filter').onclick = act(async () => {
  page = 1;
  await details();
});
$('previous').onclick = act(async () => {
  page = Math.max(1, page - 1);
  await details();
});
$('next').onclick = act(async () => {
  page = Math.min(pages, page + 1);
  await details();
});
$('jump').onclick = act(async () => {
  page = Math.max(1, Math.min(pages, Math.trunc(Number($<HTMLInputElement>('page').value) || 1)));
  await details();
});
$('scale').onchange = charts;
new ResizeObserver(charts).observe($('overview'));
void refresh();

for (const b of document.querySelectorAll<HTMLButtonElement>('[data-log]'))
  b.onclick = () => {
    logChannel = b.dataset.log!;
    page = 1;
    document
      .querySelectorAll('[data-log]')
      .forEach((x) => x.classList.toggle('primary', (x as HTMLElement).dataset.log === logChannel));
    void details().catch(fail);
  };

for (const b of document.querySelectorAll<HTMLButtonElement>('[data-performance]'))
  b.onclick = () => {
    performanceTab = b.dataset.performance!;
    $('overview').hidden = performanceTab !== 'overview';
    $('returns').hidden = performanceTab !== 'returns';
    document
      .querySelectorAll('[data-performance]')
      .forEach((x) =>
        x.classList.toggle('primary', (x as HTMLElement).dataset.performance === performanceTab),
      );
    if (performanceTab === 'returns') analysis.show();
    else charts();
  };

// Re-clamp the shared hover card after its content has been written near a viewport edge.
document.addEventListener(
  'mousemove',
  () => {
    const tip = $('tooltip');
    if (tip.hidden) return;
    const rect = tip.getBoundingClientRect();
    tip.style.left = `${Math.max(10, Math.min(innerWidth - rect.width - 10, rect.left))}px`;
    tip.style.top = `${Math.max(10, Math.min(innerHeight - rect.height - 10, rect.top))}px`;
  },
  { passive: true },
);
