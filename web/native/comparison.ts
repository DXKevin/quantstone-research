import { reportName, experimentSummary, type Experiment } from './shared/experiment';
type Metric = Record<string, number | null>;
type Point = { date: string; return: number; excess_return: number; drawdown: number };
type Series = { experiment?: Experiment; id: string; name: string; created_at: number; metrics: Metric; curve: Point[] };
type Comparison = {
  start: string;
  end: string;
  trading_days: number;
  benchmark: string;
  dates: string[];
  benchmark_curve: { date: string; return: number }[];
  series: Series[];
};
type Job = {
  experiment?: Experiment;
  id: string;
  status: string;
  kind: string;
  created_at: number;
  parameters: { start: string; end: string };
  artifact?: { project?: { name?: string } };
};
const el = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const node = (tag: string, text: string) => {
  const n = document.createElement(tag);
  n.textContent = text;
  return n;
};
const selected = new Set(new URLSearchParams(location.search).getAll('run'));
const hidden = new Set<string>();
let jobs: Job[] = [],
  result: Comparison | null = null,
  generation = 0,
  hover = -1;
const palette = ['#315ed0', '#d45c57', '#16917c', '#9360bf', '#c58a2d', '#467e99'];
const color = (i: number) => palette[i % palette.length];
const fmt = (n: number | null | undefined, percent = true) =>
  n == null ? '—' : percent ? (n * 100).toFixed(2) + '%' : n.toFixed(2);
