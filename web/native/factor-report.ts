import { openMarket } from './shared/market-view';
import { FactorDetection } from './factor-detection';
import { snapshotButton } from './snapshot';
type Row = Record<string, any>;
const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const el = (tag: string, text = '') => {
  const e = document.createElement(tag);
  e.textContent = text;
  return e;
};
const id = location.pathname.split('/')[2],
  base = '/api/native/factor-runs/' + id,
  task = '/api/native/runs/' + id;
const detection = new FactorDetection($('detection'), id);
let detectionVisible = false;
let payload: Row | undefined,
  slice: Row | undefined,
  page = 1,
  generation = 0,
  controller: AbortController | undefined,
  timer: ReturnType<typeof setTimeout> | undefined,
  channel = 'process';
const fmt = (v: unknown) =>
  v == null ? '—' : Number(v).toLocaleString('zh-CN', { maximumFractionDigits: 6 });
const local = (v: string) =>
  new Date(v).toLocaleString('zh-CN', {
    timeZone: 'Asia/Shanghai',
    hour12: false,
  });
async function api(path: string, method = 'GET', signal?: AbortSignal) {
  const r = await fetch(path, {
    method,
    signal,
    headers: { 'Content-Type': 'application/json' },
    ...(method === 'POST' ? { body: '{}' } : {}),
  });
  const body = await r.json();
  if (!r.ok) throw Error(body.detail || '请求失败');
  return body;
}
function fail(e: unknown) {
  if ((e as Error).name === 'AbortError') return;
  $('notice').textContent = (e as Error).message;
  $('notice').hidden = false;
}
function renderLog(root: HTMLElement, text: string, level: 'info' | 'warning') {
  root.replaceChildren();
  root.classList.add('log-stream');
  for (const line of text.split(/\r?\n/)) {
    const item = el('div');
    item.className = 'log-entry ' + level;
    const badge = el('span', level === 'warning' ? '警告' : '信息');
    badge.className = 'log-level';
    item.append(badge, el('span', line || ' '));
    root.append(item);
  }
}
const act = (f: () => Promise<void>) => () => void f().catch(fail);
snapshotButton($('snapshot'), task);
function metrics(root: HTMLElement, items: [string, unknown][]) {
  root.replaceChildren();
  for (const [label, value] of items) {
    const cell = el('span');
    cell.append(el('small', label + ' '), el('strong', String(value)));
    root.append(cell);
  }
}
async function logs() {
  const out = await api(task + '/log?channel=' + channel);
  const root = $('log');
  const bottom = root.scrollHeight - root.scrollTop - root.clientHeight < 30;
  renderLog(root, out.text, channel === 'warning' ? 'warning' : 'info');
  if (bottom) root.scrollTop = root.scrollHeight;
}
async function refresh() {
  payload = await api(base);
  const job = payload!.job,
    progress = payload!.progress || {},
    done = job.status === 'completed',
    active = ['starting', 'running', 'cancelling'].includes(job.status);
  $('back').setAttribute('href', '/factors/' + job.program);
  $('record').textContent = job.record_number || id.slice(0, 8);
  $('cancel').hidden = !active;
  $('export').hidden = !done;
  $('export').setAttribute('href', base + '/export.parquet');
  $('analysis').hidden = !done || detectionVisible;
  $<HTMLButtonElement>('detection-tab').disabled = !done;
  $('waiting').hidden = done;
  $('state').textContent = active
    ? '正在计算因子'
    : { failed: '计算失败', cancelled: '已取消', interrupted: '计算已中断' }[
        job.status as string
      ] || job.status;
  $('stage').textContent = progress.message || progress.error || job.error || '准备计算';
  const bar = $<HTMLProgressElement>('progress');
  if (Number(progress.total) > 0) {
    bar.max = Number(progress.total);
    bar.value = Number(progress.completed) || 0;
  } else bar.removeAttribute('value');
  bar.hidden = !active;
  $('count').textContent = progress.total
    ? `${fmt(progress.completed)} / ${fmt(progress.total)} · 已输出 ${fmt(progress.rows)} 条`
    : `已输出 ${fmt(progress.rows || 0)} 条`;
  $('elapsed').textContent =
    `耗时 ${Math.max(0, Math.round((job.finished_at || Date.now() / 1000) - job.created_at))} 秒`;
  if (done) {
    const s = payload!.summary;
    metrics($('summary'), [
      ['记录数', fmt(s.rows)],
      ['证券数', fmt(s.symbols)],
      ['观测天数', fmt(s.days)],
      ['有效值占比', (s.valid_ratio * 100).toFixed(2) + '%'],
      ['缺失记录', fmt(s.missing)],
      ['日期范围', s.start + ' — ' + s.end],
    ]);
    const dates = [...new Set<string>(payload!.observations.map((x: Row) => x.day))];
    const select = $<HTMLSelectElement>('date');
    select.replaceChildren(...dates.map((day) => new Option(day, day)));
    select.value = dates.at(-1) || '';
    await selectDate();
  } else await logs();
  if (timer) clearTimeout(timer);
  if (active) timer = setTimeout(() => void refresh().catch(fail), document.hidden ? 4000 : 1000);
}
async function selectDate() {
  page = 1;
  const day = $<HTMLSelectElement>('date').value;
  const obs: Row[] = payload?.observations.filter((o: Row) => o.day === day) || [];
  const sel = $<HTMLSelectElement>('observation');
  sel.replaceChildren(...obs.map((o) => new Option(local(o.as_of).split(' ').at(-1), o.as_of)));
  sel.value = obs.at(-1)?.as_of || '';
  sel.hidden = obs.length < 2;
  const d = $<HTMLSelectElement>('date');
  $<HTMLButtonElement>('previous-date').disabled = d.selectedIndex <= 0;
  $<HTMLButtonElement>('next-date').disabled = d.selectedIndex >= d.options.length - 1;
  await loadSlice();
}
async function loadSlice() {
  controller?.abort();
  controller = new AbortController();
  const current = ++generation;
  const q = new URLSearchParams({
    as_of: $<HTMLSelectElement>('observation').value,
    page: String(page),
    page_size: '30',
    search: $<HTMLInputElement>('search').value,
    ascending: String($<HTMLSelectElement>('sort').value === 'asc'),
  });
  const result = await api(base + '/section?' + q, 'GET', controller.signal);
  if (current !== generation) return;
  slice = result;
  const s = result.stats;
  metrics($('slice-stats'), [
    ['有效 / 总数', fmt(s.valid) + ' / ' + fmt(s.total)],
    ['缺失', fmt(s.missing)],
  ]);
  const table = el('table');
  for (const [label, v] of [
    ['均值', s.mean],
    ['中位数', s.median],
    ['P10', s.p10],
    ['P90', s.p90],
  ]) {
    const tr = el('tr');
    tr.append(el('td', label as string), el('td', fmt(v)));
    table.append(tr);
  }
  $('statistics').replaceChildren(table);
  const rows = el('table'),
    head = el('tr');
  for (const label of ['排名', '代码 / 名称', '因子值', '分位组', '观测时间', '可用时间'])
    head.append(el('th', label));
  rows.append(head);
  for (const r of result.items) {
    const tr = el('tr');
    for (const value of [
      fmt(r.rank),
      r.symbol + ' ' + r.name,
      fmt(r.value),
      r.group ? 'G' + r.group : '—',
      local(r.as_of),
      local(r.available_at),
    ])
      tr.append(el('td', value));
    const link = el('button', r.symbol + ' ' + r.name);
    link.className = 'stock-link';
    link.onclick = () =>
      openMarket(
        id,
        r.symbol,
        r.name,
        $<HTMLSelectElement>('date').value,
        '/api/native/factor-runs/',
      );
    tr.children[1].replaceChildren(link);
    rows.append(tr);
  }
  $('rows').replaceChildren(rows);
  const pages = Math.max(1, Math.ceil(result.total / 30));
  $('pages').textContent = `第 ${page} / ${pages} 页 · ${fmt(result.total)} 条`;
  $<HTMLInputElement>('page').value = String(page);
  $<HTMLButtonElement>('previous').disabled = page === 1;
  $<HTMLButtonElement>('next').disabled = page >= pages;
  draw();
}
function draw() {
  const canvas = $<HTMLCanvasElement>('distribution'),
    w = canvas.clientWidth,
    h = canvas.clientHeight,
    dpr = devicePixelRatio || 1;
  canvas.width = w * dpr;
  canvas.height = h * dpr;
  const c = canvas.getContext('2d')!;
  c.scale(dpr, dpr);
  const bins: Row[] = slice?.histogram || [],
    left = 62,
    right = w - 18,
    top = 20,
    bottom = h - 28,
    max = Math.max(1, ...bins.map((b) => b.count));
  c.font = '12px sans-serif';
  for (let i = 0; i <= 4; i++) {
    const y = bottom - ((bottom - top) * i) / 4;
    c.strokeStyle = '#dce4ef';
    c.beginPath();
    c.moveTo(left, y);
    c.lineTo(right, y);
    c.stroke();
    c.fillStyle = '#6f819e';
    c.textAlign = 'right';
    c.fillText(fmt((max * i) / 4), left - 7, y + 4);
  }
  const step = (right - left) / Math.max(1, bins.length);
  c.fillStyle = '#7295c9';
  bins.forEach((b, i) => {
    const height = (b.count / max) * (bottom - top);
    c.fillRect(left + i * step + 1, bottom - height, Math.max(1, step - 2), height);
  });
  c.fillStyle = '#6f819e';
  c.textAlign = 'left';
  c.fillText(bins.length ? fmt(bins[0].low) : '没有有效值', left, h - 8);
  if (bins.length) {
    c.textAlign = 'right';
    c.fillText(fmt(bins.at(-1)!.high), right, h - 8);
  }
  canvas.onmousemove = (e) => {
    const i = Math.floor((e.offsetX - left) / step),
      b = bins[i],
      tip = $('tooltip');
    if (!b || e.offsetY < top || e.offsetY > bottom) {
      tip.hidden = true;
      return;
    }
    tip.textContent = `${fmt(b.low)} 至 ${fmt(b.high)}：${fmt(b.count)} 只`;
    tip.hidden = false;
    tip.style.left = Math.min(e.clientX + 12, innerWidth - 250) + 'px';
    tip.style.top = Math.min(e.clientY + 12, innerHeight - 70) + 'px';
  };
  canvas.onmouseleave = () => ($('tooltip').hidden = true);
}
$('date').onchange = act(selectDate);
$('observation').onchange = act(async () => {
  page = 1;
  await loadSlice();
});
for (const [id, delta] of [
  ['previous-date', -1],
  ['next-date', 1],
] as const)
  $(id).onclick = act(async () => {
    const d = $<HTMLSelectElement>('date');
    d.selectedIndex = Math.max(0, Math.min(d.options.length - 1, d.selectedIndex + delta));
    await selectDate();
  });
