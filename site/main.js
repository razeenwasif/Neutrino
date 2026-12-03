import { detector } from './detector.js';

const reduce = matchMedia('(prefers-reduced-motion: reduce)').matches;
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];

// Runs fn every frame only while el is on screen (and the tab is visible).
function onScreenLoop(el, fn) {
  let on = false, raf = 0, vis = false;
  const tick = (now) => { if (!on) return; fn(now); raf = requestAnimationFrame(tick); };
  const sync = () => {
    const want = vis && !document.hidden;
    if (want && !on) { on = true; raf = requestAnimationFrame(tick); }
    if (!want && on) { on = false; cancelAnimationFrame(raf); }
  };
  new IntersectionObserver((es) => { vis = es[0].isIntersecting; sync(); }, { rootMargin: '80px' }).observe(el);
  document.addEventListener('visibilitychange', sync);
}

// ---------- nav ----------
const nav = $('#nav');
const navSync = () => nav.classList.toggle('scrolled', scrollY > 24);
addEventListener('scroll', navSync, { passive: true });
navSync();

// ---------- hero detector ----------
// the line mask would clip the glow on "at home.", so lift it once the lines are up
setTimeout(() => $('.hero-title').classList.add('settled'), reduce ? 0 : 1600);
const hero = $('.hero');
const log = $('#evlog');
const det = detector(hero, {
  reduce,
  onEvent({ n, item, color }) {
    const li = document.createElement('li');
    li.style.setProperty('--c', color);
    li.innerHTML = `<i></i><b>EVT ${String(n).padStart(5, '0')} · ${item.t.toUpperCase()}</b><span>${item.s}</span>`;
    log.prepend(li);
    while (log.children.length > 4) log.lastElementChild.remove();
  },
});
if (det) {
  $('#legend').innerHTML = det.legend.map((l) => `<span style="--c:${l.c}"><i></i>${l.n}</span>`).join('');
  hero.addEventListener('click', (e) => {
    if (e.target.closest('a, button, .evlog, .hero-copy')) return;
    const r = hero.getBoundingClientRect();
    det.fire(e.clientX - r.left, e.clientY - r.top);
  });
  $('#fire').addEventListener('click', () => det.fire());
} else {
  $('.evlog').hidden = true;
  $('.hero-hint').hidden = true;
}

// ---------- reveal on scroll ----------
const revealables = $$('.sec-head, .sec .panel, .ticks, .tabs4, .phone-stage');
revealables.forEach((el) => el.classList.add('rv'));
const io = new IntersectionObserver((es) => {
  for (const e of es) if (e.isIntersecting) { e.target.classList.add('in'); io.unobserve(e.target); }
}, { threshold: 0.12, rootMargin: '0px 0px -6% 0px' });
revealables.forEach((el) => io.observe(el));

