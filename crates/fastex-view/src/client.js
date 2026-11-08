"use strict";

const SVG_NS = "http://www.w3.org/2000/svg";
const SP_PER_PT = 65536;
const params = new URLSearchParams(location.search);
const patching = params.get("patch") !== "0";

const model = {
  fonts: new Map(),
  paths: new Map(),
  runs: new Map(),
  pages: new Map(),
};

const stats = { patches: [], lastDoc: null };
let slots = [];
const slotOf = new WeakMap();
let zoom = null;
const pagesEl = document.getElementById("pages");
const statusEl = document.getElementById("status");
const errorsEl = document.getElementById("errors");

function glyphKey(face, glyph) {
  return face * 65536 + glyph;
}

function parseFragment(markup, namespace) {
  const holder = namespace ? document.createElementNS(namespace, "g") : document.createElement("div");
  holder.innerHTML = markup;
  return Array.from(holder.childNodes);
}

function reconcile(container, entries, wanted, layer) {
  const pool = new Map();
  for (const entry of entries) {
    const list = pool.get(entry.key);
    if (list) list.push(entry);
    else pool.set(entry.key, [entry]);
  }
  const counts = { reused: 0, moved: 0, created: 0, removed: 0 };
  const next = [];
  const creating = [];
  for (const [key, x, y] of wanted) {
    const list = pool.get(key);
    const entry = list && list.length ? list.shift() : null;
    if (entry) {
      counts.reused++;
      if (entry.x !== x || entry.y !== y) {
        layer.place(entry.node, x, y);
        entry.x = x;
        entry.y = y;
        counts.moved++;
      }
      next.push(entry);
    } else {
      const created = { key, x, y, node: null };
      creating.push(created);
      next.push(created);
    }
  }
  if (creating.length) {
    const nodes = parseFragment(layer.markup(creating), layer.namespace);
    creating.forEach((entry, i) => (entry.node = nodes[i]));
    counts.created = creating.length;
  }
  for (const list of pool.values()) {
    for (const entry of list) {
      entry.node.remove();
      counts.removed++;
    }
  }
  let cursor = container.firstChild;
  for (const entry of next) {
    if (entry.node === cursor) cursor = cursor.nextSibling;
    else container.insertBefore(entry.node, cursor);
  }
  return { entries: next, counts };
}

function build(container, wanted, layer) {
  const entries = wanted.map(([key, x, y]) => ({ key, x, y, node: null }));
  container.innerHTML = layer.markup(entries);
  Array.from(container.childNodes).forEach((node, i) => (entries[i].node = node));
  return entries;
}

function update(container, entries, wanted, layer, previous) {
  if (patching && previous) return reconcile(container, entries, wanted, layer);
  return { entries: build(container, wanted, layer), counts: null };
}

function textLayer() {
  const family = "Times, serif";
  const measure = document.createElement("canvas").getContext("2d");
  measure.font = `100px ${family}`;
  const ascent = measure.measureText("Hg").fontBoundingBoxAscent / 100 || 0.9;
  const pt = sp => +(sp / SP_PER_PT).toFixed(3);
  const escape = text => text.replace(/[&<>]/g, c => (c === "&" ? "&amp;" : c === "<" ? "&lt;" : "&gt;"));
  const style = (x, y) => `transform:translate(${pt(x)}px,${pt(y)}px)`;

  function spanMarkup([dx, dy, size, text, width]) {
    const px = size / SP_PER_PT;
    const natural = measure.measureText(text).width * px / 100;
    const stretch = natural > 0 ? (width / SP_PER_PT) / natural : 1;
    return `<span style="left:${pt(dx)}px;top:${pt(dy - ascent * size)}px;font-size:${pt(size)}px;transform:scaleX(${stretch.toFixed(4)})">${escape(text)}</span>`;
  }

  const layer = {
    namespace: null,
    place(node, x, y) {
      node.setAttribute("style", style(x, y));
    },
    markup(entries) {
      let s = "";
      for (const { key, x, y } of entries) s += `<div style="${style(x, y)}">${model.runs.get(key).text.map(spanMarkup).join("")}<br></div>`;
      return s;
    },
  };

  function textRuns(page) {
    return page.runs.filter(([key]) => model.runs.get(key).text.length > 0);
  }

  return {
    family,
    mount(slot) {
      const el = document.createElement("div");
      el.className = "text";
      el.style.fontFamily = family;
      slot.el.appendChild(el);
      slot.text = { el, entries: [] };
    },
    show(slot, page, previous) {
      const el = slot.text.el;
      el.style.width = pt(page.w) + "px";
      el.style.height = pt(page.h) + "px";
      el.style.transform = `scale(${cssPerSp() * SP_PER_PT})`;
      const result = update(el, slot.text.entries, textRuns(page), layer, previous);
      slot.text.entries = result.entries;
      return result.counts;
    },
    relayout(slot) {
      slot.text.el.style.transform = `scale(${cssPerSp() * SP_PER_PT})`;
    },
  };
}

