"use strict";

window.canvasInk = function canvasInk(model, cssPerSp) {
  let paths = new Map();

  function path(face, glyph) {
    const key = face * 65536 + glyph;
    let p = paths.get(key);
    if (p === undefined) {
      const d = model.paths.get(key);
      p = d ? new Path2D(d) : null;
      paths.set(key, p);
    }
    return p;
  }

  function draw(slot) {
    const page = model.pages.get(slot.hash);
    if (!page) return;
    const s = cssPerSp() * (window.devicePixelRatio || 1);
    const canvas = slot.canvas;
    canvas.width = Math.max(1, Math.round(page.w * s));
    canvas.height = Math.max(1, Math.round(page.h * s));
    const ctx = canvas.getContext("2d");
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.fillStyle = page.bg || "#ffffff";
    ctx.fillRect(0, 0, canvas.width, canvas.height);
    for (const [key, ox, oy] of page.runs) {
      const { items, colors } = model.runs.get(key);
      for (let i = 0; i < items.length; i += 6) {
        const kind = items[i];
        const color = colors[items[i + 5]];
        if (kind === 0) {
          const font = model.fonts.get(items[i + 1]);
          const p = font && path(font.face, items[i + 2]);
          if (p) {
            const m = font.m, x = ox + items[i + 3], y = oy + items[i + 4];
            ctx.fillStyle = color;
            ctx.setTransform(s * m[0], s * m[1], s * m[2], s * m[3], s * x, s * y);
            ctx.fill(p);
          }
          continue;
        }
        const x = ox + items[i + 1], y = oy + items[i + 2], w = items[i + 3], h = items[i + 4];
        ctx.setTransform(1, 0, 0, 1, 0, 0);
        if (kind === 1) {
          ctx.fillStyle = color;
          const x0 = Math.round(x * s), y0 = Math.round(y * s);
          const x1 = Math.max(x0 + 1, Math.round((x + w) * s)), y1 = Math.max(y0 + 1, Math.round((y + h) * s));
          ctx.fillRect(x0, y0, x1 - x0, y1 - y0);
        } else {
          ctx.strokeStyle = color;
          ctx.lineWidth = 1;
          ctx.strokeRect(x * s + 0.5, y * s + 0.5, Math.max(1, w * s), Math.max(1, h * s));
        }
      }
    }
    slot.drawn = true;
  }

  return {
    name: "canvas",
    reset() {
      paths = new Map();
    },
    mount(slot) {
      slot.canvas = document.createElement("canvas");
      slot.canvas.className = "ink";
      slot.el.appendChild(slot.canvas);
      slot.drawn = false;
    },
    shown(slot) {
      return slot.drawn;
    },
    show(slot) {
      slot.drawn = false;
      if (slot.near) draw(slot);
      return null;
    },
    materialize(slot) {
      if (!slot.drawn) draw(slot);
    },
    release(slot) {
      if (!slot.canvas) return;
      slot.canvas.width = 1;
      slot.canvas.height = 1;
      slot.drawn = false;
    },
    relayout(slots) {
      for (const slot of slots) {
        slot.drawn = false;
        if (slot.near) draw(slot);
      }
    },
  };
};
