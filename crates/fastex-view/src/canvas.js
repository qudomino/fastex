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

  let shapes = new Map();
  let images = new Map();

  function shape(d) {
    let p = shapes.get(d);
    if (p === undefined) {
      p = new Path2D(d);
      shapes.set(d, p);
    }
    return p;
  }

  function image(id, slot) {
    let img = images.get(id);
    if (img === undefined) {
      img = new Image();
      img.waiting = new Set();
      img.onload = () => {
        for (const waiting of img.waiting) {
          waiting.drawn = false;
          if (waiting.near) draw(waiting);
        }
        img.waiting.clear();
      };
      img.src = "image/" + id;
      images.set(id, img);
    }
    if (!img.complete) img.waiting.add(slot);
    return img.complete && img.naturalWidth ? img : null;
  }

  function paint(ctx, v) {
    if (!v.grad) return v.f;
    const g = v.grad, [x0, y0, x1, y1] = g.p;
    const gradient = g.radial ? ctx.createRadialGradient(x0, y0, 0, x1, y1, g.r) : ctx.createLinearGradient(x0, y0, x1, y1);
    for (const [t, c] of g.stops) gradient.addColorStop(t, c);
    return gradient;
  }

  // The tile is drawn at the size that it has on the canvas.
  function pattern(ctx, slot, { m, w, h, vectors }) {
    const t = ctx.getTransform().multiply(new DOMMatrix(m));
    const pixels = (length, scale) => Math.min(4096, Math.max(1, Math.round(length * scale)));
    const canvas = document.createElement("canvas");
    canvas.width = pixels(w, Math.hypot(t.a, t.b));
    canvas.height = pixels(h, Math.hypot(t.c, t.d));
    drawVectors(canvas.getContext("2d"), slot, new DOMMatrix().scale(canvas.width / w, canvas.height / h), vectors);
    const repeated = ctx.createPattern(canvas, "repeat");
    repeated.setTransform(new DOMMatrix(m).scale(w / canvas.width, h / canvas.height));
    return repeated;
  }

  // The opacities that a mask gives to what is drawn on `target`.
  function softMask(target, slot, origin, { m, w, h, brightness, vectors }) {
    const canvas = document.createElement("canvas");
    canvas.width = target.width;
    canvas.height = target.height;
    const ctx = canvas.getContext("2d", { willReadFrequently: brightness });
    if (brightness) ctx.fillRect(0, 0, canvas.width, canvas.height);
    drawVectors(ctx, slot, origin.multiply(new DOMMatrix(m)), vectors);
    if (brightness) {
      const pixels = ctx.getImageData(0, 0, canvas.width, canvas.height), p = pixels.data;
      for (let i = 0; i < p.length; i += 4) p[i + 3] = 0.3 * p[i] + 0.59 * p[i + 1] + 0.11 * p[i + 2];
      ctx.putImageData(pixels, 0, 0);
    }
    return canvas;
  }

  const opacity = value => value === undefined ? 1 : value;

  function stroke(ctx, p, st, so) {
    ctx.globalAlpha = opacity(so);
    ctx.strokeStyle = st.c;
    const t = ctx.getTransform();
    ctx.lineWidth = st.w || 1 / Math.sqrt(Math.abs(t.a * t.d - t.b * t.c));
    ctx.lineCap = ["butt", "round", "square"][st.cap] || "butt";
    ctx.lineJoin = ["miter", "round", "bevel"][st.join] || "miter";
    ctx.miterLimit = Math.max(1, st.ml);
    ctx.setLineDash(st.dash);
    ctx.lineDashOffset = st.off;
    ctx.stroke(p);
  }

  // `origin` maps the origin of the vectors' matrices to pixels.
  function drawVectors(target, slot, origin, list) {
    const groups = [];
    let ctx = target;
    for (const v of list) {
      if (v.group === "start") {
        groups.push({ ctx, opacity: opacity(v.fo), mask: v.mask });
        const canvas = document.createElement("canvas");
        canvas.width = target.canvas.width;
        canvas.height = target.canvas.height;
        ctx = canvas.getContext("2d");
        continue;
      }
      if (v.group === "end") {
        const drawn = ctx.canvas, outside = groups.pop();
        if (outside.mask) {
          ctx.setTransform(1, 0, 0, 1, 0, 0);
          ctx.globalCompositeOperation = "destination-in";
          ctx.drawImage(softMask(drawn, slot, origin, outside.mask), 0, 0);
        }
        ctx = outside.ctx;
        ctx.save();
        ctx.setTransform(1, 0, 0, 1, 0, 0);
        ctx.globalAlpha = outside.opacity;
        ctx.drawImage(drawn, 0, 0);
        ctx.restore();
        continue;
      }
      const place = m => ctx.setTransform(origin.multiply(new DOMMatrix(m)));
      ctx.save();
      for (const c of v.clips) {
        place(c.m);
        ctx.clip(shape(c.d), c.eo ? "evenodd" : "nonzero");
      }
      place(v.m);
      ctx.globalAlpha = opacity(v.fo);
      if (v.glyph) {
        const font = model.fonts.get(v.glyph[0]);
        const p = font && path(font.face, v.glyph[1]);
        if (p) {
          const m = font.m;
          ctx.transform(m[0], m[1], m[2], m[3], 0, 0);
          if (v.fill !== null) {
            ctx.fillStyle = v.f;
            ctx.fill(p);
          }
          if (v.stroke) stroke(ctx, p, v.stroke, v.so);
        }
      } else if (v.rect) {
        ctx.fillStyle = v.f;
        ctx.fillRect(0, 0, v.rect[0], v.rect[1]);
      } else if (v.outline) {
        ctx.strokeStyle = v.f;
        ctx.lineWidth = 13107;
        ctx.strokeRect(0, 0, v.outline[0], v.outline[1]);
      } else if (v.image) {
        const img = image(v.image[0], slot);
        if (img) ctx.drawImage(img, 0, 0, v.image[1], v.image[2]);
      } else {
        const p = shape(v.d);
        if (v.fill !== null) {
          ctx.fillStyle = v.pattern ? pattern(ctx, slot, v.pattern) : paint(ctx, v);
          ctx.fill(p, v.fill ? "evenodd" : "nonzero");
        }
        if (v.stroke) stroke(ctx, p, v.stroke, v.so);
      }
      ctx.restore();
    }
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
      const { items, colors, vectors } = model.runs.get(key);
      for (let i = 0; i < items.length; i += 6) {
        const kind = items[i];
        const color = colors[items[i + 5]];
        if (kind === 3) {
          drawVectors(ctx, slot, new DOMMatrix([s, 0, 0, s, s * ox, s * oy]), vectors[items[i + 1]]);
          continue;
        }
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
      shapes = new Map();
      images = new Map();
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
