// The usual way to put a wisp program on a page:
//
//   import { run } from './page.js';
//   run('app.wasm', { fonts: ['Inter-Regular.ttf'] });
//
// The program's first window fills `into`; windows it opens later float above
// it with wisp's own title bar. For anything else, `wisp.js` leaves the
// placing of windows to you.

import { Files } from './wasi.js';
import { Program } from './wisp.js';

/** Keys the browser keeps: reload, tabs, zoom, the address bar, its tools. */
const browserKey = (e) =>
  ['F5', 'F11', 'F12'].includes(e.key) ||
  ((e.ctrlKey || e.metaKey) && !e.altKey && ('rtwnl+-=0'.includes(e.key.toLowerCase()) || (e.shiftKey && 'ijc'.includes(e.key.toLowerCase()))));

/** A character that stands in the hidden field, so a phone's Backspace has something to delete. */
const REST = '\u200b';

/**
 * Starts `program` (an address, or a promise of a compiled module) in `into`.
 * `fonts` are addresses of font files; Inter and Noto Sans are found by name.
 * `files` maps paths to addresses the program can then read with std::fs.
 * With `float` the first window has wisp's title bar too, and can be moved.
 * `scroll: 'page'` leaves the wheel and up-and-down swipes to the page, for a
 * program with nothing of its own to scroll. `start` names the function to
 * call in a module that holds several programs.
 */
export async function run(program, { into = document.body, fonts = [], files = {}, env = {}, args, focus = into === document.body, float = false, scroll, start, onexit, title } = {}) {
  const disk = new Files();
  const load = async (url, path) => {
    const r = await fetch(url);
    if (!r.ok) throw new Error(`${url}: ${r.status}`);
    disk.write(path, new Uint8Array(await r.arrayBuffer()));
  };
  const compile = async () => {
    if (typeof program !== 'string') return program;
    const r = await fetch(program);
    if (!r.ok) throw new Error(`${program}: ${r.status}`);
    // Streaming needs the server to say application/wasm.
    return r.headers.get('content-type')?.startsWith('application/wasm') ? WebAssembly.compileStreaming(r) : WebAssembly.compile(await r.arrayBuffer());
  };
  const [module] = await Promise.all([
    compile(),
    ...fonts.map((f) => load(f, '/usr/share/fonts/' + new URL(f, location).pathname.split('/').pop())),
    ...Object.entries(files).map(([path, url]) => load(url, path)),
  ]);

  const stage = new Stage(into, disk, { float, scroll, onexit, title });
  stage.program = await Program.start({ module, files: disk, env: { HOME: '/home/user', ...env }, args, start, host: stage });
  if (focus) stage.keys.focus({ preventScroll: true });
  return stage.program;
}

class Stage {
  constructor(into, files, { float, scroll, onexit, title }) {
    this.leaves = scroll === 'page';
    this.float = float;
    this.into = into;
    this.files = files;
    this.onexit = onexit;
    this.ontitle = title;
    this.windows = [];
    if (getComputedStyle(into).position === 'static') into.style.position = 'relative';

    // Every key, composed text and paste goes to one hidden field. It asks a
    // phone for its keyboard only while a text field in the program has focus.
    const k = (this.keys = document.createElement('textarea'));
    Object.assign(k.style, { position: 'absolute', left: 0, top: 0, width: '1px', height: '1em', padding: 0, border: 0, outline: 0, resize: 'none', opacity: 0, fontSize: '16px', pointerEvents: 'none', caretColor: 'transparent' });
    for (const [n, v] of Object.entries({ autocapitalize: 'off', autocomplete: 'off', autocorrect: 'off', spellcheck: 'false', inputmode: 'none', 'aria-label': 'Keyboard input' })) k.setAttribute(n, v);
    k.value = REST;
    into.append(k);
    k.addEventListener('keydown', (e) => this.key(e));
    k.addEventListener('paste', (e) => {
      e.preventDefault();
      this.program.send(12, 0, 0, 0, 0, 0, e.clipboardData.getData('text/plain'));
      this.front?.send(9, 0, 2, 0, 0, 'v');
    });
    k.addEventListener('compositionupdate', (e) => this.front?.send(14, 0, 0, 0, 0, e.data));
    k.addEventListener('compositionend', (e) => {
      this.front?.send(14, 0, 0, 0, 0, '');
      this.front?.send(15, 0, 0, 0, 0, e.data);
      k.value = REST;
    });
    k.addEventListener('input', (e) => {
      if (e.isComposing) return;
      const typed = k.value.replaceAll(REST, '');
      if (typed) this.front?.send(15, 0, 0, 0, 0, typed);
      else if (k.value === '') this.front?.send(9, 3);
      k.value = REST;
    });
    k.addEventListener('focus', () => { this.front?.focus(true); this.gestures(); });
    k.addEventListener('blur', () => { this.front?.focus(false); this.gestures(); });

    this.sizes = new ResizeObserver(() => this.fill());
    this.sizes.observe(into);
    addEventListener('resize', () => this.fill());

    into.addEventListener('dragover', (e) => this.dragged(e));
    into.addEventListener('dragleave', (e) => { if (!into.contains(e.relatedTarget)) this.leave(); });
    into.addEventListener('drop', (e) => this.dropped(e));
  }

