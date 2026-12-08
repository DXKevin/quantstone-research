type Point = { date: string; net_value: unknown };
/** One trading-day window shared by all overview charts. */
export class ReportRange {
  private points: Point[] = [];
  private drag: { edge: string; at: number; range: [number, number] } | null = null;
  private pending: [number, number] | null = null;
  constructor(
    private canvas: HTMLCanvasElement,
    private from: HTMLInputElement,
    private to: HTMLInputElement,
    private changed: () => void,
  ) {
    canvas.tabIndex = 0;
    canvas.setAttribute('role', 'group');
    canvas.setAttribute('aria-label', '报告日期范围；拖动两端缩放，左右键移动，Shift加左右键缩放');
    canvas.onpointerdown = (e) => {
      if (!this.points.length) return;
      const range = this.range(),
        x = this.position(e),
        i = this.index(x),
        step = this.width() / this.points.length,
        left = 72 + range[0] * step,
        right = 72 + (range[1] + 1) * step;
      const edge =
        Math.abs(x - left) < 10
          ? 'left'
          : Math.abs(x - right) < 10
            ? 'right'
            : x > left && x < right
              ? 'move'
              : i < range[0]
                ? 'left'
                : 'right';
      this.drag = { edge, at: i, range };
      this.pending = range;
      canvas.setPointerCapture(e.pointerId);
      e.preventDefault();
    };
    canvas.onpointermove = (e) => {
      if (!this.drag) return;
      const {
          edge,
          at,
          range: [a, b],
        } = this.drag,
        i = this.index(this.position(e)),
        d = Math.max(-a, Math.min(this.points.length - 1 - b, i - at));
      this.pending =
        edge === 'move'
          ? [a + d, b + d]
          : edge === 'left'
            ? [Math.min(i, b), b]
            : [a, Math.max(a, i)];
      this.draw();
    };
    canvas.onpointerup = () => {
      const next = this.pending;
      this.drag = null;
      this.pending = null;
      if (next) this.commit(next);
    };
    canvas.onpointercancel = () => {
      this.drag = null;
      this.pending = null;
      this.draw();
    };
    canvas.onkeydown = (e) => {
      if (!['ArrowLeft', 'ArrowRight'].includes(e.key) || !this.points.length) return;
      e.preventDefault();
      const [a, b] = this.range(),
        d = e.key === 'ArrowLeft' ? -1 : 1,
        move = Math.max(-a, Math.min(this.points.length - 1 - b, d));
      this.commit(
        e.shiftKey
          ? [a, Math.max(a, Math.min(this.points.length - 1, b + d))]
          : [a + move, b + move],
      );
    };
  }
  update(points: Point[]) {
    if (this.drag) return;
    this.points = points;
    this.draw();
  }
  private width() {
    return Math.max(1, this.canvas.clientWidth - 94);
  }
  private position(e: PointerEvent) {
    const rect = this.canvas.getBoundingClientRect();
    return Math.max(0, Math.min(this.canvas.clientWidth, e.clientX - rect.left));
  }
  private index(x: number) {
    return Math.max(
      0,
      Math.min(this.points.length - 1, Math.floor(((x - 72) / this.width()) * this.points.length)),
    );
  }
  private range(): [number, number] {
    const n = this.points.length;
    if (!n) return [0, 0];
    let a = this.from.value ? this.points.findIndex((p) => p.date >= this.from.value) : 0;
    if (a < 0) a = n - 1;
    let b = n - 1;
    if (this.to.value) {
      while (b > 0 && this.points[b].date > this.to.value) b--;
    }
    return [a, Math.max(a, b)];
  }
  private commit([a, b]: [number, number]) {
    this.from.value = this.points[a].date;
    this.to.value = b === this.points.length - 1 ? '' : this.points[b].date;
    this.changed();
  }
  private draw() {
    const canvas = this.canvas,
      w = canvas.clientWidth,
      h = canvas.clientHeight,
      r = devicePixelRatio || 1;
    if (!w || !h) return;
    canvas.width = w * r;
    canvas.height = h * r;
    const c = canvas.getContext('2d')!;
    c.scale(r, r);
    const left = 72,
      width = this.width(),
      n = this.points.length;
    c.fillStyle = '#f4f7fc';
    c.fillRect(left, 2, width, h - 4);
    if (!n) return;
    const values = this.points.map((p) => Number(p.net_value)),
      valid = values.filter(Number.isFinite);
    let lo = Math.min(...valid),
      hi = Math.max(...valid);
    if (!valid.length) {
      lo = 0;
      hi = 1;
    }
    if (lo === hi) hi = lo + 1;
    c.strokeStyle = '#7a98bd';
    c.lineWidth = 1;
    c.beginPath();
    let connected = false;
    values.forEach((v, i) => {
      if (!Number.isFinite(v)) {
        connected = false;
        return;
      }
      const x = left + ((i + 0.5) * width) / n,
        y = h - 6 - ((v - lo) / (hi - lo)) * (h - 12);
      connected ? c.lineTo(x, y) : c.moveTo(x, y);
      connected = true;
    });
    c.stroke();
    const [a, b] = this.pending || this.range(),
      x = left + (a * width) / n,
      end = left + ((b + 1) * width) / n;
    c.fillStyle = '#4775d91a';
    c.fillRect(x, 2, end - x, h - 4);
    c.strokeStyle = '#4775d9';
    c.strokeRect(x, 2, end - x, h - 4);
    for (const edge of [x, end]) {
      c.fillStyle = '#4775d9';
      c.fillRect(edge - 2, 3, 4, h - 6);
    }
    canvas.setAttribute(
      'aria-description',
      `${this.points[a].date} 至 ${this.points[b].date}，${b - a + 1} 个交易日`,
    );
  }
}
