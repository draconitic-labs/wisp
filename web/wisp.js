// Runs a wisp program in a web page: turns its event loop, puts each of its
// windows on a canvas, and hands it the pointer, the keyboard and the
// clipboard. Where a canvas goes on the page is the host's business.

import { Exit, Wasi } from './wasi.js';

const encoder = new TextEncoder();

const KEYS = {
  Enter: 1, Tab: 2, Backspace: 3, Delete: 4, Escape: 5, ' ': 6, ArrowLeft: 7, ArrowRight: 8, ArrowUp: 9, ArrowDown: 10,
  Home: 11, End: 12, PageUp: 13, PageDown: 14, Insert: 15, Shift: 16, Control: 17, Alt: 18, Meta: 19, CapsLock: 20, ContextMenu: 21,
};
const REQUESTS = ['move', 'minimize', 'maximize', 'close', 'n', 's', 'w', 'e', 'nw', 'ne', 'sw', 'se'];

const mods = (e) => (e.shiftKey ? 1 : 0) | (e.ctrlKey || e.metaKey ? 2 : 0) | (e.altKey ? 4 : 0);

/** One window of a program: `canvas` to put on the page, and what it asked for. */
export class WispWindow {
  constructor(program, id, options) {
    this.program = program;
    this.id = id;
    this.options = options;
    this.title = options.title;
    this.canvas = document.createElement('canvas');
    this.canvas.tabIndex = -1;
    this.context = this.canvas.getContext('2d');
    this.size = [0, 0, 0, false];
    if (!options.clickThrough) this.listen();
  }
  send(kind, a = 0, b = 0, c = 0, d = 0, text = null) { this.program.send(kind, this.id, a, b, c, d, text); }
  /** Its size in CSS pixels, and the pixels per CSS pixel. */
  resize(w, h, scale = devicePixelRatio || 1, maximized = false) {
    const next = [w, h, scale, maximized];
    if (next.every((v, i) => v === this.size[i])) return;
    this.size = next;
    this.canvas.style.width = w + 'px';
    this.canvas.style.height = h + 'px';
    this.send(0, w, h, scale, maximized ? 1 : 0);
  }
  focus(on) {
    if (on === this.focused) return;
    this.focused = on;
    this.send(10, on ? 1 : 0);
  }
  close() { this.send(1); }
  /** The compositor took it away (a layer surface). */
  revoke() { this.send(13); }
  spot(e) {
    const r = this.canvas.getBoundingClientRect();
    return [(e.clientX - r.left) * (this.size[0] / (r.width || 1)), (e.clientY - r.top) * (this.size[1] / (r.height || 1))];
  }
  listen() {
    const c = this.canvas;
    c.style.touchAction = 'none';
    c.addEventListener('pointermove', (e) => {
      if (e.pointerType === 'touch' && this.finger) return this.dragFinger(e);
      const [x, y] = this.spot(e);
      this.send(4, x, y, mods(e));
    });
    c.addEventListener('pointerdown', (e) => {
      const [x, y] = this.spot(e);
      if (e.pointerType === 'touch') { this.finger = { id: e.pointerId, x: e.clientX, y: e.clientY, sx: e.clientX, sy: e.clientY, at: [x, y] }; c.setPointerCapture(e.pointerId); return; }
      c.setPointerCapture(e.pointerId);
      this.send(4, x, y, mods(e));
      this.send(5, x, y, mods(e), e.button);
    });
    c.addEventListener('pointerup', (e) => {
      const [x, y] = this.spot(e);
      const f = this.finger;
      if (e.pointerType === 'touch' && f) {
        this.finger = null;
        if (f.scrolled) return;
        if (!f.held) { this.send(4, ...f.at, 0); this.send(5, ...f.at, 0, 0); }
        this.send(6, x, y, 0, 0);
        this.send(8);
        return;
      }
      this.send(6, x, y, mods(e), e.button);
    });
    c.addEventListener('pointercancel', () => { this.finger = null; this.send(8); });
    c.addEventListener('pointerleave', (e) => { if (e.pointerType !== 'touch') this.send(8); });
    c.addEventListener('contextmenu', (e) => e.preventDefault());
    c.addEventListener('wheel', (e) => {
      e.preventDefault();
      const k = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 400 : 1;
      const [x, y] = this.spot(e);
      this.send(7, e.deltaX * k, e.deltaY * k, mods(e), Math.max(0, Math.round(x)) + Math.max(0, Math.round(y)) * 65536);
    }, { passive: false });
  }
  /** A finger presses when it lifts without moving, and scrolls when it moves up or down; sideways it drags. */
  dragFinger(e) {
    const f = this.finger;
    if (e.pointerId !== f.id) return;
    const [x, y] = this.spot(e);
    if (!f.held && !f.scrolled && Math.hypot(e.clientX - f.sx, e.clientY - f.sy) > 8) {
      if (Math.abs(e.clientY - f.sy) > Math.abs(e.clientX - f.sx) && !this.dragsVertically) f.scrolled = true;
      else { f.held = true; this.send(4, ...f.at, 0); this.send(5, ...f.at, 0, 0); }
    }
    if (f.scrolled) {
      this.send(7, f.x - e.clientX, f.y - e.clientY, 0, Math.max(0, Math.round(f.at[0])) + Math.max(0, Math.round(f.at[1])) * 65536);
      f.x = e.clientX; f.y = e.clientY;
    } else if (f.held) this.send(4, x, y, 0);
  }
  /** True when the program may use this key (so the page should not). */
  key(e) {
    if (e.type !== 'keydown' || e.isComposing) return false;
    const one = [...e.key].length === 1;
    const code = one && e.key !== ' ' ? 0 : KEYS[e.key] ?? (/^F\d+$/.test(e.key) ? 100 + +e.key.slice(1) : -1);
    if (code < 0) return false;
    this.send(9, code, mods(e), e.repeat ? 1 : 0, 0, one ? e.key : '');
    return true;
  }
  present(w, h, pixels, rects) {
    const c = this.canvas;
    if (c.width !== w || c.height !== h) { c.width = w; c.height = h; }
    const image = new ImageData(pixels, w, h);
    for (let i = 0; i < rects.length; i += 4) this.context.putImageData(image, 0, 0, rects[i], rects[i + 1], rects[i + 2], rects[i + 3]);
    if (!this.drawn) { this.drawn = true; this.program.host.windowReady?.(this); }
  }
}

