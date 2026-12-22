pub const MUTATION_COUNTER: &str = r#"(() => {
  if (window.__pcMutInit) return;
  window.__pcMutInit = true;
  window.__pcMut = 0;
  const observeNode = (root) => {
    if (!root) return;
    try {
      new MutationObserver((records) => {
        window.__pcMut += records.length;
      }).observe(root, { childList: true, subtree: true, characterData: true });
    } catch (_) {}
  };
  const origAttach = Element.prototype.attachShadow;
  if (origAttach) {
    Element.prototype.attachShadow = function(init) {
      const sr = origAttach.call(this, init);
      window.__pcMut += 1;
      observeNode(sr);
      return sr;
    };
  }
  if (document.documentElement) {
    observeNode(document.documentElement);
  } else {
    document.addEventListener('DOMContentLoaded', () => observeNode(document.documentElement), { once: true });
  }
})();"#;

pub const MUTATION_READ: &str = "Number(window.__pcMut || 0)";

pub const LOCATION_HREF: &str = "String(location.href || '')";

pub const PAGE_STATE: &str = r#"(() => {
  const isVisible = (el) => {
    if (!el || el.nodeType !== 1) return false;
    const style = window.getComputedStyle(el);
    if (!style || style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') {
      return false;
    }
    const rect = el.getBoundingClientRect();
    return rect.width > 0 || rect.height > 0 || el.getClientRects().length > 0;
  };
  const collectText = (root) => {
    if (!root) return '';
    let out = '';
    const stack = [root];
    while (stack.length > 0) {
      const node = stack.pop();
      if (!node) continue;
      if (node.nodeType === 3) {
        const text = (node.nodeValue || '').trim();
        if (text) out += text + ' ';
      } else if (node.nodeType === 1) {
        const tag = node.tagName;
        if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'NOSCRIPT' || tag === 'TEMPLATE') {
          continue;
        }
        const style = window.getComputedStyle(node);
        if (style && (style.display === 'none' || style.visibility === 'hidden')) {
          continue;
        }
        if (node.shadowRoot) {
          const srChildren = node.shadowRoot.childNodes;
          for (let i = srChildren.length - 1; i >= 0; i--) stack.push(srChildren[i]);
        }
        const children = node.childNodes;
        for (let i = children.length - 1; i >= 0; i--) stack.push(children[i]);
      } else if (node.nodeType === 11) {
        const children = node.childNodes;
        for (let i = children.length - 1; i >= 0; i--) stack.push(children[i]);
      }
    }
    return out.trim();
  };
  const bodyText = document.body ? collectText(document.body) : '';
  const chars = bodyText.length;
  let mount = false;
  if (chars < 300) {
    const mounts = document.querySelectorAll('#root, #app, #__next, #__nuxt, #___gatsby, [data-reactroot], app-root');
    for (const el of mounts) {
      const text = collectText(el);
      if (text.length === 0 && !el.querySelector('svg, canvas, iframe, img, video')) {
        mount = true;
        break;
      }
    }
  }
  let placeholders = false;
  const busy = document.querySelectorAll('[aria-busy="true"], [role="progressbar"]');
  for (const el of busy) {
    if (isVisible(el)) {
      placeholders = true;
      break;
    }
  }
  if (!placeholders) {
    const pattern = /(?:^|[\s_-])(skeleton|shimmer|spinner|loading-indicator|placeholder-glow|placeholder-wave)(?:$|[\s_-])/i;
    const nodes = document.body ? document.body.querySelectorAll('[class], [id]') : [];
    const limit = Math.min(nodes.length, 400);
    for (let i = 0; i < limit; i++) {
      const el = nodes[i];
      const cls = typeof el.className === 'string' ? el.className : '';
      const id = el.id || '';
      if ((pattern.test(cls) || pattern.test(id)) && isVisible(el)) {
        placeholders = true;
        break;
      }
    }
  }
  if (!placeholders && chars > 0 && chars < 40) {
    const lower = bodyText.toLowerCase();
    if (lower === 'loading' || lower === 'loading...' || lower === 'loading…' || lower === 'please wait' || lower === 'please wait...') {
      placeholders = true;
    }
  }
  return { chars, mount, placeholders };
})()"#;

