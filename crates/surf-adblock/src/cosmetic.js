// Runs in every frame at script-context creation, before any page script.
// `query(classes, ids)` is a native function (Rust, renderer process) that
// returns the generic hide selectors matching new classes/ids; it is only
// reachable through this closure, not from page globals.
(function (query, css, generic, procedural) {
  'use strict';
  const sheet = new CSSStyleSheet();
  const rule = (sel) => sel + '{display:none!important}';
  // One rule per selector: an invalid selector only drops its own rule.
  sheet.replaceSync(css.map(rule).join('\n'));
  const adopt = () => {
    const doc = document;
    if (!doc.adoptedStyleSheets.includes(sheet)) {
      doc.adoptedStyleSheets = [...doc.adoptedStyleSheets, sheet];
    }
  };
  adopt();
  if (procedural && procedural.length) proceduralFilters(procedural);
  if (!generic) return;

  const seenClasses = new Set();
  const seenIds = new Set();
  let classes = [];
  let ids = [];
  const collect = (el) => {
    const id = el.id;
    if (id && !seenIds.has(id)) { seenIds.add(id); ids.push(id); }
    const list = el.classList;
    if (list) for (const c of list) {
      if (!seenClasses.has(c)) { seenClasses.add(c); classes.push(c); }
    }
  };
  const scan = (node) => {
    if (node.nodeType !== 1) return;
    collect(node);
    for (const el of node.querySelectorAll('[id],[class]')) collect(el);
  };
  const flush = () => {
    if (classes.length === 0 && ids.length === 0) return;
    const selectors = query(classes, ids);
    classes = [];
    ids = [];
    for (const sel of selectors) {
      try { sheet.insertRule(rule(sel), sheet.cssRules.length); } catch (e) { }
    }
    adopt();
  };
  // Mutation callbacks run before rendering, so matches are hidden before paint.
  new MutationObserver((mutations) => {
    for (const m of mutations) {
      if (m.type === 'attributes') collect(m.target);
      else for (const n of m.addedNodes) scan(n);
    }
    flush();
  }).observe(document, {
    childList: true, subtree: true, attributes: true, attributeFilter: ['class', 'id'],
  });

  // Procedural filters and filters with an action, as the engine gives
  // them: {selector: [{type, arg}...], action: {type, arg} | null}.
  // A plain selector with a style goes in the style sheet (before paint);
  // the rest is applied now and again when the page changes.
  function proceduralFilters(filters) {
    const live = [];
    for (const f of filters) {
      const ops = f.selector || [];
      const action = f.action || null;
      const plain = ops.length === 1 && ops[0].type === 'css-selector';
      if (plain && action && action.type === 'style') {
        try { sheet.insertRule(ops[0].arg + '{' + action.arg + '}', sheet.cssRules.length); } catch (e) { }
        continue;
      }
      if (plain && !action) {
        try { sheet.insertRule(rule(ops[0].arg), sheet.cssRules.length); } catch (e) { }
        continue;
      }
      live.push(f);
    }
    adopt();
    if (live.length === 0) return;

    // `/regex/flags` or plain text (uBO's argument forms)
    const matcher = (arg) => {
      const m = /^\/(.+)\/([imsu]*)$/.exec(arg);
      if (m) {
        try { const re = new RegExp(m[1], m[2]); return (s) => re.test(s); } catch (e) { return () => false; }
      }
      return (s) => s.includes(arg);
    };
    const exact = (arg) => {
      const m = /^\/(.+)\/([imsu]*)$/.exec(arg);
      if (m) {
        try { const re = new RegExp(m[1], m[2]); return (s) => re.test(s); } catch (e) { return () => false; }
      }
      return (s) => s === arg;
    };
    const unquote = (s) => s.trim().replace(/^(["'])(.*)\1$/, '$2');
    const all = (root, sel) => {
      try { return Array.from(root.querySelectorAll(sel)); } catch (e) { return []; }
    };
    const step = {
      'css-selector': (nodes, arg, first) => first
        ? all(document, arg)
        : nodes.flatMap((n) => all(n, ':scope ' + arg)),
      'has-text': (nodes, arg) => { const t = matcher(arg); return nodes.filter((n) => t(n.textContent || '')); },
      'min-text-length': (nodes, arg) => nodes.filter((n) => (n.textContent || '').length >= Number(arg)),
      'matches-path': (nodes, arg) => (matcher(arg)(location.pathname + location.search) ? nodes : []),
      'matches-attr': (nodes, arg) => {
        const eq = arg.indexOf('=');
        const name = matcher(unquote(eq < 0 ? arg : arg.slice(0, eq)));
        const value = eq < 0 ? null : exact(unquote(arg.slice(eq + 1)));
        return nodes.filter((n) => Array.from(n.attributes || [])
          .some((a) => name(a.name) && (value === null || value(a.value))));
      },
      'matches-css': (nodes, arg) => css_(nodes, arg, null),
      'matches-css-before': (nodes, arg) => css_(nodes, arg, '::before'),
      'matches-css-after': (nodes, arg) => css_(nodes, arg, '::after'),
      'upward': (nodes, arg) => {
        const n = Number(arg);
        const up = Number.isInteger(n) && n > 0
          ? (el) => { let e = el; for (let i = 0; i < n && e; i++) e = e.parentElement; return e; }
          : (el) => { try { return el.parentElement && el.parentElement.closest(arg); } catch (e) { return null; } };
        return Array.from(new Set(nodes.map(up).filter(Boolean)));
      },
      'xpath': (nodes, arg, first) => {
        const out = [];
        for (const root of first ? [document] : nodes) {
          try {
            const r = document.evaluate(arg, root, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null);
            for (let i = 0; i < r.snapshotLength; i++) {
              const n = r.snapshotItem(i);
              if (n.nodeType === 1) out.push(n);
            }
          } catch (e) { }
        }
        return out;
      },
    };
    function css_(nodes, arg, pseudo) {
      const colon = arg.indexOf(':');
      if (colon < 0) return [];
      const prop = arg.slice(0, colon).trim();
      const value = exact(arg.slice(colon + 1).trim());
      return nodes.filter((n) => value(getComputedStyle(n, pseudo).getPropertyValue(prop)));
    }
    const select = (ops) => {
      let nodes = [];
      for (let i = 0; i < ops.length; i++) {
        const f = step[ops[i].type];
        if (!f) return [];
        nodes = f(nodes, ops[i].arg, i === 0);
        if (nodes.length === 0) return nodes;
      }
      return nodes;
    };
    const declarations = (text) => text.split(';').map((d) => d.trim()).filter(Boolean).map((d) => {
      const c = d.indexOf(':');
      let value = d.slice(c + 1).trim();
      const important = /!\s*important$/.test(value);
      if (important) value = value.replace(/!\s*important$/, '').trim();
      return [d.slice(0, c).trim(), value, important ? 'important' : ''];
    });
    const act = (el, action) => {
      if (!action) { el.style.setProperty('display', 'none', 'important'); return; }
      switch (action.type) {
        case 'remove': el.remove(); break;
        case 'style': for (const [p, v, i] of declarations(action.arg)) el.style.setProperty(p, v, i); break;
        case 'remove-attr':
          for (const a of action.arg.split('|')) if (el.hasAttribute(a)) el.removeAttribute(a);
          break;
        case 'remove-class':
          for (const c of action.arg.split('|')) if (el.classList.contains(c)) el.classList.remove(c);
          break;
      }
    };
    let busy = false;
    const run = () => {
      busy = true;
      for (const f of live) for (const el of select(f.selector || [])) act(el, f.action || null);
      // our own changes are no news
      observer.takeRecords();
      busy = false;
    };
    let timer = 0;
    const later = () => {
      if (busy || timer) return;
      timer = setTimeout(() => { timer = 0; run(); }, 150);
    };
    const observer = new MutationObserver(later);
    // attributes too: pages put back what remove-attr/-class take away
    const watch = () => observer.observe(document, { childList: true, subtree: true, attributes: true, characterData: true });
    watch();
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', run, { once: true });
    run();
  }
})