function svgInk() {
  // Chrome's layout clamps coordinates beyond 2^25, which a page in sp exceeds.
  const UNIT = 64;
  const u = sp => Math.round(sp / UNIT);
  const defsEl = document.querySelector("#defs defs");
  let defined = new Set();
  const snapRules = params.get("rules") !== "smooth";
  let devicePixel = 1;

  function updateDevicePixel() {
    devicePixel = 1 / (cssPerSp() * UNIT * (window.devicePixelRatio || 1));
  }

  function thick(size) {
    return Math.max(size, devicePixel).toFixed(2).replace(/\.?0+$/, "");
  }

  function ruleMarkup(x, y, w, h, fill) {
    if (!snapRules) return `<rect x="${x}" y="${y}" width="${w}" height="${h}"${fill}/>`;
    return `<rect x="${x}" y="${y}" width="${thick(w)}" height="${thick(h)}" data-w="${w}" data-h="${h}" shape-rendering="crispEdges"${fill}/>`;
  }

  function resnap(svg) {
    for (const rect of svg.querySelectorAll("rect[data-w]")) {
      rect.setAttribute("width", thick(Number(rect.dataset.w)));
      rect.setAttribute("height", thick(Number(rect.dataset.h)));
    }
  }

  function glyphRef(font, glyph, pending) {
    const id = "f" + font + "g" + glyph;
    if (!defined.has(id)) {
      const f = model.fonts.get(font);
      const d = f && model.paths.get(glyphKey(f.face, glyph));
      if (d !== undefined) {
        defined.add(id);
        if (d) pending.push(`<path id="${id}" transform="matrix(${f.m.map(v => v / UNIT).join(" ")} 0 0)" d="${d}"/>`);
      }
    }
    return id;
  }

  const translate = (x, y) => `translate(${u(x)} ${u(y)})`;

  const layer = {
    namespace: SVG_NS,
    place(node, x, y) {
      node.setAttribute("transform", translate(x, y));
    },
    markup(entries) {
      const pending = [];
      let s = "";
      for (const { key, x, y } of entries) {
        const { items, colors } = model.runs.get(key);
        s += `<g transform="${translate(x, y)}"` + (colors[0] !== "#000000" ? ` fill="${colors[0]}"` : "") + ">";
        for (let i = 0; i < items.length; i += 6) {
          const kind = items[i];
          const c = items[i + 5];
          const fill = c ? ` fill="${colors[c]}"` : "";
          if (kind === 0) {
            const dx = u(items[i + 3]), dy = u(items[i + 4]);
            s += `<use href="#${glyphRef(items[i + 1], items[i + 2], pending)}"` + (dx ? ` x="${dx}"` : "") + (dy ? ` y="${dy}"` : "") + fill + "/>";
            continue;
          }
          const x0 = u(items[i + 1]), y0 = u(items[i + 2]), w = u(items[i + 3]), h = u(items[i + 4]);
          if (kind === 1) s += ruleMarkup(x0, y0, w, h, fill);
          else s += `<rect x="${x0}" y="${y0}" width="${w}" height="${h}" fill="none" stroke="${colors[c]}" stroke-width="${u(13107)}"/>`;
        }
        s += "</g>";
      }
      if (pending.length) defsEl.insertAdjacentHTML("beforeend", pending.join(""));
      return s;
    },
  };

  function sizeSvg(svg, page) {
    const box = `0 0 ${page.w / UNIT} ${page.h / UNIT}`;
    if (svg.getAttribute("viewBox") !== box) svg.setAttribute("viewBox", box);
  }

  function shown(slot) {
    return slot.ink && slot.ink.svg.isConnected;
  }

  const RUNS_PER_STEP = 8;
  const building = new Map();
  let scheduled = false;

  function append(slot, count) {
    const { svg, entries, page } = slot.ink;
    const from = entries.length;
    const to = Math.min(page.runs.length, from + count);
    const added = page.runs.slice(from, to).map(([key, x, y]) => ({ key, x, y, node: null }));
    svg.insertAdjacentHTML("beforeend", layer.markup(added));
    added.forEach((entry, i) => (entry.node = svg.childNodes[from + i]));
    entries.push(...added);
    if (to === page.runs.length) building.delete(slot);
  }

  function work(deadline) {
    scheduled = false;
    for (const slot of building.keys()) {
      do append(slot, RUNS_PER_STEP);
      while (building.has(slot) && deadline.timeRemaining() > 4);
      if (deadline.timeRemaining() <= 4) break;
    }
    schedule();
  }

  function schedule() {
    if (scheduled || building.size === 0) return;
    scheduled = true;
    requestIdleCallback(work, { timeout: 100 });
  }

  function create(slot, page, urgent) {
    updateDevicePixel();
    const svg = document.createElementNS(SVG_NS, "svg");
    svg.setAttribute("class", "ink");
    svg.setAttribute("preserveAspectRatio", "none");
    sizeSvg(svg, page);
    slot.el.insertBefore(svg, slot.el.firstChild);
    if (urgent) {
      slot.ink = { svg, page, entries: build(svg, page.runs, layer) };
      return;
    }
    slot.ink = { svg, page, entries: [] };
    building.set(slot, true);
    schedule();
  }

  function release(slot) {
    building.delete(slot);
    if (!slot.ink) return;
    slot.ink.svg.remove();
    slot.ink = null;
  }

  return {
    name: "svg",
    reset() {
      defsEl.replaceChildren();
      defined = new Set();
    },
    mount(slot) {
      slot.ink = null;
    },
    shown(slot) {
      return shown(slot) && !building.has(slot);
    },
    show(slot, page, previous) {
      if (building.has(slot)) release(slot);
      if (!shown(slot)) return null;
      updateDevicePixel();
      sizeSvg(slot.ink.svg, page);
      const result = update(slot.ink.svg, slot.ink.entries, page.runs, layer, previous);
      slot.ink.entries = result.entries;
      slot.ink.page = page;
      return result.counts;
    },
    materialize(slot, page, urgent) {
      if (!shown(slot)) create(slot, page, urgent);
      else if (urgent && building.has(slot)) append(slot, Infinity);
    },
    release,
    relayout(slots) {
      if (!snapRules) return;
      updateDevicePixel();
      for (const slot of slots) if (shown(slot)) resnap(slot.ink.svg);
    },
  };
}

