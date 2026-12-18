// Runs in every frame at script-context creation, before any page script.
// `query(classes, ids)` is a native function (Rust, renderer process) that
// returns the generic hide selectors matching new classes/ids; it is only
// reachable through this closure, not from page globals.
(function (query, css, generic) {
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
})