$('query').onclick = act(async () => {
  page = 1;
  await loadSlice();
});
$('sort').onchange = () => $('query').click();
$('search').onkeydown = (e) => {
  if (e.key === 'Enter') $('query').click();
};
for (const [id, delta] of [
  ['previous', -1],
  ['next', 1],
] as const)
  $(id).onclick = act(async () => {
    page = Math.max(1, page + delta);
    await loadSlice();
  });
$('jump').onclick = act(async () => {
  page = Math.min(
    Math.max(1, Math.ceil((slice?.total || 0) / 30)),
    Math.max(1, Math.trunc(Number($<HTMLInputElement>('page').value) || 1)),
  );
  await loadSlice();
});
$('cancel').onclick = act(async () => {
  await api(task + '/cancel', 'POST');
  await refresh();
});
for (const b of document.querySelectorAll<HTMLButtonElement>('[data-log]'))
  b.onclick = act(async () => {
    channel = b.dataset.log!;
    for (const x of document.querySelectorAll('[data-log]')) x.classList.toggle('primary', x === b);
    await logs();
  });
new ResizeObserver(draw).observe($('distribution'));
void refresh().catch(fail);

$('detection-tab').onclick = act(async () => {
  detectionVisible = true;
  $('analysis').hidden = true;
  $('analysis-tab').classList.remove('primary');
  $('detection-tab').classList.add('primary');
  await detection.show();
});
$('analysis-tab').onclick = () => {
  detectionVisible = false;
  detection.hide();
  $('analysis').hidden = payload?.job.status !== 'completed';
  $('analysis-tab').classList.add('primary');
  $('detection-tab').classList.remove('primary');
  draw();
};

document.addEventListener(
  'mousemove',
  () => {
    const tip = $('tooltip');
    if (tip.hidden) return;
    const rect = tip.getBoundingClientRect();
    if (rect.left < 8) tip.style.left = '8px';
    else if (rect.right > innerWidth - 8)
      tip.style.left = Math.max(8, innerWidth - rect.width - 8) + 'px';
    if (rect.top < 8) tip.style.top = '8px';
    else if (rect.bottom > innerHeight - 8)
      tip.style.top = Math.max(8, innerHeight - rect.height - 8) + 'px';
  },
  { passive: true },
);