const text = textLayer();
const ink = params.get("renderer") === "canvas" ? window.canvasInk(model, cssPerSp) : svgInk();

const nearObserver = new IntersectionObserver(entries => {
  for (const entry of entries) {
    const slot = slotOf.get(entry.target);
    if (!slot) continue;
    slot.near = entry.isIntersecting;
    const page = model.pages.get(slot.hash);
    if (slot.near && page) ink.materialize(slot, page, slot.visible);
  }
}, { rootMargin: "150% 0px" });

const visibleObserver = new IntersectionObserver(entries => {
  for (const entry of entries) {
    const slot = slotOf.get(entry.target);
    if (!slot) continue;
    slot.visible = entry.isIntersecting;
    const page = model.pages.get(slot.hash);
    if (slot.visible && page) ink.materialize(slot, page, true);
  }
});

const farObserver = new IntersectionObserver(entries => {
  for (const entry of entries) {
    const slot = slotOf.get(entry.target);
    if (slot && !entry.isIntersecting) ink.release(slot);
  }
}, { rootMargin: "300% 0px" });

function cssPerSp() {
  if (zoom !== null) return zoom;
  const widest = Math.max(1, ...slots.map(s => model.pages.get(s.hash)?.w ?? 1));
  return Math.max(0.1, pagesEl.clientWidth - 48) / widest;
}

function layoutSlot(slot, scale) {
  const page = model.pages.get(slot.hash);
  if (!page) return;
  slot.el.style.width = page.w * scale + "px";
  slot.el.style.height = page.h * scale + "px";
}

function zoomLabel() {
  document.getElementById("zoom-label").textContent =
    Math.round(cssPerSp() * SP_PER_PT * 72.27 / 96 * 100) + "%" + (zoom === null ? " (fit)" : "");
}

function relayout() {
  const scale = cssPerSp();
  for (const slot of slots) {
    layoutSlot(slot, scale);
    text.relayout(slot);
  }
  ink.relayout(slots);
  zoomLabel();
}

function createSlot(index) {
  const el = document.createElement("div");
  el.className = "page";
  const slot = { el, index, hash: null, near: false, visible: false };
  slotOf.set(el, slot);
  ink.mount(slot);
  text.mount(slot);
  pagesEl.appendChild(el);
  nearObserver.observe(el);
  farObserver.observe(el);
  visibleObserver.observe(el);
  return slot;
}

function removeSlot(slot) {
  nearObserver.unobserve(slot.el);
  farObserver.unobserve(slot.el);
  visibleObserver.unobserve(slot.el);
  ink.release(slot);
  slot.el.remove();
}

function flash(slot) {
  slot.el.classList.remove("settled");
  slot.el.classList.add("changed");
  setTimeout(() => slot.el.classList.add("settled"), 50);
}

