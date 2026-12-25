"use strict";

const SVG_NS = "http://www.w3.org/2000/svg";
const SP_PER_PT = 65536;
const config = window.fastexConfig || {};
const params = new URLSearchParams(location.search);
const patching = params.get("patch") !== "0";
const host = config.vscode ? vscodeHost() : browserHost();

const model = {
  fonts: new Map(),
  paths: new Map(),
  runs: new Map(),
  pages: new Map(),
};

const stats = { patches: [], lastDoc: null, lastSource: null, lastTargets: null };
let slots = [];
const slotOf = new WeakMap();
const runOfNode = new WeakMap();
let widest = 1;
let currentDoc = null;

const ui = mountUi();
const pagesEl = ui.pages;

function vscodeHost() {
  const api = acquireVsCodeApi();
  return {
    kind: "vscode",
    state: () => api.getState() || {},
    saveState: state => api.setState(state),
    openLog: () => api.postMessage({ type: "openLog" }),
    clickQuery: "inverse",
    copy: text => api.postMessage({ type: "copy", text }),
    revealSource: source => api.postMessage({ type: "revealSource", ...source }),
  };
}

function browserHost() {
  const key = "fastex.view";
  const base = config.base || new URL(".", location.href).href;
  return {
    kind: "browser",
    state() {
      try {
        return JSON.parse(localStorage.getItem(key)) || {};
      } catch {
        return {};
      }
    },
    saveState(state) {
      try {
        localStorage.setItem(key, JSON.stringify(state));
      } catch {}
    },
    openLog: () => window.open(new URL("log", base).href, "_blank"),
    clickQuery: "open",
    copy: text => navigator.clipboard?.writeText(text).catch(() => {}),
  };
}

function element(tag, attributes = {}, parent = document.body) {
  const el = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) el.setAttribute(name, value);
  parent.appendChild(el);
  return el;
}

function mountUi() {
  const root = document.documentElement;
  if (config.vscode) root.classList.add("vscode");
  const debug = element("div", { id: "debug" });
  const status = element("span", { id: "status" }, debug);
  status.textContent = "connecting…";
  const log = element("a", { href: "#" }, debug);
  log.textContent = "log";
  log.addEventListener("click", event => {
    event.preventDefault();
    host.openLog();
  });
  const errors = element("pre", { id: "errors" });
  const defs = document.createElementNS(SVG_NS, "svg");
  defs.id = "defs";
  defs.setAttribute("aria-hidden", "true");
  defs.appendChild(document.createElementNS(SVG_NS, "defs"));
  document.body.appendChild(defs);
  const pages = element("main", { id: "pages" });
  const badge = element("div", { id: "badge", role: "status" });
  badge.addEventListener("click", () => {
    if (!badge.classList.contains("waiting")) host.openLog();
  });
  const placeholder = element("div", { id: "placeholder" });
  return { root, status, errors, pages, badge, placeholder };
}

function setDebug(on) {
  ui.root.classList.toggle("debug", !!on);
}

setDebug(config.debug ?? params.get("debug") === "1");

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
    creating.forEach((entry, i) => layer.adopt(entry, nodes[i]));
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
  Array.from(container.childNodes).forEach((node, i) => layer.adopt(entries[i], node));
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
  const length = sp => `calc(var(--pt) * ${pt(sp)})`;
  const escape = text => text.replace(/[&<>]/g, c => (c === "&" ? "&amp;" : c === "<" ? "&lt;" : "&gt;"));
  const style = (x, y) => `transform:translate(${length(x)},${length(y)})`;

  function spanMarkup([dx, dy, size, text, width]) {
    const natural = (measure.measureText(text).width * size) / 100;
    const stretch = natural > 0 ? width / natural : 1;
    return `<span style="left:${length(dx)};top:${length(dy - ascent * size)};font-size:${length(size)};transform:scaleX(${stretch.toFixed(4)})">${escape(text)}</span>`;
  }

  const layer = {
    namespace: null,
    place(node, x, y) {
      node.setAttribute("style", style(x, y));
    },
    adopt(entry, node) {
      entry.node = node;
      runOfNode.set(node, entry);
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
      const result = update(slot.text.el, slot.text.entries, textRuns(page), layer, previous);
      slot.text.entries = result.entries;
      return result.counts;
    },
  };
}