pub fn outer_html_script(max_bytes: u64) -> String {
    format!(
        r#"(() => {{
  const maxBytes = {max_bytes};
  const exceeds = (value) => value.length > maxBytes || (value.length * 3 > maxBytes && new TextEncoder().encode(value).length > maxBytes);
  const docEl = document.documentElement;
  if (!docEl) return {{ tooLarge: false, html: '' }};
  let doctype = '';
  if (document.doctype) {{
    const dt = document.doctype;
    doctype = '<!DOCTYPE ' + dt.name;
    if (dt.publicId) {{
      doctype += ' PUBLIC "' + dt.publicId + '"';
      if (dt.systemId) doctype += ' "' + dt.systemId + '"';
    }} else if (dt.systemId) {{
      doctype += ' SYSTEM "' + dt.systemId + '"';
    }}
    doctype += '>';
  }}
  const shadowRoots = [];
  const collectRoots = (root) => {{
    const stack = [root];
    while (stack.length > 0) {{
      const node = stack.pop();
      if (!node || node.nodeType !== 1) continue;
      if (node.shadowRoot) {{
        shadowRoots.push(node.shadowRoot);
        const srChildren = node.shadowRoot.children;
        for (let i = srChildren.length - 1; i >= 0; i--) stack.push(srChildren[i]);
      }}
      const children = node.children;
      for (let i = children.length - 1; i >= 0; i--) stack.push(children[i]);
    }}
  }};
  collectRoots(docEl);
  let out;
  if (shadowRoots.length > 0 && typeof docEl.getHTML === 'function') {{
    const escapeAttr = (value) => String(value).replace(/&/g, '&amp;').replace(/"/g, '&quot;');
    let openTag = '<' + docEl.tagName.toLowerCase();
    for (const attr of docEl.attributes) {{
      openTag += ' ' + attr.name + '="' + escapeAttr(attr.value) + '"';
    }}
    openTag += '>';
    const inner = docEl.getHTML({{ serializableShadowRoots: true, shadowRoots }});
    out = doctype + openTag + inner + '</' + docEl.tagName.toLowerCase() + '>';
  }} else {{
    out = doctype + docEl.outerHTML;
  }}
  if (exceeds(out)) return {{ tooLarge: true, html: '' }};
  return {{ tooLarge: false, html: out }};
}})()"#
    )
}

