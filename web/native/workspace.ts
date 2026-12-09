import { reportName, experimentSummary, type Experiment } from './shared/experiment';
import { EditorView, basicSetup } from 'codemirror';
import { EditorState } from '@codemirror/state';
import { indentUnit } from '@codemirror/language';
import { rust } from '@codemirror/lang-rust';
import { indentWithTab } from '@codemirror/commands';
import { oneDark } from '@codemirror/theme-one-dark';
import { keymap } from '@codemirror/view';
type Build = {
  status: string;
  log?: string;
  error?: string;
  matches_current?: boolean;
};
type Draft = {
  configuration?: Record<string, any>;
  kind?: string;
  name: string;
  folder: string;
  description: string;
  tags: string[];
  entrypoint: string;
  files: Record<string, string>;
  resumable: boolean;
  readiness: boolean;
  source: string;
  revision?: number;
};
type Project = {
  activity?: { count: number; detections: number; status?: string };
  id: string;
  draft: Draft;
  build?: Build;
  updated_at: number;
};
type Job = {
  experiment?: Experiment;
  strategy_project?: string;
  record_number?: string;
  parameters?: Record<string, any>;
  summary?: Record<string, any>;
  id: string;
  program: string;
  status: string;
  created_at: number;
  error?: string;
  runtime?: Record<string, unknown>;
};
const factor = location.pathname.startsWith('/factors'),
  base = factor ? '/factors/' : '/strategies/';
