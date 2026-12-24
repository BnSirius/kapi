(() => {
  const canvas = document.getElementById("ascii-canvas");
  if (!canvas) return;

  const ctx = canvas.getContext("2d", { alpha: true });
  if (!ctx) return;

  const GLYPHS = [" ", "·", ":", "+", "*", "#"];
  const CELL_W = 14;
  const CELL_H = 16;

  const motionQuery = window.matchMedia("(prefers-reduced-motion: reduce)");

  let width = 0;
  let height = 0;
  let dpr = 1;
  let cols = 0;
  let rows = 0;

  let rafId = 0;
  let lastTs = 0;
  let time = 0;

  // Damped pointer state in CSS pixels
  const pointer = {
    x: -9999,
    y: -9999,
    targetX: -9999,
    targetY: -9999,
    vx: 0,
    vy: 0,
    energy: 0,
    active: false,
  };

  function resize() {
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    width = window.innerWidth;
    height = window.innerHeight;
    canvas.width = Math.max(1, Math.floor(width * dpr));
    canvas.height = Math.max(1, Math.floor(height * dpr));
    canvas.style.width = `${width}px`;
    canvas.style.height = `${height}px`;
    cols = Math.ceil(width / CELL_W) + 1;
    rows = Math.ceil(height / CELL_H) + 1;

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.font = '500 11px "JetBrains Mono", ui-monospace, monospace';
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
  }

  function onPointerMove(event) {
    const nx = event.clientX;
    const ny = event.clientY;
    if (!pointer.active) {
      pointer.x = nx;
      pointer.y = ny;
      pointer.active = true;
    }
    const dx = nx - pointer.targetX;
    const dy = ny - pointer.targetY;
    pointer.targetX = nx;
    pointer.targetY = ny;

    const speed = Math.min(Math.hypot(dx, dy), 90);
    pointer.energy = Math.min(1.35, pointer.energy + speed * 0.014);
  }

  function onPointerLeave() {
    pointer.active = false;
  }

  function clamp(val, min, max) {
    return val < min ? min : val > max ? max : val;
  }

  function renderFrame(dt) {
    time += dt;

    // Smoothly damp pointer towards target
    if (pointer.active) {
      const prevX = pointer.x;
      const prevY = pointer.y;
      const follow = 1 - Math.exp(-12 * dt);
      pointer.x += (pointer.targetX - pointer.x) * follow;
      pointer.y += (pointer.targetY - pointer.y) * follow;
      pointer.vx = (pointer.x - prevX) / Math.max(dt, 0.001);
      pointer.vy = (pointer.y - prevY) / Math.max(dt, 0.001);
    }
    pointer.energy *= Math.exp(-2.8 * dt);

    ctx.clearRect(0, 0, width, height);

    const invW = 1 / Math.max(width, 1);
    const invH = 1 / Math.max(height, 1);
    const rippleRadius = 210 + pointer.energy * 95;
    const rippleRadiusSq = rippleRadius * rippleRadius;

    for (let r = 0; r < rows; r++) {
      const y = r * CELL_H + CELL_H * 0.5;
      const ny = y * invH;

      for (let c = 0; c < cols; c++) {
        const x = c * CELL_W + CELL_W * 0.5;
        const nx = x * invW;

        // Ambient multi-octave wave field
        const w1 = Math.sin(nx * 5.2 + time * 0.55 + Math.cos(ny * 3.8 - time * 0.35));
        const w2 = Math.cos(ny * 6.4 - time * 0.42 + nx * 2.7);
        const w3 = Math.sin((nx + ny) * 4.1 + time * 0.28);
        let field = (w1 * 0.46 + w2 * 0.34 + w3 * 0.2 + 1) * 0.5;

        // Pointer proximity + velocity ripple
        let boost = 0;
        if (pointer.active || pointer.energy > 0.02) {
          const dx = x - pointer.x;
          const dy = y - pointer.y;
          const distSq = dx * dx + dy * dy;
          if (distSq < rippleRadiusSq) {
            const dist = Math.sqrt(distSq);
            const falloff = 1 - dist / rippleRadius;
            const ripple = Math.sin(dist * 0.065 - time * 6.5) * 0.5 + 0.5;
            boost = falloff * falloff * (0.42 + pointer.energy * 0.48 * ripple);
          }
        }

        // Soften density behind central hero headline zone for >= 7:1 readability
        const cx = (nx - 0.5) / 0.34;
        const cy = (ny - 0.28) / 0.22;
        const centerDist = Math.sqrt(cx * cx + cy * cy);
        const centerMask = clamp((centerDist - 0.25) / 0.85, 0.18, 1);

        // Gentle vertical fade near bottom of viewport
        const edgeMask = clamp(1 - Math.max(0, ny - 0.72) * 1.8, 0.25, 1);

        const intensity = clamp((field * 0.72 + boost) * centerMask * edgeMask, 0, 1);
        const glyphIdx = Math.min(GLYPHS.length - 1, Math.floor(intensity * GLYPHS.length));
        const ch = GLYPHS[glyphIdx];
        if (ch === " ") continue;

        // Color blend across teal (#2dd4bf), violet (#a78bfa), and cool silver (#b4c2d8)
        const hueWave = Math.sin(nx * 3.1 - ny * 2.4 + time * 0.22) * 0.5 + 0.5;
        let rCol;
        let gCol;
        let bCol;

        if (boost > 0.2) {
          // Brighten toward crisp teal-silver near pointer
          rCol = Math.round(45 + boost * 115);
          gCol = Math.round(212 + boost * 28);
          bCol = Math.round(191 + boost * 44);
        } else if (hueWave < 0.55) {
          // Teal to silver
          const t = hueWave / 0.55;
          rCol = Math.round(45 + (180 - 45) * t * 0.55);
          gCol = Math.round(212 + (194 - 212) * t * 0.55);
          bCol = Math.round(191 + (216 - 191) * t * 0.55);
        } else {
          // Soft violet to teal
          const t = (hueWave - 0.55) / 0.45;
          rCol = Math.round(167 + (45 - 167) * t * 0.5);
          gCol = Math.round(139 + (212 - 139) * t * 0.5);
          bCol = Math.round(250 + (191 - 250) * t * 0.5);
        }

        const alpha = clamp(0.06 + intensity * 0.28 + boost * 0.34, 0.04, 0.62);
        ctx.fillStyle = `rgba(${rCol}, ${gCol}, ${bCol}, ${alpha.toFixed(3)})`;
        ctx.fillText(ch, x, y);
      }
    }
  }

  function tick(ts) {
    if (document.hidden || motionQuery.matches) {
      rafId = 0;
      return;
    }
    if (!lastTs) lastTs = ts;
    const dt = Math.min((ts - lastTs) / 1000, 0.05);
    lastTs = ts;

    renderFrame(dt);
    rafId = window.requestAnimationFrame(tick);
  }

  function start() {
    if (motionQuery.matches) {
      if (rafId) {
        window.cancelAnimationFrame(rafId);
        rafId = 0;
      }
      renderFrame(0);
      return;
    }
    if (!document.hidden && !rafId) {
      lastTs = 0;
      rafId = window.requestAnimationFrame(tick);
    }
  }

  function onVisibilityChange() {
    if (document.hidden) {
      if (rafId) {
        window.cancelAnimationFrame(rafId);
        rafId = 0;
      }
    } else {
      start();
    }
  }

  resize();
  window.addEventListener("resize", resize, { passive: true });
  window.addEventListener("pointermove", onPointerMove, { passive: true });
  window.addEventListener("pointerleave", onPointerLeave, { passive: true });
  document.addEventListener("visibilitychange", onVisibilityChange);
  if (typeof motionQuery.addEventListener === "function") {
    motionQuery.addEventListener("change", start);
  }

  function pulseFrom(target) {
    if (motionQuery.matches || !target || typeof target.getBoundingClientRect !== "function") return;
    const rect = target.getBoundingClientRect();
    pointer.x = rect.left + rect.width * 0.5;
    pointer.y = rect.top + rect.height * 0.5;
    pointer.targetX = pointer.x;
    pointer.targetY = pointer.y;
    pointer.energy = 1.45;
  }

  window.kapiAsciiPulse = pulseFrom;

  start();
})();
