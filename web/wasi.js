// Files, a clock and an environment for WebAssembly programs built for
// wasm32-wasip1. Every program on a page can share one `Files`, so what one
// writes another reads.

const encoder = new TextEncoder();
const decoder = new TextDecoder();

const E = { OK: 0, BADF: 8, EXIST: 20, INVAL: 28, ISDIR: 31, NOENT: 44, NOSYS: 52, NOTDIR: 54, NOTEMPTY: 55, SPIPE: 70 };
const DIR = 3, FILE = 4, LINK = 7, DEVICE = 2;
let inodes = 1;

class Node {
  constructor(type) {
    this.type = type;
    this.ino = inodes++;
    this.time = Date.now();
    if (type === DIR) this.entries = new Map();
    if (type === FILE) { this.data = new Uint8Array(0); this.size = 0; }
  }
  /** The file's bytes now; a live file (`read`) makes them each time it is read from the start. */
  bytes() { return this.data.subarray(0, this.size); }
  resize(n) {
    if (n > this.data.length) {
      const grown = new Uint8Array(Math.max(n, this.data.length * 2, 64));
      grown.set(this.bytes());
      this.data = grown;
    } else if (n > this.size) this.data.fill(0, this.size, n);
    this.size = n;
  }
}

export class Files {
  constructor() {
    this.root = new Node(DIR);
    this.watchers = new Set();
  }
  /** Calls `f(path, what)` after a change; `what` is 'write' or 'remove'. */
  watch(f) { this.watchers.add(f); return () => this.watchers.delete(f); }
  changed(path, what) { for (const f of this.watchers) f(path, what); }

  lookup(path, follow = true, depth = 0) {
    let node = this.root;
    const parts = path.split('/').filter((p) => p && p !== '.');
    for (let i = 0; i < parts.length; i++) {
      if (node.type !== DIR) return null;
      node = node.entries.get(parts[i]);
      if (!node) return null;
      if (node.type === LINK && (follow || i < parts.length - 1)) {
        if (depth > 16) return null;
        const base = node.target.startsWith('/') ? '' : '/' + parts.slice(0, i).join('/') + '/';
        const rest = parts.slice(i + 1).join('/');
        return this.lookup(Files.normal(base + node.target + '/' + rest), follow, depth + 1);
      }
    }
    return node;
  }
  static normal(path) {
    const out = [];
    for (const p of path.split('/')) {
      if (p === '..') out.pop(); else if (p && p !== '.') out.push(p);
    }
    return '/' + out.join('/');
  }
  parent(path) {
    const p = Files.normal(path), cut = p.lastIndexOf('/');
    return [this.lookup(p.slice(0, cut) || '/'), p.slice(cut + 1)];
  }
  mkdir(path) {
    let node = this.root;
    for (const p of path.split('/').filter(Boolean)) {
      let next = node.entries.get(p);
      if (!next) node.entries.set(p, next = new Node(DIR));
      node = next.type === LINK ? this.lookup(next.target) : next;
    }
    return node;
  }
  write(path, data) {
    path = Files.normal(path);
    const cut = path.lastIndexOf('/');
    const dir = this.mkdir(path.slice(0, cut) || '/');
    let node = dir.entries.get(path.slice(cut + 1));
    if (!node || node.type !== FILE) dir.entries.set(path.slice(cut + 1), node = new Node(FILE));
    node.data = typeof data === 'string' ? encoder.encode(data) : data;
    node.size = node.data.length;
    node.time = Date.now();
    this.changed(path, 'write');
    return node;
  }
  /** A file whose text is made anew each time it is read from the start, like /proc. */
  live(path, read) { this.write(path, '').read = read; }
  symlink(path, target) {
    const [dir, name] = this.parent(path);
    const n = new Node(LINK);
    n.target = target;
    dir.entries.set(name, n);
  }
  read(path) {
    const n = this.lookup(path);
    return n && n.type === FILE ? (n.read ? encoder.encode(n.read()) : n.bytes()) : null;
  }
  text(path) { const b = this.read(path); return b && decoder.decode(b); }
  list(path) { const n = this.lookup(path); return n && n.type === DIR ? [...n.entries.keys()] : []; }
  remove(path) {
    const [dir, name] = this.parent(path);
    if (dir && dir.entries.delete(name)) this.changed(Files.normal(path), 'remove');
  }
  /**
   * Adds the files of one bundle: a JSON line `[[path, size] | [path, target]…]`,
   * then the bytes one after another (`web/bundle.py` writes it).
   */
  unpack(buffer) {
    const all = new Uint8Array(buffer);
    const end = all.indexOf(10);
    let at = end + 1;
    for (const [path, what] of JSON.parse(decoder.decode(all.subarray(0, end)))) {
      if (typeof what === 'string') { this.mkdir(Files.normal(path + '/..')); this.symlink(path, what); continue; }
      this.write(path, all.subarray(at, at + what));
      at += what;
    }
  }
}

