/* Physis shared navigation + tooltips.
 *
 * Every per-domain page loads this file. It injects a slim nav strip with
 * links to the other domains and turns any element carrying `data-tip` into a
 * hover/focus tooltip. No build step, no dependency.
 */
(function () {
  const PAGES = [
    { slug: 'workbench', label: 'Workbench', tip: 'Evidence workbench: explore, graph, timeline, judge, plan, data' },
    { slug: 'world', label: 'World', tip: 'Evidence console: objects, relations, timeline, provenance' },
    { slug: 'globe', label: 'Globe', tip: 'Globe lens: an embedded globe app — no engine token, no keys, no store access' },
    { slug: 'evidence', label: 'Evidence', tip: 'Engine evidence projection and ontology mapping proposals; not an authority' },
    { slug: 'ops', label: 'Ops', tip: 'Master console: map, pipelines, route, timeline, corrections' },
    { slug: 'distribution', label: 'Distribution', tip: "God's-eye store map and ranked visit actions" },
    { slug: 'people', label: 'People', tip: 'Sales reps, staff, workload, tasks and delegation' },
    { slug: 'catalogue', label: 'Catalogue', tip: 'Products, prices, discounts — edit append-only' },
    { slug: 'plan', label: 'Plan', tip: 'Derived sales/distribution/HR/ad plan from the log' },
    { slug: 'docs', label: 'Docs', tip: 'Document ingestion console (text now, spreadsheets via CLI)' },
    { slug: 'graph', label: 'Graph', tip: 'Editable knowledge graph: nodes, corrections, asserted links' },
    { slug: 'code', label: 'Code', tip: 'Terminal + coding harnesses inside Physis (gated)' },
    { slug: 'control', label: 'Control', tip: 'Read-only mission control: queue, three-valued gates, Lab, fleet, next action' },
    { slug: 'settings', label: 'Settings', tip: 'Local settings: LLM provider keys, defaults, test question' },
    { slug: 'industrial', label: 'Industrial', tip: 'Machines, meters and constraints' },
    { slug: 'osint', label: 'OSINT', tip: 'Flights, vessels, satellites, quakes, fires, cameras' },
    { slug: 'compliance', label: 'Compliance', tip: 'Sanctions lists and screening' },
    { slug: 'cyber', label: 'Cyber', tip: 'Hosts, ports, CVEs' },
    { slug: 'health', label: 'Health', tip: 'Phase-4 clinical scaffold (partner-gated)' }
  ];
  const here = (location.pathname.match(/\/ui\/([a-z-]+)/) || [])[1] || '';

  const style = document.createElement('style');
  style.textContent = `
  .physis-nav{display:flex;flex-wrap:wrap;gap:2px;align-items:center;padding:4px 10px;
    background:#0B1220;border-bottom:1px solid #1E293B;font-family:"Fira Code",ui-monospace,monospace;
    font-size:11px;position:relative;z-index:50}
  .physis-nav b{color:#38BDF8;margin-right:8px;letter-spacing:.08em}
  .physis-nav a{color:#94A3B8;text-decoration:none;padding:3px 7px;border-radius:4px}
  .physis-nav a:hover,.physis-nav a:focus-visible{background:#1E293B;color:#F8FAFC;outline:none}
  .physis-nav a[aria-current]{background:#0E7490;color:#F8FAFC}
  .physis-tip{position:fixed;z-index:9999;max-width:300px;background:#1E293B;color:#F8FAFC;
    border:1px solid #334155;border-radius:6px;padding:6px 8px;font:11px/1.5 "Fira Code",monospace;
    pointer-events:none;display:none;box-shadow:0 8px 28px rgba(0,0,0,.55)}
  `;
  document.head.appendChild(style);

  const nav = document.createElement('nav');
  nav.className = 'physis-nav';
  nav.setAttribute('aria-label', 'Physis domains');
  nav.innerHTML = '<b>PHYSIS</b>' + PAGES.map(p => {
    const current = p.slug === here ? ' aria-current="page"' : '';
    return `<a href="/ui/${p.slug}"${current} data-tip="${p.tip.replace(/"/g, '&quot;')}">${p.label}</a>`;
  }).join('');
  document.body.insertBefore(nav, document.body.firstChild);
  // Only evidence navigation context crosses surfaces, never engine auth or arbitrary URL parameters.
  nav.querySelectorAll('a').forEach(link => link.addEventListener('click', () => {
    const slug = link.getAttribute('href').match(/^\/ui\/([a-z-]+)/)?.[1];
    if (!['world', 'globe'].includes(slug)) return;
    const contextLink = document.getElementById('openGlobe') || document.getElementById('openWorld');
    const source = new URL(contextLink ? contextLink.href : location.href);
    const params = new URLSearchParams();
    for (const key of ['subject', 'asof', 'clearance', 'seq']) {
      if (source.searchParams.has(key)) params.set(key, source.searchParams.get(key));
    }
    link.href = '/ui/' + slug + (params.size ? '?' + params : '');
  }));

  const tip = document.createElement('div');
  tip.className = 'physis-tip';
  tip.setAttribute('role', 'tooltip');
  document.body.appendChild(tip);
  let raf = 0;
  function show(el) {
    const text = el.getAttribute('data-tip') || el.getAttribute('title');
    if (!text) return;
    tip.textContent = text;
    tip.style.display = 'block';
  }
  function place(el, x, y) {
    cancelAnimationFrame(raf);
    raf = requestAnimationFrame(() => {
      const pad = 12;
      let left = x + pad, top = y + pad;
      const r = tip.getBoundingClientRect();
      if (left + r.width > innerWidth - 8) left = x - r.width - pad;
      if (top + r.height > innerHeight - 8) top = y - r.height - pad;
      tip.style.left = Math.max(8, left) + 'px';
      tip.style.top = Math.max(8, top) + 'px';
    });
  }
  document.addEventListener('mouseover', e => {
    const el = e.target.closest('[data-tip],[title]');
    if (!el) { tip.style.display = 'none'; return; }
    show(el); place(el, e.clientX, e.clientY);
  });
  document.addEventListener('mousemove', e => {
    if (tip.style.display === 'block') place(e.target.closest('[data-tip],[title]') || document.body, e.clientX, e.clientY);
  });
  document.addEventListener('mouseout', e => {
    if (!e.relatedTarget || !e.relatedTarget.closest?.('[data-tip],[title]')) tip.style.display = 'none';
  });
  document.addEventListener('focusin', e => {
    const el = e.target.closest('[data-tip],[title]');
    if (!el) return;
    show(el);
    const r = el.getBoundingClientRect();
    place(el, r.left, r.bottom);
  });
  document.addEventListener('focusout', () => { tip.style.display = 'none'; });
  document.addEventListener('keydown', e => { if (e.key === 'Escape') tip.style.display = 'none'; });
})();
