type Row = Record<string, any>;
const el = <K extends keyof HTMLElementTagNameMap>(tag: K, text = '') => {
  const e = document.createElement(tag);
  e.textContent = text;
  return e;
};
const fmt = (v: unknown, d = 3) =>
  v == null ? '—' : Number(v).toLocaleString('zh-CN', { maximumFractionDigits: d });
const pct = (v: unknown) => (v == null ? '—' : (Number(v) * 100).toFixed(2) + '%');
const colors = [
  '#517c9a',
  '#5793a1',
  '#609d98',
  '#7b9d85',
  '#9ba17d',
  '#ac9c74',
  '#bb9476',
  '#be8278',
  '#b97586',
  '#997591',
];
async function api(path: string, method = 'GET', body?: unknown) {
  const r = await fetch(path, {
    method,
    headers: { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const result = await r.json();
  if (!r.ok) throw Error(result.detail || '请求失败');
  return result;
}
export class FactorDetection {
  private root: HTMLElement;
  private source: string;
  private selected = '';
  private result: Row | undefined;
  private job: Row | undefined;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private visible = false;
  private hidden = new Set<number>();
  private mode = 'group_mean_returns';
  private settings = {
    groups: 10,
    schedule: {
      entry_day: 0,
      entry_time: '09:30',
      exit_time: 'vwap',
      holding_days: 1,
      signal_every: 1,
    },
    price_limits: true,
  };
  private body = el('div');
  private error = el('p');
  private title = el('small');
  private tools = el('div');
  private tip = el('div');
  constructor(root: HTMLElement, source: string) {
    this.root = root;
    this.source = source;
    this.tools.className = 'toolbar';
    const setup = el('button', '检测设置'),
      start = el('button', '开始检测'),
      records = el('button', '检测记录'),
      warnings = el('button', '检测告警');
    start.className = 'primary';
    setup.onclick = () => this.configure();
    start.onclick = () => void this.start().catch((e) => this.fail(e));
    records.onclick = () => void this.history().catch((e) => this.fail(e));
    warnings.onclick = () => void this.warnings().catch((e) => this.fail(e));
    const space = el('span');
    space.className = 'spacer';
    this.tools.append(setup, start, this.title, space, records, warnings);
    this.root.append(this.tools, this.error, this.body);
    this.tip.className = 'return-tooltip';
    this.tip.hidden = true;
    document.body.append(this.tip);
    new ResizeObserver(() => {
      if (this.visible && this.result) this.draw();
    }).observe(root);
  }
  private fail(e: unknown) {
    this.error.textContent = (e as Error).message;
    this.error.className = 'detection-error';
  }
  async show() {
    this.visible = true;
    this.root.hidden = false;
    const history = await api('/api/native/factor-runs/' + this.source + '/detections');
    if (!this.selected) {
      const current =
        history.items.find((j: Row) => ['running', 'starting'].includes(j.status)) ||
        history.items[0];
      this.selected = current?.id || '';
      if (current?.settings) this.settings = current.settings;
    }
    if (this.selected) await this.refresh();
    else {
      this.result = undefined;
      this.job = undefined;
      this.title.textContent = '';
      this.body.className = '';
      this.body.style.height = '';
      this.body.replaceChildren(el('div', '尚无检测记录，设置收益时点与调仓周期后开始检测。'));
    }
  }
  hide() {
    this.visible = false;
    this.root.hidden = true;
    if (this.timer) clearTimeout(this.timer);
    this.tip.hidden = true;
  }
  private async start() {
    const job = await api(
      '/api/native/factor-runs/' + this.source + '/detections',
      'POST',
      this.settings,
    );
    this.selected = job.id;
    this.hidden.clear();
    await this.refresh();
  }
  private async refresh() {
    if (this.timer) clearTimeout(this.timer);
    const p = await api('/api/native/detections/' + this.selected);
    this.job = p.job;
    this.result = p.result;
    this.title.textContent =
      (p.job.record_number || '') + ' · ' + new Date(p.job.created_at * 1000).toLocaleString();
    this.error.textContent = '';
    if (p.result) {
      this.render();
      return;
    }
    const active = ['running', 'starting', 'cancelling'].includes(p.job.status);
    const card = el('div');
    card.className = 'detection-wait';
    card.append(
      el(
        'strong',
        active ? '正在进行因子检测' : p.job.status === 'cancelled' ? '检测已取消' : '检测失败',
      ),
      el('p', p.progress?.message || p.progress?.error || p.job.error || '准备检测'),
    );
    if (active) {
      const progress = el('progress');
      if (p.progress?.total > 0) {
        progress.max = p.progress.total;
        progress.value = p.progress.completed;
      }
      card.append(progress);
      const cancel = el('button', '停止检测');
      cancel.onclick = () =>
        void api('/api/native/runs/' + this.selected + '/cancel', 'POST', {})
          .then(() => this.refresh())
          .catch((e) => this.fail(e));
      card.append(cancel);
    }
    this.body.className = '';
    this.body.replaceChildren(card);
    if (active && this.visible)
      this.timer = setTimeout(
        () => void this.refresh().catch((e) => this.fail(e)),
        document.hidden ? 4000 : 1000,
      );
  }
  private configure() {
    const dialog = el('dialog'),
      form = el('form');
    dialog.className = 'detection-settings';
    form.append(el('h3', '因子检测设置'));
    const select = (label: string, values: [string, string][], value: string) => {
      const l = el('label', label),
        s = el('select');
      for (const [v, t] of values) s.append(new Option(t, v));
      s.value = value;
      l.append(s);
      form.append(l);
      return s;
    };
    const groups = select(
      '分组数量',
      [2, 5, 10, 20].map((n) => [String(n), n + ' 组']),
      String(this.settings.groups),
    );
    const day = select(
      '买入日期',
      [
        ['0', '信号当日'],
        ['1', '下一交易日'],
      ],
      String(this.settings.schedule.entry_day),
    );
    const prices: [string, string][] = [
      ['09:30', '开盘价'],
      ['15:00', '收盘价'],
      ['vwap', '全天均价'],
    ];
    const entry = select('买入价格', prices, this.settings.schedule.entry_time),
      exit = select('卖出价格', prices, this.settings.schedule.exit_time);
    const number = (label: string, value: number) => {
      const l = el('label', label),
        i = el('input');
      i.type = 'number';
      i.min = '1';
      i.step = '1';
      i.value = String(value);
      i.required = true;
      l.append(i);
      form.append(l);
      return i;
    };
    const holding = number('调仓周期（交易日）', this.settings.schedule.holding_days);
    const check = el('label', '考虑涨跌停等成交限制');
    check.className = 'check';
    const limit = el('input');
    limit.type = 'checkbox';
    limit.checked = this.settings.price_limits;
    check.prepend(limit);
    form.append(
      check,
      el('small', '检测沿用该次计算的股票范围。IC 使用收益标签，分组组合按买卖时点安排资金。'),
    );
    const actions = el('div');
    actions.className = 'toolbar';
    const cancel = el('button', '取消');
    cancel.type = 'button';
    cancel.onclick = () => dialog.close();
    const save = el('button', '保存设置');
    save.className = 'primary';
    actions.append(cancel, save);
    form.append(actions);
    form.onsubmit = (e) => {
      e.preventDefault();
      this.settings = {
        groups: Number(groups.value),
        schedule: {
          entry_day: Number(day.value),
          entry_time: entry.value,
          exit_time: exit.value,
          holding_days: Number(holding.value),
          signal_every: Number(holding.value),
        },
        price_limits: limit.checked,
      };
      dialog.close();
    };
    dialog.append(form);
    document.body.append(dialog);
    dialog.onclose = () => dialog.remove();
    dialog.showModal();
  }
  private async history() {
    const list = await api('/api/native/factor-runs/' + this.source + '/detections');
    const dialog = el('dialog');
    dialog.className = 'detection-records';
    const head = el('div');
    head.className = 'toolbar';
    head.append(el('strong', '检测记录'));
    const close = el('button', '关闭');
    close.onclick = () => dialog.close();
    head.append(close);
    const table = el('table'),
      header = el('tr');
    for (const s of [
      '编号',
      '检测时间',
      '配置',
      '平均 Rank IC',
      'Rank ICIR',
      '正 IC 占比',
      '有效截面',
      '状态',
      '操作',
    ])
      header.append(el('th', s));
    table.append(header);
    for (const j of list.items) {
      const r = el('tr'),
        s = j.settings.schedule;
      r.append(
        el('td', j.record_number || j.id.slice(0, 8)),
        el('td', new Date(j.created_at * 1000).toLocaleString()),
        el(
          'td',
          `${s.entry_day ? '次日' : '当日'} ${s.entry_time} → ${s.holding_days}日 ${s.exit_time} · ${j.settings.groups}组`,
        ),
        el('td', fmt(j.metrics?.mean_ic, 4)),
        el('td', fmt(j.metrics?.icir, 2)),
        el('td', pct(j.metrics?.positive_ratio)),
        el('td', fmt(j.metrics?.observations)),
        el(
          'td',
          (
            {
              completed: '已完成',
              running: '运行中',
              failed: '失败',
              cancelled: '已取消',
            } as Row
          )[j.status] || j.status,
        ),
      );
      const actions = el('td'),
        view = el('button', '查看');
      view.onclick = () => {
        this.selected = j.id;
        this.hidden.clear();
        this.settings = j.settings;
        dialog.close();
        void this.refresh().catch((e) => this.fail(e));
      };
      actions.append(view);
      if (!['running', 'starting', 'cancelling'].includes(j.status)) {
        const remove = el('button', '删除');
        remove.onclick = () => {
          remove.disabled = true;
          const yes = el('button', '确认删除');
          actions.append(yes);
          yes.onclick = () =>
            void api('/api/native/runs/' + j.id, 'DELETE')
              .then(() => {
                if (this.selected === j.id) this.selected = '';
                dialog.close();
                void this.show().catch((e) => this.fail(e));
              })
              .catch((e) => this.fail(e));
        };
        actions.append(remove);
      }
      r.append(actions);
      table.append(r);
    }
    dialog.append(head, table);
    document.body.append(dialog);
    dialog.onclose = () => dialog.remove();
    dialog.showModal();
  }
  private async warnings() {
    if (!this.result || !this.job) {
      return;
    }
    const dialog = el('dialog');
    dialog.className = 'detection-records';
    const head = el('div');
    head.className = 'toolbar';
    head.append(el('strong', '检测告警'));
    const close = el('button', '关闭');
    close.onclick = () => dialog.close();
    head.append(close);
    const select = el('select');
    const names: Row = {
      trade_constraint_events: '成交限制',
      missing_market_warnings: '行情缺失',
      delisting_writeoffs: '退市减记',
      suspension_conflicts: '停复牌冲突',
      price_limit_warnings: '涨跌停价格缺失',
    };
    for (const [key, count] of Object.entries(this.result.warning_counts || {}))
      select.append(new Option(`${names[key]} · ${count}`, key));
    const body = el('div'),
      toolbar = el('div');
    toolbar.className = 'toolbar';
    const prev = el('button', '上一页'),
      next = el('button', '下一页'),
      page = el('input'),
      info = el('span');
    page.type = 'number';
    page.min = '1';
    page.value = '1';
    page.style.width = '70px';
    const jump = el('button', '跳转');
    toolbar.append(prev, info, page, jump, next);
    let current = 1,
      total = 1;
    const load = async () => {
      const r = await api(
        '/api/native/detections/' +
          this.selected +
          '/warnings?' +
          new URLSearchParams({ kind: select.value, page: String(current) }),
      );
      total = Math.max(1, Math.ceil(r.total / 50));
      info.textContent = `第 ${current} / ${total} 页 · ${r.total} 条`;
      page.value = String(current);
      prev.disabled = current === 1;
      next.disabled = current === total;
      const table = el('table');
      for (const row of r.items) {
        const tr = el('tr');
        tr.append(
          el('td', row.date || ''),
          el('td', row.symbol || ''),
          el('td', row.group ? 'G' + row.group : ''),
          el('td', row.reason || `减记损失 ${fmt(row.loss_nav, 6)}（组初始净值单位）`),
        );
        table.append(tr);
      }
      body.replaceChildren(table);
    };
    prev.onclick = () => {
      current--;
      void load().catch((e) => this.fail(e));
    };
    next.onclick = () => {
      current++;
      void load().catch((e) => this.fail(e));
    };
    jump.onclick = () => {
      current = Math.max(1, Math.min(total, Math.trunc(Number(page.value) || 1)));
      void load().catch((e) => this.fail(e));
    };
    select.onchange = () => {
      current = 1;
      void load().catch((e) => this.fail(e));
    };
    dialog.append(head, select, toolbar, body);
    document.body.append(dialog);
    dialog.onclose = () => dialog.remove();
    dialog.showModal();
    await load();
  }
  private render() {
    const r = this.result!;
    this.body.replaceChildren();
    this.body.className = 'detection-charts';
    const ic = el('section'),
      groups = el('section'),
      bottom = el('section');
    for (const panel of [ic, groups, bottom]) panel.className = 'report-chart';
    const top = el('div');
    top.className = 'toolbar';
    top.append(el('strong', 'Rank IC'));
    const metrics = el('div');
    metrics.className = 'detection-metrics';
    for (const [label, value] of [
      ['平均 Rank IC', fmt(r.mean_ic, 4)],
      ['Rank ICIR', fmt(r.icir, 2)],
      ['正 IC 占比', pct(r.positive_ratio)],
      ['因子方向', r.direction > 0 ? '正向 +1' : '反向 -1'],
      ['IC 截面', fmt(r.observations)],
      ['价格缺失', fmt(r.excluded_prices)],
    ]) {
      const span = el('span');
      span.append(el('small', label + ' '), el('strong', value));
      metrics.append(span);
    }
    top.append(metrics);
    ic.append(top, el('canvas'));
    const groupHead = el('div');
    groupHead.className = 'toolbar';
    groupHead.append(el('strong', '分组累计净值'));
    const layer = r.stratification;
    if (layer) {
      const info = el(
        'small',
        `周期收益分层 · 单调性 ${fmt(layer.monotonicity, 2)} · 相邻组有序 ${pct(layer.adjacent_ratio)} · 高低组收益差 ${pct(layer.spread)} · 高低组胜出 ${pct(layer.win_ratio)}`,
      );
      const details = el('button', '分层分析');
      details.onclick = () => this.layering();
      groupHead.append(info, details);
    }
    groups.append(groupHead);
    const legend = el('div');
    legend.className = 'group-legend';
    for (let i = 0; i < r.groups; i++) {
      const b = el('button', `G${i + 1}`);
      b.style.color = colors[Math.floor((i * colors.length) / r.groups)];
      b.style.opacity = this.hidden.has(i) ? '.35' : '1';
      b.setAttribute('aria-pressed', String(!this.hidden.has(i)));
      b.onclick = () => {
        this.hidden.has(i) ? this.hidden.delete(i) : this.hidden.add(i);
        this.render();
      };
      legend.append(b);
    }
    groups.append(legend, el('canvas'));
    const barHead = el('div');
    barHead.className = 'toolbar';
    barHead.append(el('strong', this.mode.includes('turnover') ? '分组换手率' : '分组收益'));
    const modes = el('select');
    for (const [v, t] of [
      ['group_mean_returns', '周期平均收益'],
      ['group_annualized', '组合年化收益'],
      ['group_turnover_mean', '组合平均换手率'],
      ['group_turnover_annualized', '组合年化换手率'],
    ])
      modes.append(new Option(t, v));
    modes.value = this.mode;
    modes.onchange = () => {
      this.mode = modes.value;
      this.render();
    };
    barHead.append(modes);
    bottom.append(barHead, el('canvas'));
    this.body.append(ic, groups, bottom);
    this.draw();
  }
  private layering() {
    const layer = this.result?.stratification;
    if (!layer) return;
    const dialog = el('dialog');
    dialog.className = 'detection-records';
    const head = el('div');
    head.className = 'toolbar';
    head.append(el('strong', '周期收益分层分析'));
    const close = el('button', '关闭');
    close.onclick = () => dialog.close();
    head.append(close);
    const table = el('table'),
      header = el('tr');
    for (const label of [
      '信号年份',
      '收益单调性',
      '相邻组有序比例',
      '高低组收益差',
      '高低组胜出比例',
      '有效截面',
      '缺组排除',
    ])
      header.append(el('th', label));
    table.append(header);
    for (const row of [{ ...layer, year: '全区间' }, ...(layer.yearly || [])]) {
      const tr = el('tr');
      for (const value of [
        row.year,
        fmt(row.monotonicity, 2),
        pct(row.adjacent_ratio),
        pct(row.spread),
        pct(row.win_ratio),
        fmt(row.samples),
        fmt(row.excluded),
      ])
        tr.append(el('td', String(value)));
      table.append(tr);
    }
    dialog.append(head, table);
    document.body.append(dialog);
    dialog.onclose = () => dialog.remove();
    dialog.showModal();
  }
  private draw() {
    if (innerWidth >= 1000)
      this.body.style.height =
        Math.max(480, innerHeight - this.body.getBoundingClientRect().top - 12) + 'px';
    else this.body.style.height = '';
    if (!this.result || !this.visible || !this.body.querySelector('canvas')) return;
    const r = this.result,
      canvases = this.body.querySelectorAll('canvas');
    this.plot(
      canvases[0],
      r.ic.map((v: Row) => v.date),
      [
        {
          name: '累计 Rank IC（方向调整）',
          color: '#35465e',
          values: r.cumulative_ic.map((v: Row) => v.value),
        },
      ],
      false,
      r.ic.map((v: Row) => v.value),
    );
    this.plot(
      canvases[1],
      r.group_curves.map((v: Row) => v.date),
      Array.from({ length: r.groups }, (_, i) => ({
        name: 'G' + (i + 1),
        color: colors[Math.floor((i * colors.length) / r.groups)],
        values: r.group_curves.map((v: Row) => v.values[i]),
      })).filter((_, i) => !this.hidden.has(i)),
    );
    this.plot(
      canvases[2],
      Array.from({ length: r.groups }, (_, i) => 'G' + (i + 1)),
      [
        {
          name: this.mode.includes('turnover') ? '换手率' : '收益',
          color: '#7494b0',
          values: r[this.mode],
        },
      ],
      true,
    );
  }
  private plot(
    canvas: HTMLCanvasElement,
    dates: string[],
    series: { name: string; color: string; values: (number | null)[] }[],
    bars = false,
    ic?: number[],
  ) {
    const w = canvas.clientWidth,
      h = canvas.clientHeight,
      ratio = devicePixelRatio || 1;
    canvas.width = w * ratio;
    canvas.height = h * ratio;
    const c = canvas.getContext('2d')!;
    c.scale(ratio, ratio);
    const left = 62,
      right = w - (ic ? 55 : 20),
      top = 12,
      bottom = h - 24;
    const values = series
      .flatMap((s) => s.values)
      .filter((x): x is number => x !== null && Number.isFinite(x));
    if (!dates.length || !values.length) {
      c.fillStyle = '#70839d';
      c.fillText('无有效数据', left, 30);
      return;
    }
    const min = Math.min(...values, bars ? 0 : Infinity),
      max = Math.max(...values, bars ? 0 : -Infinity),
      span = max - min || Math.max(1, Math.abs(max) * 0.1),
      lo = min - span * 0.06,
      hi = max + span * 0.06;
    const y = (v: number) => bottom - ((v - lo) / (hi - lo)) * (bottom - top),
      x = (i: number) => left + ((right - left) * (i + 0.5)) / dates.length;
    c.font = '11px sans-serif';
    for (let i = 0; i <= 3; i++) {
      const v = lo + ((hi - lo) * i) / 3;
      c.strokeStyle = '#dce4ef';
      c.beginPath();
      c.moveTo(left, y(v));
      c.lineTo(right, y(v));
      c.stroke();
      c.fillStyle = '#7184a0';
      c.textAlign = 'right';
      c.fillText(bars ? pct(v) : fmt(v, 2), left - 7, y(v) + 4);
    }
    if (ic) {
      const extent = Math.max(0.01, ...ic.map(Math.abs)) * 1.1;
      const cy = (v: number) => top + (bottom - top) / 2 - ((v / extent) * (bottom - top)) / 2;
      c.strokeStyle = '#a9b7ca';
      c.setLineDash([3, 3]);
      c.beginPath();
      c.moveTo(left, cy(0));
      c.lineTo(right, cy(0));
      c.stroke();
      c.setLineDash([]);
      for (let i = 0; i < ic.length; i++) {
        c.fillStyle = ic[i] >= 0 ? '#9db2c8' : '#ccb4b0';
        const width = Math.max(0.5, Math.min(12, ((right - left) / dates.length) * 0.7));
        c.fillRect(
          x(i) - width / 2,
          Math.min(cy(0), cy(ic[i])),
          width,
          Math.abs(cy(ic[i]) - cy(0)),
        );
      }
      c.textAlign = 'left';
      c.fillStyle = '#7184a0';
      for (const v of [-extent, 0, extent]) c.fillText(fmt(v, 2), right + 6, cy(v) + 4);
    }
    for (const s of series) {
      c.strokeStyle = s.color;
      c.lineWidth = 1;
      c.beginPath();
      let started = false;
      for (let i = 0; i < s.values.length; i++) {
        const v = s.values[i];
        if (v === null || !Number.isFinite(v)) {
          started = false;
          continue;
        }
        if (bars) {
          c.fillStyle = colors[Math.floor((i * colors.length) / dates.length)];
          const width = ((right - left) / dates.length) * 0.55;
          c.fillRect(
            x(i) - width / 2,
            Math.min(y(v), y(0)),
            width,
            Math.max(0.6, Math.abs(y(v) - y(0))),
          );
        } else {
          if (!started) c.moveTo(x(i), y(v));
          else c.lineTo(x(i), y(v));
          started = true;
        }
      }
      if (!bars) c.stroke();
    }
    c.fillStyle = '#7184a0';
    for (const i of bars
      ? dates.map((_, i) => i)
      : [0, Math.floor((dates.length - 1) / 2), dates.length - 1]) {
      c.textAlign = i === 0 ? 'left' : i === dates.length - 1 ? 'right' : 'center';
      c.fillText(dates[i], x(i), h - 6);
    }
    canvas.onmousemove = (e) => {
      const i = Math.max(
        0,
        Math.min(
          dates.length - 1,
          Math.floor(((e.offsetX - left) / (right - left)) * dates.length),
        ),
      );
      this.tip.replaceChildren(el('strong', dates[i]));
      for (const s of series)
        this.tip.append(el('div', s.name + ' ' + (bars ? pct(s.values[i]) : fmt(s.values[i], 4))));
      if (ic) this.tip.append(el('div', '每日 IC ' + fmt(ic[i], 4)));
      this.tip.hidden = false;
      this.tip.style.left = Math.min(e.clientX + 12, innerWidth - 230) + 'px';
      this.tip.style.top =
        Math.min(e.clientY + 12, innerHeight - this.tip.offsetHeight - 10) + 'px';
    };
    canvas.onmouseleave = () => (this.tip.hidden = true);
  }
}

// Keep chart hover cards inside the viewport even when the pointer is near an edge.
document.addEventListener(
  'mousemove',
  () => {
    document.querySelectorAll<HTMLElement>('.return-tooltip,#tooltip').forEach((tip) => {
      if (tip.hidden) return;
      const rect = tip.getBoundingClientRect();
      const left = Math.max(8, Math.min(innerWidth - rect.width - 8, rect.left));
      const top = Math.max(8, Math.min(innerHeight - rect.height - 8, rect.top));
      tip.style.left = `${left}px`;
      tip.style.top = `${top}px`;
    });
  },
  { passive: true },
);