pub fn body_text_script(max_bytes: u64) -> String {
    format!(
        r#"(() => {{
  const maxBytes = {max_bytes};
  const exceeds = (value) => value.length > maxBytes || (value.length * 3 > maxBytes && new TextEncoder().encode(value).length > maxBytes);
  if (!document.body) return {{ tooLarge: false, text: '' }};
  const BLOCK_TAGS = new Set([
    'ADDRESS', 'ARTICLE', 'ASIDE', 'BLOCKQUOTE', 'BR', 'DD', 'DETAILS', 'DIALOG', 'DIV',
    'DL', 'DT', 'FIELDSET', 'FIGCAPTION', 'FIGURE', 'FOOTER', 'FORM', 'H1', 'H2', 'H3',
    'H4', 'H5', 'H6', 'HEADER', 'HR', 'LI', 'MAIN', 'NAV', 'OL', 'P', 'PRE', 'SECTION',
    'SUMMARY', 'TABLE', 'TBODY', 'TD', 'TFOOT', 'TH', 'THEAD', 'TR', 'UL'
  ]);
  const SKIP_TAGS = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'SVG']);
  let hasShadow = false;
  const checkShadow = (root) => {{
    const stack = [root];
    while (stack.length > 0) {{
      const node = stack.pop();
      if (!node || node.nodeType !== 1) continue;
      if (node.shadowRoot) {{
        hasShadow = true;
        return;
      }}
      const children = node.children;
      for (let i = children.length - 1; i >= 0; i--) stack.push(children[i]);
    }}
  }};
  checkShadow(document.body);
  let out;
  if (!hasShadow) {{
    out = (document.body.innerText || '').trim();
  }} else {{
    const chunks = [];
    const walk = (node) => {{
      if (!node) return;
      if (node.nodeType === 3) {{
        const text = (node.nodeValue || '').replace(/\s+/g, ' ');
        if (text) chunks.push(text);
        return;
      }}
      if (node.nodeType === 1) {{
        const tag = node.tagName;
        if (SKIP_TAGS.has(tag)) return;
        const style = window.getComputedStyle(node);
        if (style && (style.display === 'none' || style.visibility === 'hidden')) return;
        const isBlock = BLOCK_TAGS.has(tag) || (style && (style.display === 'block' || style.display === 'flex' || style.display === 'grid' || style.display === 'list-item' || style.display === 'table-row'));
        if (isBlock) chunks.push('\n');
        if (node.shadowRoot) {{
          for (const child of node.shadowRoot.childNodes) walk(child);
        }}
        for (const child of node.childNodes) walk(child);
        if (isBlock) chunks.push('\n');
      }} else if (node.nodeType === 11) {{
        for (const child of node.childNodes) walk(child);
      }}
    }};
    walk(document.body);
    out = chunks
      .join('')
      .split('\n')
      .map((line) => line.replace(/\s+/g, ' ').trim())
      .filter((line) => line.length > 0)
      .join('\n');
  }}
  if (exceeds(out)) return {{ tooLarge: true, text: '' }};
  return {{ tooLarge: false, text: out }};
}})()"#
    )
}

