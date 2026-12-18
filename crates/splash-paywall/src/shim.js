// What BPC's page scripts expect of the extension (chrome.runtime), backed
// by SplashBrowser: its background script's answers to getExtFetch and
// getExtSrc (a fetch the browser makes, without cookies and without the
// page's CORS limits), refreshCurrentTab and custom_domain.
//
// (fetchNative, flexNative, data, version) -> { api, start }
(function (fetchNative, flexNative, data, version) {
  const listeners = [];
  const deliver = (message) => setTimeout(() => {
    for (const f of listeners) {
      try { f(message, {}); } catch (e) { console.warn('Bypass Paywalls:', e); }
    }
  });
  const request = (url, options, done) => {
    options = options || {};
    let headers = '{}';
    try { headers = JSON.stringify(options.headers || {}); } catch (e) {}
    fetchNative(String(url), String(options.method || 'GET'), headers, options.body ? String(options.body) : '',
      (ok, text) => done(ok, String(text || '')));
  };
  const nested = (obj, key) => {
    if (key in obj) return obj[key];
    let value = obj;
    for (const k of key.split('.')) {
      value = value[k];
      if (value === undefined) break;
    }
    return value;
  };
  const extFetch = (d) => {
    d.html = '';
    request(d.url, d.options, (ok, text) => {
      if (!ok) return;
      if (d.json_key) {
        try { d.html = nested(JSON.parse(text), d.json_key); } catch (e) { console.warn(e); }
      } else {
        d.html = text;
      }
      deliver({ msg: 'showExtFetch', data: d });
    });
  };
  const extSrc = (d) => {
    d.html = '';
    let hops = 0;
    const send = () => deliver({ msg: 'showExtSrc', data: d });
    const get = () => {
      const src = d.url_src || d.url;
      request(src, { headers: d.headers }, (ok, html) => {
        if (!ok) { d.blocked = true; return send(); }
        if (d.url.startsWith('https://archive.') && src.includes('/https')) {
          if (html.includes('<div class="TEXT-BLOCK"') && hops++ < 3) {
            try {
              d.url_src = html.split('<div class="TEXT-BLOCK"')[1].split('</div>')[0].split('href="')[1].split('"')[0];
              return get();
            } catch (e) {}
          }
          html = '';
        }
        if (html) {
          try {
            if (d.base64) {
              html = decodeURIComponent(escape(atob(html)));
              d.selector_source = 'body';
            }
            const article = new DOMParser().parseFromString(html, 'text/html').querySelector(d.selector_source);
            d.html = article ? article.outerHTML : '';
          } catch (e) { console.warn(e); }
        }
        send();
      });
    };
    get();
  };
  const api = {
    runtime: {
      id: 'splash-paywall',
      getManifest: () => ({ key: 'splash', name: 'Bypass Paywalls Clean', version, manifest_version: 3 }),
      onMessage: { addListener: (f) => listeners.push(f), removeListener: () => {} },
      sendMessage: (m) => {
        if (!m || typeof m !== 'object') return Promise.resolve();
        const d = m.data || {};
        switch (m.request) {
          case 'getExtFetch': extFetch(d); break;
          case 'getExtSrc': extSrc(d); break;
          case 'refreshCurrentTab': location.reload(); break;
          case 'custom_domain': if (d.domain) flexNative(String(d.domain), String(d.group || ''), d.nofix ? 1 : 0); break;
        }
        return Promise.resolve();
      },
    },
    storage: { local: { get: () => {}, set: () => {} }, onChanged: { addListener: () => {} } },
  };
  let last = location.href;
  const start = () => {
    if (data) deliver({ msg: 'bg2cs', data });
    // pages that change their address themselves (BPC runs again 500 ms
    // after a tab's address changes)
    const changed = () => {
      if (location.href === last) return;
      last = location.href;
      setTimeout(() => { if (data) deliver({ msg: 'bg2cs', data }); }, 500);
    };
    for (const name of ['pushState', 'replaceState']) {
      const original = history[name];
      history[name] = function () {
        const r = original.apply(this, arguments);
        changed();
        return r;
      };
    }
    addEventListener('popstate', changed);
  };
  return { api, start };
})
