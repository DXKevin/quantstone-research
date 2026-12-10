import { openMarket } from './shared/market-view';
type Sector = { code: string; name: string; net_pnl: number; symbols: number };
type Stock = {
  symbol: string;
  name: string | null;
  net_pnl: number;
  fees: number;
  buy: number;
  sell: number;
  market_value: number;
  sectors: string[];
};
type Result = {
  state: string;
  message?: string;
  date: string;
  net_pnl: number;
  rows: Sector[];
  stocks: Stock[];
  classification_note: string;
  missing_dates: string[];
  unknown_symbol_days: number;
};
const el = <K extends keyof HTMLElementTagNameMap>(tag: K, text = '', className = '') => {
  const n = document.createElement(tag);
  n.textContent = text;
  n.className = className;
  return n;
};
const money = (n: number) =>
  n.toLocaleString('zh-CN', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
const color = (n: number) => (n > 0 ? 'attribution-positive' : n < 0 ? 'attribution-negative' : '');
export class DailyReview {
  private date = el('select');
  private kind = el('select');
  private order = el('select');
  private search = el('input');
  private previous = el('button', '上一日');
  private next = el('button', '下一日');
  private status = el('span');
  private body = el('div', '', 'daily-review-body');
  private dates: string[] = [];
  private visible = false;
  private controller?: AbortController;
  private timer?: ReturnType<typeof setTimeout>;
  private data?: Result;
  private serial = 0;
  private revision = '';
  constructor(
    private root: HTMLElement,
    private base: string,
    private run: string,
  ) {
    const toolbar = el('div', '', 'toolbar');
    this.date.ariaLabel = '复盘日期';
    this.kind.ariaLabel = '板块分类';
    for (const [value, label] of [
      ['industry', '行业'],
      ['concept', '概念'],
      ['region', '地域'],
    ]) {
      const o = el('option', label);
      o.value = value;
      this.kind.append(o);
    }
    for (const [value, label] of [
      ['desc', '盈利最多在前'],
      ['asc', '亏损最多在前'],
    ]) {
      const o = el('option', label);
      o.value = value;
      this.order.append(o);
    }
    this.order.ariaLabel = '盈亏排序';
    this.search.placeholder = '股票代码或名称';
    this.search.ariaLabel = '搜索复盘股票';
    toolbar.append(
      el('strong', '每日盈亏复盘'),
      this.previous,
      this.date,
      this.next,
      this.kind,
      this.order,
      this.search,
    );
    const note = el(
      'p',
      '当日盈亏包含持仓浮盈亏及交易费用，不等于已平仓交易收益。点击股票查看当日竞价、分时与前后日K。',
      'daily-review-note',
    );
    root.append(toolbar, note, this.status, this.body);
    this.date.onchange = this.kind.onchange = () => void this.load();
    this.order.onchange = this.search.oninput = () => this.render();
    this.previous.onclick = () => this.move(-1);
    this.next.onclick = () => this.move(1);
  }
  update(dates: string[], revision: string) {
    if (this.revision === revision) return;
    this.revision = revision;
    const selected = this.date.value;
    this.dates = [...new Set(dates)].sort();
    this.date.replaceChildren();
    for (const d of this.dates) {
      const o = el('option', d);
      o.value = d;
      this.date.append(o);
    }
    this.date.value = this.dates.includes(selected) ? selected : this.dates[0] || '';
    if (this.visible) void this.load();
  }
  show() {
    this.visible = true;
    void this.load();
  }
  hide() {
    this.visible = false;
    this.serial++;
    this.controller?.abort();
    clearTimeout(this.timer);
  }
  private move(step: number) {
    const i = this.dates.indexOf(this.date.value) + step;
    if (i >= 0 && i < this.dates.length) {
      this.date.value = this.dates[i];
      void this.load();
    }
  }
  private async load(poll = false) {
    if (!this.visible) return;
    clearTimeout(this.timer);
    this.controller?.abort();
    this.controller = new AbortController();
    const serial = ++this.serial;
    const date = this.date.value;
    this.previous.disabled = this.dates.indexOf(date) <= 0;
    this.next.disabled = this.dates.indexOf(date) >= this.dates.length - 1;
    if (!poll) {
      this.data = undefined;
      this.body.replaceChildren();
    }
    if (!date) {
      this.status.textContent = '暂无已提交交易日';
      return;
    }
    this.status.textContent = '正在读取当日盈亏与历史板块归属…';
    try {
      const response = await fetch(
        this.base + '/attribution?' + new URLSearchParams({ day: date, kind: this.kind.value }),
        { signal: this.controller.signal },
      );
      const data = (await response.json()) as Result;
      if (serial !== this.serial) return;
      if (!response.ok) throw Error((data as any).detail || '读取失败');
      if (data.state === 'loading') {
        this.status.textContent = data.message || '计算中';
        this.timer = setTimeout(() => void this.load(true), 1200);
        return;
      }
      if (data.state !== 'completed') throw Error(data.message || '归因失败');
      this.data = data;
      this.render();
    } catch (e) {
      if (serial === this.serial && !(e instanceof DOMException && e.name === 'AbortError'))
        this.status.textContent = String(e instanceof Error ? e.message : e);
    }
  }
  private render() {
    const d = this.data;
    if (!d) return;
    this.body.replaceChildren();
    this.status.textContent = `${d.date} · 净盈亏 ${money(d.net_pnl)} 元 · ${d.stocks.length} 只股票`;
    const sectors = el('section', '', 'daily-review-sectors');
    sectors.append(el('h3', '板块盈亏分布'));
    const max = Math.max(1, ...d.rows.map((s) => Math.abs(s.net_pnl)));
    for (const s of d.rows) {
      const row = el('div', '', 'daily-sector-row');
      const track = el('div', '', 'daily-sector-track');
      const bar = el('i');
      const width = (Math.abs(s.net_pnl) / max) * 50;
      bar.style.width = width + '%';
      bar.style.left = (s.net_pnl >= 0 ? 50 : 50 - width) + '%';
      bar.className = s.net_pnl >= 0 ? 'gain' : 'loss';
      track.append(bar);
      row.append(el('span', s.name), track, el('strong', money(s.net_pnl), color(s.net_pnl)));
      sectors.append(row);
    }
    sectors.append(
      el(
        'p',
        '当日板块归属；多重归属等分盈亏，未分类单列。分类名称来自当前分类快照。',
        'daily-review-note',
      ),
    );
    if (d.missing_dates.length || d.unknown_symbol_days)
      sectors.append(
        el('p', `${d.unknown_symbol_days} 条股票归属未匹配，已单列未分类。`, 'attribution-warning'),
      );
    const stocks = el('section', '', 'daily-review-stocks');
    stocks.append(el('h3', '个股盈亏排序'));
    const table = el('table');
    const head = el('thead');
    const tr = el('tr');
    for (const title of ['股票', '当日净盈亏', '买入金额', '卖出金额', '费用', '收盘市值'])
      tr.append(el('th', title));
    head.append(tr);
    table.append(head);
    const body = el('tbody');
    const query = this.search.value.trim().toLowerCase();
    const rows = d.stocks.filter((s) => (s.symbol + (s.name || '')).toLowerCase().includes(query));
    if (this.order.value === 'asc') rows.reverse();
    for (const s of rows) {
      const r = el('tr');
      const label = el('td');
      const link = el('button', s.symbol + ' ' + (s.name || ''), 'daily-stock-link');
      link.onclick = () =>
        openMarket(this.run, s.symbol, s.name || '', d.date, '/api/native/runs/');
      label.append(link);
      label.title = s.sectors.join('、');
      r.append(label);
      for (const [i, n] of [s.net_pnl, s.buy, s.sell, s.fees, s.market_value].entries())
        r.append(el('td', money(n), i === 0 ? color(n) : ''));
      body.append(r);
    }
    table.append(body);
    const scroll = el('div', '', 'daily-stock-scroll');
    scroll.append(table);
    stocks.append(scroll);
    if (!rows.length) stocks.append(el('p', '没有符合条件的股票'));
    this.body.append(sectors, stocks);
  }
}