// ---------- count-up numbers in the strip ----------
const counters = $$('[data-count]');
const cio = new IntersectionObserver((es) => {
  for (const e of es) {
    if (!e.isIntersecting) continue;
    cio.unobserve(e.target);
    const el = e.target, to = +el.dataset.count, pre = el.dataset.prefix || '', suf = el.dataset.suffix || '';
    if (reduce || to === 0) continue;
    const t0 = performance.now(), dur = 1400;
    const step = (now) => {
      const k = Math.min(1, (now - t0) / dur), v = Math.round(to * (1 - Math.pow(1 - k, 4)));
      el.textContent = pre + v + suf;
      if (k < 1) requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  }
}, { threshold: 0.6 });
counters.forEach((c) => cio.observe(c));

// ---------- benchmark bars (log scale, 1–100 ms) ----------
const lg = (v) => Math.max(0, Math.min(1, Math.log10(v) / 2));
$$('.bench-rows li').forEach((li) => {
  const cs = getComputedStyle(li);
  const v = parseFloat(cs.getPropertyValue('--v')), c = parseFloat(cs.getPropertyValue('--c'));
  li.style.setProperty('--f', lg(v).toFixed(4));
  if (c) li.style.setProperty('--fc', lg(c).toFixed(4));
});
const cacheCard = $('#cachecard');
const bio = new IntersectionObserver((es) => {
  for (const e of es) if (e.isIntersecting) { e.target.classList.add('in'); bio.unobserve(e.target); }
}, { threshold: 0.35 });
bio.observe($('#bench'));
bio.observe(cacheCard);

// ---------- semantic / raw diff ----------
const diffBody = $('.diff-body');
const diffCount = $('#diff-count');
$$('#diff .seg button').forEach((b) => b.addEventListener('click', () => {
  $$('#diff .seg button').forEach((x) => x.setAttribute('aria-selected', String(x === b)));
  const raw = b.dataset.view === 'raw';
  diffBody.dataset.mode = raw ? 'raw' : 'sem';
  diffCount.innerHTML = raw ? 'This diff: <b>18</b> raw lines · 4 to read' : 'This diff: <b>4</b> lines to read · 18 raw';
}));

// ---------- review tour stepping ----------
const tour = $$('.tour-list li');
if (!reduce) {
  let ti = 0;
  onScreenLoop($('.tour'), (() => {
    let last = 0;
    return (now) => {
      if (now - last < 1900) return;
      last = now; ti = (ti + 1) % tour.length;
      tour.forEach((li, i) => li.classList.toggle('on', i === ti));
    };
  })());
}

// ---------- CI timeline playback ----------
const rows = $('.g-rows');
const bars = $$('.g-rows .job, .g-rows .td, .g-rows .frz').map((el) => {
  const cs = getComputedStyle(el);
  return { el, s: parseFloat(cs.getPropertyValue('--s')), d: parseFloat(cs.getPropertyValue('--d')) };
});
const setP = (p) => {
  rows.style.setProperty('--p', p.toFixed(4));
  for (const b of bars) b.el.style.setProperty('--r', Math.max(0, Math.min(1, (p * 100 - b.s) / b.d)).toFixed(4));
};
if (reduce) setP(1);
else {
  setP(0);
  rows.style.setProperty('--ph', '1');
  const CYCLE = 10500, PLAY = 8200;
  let t0 = 0;
  onScreenLoop($('#gantt'), (now) => {
    if (!t0) t0 = now;
    const e = (now - t0) % CYCLE;
    const p = Math.min(1, e / PLAY);
    rows.style.setProperty('--ph', e > PLAY + 1400 ? String(Math.max(0, 1 - (e - PLAY - 1400) / 500)) : '1');
    setP(p);
  });
}

// ---------- iPhone deploy gate ----------
const gate = $('#gate'), gst = $('#gate-st'), note = $('#gate-note');
let gateTimer = 0;
const resetGate = () => { gate.className = 'ph-gate'; gst.textContent = 'Waiting for approval'; note.textContent = 'Try it: approve the deploy.'; };
$('#approve').addEventListener('click', () => {
  clearTimeout(gateTimer);
  gate.className = 'ph-gate scan';
  note.textContent = 'Face ID…';
  gateTimer = setTimeout(() => {
    gate.className = 'ph-gate done';
    gateTimer = setTimeout(() => {
      gate.className = 'ph-gate approved';
      gst.textContent = 'Approved · signed P-256';
      note.textContent = 'Signed with the Secure Enclave. The deploy job runs.';
      gateTimer = setTimeout(resetGate, 5200);
    }, reduce ? 200 : 900);
  }, reduce ? 200 : 1300);
});
$('#decline').addEventListener('click', () => {
  clearTimeout(gateTimer);
  gate.className = 'ph-gate declined';
  gst.textContent = 'Turned down';
  note.textContent = 'Turned down. The job never runs.';
  gateTimer = setTimeout(resetGate, 4200);
});

// ---------- quick start tabs ----------
const qsTabs = $$('.qs-tabs [role="tab"]');
const selectTab = (t) => {
  qsTabs.forEach((x) => {
    const on = x === t;
    x.setAttribute('aria-selected', String(on));
    x.tabIndex = on ? 0 : -1;
    $('#' + x.getAttribute('aria-controls')).hidden = !on;
  });
};
qsTabs.forEach((t, i) => {
  t.tabIndex = i ? -1 : 0;
  t.addEventListener('click', () => selectTab(t));
  t.addEventListener('keydown', (e) => {
    const d = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
    if (!d) return;
    const n = qsTabs[(i + d + qsTabs.length) % qsTabs.length];
    selectTab(n); n.focus();
  });
});

// ---------- copy ----------
$$('[data-copy]').forEach((b) => b.addEventListener('click', async () => {
  try {
    await navigator.clipboard.writeText($('#' + b.dataset.copy).innerText);
    b.textContent = 'Copied';
  } catch { b.textContent = 'Select & copy'; }
  setTimeout(() => (b.textContent = 'Copy'), 1600);
}));