pub fn clutter_stripped_text_script(max_bytes: u64) -> String {
    format!(
        r#"(() => {{
  const maxBytes = {max_bytes};
  const exceeds = (value) => value.length > maxBytes || (value.length * 3 > maxBytes && new TextEncoder().encode(value).length > maxBytes);
  if (!document.body) return {{ tooLarge: false, text: '' }};
  const PROTECTED_TAGS = new Set(['HTML', 'BODY', 'MAIN', 'ARTICLE']);
  const BLOCK_TAGS = new Set([
    'ADDRESS', 'ARTICLE', 'ASIDE', 'BLOCKQUOTE', 'BR', 'DD', 'DETAILS', 'DIALOG', 'DIV',
    'DL', 'DT', 'FIELDSET', 'FIGCAPTION', 'FIGURE', 'FOOTER', 'FORM', 'H1', 'H2', 'H3',
    'H4', 'H5', 'H6', 'HEADER', 'HR', 'LI', 'MAIN', 'NAV', 'OL', 'P', 'PRE', 'SECTION',
    'SUMMARY', 'TABLE', 'TBODY', 'TD', 'TFOOT', 'TH', 'THEAD', 'TR', 'UL'
  ]);
  const SKIP_TAGS = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'SVG']);
  const CONSENT_EXACT = new Set([
    'onetrust-consent-sdk', 'onetrust-banner-sdk', 'onetrust-pc-sdk', 'ot-sdk-container',
    'cookiebot', 'cybotcookiebotdialog', 'didomi-host', 'didomi-notice', 'didomi-popup',
    'didomi-consent-popup', 'qc-cmp2-container', 'qc-cmp2-ui', 'sp_message_container',
    'truste_box_overlay', 'trustarc-banner', 'osano-cm-window', 'klaro', 'termly-code-snippet-support',
    'usercentrics-root', 'fc-consent-root', 'evidon-banner', 'cookie-banner', 'cookie_banner',
    'cookie-consent', 'cookie_consent', 'cookie-notice', 'cookie_notice', 'cookie-modal',
    'cookie_modal', 'cookie-wall', 'cookie_wall', 'cookie-bar', 'cookie_bar', 'cookie-popup',
    'cookie_popup', 'consent-banner', 'consent_banner', 'consent-modal', 'consent_modal',
    'consent-dialog', 'consent_dialog', 'consent-wall', 'consent_wall', 'gdpr-banner',
    'gdpr-modal', 'gdpr-consent', 'cc-banner', 'cc-window'
  ]);
  const AD_EXACT = new Set([
    'adsbygoogle', 'ad-slot', 'ad_slot', 'adslot', 'ad-banner', 'ad_banner',
    'ad-unit', 'ad_unit', 'ad-container', 'ad_container', 'ad-wrapper', 'ad_wrapper',
    'google-ad', 'google_ad', 'dfp-ad', 'dfp_ad', 'advertisement', 'sponsored-ad',
    'taboola', 'outbrain'
  ]);
  const AD_PREFIXES = ['div-gpt-ad', 'google_ads_iframe', 'gpt-ad-', 'dfp-ad-', 'taboola-', 'outbrain-'];
  const CONSENT_PREFIXES = ['onetrust-', 'ot-sdk-', 'cybotcookiebot', 'sp_message_container', 'qc-cmp2-', 'osano-cm-'];
  const SIGNIN_EXACT = new Set([
    'signin-modal', 'sign-in-modal', 'login-modal', 'login-wall', 'auth-modal',
    'paywall-modal', 'signup-modal', 'sign-up-modal', 'registration-wall'
  ]);
  const tokensOf = (el) => {{
    const out = [];
    if (el.id) out.push(el.id.trim().toLowerCase());
    if (el.classList && el.classList.length > 0) {{
      for (const cls of el.classList) out.push(cls.trim().toLowerCase());
    }}
    return out;
  }};
  const isStateWrapperToken = (token) => (
    token.endsWith('-open') || token.endsWith('-opened') || token.endsWith('-active') ||
    token.endsWith('-locked') || token.endsWith('-noscroll')
  );
  const isClutter = (el) => {{
    if (!el || el.nodeType !== 1) return false;
    const tag = el.tagName;
    if (PROTECTED_TAGS.has(tag)) return false;
    if (tag === 'INS' && el.classList && el.classList.contains('adsbygoogle')) return true;
    if (
      el.hasAttribute('data-ad-slot') ||
      el.hasAttribute('data-ad-unit') ||
      el.hasAttribute('data-google-query-id') ||
      el.hasAttribute('data-gpt-ad') ||
      el.hasAttribute('data-ad-client')
    ) {{
      return true;
    }}
    const tokens = tokensOf(el);
    let tokenMatched = false;
    for (const token of tokens) {{
      if (!token || isStateWrapperToken(token)) continue;
      if (CONSENT_EXACT.has(token) || AD_EXACT.has(token) || SIGNIN_EXACT.has(token)) {{
        tokenMatched = true;
        break;
      }}
      if (CONSENT_PREFIXES.some((prefix) => token.startsWith(prefix))) {{
        tokenMatched = true;
        break;
      }}
      if (AD_PREFIXES.some((prefix) => token.startsWith(prefix))) {{
        tokenMatched = true;
        break;
      }}
    }}
    if (tokenMatched) {{
      if (el.querySelector && el.querySelector('main, article')) return false;
      return true;
    }}
    const role = (el.getAttribute('role') || '').toLowerCase();
    const ariaModal = (el.getAttribute('aria-modal') || '').toLowerCase();
    const ariaLabel = (el.getAttribute('aria-label') || '').toLowerCase();
    if (role === 'dialog' || role === 'alertdialog' || ariaModal === 'true') {{
      if (el.querySelector && el.querySelector('main, article')) return false;
      const sample = ((ariaLabel + ' ' + (el.innerText || '')).slice(0, 1200)).toLowerCase();
      if (
        /\b(cookie|cookies|consent|privacy preferences|manage preferences|accept all|reject all)\b/.test(sample) ||
        /\b(sign in to continue|log in to continue|create a free account to continue|subscribe to continue reading)\b/.test(sample)
      ) {{
        return true;
      }}
    }}
    return false;
  }};
  const chunks = [];
  const walk = (node) => {{
    if (!node) return;
    if (node.nodeType === 3) {{
      const text = (node.nodeValue || '').replace(/\s+/g, ' ');
      if (text) chunks.push(text);
      return;
    }}
    if (node.nodeType === 1) {{
      const tag = node.tagName;
      if (SKIP_TAGS.has(tag)) return;
      const style = window.getComputedStyle(node);
      if (style && (style.display === 'none' || style.visibility === 'hidden')) return;
      if (isClutter(node)) return;
      const isBlock = BLOCK_TAGS.has(tag) || (style && (style.display === 'block' || style.display === 'flex' || style.display === 'grid' || style.display === 'list-item' || style.display === 'table-row'));
      if (isBlock) chunks.push('\n');
      if (node.shadowRoot) {{
        for (const child of node.shadowRoot.childNodes) walk(child);
      }}
      for (const child of node.childNodes) walk(child);
      if (isBlock) chunks.push('\n');
    }} else if (node.nodeType === 11) {{
      for (const child of node.childNodes) walk(child);
    }}
  }};
  walk(document.body);
  const out = chunks
    .join('')
    .split('\n')
    .map((line) => line.replace(/\s+/g, ' ').trim())
    .filter((line) => line.length > 0)
    .join('\n');
  if (exceeds(out)) return {{ tooLarge: true, text: '' }};
  return {{ tooLarge: false, text: out }};
}})()"#
    )
}

