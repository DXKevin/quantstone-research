import { histogram, isoWeek, type Point, type Equity, type Period } from './return-series';
const el = (tag: string, text = '') => {
  const e = document.createElement(tag);
  e.textContent = text;
  return e;
};
const pct = (v: number | null) => (v === null ? '—' : (v * 100).toFixed(2) + '%');
type Mode = 'strategy' | 'benchmark' | 'excess';
export class ReturnAnalysis {
  private rows: Equity[] = [];
  private backend: any;
  private mode: Mode = 'strategy';
  private windows = new Map<Period, [number, number]>();
  private cards = new Map<
    Period,
    {
      bars: HTMLCanvasElement;
      nav: HTMLCanvasElement;
      dist: HTMLCanvasElement;
      label: HTMLElement;
      heading: HTMLElement;
    }
  >();
  private maps = new Map<Period, HTMLElement>();
  private tooltip = el('div');
  private controls = el('div');
  private observer: ResizeObserver;
  constructor(private root: HTMLElement) {
    this.tooltip.className = 'return-tooltip';
    this.tooltip.hidden = true;
    document.body.append(this.tooltip);
    this.controls.className = 'toolbar';
    for (const [key, label] of [
      ['strategy', '策略'],
      ['benchmark', '基准'],
      ['excess', '超额'],
    ] as [Mode, string][]) {
      const b = el('button', label) as HTMLButtonElement;
      b.dataset.mode = key;
      b.onclick = () => {
        this.mode = key;
        this.render();
      };
      this.controls.append(b);
    }
    root.append(this.controls);
    const grid = el('div');
    grid.className = 'return-grid';
    root.append(grid);
    for (const period of ['week', 'month', 'day'] as Period[]) {
      const label = { day: '日', week: '周', month: '月', year: '年' }[period],
        card = el('section'),
        head = el('div');
      card.className = 'report-chart';
      head.className = 'toolbar';
      head.append(el('strong', label + '收益'));
      const spacer = el('span');
      spacer.className = 'spacer';
      head.append(spacer);
      for (const count of period === 'week'
        ? [20, 52]
        : period === 'month'
          ? [12, 36]
          : [30, 120]) {
        const b = el('button', `近${count}${label}`);
        b.onclick = () => {
          const n = this.points(period).strategy.length;
          this.windows.set(period, [Math.max(0, n - count), Math.max(0, n - 1)]);
          this.render();
        };
        head.append(b);
      }
      const all = el('button', '全部');
      all.onclick = () => {
        this.windows.delete(period);
        this.render();
      };
      head.append(all);
      const bars = el('canvas') as HTMLCanvasElement,
        nav = el('canvas') as HTMLCanvasElement;
      bars.setAttribute('aria-label', label + '收益柱状图');
      nav.className = 'return-nav';
      nav.tabIndex = 0;
      nav.setAttribute('role', 'group');
      nav.setAttribute('aria-label', label + '收益日期范围；左右键移动，Shift加左右键缩放');
      const dates = el('small');
      dates.className = 'return-range-label';
      card.append(head, bars, nav, dates);
      grid.append(card);
      const distribution = el('section');
      distribution.className = 'report-chart';
      const dh = el('div');
      dh.className = 'toolbar';
      const heading = el('strong', '策略' + label + '收益分布');
      dh.append(heading);
      const dist = el('canvas') as HTMLCanvasElement;
      dist.setAttribute('aria-label', label + '收益分布');
      distribution.append(dh, dist);
      grid.append(distribution);
      this.cards.set(period, { bars, nav, dist, label: dates, heading });
      this.bindRange(nav, period);
    }
    for (const period of ['week', 'month'] as Period[]) {
      const card = el('section');
      card.className = 'report-chart';
      const head = el('div');
      head.className = 'toolbar';
      head.append(el('strong', (period === 'week' ? '周' : '月') + '收益热力图'));
      head.append(el('small', '红色为正收益，绿色为负收益；颜色越深，幅度越大'));
      if (period === 'week') head.append(el('small', '按 ISO 周年排列 · 单元格标注首个交易日 · 底部为自然年收益'));
      const map = el('div');
      map.className = 'return-heatmap';
      map.dataset.period = period;
      card.append(head, map);
      root.append(card);
      this.maps.set(period, map);
    }
    this.observer = new ResizeObserver(() => {
      if (!root.hidden) this.render();
    });
    this.observer.observe(root);
  }
  update(rows: Equity[], analysis?: any) {
    this.rows = rows;
    this.backend = analysis;
    if (!this.root.hidden) this.render();
  }
  show() {
    this.root.hidden = false;
    this.render();
  }
  private points(period: Period) {
    const source = this.backend?.[this.mode] || this.backend?.strategy || {};
    const pick = (key: string): Point[] =>
      Array.isArray(source[key])
        ? source[key].map((p: any) => ({
            date: String(p.date),
            value: p.value == null ? null : Number(p.value),
          }))
        : [];
    return {
      strategy: pick(period === 'day' ? 'daily' : period),
      benchmark: (this.backend?.available
        ? (this.backend.benchmark || {})[period === 'day' ? 'daily' : period] || []
        : []
      ).map((p: any) => ({
        date: String(p.date),
        value: p.value == null ? null : Number(p.value),
      })),
      excess: (this.backend?.available
        ? (this.backend.excess || {})[period === 'day' ? 'daily' : period] || []
        : []
      ).map((p: any) => ({
        date: String(p.date),
        value: p.value == null ? null : Number(p.value),
      })),
      available: Boolean(this.backend?.available),
    };
  }
  private context(canvas: HTMLCanvasElement) {
    const w = canvas.clientWidth,
      h = canvas.clientHeight,
      r = devicePixelRatio || 1;
    canvas.width = w * r;
    canvas.height = h * r;
    const c = canvas.getContext('2d')!;
    c.scale(r, r);
    c.font = '12px sans-serif';
    return { c, w, h, left: 64, right: w - 16, top: 18, bottom: h - 30 };
  }
  private tip(e: MouseEvent, text: string) {
    this.tooltip.textContent = text;
    this.tooltip.style.left = Math.max(8, Math.min(innerWidth - 330, e.clientX + 12)) + 'px';
    this.tooltip.style.top = Math.max(8, e.clientY - 42) + 'px';
    this.tooltip.hidden = false;
  }
  private bars(canvas: HTMLCanvasElement, a: Point[], b: Point[]) {
    const { c, w, h, left, right, top, bottom } = this.context(canvas);
    const values = [...a, ...b].flatMap((p) => (p.value === null ? [] : [p.value]));
    if (!values.length) {
      c.fillStyle = '#7485a0';
      c.fillText('暂无有效收益数据', left, 40);
      canvas.onmousemove = null;
      return;
    }
    let lo = Math.min(0, ...values),
      hi = Math.max(0, ...values);
    const pad = Math.max(0.0001, (hi - lo) * 0.08);
    lo -= pad;
    hi += pad;
    const y = (v: number) => bottom - ((v - lo) / (hi - lo)) * (bottom - top);
    for (let i = 0; i <= 4; i++) {
      const v = lo + ((hi - lo) * i) / 4,
        yy = y(v);
      c.strokeStyle = '#dce4ef';
      c.beginPath();
      c.moveTo(left, yy);
      c.lineTo(right, yy);
      c.stroke();
      c.fillStyle = '#7185a3';
      c.textAlign = 'right';
      c.fillText(pct(v), left - 7, yy + 4);
    }
    const step = (right - left) / Math.max(1, a.length),
      bw = Math.min(12, (step * 0.7) / (b.length ? 2 : 1));
    for (let i = 0; i < a.length; i++) {
      for (const [j, p] of [a[i], b[i]].entries()) {
        if (!p || p.value === null) continue;
        c.fillStyle = j ? '#7d9fbf' : '#ed6768';
        const xx = left + step * (i + 0.5) + (b.length ? (j - 0.5) * bw : 0);
        c.fillRect(
          xx - bw / 2,
          Math.min(y(p.value), y(0)),
          bw,
          Math.max(0.6, Math.abs(y(p.value) - y(0))),
        );
      }
    }
    c.fillStyle = '#7185a3';
    for (let i = 0; i < Math.min(4, a.length); i++) {
      const j = Math.round((i * (a.length - 1)) / Math.max(1, Math.min(4, a.length) - 1));
      c.textAlign = i === 0 ? 'left' : i === Math.min(4, a.length) - 1 ? 'right' : 'center';
      c.fillText(a[j].date, left + step * (j + 0.5), h - 8);
    }
    canvas.onmousemove = (e) => {
      const i = Math.max(0, Math.min(a.length - 1, Math.floor((e.offsetX - left) / step)));
      this.tip(
        e,
        a[i].date + ' · 策略 ' + pct(a[i].value) + (b[i] ? ' · 基准 ' + pct(b[i].value) : ''),
      );
    };
    canvas.onmouseleave = () => {
      this.tooltip.hidden = true;
    };
  }
  private distribution(canvas: HTMLCanvasElement, points: Point[]) {
    const bins = histogram(points),
      { c, h, left, right, top, bottom } = this.context(canvas);
    if (!bins.length) {
      c.fillStyle = '#7485a0';
      c.fillText('暂无有效收益数据', left, 40);
      canvas.onmousemove = null;
      return;
    }
    const max = Math.max(1, ...bins.map((b) => b.count)),
      step = (right - left) / bins.length;
    const ticks = Math.min(3, max);
    for (let i = 0; i <= ticks; i++) {
      const yy = bottom - ((bottom - top) * i) / ticks;
      c.strokeStyle = '#dce4ef';
      c.beginPath();
      c.moveTo(left, yy);
      c.lineTo(right, yy);
      c.stroke();
      c.fillStyle = '#7185a3';
      c.textAlign = 'right';
      c.fillText(String(Math.round((max * i) / ticks)), left - 7, yy + 4);
    }
    bins.forEach((b, i) => {
      const hh = (b.count / max) * (bottom - top);
      c.fillStyle = '#7096cb';
      c.fillRect(left + i * step + 1, bottom - hh, Math.max(0.5, step - 2), hh);
    });
    c.fillStyle = '#7185a3';
    c.textAlign = 'left';
    c.fillText(pct(bins[0].from), left, h - 8);
    c.textAlign = 'right';
    c.fillText(pct(bins[bins.length - 1].to), right, h - 8);
    canvas.onmousemove = (e) => {
      const b = bins[Math.max(0, Math.min(bins.length - 1, Math.floor((e.offsetX - left) / step)))];
      this.tip(e, `${pct(b.from)} 至 ${pct(b.to)} · ${b.count} 次`);
    };
    canvas.onmouseleave = () => {
      this.tooltip.hidden = true;
    };
  }
  private window(period: Period, n: number): [number, number] {
    const v = this.windows.get(period) || [0, n - 1];
    return [Math.max(0, Math.min(v[0], n - 1)), Math.max(0, Math.min(v[1], n - 1))];
  }
  private navigator(canvas: HTMLCanvasElement, points: Point[], period: Period) {
    const { c, h, left, right } = this.context(canvas);
    c.fillStyle = '#f5f8fc';
    c.fillRect(left, 1, right - left, h - 2);
    const max = Math.max(0.0001, ...points.map((p) => Math.abs(p.value || 0))),
      step = (right - left) / Math.max(1, points.length);
    for (let i = 0; i < points.length; i++) {
      const v = points[i].value || 0;
      c.fillStyle = v >= 0 ? '#df9d9e' : '#93baa8';
      const hh = (Math.abs(v) / max) * (h / 2 - 5);
      c.fillRect(left + i * step, h / 2 - (v >= 0 ? hh : 0), Math.max(0.5, step * 0.7), hh);
    }
    const [a, b] = this.window(period, points.length);
    c.strokeStyle = '#4775d9';
    c.fillStyle = '#4775d920';
    c.fillRect(left + a * step, 1, (b - a + 1) * step, h - 2);
    c.strokeRect(left + a * step, 1, (b - a + 1) * step, h - 2);
    for (const x of [left + a * step, left + (b + 1) * step]) {
      c.fillStyle = '#4775d9';
      c.fillRect(x - 2, 2, 4, h - 4);
    }
  }
  private bindRange(canvas: HTMLCanvasElement, period: Period) {
    let drag: { edge: string; initial: [number, number]; at: number } | null = null;
    const index = (e: PointerEvent) => {
      const n = this.points(period).strategy.length;
      return Math.max(
        0,
        Math.min(n - 1, Math.floor(((e.offsetX - 64) / (canvas.clientWidth - 80)) * n)),
      );
    };
    canvas.onpointerdown = (e) => {
      const n = this.points(period).strategy.length;
      if (!n) return;
      const i = index(e),
        v = this.window(period, n),
        edge =
          Math.abs(i - v[0]) <= 2
            ? 'left'
            : Math.abs(i - v[1]) <= 2
              ? 'right'
              : i > v[0] && i < v[1]
                ? 'move'
                : i < v[0]
                  ? 'left'
                  : 'right';
      drag = { edge, initial: v, at: i };
      canvas.setPointerCapture(e.pointerId);
    };
    canvas.onpointermove = (e) => {
      if (!drag) return;
      const points = this.points(period).strategy,
        n = points.length,
        i = index(e),
        [a, b] = drag.initial;
      let v: [number, number];
      if (drag.edge === 'move') {
        const d = Math.max(-a, Math.min(n - 1 - b, i - drag.at));
        v = [a + d, b + d];
      } else v = drag.edge === 'left' ? [Math.min(i, b), b] : [a, Math.max(i, a)];
      this.windows.set(period, v);
      this.navigator(canvas, points, period);
    };
    canvas.onpointerup = () => {
      drag = null;
      this.render();
    };
    canvas.onpointercancel = () => {
      drag = null;
      this.render();
    };
    canvas.onkeydown = (e) => {
      if (!['ArrowLeft', 'ArrowRight'].includes(e.key)) return;
      e.preventDefault();
      const n = this.points(period).strategy.length;
      if (!n) return;
      const [a, b] = this.window(period, n),
        d = e.key === 'ArrowLeft' ? -1 : 1;
      this.windows.set(
        period,
        e.shiftKey
          ? [a, Math.max(a, Math.min(n - 1, b + d))]
          : [a + Math.max(-a, Math.min(n - 1 - b, d)), b + Math.max(-a, Math.min(n - 1 - b, d))],
      );
      this.render();
    };
  }
  private heatmap(root: HTMLElement, points: Point[], period: Period, annual: Point[]) {
    const table = el('table');
    table.className = 'heat-table';
    const year = (p: Point) =>
        period === 'week' ? isoWeek(p.date).year : Number(p.date.slice(0, 4)),
      slot = (p: Point) => (period === 'week' ? isoWeek(p.date).week : Number(p.date.slice(5, 7)));
    const years = [...new Set(points.map(year))].sort((a, b) => b - a);
    if (!years.length) {
      root.replaceChildren(el('p', '暂无收益数据'));
      return;
    }
    table.style.minWidth = 72 + years.length * 112 + 'px';
    const cols = el('colgroup'),
      first = el('col');
    first.style.width = '72px';
    cols.append(first);
    for (const _ of years) cols.append(el('col'));
    table.append(cols);
    const matrix = new Map(points.map((p) => [year(p) + ':' + slot(p), p]));
    const header = el('thead'),
      hr = el('tr');
    hr.append(el('th', period === 'week' ? '周次' : '月份'));
    for (const y of years) hr.append(el('th', y + '年'));
    header.append(hr);
    table.append(header);
    const max = Math.max(0.0001, ...points.map((p) => Math.abs(p.value || 0)));
    const cell = (p: Point | undefined, scale: number, annualCell = false) => {
      const td = el('td');
      if (!p || p.value === null) {
        td.textContent = '—';
        td.className = 'missing';
        return td;
      }
      const v = p.value,
        level = 0.4 + 0.6 * Math.sqrt(Math.min(1, Math.abs(v) / scale));
      td.style.backgroundColor =
        v === 0 ? '#eef1f4' : `hsl(${v > 0 ? 355 : 151} ${45 + level * 20}% ${94 - level * 24}%)`;
      td.style.color = v === 0 ? '#65758c' : v > 0 ? '#7c1520' : '#104c32';
      if (!annualCell && period === 'week' && p.date.length > 4) td.append(el('small', p.date.slice(5)));
      td.append(el('strong', (v > 0 ? '+' : '') + pct(v)));
      td.title = (annualCell ? p.date.slice(0, 4) + '年（自然年）' : p.date) + ' · ' + pct(v);
      return td;
    };
    const body = el('tbody');
    for (let i = 1; i <= (period === 'week' ? 53 : 12); i++) {
      const tr = el('tr');
      tr.append(el('th', period === 'week' ? 'W' + i : i + '月'));
      for (const y of years) tr.append(cell(matrix.get(y + ':' + i), max));
      body.append(tr);
    }
    table.append(body);
    const foot = el('tfoot'),
      tr = el('tr');
    tr.append(el('th', '自然年'));
    const annualMax = Math.max(0.0001, ...annual.map((p) => Math.abs(p.value || 0)));
    const annualByYear = new Map(annual.map((p) => [Number(p.date.slice(0, 4)), p]));
    for (const y of years) tr.append(cell(annualByYear.get(y), annualMax, true));
    foot.append(tr);
    table.append(foot);
    root.replaceChildren(table);
  }
  private render() {
    const all = this.points('day');
    if (!all.available && this.mode !== 'strategy') this.mode = 'strategy';
    for (const b of this.controls.querySelectorAll<HTMLButtonElement>('button')) {
      b.disabled = b.dataset.mode !== 'strategy' && !all.available;
      b.classList.toggle('primary', b.dataset.mode === this.mode);
    }
    for (const [period, card] of this.cards) {
      const s = this.points(period),
        points = s.strategy,
        [a, b] = this.window(period, points.length);
      this.bars(card.bars, points.slice(a, b + 1), s.benchmark.slice(a, b + 1));
      this.navigator(card.nav, points, period);
      card.label.textContent = points.length
        ? `已选 ${b - a + 1} / ${points.length} ${period === 'day' ? '日' : period === 'week' ? '周' : '月'} · ${s.available ? '策略 / 基准' : '策略'}`
        : '暂无收益数据';
      card.heading.textContent =
        { strategy: '策略', benchmark: '基准', excess: '超额' }[this.mode] +
        { day: '日', week: '周', month: '月', year: '年' }[period] +
        '收益分布';
      this.distribution(card.dist, s[this.mode]);
      const map = this.maps.get(period);
      if (map) this.heatmap(map, s[this.mode], period, this.points('year')[this.mode]);
    }
  }
}