/** Thrown out of the program by `exit`. */
export class Exit extends Error {
  constructor(code) { super('exit ' + code); this.code = code; }
}

export class Wasi {
  /**
   * `out(text, stream)` gets what the program prints; `input()` returns the
   * next bytes of its standard input, or null at the end.
   */
  constructor({ files, args = ['program'], env = {}, cwd = '/', out = null, input = null }) {
    this.files = files;
    this.args = args;
    this.env = { ...env, PWD: cwd };
    this.cwd = cwd;
    this.out = out ?? ((t, s) => (s === 2 ? console.warn : console.log)(t.replace(/\n$/, '')));
    this.input = input;
    this.fds = [{ std: 0 }, { std: 1 }, { std: 2 }, { node: files.root, path: '/', pre: '/' }];
    // (wasi-libc takes a second folder named '.' for the root as well, so there is only the one.)
    this.text = [new TextDecoder(), new TextDecoder(), new TextDecoder()];
  }
  /** Give it the instance's memory before anything runs. */
  attach(memory) { this.memory = memory; }
  get view() { return new DataView(this.memory.buffer); }
  bytes(ptr, len) { return new Uint8Array(this.memory.buffer, ptr, len); }
  str(ptr, len) { return decoder.decode(this.bytes(ptr, len)); }
  at(fd, ptr, len) {
    const d = this.fds[fd];
    const p = this.str(ptr, len).replace(/^(\.\/)+/, '');
    // wasi-libc hands over '/a/b' and 'a/b' alike as 'a/b': a name the root has is meant from there, any other from the program's own folder.
    const top = p.split('/', 1)[0];
    if (d?.pre && this.cwd !== '/' && top && top !== '.' && !this.files.root.entries.has(top)) return Files.normal(this.cwd + '/' + p);
    return p.startsWith('/') ? Files.normal(p) : Files.normal((d?.path ?? '/') + '/' + p);
  }
  open(node, path, append) {
    let fd = 3;
    while (this.fds[fd]) fd++;
    const d = { node, path, pos: 0, append };
    if (node.read) d.made = encoder.encode(node.read());
    this.fds[fd] = d;
    return fd;
  }
  stat(ptr, n) {
    const v = this.view, t = BigInt(Math.round(n.time ?? 0)) * 1000000n;
    v.setBigUint64(ptr, 1n, true);
    v.setBigUint64(ptr + 8, BigInt(n.ino ?? 0), true);
    v.setBigUint64(ptr + 16, 0n, true);
    v.setUint8(ptr + 16, n.type);
    v.setBigUint64(ptr + 24, 1n, true);
    v.setBigUint64(ptr + 32, BigInt(n.type === FILE ? n.size : n.type === LINK ? n.target.length : 0), true);
    for (const o of [40, 48, 56]) v.setBigUint64(ptr + o, t, true);
  }
  gather(iovs, count) {
    const v = this.view, out = [];
    for (let i = 0; i < count; i++) out.push([v.getUint32(iovs + i * 8, true), v.getUint32(iovs + i * 8 + 4, true)]);
    return out;
  }
  list(items, ptrs, buf) {
    const v = this.view;
    for (const s of items) {
      const b = encoder.encode(s + '\0');
      v.setUint32(ptrs, buf, true);
      this.bytes(buf, b.length).set(b);
      ptrs += 4; buf += b.length;
    }
  }
  sizes(items, countPtr, sizePtr) {
    this.view.setUint32(countPtr, items.length, true);
    this.view.setUint32(sizePtr, items.reduce((n, s) => n + encoder.encode(s).length + 1, 0), true);
  }
  readAt(d, iovs, count, pos) {
    if (d.node.read && pos === 0) d.made = encoder.encode(d.node.read());
    const src = d.made ?? d.node.bytes();
    let done = 0;
    for (const [p, l] of this.gather(iovs, count)) {
      const part = src.subarray(pos + done, pos + done + l);
      this.bytes(p, part.length).set(part);
      done += part.length;
      if (part.length < l) break;
    }
    return done;
  }
  writeAt(d, iovs, count, pos) {
    let done = 0;
    for (const [p, l] of this.gather(iovs, count)) {
      if (pos + done + l > d.node.size) d.node.resize(pos + done + l);
      d.node.data.set(this.bytes(p, l), pos + done);
      done += l;
    }
    d.node.time = Date.now();
    d.dirty = true;
    return done;
  }
  get imports() {
    const w = this, f = this.files;
    const env = () => Object.entries(w.env).map(([k, v]) => k + '=' + v);
    const fns = {
      args_get: (p, b) => (w.list(w.args, p, b), 0),
      args_sizes_get: (c, s) => (w.sizes(w.args, c, s), 0),
      environ_get: (p, b) => (w.list(env(), p, b), 0),
      environ_sizes_get: (c, s) => (w.sizes(env(), c, s), 0),
      clock_res_get: (_id, p) => (w.view.setBigUint64(p, 1000n, true), 0),
      clock_time_get: (id, _prec, p) => {
        const ms = id === 0 ? performance.timeOrigin + performance.now() : w.moment ?? performance.now();
        w.view.setBigUint64(p, BigInt(Math.round(ms * 1e6)), true);
        return 0;
      },
      random_get: (p, n) => { for (let i = 0; i < n; i += 65536) crypto.getRandomValues(w.bytes(p + i, Math.min(65536, n - i))); return 0; },
      proc_exit: (code) => { throw new Exit(code); },
      proc_raise: () => E.NOSYS,
      sched_yield: () => 0,
      poll_oneoff: (_in, _out, n, p) => (w.view.setUint32(p, n, true), 0),
      fd_advise: () => 0, fd_allocate: () => 0, fd_datasync: () => 0, fd_sync: () => 0,
      fd_fdstat_set_flags: () => 0, fd_fdstat_set_rights: () => 0,
      fd_close: (fd) => {
        const d = w.fds[fd];
        if (!d) return E.BADF;
        w.fds[fd] = undefined;
        if (d.dirty) f.changed(d.path, 'write');
        return 0;
      },
      fd_renumber: (a, b) => { w.fds[b] = w.fds[a]; w.fds[a] = undefined; return 0; },
      fd_fdstat_get: (fd, p) => {
        const d = w.fds[fd];
        if (!d) return E.BADF;
        const v = w.view;
        v.setUint8(p, d.node ? d.node.type : DEVICE);
        v.setUint16(p + 2, d.append ? 1 : 0, true);
        v.setBigUint64(p + 8, ~0n & 0xffffffffffffffffn, true);
        v.setBigUint64(p + 16, ~0n & 0xffffffffffffffffn, true);
        return 0;
      },
      fd_filestat_get: (fd, p) => { const d = w.fds[fd]; if (!d) return E.BADF; w.stat(p, d.node ?? { type: DEVICE }); if (d.made) w.view.setBigUint64(p + 32, BigInt(d.made.length), true); return 0; },
      fd_filestat_set_size: (fd, n) => { const d = w.fds[fd]; if (!d?.node) return E.BADF; d.node.resize(Number(n)); d.dirty = true; return 0; },
      fd_filestat_set_times: () => 0,
      fd_prestat_get: (fd, p) => { const d = w.fds[fd]; if (!d?.pre) return E.BADF; w.view.setUint8(p, 0); w.view.setUint32(p + 4, encoder.encode(d.pre).length, true); return 0; },
      fd_prestat_dir_name: (fd, p, n) => { const d = w.fds[fd]; if (!d?.pre) return E.BADF; w.bytes(p, n).set(encoder.encode(d.pre).subarray(0, n)); return 0; },
      fd_read: (fd, iovs, n, p) => {
        const d = w.fds[fd];
        if (!d) return E.BADF;
        if (d.std === 0) {
          const [[ptr, len]] = w.gather(iovs, n);
          if (!d.rest?.length) d.rest = w.input?.() ?? null;
          const part = d.rest?.subarray(0, len) ?? new Uint8Array(0);
          d.rest = d.rest?.subarray(part.length);
          w.bytes(ptr, part.length).set(part);
          w.view.setUint32(p, part.length, true);
          return 0;
        }
        if (!d.node) return E.BADF;
        if (d.node.type === DIR) return E.ISDIR;
        const done = w.readAt(d, iovs, n, d.pos);
        d.pos += done;
        w.view.setUint32(p, done, true);
        return 0;
      },
      fd_pread: (fd, iovs, n, pos, p) => { const d = w.fds[fd]; if (!d?.node) return E.BADF; w.view.setUint32(p, w.readAt(d, iovs, n, Number(pos)), true); return 0; },
      fd_write: (fd, iovs, n, p) => {
        const d = w.fds[fd];
        if (!d) return E.BADF;
        let done = 0;
        if (d.std !== undefined) {
          let t = '';
          for (const [ptr, len] of w.gather(iovs, n)) { t += w.text[d.std].decode(w.bytes(ptr, len), { stream: true }); done += len; }
          if (t) w.out(t, d.std);
        } else {
          if (d.append) d.pos = d.node.size;
          done = w.writeAt(d, iovs, n, d.pos);
          d.pos += done;
        }
        w.view.setUint32(p, done, true);
        return 0;
      },
      fd_pwrite: (fd, iovs, n, pos, p) => { const d = w.fds[fd]; if (!d?.node) return E.BADF; w.view.setUint32(p, w.writeAt(d, iovs, n, Number(pos)), true); return 0; },
      fd_seek: (fd, off, whence, p) => {
        const d = w.fds[fd];
        if (!d) return E.BADF;
        if (!d.node) return E.SPIPE;
        const size = d.made?.length ?? d.node.size;
        const to = (whence === 0 ? 0 : whence === 1 ? d.pos : size) + Number(off);
        if (to < 0) return E.INVAL;
        d.pos = to;
        w.view.setBigUint64(p, BigInt(to), true);
        return 0;
      },
      fd_tell: (fd, p) => { const d = w.fds[fd]; if (!d?.node) return E.BADF; w.view.setBigUint64(p, BigInt(d.pos), true); return 0; },
      fd_readdir: (fd, buf, len, cookie, p) => {
        const d = w.fds[fd];
        if (!d?.node) return E.BADF;
        if (d.node.type !== DIR) return E.NOTDIR;
        const all = [['.', d.node], ['..', d.node], ...d.node.entries];
        let used = 0;
        for (let i = Number(cookie); i < all.length && used < len; i++) {
          const [name, n] = all[i], b = encoder.encode(name);
          const e = new Uint8Array(24 + b.length), v = new DataView(e.buffer);
          v.setBigUint64(0, BigInt(i + 1), true);
          v.setBigUint64(8, BigInt(n.ino), true);
          v.setUint32(16, b.length, true);
          v.setUint8(20, n.type);
          e.set(b, 24);
          const part = e.subarray(0, len - used);
          w.bytes(buf + used, part.length).set(part);
          used += part.length;
        }
        w.view.setUint32(p, used, true);
        return 0;
      },
      path_open: (fd, _look, ptr, len, oflags, _r, _ri, fdflags, out) => {
        const path = w.at(fd, ptr, len);
        let n = f.lookup(path);
        if (!n) {
          if (!(oflags & 1)) return E.NOENT;
          const [dir, name] = f.parent(path);
          if (!dir) return E.NOENT;
          if (dir.type !== DIR) return E.NOTDIR;
          dir.entries.set(name, n = new Node(FILE));
          f.changed(path, 'write');
        } else if (oflags & 1 && oflags & 4) return E.EXIST;
        if (oflags & 2 && n.type !== DIR) return E.NOTDIR;
        if (oflags & 8 && n.type === FILE) n.resize(0);
        w.view.setUint32(out, w.open(n, path, (fdflags & 1) !== 0), true);
        if (oflags & 8) w.fds[w.view.getUint32(out, true)].dirty = true;
        return 0;
      },
      path_filestat_get: (fd, flags, ptr, len, p) => { const n = f.lookup(w.at(fd, ptr, len), (flags & 1) !== 0); if (!n) return E.NOENT; w.stat(p, n); return 0; },
      path_filestat_set_times: () => 0,
      path_create_directory: (fd, ptr, len) => {
        const path = w.at(fd, ptr, len), [dir, name] = f.parent(path);
        if (!dir) return E.NOENT;
        if (dir.entries.has(name)) return E.EXIST;
        dir.entries.set(name, new Node(DIR));
        f.changed(path, 'write');
        return 0;
      },
      path_unlink_file: (fd, ptr, len) => { const path = w.at(fd, ptr, len), n = f.lookup(path, false); if (!n) return E.NOENT; if (n.type === DIR) return E.ISDIR; f.remove(path); return 0; },
      path_remove_directory: (fd, ptr, len) => { const path = w.at(fd, ptr, len), n = f.lookup(path, false); if (!n) return E.NOENT; if (n.type !== DIR) return E.NOTDIR; if (n.entries.size) return E.NOTEMPTY; f.remove(path); return 0; },
      path_rename: (fa, pa, la, fb, pb, lb) => {
        const from = w.at(fa, pa, la), to = w.at(fb, pb, lb), n = f.lookup(from, false);
        const [a, an] = f.parent(from), [b, bn] = f.parent(to);
        if (!n || !b) return E.NOENT;
        a.entries.delete(an);
        b.entries.set(bn, n);
        f.changed(from, 'remove');
        f.changed(to, 'write');
        return 0;
      },
      path_readlink: (fd, ptr, len, buf, n, p) => { const l = f.lookup(w.at(fd, ptr, len), false); if (!l) return E.NOENT; if (l.type !== LINK) return E.INVAL; const b = encoder.encode(l.target).subarray(0, n); w.bytes(buf, b.length).set(b); w.view.setUint32(p, b.length, true); return 0; },
      path_symlink: (t, tl, fd, ptr, len) => { f.symlink(w.at(fd, ptr, len), w.str(t, tl)); return 0; },
      path_link: () => E.NOSYS,
      sock_accept: () => E.NOSYS, sock_recv: () => E.NOSYS, sock_send: () => E.NOSYS, sock_shutdown: () => E.NOSYS,
    };
    return fns;
  }
}