pub const CONTENT_IFRAMES: &str = r#"(() => {
  const AD_HOSTS = [
    'doubleclick.net', 'googlesyndication.com', 'googleadservices.com',
    'adnxs.com', 'criteo.', 'rubiconproject.', 'pubmatic.', 'amazon-adsystem.',
    'taboola.', 'outbrain.', 'safeframe', 'privacymanager.', 'sourcepoint.',
    'consensu.org', 'cookiebot.com'
  ];
  const seen = new Set();
  const iframes = [];
  const scan = (root) => {
    const stack = [root];
    while (stack.length > 0 && iframes.length < 50) {
      const node = stack.pop();
      if (!node || node.nodeType !== 1) continue;
      if (node.tagName === 'IFRAME') {
        const raw = (node.getAttribute('src') || node.src || '').trim();
        if (raw && !raw.startsWith('about:') && !raw.startsWith('javascript:') && !raw.startsWith('data:')) {
          const style = window.getComputedStyle(node);
          const rect = node.getBoundingClientRect();
          if (
            (!style || (style.display !== 'none' && style.visibility !== 'hidden')) &&
            rect.width >= 100 &&
            rect.height >= 50
          ) {
            try {
              const resolved = new URL(raw, document.baseURI || location.href).href;
              const host = new URL(resolved).hostname.toLowerCase();
              const blocked = AD_HOSTS.some((bad) => host.includes(bad));
              if (!blocked && !seen.has(resolved)) {
                seen.add(resolved);
                iframes.push(resolved);
              }
            } catch (_) {}
          }
        }
      }
      if (node.shadowRoot) {
        const srChildren = node.shadowRoot.children;
        for (let i = srChildren.length - 1; i >= 0; i--) stack.push(srChildren[i]);
      }
      const children = node.children;
      for (let i = children.length - 1; i >= 0; i--) stack.push(children[i]);
    }
  };
  if (document.body) scan(document.body);
  return { iframes, inspected: true };
})()"#;