async function api<T>(path: string, body?: unknown): Promise<T> {
  const r = await fetch(
    path,
    body === undefined
      ? {}
      : {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(body),
        },
  );
  const data = await r.json();
  if (!r.ok) throw Error(data.error || data.detail || `请求失败 (${r.status})`);
  return data;
}
function message(text: string, error = false) {
  el('message').textContent = text;
  el('message').hidden = !text;
  el('message').classList.toggle('error', error);
}
function changed() {
  generation++;
  result = null;
  el('result').hidden = true;
  el('comparison-tooltip').hidden = true;
  el<HTMLButtonElement>('compare').disabled = selected.size < 2;
  el('selected-count').textContent = `已选 ${selected.size} 份`;
  message('选择至少两份报告和统一基准，点击“开始对比”。');
}
function choices() {
  const query = el<HTMLInputElement>('search').value.toLowerCase();
  const root = el('reports');
  root.replaceChildren();
  for (const j of jobs) {
    const name = reportName(j);
    if (![name, j.id, j.parameters.start, j.parameters.end].join(' ').toLowerCase().includes(query))
      continue;
    const label = node('label', '');
    label.className = 'report-choice';
    const input = document.createElement('input');
    input.type = 'checkbox';
    input.checked = selected.has(j.id);
    input.setAttribute('aria-label', `${name} ${j.id.slice(0, 8)}`);
    input.onchange = () => {
      if (input.checked) selected.add(j.id);
      else selected.delete(j.id);
      changed();
    };
    const text = node('span', '');
    text.append(
      node('strong', name),
      node('small', experimentSummary(j.experiment)),
      node('small', j.experiment?.notes || ''),
      node('small', `${j.parameters.start} — ${j.parameters.end}`),
      node(
        'small',
        `${j.id.slice(0, 8)} · ${new Date(j.created_at * 1000).toLocaleString('zh-CN')}`,
      ),
    );
    label.append(input, text);
    root.append(label);
  }
  if (!root.children.length) root.append(node('p', '没有匹配的已完成报告'));
}
function render() {
  if (!result) return;
  el('result').hidden = false;
  message('');
  el('period').textContent =
    `${result.start} — ${result.end} · ${result.trading_days} 个交易日 · 基准 ${result.benchmark}`;
  const columns: [string, string, boolean][] = [
    ['累计收益', 'total_return', true],
    ['年化收益', 'annualized_return', true],
    ['最大回撤', 'max_drawdown', true],
    ['夏普', 'sharpe', false],
    ['波动率', 'annualized_volatility', true],
    ['Alpha', 'alpha', true],
    ['Beta', 'beta', false],
    ['信息比率', 'information_ratio', false],
  ];
  const table = node('table', ''),
    head = node('tr', '');
  head.append(node('th', '回测报告'));
  for (const [name] of columns) head.append(node('th', name));
  table.append(head);
  const legend = el('legend');
  legend.replaceChildren();
  result.series.forEach((s, i) => {
    const row = node('tr', ''),
      label = node('td', ''),
      a = node('a', s.name + ' · ' + s.id.slice(0, 8)) as HTMLAnchorElement;
    a.href = '/runs/' + s.id;
    a.style.color = color(i);
    label.append(a);
    const description = node('small', [experimentSummary(s.experiment), s.experiment?.notes].filter(Boolean).join(' · '));
    description.style.display = 'block';
    description.style.whiteSpace = 'normal';
    label.append(description);
    row.append(label);
    for (const [, key, percent] of columns) row.append(node('td', fmt(s.metrics[key], percent)));
    table.append(row);
    const button = node('button', s.name + ' · ' + s.id.slice(0, 8));
    button.style.color = color(i);
    button.setAttribute('aria-pressed', String(!hidden.has(s.id)));
    button.onclick = () => {
      if (hidden.has(s.id)) hidden.delete(s.id);
      else hidden.add(s.id);
      button.setAttribute('aria-pressed', String(!hidden.has(s.id)));
      draw();
    };
    legend.append(button);
  });
  el('metrics').replaceChildren(table);
  requestAnimationFrame(draw);
}
function chart(id: string, field: 'return' | 'excess_return' | 'drawdown') {
  if (!result) return;
  const canvas = el<HTMLCanvasElement>(id),
    w = canvas.clientWidth,
    h = canvas.clientHeight,
    dpr = devicePixelRatio || 1;
  canvas.width = w * dpr;
  canvas.height = h * dpr;
  const c = canvas.getContext('2d')!;
  c.scale(dpr, dpr);
  const lines = result.series
    .filter((s) => !hidden.has(s.id))
    .map((s) => ({
      name: s.name,
      color: color(result!.series.indexOf(s)),
      values: s.curve.map((p) => p[field]),
    }));
  if (field === 'return')
    lines.push({
      name: result.benchmark,
      color: '#7e8b9e',
      values: result.benchmark_curve.map((p) => p.return),
    });
  let low = 0,
    high = 0;
  for (const l of lines)
    for (const v of l.values) {
      low = Math.min(low, v);
      high = Math.max(high, v);
    }
  if (high === low) high = low + 0.01;
  const left = 76,
    right = w - 18,
    top = 12,
    bottom = h - 30;
  const x = (i: number) => left + (i / Math.max(1, result!.dates.length - 1)) * (right - left),
    y = (v: number) => bottom - ((v - low) / (high - low)) * (bottom - top);
  c.font = '11px sans-serif';
  c.lineWidth = 1;
  for (let i = 0; i <= 4; i++) {
    const v = low + ((high - low) * i) / 4,
      yy = y(v);
    c.strokeStyle = '#d9e2ef';
    c.beginPath();
    c.moveTo(left, yy);
    c.lineTo(right, yy);
    c.stroke();
    c.fillStyle = '#71829a';
    c.textAlign = 'right';
    c.fillText(fmt(v), left - 8, yy + 4);
  }
  const indices = new Set(
    Array.from({ length: 5 }, (_, i) => Math.round(((result!.dates.length - 1) * i) / 4)),
  );
  for (const i of indices) {
    c.strokeStyle = '#e1e7f0';
    c.beginPath();
    c.moveTo(x(i), top);
    c.lineTo(x(i), bottom);
    c.stroke();
    c.textAlign = i === 0 ? 'left' : i === result.dates.length - 1 ? 'right' : 'center';
    c.fillStyle = '#71829a';
    c.fillText(result.dates[i], x(i), h - 9);
  }
  for (const l of lines) {
    c.strokeStyle = l.color;
    c.lineWidth = 1.6;
    c.beginPath();
    l.values.forEach((v, i) => {
      if (i) c.lineTo(x(i), y(v));
      else c.moveTo(x(i), y(v));
    });
    c.stroke();
  }
  if (hover >= 0) {
    c.strokeStyle = '#6a7fa2';
    c.lineWidth = 1;
    c.setLineDash([3, 3]);
    c.beginPath();
    c.moveTo(x(hover), top);
    c.lineTo(x(hover), bottom);
    c.stroke();
    c.setLineDash([]);
  }
}
function draw() {
  chart('curve', el<HTMLSelectElement>('mode').value as 'return' | 'excess_return');
  chart('drawdown', 'drawdown');
}
for (const id of ['curve', 'drawdown']) {
  const canvas = el<HTMLCanvasElement>(id);
  new ResizeObserver(draw).observe(canvas);
  canvas.onmousemove = (e) => {
    if (!result) return;
    hover = Math.max(
      0,
      Math.min(
        result.dates.length - 1,
        Math.round(
          ((e.offsetX - 76) / Math.max(1, canvas.clientWidth - 94)) * (result.dates.length - 1),
        ),
      ),
    );
    draw();
    const field =
      id === 'drawdown'
        ? 'drawdown'
        : (el<HTMLSelectElement>('mode').value as 'return' | 'excess_return');
    const tip = el('comparison-tooltip');
    tip.replaceChildren(node('strong', result.dates[hover]));
    result.series.forEach((s, i) => {
      if (hidden.has(s.id)) return;
      const row = node('div', '');
      row.style.color = color(i);
      row.append(
        node('span', s.name + ' · ' + s.id.slice(0, 8)),
        node('strong', fmt(s.curve[hover][field])),
      );
      tip.append(row);
    });
    if (field === 'return') {
      const row = node('div', '');
      row.append(
        node('span', result.benchmark),
        node('strong', fmt(result.benchmark_curve[hover].return)),
      );
      tip.append(row);
    }
    tip.hidden = false;
    tip.style.left = Math.max(8, Math.min(e.clientX + 15, innerWidth - tip.offsetWidth - 8)) + 'px';
    tip.style.top =
      Math.max(8, Math.min(e.clientY + 15, innerHeight - tip.offsetHeight - 8)) + 'px';
  };
  canvas.onmouseleave = () => {
    hover = -1;
    el('comparison-tooltip').hidden = true;
    draw();
  };
}
el('mode').onchange = () => {
  el('chart-title').textContent = el<HTMLSelectElement>('mode').selectedOptions[0].text;
  draw();
};
el('search').oninput = choices;
el('benchmark').oninput = changed;
el('compare').onclick = async () => {
  const version = ++generation;
  result = null;
  el('result').hidden = true;
  message('正在读取报告与基准行情，计算共同区间指标…');
  el<HTMLButtonElement>('compare').disabled = true;
  try {
    const benchmark = el<HTMLInputElement>('benchmark').value.trim().toUpperCase();
    const data = await api<Comparison>('/api/native/comparison', {
      runs: [...selected],
      benchmark,
    });
    if (version !== generation) return;
    result = data;
    hidden.clear();
    hover = -1;
    const q = new URLSearchParams();
    for (const id of selected) q.append('run', id);
    q.set('benchmark', benchmark);
    history.replaceState(null, '', '/compare?' + q);
    render();
  } catch (e) {
    if (version === generation) message((e as Error).message, true);
  } finally {
    if (version === generation) el<HTMLButtonElement>('compare').disabled = selected.size < 2;
  }
};
(async () => {
  try {
    let offset = 0;
    while (true) {
      const data = await api<{ items: Job[]; total: number }>(
        '/api/native/runs?offset=' + offset + '&limit=100',
      );
      jobs.push(...data.items.filter((j) => j.status === 'completed' && j.kind === 'backtest'));
      offset += data.items.length;
      if (!data.items.length || offset >= data.total) break;
    }
    for (const id of selected) if (!jobs.some((j) => j.id === id)) selected.delete(id);
    el<HTMLInputElement>('benchmark').value =
      new URLSearchParams(location.search).get('benchmark') || '000300.SH';
    choices();
    changed();
  } catch (e) {
    el('reports').textContent = '报告列表加载失败';
    message((e as Error).message, true);
  }
})();
