type Bar = {
  average_price?: number | null;
  segment?: 'auction' | 'minute';
  time: string;
  offset?: number;
  price?: number | null;
  open?: number | null;
  high?: number | null;
  low?: number | null;
  close?: number | null;
  volume: number | null;
  amount: number | null;
  unmatched?: number | null;
  side?: string;
};
type PriceScale = { values: number[]; reference: number | null; limits?: [number, number] };
type Market = {
  up_limit?: number | null;
  down_limit?: number | null;
  reference_price?: number | null;
  day: string;
  symbol: string;
  auction?: Bar[];
  minute?: Bar[];
  daily?: Bar[];
  dates?: string[];
  adjusted?: boolean;
  warnings: string[];
};
const ns = 'http://www.w3.org/2000/svg';
const display = (v: number | null | undefined) =>
  v == null ? '—' : v.toLocaleString('zh-CN', { maximumFractionDigits: 3 });
const priceDisplay = (v: number | null | undefined) =>
  v == null
    ? '—'
    : v.toLocaleString('zh-CN', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
function node<K extends keyof HTMLElementTagNameMap>(tag: K, text = '', className = '') {
  const n = document.createElement(tag);
  n.textContent = text;
  n.className = className;
  return n;
}
function svgNode(tag: string, attrs: Record<string, string | number>, text = '') {
  const n = document.createElementNS(ns, tag);
  for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, String(v));
  n.textContent = text;
  return n;
}
const cache = new Map<string, Market>();
let active: HTMLDialogElement | null = null;
export function openMarket(
  run: string,
  symbol: string,
  name: string,
  day: string,
  apiBase = '/api/factor-runs/',
) {
  active?.close();
  const dialog = document.createElement('dialog');
  active = dialog;
  dialog.className = 'market-dialog';
  const head = node('header'),
    title = node('strong', symbol + (name ? ' ' + name : '') + ' · ' + day),
    close = node('button', '×');
  close.ariaLabel = '关闭行情';
  close.onclick = () => dialog.close();
  head.append(title, close);
  const toolbar = node('nav'),
    intraday = node('button', '当日分时与竞价'),
    daily = node('button', '日 K'),
    retry = node('button', '重新加载');
  const note = node('span', ''),
    range = node('select');
  range.ariaLabel = '价格轴范围';
  for (const [value, label] of [
    ['limits', '涨跌停范围'],
    ['auto', '自动范围'],
  ]) {
    const option = node('option', label);
    option.value = value;
    range.append(option);
  }
  toolbar.append(intraday, daily, note, range, retry);
  const warnings = node('div', '', 'market-warnings'),
    body = node('div', '', 'market-body');
  dialog.append(head, toolbar, warnings, body);
  document.body.append(dialog);
  dialog.showModal();
  let request = 0,
    view: 'intraday' | 'daily' = 'intraday',
    rangeMode = 'limits';
  let cleanup: Array<() => void> = [];
  function clear() {
    cleanup.forEach((fn) => fn());
    cleanup = [];
    body.replaceChildren();
  }
  dialog.addEventListener('close', () => {
    ++request;
    clear();
    dialog.remove();
    if (active === dialog) active = null;
  });
  dialog.addEventListener('click', (e) => {
    if (e.target === dialog) {
      const r = dialog.getBoundingClientRect();
      if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom)
        dialog.close();
    }
  });
  async function load(force = false) {
    const serial = ++request,
      key = [run, symbol, day, view].join('|');
    clear();
    intraday.setAttribute('aria-pressed', String(view === 'intraday'));
    daily.setAttribute('aria-pressed', String(view === 'daily'));
    note.textContent =
      view === 'daily' ? '所选日前后各 30 个交易日' : '竞价原始快照 · 分钟线按结束时间显示';
    range.hidden = view === 'daily';
    warnings.textContent = '';
    body.classList.toggle('market-intraday', view === 'intraday');
    body.append(node('div', '正在读取行情…', 'market-empty'));
    try {
      let data = force ? undefined : cache.get(key);
      if (!data) {
        const response = await fetch(
          apiBase +
            encodeURIComponent(run) +
            '/market?' +
            new URLSearchParams({ symbol, day, view }),
        );
        const payload = await response.json();
        if (!response.ok) throw new Error(payload.detail || '行情读取失败');
        data = payload as Market;
        if (!data.warnings.length) {
          cache.set(key, data);
          if (cache.size > 12) cache.delete(cache.keys().next().value!);
        }
      }
      if (serial !== request || !dialog.open) return;
      clear();
      warnings.textContent = data.warnings.join('；');
      if (view === 'daily') {
        note.textContent =
          '前后各 30 个交易日 · ' + (data.adjusted ? '以所选日为基准复权' : '不复权');
        add('日 K', data.daily || [], 'daily', data.dates);
      } else {
        const reference =
          data.reference_price && data.reference_price > 0 ? data.reference_price : null;
        const prices = [
          ...(data.auction || []).map((r) => r.price),
          ...(data.minute || []).flatMap((r) => [r.open, r.high, r.low, r.close, r.average_price]),
          reference,
        ].filter((v): v is number => v != null && Number.isFinite(v));
        const hasLimits =
          data.down_limit != null &&
          data.up_limit != null &&
          data.down_limit > 0 &&
          data.up_limit > data.down_limit;
        const scale: PriceScale = {
          values: prices,
          reference,
          limits:
            rangeMode === 'limits' && hasLimits ? [data.down_limit!, data.up_limit!] : undefined,
        };
        (range.options[0] as HTMLOptionElement).disabled = !hasLimits;
        range.value = hasLimits ? rangeMode : 'auto';
        note.textContent =
          '不复权 · 共用价格轴' +
          (reference ? ' · 昨收 ' + priceDisplay(reference) + ' 元' : ' · 昨收缺失');
        add(
          '集合竞价 / 盘中分时',
          [
            ...(data.auction || []).map((r) => ({ ...r, segment: 'auction' as const })),
            ...(data.minute || []).map((r) => ({ ...r, segment: 'minute' as const })),
          ],
          'intraday',
          undefined,
          scale,
        );
      }
    } catch (e) {
      if (serial === request && dialog.open) {
        clear();
        body.append(node('div', e instanceof Error ? e.message : String(e), 'market-empty'));
      }
    }
  }
  function add(
    title: string,
    rows: Bar[],
    kind: 'auction' | 'minute' | 'daily' | 'intraday',
    dates?: string[],
    scale?: PriceScale,
  ) {
    const section = node('section'),
      header = node('h3', title),
      chart = node('div', '', 'market-chart');
    section.append(header, chart);
    body.append(section);
    if (!rows.length) {
      chart.append(node('div', '暂无该时段行情数据', 'market-empty'));
      return;
    }
    cleanup.push(drawChart(chart, rows, kind, day, dates, scale));
  }
  range.onchange = () => {
    rangeMode = range.value;
    void load();
  };
  intraday.onclick = () => {
    view = 'intraday';
    void load();
  };
  daily.onclick = () => {
    view = 'daily';
    void load();
  };
  retry.onclick = () => void load(true);
  void load();
}
function drawChart(
  host: HTMLElement,
  rows: Bar[],
  kind: 'auction' | 'minute' | 'daily' | 'intraday',
  day: string,
  dates?: string[],
  scale?: PriceScale,
) {
  const tip = node('div', '', 'market-tooltip');
  tip.hidden = true;
  const observer = new ResizeObserver(render);
  observer.observe(host);
  function render() {
    const width = Math.max(host.clientWidth, 260),
      height = Math.max(host.clientHeight, 220),
      left = 66,
      right = scale?.reference ? 68 : 16,
      top = 24,
      bottom = height - 30,
      plotWidth = width - left - right;
    const auction = kind === 'auction',
      joined = kind === 'intraday',
      split = 0.28;
    const isAuction = (r: Bar) => auction || r.segment === 'auction';
    const boundary = left + plotWidth * split;
    const priceTop = top,
      priceBottom = Math.round(height * 0.67),
      volumeTop = priceBottom + 30,
      volumeHeight = bottom - volumeTop;
    host.replaceChildren();
    const svg = svgNode('svg', {
      viewBox: `0 0 ${width} ${height}`,
      width: '100%',
      height: '100%',
      'aria-label': kind === 'daily' ? '日K及成交量' : '价格与数量走势',
      role: 'img',
    });
    host.append(svg, tip);
    const clipId = 'market-price-clip';
    const defs = svgNode('defs', {}),
      clip = svgNode('clipPath', { id: clipId });
    clip.append(
      svgNode('rect', { x: left, y: priceTop, width: plotWidth, height: priceBottom - priceTop }),
    );
    defs.append(clip);
    svg.append(defs);
    const append = (tag: string, attrs: Record<string, string | number>, text = '') => {
      const n = svgNode(tag, attrs, text);
      svg.append(n);
      return n;
    };
    const slots = dates || rows.map((r) => r.time);
    const minuteOffset = (s: string) => {
      const [h, m] = s.split(':').map(Number);
      return h * 60 + m - (h >= 13 ? 90 : 0) - 570;
    };
    const auctionTimes = [...new Set(rows.filter(isAuction).map((r) => r.offset!))].sort(
      (a, b) => a - b,
    );
    const auctionEnd = Math.max(33900, ...auctionTimes);
    const auctionSpan = auctionEnd - 33300;
    const lastAuction = rows.filter(isAuction).find((r) => r.offset === auctionEnd);
    const auctionEndLabel = lastAuction?.time || '09:25';
    const spacing = Math.min(6, ...auctionTimes.slice(1).map((t, i) => t - auctionTimes[i]));
    const auctionWidth = (plotWidth * (joined ? split : 1) * spacing) / auctionSpan;
    const auctionX = (r: Bar) =>
      left +
      auctionWidth / 2 +
      ((r.offset! - 33300) / auctionSpan) * (plotWidth * (joined ? split : 1) - auctionWidth);
    const coord = (r: Bar) =>
      joined
        ? isAuction(r)
          ? (split * (r.offset! - 33300)) / auctionSpan
          : split + ((1 - split) * (minuteOffset(r.time) - 0.5)) / 240
        : kind === 'auction'
          ? (r.offset! - 33300) / auctionSpan
          : kind === 'minute'
            ? (minuteOffset(r.time) - 0.5) / 240
            : (slots.indexOf(r.time) + 0.5) / slots.length;
    const x = (r: Bar) => (isAuction(r) ? auctionX(r) : left + coord(r) * plotWidth);
    const value = (r: Bar) => (isAuction(r) ? r.price : r.close);
    const values = rows
      .flatMap((r) => (kind === 'daily' ? [r.high, r.low] : [value(r)]))
      .filter((v): v is number => v != null && Number.isFinite(v));
    if (!values.length) {
      host.replaceChildren(node('div', '没有有效价格数据', 'market-empty'));
      return;
    }
    const shared = scale?.values.length ? scale.values : values;
    let lo = Math.min(...shared),
      hi = Math.max(...shared);
    const padding = Math.max((hi - lo) * 0.08, Math.abs(hi) * 0.001, 0.001);
    if (scale?.limits) {
      [lo, hi] = scale.limits;
    } else {
      lo -= padding;
      hi += padding;
    }
    const reference = scale?.reference;
    const percent = (v: number) => {
      const p = Math.round((v / reference! - 1) * 10000) / 100;
      return (p > 0 ? '+' : '') + p.toFixed(2) + '%';
    };
    const y = (v: number) => priceBottom - ((v - lo) / (hi - lo)) * (priceBottom - priceTop);
    // A common scale based on the largest combined volume prevents the opposing bars from overlapping.
    const maxVol = Math.max(
      1,
      ...rows
        .filter((r) => !joined || isAuction(r))
        .map((r) => (r.volume || 0) + (isAuction(r) ? r.unmatched || 0 : 0)),
    );
    const minuteMax = Math.max(1, ...rows.filter((r) => !isAuction(r)).map((r) => r.volume || 0));
    const vy = (v: number, r: Bar) =>
      bottom - (v / (joined && !isAuction(r) ? minuteMax : maxVol)) * (bottom - volumeTop);
    if (joined) {
      append('rect', {
        x: left,
        y: top,
        width: plotWidth * split,
        height: bottom - top,
        fill: '#f4f6f9',
      });
      append('line', {
        'data-session-boundary': 'true',
        x1: boundary,
        x2: boundary,
        y1: top,
        y2: bottom,
        stroke: '#bac7d9',
      });
      if (!rows.some(isAuction))
        append(
          'text',
          { x: left + 10, y: top + 24, fill: '#6c809e', 'font-size': 12 },
          '暂无竞价数据',
        );
      if (!rows.some((r) => !isAuction(r)))
        append(
          'text',
          { x: boundary + 10, y: top + 24, fill: '#6c809e', 'font-size': 12 },
          '暂无分钟数据',
        );
    }
    for (let i = 0; i < 5; i++) {
      const v = lo + ((hi - lo) * i) / 4,
        py = y(v);
      append('line', { x1: left, x2: width - right, y1: py, y2: py, stroke: '#dce4ef' });
      append(
        'text',
        {
          'data-axis': 'price',
          x: left - 8,
          y: py + 4,
          'text-anchor': 'end',
          fill: '#6c809e',
          'font-size': 11,
        },
        priceDisplay(v),
      );
    }
    if (reference) {
      append(
        'text',
        { x: width - right + 8, y: priceTop - 10, fill: '#6c809e', 'font-size': 11 },
        '涨跌幅',
      );
      for (let i = 0; i < 5; i++) {
        const v = lo + ((hi - lo) * i) / 4;
        append(
          'text',
          {
            'data-axis': 'percent',
            x: width - right + 8,
            y: y(v) + 4,
            fill: v > reference ? '#d64d58' : v < reference ? '#26957e' : '#6c809e',
            'font-size': 11,
          },
          percent(v),
        );
      }
      append('line', {
        'data-reference': reference,
        x1: left,
        x2: width - right,
        y1: y(reference),
        y2: y(reference),
        stroke: '#9baac0',
        'stroke-dasharray': '4 4',
      });
    }
    append('text', { x: left, y: priceTop - 10, fill: '#6c809e', 'font-size': 11 }, '价格 / 元');
    if (auction || joined)
      append('line', {
        'data-baseline': 'unmatched',
        x1: left,
        x2: joined ? boundary : width - right,
        y1: volumeTop,
        y2: volumeTop,
        stroke: '#dce4ef',
      });
    append(
      'text',
      { x: left, y: volumeTop - 8, fill: '#6c809e', 'font-size': 11 },
      joined
        ? width < 850
          ? '竞价量 ↑ / 未匹配 ↓'
          : '匹配 ↑（蓝） / 未匹配 ↓（买红卖绿）· 手'
        : auction
          ? '匹配量 ↑（蓝） / 未匹配量 ↓（买红卖绿）· 手'
          : '成交量 / 手',
    );
    append('line', { x1: left, x2: width - right, y1: bottom, y2: bottom, stroke: '#dce4ef' });
    append(
      'text',
      { x: left - 8, y: volumeTop + 10, 'text-anchor': 'end', fill: '#6c809e', 'font-size': 10 },
      display(maxVol),
    );
    if (joined)
      append(
        'text',
        { x: boundary + 8, y: volumeTop - 8, fill: '#6c809e', 'font-size': 11 },
        '分钟成交量 / 手 · 上限 ' + display(minuteMax),
      );
    const barWidth = Math.max(
      1,
      Math.min(
        12,
        (plotWidth / (kind === 'daily' ? slots.length : kind === 'minute' ? 240 : rows.length)) *
          0.6,
      ),
    );
    if (kind === 'daily') {
      const selected = rows.find((r) => r.time === day);
      if (selected) {
        append('rect', {
          x: x(selected) - barWidth,
          y: top,
          width: barWidth * 2,
          height: bottom - top,
          fill: '#e8efff',
        });
        append(
          'text',
          {
            x: x(selected),
            y: top + 12,
            'text-anchor': 'middle',
            fill: '#3565d9',
            'font-size': 11,
          },
          '所选日',
        );
      }
      for (const r of rows)
        if (r.open != null && r.close != null && r.high != null && r.low != null) {
          const color = r.close >= r.open ? '#e05761' : '#26957e';
          append('line', { x1: x(r), x2: x(r), y1: y(r.high), y2: y(r.low), stroke: color });
          append('rect', {
            x: x(r) - barWidth / 2,
            y: Math.min(y(r.open), y(r.close)),
            width: barWidth,
            height: Math.max(1, Math.abs(y(r.open) - y(r.close))),
            fill: color,
          });
        }
    } else {
      let path = '',
        last: Bar | undefined;
      for (const r of rows) {
        const v = value(r);
        if (v == null) {
          last = undefined;
          continue;
        }
        const minute = kind === 'minute' || (joined && !isAuction(r));
        const transition = joined && last && isAuction(last) && !isAuction(r);
        const gap =
          minute && last && !isAuction(last) && minuteOffset(r.time) - minuteOffset(last.time) > 1;
        if (transition && minuteOffset(r.time) === 1 && r.open != null) {
          path += (last!.offset! >= 33870 ? 'L' : 'M') + boundary + ',' + y(r.open);
        }
        path +=
          (last && !gap && (!transition || minuteOffset(r.time) === 1) ? 'L' : 'M') +
          x(r) +
          ',' +
          y(v);
        last = r;
      }
      append('path', {
        'clip-path': `url(#${clipId})`,
        d: path,
        fill: 'none',
        stroke: '#507aaf',
        'stroke-width': 1.2,
      });
      if (auction || joined) {
        for (const r of rows)
          if (isAuction(r) && r.price != null)
            append('circle', {
              'clip-path': `url(#${clipId})`,
              cx: x(r),
              cy: y(r.price),
              r: 2,
              fill: '#507aaf',
            });
        append('line', {
          x1: left + (plotWidth * (joined ? split : 1) * 300) / auctionSpan,
          x2: left + (plotWidth * (joined ? split : 1) * 300) / auctionSpan,
          y1: top,
          y2: bottom,
          stroke: '#adbcd1',
          'stroke-dasharray': '4 4',
        });
      }
    }
    if (joined) {
      let averagePath = '',
        connected = false;
      for (const r of rows.filter((r) => !isAuction(r))) {
        if (r.average_price == null) {
          connected = false;
          continue;
        }
        averagePath += (connected ? 'L' : 'M') + x(r) + ',' + y(r.average_price);
        connected = true;
      }
      append('path', {
        'data-series': 'average',
        'clip-path': `url(#${clipId})`,
        d: averagePath,
        fill: 'none',
        stroke: '#ce9b27',
        'stroke-width': 1.3,
      });
      append(
        'text',
        { x: boundary + 8, y: priceTop - 10, fill: '#b48519', 'font-size': 11 },
        '均价',
      );
    }
    for (const r of rows) {
      const a = isAuction(r),
        color = a ? '#87a2c5' : (r.close || 0) >= (r.open || 0) ? '#df858b' : '#69ac9b';
      const w = joined && !a ? (plotWidth * (1 - split)) / 240 : barWidth;
      const [bx, ex] = a
        ? [x(r) - auctionWidth / 2, x(r) + auctionWidth / 2]
        : [x(r) - w / 2, x(r) + w / 2];
      if (r.volume != null)
        append('rect', {
          'data-series': 'volume',
          'data-session': a ? 'auction' : 'minute',
          x: bx,
          y: vy(r.volume, r),
          width: ex - bx,
          height: Math.max(0, bottom - vy(r.volume, r)),
          fill: color,
        });
      if (a && r.unmatched != null)
        append('rect', {
          'data-series': 'unmatched',
          x: bx,
          y: volumeTop,
          width: ex - bx,
          height: Math.max(0, (r.unmatched / maxVol) * volumeHeight),
          fill: r.side?.includes('买') ? '#df535b' : r.side?.includes('卖') ? '#26957e' : '#8c94a3',
        });
    }
    const labels =
      kind === 'auction'
        ? Array.from({ length: 5 }, (_, i) => {
            const seconds = 33300 + (auctionSpan * i) / 4;
            return [
              Math.floor(seconds / 3600),
              Math.floor(seconds / 60) % 60,
              Math.floor(seconds) % 60,
            ]
              .map((v) => String(v).padStart(2, '0'))
              .join(':');
          })
        : kind === 'minute'
          ? ['09:30', '10:30', '11:30 / 13:00', '14:00', '15:00']
          : Array.from({ length: 5 }, (_, i) => slots[Math.round(((slots.length - 1) * i) / 4)]);
    if (joined) {
      const ticks: Array<[number, string]> = [
        [0, '09:15'],
        [split, auctionEndLabel + ' / 09:30'],
        [split + (1 - split) / 2, '11:30 / 13:00'],
        [1, '15:00'],
      ];
      if (width >= 850) ticks.splice(1, 0, [(split * 300) / auctionSpan, '09:20']);
      ticks.forEach(([fraction, label]) =>
        append(
          'text',
          {
            x: left + plotWidth * fraction,
            y: height - 8,
            'text-anchor': fraction === 0 ? 'start' : fraction === 1 ? 'end' : 'middle',
            fill: '#6c809e',
            'font-size': 11,
          },
          label,
        ),
      );
    } else
      labels.forEach((label, i) =>
        append(
          'text',
          {
            x: left + (plotWidth * i) / 4,
            y: height - 8,
            'text-anchor': i === 0 ? 'start' : i === 4 ? 'end' : 'middle',
            fill: '#6c809e',
            'font-size': 11,
          },
          label,
        ),
      );
    const cursor = append('line', {
      x1: left,
      x2: left,
      y1: top,
      y2: bottom,
      stroke: '#899ab3',
      'stroke-dasharray': '3 3',
      visibility: 'hidden',
    });
    svg.addEventListener('pointermove', (event) => {
      const e = event as PointerEvent,
        rect = svg.getBoundingClientRect(),
        px = ((e.clientX - rect.left) / rect.width) * width;
      let r = rows[0];
      for (const candidate of rows)
        if (Math.abs(x(candidate) - px) < Math.abs(x(r) - px)) r = candidate;
      cursor.setAttribute('x1', String(x(r)));
      cursor.setAttribute('x2', String(x(r)));
      cursor.setAttribute('visibility', 'visible');
      const fields = isAuction(r)
        ? [
            ['匹配价', priceDisplay(r.price) + ' 元'],
            ['匹配量', display(r.volume) + ' 手'],
            ['匹配金额', display(r.amount) + ' 元'],
            ['未匹配量', display(r.unmatched) + ' 手'],
            ['方向', r.side || '未知'],
          ]
        : [
            ['开 / 高', priceDisplay(r.open) + ' / ' + priceDisplay(r.high)],
            ['低 / 收', priceDisplay(r.low) + ' / ' + priceDisplay(r.close)],
            ['成交量', display(r.volume) + ' 手'],
          ];
      if (!isAuction(r) && kind !== 'daily')
        fields.push(['累计均价', priceDisplay(r.average_price) + ' 元']);
      const current = value(r);
      if (reference && current != null) fields.unshift(['涨跌幅', percent(current)]);
      tip.replaceChildren(
        node('strong', r.time),
        ...fields.map(([k, v]) => node('div', k + '：' + v)),
      );
      tip.hidden = false;
      tip.style.left =
        Math.max(0, Math.min(e.clientX - rect.left + 14, host.clientWidth - tip.offsetWidth - 4)) +
        'px';
      tip.style.top =
        Math.max(0, Math.min(e.clientY - rect.top + 12, host.clientHeight - tip.offsetHeight - 4)) +
        'px';
    });
    svg.addEventListener('pointerleave', () => {
      tip.hidden = true;
      cursor.setAttribute('visibility', 'hidden');
    });
  }
  render();
  return () => observer.disconnect();
}