const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const states: Record<string, string> = {
  queued: '排队中',
  running: '运行中',
  starting: '启动中',
  completed: '已完成',
  failed: '失败',
  interrupted: '已中断',
  cancelled: '已取消',
  cancelling: '取消中',
};
const node = (tag: string, text = '') => {
  const e = document.createElement(tag);
  e.textContent = text;
  return e;
};
function renderLog(root: HTMLElement, text: string) {
  root.replaceChildren();
  for (const line of text.split(/\r?\n/).map((line) =>
    line.replace(
      /(成交价\s*)([-+]?\d+(?:\.\d+)?)(?=\s*元)/g,
      (_, prefix, value) =>
        prefix +
        Number(value).toLocaleString('zh-CN', {
          minimumFractionDigits: 2,
          maximumFractionDigits: 2,
        }),
    ),
  )) {
    const lower = line.toLowerCase();
    const level = /error|failed|panic|cannot|could not/.test(lower)
      ? 'error'
      : /warning|warn/.test(lower)
        ? 'warning'
        : 'info';
    const item = node('div');
    item.className = 'log-entry ' + level;
    const badge = node('span', level === 'error' ? '错误' : level === 'warning' ? '警告' : '信息');
    badge.className = 'log-level';
    item.append(badge, node('span', line || ' '));
    root.append(item);
  }
}
const button = (text: string, fn: () => void) => {
  const b = node('button', text) as HTMLButtonElement;
  b.type = 'button';
  b.onclick = fn;
  return b;
};
async function api<T>(path: string, method = 'GET', body?: unknown): Promise<T> {
  const r = await fetch(path, {
    method,
    headers: { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (r.status === 204) return undefined as T;
  const data = await r.json();
  if (!r.ok)
    throw Error(typeof data.detail === 'string' ? data.detail : JSON.stringify(data.detail));
  return data as T;
}
function error(e: unknown) {
  $('notice').textContent = String(e instanceof Error ? e.message : e);
  $('notice').hidden = false;
}
function action(fn: () => Promise<unknown>) {
  return () => {
    void fn().catch(error);
  };
}
let pendingPreview = false,
  previewId = '',
  previewCurve: Array<{ date: string; net_value: string }> = [],
  previewTimer: ReturnType<typeof setTimeout> | undefined;
let project: Project | undefined,
  selected = '',
  editor: EditorView | undefined,
  dirty = false,
  poll: ReturnType<typeof setTimeout> | undefined;
const closedFileFolders = new Set<string>();
let focusedFolder = '';
function mark() {
  dirty = true;
  $('save-state').textContent = '未保存';
  $<HTMLButtonElement>('run').disabled = true;
}
function flush() {
  if (project && editor && selected) project.draft.files[selected] = editor.state.doc.toString();
}
function choose(name: string) {
  flush();
  selected = name;
  editor?.destroy();
  editor = new EditorView({
    parent: $('editor'),
    state: EditorState.create({
      doc: project?.draft.files[name] || '',
      extensions: [
        basicSetup,
        oneDark,
        indentUnit.of('    '),
        ...(name.endsWith('.rs') ? [rust()] : []),
        EditorView.updateListener.of((u) => {
          if (u.docChanged) mark();
        }),
        keymap.of([
          indentWithTab,
          {
            key: 'Mod-s',
            run: () => {
              void save().catch(error);
              return true;
            },
          },
        ]),
      ],
    }),
  });
  renderFiles();
}
function beginCreate(kind: 'file' | 'folder') {
  const tree = $<HTMLElement>('file-tree');
  const base = focusedFolder || '';
  const row = node('div');
  row.className = 'file-tree-entry file-tree-creating';
  if (base) row.classList.add('file-tree-child');
  const input = document.createElement('input');
  input.className = 'file-tree-name-input';
  input.placeholder = kind === 'file' ? '文件名' : '文件夹名称';
  row.append(input);
  const parent = base
    ? Array.from(tree.querySelectorAll<HTMLElement>('.file-tree-folder-entry')).find(
        (e) => e.dataset.folder === base,
      )
    : undefined;
  if (parent) parent.after(row);
  else tree.prepend(row);
  input.focus();
  const cancel = () => row.remove();
  input.onkeydown = (e) => {
    if (e.key === 'Escape') {
      cancel();
      return;
    }
    if (e.key !== 'Enter') return;
    const name = input.value.trim().replace(/\\/g, '/').replace(/\/+$/, '');
    if (!name) return cancel();
    const path = (base ? base + '/' : '') + (kind === 'folder' ? name + '/.gitkeep' : name);
    if (
      name.split('/').some((p) => !p || p === '.' || p === '..') ||
      project!.draft.files[path] !== undefined
    ) {
      error('请输入合法且未占用的工程路径');
      return;
    }
    flush();
    project!.draft.files[path] = '';
    mark();
    if (kind === 'file') choose(path);
    else {
      focusedFolder = (base ? base + '/' : '') + name;
      renderFiles();
    }
  };
}
function renderFiles() {
  const root = $('files');
  const outerTitle = root
    .closest('.code-panel')
    ?.querySelector<HTMLElement>(':scope > .toolbar strong');
  if (outerTitle) outerTitle.textContent = '代码编辑器';
  let tree = root.querySelector<HTMLElement>('#file-tree');
  if (!tree) {
    const header = node('div');
    header.className = 'file-tree-header';
    header.append(node('strong', '工程文件'), node('span'));
    header.querySelector('span')!.className = 'spacer';
    const add = $('add-file');
    add.className = 'file-tree-add file-tree-add-file';
    add.title = '新建文件';
    add.textContent = '';
    add.onclick = () => beginCreate('file');
    const folder = node('button') as HTMLButtonElement;
    folder.id = 'add-folder';
    folder.type = 'button';
    folder.className = 'file-tree-add file-tree-add-folder';
    folder.title = '新建文件夹';
    folder.onclick = () => beginCreate('folder');
    header.append(add, folder);
    root.replaceChildren(header);
    tree = node('div');
    tree.id = 'file-tree';
    root.append(tree);
  }
  tree.replaceChildren();
  const files = Object.keys(project!.draft.files).sort();
  const folders = new Map<string, string[]>();
  for (const name of files) {
    const parts = name.split('/');
    if (parts.length === 1) {
      folders.set('', [...(folders.get('') || []), name]);
      continue;
    }
    const folder = parts.slice(0, -1).join('/');
    folders.set(folder, [...(folders.get(folder) || []), name]);
  }
  for (const [folder, names] of folders) {
    if (folder) {
      const folderRow = node('div');
      folderRow.className = 'file-tree-entry file-tree-folder-entry';
      folderRow.dataset.folder = folder;
      const heading = button((closedFileFolders.has(folder) ? '▸' : '▾') + ' ' + folder, () => {
        focusedFolder = folder;
        if (closedFileFolders.has(folder)) {
          closedFileFolders.delete(folder);
          renderFiles();
        }
      });
      heading.className = 'file-tree-folder';
      heading.title = '选中目录：' + folder;
      folderRow.append(heading);
      const remove = button(
        '🗑',
        action(async () => {
          if (
            await confirmDelete(
              '删除文件夹 ' + folder,
              '将删除该目录及其中的所有工程文件，保存后生效。',
            )
          ) {
            for (const name of Object.keys(project!.draft.files))
              if (name === folder || name.startsWith(folder + '/'))
                delete project!.draft.files[name];
            if (selected === folder || selected.startsWith(folder + '/')) {
              editor?.destroy();
              editor = undefined;
              selected = '';
              choose('Cargo.toml');
            }
            focusedFolder = '';
            mark();
            renderFiles();
          }
        }),
      );
      remove.className = 'file-tree-delete';
      remove.title = '删除文件夹';
      folderRow.append(remove);
      tree.append(folderRow);
    }
    if (folder && closedFileFolders.has(folder)) continue;
    for (const name of names.filter((n) => !n.endsWith('/.gitkeep'))) {
      const row = node('div');
      row.className = 'file-tree-entry';
      const b = button(folder ? name.slice(folder.length + 1) : name, () => {
        focusedFolder = folder;
        choose(name);
      });
      b.className = 'file-tree-file' + (name === selected ? ' active' : '');
      b.title = name;
      row.append(b);
      if (name !== 'Cargo.toml') {
        const remove = button(
          '🗑',
          action(async () => {
            if (await confirmDelete('删除 ' + name, '保存后生效，历史工程快照不会改变。')) {
              delete project!.draft.files[name];
              if (selected === name) {
                editor?.destroy();
                editor = undefined;
                selected = '';
                choose('Cargo.toml');
              } else renderFiles();
              mark();
            }
          }),
        );
        remove.className = 'file-tree-delete';
        remove.title = '删除文件';
        row.append(remove);
      }
      tree.append(row);
    }
  }
}
function showBuild(b?: Build) {
  const state = $('build-state');
  const label = b?.status === 'running' ? '编译中' : b ? states[b.status] || b.status : '未编译';
  state.textContent = label;
  state.className = 'build-state ' + (b?.status || 'idle');
  if (!previewId) renderLog($('log'), b?.log || b?.error || '编译日志会显示在这里');
  $<HTMLButtonElement>('build').disabled = b?.status === 'running';
  const ready = !dirty && b?.status === 'completed' && !!b.matches_current;
  $<HTMLButtonElement>('run').disabled = !ready;
  let hint = $('run-hint');
  if (!hint) {
    hint = node('span');
    hint.id = 'run-hint';
    hint.className = 'status';
    $('run').parentElement!.insertBefore(hint, $('run'));
  }
  hint.textContent = ready ? '已编译，可运行' : '需先保存并编译';
}
async function save() {
  if (!project) return;
  flush();
  project.draft.name = $<HTMLInputElement>('name').value.trim();
  project.draft.folder = $<HTMLInputElement>('folder').value.trim();
  project.draft.configuration = configuration();
  project = await api<Project>('/api/native/projects/' + project.id, 'PUT', project.draft);
  dirty = false;
  renderStrategyParameters();
  $('save-state').textContent = '已保存';
  await refresh();
}
async function refresh() {
  if (!project) return;
  const latest = await api<Project>('/api/native/projects/' + project.id);
  project.build = latest.build;
  showBuild(latest.build);
  await runs();
  if (poll) clearTimeout(poll);
  poll = setTimeout(() => {
    void refresh().catch(error);
  }, 2000);
}
function textInput(title: string, initial = ''): Promise<string | null> {
  const d = $<HTMLDialogElement>('text-dialog');
  $('text-title').textContent = title;
  $<HTMLInputElement>('text-value').value = initial;
  return new Promise((resolve) => {
    $<HTMLFormElement>('text-form').onsubmit = (e) => {
      e.preventDefault();
      const v = $<HTMLInputElement>('text-value').value.trim();
      d.close();
      resolve(v);
    };
    $('text-close').onclick = () => {
      d.close();
      resolve(null);
    };
    d.oncancel = () => resolve(null);
    d.showModal();
    $<HTMLInputElement>('text-value').focus();
  });
}
function confirmDelete(title: string, message: string): Promise<boolean> {
  const d = $<HTMLDialogElement>('confirm-dialog');
  $('confirm-title').textContent = title;
  $('confirm-message').textContent = message;
  return new Promise((resolve) => {
    $<HTMLFormElement>('confirm-form').onsubmit = (e) => {
      e.preventDefault();
      d.close();
      resolve(true);
    };
    $('confirm-close').onclick = () => {
      d.close();
      resolve(false);
    };
    d.oncancel = () => resolve(false);
    d.showModal();
  });
}
const folderKey = 'qs-folders-' + (factor ? 'factor' : 'strategy');
const closed = new Set<string>(JSON.parse(localStorage.getItem(folderKey) || '[]'));
async function list() {
  const [{ items }, folders] = await Promise.all([
    api<{ items: Project[] }>('/api/native/projects'),
    api<Record<string, string[]>>('/api/native/folders'),
  ]);
  const kind = factor ? 'factor' : 'strategy',
    query = $<HTMLInputElement>('search').value.toLowerCase();
  const visible = items
    .filter((p) => (p.draft.kind === 'factor') === factor)
    .filter((p) =>
      [p.draft.name, p.draft.folder, ...p.draft.tags].join(' ').toLowerCase().includes(query),
    );
  const root = $('projects');
  root.replaceChildren();
  const table = node('table'),
    head = node('tr');
  for (const label of factor
    ? ['因子', '标签', '最近计算', '计算次数', '检测次数', '最后修改', '操作']
    : ['策略', '标签', '最近回测', '回测次数', '最后修改', '操作'])
    head.append(node('th', label));
  table.append(head);
  const groups = new Map<string, Project[]>();
  if (!query) for (const name of folders[kind] || []) groups.set(name, []);
  for (const p of visible) {
    const f = p.draft.folder || '默认目录';
    groups.set(f, [...(groups.get(f) || []), p]);
  }
  for (const [folder, rows] of groups) {
    const tr = node('tr');
    tr.className = 'folder';
    const td = node('td') as HTMLTableCellElement;
    td.colSpan = factor ? 7 : 6;
    td.append(
      button((closed.has(folder) ? '▸' : '▾') + '  ' + folder + '  ' + rows.length, () => {
        if (closed.has(folder)) closed.delete(folder);
        else closed.add(folder);
        localStorage.setItem(folderKey, JSON.stringify([...closed]));
        void list().catch(error);
      }),
    );
    const rename = button(
      '✎',
      action(async () => {
        const name = await textInput('重命名文件夹', folder);
        if (name && name !== folder) {
          await api('/api/native/folders', 'POST', {
            kind,
            name,
            previous: folder,
          });
          await list();
        }
      }),
    );
    rename.title = '重命名文件夹';
    td.append(rename);
    if (!rows.length) {
      const remove = button(
        '×',
        action(async () => {
          if (await confirmDelete('删除空文件夹', folder)) {
            await api('/api/native/folders', 'POST', {
              kind,
              name: folder,
              remove: true,
            });
            await list();
          }
        }),
      );
      remove.title = '删除空文件夹';
      td.append(remove);
    }
    tr.append(td);
    table.append(tr);
    if (closed.has(folder) && !query) continue;
    for (const p of rows) {
      const row = node('tr'),
        name = node('td');
      name.className = 'project-name';
      const a = node('a', p.draft.name) as HTMLAnchorElement;
      a.href = base + p.id;
      name.append(a);
      const rename = button(
        '✎',
        action(async () => {
          const name = await textInput('重命名', p.draft.name);
          if (name) {
            await api('/api/native/projects/' + p.id, 'PUT', {
              ...(await api<Project>('/api/native/projects/' + p.id)).draft,
              name,
            });
            await list();
          }
        }),
      );
      rename.title = '重命名';
      name.append(rename, node('small', p.draft.description));
      const tags = node('td');
      tags.className = 'project-tags';
      for (const tag of p.draft.tags) {
        const badge = node('span', tag);
        badge.className = 'tag';
        tags.append(badge);
      }
      row.append(
        name,
        tags,
        node('td', p.activity?.status ? states[p.activity.status] || p.activity.status : '未运行'),
        node('td', String(p.activity?.count || 0)),
      );
      if (factor) row.append(node('td', String(p.activity?.detections || 0)));
      row.append(node('td', new Date(p.updated_at * 1000).toLocaleString()));
      const ops = node('td');
      ops.className = 'actions';
      const copy = button(
        '⧉',
        action(async () => {
          await api('/api/native/projects/' + p.id + '/copy', 'POST', {});
          await list();
        }),
      );
      copy.title = '复制工程';
      const move = button(
        '↗',
        action(async () => {
          const folder = await textInput('移动到文件夹', p.draft.folder || '默认目录');
          if (folder) {
            await api('/api/native/projects/' + p.id, 'PUT', {
              ...(await api<Project>('/api/native/projects/' + p.id)).draft,
              folder,
            });
            await list();
          }
        }),
      );
      move.title = '移动到文件夹';
      const metadata = button(
        '⋯',
        action(async () => {
          const current = await api<Project>('/api/native/projects/' + p.id);
          const description = await textInput('说明', current.draft.description);
          if (description === null) return;
          const tags = await textInput('标签（逗号分隔）', current.draft.tags.join('，'));
          if (tags === null) return;
          await api('/api/native/projects/' + p.id, 'PUT', {
            ...current.draft,
            description,
            tags: tags
              .split(/[,，]/)
              .map((s) => s.trim())
              .filter(Boolean),
          });
          await list();
        }),
      );
      metadata.title = '编辑说明和标签';
      const remove = button(
        '×',
        action(async () => {
          if (
            await confirmDelete(
              '删除 ' + p.draft.name,
              '只删除工程草稿和构建文件，已经运行的任务快照保留。',
            )
          ) {
            await api('/api/native/projects/' + p.id, 'DELETE');
            await list();
          }
        }),
      );
      remove.title = '删除工程';
      ops.append(copy, move, metadata, remove);
      row.append(ops);
      table.append(row);
    }
  }
  root.append(table);
  if (!groups.size) {
    const empty = node(
      'div',
      query ? '没有匹配的工程' : '点击新建开始研究，也可以导入已有 Rust 工程。',
    );
    empty.className = 'empty';
    root.append(empty);
  }
}
type ParameterField = {
  key: string;
  label: string;
  type: 'select' | 'integer';
  default: string | number;
  min?: number;
  max?: number;
  options?: { value: string; label: string }[];
};
function parameterFields(): ParameterField[] {
  return JSON.parse(project?.draft.files['strategy.parameters.json'] || '[]');
}
function renderStrategyParameters() {
  const section = $('strategy-settings');
  section.hidden = factor;
  if (factor) return;
  const config = project?.draft.configuration || {};
  $<HTMLInputElement>('benchmark').value = config.benchmark || '';
  $<HTMLInputElement>('report-name').value = config.experiment?.name || '';
  $<HTMLInputElement>('report-notes').value = config.experiment?.notes || '';
  const root = $('strategy-parameters');
  root.replaceChildren();
  for (const field of parameterFields()) {
    const label = node('label', field.label);
    const input =
      field.type === 'select' ? document.createElement('select') : document.createElement('input');
    input.dataset.parameter = field.key;
    if (input instanceof HTMLSelectElement) {
      for (const option of field.options || []) input.add(new Option(option.label, option.value));
    } else {
      input.type = 'number';
      input.step = '1';
      if (field.min != null) input.min = String(field.min);
      if (field.max != null) input.max = String(field.max);
    }
    input.value = String(config.params?.[field.key] ?? field.default);
    label.append(input);
    root.append(label);
  }
}
function strategyParameters() {
  const values: Record<string, string | number> = {};
  for (const field of parameterFields()) {
    const input = [
      ...document.querySelectorAll<HTMLInputElement | HTMLSelectElement>('[data-parameter]'),
    ].find((i) => i.dataset.parameter === field.key)!;
    if (input && !input.checkValidity()) throw Error(`${field.label}不符合参数范围`);
    const value = input?.value ?? field.default;
    values[field.key] = field.type === 'integer' ? Number(value) : String(value);
  }
  return values;
}
function configuration() {
  return {
    start: $<HTMLInputElement>('start').value,
    end: $<HTMLInputElement>('end').value,
    ...(factor
      ? {
          params: JSON.parse($<HTMLTextAreaElement>('params').value),
          universe: {
            exclude_st: $<HTMLInputElement>('exclude-st').checked,
            exclude_bj: $<HTMLInputElement>('exclude-bj').checked,
          },
        }
      : {
          ...(parameterFields().length ? { params: strategyParameters() } : {}),
          experiment: {
            name: $<HTMLInputElement>('report-name').value.trim(),
            notes: $<HTMLInputElement>('report-notes').value.trim(),
          },
          ...($<HTMLInputElement>('benchmark').value.trim()
            ? { benchmark: $<HTMLInputElement>('benchmark').value.trim().toUpperCase() }
            : {}),
          initial_cash: $<HTMLInputElement>('cash').value,
          frequency: $<HTMLSelectElement>('frequency').value,
        }),
  };
}
function updateReportTab(rows: Job[]) {
  const tab = $<HTMLButtonElement>('report-tab');
  if (!tab) return;
  tab.hidden = factor;
  const latest = rows.find((r) => r.status === 'completed') || rows[0];
  tab.disabled = !latest;
  tab.onclick = () => {
    if (latest) location.assign('/runs/' + latest.id);
  };
}
function restoreConfiguration() {
  renderStrategyParameters();
  const c = project?.draft.configuration || {};
  for (const [key, id] of [
    ['start', 'start'],
    ['end', 'end'],
    ['initial_cash', 'cash'],
    ['frequency', 'frequency'],
  ])
    if (c[key] != null) $<HTMLInputElement>(id).value = String(c[key]);
  $<HTMLTextAreaElement>('params').value = JSON.stringify(c.params || {}, null, 2);
  $<HTMLInputElement>('exclude-st').checked = !!c.universe?.exclude_st;
  $<HTMLInputElement>('exclude-bj').checked = !!c.universe?.exclude_bj;
}

async function runs() {
  if (!project) return;
  const { items } = await api<{ items: Job[] }>(
    factor ? '/api/native/factor-runs?project=' + project.id : '/api/native/runs',
  );
  const rows = items.filter((r) => (r.strategy_project || r.program) === project!.id);
  const root = $('runs');
  root.replaceChildren();
  if (!rows.length) {
    root.append(node('p', factor ? '暂无计算记录' : '暂无回测记录'));
    return;
  }
  const table = node('table');
  const heading = node('tr');
  for (const label of [
    '编号',
    ...(!factor ? ['报告 / 参数说明'] : []),
    '提交时间',
    '日期区间',
    '状态',
    ...(factor ? ['记录数 / 有效率'] : []),
    '操作',
  ])
    heading.append(node('th', label));
  table.append(heading);
  for (const job of rows) {
    const row = node('tr');
    row.append(
      node('td', job.record_number || job.id.slice(0, 8)),
      node('td', new Date(job.created_at * 1000).toLocaleString()),
      node('td', job.parameters?.start ? job.parameters.start + ' — ' + job.parameters.end : '—'),
      node('td', states[job.status] || job.status),
    );
    if (!factor) {
      const cell = node('td');
      cell.append(
        node('strong', reportName(job)),
        node('div', experimentSummary(job.experiment)),
        node('small', job.experiment?.notes || ''),
      );
      row.insertBefore(cell, row.children[1]);
    }
    if (factor)
      row.append(
        node(
          'td',
          job.summary
            ? Number(job.summary.rows).toLocaleString() +
                ' / ' +
                (Number(job.summary.valid_ratio) * 100).toFixed(2) +
                '%'
            : '—',
        ),
      );
    const operationsCell = node('td');
    operationsCell.className = 'run-actions-cell';
    const ops = node('div');
    ops.className = 'run-actions';
    operationsCell.append(ops);
    const view = node('a', factor ? '查看结果' : '查看报告') as HTMLAnchorElement;
    view.href = (factor ? '/factor-runs/' : '/runs/') + job.id;
    ops.append(view);
    if (['running', 'starting'].includes(job.status))
      ops.append(
        button(
          '取消',
          action(async () => {
            await api('/api/native/runs/' + job.id + '/cancel', 'POST', {});
            await runs();
          }),
        ),
      );
    if (job.status === 'completed' && !factor) {
      const a = node('a', '导出 Excel') as HTMLAnchorElement;
      a.href = '/api/native/runs/' + job.id + '/export.xlsx';
      ops.append(a);
    }
    if (!['running', 'starting', 'cancelling'].includes(job.status))
      ops.append(
        button(
          '删除',
          action(async () => {
            if (await confirmDelete('删除记录', '将删除该记录及其结果，无法撤销。')) {
              await api('/api/native/runs/' + job.id, 'DELETE');
              await runs();
            }
          }),
        ),
      );
    row.append(operationsCell);
    table.append(row);
  }
  root.append(table);
}
$('search').oninput = action(list);
$('save').onclick = action(save);
$('build').onclick = action(async () => {
  if (dirty) await save();
  await api('/api/native/projects/' + project!.id + '/build', 'POST', {});
  await refresh();
});
$('run').onclick = action(async () => {
  if (dirty || project?.build?.status !== 'completed' || !project.build.matches_current)
    throw Error('请先保存并完成当前代码的编译');
  const settings = configuration();
  await save();
  const job = await api<Job>('/api/native/projects/' + project!.id + '/runs', 'POST', settings);
  location.assign((factor ? '/factor-runs/' : '/runs/') + job.id);
});
for (const id of ['name', 'folder']) $(id).oninput = mark;
$('add-file').onclick = action(async () => {
  const name = await textInput('新建文件（工程相对路径）', 'src/');
  if (!name) return;
  if (project!.draft.files[name] !== undefined) throw Error('文件已存在');
  if (name.split('/').some((p) => !p || p === '.' || p === '..') || name.includes('\\'))
    throw Error('请输入合法的工程相对路径');
  flush();
  project!.draft.files[name] = '';
  choose(name);
  mark();
});
$('import').onclick = () => {
  $<HTMLDialogElement>('import-dialog').showModal();
};
$('import-close').onclick = () => $<HTMLDialogElement>('import-dialog').close();
$<HTMLFormElement>('import-form').onsubmit = (e) => {
  e.preventDefault();
  void (async () => {
    const form = new FormData($<HTMLFormElement>('import-form'));
    const files: Record<string, string> = {};
    for (const f of Array.from($<HTMLInputElement>('upload').files || [])) {
      const parts = f.webkitRelativePath.split('/').slice(1);
      if (
        parts.some((p) => p.startsWith('.') || p === 'target') ||
        !/\.(rs|toml|lock|json|txt|md)$/.test(f.name)
      )
        continue;
      files[parts.join('/')] = await f.text();
    }
    if (!files['Cargo.toml']) throw Error('所选目录缺少 Cargo.toml');
    const p = await api<Project>('/api/native/projects', 'POST', {
      kind: factor ? 'factor' : 'strategy',
      name: String(form.get('name')),
      folder: String(form.get('folder')),
      description: '',
      tags: [],
      entrypoint: String(form.get('entrypoint')),
      files,
      resumable: !factor && form.has('resumable'),
      readiness: !factor && form.has('readiness'),
      source: 'sdk',
    });
    location.assign(base + p.id);
  })().catch(error);
};
window.addEventListener('beforeunload', (e) => {
  if (dirty) {
    e.preventDefault();
    e.returnValue = '';
  }
});
if (factor) {
  document.title = 'QuantStone · 因子开发';
  for (const e of document.querySelectorAll<HTMLElement>('h1,label,h3,strong,button,a,input,p')) {
    if (!e.closest('header') && e.children.length === 0 && e.textContent)
      e.textContent = e.textContent.replaceAll('策略', '因子').replaceAll('回测', '计算');
    if (e instanceof HTMLInputElement) e.placeholder = e.placeholder.replaceAll('策略', '因子');
  }
  const back = document.querySelector<HTMLAnchorElement>('#workspace>.toolbar>a');
  if (back) back.href = '/factors';
  $('cash').parentElement!.hidden = true;
  $('frequency-label').hidden = true;
  $('params-label').hidden = false;
  $('universe').hidden = false;
  for (const e of document.querySelectorAll<HTMLElement>('#import-dialog .check')) e.hidden = true;
}
void (async () => {
  const id = location.pathname.split('/')[2];
  if (factor && !id) {
    const tabs = node('nav');
    tabs.className = 'toolbar library-tabs';
    for (const [href, label] of [
      ['/factors', '因子开发'],
      ['/factors/library', '因子库'],
      ['/factors/reviews', '入库审批'],
    ]) {
      const a = node('a', label) as HTMLAnchorElement;
      a.href = href;
      tabs.append(a);
    }
    $('list').prepend(tabs);
  }
  if (id) {
    project = await api<Project>('/api/native/projects/' + id);
    $('list').hidden = true;
    $('workspace').hidden = false;
    $('workspace-title').textContent = project.draft.name;
    $<HTMLInputElement>('name').value = project.draft.name;
    $<HTMLInputElement>('folder').value = project.draft.folder;
    restoreConfiguration();
    choose(project.draft.files['src/main.rs'] !== undefined ? 'src/main.rs' : 'Cargo.toml');
    await refresh();
  } else await list();
})().catch(error);

$('new').onclick = action(async () => {
  const name = await textInput(
    factor ? '新建因子名称' : '新建策略名称',
    factor ? '未命名因子' : '未命名策略',
  );
  if (!name) return;
  const project = await api<Project>(
    factor ? '/api/native/factors/new' : '/api/native/projects/new',
    'POST',
    { name, folder: '默认目录' },
  );
  location.assign(base + project.id);
});

$('new-folder').onclick = action(async () => {
  const name = await textInput('新建文件夹');
  if (name) {
    await api('/api/native/folders', 'POST', {
      kind: factor ? 'factor' : 'strategy',
      name,
    });
    await list();
  }
});
for (const a of document.querySelectorAll<HTMLAnchorElement>('body>header nav a')) {
  const selected = a.getAttribute('href') === (factor ? '/factors' : '/strategies');
  a.classList.toggle('active', selected);
  if (selected) a.setAttribute('aria-current', 'page');
  else a.removeAttribute('aria-current');
}

async function startPreview() {
  const job = await api<Job>(
    '/api/native/projects/' + project!.id + '/preview',
    'POST',
    configuration(),
  );
  previewId = job.id;
  previewCurve = [];
  $('preview-panel').hidden = false;
  $('preview-cancel').hidden = false;
  await refreshPreview();
}
async function refreshPreview() {
  const id = previewId;
  if (!id) return;
  const [data, log] = await Promise.all([
    api<any>('/api/native/runs/' + id + '/report'),
    api<any>('/api/native/runs/' + id + '/log?channel=process'),
  ]);
  if (previewId !== id) return;
  previewCurve = data.summary?.equity_curve || [];
  drawPreview();
  $('preview-state').textContent = states[data.job.status] || data.job.status;
  renderLog($('log'), log.text || log.log || data.job.error || project?.build?.log || '');
  const active = ['starting', 'running', 'cancelling'].includes(data.job.status);
  $('preview-cancel').hidden = !active;
  if (data.progress?.last_completed_date) {
    const logs = await api<any>('/api/native/runs/' + id + '/report/logs?page_size=100');
    if (id === previewId && logs.items?.length)
      renderLog(
        $('log'),
        logs.items.map((r: any) => (r.time || r.timestamp || '') + '  ' + r.message).join('\n'),
      );
  }
  if (active)
    previewTimer = setTimeout(() => {
      void refreshPreview().catch(error);
    }, 1000);
}
function drawPreview() {
  const canvas = $<HTMLCanvasElement>('preview-chart'),
    w = canvas.clientWidth,
    h = canvas.clientHeight;
  if (w === 0) return;
  const dpr = devicePixelRatio || 1;
  canvas.width = w * dpr;
  canvas.height = h * dpr;
  const c = canvas.getContext('2d')!;
  c.scale(dpr, dpr);
  const values = previewCurve.map((p) => Number(p.net_value) - 1),
    lo = Math.min(0, ...values),
    hi = Math.max(0.01, ...values),
    span = hi - lo,
    left = 48,
    right = w - 12,
    top = 12,
    bottom = h - 30;
  c.font = '11px sans-serif';
  for (let i = 0; i <= 4; i++) {
    const y = bottom - ((bottom - top) * i) / 4;
    c.strokeStyle = '#d4deed';
    c.beginPath();
    c.moveTo(left, y);
    c.lineTo(right, y);
    c.stroke();
    c.textAlign = 'right';
    c.fillStyle = '#7185a3';
    c.fillText(((lo + (span * i) / 4) * 100).toFixed(1) + '%', left - 5, y + 4);
  }
  c.strokeStyle = '#df656b';
  c.lineWidth = 1;
  c.beginPath();
  values.forEach((v, i) => {
    const x = left + (i / Math.max(1, values.length - 1)) * (right - left),
      y = bottom - ((v - lo) / span) * (bottom - top);
    if (i) c.lineTo(x, y);
    else c.moveTo(x, y);
  });
  c.stroke();
  if (previewCurve.length) {
    c.textAlign = 'left';
    c.fillText(previewCurve[0].date, left, h - 8);
    c.textAlign = 'right';
    c.fillText(previewCurve.at(-1)!.date, right, h - 8);
  }
  canvas.onmousemove = (e) => {
    const i = Math.max(
      0,
      Math.min(
        previewCurve.length - 1,
        Math.round(((e.offsetX - left) / (right - left)) * (previewCurve.length - 1)),
      ),
    );
    const p = previewCurve[i];
    canvas.title = p ? `${p.date} 收益 ${((Number(p.net_value) - 1) * 100).toFixed(2)}%` : '';
  };
}
$('preview-cancel').onclick = action(async () => {
  if (previewId) {
    await api('/api/native/runs/' + previewId + '/cancel', 'POST', {});
    await refreshPreview();
  }
});
new ResizeObserver(drawPreview).observe($('preview-chart'));
for (const [id, history] of [
  ['code-tab', false],
  ['history-tab', true],
] as const)
  $(id).onclick = () => {
    $('code-workspace').hidden = history;
    $('history-workspace').hidden = !history;
    $('code-tab').classList.toggle('primary', !history);
    $('history-tab').classList.toggle('primary', history);
    if (!history) {
      editor?.requestMeasure();
      drawPreview();
    }
  };
if (factor) {
  $('code-tab').textContent = '因子代码';
  $('history-tab').textContent = '计算记录';
}

function renderRunningTasks(root: HTMLElement, jobs: any[], isFactor: boolean) {
  const heading = node('div');
  heading.className = 'task-heading';
  heading.append(node('strong', isFactor ? '正在运行的因子任务' : '正在运行的回测任务'));
  const count = node('span', String(jobs.length));
  count.className = 'task-count';
  heading.append(count);
  root.replaceChildren(heading);
  if (!jobs.length) {
    const empty = node('span', isFactor ? '暂无运行中的因子任务' : '暂无运行中的回测任务');
    empty.className = 'task-empty';
    root.append(empty);
  }
  const stages: Record<string, string> = {
    computing: '因子计算中',
    preparing: '准备数据',
    replaying: '回测中',
    day_complete: '回测中',
    finalizing: '生成报告',
    completed: '完成收尾',
  };
  for (const job of jobs) {
    const row = node('article');
    row.className = 'running-task';
    const info = node('div');
    info.className = 'task-info';
    const titleText = isFactor
      ? [
          job.record_number,
          job.report_metadata?.name ||
            job.artifact?.project?.name ||
            (job.kind === 'factor_compute' ? '因子计算' : '因子检测'),
        ]
          .filter(Boolean)
          .join(' · ')
      : reportName(job);
    const title = node('a', titleText) as HTMLAnchorElement;
    title.className = 'task-name';
    title.href = isFactor
      ? '/factor-runs/' + (job.parent_calculation || job.id)
      : '/runs/' + job.id;
    title.title = title.textContent || '';
    const progress = isFactor ? job.progress : job.runtime?.progress;
    const status = node(
      'span',
      job.status === 'running'
        ? stages[progress?.stage] ||
            (isFactor ? (job.kind === 'factor_compute' ? '因子计算中' : '因子检测中') : '运行中')
        : states[job.status] || job.status,
    );
    status.className = 'task-state';
    const meta = node('div');
    meta.className = 'task-meta';
    meta.append(status);
    if (isFactor && progress?.message) meta.append(node('span', progress.message));
    else if (progress?.date) meta.append(node('span', '当前交易日 ' + progress.date));
    info.append(title, meta);

    const meter = node('div');
    meter.className = 'task-meter';
    const caption = node('div');
    caption.className = 'task-progress-caption';
    const known =
      Number.isFinite(progress?.total) &&
      progress.total > 0 &&
      Number.isFinite(progress?.completed);
    caption.append(
      node(
        'span',
        known
          ? `${progress.completed.toLocaleString()} / ${progress.total.toLocaleString()}${isFactor ? '' : ' 个交易日'}`
          : '等待进度更新',
      ),
    );
    if (known)
      caption.append(
        node(
          'strong',
          (Math.min(1, Math.max(0, progress.completed / progress.total)) * 100).toFixed(1) + '%',
        ),
      );
    const bar = node('progress') as HTMLProgressElement;
    bar.setAttribute('aria-label', (title.textContent || '运行任务') + '进度');
    if (known) {
      bar.max = progress.total;
      bar.value = progress.completed;
    }
    meter.append(caption, bar);

    const elapsed = node('div');
    elapsed.className = 'task-elapsed';
    const seconds = isFactor
      ? typeof job.created_at === 'number'
        ? Math.max(0, Date.now() / 1000 - job.created_at)
        : undefined
      : job.runtime?.elapsed_seconds;
    const duration =
      typeof seconds === 'number' && Number.isFinite(seconds)
        ? `${Math.floor(seconds / 60)}分${Math.floor(seconds % 60)}秒`
        : '—';
    elapsed.append(node('span', '已用时间'), node('strong', duration));
    const link = node('a', isFactor ? '查看任务 →' : '查看报告 →') as HTMLAnchorElement;
    link.className = 'task-report';
    link.href = title.href;
    row.append(info, meter, elapsed, link);
    root.append(row);
  }
}

async function runningFactors() {
  try {
    const data = await api<{ items: any[] }>('/api/native/factor-tasks');
    const root = $('active-tasks');
    root.hidden = false;
    renderRunningTasks(root, data.items, true);
  } catch (e) {
    error(e);
  } finally {
    setTimeout(
      () => {
        void runningFactors();
      },
      document.hidden ? 10000 : 2000,
    );
  }
}
if (factor && !location.pathname.split('/')[2]) void runningFactors();

async function runningStrategies() {
  const root = $('active-tasks');
  root.hidden = false;
  try {
    const active: Job[] = [];
    let offset = 0;
    while (true) {
      const batch = await api<{ items: Job[]; total: number }>(
        '/api/native/runs?offset=' + offset + '&limit=100',
      );
      active.push(
        ...batch.items.filter((job) =>
          ['queued', 'starting', 'running', 'cancelling'].includes(job.status),
        ),
      );
      offset += batch.items.length;
      if (!batch.items.length || offset >= batch.total) break;
    }
    const jobs = await Promise.all(active.map((job) => api<any>('/api/native/runs/' + job.id)));
    renderRunningTasks(root, jobs, false);
  } catch (e) {
    root.replaceChildren(node('strong', '正在运行的回测任务'), node('span', '任务加载失败'));
    error(e);
  } finally {
    setTimeout(() => void runningStrategies(), document.hidden ? 10000 : 2000);
  }
}
if (!factor && !location.pathname.split('/')[2]) void runningStrategies();

const reportTab = $<HTMLButtonElement>('report-tab');
if (reportTab) {
  reportTab.hidden = factor;
  reportTab.disabled = false;
  reportTab.onclick = async () => {
    try {
      if (!project) return;
      const data = await api<{ items: Job[] }>('/api/native/runs');
      const latest =
        data.items
          .filter((r) => (r.strategy_project || r.program) === project!.id)
          .find((r) => r.status === 'completed') ||
        data.items.find((r) => (r.strategy_project || r.program) === project!.id);
      if (!latest) throw Error('该策略还没有回测记录');
      location.assign('/runs/' + latest.id);
    } catch (e) {
      error(e);
    }
  };
}
setInterval(() => {
  if (project) {
    const title = $('workspace-title');
    if (title) title.textContent = project.draft.name;
  }
}, 500);