  get size() { return [this.into.clientWidth || innerWidth, this.into.clientHeight || innerHeight]; }

  fill() {
    const [w, h] = this.size;
    for (const x of this.windows) {
      if (x.base || x.back) { x.resize(w, h, devicePixelRatio, true); continue; }
      x.resize(Math.min(x.size[0], w), Math.min(x.size[1], h));
      this.place(x, Math.max(0, Math.min(x.x, w - x.size[0])), Math.max(0, Math.min(x.y, h - x.size[1])));
    }
  }

  key(e) {
    if (!this.front || e.isComposing || e.keyCode === 229 || browserKey(e)) return;
    // The paste event brings the text.
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'v') return;
    if (this.front.key(e)) e.preventDefault();
  }

  // In a page with more than the program on it, the wheel and a finger
  // scroll the page until the program has been clicked.
  get engaged() { return !this.leaves && (this.into === document.body || document.activeElement === this.keys); }
  takesWheel() { return this.engaged; }
  gestures() { for (const w of this.windows) w.canvas.style.touchAction = this.engaged ? 'none' : 'pan-y'; }

  // What Program asks of its host.
  openWindow(w) {
    const [sw, sh] = this.size, c = w.canvas, o = w.options;
    w.main = !this.windows.length;
    w.base = w.main && !this.float;
    this.windows.push(w);
    Object.assign(c.style, { position: 'absolute', display: 'block', outline: 0, left: 0, top: 0 });
    this.into.append(c);
    if (w.base) w.resize(sw, sh, devicePixelRatio, true);
    else {
      const [pw, ph] = o.decorations ? [8, 44] : [0, 0];
      if (o.decorations) w.send(25, 1);
      const width = Math.min(o.w + pw, sw), height = Math.min(o.h + ph, sh);
      this.place(w, Math.round((sw - width) / 2), Math.round((sh - height) / 2));
      w.resize(width, height);
    }
    // A finger may turn out to be scrolling the page (then it never lifts here).
    c.addEventListener('pointerdown', (e) => { w.pressed = e; if (this.engaged || e.pointerType !== 'touch') this.raise(w); }, true);
    c.addEventListener('pointerup', () => this.raise(w), true);
    // The canvas would take the keyboard from the hidden field.
    c.addEventListener('mousedown', (e) => e.preventDefault());
    this.raise(w, document.activeElement === this.keys);
    this.gestures();
  }
  closeWindow(w) {
    w.canvas.remove();
    this.windows = this.windows.filter((x) => x !== w);
    if (this.front === w) { this.front = null; if (this.windows.length) this.raise(this.windows.at(-1)); }
  }
  windowTitle(w) { if (w.main) this.ontitle?.(w.title); }
  exited(code) { this.keys.remove(); this.sizes.disconnect(); this.onexit?.(code); }
  place(w, x, y) { w.x = x; w.y = y; w.canvas.style.left = x + 'px'; w.canvas.style.top = y + 'px'; }
  raise(w, focus = true) {
    if (this.front !== w) {
      this.front?.focus(false);
      this.front = w;
      if (!w.base) { this.windows = [...this.windows.filter((x) => x !== w), w]; }
      this.windows.forEach((x, i) => (x.canvas.style.zIndex = i));
    }
    if (focus) {
      this.keys.focus({ preventScroll: true });
      w.focus(true);
    }
  }
  windowRequest(w, what) {
    if (w.base || what === 'minimize') return;
    if (what === 'maximize') {
      if (w.back) { const [x, y, ww, h] = w.back; w.back = null; this.place(w, x, y); w.resize(ww, h); return; }
      w.back = [w.x, w.y, w.size[0], w.size[1]];
      this.place(w, 0, 0);
      return this.fill();
    }
    if (w.back) return;
    // Move, or pull an edge, until the button is up.
    const from = this.last, [x, y] = [w.x, w.y], [ww, wh] = w.size, o = w.options;
    const move = (e) => {
      const dx = e.clientX - from.clientX, dy = e.clientY - from.clientY, [sw, sh] = this.size;
      if (what === 'move') return this.place(w, Math.min(Math.max(x + dx, 40 - ww), sw - 40), Math.min(Math.max(y + dy, 0), sh - 30));
      let [l, t, r, b] = [x, y, x + ww, y + wh];
      const mw = Math.max(o.minW, 120), mh = Math.max(o.minH, 60);
      if (what.includes('w')) l = Math.min(l + dx, r - mw);
      if (what.includes('e')) r = Math.max(r + dx, l + mw);
      if (what.includes('n')) t = Math.min(Math.max(t + dy, 0), b - mh);
      if (what.includes('s')) b = Math.max(b + dy, t + mh);
      this.place(w, Math.round(l), Math.round(t));
      w.resize(Math.round(r - l), Math.round(b - t));
    };
    this.until(w, move, () => {});
  }
  textField(w, field) {
    const k = this.keys;
    k.setAttribute('inputmode', field ? 'text' : 'none');
    if (field) Object.assign(k.style, { left: (w.x ?? 0) + field.x + 'px', top: (w.y ?? 0) + field.y + 'px', height: field.h + 'px' });
    // A keyboard that is not up yet comes with a new focus.
    if (field && document.activeElement === k && matchMedia('(pointer: coarse)').matches) { k.blur(); k.focus({ preventScroll: true }); }
  }

  /** Give the pointer to `move` until it is released, instead of to a window. */
  until(w, move, up) {
    const stop = (e) => {
      removeEventListener('pointermove', on, true);
      removeEventListener('pointerup', stop, true);
      removeEventListener('pointercancel', stop, true);
      e.stopPropagation();
      up(e);
      if (e.pointerType === 'touch') w.send(24, 0, 0, e.pointerId);
    };
    const on = (e) => { e.stopPropagation(); move(e); };
    addEventListener('pointermove', on, true);
    addEventListener('pointerup', stop, true);
    addEventListener('pointercancel', stop, true);
  }
  get last() { return this.windows.map((w) => w.pressed).filter(Boolean).sort((a, b) => a.timeStamp - b.timeStamp).at(-1) ?? { clientX: 0, clientY: 0 }; }

  // Drags: between the program's own widgets, and into it from outside.
  under(e) {
    const r = this.into.getBoundingClientRect(), x = e.clientX - r.left, y = e.clientY - r.top;
    const w = this.windows.findLast((w) => { const [wx, wy] = [w.x ?? 0, w.y ?? 0]; return x >= wx && y >= wy && x < wx + w.size[0] && y < wy + w.size[1]; });
    return w && [w, x - (w.x ?? 0), y - (w.y ?? 0)];
  }
  over(e, kind) {
    const at = this.under(e);
    if (this.target && this.target !== at?.[0]) this.leave();
    if (at) { this.target = at[0]; at[0].send(17, at[1], at[2], kind); }
  }
  leave() { this.target?.send(18); this.target = null; }
  drop(e, kind, text) {
    const at = this.under(e);
    if (at) at[0].send(19, at[1], at[2], kind, 0, text);
    this.target = null;
  }
  dragStart(w, kind, text) {
    this.until(w, (e) => this.over(e, kind), (e) => { this.drop(e, kind, text); w.send(20, 1); });
  }
  dragged(e) {
    e.preventDefault();
    this.over(e, e.dataTransfer.types.includes('Files') ? 1 : 0);
  }
  async dropped(e) {
    e.preventDefault();
    const { files } = e.dataTransfer;
    if (!files.length) return this.drop(e, 0, e.dataTransfer.getData('text/plain'));
    // The program opens them with std::fs.
    const at = { clientX: e.clientX, clientY: e.clientY };
    const paths = await Promise.all([...files].map(async (f) => { const p = '/home/user/Dropped/' + f.name; this.files.write(p, new Uint8Array(await f.arrayBuffer())); return p; }));
    this.drop(at, 1, paths.join('\n'));
  }
}
