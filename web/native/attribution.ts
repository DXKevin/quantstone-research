type Sector = {
  code: string;
  name: string;
  net_pnl: number;
  gross_pnl: number;
  fees: number;
  contribution: number;
  buy: number;
  sell: number;
  buy_share: number | null;
  average_market_value: number;
  exposure_share: number | null;
  symbols: number;
};
type Attribution = {
  state: string;
  message?: string;
  start: string;
  end: string;
  days: number;
  net_pnl: number;
  total_return: number;
  unclassified_exposure_share: number | null;
  unknown_symbol_days: number;
  overlap_symbol_days: number;
  missing_dates: string[];
  classification_note: string;
  rows: Sector[];
};
const el = <K extends keyof HTMLElementTagNameMap>(tag: K, text = '', className = '') => {
  const node = document.createElement(tag);
  node.textContent = text;
  node.className = className;
  return node;
};
const money = (value: number) =>
  value.toLocaleString('zh-CN', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
const percent = (value: number | null) => (value == null ? '—' : `${(value * 100).toFixed(2)}%`);

export class AttributionPanel {
  private kind = el('select');
  private search = el('input');
  private status = el('p', '', 'attribution-status');
  private results = el('div', '', 'attribution-results');
  private timer?: ReturnType<typeof setTimeout>;
  private controller?: AbortController;
  private data?: Attribution;
  private revision = '';
  private visible = false;
  private reload = el('button', '重新计算');

  constructor(
    private root: HTMLElement,
    private base: string,
  ) {
    const toolbar = el('div', '', 'toolbar');
    const label = el('label', '板块分类');
    for (const [value, text] of [
      ['industry', '同花顺行业（881系列）'],
      ['concept', '概念板块'],
      ['region', '地域板块'],
    ]) {
      const option = el('option', text);
      option.value = value;
      this.kind.append(option);
    }
    label.append(this.kind);
    this.search.type = 'search';
    this.search.placeholder = '搜索板块，例如银行';
    this.search.setAttribute('aria-label', '搜索板块');
    const spacer = el('span', '', 'spacer');
    toolbar.append(label, this.search, spacer, this.reload);
    root.append(toolbar, this.status, this.results);
    this.kind.onchange = () => {
      this.data = undefined;
      void this.load();
    };
    this.search.oninput = () => this.render();
    this.reload.onclick = () => {
      this.data = undefined;
      void this.load(true);
    };
  }

  show() {
    this.visible = true;
    if (!this.data) void this.load();
  }

  hide() {
    this.visible = false;
    clearTimeout(this.timer);
    this.controller?.abort();
  }

  update(revision: string) {
    if (this.revision === revision) return;
    this.revision = revision;
    this.data = undefined;
    if (this.visible) void this.load();
  }

  private async load(refresh = false) {
    clearTimeout(this.timer);
    this.controller?.abort();
    const controller = new AbortController();
    this.controller = controller;
    this.reload.disabled = true;
    this.status.className = 'attribution-status';
    this.status.textContent = '正在读取板块归因…';
    this.results.replaceChildren();
    try {
      const response = await fetch(
        `${this.base}/attribution?kind=${this.kind.value}${refresh ? '&refresh=true' : ''}`,
        { signal: controller.signal },
      );
      const data = await response.json();
      if (!response.ok || data.state === 'failed')
        throw new Error(data.detail || data.message || '归因计算失败');
      if (data.state === 'loading') {
        this.status.textContent = data.message;
        if (this.visible) this.timer = setTimeout(() => void this.load(), 1500);
        return;
      }
      this.data = data;
      this.status.textContent = `${data.start} — ${data.end} · ${data.days} 个交易日 · 已逐日核对账户盈亏，差额 ${money(data.reconciliation_difference)} 元`;
      this.render();
      this.reload.disabled = false;
    } catch (error) {
      if (controller.signal.aborted) return;
      this.status.className = 'attribution-status attribution-error';
      this.status.textContent = String(error instanceof Error ? error.message : error);
      this.reload.disabled = false;
    }
  }

  private render() {
    if (!this.data) return;
    const data = this.data;
    this.results.replaceChildren();
    const metrics = el('div', '', 'attribution-metrics');
    for (const [label, value] of [
      ['区间净盈亏（元）', money(data.net_pnl)],
      ['策略区间收益', percent(data.total_return)],
      ['未分类持仓市值占比', percent(data.unclassified_exposure_share)],
      ['多重归属股票日', String(data.overlap_symbol_days)],
    ]) {
      const cell = el('div');
      cell.append(el('span', label), el('strong', value));
      metrics.append(cell);
    }
    const notes = el('details', '', 'attribution-method');
    notes.append(el('summary', '计算口径与数据覆盖'));
    notes.append(
      el(
        'p',
        '股票每日净贡献 = 当日收盘市值 − 上日收盘市值 + 卖出金额 − 买入金额 − 交易费用。包含未卖持仓浮动盈亏、停牌估值和退市减记；不以成交胜率替代收益归因。',
      ),
    );
    notes.append(el('p', data.classification_note));
    notes.append(
      el(
        'p',
        '持仓占比按每日收盘市值累计计算，分母是股票持仓总市值，不含现金；买入占比按累计实际成交金额计算。股票数按各板块去重，多重归属股票会在多个板块计数。',
      ),
    );
    if (data.unknown_symbol_days || data.missing_dates.length) {
      notes.open = true;
      notes.append(
        el(
          'p',
          `未匹配当日板块归属 ${data.unknown_symbol_days} 个股票日；缺少所选分类成分的交易日 ${data.missing_dates.length} 个。对应收益保留在“未分类”。`,
          'attribution-warning',
        ),
      );
      if (data.missing_dates.length) notes.append(el('p', data.missing_dates.join('、')));
    }
    const table = el('table');
    const header = el('tr');
    for (const title of [
      '板块',
      '净收益贡献（百分点）',
      '净盈亏（元）',
      '费前盈亏（元）',
      '交易费用（元）',
      '持仓市值占比',
      '买入金额占比',
      '日均持仓市值（元）',
      '股票数',
    ])
      header.append(el('th', title));
    const head = el('thead');
    head.append(header);
    table.append(head);
    const body = el('tbody');
    const query = this.search.value.trim().toLowerCase();
    const rows = data.rows.filter((row) => `${row.name} ${row.code}`.toLowerCase().includes(query));
    for (const row of rows) {
      const tr = el('tr');
      const name = el('td');
      name.append(
        el('strong', row.name),
        el('small', row.code === 'unclassified' ? '保留未匹配收益' : row.code),
      );
      tr.append(name);
      const contribution = el(
        'td',
        (row.contribution * 100).toFixed(2),
        row.contribution >= 0 ? 'attribution-positive' : 'attribution-negative',
      );
      tr.append(contribution);
      for (const value of [
        money(row.net_pnl),
        money(row.gross_pnl),
        money(row.fees),
        percent(row.exposure_share),
        percent(row.buy_share),
        money(row.average_market_value),
        String(row.symbols),
      ])
        tr.append(el('td', value));
      body.append(tr);
    }
    if (!rows.length) {
      const cell = el('td', '没有匹配的板块');
      cell.colSpan = 9;
      const tr = el('tr');
      tr.append(cell);
      body.append(tr);
    }
    table.append(body);
    const scroll = el('div', '', 'attribution-table');
    scroll.append(table);
    this.results.append(metrics, notes, scroll);
  }
}
