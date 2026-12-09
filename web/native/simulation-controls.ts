type Row = Record<string, any>;
const el = <K extends keyof HTMLElementTagNameMap>(tag: K, text = '') => {
  const n = document.createElement(tag);
  n.textContent = text;
  return n;
};
async function api(path: string, body: unknown) {
  const response = await fetch(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  const value = await response.json();
  if (!response.ok) throw Error(value.detail || '操作失败');
  return value;
}
export function simulationControls(job: Row, refresh: () => Promise<void>) {
  let root = document.getElementById('simulation-controls');
  if (job.kind !== 'simulation') {
    if (
      document.getElementById('create-simulation') ||
      job.status !== 'completed' ||
      !job.resumable
    )
      return;
    const b = el('button', '创建模拟盘');
    b.id = 'create-simulation';
    document.getElementById('snapshot')!.before(b);
    b.onclick = () => {
      const dialog = document.createElement('dialog'),
        name = document.createElement('input');
      name.value = (job.report_metadata?.name || job.program) + ' · 模拟盘';
      const mode = document.createElement('select');
      for (const [value, label] of [
        ['continue', '保留回测历史'],
        ['fresh', '从最新已收盘交易日开始'],
      ]) {
        const option = document.createElement('option');
        option.value = value;
        option.textContent = label;
        mode.append(option);
      }
      const cancel = el('button', '取消'),
        create = el('button', '创建'),
        error = el('p');
      dialog.append(
        el('h3', '创建模拟盘'),
        name,
        mode,
        el('p', '接续模式保留历史并更新至最新；新起点模式使用初始资金空仓开始。'),
        error,
        cancel,
        create,
      );
      cancel.onclick = () => dialog.remove();
      create.onclick = async () => {
        create.disabled = true;
        try {
          const result = await api('/api/native/simulations', {
            source_run: job.id,
            name: name.value,
            fresh: mode.value === 'fresh',
          });
          location.assign('/simulations/' + result.id);
        } catch (e) {
          error.textContent = String(e);
          create.disabled = false;
        }
      };
      document.body.append(dialog);
      dialog.showModal();
    };
    return;
  }
  const back = document.getElementById('back') as HTMLAnchorElement;
  back.href = '/simulations';
  back.textContent = '‹ 模拟盘列表';
  if (!root) {
    root = el('div');
    root.id = 'simulation-controls';
    root.className = 'toolbar';
    const mode = document.createElement('select');
    mode.id = 'simulation-mode';
    for (const [v, t] of [
      ['manual', '手工运行'],
      ['automatic', '自动运行'],
    ]) {
      const option = document.createElement('option');
      option.value = v;
      option.textContent = t;
      mode.append(option);
    }
    mode.value = job.run_mode || 'manual';
    const time = document.createElement('input');
    time.type = 'time';
    time.id = 'simulation-time';
    time.value = job.run_time || '18:30';
    const save = el('button', '保存设置'),
      update = el('button', '更新至最新'),
      message = el('span');
    update.id = 'simulation-update';
    message.id = 'simulation-message';
    save.onclick = async () => {
      try {
        await api('/api/native/simulations/' + job.id + '/settings', {
          automatic: mode.value === 'automatic',
          time: time.value,
        });
        message.textContent = '已保存';
      } catch (e) {
        message.textContent = String(e);
      }
    };
    update.onclick = async () => {
      update.disabled = true;
      message.textContent = '正在检查数据';
      try {
        await api('/api/native/simulations/' + job.id + '/update-latest', {});
        await refresh();
      } catch (e) {
        message.textContent = String(e);
      } finally {
        update.disabled = false;
      }
    };
    root.append(mode, time, save, update, message);
    const details = document.getElementById('experiment-details') as HTMLDetailsElement;
    const panel = el('section');
    panel.id = details.id;
    panel.className = 'report-experiment simulation-context';
    const row = el('div');
    row.className = 'simulation-context-row';
    const toggle = el('button');
    toggle.className = 'simulation-context-toggle';
    toggle.type = 'button';
    const body = details.querySelector('.experiment-body') as HTMLElement;
    body.id = 'simulation-context-body';
    body.hidden = !details.open;
    toggle.setAttribute('aria-controls', body.id);
    toggle.setAttribute('aria-expanded', String(!body.hidden));
    toggle.append(...details.querySelector('summary')!.childNodes);
    toggle.onclick = () => {
      body.hidden = !body.hidden;
      toggle.setAttribute('aria-expanded', String(!body.hidden));
    };
    row.append(toggle, root);
    panel.append(row, body);
    details.replaceWith(panel);
  }
  (document.getElementById('simulation-update') as HTMLButtonElement).disabled = ![
    'completed',
    'waiting_data',
  ].includes(job.status);
  const readiness = job.data_readiness;
  document.getElementById('simulation-message')!.textContent =
    job.update_error ||
    readiness?.error ||
    (readiness?.state === 'waiting_data'
      ? '等待数据更新'
      : readiness?.state === 'up_to_date'
        ? '已是最新可运行日期'
        : '');
}