function svgInk() {
  // Chrome's layout clamps coordinates beyond 2^25, which a page in sp exceeds.
  const UNIT = 64;
  const u = sp => Math.round(sp / UNIT);
  const defsEl = ui.root.querySelector("#defs defs");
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

  const itemMarkup = {
    0(items, i, fill, pending) {
      const dx = u(items[i + 3]), dy = u(items[i + 4]);
      return `<use href="#${glyphRef(items[i + 1], items[i + 2], pending)}"` + (dx ? ` x="${dx}"` : "") + (dy ? ` y="${dy}"` : "") + fill + "/>";
    },
    1(items, i, fill) {
      return ruleMarkup(u(items[i + 1]), u(items[i + 2]), u(items[i + 3]), u(items[i + 4]), fill);
    },
    2(items, i, fill, pending, color) {
      return `<rect x="${u(items[i + 1])}" y="${u(items[i + 2])}" width="${u(items[i + 3])}" height="${u(items[i + 4])}" fill="none" stroke="${color}" stroke-width="${u(13107)}"/>`;
    },
    3(items, i, fill, pending, color, vectors) {
      return vectorMarkup(vectors[items[i + 1]], pending);
    },
  };

  let paintServers = 0;
  const num = v => +v.toFixed(4);

  // m maps an item's local coordinates to sp from the run origin; glyphs, rules and
  // images are already in UNIT space, paths are in big points.
  function unitMatrix(m, local) {
    const k = local ? 1 : 1 / UNIT;
    return `matrix(${num(m[0] * k)} ${num(m[1] * k)} ${num(m[2] * k)} ${num(m[3] * k)} ${num(m[4] / UNIT)} ${num(m[5] / UNIT)})`;
  }

  const opacity = (kind, value) => value === undefined ? "" : ` ${kind}opacity="${value}"`;

  function strokeAttributes(st, so) {
    let a = opacity("stroke-", so) + ` stroke="${st.c}" stroke-width="${st.w || 1}"${st.w ? "" : ` vector-effect="non-scaling-stroke"`} stroke-linecap="${["butt", "round", "square"][st.cap] || "butt"}"` +
      ` stroke-linejoin="${["miter", "round", "bevel"][st.join] || "miter"}" stroke-miterlimit="${Math.max(1, st.ml)}"`;
    if (st.dash.length) a += ` stroke-dasharray="${st.dash.join(" ")}" stroke-dashoffset="${st.off}"`;
    return a;
  }

  function shapeMarkup(v, pending) {
    let fill = "none";
    if (v.fill !== null) {
      fill = v.f;
      if (v.grad) {
        const id = "vg" + paintServers++;
        const g = v.grad, [x0, y0, x1, y1] = g.p;
        const stops = g.stops.map(([t, c]) => `<stop offset="${t}" stop-color="${c}"/>`).join("");
        pending.push(g.radial
          ? `<radialGradient id="${id}" gradientUnits="userSpaceOnUse" cx="${x1}" cy="${y1}" r="${g.r}" fx="${x0}" fy="${y0}">${stops}</radialGradient>`
          : `<linearGradient id="${id}" gradientUnits="userSpaceOnUse" x1="${x0}" y1="${y0}" x2="${x1}" y2="${y1}">${stops}</linearGradient>`);
        fill = `url(#${id})`;
      } else if (v.pattern) {
        const id = "vp" + paintServers++;
        const { m, w, h, vectors } = v.pattern;
        const place = [m[0] * UNIT, m[1] * UNIT, m[2] * UNIT, m[3] * UNIT, m[4], m[5]].map(n => +n.toPrecision(7));
        pending.push(`<pattern id="${id}" patternUnits="userSpaceOnUse" width="${w / UNIT}" height="${h / UNIT}"` +
          ` patternTransform="matrix(${place.join(" ")})">${vectorMarkup(vectors, pending)}</pattern>`);
        fill = `url(#${id})`;
      }
    }
    let a = ` fill="${fill}"` + (v.fill ? ` fill-rule="evenodd"` : "");
    a += opacity("fill-", v.fo);
    if (v.stroke) a += strokeAttributes(v.stroke, v.so);
    return `<path d="${v.d}"${a} transform="${unitMatrix(v.m, false)}"/>`;
  }

  function maskFor({ m, w, h, brightness, vectors }, pending) {
    const id = "vm" + paintServers++;
    const edge = (a, b, e) => [Math.min(0, a * w) + Math.min(0, b * h) + e, (Math.abs(a) * w + Math.abs(b) * h)].map(u);
    const [x, width] = edge(m[0], m[2], m[4]), [y, height] = edge(m[1], m[3], m[5]);
    pending.push(`<mask id="${id}" maskUnits="userSpaceOnUse" x="${x}" y="${y}" width="${width}" height="${height}"` +
      ` style="mask-type:${brightness ? "luminance" : "alpha"}"><g transform="${unitMatrix(m, true)}">${vectorMarkup(vectors, pending)}</g></mask>`);
    return id;
  }

  function vectorMarkup(list, pending) {
    let s = "";
    for (const v of list) {
      if (v.group) {
        s += v.group === "start" ? `<g${opacity("", v.fo)}${v.mask ? ` mask="url(#${maskFor(v.mask, pending)})"` : ""}>` : "</g>";
        continue;
      }
      const at = ` transform="${unitMatrix(v.m, true)}"` + opacity("fill-", v.fo);
      let body;
      if (v.glyph) body = `<use href="#${glyphRef(v.glyph[0], v.glyph[1], pending)}" fill="${v.fill === null ? "none" : v.f}"${v.stroke ? strokeAttributes(v.stroke, v.so) : ""}${at}/>`;
      else if (v.rect) body = `<rect width="${v.rect[0] / UNIT}" height="${v.rect[1] / UNIT}" fill="${v.f}"${at}/>`;
      else if (v.outline) body = `<rect width="${v.outline[0] / UNIT}" height="${v.outline[1] / UNIT}" fill="none" stroke="${v.f}" stroke-width="${u(13107)}"${at}/>`;
      else if (v.image) body = `<image href="image/${v.image[0]}" width="${v.image[1] / UNIT}" height="${v.image[2] / UNIT}" preserveAspectRatio="none"${at}${opacity("", v.fo)}/>`;
      else body = shapeMarkup(v, pending);
      for (let k = v.clips.length - 1; k >= 0; k--) {
        const c = v.clips[k], id = "vc" + paintServers++;
        pending.push(`<clipPath id="${id}" clipPathUnits="userSpaceOnUse"><path d="${c.d}" transform="${unitMatrix(c.m, false)}"` +
          (c.eo ? ` clip-rule="evenodd"` : "") + "/></clipPath>");
        body = `<g clip-path="url(#${id})">${body}</g>`;
      }
      s += body;
    }
    return s;
  }

  const layer = {
    namespace: SVG_NS,
    place(node, x, y) {
      node.setAttribute("transform", translate(x, y));
    },
    adopt(entry, node) {
      entry.node = node;
    },
    markup(entries) {
      const pending = [];
      let s = "";
      for (const { key, x, y } of entries) {
        const { items, colors, vectors } = model.runs.get(key);
        s += `<g transform="${translate(x, y)}"` + (colors[0] !== "#000000" ? ` fill="${colors[0]}"` : "") + ">";
        for (let i = 0; i < items.length; i += 6) {
          const c = items[i + 5];
          const draw = itemMarkup[items[i]];
          if (draw) s += draw(items, i, c ? ` fill="${colors[c]}"` : "", pending, colors[c], vectors);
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
  for (const slot of slots) {
    const page = model.pages.get(slot.hash);
    if (page) return slot.el.getBoundingClientRect().width / page.w;
  }
  return 1 / SP_PER_PT;
}

function layoutSlot(slot) {
  const page = model.pages.get(slot.hash);
  if (!page) return;
  const style = slot.el.style;
  style.setProperty("--rel", page.w / widest);
  style.setProperty("--aspect", `${page.w} / ${page.h}`);
  style.setProperty("--pt", `calc(100cqw / ${page.w / SP_PER_PT})`);
  style.background = page.bg || "";
}

let relayoutFrame = 0;
new ResizeObserver(() => {
  cancelAnimationFrame(relayoutFrame);
  relayoutFrame = requestAnimationFrame(() => ink.relayout(slots));
}).observe(pagesEl);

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

// The page in view, with its place on the screen. While pages of a build arrive one by
// one, it stays the page that was in view before the first of them, until the user scrolls.
let anchor = null;

function topPage() {
  const slot = slots.find(s => s.el.getBoundingClientRect().bottom > 0);
  if (!slot) return null;
  const runs = new Set((model.pages.get(slot.hash)?.runs ?? []).map(([key]) => key));
  return { index: slot.index, hash: slot.hash, top: slot.el.getBoundingClientRect().top, runs, shownAt: slot.index, scrollY };
}

function placeOf({ index: usual, hash: wanted, runs }, doc) {
  if (doc.pages[usual] === wanted) return usual;
  let best = -1;
  let bestShared = 0;
  doc.pages.forEach((hash, index) => {
    const shared = (model.pages.get(hash)?.runs ?? []).filter(([key]) => runs.has(key)).length;
    const closer = best < 0 || Math.abs(index - usual) < Math.abs(best - usual);
    if (shared > bestShared || (shared === bestShared && shared > 0 && closer)) {
      best = index;
      bestShared = shared;
    }
  });
  return bestShared < runs.size / 2 ? -1 : best;
}

function keepInView(doc) {
  if (!anchor) return;
  const place = placeOf(anchor, doc);
  if (place >= 0 && place !== anchor.shownAt) {
    window.scrollBy(0, slots[place].el.getBoundingClientRect().top - anchor.top);
    anchor.shownAt = place;
  }
  if (doc.partial) anchor.scrollY = scrollY;
  else anchor = null;
}

function applyDoc(doc) {
  const started = performance.now();
  if (currentDoc === null) restoring = true;
  if (anchor?.scrollY !== scrollY) anchor = topPage();
  const nextWidest = Math.max(1, ...doc.pages.map(hash => model.pages.get(hash)?.w ?? 1));
  const widthChanged = nextWidest !== widest;
  widest = nextWidest;
  let changed = 0;
  doc.pages.forEach((hash, index) => {
    const slot = slots[index] ?? (slots[index] = createSlot(index));
    if (slot.hash === hash) {
      if (widthChanged) layoutSlot(slot);
      return;
    }
    const previous = slot.hash;
    slot.hash = hash;
    layoutSlot(slot);
    showPage(slot, model.pages.get(hash), previous);
    if (previous !== null && ui.root.classList.contains("debug")) flash(slot);
    changed++;
  });
  while (slots.length > doc.pages.length) removeSlot(slots.pop());
  keepInView(doc);
  if (!doc.partial) prune(doc);
  currentDoc = doc;
  stats.lastDoc = { gen: doc.gen, changed, ms: performance.now() - started };
  showStatus(doc);
  if (restoring && (restorePosition() || !doc.partial)) restoring = false;
  document.dispatchEvent(new CustomEvent("fastex:doc", { detail: stats.lastDoc }));
}

function flash(slot) {
  slot.el.animate([{ outline: "2px solid var(--accent)" }, { outline: "2px solid transparent" }], { duration: 1200, easing: "ease-out" });
}

function showStatus(doc) {
  const errors = doc.errors || [];
  const failed = doc.ok === false || errors.length > 0;
  ui.root.classList.toggle("failed", failed);
  ui.status.textContent =
    `build ${doc.gen} · ${doc.pages.length} pages · ${doc.engine} ${doc.tex_ms} ms · display list ${doc.convert_ms} ms` +
    ` · sync ${doc.sync ? "on" : "off"}` +
    (errors.length ? ` · ${errors.length} errors` : "");
  ui.status.classList.toggle("error", failed);
  ui.errors.textContent = errors.join("\n");
  ui.placeholder.classList.remove("shown");
  if (failed) {
    ui.badge.className = "shown";
    ui.badge.textContent = errors.length === 1 ? "Build error" : `${errors.length || "Build"} errors`.replace("Build errors", "Build failed");
    ui.badge.title = errors.slice(0, 4).join("\n") + (errors.length > 4 ? "\n…" : "") + "\n\nClick to open the log.";
  } else {
    ui.badge.className = "";
  }
}

function showWaiting(message) {
  ui.status.textContent = message;
  ui.status.classList.add("error");
  if (currentDoc === null) {
    ui.placeholder.textContent = message;
    ui.placeholder.classList.add("shown");
    return;
  }
  ui.badge.className = "shown waiting";
  ui.badge.textContent = message;
  ui.badge.title = "";
}

function reset() {
  for (const slot of slots) removeSlot(slot);
  slots = [];
  for (const map of Object.values(model)) map.clear();
  ink.reset();
  currentDoc = null;
}

let socket = null;
let connections = 0;
let requestId = 0;
const pending = new Map();

function socketUrl() {
  if (config.socket) return config.socket;
  return `${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/ws`;
}

function connect() {
  const ws = new WebSocket(socketUrl());
  let waitingTimer = setTimeout(() => showWaiting(currentDoc ? "Reconnecting…" : "Waiting for the first build…"), currentDoc ? 1500 : 400);
  ws.onopen = () => {
    if (connections++ > 0) reset();
    socket = ws;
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
        clearTimeout(waitingTimer);
        applyDoc(msg);
        break;
      case "reveal":
        stats.lastTargets = msg.targets;
        reveal(msg.targets);
        break;
      case "inverse":
      case "open":
      case "forward": {
        const resolve = pending.get(msg.id);
        pending.delete(msg.id);
        resolve?.(msg);
        break;
      }
    }
  };
  ws.onclose = () => {
    clearTimeout(waitingTimer);
    if (socket === ws) socket = null;
    for (const resolve of pending.values()) resolve(null);
    pending.clear();
    waitingTimer = setTimeout(() => showWaiting(currentDoc ? "Reconnecting…" : "Waiting for the preview server…"), currentDoc ? 1500 : 400);
    setTimeout(connect, 1000);
  };
}

function request(message) {
  if (!socket || socket.readyState !== WebSocket.OPEN) return Promise.resolve(null);
  const id = ++requestId;
  return new Promise(resolve => {
    pending.set(id, resolve);
    socket.send(JSON.stringify({ ...message, id }));
  });
}

function textNodesIn(range) {
  const nodes = [];
  for (const slot of slots) {
    if (!range.intersectsNode(slot.text.el)) continue;
    for (const entry of slot.text.entries) {
      if (!range.intersectsNode(entry.node)) continue;
      const spans = [];
      for (const span of entry.node.children) {
        if (span.tagName !== "SPAN" || !range.intersectsNode(span)) continue;
        const node = span.firstChild;
        if (!node) continue;
        const from = node === range.startContainer ? range.startOffset : span === range.startContainer && range.startOffset > 0 ? node.length : 0;
        const to = node === range.endContainer ? range.endOffset : span === range.endContainer && range.endOffset === 0 ? 0 : node.length;
        if (to > from) spans.push(node.data.slice(from, to));
      }
      if (spans.length) nodes.push({ entry, spans });
    }
  }
  return nodes;
}

function joinRuns(pieces) {
  let out = "";
  let last = null;
  for (const { entry, spans } of pieces) {
    const run = model.runs.get(entry.key);
    const first = run.text[0];
    const final = run.text[run.text.length - 1];
    const baseline = entry.y + first[1];
    const start = entry.x + first[0];
    if (last) {
      const sameLine = Math.abs(baseline - last.baseline) < 0.4 * first[2];
      if (!sameLine) out += "\n";
      else if (start - last.end > 0.1 * first[2] && !out.endsWith(" ")) out += " ";
    }
    out += spans.join(" ");
    last = { baseline: entry.y + final[1], end: entry.x + final[0] + final[4] };
  }
  return out;
}

function selectedText() {
  const selection = getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return null;
  const pieces = [];
  for (let i = 0; i < selection.rangeCount; i++) pieces.push(...textNodesIn(selection.getRangeAt(i)));
  if (pieces.length === 0) return selection.toString() || null;
  return joinRuns(pieces);
}

function selectAllText() {
  const layers = slots.map(slot => slot.text.el).filter(el => el.firstChild);
  if (layers.length === 0) return;
  const range = document.createRange();
  range.setStart(layers[0], 0);
  range.setEnd(layers[layers.length - 1], layers[layers.length - 1].childNodes.length);
  const selection = getSelection();
  selection.removeAllRanges();
  selection.addRange(range);
}

function editing(target) {
  return target instanceof HTMLElement && (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName));
}

document.addEventListener("copy", event => {
  const text = selectedText();
  if (text === null) return;
  event.clipboardData.setData("text/plain", text);
  event.preventDefault();
});

window.addEventListener("keydown", event => {
  if (!(event.metaKey || event.ctrlKey) || event.altKey || editing(event.target)) return;
  const key = event.key.toLowerCase();
  if (key === "a" && !event.shiftKey) {
    event.preventDefault();
    event.stopPropagation();
    selectAllText();
  } else if (key === "c" && host.kind === "vscode") {
    const text = selectedText();
    if (text !== null) host.copy(text);
  }
}, true);

const selectionEnd = document.createElement("div");
selectionEnd.className = "selection-end";

function followFocus() {
  const focus = getSelection()?.focusNode;
  const element = focus && (focus.nodeType === Node.ELEMENT_NODE ? focus : focus.parentElement);
  const run = element?.closest(".text > div");
  if (run && run.nextSibling !== selectionEnd) run.after(selectionEnd);
}

let press = null;

pagesEl.addEventListener("mousedown", event => {
  const selection = getSelection();
  press = { x: event.clientX, y: event.clientY, hadSelection: !!selection && !selection.isCollapsed };
  const layer = event.target instanceof Element ? event.target.closest(".text") : null;
  if (event.button !== 0 || !layer) return;
  if (selectionEnd.parentNode !== layer) layer.appendChild(selectionEnd);
  ui.root.classList.add("selecting");
});

window.addEventListener("mouseup", () => ui.root.classList.remove("selecting"));

document.addEventListener("selectionchange", () => {
  if (ui.root.classList.contains("selecting")) followFocus();
});

pagesEl.addEventListener("click", event => {
  const start = press;
  press = null;
  if (!start || event.button !== 0 || event.detail !== 1 || event.shiftKey || event.altKey || start.hadSelection) return;
  if (Math.hypot(event.clientX - start.x, event.clientY - start.y) > 4) return;
  const selection = getSelection();
  if (selection && !selection.isCollapsed) return;
  const pageEl = event.target instanceof Element ? event.target.closest(".page") : null;
  const slot = pageEl && slotOf.get(pageEl);
  const page = slot && model.pages.get(slot.hash);
  if (!page) return;
  const box = pageEl.getBoundingClientRect();
  const x = Math.round(((event.clientX - box.left) / box.width) * page.w);
  const y = Math.round(((event.clientY - box.top) / box.height) * page.h);
  inverseSearch(slot.index, x, y);
});

async function inverseSearch(page, x, y) {
  const reply = await request({ t: host.clickQuery, page, x, y });
  stats.lastSource = reply?.source ?? null;
  if (reply?.source) host.revealSource?.(reply.source);
}

async function forwardSearch(file, line, column) {
  const reply = await request({ t: "forward", file, line, column: column ?? null });
  const targets = reply?.targets ?? [];
  stats.lastTargets = targets;
  if (targets.length) reveal(targets);
  return targets;
}

function reveal(targets) {
  const page = targets[0].page;
  const slot = slots[page];
  const pageData = slot && model.pages.get(slot.hash);
  if (!pageData) return;
  let top = Infinity;
  let bottom = -Infinity;
  for (const target of targets.filter(t => t.page === page)) {
    top = Math.min(top, target.y);
    bottom = Math.max(bottom, target.y + target.h);
  }
  const box = slot.el.getBoundingClientRect();
  const scale = box.height / pageData.h;
  const targetTop = box.top + top * scale;
  const targetBottom = box.top + bottom * scale;
  const margin = Math.min(80, innerHeight / 6);
  if (targetTop < margin || targetBottom > innerHeight - margin) {
    window.scrollTo({ top: scrollY + targetTop - innerHeight / 3, behavior: "smooth" });
  }
}

function positionKey() {
  return currentDoc?.document || "";
}

// Whether the saved position is still to be shown, because its page has not arrived yet.
let restoring = false;

function savePosition() {
  if (!currentDoc || restoring) return;
  const state = host.state();
  const positions = state.positions || {};
  const slot = slots.find(s => s.el.getBoundingClientRect().bottom > 0);
  if (!slot) return;
  const box = slot.el.getBoundingClientRect();
  positions[positionKey()] = { page: slot.index, offset: -box.top / box.height };
  host.saveState({ ...state, positions });
}

function restorePosition() {
  const saved = host.state().positions?.[positionKey()];
  const slot = saved && slots[saved.page];
  if (!slot) return false;
  const box = slot.el.getBoundingClientRect();
  window.scrollTo(0, scrollY + box.top + saved.offset * box.height);
  return true;
}

let saveTimer = 0;
window.addEventListener("scroll", () => {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(savePosition, 250);
}, { passive: true });

window.addEventListener("message", event => {
  const message = event.data;
  if (!message || typeof message !== "object") return;
  if (message.type === "config") setDebug(message.debug);
  else if (message.type === "forward") forwardSearch(message.file, message.line, message.column);
});

window.fastex = { model, stats, ink, inverseSearch, forwardSearch, selectedText, setDebug, get slots() { return slots; } };
connect();
