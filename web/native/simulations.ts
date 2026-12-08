type Row = Record<string, any>;
const $ = (id: string) => document.getElementById(id)!;
const node = <K extends keyof HTMLElementTagNameMap>(tag: K, text = '') => {
  const el = document.createElement(tag);
  el.textContent = text;
  return el;
};
let offset = 0,
  total = 0,
  version = 0,
  timer: ReturnType<typeof setTimeout> | undefined;
async function api(path: string, method = 'GET') {
  const response = await fetch(path, { method });
  const result = await response.json();
  if (!response.ok) throw Error(result.detail || '请求失败');
  return result;
}
function state(job: Row) {
  if (['running', 'starting', 'cancelling'].includes(job.status)) return '运行中';
  if (job.data_readiness?.state === 'waiting_data') return '等待数据';
  if (job.data_readiness?.state === 'check_failed') return '数据检查失败';
  return (
    (
      {
        completed: '等待运行',
        failed: '运行失败',
        cancelled: '已取消',
        interrupted: '已中断',
      } as Row
    )[job.status] || job.status
  );
}
function spark(box: HTMLElement, rows: Row[]) {
  box.replaceChildren();
  if (!rows.length) {
    box.append(node('small', '暂无收益数据'));
    return;
  }
  const canvas = node('canvas'),
    recent = rows.slice(-31),
    w = 220,
    h = 58;
  canvas.width = w * devicePixelRatio;
  canvas.height = h * devicePixelRatio;
  canvas.style.width = w + 'px';
  canvas.style.height = h + 'px';
  const c = canvas.getContext('2d')!;
  c.scale(devicePixelRatio, devicePixelRatio);
  const curves = ['strategy_return', 'benchmark_return'].map((key) =>
    recent.map((r) => (r[key] == null ? null : Number(r[key]))),
  );
  const values = curves.flat().filter((v): v is number => v !== null && Number.isFinite(v)),
    lo = Math.min(0, ...values),
    hi = Math.max(0, ...values),
    span = hi - lo || 0.01;
  c.strokeStyle = '#dce3ed';
  c.beginPath();
  const zero = h - 4 - ((0 - lo) / span) * (h - 8);
  c.moveTo(3, zero);
  c.lineTo(w - 3, zero);
  c.stroke();
  const legend = node('div');
  legend.className = 'simulation-sparkline-legend';
  curves.forEach((values, k) => {
    c.strokeStyle = k ? '#789abd' : '#e36970';
    c.lineWidth = 1;
    c.beginPath();
    let started = false;
    values.forEach((v, i) => {
      if (v === null) {
        started = false;
        return;
      }
      const x = 3 + (i / Math.max(1, values.length - 1)) * (w - 6),
        y = h - 4 - ((v - lo) / span) * (h - 8);
      started ? c.lineTo(x, y) : c.moveTo(x, y);
      started = true;
    });
    c.stroke();
    const v = values.at(-1),
      label = node(
        'span',
        `${k ? '基准' : '策略'} ${v == null ? '—' : (v * 100).toFixed(2) + '%'}`,
      );
    label.className = k ? 'benchmark' : 'strategy';
    legend.append(label);
  });
  canvas.setAttribute('role', 'img');
  canvas.setAttribute('aria-label', `近30个交易日收益，${legend.textContent}`);
  box.append(canvas, legend);
}
function removeButton(job: Row) {
  const remove = node('button');
  remove.className = 'row-delete';
  remove.title = '删除模拟盘';
  remove.setAttribute('aria-label', '删除 ' + (job.name || '模拟盘'));
  remove.innerHTML =
    '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7h16M9 7V4h6v3M6 7l1 14h10l1-14M10 10v8M14 10v8"/></svg>';
  remove.onclick = () => {
    const d = node('dialog');
    d.className = 'simulation-dialog';
    d.append(
      node('h3', '删除 ' + (job.name || '模拟盘')),
      node('p', '将删除此模拟盘及其结果。原始回测和策略保留。'),
    );
    const actions = node('div');
    actions.className = 'toolbar';
    const cancel = node('button', '取消'),
      ok = node('button', '删除');
    ok.className = 'danger';
    cancel.onclick = () => d.remove();
    d.oncancel = () => d.remove();
    ok.onclick = async () => {
      ok.disabled = true;
      try {
        await api('/api/native/simulations/' + job.id, 'DELETE');
        d.remove();
        await refresh();
      } catch (e) {
        d.append(node('p', String(e)));
        ok.disabled = false;
      }
    };
    actions.append(cancel, ok);
    d.append(actions);
    document.body.append(d);
    d.showModal();
  };
  return remove;
}
async function refresh() {
  if (timer) clearTimeout(timer);
  const current = ++version;
  try {
    const result = await api('/api/native/simulations?limit=20&offset=' + offset);
    if (current !== version) return;
    total = result.total;
    $('notice').hidden = true;
    $('count').textContent = total + ' 个模拟盘';
    $('page').textContent =
      `第 ${Math.floor(offset / 20) + 1} / ${Math.max(1, Math.ceil(total / 20))} 页`;
    $('pagination').hidden = total <= 20;
    ($('previous') as HTMLButtonElement).disabled = offset === 0;
    ($('next') as HTMLButtonElement).disabled = offset + 20 >= total;
    const table = node('table');
    table.className = 'simulation-table';
    const cols = node('colgroup');
    for (const width of ['22%', '18%', '250px', '9%', '10%', '10%', '10%', '50px']) {
      const col = node('col');
      col.style.width = width;
      cols.append(col);
    }
    table.append(cols);
    const head = node('thead'),
      headRow = node('tr');
    for (const text of [
      '模拟盘',
      '来源策略',
      '近30个交易日收益 · 策略 / 基准',
      '启动方式',
      '运行方式',
      '数据截止',
      '状态',
      '',
    ])
      headRow.append(node('th', text));
    head.append(headRow);
    table.append(head);
    const body = node('tbody'),
      pending: {
        job: Row;
        box: HTMLElement;
        date: HTMLElement;
        source: HTMLAnchorElement;
      }[] = [];
    for (const job of result.items) {
      const row = node('tr'),
        name = node('td'),
        link = node('a', job.name || job.program);
      link.href = '/simulations/' + job.id;
      name.append(link);
      if (job.created_at)
        name.append(
          node(
            'small',
            '创建于 ' +
              new Date(job.created_at * 1000).toLocaleString('zh-CN', {
                hour12: false,
              }),
          ),
        );
      const sourceCell = node('td'),
        source = node('a', '来源回测');
      source.href = '/runs/' + job.source_run;
      sourceCell.append(source);
      const chart = node('td'),
        box = node('div');
      box.className = 'simulation-sparkline';
      box.append(node('small', '加载收益…'));
      chart.append(box);
      const day = node('td', '—'),
        status = node('td', state(job));
      status.className = 'simulation-state ' + job.status;
      const ops = node('td');
      ops.append(removeButton(job));
      row.append(
        name,
        sourceCell,
        chart,
        node('td', job.start_mode === 'fresh' ? '空仓启动' : '接续回测'),
        node('td', job.run_mode === 'automatic' ? '自动 · ' + job.run_time : '手工运行'),
        day,
        status,
        ops,
      );
      body.append(row);
      pending.push({ job, box, date: day, source });
    }
    table.append(body);
    $('accounts').replaceChildren(table);
    if (!result.items.length) {
      const empty = node('div');
      empty.className = 'simulation-empty';
      empty.append(
        node('strong', '暂无模拟盘'),
        node('p', '请先进入一份已完成的回测报告创建模拟盘。'),
      );
      $('accounts').append(empty);
    }
    for (let i = 0; i < pending.length; i += 4)
      await Promise.all(
        pending.slice(i, i + 4).map(async (item) => {
          const report = api('/api/native/runs/' + item.job.id + '/report')
            .then((data) => {
              if (current !== version) return;
              item.date.textContent = data.progress?.last_completed_date || '尚未开始';
              spark(item.box, data.summary?.sparkline || []);
            })
            .catch(() => {
              item.box.replaceChildren(node('small', '暂时无法读取曲线'));
            });
          const source = api('/api/native/runs/' + item.job.source_run)
            .then((data) => {
              if (current !== version) return;
              item.source.textContent =
                data.report_metadata?.name || data.job?.report_metadata?.name || '来源回测';
            })
            .catch(() => {
              item.source.replaceWith(node('span', '来源回测已删除'));
            });
          await Promise.all([report, source]);
        }),
      );
  } catch (e) {
    $('notice').textContent = String(e);
    $('notice').hidden = false;
  } finally {
    if (current === version)
      timer = setTimeout(
        () => {
          void refresh();
        },
        document.hidden ? 15000 : 10000,
      );
  }
}
$('refresh').onclick = () => {
  void refresh();
};
$('previous').onclick = () => {
  offset = Math.max(0, offset - 20);
  void refresh();
};
$('next').onclick = () => {
  offset += 20;
  void refresh();
};
void refresh();
