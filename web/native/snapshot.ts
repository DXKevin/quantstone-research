import { EditorView, lineNumbers, highlightActiveLineGutter } from '@codemirror/view';
import { EditorState } from '@codemirror/state';
import { rust } from '@codemirror/lang-rust';
import { oneDark } from '@codemirror/theme-one-dark';
const el = (tag: string, text = '') => {
  const e = document.createElement(tag);
  e.textContent = text;
  return e;
};
type Manifest = {
  parameters?: unknown;
  revision: string;
  build_origin?: string;
  project?: {
    kind?: string;
    name: string;
    folder: string;
    entrypoint: string;
    command?: string[];
  };
  executable: { sha256: string };
  files: { path: string; bytes: number; sha256: string }[];
};
export function snapshotButton(button: HTMLElement, base: string) {
  const dialog = el('dialog') as HTMLDialogElement;
  dialog.className = 'snapshot-dialog';
  dialog.setAttribute('aria-label', '工程快照');
  const head = el('div');
  head.className = 'toolbar';
  head.append(el('strong', '工程快照'));
  const origin = el('small');
  head.append(origin);
  const spacer = el('span');
  spacer.className = 'spacer';
  head.append(spacer);
  const download = el('a', '下载工程') as HTMLAnchorElement;
  download.href = base + '/artifact/download';
  download.className = 'snapshot-action';
  const copy = el('button', '复制为新策略') as HTMLButtonElement,
    close = el('button', '关闭');
  head.append(download, copy, close);
  dialog.append(head);
  const meta = el('div');
  meta.className = 'snapshot-meta';
  const parameters = el('details');
  const summary = el('summary', '运行参数与构建信息');
  parameters.append(summary);
  const config = el('pre');
  parameters.append(config);
  dialog.append(meta, parameters);
  const status = el('p');
  status.className = 'snapshot-status';
  status.setAttribute('role', 'status');
  dialog.append(status);
  const grid = el('div');
  grid.className = 'snapshot-grid';
  const files = el('nav');
  files.setAttribute('aria-label', '快照文件');
  const pane = el('div');
  pane.className = 'snapshot-pane';
  const title = el('div');
  title.className = 'toolbar';
  const code = el('div');
  code.className = 'snapshot-code';
  pane.append(title, code);
  grid.append(files, pane);
  dialog.append(grid);
  document.body.append(dialog);
  const formDialog = el('dialog') as HTMLDialogElement;
  formDialog.setAttribute('aria-label', '复制为新策略');
  const form = el('form') as HTMLFormElement;
  form.append(el('h3', '复制为新策略'));
  const nameLabel = el('label', '策略名称'),
    name = el('input') as HTMLInputElement;
  name.required = true;
  nameLabel.append(name);
  const folderLabel = el('label', '目录'),
    folder = el('input') as HTMLInputElement;
  folderLabel.append(folder);
  const error = el('p');
  error.setAttribute('role', 'alert');
  const actions = el('div');
  actions.className = 'toolbar';
  const back = el('button', '取消') as HTMLButtonElement;
  back.type = 'button';
  const submit = el('button', '创建') as HTMLButtonElement;
  submit.type = 'submit';
  submit.className = 'primary';
  actions.append(back, submit);
  form.append(nameLabel, folderLabel, error, actions);
  formDialog.append(form);
  document.body.append(formDialog);
  let manifest: Manifest | undefined,
    view: EditorView | undefined,
    controller: AbortController | undefined,
    version = 0;
  const get = async (path: string, signal?: AbortSignal) => {
    const r = await fetch(path, { signal });
    const body = await r.json();
    if (!r.ok) throw Error(body.detail || '读取快照失败');
    return body;
  };
  async function select(path: string) {
    controller?.abort();
    controller = new AbortController();
    const current = ++version;
    view?.destroy();
    view = undefined;
    code.replaceChildren();
    title.textContent = path;
    status.textContent = '读取文件…';
    for (const b of files.querySelectorAll('button'))
      b.classList.toggle('active', b.dataset.path === path);
    try {
      const file = await get(
        base + '/artifact/file?' + new URLSearchParams({ path }),
        controller.signal,
      );
      if (!dialog.open || current !== version) return;
      view = new EditorView({
        parent: code,
        state: EditorState.create({
          doc: file.content,
          extensions: [
            EditorState.readOnly.of(true),
            EditorView.editable.of(false),
            lineNumbers(),
            highlightActiveLineGutter(),
            oneDark,
            ...(path.endsWith('.rs') ? [rust()] : []),
          ],
        }),
      });
      status.textContent = '只读快照 · 修改当前工程不会改变此处源码';
    } catch (e) {
      if ((e as Error).name !== 'AbortError' && current === version)
        status.textContent = (e as Error).message;
    }
  }
  button.onclick = () => {
    dialog.showModal();
    void (async () => {
      version++;
      status.textContent = '读取工程快照…';
      files.replaceChildren();
      code.replaceChildren();
      meta.replaceChildren();
      title.textContent = '';
      config.textContent = '';
      copy.disabled = true;
      download.hidden = true;
      try {
        manifest = await get(base + '/artifact');
        if (!dialog.open) return;
        copy.textContent = manifest!.project?.kind === 'factor' ? '复制为新因子' : '复制为新策略';
        origin.textContent =
          manifest!.build_origin === 'managed_cargo' ? '本系统 Cargo 构建' : '外部注册程序';
        meta.textContent = `${manifest!.files.length} 个文件 · 源码与运行配置，不含行情和构建缓存`;
        config.textContent = JSON.stringify(
          {
            运行参数: manifest!.parameters,
            工程: manifest!.project,
            版本: manifest!.revision,
            程序SHA256: manifest!.executable.sha256,
          },
          null,
          2,
        );
        download.hidden = false;
        copy.disabled = !manifest!.project;
        for (const f of manifest!.files) {
          const b = el('button') as HTMLButtonElement;
          b.type = 'button';
          b.dataset.path = f.path;
          b.textContent = f.path;
          b.title = f.path + ' · ' + f.bytes.toLocaleString() + ' 字节';
          b.onclick = () => void select(f.path);
          files.append(b);
        }
        const first =
          manifest!.files.find((f) => f.path.endsWith('/main.rs')) ||
          manifest!.files.find((f) => f.path.endsWith('.rs')) ||
          manifest!.files[0];
        if (first) await select(first.path);
        else status.textContent = '该任务没有保存源码文件，只能查看已有构建信息。';
      } catch (e) {
        status.textContent = (e as Error).message;
      }
    })();
  };
  close.onclick = () => dialog.close();
  dialog.onclose = () => {
    version++;
    controller?.abort();
    view?.destroy();
    view = undefined;
  };
  copy.onclick = () => {
    const factor = manifest?.project?.kind === 'factor';
    formDialog.setAttribute('aria-label', factor ? '复制为新因子' : '复制为新策略');
    form.querySelector('h3')!.textContent = factor ? '复制为新因子' : '复制为新策略';
    nameLabel.firstChild!.textContent = factor ? '因子名称' : '策略名称';
    name.value = (manifest?.project?.name || '策略') + ' · 快照副本';
    folder.value = manifest?.project?.folder || '';
    error.textContent = '';
    formDialog.showModal();
    name.focus();
  };
  back.onclick = () => formDialog.close();
  form.onsubmit = (e) => {
    e.preventDefault();
    submit.disabled = true;
    void (async () => {
      try {
        const r = await fetch(base + '/artifact/project', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            name: name.value.trim(),
            folder: folder.value.trim(),
          }),
        });
        const p = await r.json();
        if (!r.ok) throw Error(p.detail || '创建失败');
        location.assign((p.draft?.kind === 'factor' ? '/factors/' : '/strategies/') + p.id);
      } catch (e) {
        error.textContent = (e as Error).message;
      } finally {
        submit.disabled = false;
      }
    })();
  };
}