function prune(doc) {
  const keep = new Set(doc.pages);
  for (const hash of model.pages.keys()) if (!keep.has(hash)) model.pages.delete(hash);
  const used = new Set();
  for (const hash of keep) for (const [key] of model.pages.get(hash)?.runs ?? []) used.add(key);
  for (const key of model.runs.keys()) if (!used.has(key)) model.runs.delete(key);
}

function showPage(slot, page, previous) {
  const started = performance.now();
  const textCounts = text.show(slot, page, previous);
  const inkCounts = ink.show(slot, page, previous);
  if (slot.near) ink.materialize(slot, page, slot.visible);
  if (previous !== null) {
    stats.patches.push({ page: slot.index, mode: patching ? "patch" : "build", ms: performance.now() - started, text: textCounts, ink: inkCounts });
    if (stats.patches.length > 1000) stats.patches.splice(0, 500);
  }
}

function applyDoc(doc) {
  const started = performance.now();
  const scale = cssPerSp();
  let changed = 0;
  doc.pages.forEach((hash, index) => {
    const slot = slots[index] ?? (slots[index] = createSlot(index));
    if (slot.hash === hash) return;
    const previous = slot.hash;
    slot.hash = hash;
    layoutSlot(slot, scale);
    showPage(slot, model.pages.get(hash), previous);
    if (previous !== null) flash(slot);
    changed++;
  });
  while (slots.length > doc.pages.length) removeSlot(slots.pop());
  prune(doc);
  if (zoom === null && Math.abs(cssPerSp() - scale) > 1e-12) relayout();
  stats.lastDoc = { gen: doc.gen, changed, ms: performance.now() - started };
  const errors = doc.errors || [];
  statusEl.textContent = `build ${doc.gen} · ${doc.pages.length} pages · ${doc.engine} ${doc.tex_ms} ms · display list ${doc.convert_ms} ms` + (errors.length ? ` · ${errors.length} errors` : "");
  statusEl.classList.toggle("error", errors.length > 0);
  errorsEl.style.display = errors.length ? "block" : "none";
  errorsEl.textContent = errors.join("\n");
  zoomLabel();
  document.dispatchEvent(new CustomEvent("fastex:doc", { detail: stats.lastDoc }));
}

function reset() {
  for (const slot of slots) removeSlot(slot);
  slots = [];
  for (const map of Object.values(model)) map.clear();
  ink.reset();
}

let connections = 0;

function connect() {
  const ws = new WebSocket(`${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/ws`);
  ws.onopen = () => {
    if (connections++ > 0) reset();
  };
  ws.onmessage = event => {
    const msg = JSON.parse(event.data);
    switch (msg.t) {
      case "fonts":
        for (const [id, face, a, b, c, d] of msg.fonts) model.fonts.set(id, { face, m: [a, b, c, d] });
        break;
      case "glyphs":
        for (const [face, glyph, path] of msg.glyphs) model.paths.set(glyphKey(face, glyph), path);
        break;
      case "page": {
        for (const key in msg.defs) model.runs.set(key, msg.defs[key]);
        const missing = msg.runs.filter(([key]) => !model.runs.has(key));
        if (missing.length) {
          console.error(`fastex: page ${msg.hash} uses ${missing.length} runs this client lacks; resynchronising`);
          ws.close();
          return;
        }
        model.pages.set(msg.hash, msg);
        break;
      }
      case "doc":
        applyDoc(msg);
        break;
    }
  };
  ws.onclose = () => {
    statusEl.textContent = "disconnected; retrying…";
    statusEl.classList.add("error");
    setTimeout(connect, 1000);
  };
}

function setZoom(z) {
  const before = document.documentElement.scrollHeight;
  const anchor = (window.scrollY + window.innerHeight / 2) / before;
  zoom = z;
  relayout();
  window.scrollTo(window.scrollX, anchor * document.documentElement.scrollHeight - window.innerHeight / 2);
}

document.getElementById("zoom-in").onclick = () => setZoom(cssPerSp() * 1.2);
document.getElementById("zoom-out").onclick = () => setZoom(cssPerSp() / 1.2);
document.getElementById("zoom-fit").onclick = () => setZoom(null);
document.addEventListener("keydown", e => {
  if (e.target !== document.body || e.metaKey || e.ctrlKey) return;
  if (e.key === "+" || e.key === "=") setZoom(cssPerSp() * 1.2);
  else if (e.key === "-") setZoom(cssPerSp() / 1.2);
  else if (e.key === "0") setZoom(null);
});
window.addEventListener("wheel", e => {
  if (!e.ctrlKey) return;
  e.preventDefault();
  setZoom(cssPerSp() * Math.exp(-e.deltaY / 200));
}, { passive: false });
let resizeTimer = null;
window.addEventListener("resize", () => {
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => { if (zoom === null) relayout(); }, 100);
});

window.fastex = { model, stats, ink, setZoom, get slots() { return slots; } };
connect();