/**
 * A running program. `host` may have `openWindow(window)`, `closeWindow(window)`,
 * `windowReady(window)` (its first pixels are there), `windowTitle(window)`,
 * `windowRequest(window, what)` ('move', 'minimize', 'maximize', 'close' or an
 * edge such as 'se'), `textField(window, field | null)` and `exited(code)`.
 */
export class Program {
  constructor(host) {
    this.host = host;
    this.windows = new Map();
    this.timer = 0;
    this.due = Infinity;
  }
  static async start({ module, files, env = {}, args, cwd, host, imports = {}, start = 'start', out }) {
    const p = new Program(host);
    p.wasi = new Wasi({ files, env, args, cwd, out });
    const instance = await WebAssembly.instantiate(module, { wasi_snapshot_preview1: p.wasi.imports, wisp: p.imports, ...imports });
    p.exports = instance.exports;
    p.wasi.attach(p.exports.memory);
    p.exports._initialize?.();
    p.call(() => (p.exports[start] ?? p.exports._start)());
    return p;
  }
  text(ptr, len) { return this.wasi.str(ptr, len); }
  /** Puts text where the next call reads it. */
  pass(text) {
    const b = typeof text === 'string' ? encoder.encode(text) : text;
    const at = this.exports.wisp_text(b.length);
    this.wasi.bytes(at, b.length).set(b);
  }
  send(kind, id, a = 0, b = 0, c = 0, d = 0, text = null) {
    if (this.ended) return;
    if (text !== null) this.pass(text);
    this.exports.wisp_event(kind, id, a, b, c, d);
    this.soon(0);
  }
  /** One output a line: name, x, y, width, height, scale. */
  outputs(list) { this.send(11, 0, 0, 0, 0, 0, list.map((o) => [o.name, o.x, o.y, o.width, o.height, o.scale ?? 1].join('\t')).join('\n')); }
  call(f) {
    try { return f(); } catch (e) {
      this.ended = true;
      clearTimeout(this.timer);
      for (const w of [...this.windows.values()]) { this.windows.delete(w.id); this.host.closeWindow?.(w); }
      this.host.exited?.(e instanceof Exit ? e.code : 1, e);
      if (!(e instanceof Exit)) throw e;
    }
  }
  soon(ms) {
    const due = performance.now() + ms;
    if (due >= this.due || this.ended) return;
    this.due = due;
    clearTimeout(this.timer);
    if (ms > 0) this.timer = setTimeout(() => this.turn(), ms);
    else if (!this.queued) { this.queued = true; queueMicrotask(() => { this.queued = false; this.turn(); }); }
  }
  turn() {
    if (this.ended) return;
    clearTimeout(this.timer);
    this.due = Infinity;
    const next = this.call(() => this.exports.wisp_turn());
    if (next >= 0) this.soon(Math.max(next, 1));
  }
  end() { this.call(() => { throw new Exit(0); }); }
  get imports() {
    const win = (id) => this.windows.get(id);
    return {
      window_open: (id, ptr, len) => {
        const w = new WispWindow(this, id, JSON.parse(this.text(ptr, len)));
        this.windows.set(id, w);
        this.host.openWindow?.(w);
      },
      window_close: (id) => { const w = win(id); this.windows.delete(id); if (w) this.host.closeWindow?.(w); },
      window_title: (id, ptr, len) => { const w = win(id); if (w) { w.title = this.text(ptr, len); this.host.windowTitle?.(w); } },
      window_cursor: (id, ptr, len) => { const w = win(id); if (w) w.canvas.style.cursor = this.text(ptr, len); },
      window_request: (id, what) => { const w = win(id); if (w) this.host.windowRequest?.(w, REQUESTS[what]); },
      window_present: (id, w, h, pixels, rects, count) => {
        const m = this.exports.memory.buffer;
        win(id)?.present(w, h, new Uint8ClampedArray(m, pixels, w * h * 4), new Int32Array(m, rects, count * 4));
      },
      request_frame: (id) => requestAnimationFrame(() => { if (win(id)) this.send(2, id); }),
      wake: () => this.soon(0),
      clipboard_set: (ptr, len) => { const t = this.text(ptr, len); this.host.clipboard?.(t); navigator.clipboard?.writeText(t).catch(() => {}); },
      text_field: (id, on, x, y, w, h, flags) => { const v = win(id); if (v) this.host.textField?.(v, on ? { x, y, w, h, password: !!(flags & 1), lines: !!(flags & 2) } : null); },
      drag_start: (id, kind, ptr, len) => { const v = win(id); const t = this.text(ptr, len); if (v) this.host.dragStart ? this.host.dragStart(v, kind, t) : this.send(20, id, 0); },
    };
  }
}
