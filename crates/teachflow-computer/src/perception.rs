//! Perception Engine — DOM snapshot, accessibility merge, region detection and
//! interface classification.
//!
//! The browser adapter evaluates [`SNAPSHOT_JS`] in the page, which walks the
//! DOM including open shadow roots and same-origin iframes, assigns fresh
//! element refs (`e1`, `e2`, ...) stored in a page-global `Map` (no DOM
//! attributes are mutated), and returns a compact raw snapshot. This module
//! converts that raw snapshot (plus optional accessibility tree data and a
//! screenshot reference) into the typed [`Observation`] used by the rest of
//! the system.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use teachflow_core::permissions::is_security_challenge_text;
use teachflow_core::types::*;

/// JavaScript evaluated in the page to produce a raw snapshot.
///
/// It installs two helpers on `window` used by the browser adapter:
///  - `window.__tfEnsureVisible(ref)` scrolls the element into view and returns
///    its fresh top-level viewport bounds and metadata.
///  - `window.__tfAbsRect(el, chain)` computes top-level bounds including
///    same-origin iframe offsets.
pub const SNAPSHOT_JS: &str = r###"(() => {
  try {
    const MAX_ELEMENTS = 300;
    const MAX_NODES = 7000;
    const refs = new Map();
    const meta = new Map();
    window.__tfRefs = refs;
    window.__tfMeta = meta;

    const absRect = (el, chain) => {
      let r;
      try { r = el.getBoundingClientRect(); } catch (e) { return { x: 0, y: 0, width: 0, height: 0 }; }
      let x = r.left, y = r.top;
      if (chain && chain.length) {
        for (const f of chain) {
          try {
            const fr = f.getBoundingClientRect();
            x += fr.left + (f.clientLeft || 0);
            y += fr.top + (f.clientTop || 0);
          } catch (e) {}
        }
      }
      return { x: x, y: y, width: r.width, height: r.height };
    };
    window.__tfAbsRect = absRect;
    window.__tfEnsureVisible = (ref) => {
      const el = refs.get(ref);
      if (!el) return { ok: false, error: 'element ref not found; observe again before acting' };
      const m = meta.get(ref) || {};
      try { el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' }); }
      catch (e) { try { el.scrollIntoView(); } catch (e2) {} }
      const b = absRect(el, m.chain || []);
      return { ok: true, x: b.x, y: b.y, width: b.width, height: b.height, label: m.label || '', role: m.role || '', secret: !!m.secret, challenge: !!m.challenge };
    };

    const clean = (s, max) => {
      if (s === null || s === undefined) return '';
      let t = String(s).replace(/\s+/g, ' ').trim();
      if (t.length > max) t = t.slice(0, max);
      return t;
    };
    const norm = (s) => String(s || '').replace(/\s+/g, ' ').trim().toLowerCase();
    const doc = document;
    const rootEl = doc.documentElement;
    const bodyEl = doc.body;
    const fullTextRaw = bodyEl ? (bodyEl.innerText || bodyEl.textContent || '') : '';
    const fullTextNorm = fullTextRaw.replace(/[ \t]+/g, ' ').replace(/\n{3,}/g, '\n\n').trim();
    const textExcerpt = clean(fullTextRaw, 6000);
    const textFull = fullTextNorm.slice(0, 20000);
    const lowerPageText = (fullTextRaw || '').toLowerCase().slice(0, 5000);

    const CHALLENGE_MARKERS = ['captcha', 'recaptcha', 'hcaptcha', 'turnstile', 'cloudflare', 'cf-challenge', 'challenge-platform', "verify you are human", "verify you are a human", "i'm not a robot", "i am not a robot", "are you a robot", 'checking your browser', 'just a moment', 'أنا لست روبوت', 'لست روبوت', 'تحقق من أنك بشري'];
    const SECRET_MARKERS = ['password', 'passcode', 'one-time', 'one time', 'otp', '2fa', 'verification code', 'security code', 'cvv', 'cvc', 'card number', 'credit card', 'كلمة المرور', 'كلمة السر', 'رمز التحقق', 'رمز الدخول', 'رمز التحقق الثنائي'];

    const INTERACTIVE_SELECTOR = [
      'a[href]', 'button', 'input:not([type="hidden"])', 'select', 'textarea', 'summary',
      '[contenteditable=""]', '[contenteditable="true"]', '[contenteditable="plaintext-only"]',
      '[role="button"]', '[role="link"]', '[role="textbox"]', '[role="searchbox"]', '[role="combobox"]',
      '[role="checkbox"]', '[role="radio"]', '[role="switch"]', '[role="menuitem"]', '[role="menuitemcheckbox"]',
      '[role="menuitemradio"]', '[role="tab"]', '[role="option"]', '[role="slider"]', '[role="spinbutton"]',
      '[tabindex]:not([tabindex="-1"])'
    ].join(',');
    const SEMANTIC_SELECTOR = 'h1,h2,h3,[role="heading"],[role="dialog"],[role="alertdialog"],dialog,[role="alert"],[role="status"]';
    const LANDMARK_SELECTOR = 'header,nav,aside,main,footer,dialog,[role="banner"],[role="navigation"],[role="complementary"],[role="main"],[role="contentinfo"],[role="dialog"],[role="alertdialog"],[role="region"],[role="form"],[role="search"]';

    const roleOf = (el) => {
      let explicit = (el.getAttribute('role') || '').trim().toLowerCase().split(/\s+/)[0];
      if (explicit) {
        if (explicit === 'menuitemcheckbox' || explicit === 'menuitemradio') return 'menuitem';
        if (explicit === 'spinbutton') return 'textbox';
        return explicit;
      }
      const tag = el.tagName.toLowerCase();
      if (tag === 'a') return el.hasAttribute('href') ? 'link' : 'button';
      if (tag === 'button' || tag === 'summary') return 'button';
      if (tag === 'select') return (el.multiple || el.size > 1) ? 'listbox' : 'combobox';
      if (tag === 'textarea') return 'textbox';
      if (tag === 'input') {
        const t = (el.getAttribute('type') || 'text').toLowerCase();
        if (['submit', 'button', 'reset', 'image'].indexOf(t) >= 0) return 'button';
        if (t === 'checkbox') return 'checkbox';
        if (t === 'radio') return 'radio';
        if (t === 'file') return 'file';
        if (t === 'range') return 'slider';
        if (t === 'search') return 'searchbox';
        return 'textbox';
      }
      if (el.isContentEditable) return 'textbox';
      if (tag === 'h1' || tag === 'h2' || tag === 'h3') return 'heading';
      if (tag === 'dialog') return 'dialog';
      return 'generic';
    };

    const visibleOf = (el) => {
      let r;
      try { r = el.getBoundingClientRect(); } catch (e) { return false; }
      if (r.width < 1 || r.height < 1) return false;
      let cs;
      try { cs = getComputedStyle(el); } catch (e) { return true; }
      if (!cs) return true;
      if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return false;
      if (parseFloat(cs.opacity || '1') === 0) return false;
      return true;
    };

    const labelOf = (el) => {
      const aria = el.getAttribute('aria-label');
      if (aria && aria.trim()) return clean(aria, 140);
      const labelledby = el.getAttribute('aria-labelledby');
      if (labelledby) {
        const d = el.ownerDocument || doc;
        const parts = labelledby.split(/\s+/).map((id) => {
          const n = d.getElementById(id);
          return n ? (n.innerText || n.textContent || '') : '';
        }).filter(Boolean);
        if (parts.length) return clean(parts.join(' '), 140);
      }
      if (el.labels && el.labels.length) {
        const t = Array.from(el.labels).map((l) => l.innerText || l.textContent || '').join(' ');
        if (t.trim()) return clean(t, 140);
      }
      const title = el.getAttribute('title');
      if (title && title.trim()) return clean(title, 140);
      const tag = el.tagName.toLowerCase();
      if (tag === 'input' || tag === 'textarea' || tag === 'select') {
        const ph = el.getAttribute('placeholder');
        if (ph && ph.trim()) return clean(ph, 140);
        const alt = el.getAttribute('alt');
        if (alt && alt.trim()) return clean(alt, 140);
        const name = el.getAttribute('name');
        if (name && name.trim()) return clean(name, 80);
        return '';
      }
      const text = el.innerText || el.textContent || '';
      if (text && text.trim()) return clean(text, 140);
      const img = el.querySelector ? el.querySelector('img[alt]') : null;
      if (img) return clean(img.getAttribute('alt'), 140);
      return '';
    };

    const secretOf = (el) => {
      const tag = el.tagName.toLowerCase();
      const type = (el.getAttribute('type') || '').toLowerCase();
      if (tag === 'input' && type === 'password') return true;
      const ac = (el.getAttribute('autocomplete') || '').toLowerCase();
      if (ac.indexOf('one-time-code') >= 0 || ac.indexOf('cc-number') >= 0 || ac.indexOf('cc-csc') >= 0 || ac.indexOf('cc-exp') >= 0 || ac.indexOf('current-password') >= 0 || ac.indexOf('new-password') >= 0) return true;
      const hay = [el.getAttribute('name'), el.id, el.getAttribute('placeholder'), el.getAttribute('aria-label'), el.getAttribute('autocomplete')].filter(Boolean).join(' ').toLowerCase();
      return SECRET_MARKERS.some((m) => hay.indexOf(m) >= 0);
    };

    const challengeOf = (el, chain) => {
      const hay = [el.id, (el.className && typeof el.className === 'string') ? el.className : '', el.getAttribute('name'), el.getAttribute('src'), el.getAttribute('title'), el.getAttribute('aria-label')].filter(Boolean).join(' ').toLowerCase();
      if (CHALLENGE_MARKERS.some((m) => hay.indexOf(m) >= 0)) return true;
      if (chain && chain.length) {
        for (const f of chain) {
          const src = (f.getAttribute('src') || '').toLowerCase();
          if (src && (src.indexOf('recaptcha') >= 0 || src.indexOf('hcaptcha') >= 0 || src.indexOf('turnstile') >= 0 || src.indexOf('challenges.cloudflare.com') >= 0 || src.indexOf('captcha') >= 0)) return true;
        }
      }
      if (el.parentElement) {
        const pt = (el.parentElement.innerText || '').slice(0, 300).toLowerCase();
        if (pt.indexOf('captcha') >= 0 || pt.indexOf("i'm not a robot") >= 0 || pt.indexOf('are you a robot') >= 0 || pt.indexOf('verify you are human') >= 0) return true;
      }
      return false;
    };

    // What a sign-up form wants in a field.
    const identifierOf = (el) => {
      if (!el || !el.getAttribute) return null;
      const tag = el.tagName.toLowerCase();
      if (tag !== 'input' && tag !== 'textarea') return null;
      const type = (el.getAttribute('type') || 'text').toLowerCase();
      if (['password', 'hidden', 'checkbox', 'radio', 'submit', 'button', 'file'].indexOf(type) >= 0) return null;
      const ac = (el.getAttribute('autocomplete') || '').toLowerCase();
      if (type === 'email' || ac === 'email') return 'email';
      if (type === 'tel' || ac === 'tel' || ac === 'tel-national') return 'phone';
      const hay = norm([el.getAttribute('name'), el.id, el.getAttribute('placeholder'), el.getAttribute('aria-label'), ac, labelOf(el)].filter(Boolean).join(' '));
      if (ac === 'username' || /user ?name|login ?name|pseudo|identifiant|اسم المستخدم/.test(hay)) return 'username';
      if (/e-?mail|courriel|بريد/.test(hay)) return 'email';
      if (/first.?name|given.?name|prénom|الاسم الأول/.test(hay)) return 'first_name';
      if (/last.?name|surname|family.?name|nom de famille|اسم العائلة/.test(hay)) return 'last_name';
      if (/phone|mobile|tel|هاتف|جوال/.test(hay)) return 'phone';
      if (/full.?name|your name|display name|^name$|\bname\b|الاسم|nom complet/.test(hay)) return 'full_name';
      return null;
    };

    // Would activating this control submit a form that is not a search?
    const submitsForm = (el) => {
      const tag = el.tagName.toLowerCase();
      const type = (el.getAttribute('type') || (tag === 'button' ? 'submit' : '')).toLowerCase();
      if (!((tag === 'button' && type === 'submit') || (tag === 'input' && (type === 'submit' || type === 'image')))) return false;
      const form = el.form;
      if (!form) return false;
      if ((form.getAttribute('role') || '').toLowerCase() === 'search') return false;
      if (form.closest && form.closest('[role="search"],search')) return false;
      return !form.querySelector('input[type="search"],[role="searchbox"]');
    };

    const contextOf = (el) => {
      const bits = [];
      const d = el.ownerDocument || doc;
      const described = el.getAttribute('aria-describedby');
      if (described) {
        const parts = described.split(/\s+/).map((id) => { const n = d.getElementById(id); return n ? (n.innerText || n.textContent || '') : ''; }).filter(Boolean);
        if (parts.length) bits.push(clean(parts.join(' '), 100));
      }
      const fieldset = el.closest ? el.closest('fieldset') : null;
      if (fieldset) {
        const lg = fieldset.querySelector('legend');
        if (lg) bits.push(clean(lg.innerText || lg.textContent || '', 80));
      }
      const dlg = el.closest ? el.closest('dialog,[role="dialog"],[role="alertdialog"]') : null;
      if (dlg) {
        const l = dlg.getAttribute('aria-label');
        if (l) bits.push(clean(l, 80));
      }
      const land = el.closest ? el.closest('header,nav,aside,main,footer,section,[role="banner"],[role="navigation"],[role="complementary"],[role="main"],[role="contentinfo"],[role="region"]') : null;
      if (land) {
        const l = land.getAttribute('aria-label');
        if (l) bits.push(clean(l, 80));
        else if (land.tagName.toLowerCase() === 'section') {
          const h = land.querySelector('h1,h2,h3,h4');
          if (h) bits.push(clean(h.innerText || h.textContent || '', 80));
        }
      }
      return bits.length ? clean(bits.join(' | '), 200) : null;
    };

    const candidates = [];
    const regions = [];
    const regionSeen = new Set();
    const notifications = [];
    const errors = [];
    let modal = false;
    let challengeFound = false;
    let hasPasswordField = false;
    let hasMedia = false;
    let order = 0;
    let visited = 0;

    const pushUnique = (list, text, max) => {
      if (!text) return;
      if (list.length >= 6) return;
      if (list.indexOf(text) >= 0) return;
      list.push(text.slice(0, max));
    };

    const walk = (root, chain) => {
      let nodes;
      try { nodes = root.querySelectorAll('*'); } catch (e) { return; }
      for (const el of nodes) {
        visited += 1;
        if (visited > MAX_NODES) return;
        const tag = el.tagName ? el.tagName.toLowerCase() : '';
        if (tag === 'script' || tag === 'style' || tag === 'noscript' || tag === 'template') continue;
        try {
          if (tag === 'iframe' || tag === 'frame') {
            const src = (el.getAttribute('src') || '').toLowerCase();
            if (src.indexOf('recaptcha') >= 0 || src.indexOf('hcaptcha') >= 0 || src.indexOf('turnstile') >= 0 || src.indexOf('challenges.cloudflare.com') >= 0 || src.indexOf('captcha') >= 0) {
              challengeFound = true;
            }
            let d = null;
            try { d = el.contentDocument; } catch (e) { d = null; }
            if (d) walk(d, chain.concat([el]));
          }
          if (el.shadowRoot) walk(el.shadowRoot, chain);

          // Landmarks / regions.
          if (el.matches && el.matches(LANDMARK_SELECTOR) && visibleOf(el)) {
            const role = (el.getAttribute('role') || '').trim().toLowerCase() || tag;
            const name = clean(el.getAttribute('aria-label') || '', 60) || ({ header: 'header', nav: 'navigation', aside: 'aside', main: 'main content', footer: 'footer', dialog: 'dialog', form: 'form', section: 'section' }[tag] || role);
            const key = name + '|' + role;
            if (!regionSeen.has(key) && regions.length < 24) {
              regionSeen.add(key);
              regions.push({ name: name, role: role, bounds: absRect(el, chain) });
            }
            if ((tag === 'dialog' || role === 'dialog' || role === 'alertdialog' || el.getAttribute('aria-modal') === 'true') && visibleOf(el)) {
              modal = true;
            }
          }

          const isInteractive = el.matches && el.matches(INTERACTIVE_SELECTOR);
          const isSemantic = el.matches && el.matches(SEMANTIC_SELECTOR);
          if (!isInteractive && !isSemantic) continue;
          if (!visibleOf(el)) continue;

          const role = roleOf(el);
          if (tag === 'input' && (el.getAttribute('type') || '').toLowerCase() === 'password') hasPasswordField = true;
          if (tag === 'video' || tag === 'audio') hasMedia = true;

          const bounds = absRect(el, chain);
          const inViewport = bounds.x + bounds.width > 0 && bounds.y + bounds.height > 0 && bounds.x < window.innerWidth && bounds.y < window.innerHeight;
          const text = (tag === 'input' || tag === 'textarea' || tag === 'select') ? '' : clean(el.innerText || el.textContent || '', 200);
          const secret = secretOf(el);
          const challenge = challengeOf(el, chain);
          if (challenge) challengeFound = true;
          let label = labelOf(el);
          if (role === 'heading' || role === 'dialog' || role === 'alert' || role === 'status') label = clean(label, 140);
          let value = null;
          if (tag === 'input' || tag === 'textarea' || tag === 'select') {
            if (!secret && typeof el.value === 'string') value = clean(el.value, 200);
          }
          let checked = null;
          if (role === 'checkbox' || role === 'radio' || role === 'switch') {
            if (role === 'switch') checked = el.getAttribute('aria-checked') === 'true';
            else checked = !!el.checked;
          }
          let selected = null;
          if (tag === 'option') selected = !!el.selected;
          else if (role === 'tab') selected = el.getAttribute('aria-selected') === 'true';
          let expanded = null;
          const exp = el.getAttribute('aria-expanded');
          if (exp === 'true') expanded = true;
          else if (exp === 'false') expanded = false;
          const readonly = !!(el.readOnly || el.getAttribute('aria-readonly') === 'true');
          let enabled = true;
          if (el.disabled === true) enabled = false;
          if (el.getAttribute && el.getAttribute('aria-disabled') === 'true') enabled = false;
          try { if (el.matches && el.matches(':disabled')) enabled = false; } catch (e) {}
          const placeholder = el.getAttribute ? el.getAttribute('placeholder') : null;
          const href = (tag === 'a' && el.href) ? String(el.href) : null;
          const src = (tag === 'img' || tag === 'video' || tag === 'audio' || tag === 'source') ? (el.currentSrc || el.src || null) : null;
          let ctx = contextOf(el);
          if (challenge) ctx = (ctx ? ctx + ' | ' : '') + 'CAPTCHA / ANTI-BOT CHALLENGE CONTROL';
          if (submitsForm(el)) {
            ctx = (ctx ? ctx + ' | ' : '') + 'submits a form';
            const words = norm((el.innerText || el.value || el.getAttribute('aria-label') || ''));
            if (/^(log ?in|login|sign ?in|sign ?up|register|create( an| your)? account|join|continue|next|متابعة|دخول|تسجيل الدخول|إنشاء حساب)$/.test(words)) ctx += ' login control';
          }
          if (secret) ctx = (ctx ? ctx + ' | ' : '') + 'secret field (user must fill manually)';
          if (role === 'alert' || role === 'status') {
            const t = clean(el.innerText || el.textContent || '', 160);
            if (role === 'alert') {
              pushUnique(notifications, t, 160);
              if (/error|fail|invalid|denied|خطأ|فشل|غير صالح/i.test(t)) pushUnique(errors, t, 160);
            } else {
              pushUnique(notifications, t, 160);
            }
          }
          candidates.push({
            el: el,
            chain: chain,
            order: order++,
            interactive: isInteractive,
            semantic: isSemantic,
            inViewport: inViewport,
            data: {
              role: role,
              label: label || '',
              text: text,
              value: value,
              placeholder: placeholder ? clean(placeholder, 100) : null,
              href: href,
              src: src,
              tag: tag,
              inputType: (tag === 'input') ? ((el.getAttribute('type') || 'text').toLowerCase()) : null,
              bounds: bounds,
              visible: true,
              enabled: enabled,
              checked: checked,
              selected: selected,
              expanded: expanded,
              readonly: readonly,
              secret: secret,
              challenge: challenge,
              identifier: identifierOf(el),
              context: ctx
            }
          });
        } catch (e) {}
      }
    };

    walk(doc, []);

    // Also scan the top document for challenge iframes that were skipped.
    try {
      const iframes = doc.querySelectorAll('iframe');
      for (const f of iframes) {
        const src = (f.getAttribute('src') || '').toLowerCase();
        if (src.indexOf('recaptcha') >= 0 || src.indexOf('hcaptcha') >= 0 || src.indexOf('turnstile') >= 0 || src.indexOf('challenges.cloudflare.com') >= 0) challengeFound = true;
      }
    } catch (e) {}
    // A challenge page is nearly empty. A long page that mentions Cloudflare or
    // CAPTCHAs is an article, not a challenge.
    if (!challengeFound && fullTextRaw.length < 1500 && CHALLENGE_MARKERS.some((m) => lowerPageText.indexOf(m) >= 0)) challengeFound = true;

    // Errors from the DOM even without alert roles.
    try {
      const errEls = doc.querySelectorAll('[class*="error"],[class*="Error"],[id*="error"],[data-error]');
      let count = 0;
      for (const e of errEls) {
        if (count >= 4) break;
        if (!visibleOf(e)) continue;
        const t = clean(e.innerText || e.textContent || '', 160);
        if (t && t.length > 2 && /error|fail|invalid|denied|خطأ|فشل/i.test(t)) { pushUnique(errors, t, 160); count++; }
      }
    } catch (e) {}

    // Priority: visible interactive in viewport, interactive, semantic, rest.
    const prio = (c) => {
      if (c.interactive && c.inViewport) return 0;
      if (c.interactive) return 1;
      if (c.semantic && c.inViewport) return 2;
      return 3;
    };
    candidates.sort((a, b) => (prio(a) - prio(b)) || (a.order - b.order));
    const chosen = candidates.slice(0, MAX_ELEMENTS);

    const outElements = [];
    let idx = 0;
    for (const c of chosen) {
      idx += 1;
      const ref = 'e' + idx;
      refs.set(ref, c.el);
      const d = c.data;
      meta.set(ref, { label: d.label, role: d.role, secret: d.secret, challenge: d.challenge, chain: c.chain });
      const item = Object.assign({ ref: ref }, d);
      outElements.push(item);
    }

    let selectedText = '';
    try { selectedText = clean(String(window.getSelection ? window.getSelection().toString() : ''), 200); } catch (e) {}
    let loading = doc.readyState !== 'complete';
    try { if (doc.querySelector('[aria-busy="true"]')) loading = true; } catch (e) {}

    return {
      url: String(location.href || ''),
      title: clean(doc.title || '', 200),
      viewport: { width: window.innerWidth || 0, height: window.innerHeight || 0 },
      scroll: { x: window.scrollX || 0, y: window.scrollY || 0 },
      elements: outElements,
      regions: regions,
      state: {
        loading: loading,
        modal: modal,
        authChallenge: challengeFound,
        hasPasswordField: hasPasswordField,
        hasMedia: hasMedia,
        hasUnsaved: false,
        selectedText: selectedText || null,
        notifications: notifications,
        errors: errors
      },
      textExcerpt: textExcerpt,
      textFull: textFull,
      documentTextLength: fullTextRaw.length,
      candidateCount: candidates.length,
      truncated: candidates.length > chosen.length
    };
  } catch (err) {
    return { error: String((err && err.stack) || err), url: String(location.href || ''), title: String(document.title || ''), elements: [], regions: [], viewport: { width: 0, height: 0 }, scroll: { x: 0, y: 0 }, state: {}, textExcerpt: '', textFull: '', documentTextLength: 0 };
  }
})()"###;

// ---------------------------------------------------------------------------
// Raw snapshot types (mirrors SNAPSHOT_JS output)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RawSnapshot {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub viewport: Viewport,
    #[serde(default)]
    pub scroll: ScrollOffset,
    #[serde(default)]
    pub elements: Vec<RawElement>,
    #[serde(default)]
    pub regions: Vec<RawRegion>,
    #[serde(default)]
    pub state: RawState,
    #[serde(default)]
    pub text_excerpt: String,
    #[serde(default)]
    pub text_full: String,
    #[serde(default)]
    pub document_text_length: usize,
    #[serde(default)]
    pub candidate_count: usize,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RawElement {
    #[serde(rename = "ref")]
    pub ref_id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub src: Option<String>,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub input_type: Option<String>,
    #[serde(default)]
    pub bounds: Bounds,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub checked: Option<bool>,
    #[serde(default)]
    pub selected: Option<bool>,
    #[serde(default)]
    pub expanded: Option<bool>,
    #[serde(default)]
    pub readonly: bool,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub challenge: bool,
    #[serde(default)]
    pub identifier: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RawRegion {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub bounds: Bounds,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RawState {
    #[serde(default)]
    pub loading: bool,
    #[serde(default)]
    pub modal: bool,
    #[serde(default)]
    pub auth_challenge: bool,
    #[serde(default)]
    pub has_password_field: bool,
    #[serde(default)]
    pub has_media: bool,
    #[serde(default)]
    pub has_unsaved: bool,
    #[serde(default)]
    pub selected_text: Option<String>,
    #[serde(default)]
    pub notifications: Vec<String>,
    #[serde(default)]
    pub errors: Vec<String>,
}

// ---------------------------------------------------------------------------
// Accessibility tree merge
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AxSummary {
    pub summary: Vec<String>,
    pub headings: Vec<String>,
    pub alerts: Vec<String>,
    pub has_dialog: bool,
    pub has_alert: bool,
    pub node_count: usize,
}

impl AxSummary {
    /// Parse the result of `Accessibility.getFullAXTree`.
    pub fn from_cdp(value: &serde_json::Value) -> Self {
        let mut out = AxSummary::default();
        let Some(nodes) = value.get("nodes").and_then(|n| n.as_array()) else {
            return out;
        };
        out.node_count = nodes.len();
        let interesting = [
            "heading",
            "button",
            "link",
            "dialog",
            "alertdialog",
            "alert",
            "textbox",
            "searchbox",
            "combobox",
            "navigation",
            "main",
            "banner",
            "contentinfo",
            "form",
            "tab",
            "menuitem",
            "checkbox",
            "radio",
            "switch",
            "status",
        ];
        for node in nodes {
            if node.get("ignored").and_then(|v| v.as_bool()).unwrap_or(false) {
                continue;
            }
            let role = node
                .get("role")
                .and_then(|r| r.get("value"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let name = node
                .get("name")
                .and_then(|r| r.get("value"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let name: String = name.chars().take(140).collect();
            match role {
                "dialog" | "alertdialog" => {
                    out.has_dialog = true;
                    if !name.is_empty() {
                        out.summary.push(format!("{role}: \"{name}\""));
                    }
                }
                "alert" => {
                    out.has_alert = true;
                    if !name.is_empty() {
                        out.alerts.push(name.clone());
                        out.summary.push(format!("alert: \"{name}\""));
                    }
                }
                "heading" => {
                    if !name.is_empty() {
                        out.headings.push(name.clone());
                        out.summary.push(format!("heading: \"{name}\""));
                    }
                }
                other if interesting.contains(&other) && !name.is_empty() => {
                    out.summary.push(format!("{other}: \"{name}\""));
                }
                _ => {}
            }
        }
        out.summary.truncate(40);
        out.headings.truncate(20);
        out.alerts.truncate(6);
        out
    }
}

// ---------------------------------------------------------------------------
// Observation building
// ---------------------------------------------------------------------------

fn clean_text(text: &str, max: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max {
        collapsed
    } else {
        collapsed.chars().take(max).collect()
    }
}

fn sha256_prefix(text: &str, len: usize) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let hex = format!("{:x}", hasher.finalize());
    hex.chars().take(len).collect()
}

/// Compute the structural content hash used for repeated-state detection.
pub fn compute_content_hash(
    url: &str,
    title: &str,
    text_full: &str,
    elements: &[UIElement],
) -> String {
    let mut material = String::new();
    material.push_str(url);
    material.push('\n');
    material.push_str(title);
    material.push('\n');
    let normalized: String = text_full.split_whitespace().collect::<Vec<_>>().join(" ");
    material.push_str(&normalized);
    material.push('\n');
    for element in elements.iter().filter(|e| e.visible) {
        material.push_str(&element.role);
        material.push(':');
        material.push_str(&element.label);
        material.push(':');
        if let Some(value) = &element.value {
            if !element.secret {
                material.push_str(value);
            }
        }
        material.push(';');
    }
    sha256_prefix(&material, 20)
}

fn heuristic_region(bounds: &Bounds, viewport: &Viewport) -> String {
    let width = if viewport.width > 0.0 { viewport.width } else { 1280.0 };
    let height = if viewport.height > 0.0 { viewport.height } else { 800.0 };
    let (cx, cy) = bounds.center();
    if cy < 72.0 {
        return "top-bar".to_string();
    }
    if cx < 240.0 && bounds.width <= 260.0 && bounds.height > 120.0 {
        return "left-sidebar".to_string();
    }
    if cx > width - 300.0 && bounds.width <= 320.0 && bounds.height > 200.0 {
        return "right-sidebar".to_string();
    }
    if cy > height - 90.0 && bounds.height <= 120.0 {
        return "footer".to_string();
    }
    "main-content".to_string()
}

fn assign_region(bounds: &Bounds, raw_regions: &[UIRegion], viewport: &Viewport) -> String {
    let mut best: Option<(&str, f64)> = None;
    for region in raw_regions {
        if region.bounds.area() <= 0.0 {
            continue;
        }
        if region.bounds.contains(bounds) {
            let area = region.bounds.area();
            if best.map(|(_, a)| area < a).unwrap_or(true) {
                best = Some((region.name.as_str(), area));
            }
        }
    }
    match best {
        Some((name, _)) if !name.is_empty() => name.to_string(),
        _ => heuristic_region(bounds, viewport),
    }
}

fn classify_page(
    url: &str,
    title: &str,
    raw: &RawSnapshot,
    elements: &[UIElement],
    page_state: &PageState,
) -> InterfaceType {
    let url_lower = url.to_lowercase();
    let title_lower = title.to_lowercase();
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
        .unwrap_or_default();

    if page_state.auth_challenge {
        return InterfaceType::Authentication;
    }
    if raw.state.has_password_field {
        return InterfaceType::Authentication;
    }
    let login_url = ["/login", "/signin", "/sign-in", "/auth", "/oauth", "/sso", "/session/new"]
        .iter()
        .any(|p| url_lower.contains(p));
    if login_url && !raw.state.has_password_field {
        // Login landing pages without a password field (e.g. choose account).
        if elements.iter().any(|e| {
            e.visible
                && e.is_interactive()
                && {
                    let l = e.label.to_lowercase();
                    l.contains("sign in") || l.contains("log in") || l.contains("login") || l.contains("تسجيل الدخول")
                }
        }) {
            return InterfaceType::Authentication;
        }
    }

    if host.contains("chatgpt.com")
        || host.contains("chat.openai.com")
        || host.contains("gemini.google.com")
        || host.contains("claude.ai")
        || host.contains("chat.deepseek.com")
        || host.contains("perplexity.ai")
    {
        return InterfaceType::Chat;
    }
    if host.contains("docs.google.com") && url_lower.contains("/document") {
        return InterfaceType::DocumentEditor;
    }
    if host.contains("docs.google.com") && url_lower.contains("/spreadsheets") {
        return InterfaceType::Spreadsheet;
    }
    if host.contains("drive.google.com") {
        return InterfaceType::FileManager;
    }
    if raw.state.has_media {
        return InterfaceType::MediaPlayer;
    }

    let labels_lower: Vec<String> = elements
        .iter()
        .filter(|e| e.visible)
        .map(|e| format!("{} {}", e.label, e.text).to_lowercase())
        .collect();
    let any_label = |needles: &[&str]| -> bool {
        labels_lower
            .iter()
            .any(|l| needles.iter().any(|n| l.contains(n)))
    };

    let product_url = ["/product/", "/products/", "/dp/", "/item/", "/p/", "/listing/"]
        .iter()
        .any(|p| url_lower.contains(p));
    if product_url
        || any_label(&[
            "add to cart",
            "add to basket",
            "buy now",
            "أضف إلى السلة",
            "أضف للسلة",
            "اشتر الآن",
        ])
    {
        return InterfaceType::ProductPage;
    }

    let search_url = url_lower.contains("/search")
        || url_lower.contains("q=")
        || url_lower.contains("/results")
        || url_lower.contains("query=");
    let has_search_box = elements.iter().any(|e| {
        e.visible
            && matches!(e.role.as_str(), "searchbox" | "textbox" | "combobox")
            && (e.input_type.as_deref() == Some("search")
                || e.placeholder
                    .as_deref()
                    .map(|p| p.to_lowercase().contains("search") || p.contains("بحث"))
                    .unwrap_or(false)
                || e.label.to_lowercase().contains("search")
                || e.label.contains("بحث"))
    });
    if (search_url && has_search_box)
        || title_lower.contains("search results")
        || (search_url && elements.iter().filter(|e| e.role == "link").count() >= 4)
    {
        return InterfaceType::SearchResults;
    }

    if page_state.modal {
        return InterfaceType::ModalDialog;
    }

    let textboxes = elements
        .iter()
        .filter(|e| e.visible && matches!(e.role.as_str(), "textbox" | "searchbox" | "combobox"))
        .count();
    let buttons = elements
        .iter()
        .filter(|e| e.visible && e.role == "button")
        .count();
    let has_editable = elements.iter().any(|e| {
        e.visible
            && e.role == "textbox"
            && e.tag != "input"
            && e.tag != "textarea"
            && e.tag != "select"
    });
    if has_editable && elements.iter().any(|e| e.visible && e.bounds.area() > 60_000.0) {
        return InterfaceType::DocumentEditor;
    }
    if url_lower.contains("settings") || url_lower.contains("preferences") || title_lower.contains("settings")
    {
        return InterfaceType::Settings;
    }
    if url_lower.contains("dashboard") || title_lower.contains("dashboard") {
        return InterfaceType::Dashboard;
    }
    if textboxes >= 3 && buttons >= 1 {
        return InterfaceType::Form;
    }
    if textboxes == 1 && buttons >= 1 && !any_label(&["add to cart", "buy now"]) {
        // A single search/filter field with a button is usually a search page.
        if has_search_box || search_url || title_lower.contains("search") || title_lower.contains("بحث") {
            return InterfaceType::SearchResults;
        }
    }
    if title_lower.contains("files") || url_lower.contains("/files") {
        return InterfaceType::FileManager;
    }
    InterfaceType::Unknown
}

/// Does the page show a login or sign-up form, and where are its fields?
pub fn detect_auth_form(tab_id: &str, url: &str, elements: &[UIElement], state: &PageState) -> Option<AuthForm> {
    let usable = |e: &&UIElement| e.visible && e.enabled;
    let passwords: Vec<&UIElement> = elements
        .iter()
        .filter(usable)
        .filter(|e| e.input_type.as_deref() == Some("password") && !e.readonly)
        .collect();
    let lower_url = url.to_lowercase();
    let url_is_auth = ["/login", "/log-in", "/signin", "/sign-in", "/sign_in", "/signup", "/sign-up", "/sign_up", "/register", "/registration", "/session"]
        .iter()
        .any(|p| lower_url.contains(p));
    let mut provider_buttons: Vec<teachflow_core::types::ProviderButton> = Vec::new();
    for e in elements.iter().filter(usable) {
        if !matches!(e.role.as_str(), "button" | "link" | "menuitem") {
            continue;
        }
        let label = if e.label.trim().is_empty() { &e.text } else { &e.label };
        if label.trim().is_empty() || label.chars().count() >= 80 {
            continue;
        }
        if let Some(provider) = teachflow_core::credentials::provider_button_name(label) {
            if !provider_buttons.iter().any(|b| b.provider == provider) {
                provider_buttons.push(teachflow_core::types::ProviderButton {
                    provider: provider.to_string(),
                    ref_id: e.id.clone(),
                });
            }
        }
    }
    let only_providers = url_is_auth && !provider_buttons.is_empty();

    if passwords.is_empty() {
        // A page that asks for a code or a phone number to log in.
        let code: Vec<&UIElement> = elements
            .iter()
            .filter(usable)
            .filter(|e| e.secret && !e.readonly && e.input_type.as_deref() != Some("password"))
            .filter(|e| {
                let hay = format!("{} {} {}", e.label, e.placeholder.clone().unwrap_or_default(), e.context.clone().unwrap_or_default()).to_lowercase();
                !["card", "cvv", "cvc", "cc-"].iter().any(|m| hay.contains(m))
            })
            .collect();
        if !(url_is_auth && !code.is_empty()) && !only_providers {
            return None;
        }
    }
    let is_password = |e: &UIElement| e.input_type.as_deref() == Some("password");
    let is_new_password = |e: &UIElement| {
        let hay = format!("{} {} {}", e.label, e.placeholder.clone().unwrap_or_default(), e.context.clone().unwrap_or_default()).to_lowercase();
        ["new-password", "new_password", "new password", "create a password", "choose a password", "confirm password", "repeat password", "password again", "تأكيد كلمة", "كلمة مرور جديدة"]
            .iter()
            .any(|m| hay.contains(m))
    };
    let mut user_refs = Vec::new();
    let mut name_refs = Vec::new();
    let mut phone_refs = Vec::new();
    let mut code_refs = Vec::new();
    for e in elements.iter().filter(usable) {
        if is_password(e) || e.readonly {
            continue;
        }
        let input_type = e.input_type.as_deref().unwrap_or("");
        if !matches!(e.role.as_str(), "textbox" | "combobox") || input_type == "search" || e.role == "searchbox" {
            continue;
        }
        let identifier = e.identifier.as_deref();
        match identifier {
            Some("username" | "email") => user_refs.push(e.id.clone()),
            Some("first_name" | "last_name" | "full_name") => name_refs.push(e.id.clone()),
            Some("phone") => phone_refs.push(e.id.clone()),
            _ if e.secret => code_refs.push(e.id.clone()),
            _ if user_refs.is_empty() && matches!(input_type, "text" | "email" | "tel" | "") && code_refs.is_empty() => {
                // An unlabelled first text field in a login form is where the
                // e-mail or user name goes.
                if !e.secret {
                    user_refs.push(e.id.clone());
                }
            }
            _ => {}
        }
    }
    let mut new_password_refs: Vec<String> = passwords.iter().filter(|e| is_new_password(e)).map(|e| e.id.clone()).collect();
    if new_password_refs.is_empty() && passwords.len() >= 2 && url_is_auth && ["/signup", "/sign-up", "/sign_up", "/register", "/registration"].iter().any(|p| lower_url.contains(p)) {
        new_password_refs = passwords.iter().map(|e| e.id.clone()).collect();
    }
    let password_refs: Vec<String> = passwords
        .iter()
        .filter(|e| !new_password_refs.contains(&e.id))
        .map(|e| e.id.clone())
        .collect();

    let labels: Vec<(&UIElement, String)> = elements
        .iter()
        .filter(usable)
        .filter(|e| matches!(e.role.as_str(), "button" | "link" | "menuitem"))
        .map(|e| (e, if e.label.trim().is_empty() { e.text.clone() } else { e.label.clone() }))
        .filter(|(_, l)| !l.trim().is_empty() && l.chars().count() < 80)
        .collect();
    let mut signup_ref = None;
    let mut login_ref = None;
    let mut submit_ref = None;
    for (e, label) in &labels {
        let submits = e.context.as_deref().map(|c| c.contains(SUBMIT_MARK)).unwrap_or(false);
        if teachflow_core::desktop::is_sign_up_label(label) && signup_ref.is_none() {
            signup_ref = Some(e.id.clone());
            if submits && submit_ref.is_none() {
                submit_ref = Some(e.id.clone());
            }
        } else if teachflow_core::desktop::is_login_label(label) && !teachflow_core::desktop::is_sign_up_label(label) {
            if submits && submit_ref.is_none() && e.role == "button" {
                submit_ref = Some(e.id.clone());
            } else if login_ref.is_none() && e.role != "button" {
                login_ref = Some(e.id.clone());
            } else if login_ref.is_none() {
                login_ref = Some(e.id.clone());
            }
        } else if submits && submit_ref.is_none() && e.role == "button" && teachflow_core::credentials::is_auth_control(label) {
            submit_ref = Some(e.id.clone());
        }
    }
    let sign_up_labels: Vec<&str> = labels.iter().map(|(_, l)| l.as_str()).filter(|l| teachflow_core::desktop::is_sign_up_label(l)).collect();
    let login_labels: Vec<&str> = labels.iter().map(|(_, l)| l.as_str()).filter(|l| teachflow_core::desktop::is_login_label(l) && !teachflow_core::desktop::is_sign_up_label(l)).collect();
    let kind = teachflow_core::desktop::classify_auth_form(url, passwords.len(), new_password_refs.len(), &sign_up_labels, &login_labels);
    Some(AuthForm {
        tab_id: tab_id.to_string(),
        origin: origin_of(url),
        kind,
        user_refs,
        password_refs,
        new_password_refs,
        name_refs,
        phone_refs,
        code_refs,
        submit_ref,
        signup_ref,
        login_ref,
        captcha: state.auth_challenge,
        provider_buttons,
    })
}

/// The words the snapshot adds to a control that sends a form.
const SUBMIT_MARK: &str = "submits a form";

/// Build a typed observation from the raw page snapshot.
pub fn build_observation(
    tab_id: &str,
    raw: &RawSnapshot,
    ax: Option<&AxSummary>,
    screenshot_path: Option<String>,
    screenshot_digest: Option<String>,
) -> Observation {
    let raw_regions: Vec<UIRegion> = raw
        .regions
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.name.trim().is_empty() && r.bounds.area() > 0.0)
        .map(|(i, r)| UIRegion {
            id: format!("reg-{}", i + 1),
            name: r.name.clone(),
            role: r.role.clone(),
            bounds: r.bounds,
            element_ids: Vec::new(),
        })
        .collect();

    let elements: Vec<UIElement> = raw
        .elements
        .iter()
        .map(|e| {
            let region = assign_region(&e.bounds, &raw_regions, &raw.viewport);
            UIElement {
                id: e.ref_id.clone(),
                role: e.role.clone(),
                label: e.label.clone(),
                text: e.text.clone(),
                value: e.value.clone(),
                placeholder: e.placeholder.clone(),
                href: e.href.clone(),
                src: e.src.clone(),
                tag: e.tag.clone(),
                input_type: e.input_type.clone(),
                bounds: e.bounds,
                visible: e.visible,
                enabled: e.enabled,
                checked: e.checked,
                selected: e.selected,
                expanded: e.expanded,
                readonly: e.readonly,
                secret: e.secret,
                identifier: e.identifier.clone(),
                region: Some(region),
                context: e.context.clone(),
                sources: vec!["dom".to_string()],
                confidence: 0.9,
                spatial: SpatialRelations::default(),
            }
        })
        .collect();

    let mut regions = raw_regions;
    for element in &elements {
        if let Some(region_name) = &element.region {
            if let Some(region) = regions.iter_mut().find(|r| &r.name == region_name) {
                region.element_ids.push(element.id.clone());
            }
        }
    }

    let mut state = PageState {
        loading: raw.state.loading,
        modal: raw.state.modal || ax.map(|a| a.has_dialog).unwrap_or(false),
        auth_challenge: raw.state.auth_challenge,
        has_unsaved: raw.state.has_unsaved,
        selected_text: raw.state.selected_text.clone(),
        notifications: raw.state.notifications.clone(),
        errors: raw.state.errors.clone(),
    };
    if let Some(ax) = ax {
        for alert in &ax.alerts {
            if !state.notifications.iter().any(|n| n == alert) {
                state.notifications.push(alert.clone());
            }
        }
        state.notifications.truncate(8);
    }
    // Only a nearly empty page can be a challenge page as a whole.
    let challenge_in_text = raw.document_text_length < 1_500
        && (is_security_challenge_text(&raw.text_full)
            || is_security_challenge_text(&raw.text_excerpt));
    let challenge_element = elements.iter().any(|e| {
        e.context
            .as_deref()
            .map(|c| c.contains("CAPTCHA") || c.contains("ANTI-BOT"))
            .unwrap_or(false)
    });
    if challenge_in_text || challenge_element {
        state.auth_challenge = true;
    }
    // A CAPTCHA widget inside an otherwise normal page should not turn the
    // whole interface into an "authentication" page unless a password field or
    // challenge is the dominant content. Keep auth_challenge true for the
    // brain prompt, and let classify_page decide using password/url signals.

    let page_type = classify_page(&raw.url, &raw.title, raw, &elements, &state);
    let auth_form = detect_auth_form(tab_id, &raw.url, &elements, &state);

    let text_full = if raw.text_full.is_empty() {
        raw.text_excerpt.clone()
    } else {
        raw.text_full.clone()
    };
    let content_hash = compute_content_hash(&raw.url, &raw.title, &text_full, &elements);

    let mut accessibility_summary = ax.map(|a| a.summary.clone()).unwrap_or_default();
    if accessibility_summary.is_empty() {
        for element in elements.iter().filter(|e| e.visible) {
            if matches!(element.role.as_str(), "heading" | "dialog" | "alert" | "alertdialog") {
                let name = if element.label.is_empty() {
                    element.text.chars().take(100).collect::<String>()
                } else {
                    element.label.clone()
                };
                if !name.is_empty() {
                    accessibility_summary.push(format!("{}: \"{}\"", element.role, name));
                }
            }
        }
        accessibility_summary.truncate(30);
    }

    let mut source_channels = vec!["dom".to_string()];
    if ax.is_some() {
        source_channels.push("ax".to_string());
    }
    if screenshot_path.is_some() {
        source_channels.push("screenshot".to_string());
    }

    let document_text_length = if raw.document_text_length > 0 {
        raw.document_text_length
    } else {
        text_full.len()
    };

    Observation {
        id: format!("obs-{}", short_id()),
        tab_id: tab_id.to_string(),
        url: raw.url.clone(),
        title: raw.title.clone(),
        captured_at: Utc::now(),
        viewport: raw.viewport,
        scroll: raw.scroll,
        elements,
        regions,
        page_type,
        state,
        text_excerpt: clean_text(&raw.text_excerpt, 6000),
        document_text_length,
        screenshot_path,
        screenshot_digest,
        content_hash,
        source_channels,
        accessibility_summary,
        auth_form,
    }
}

/// Parse a raw snapshot from the JavaScript evaluation result.
pub fn parse_raw_snapshot(value: &serde_json::Value) -> Result<RawSnapshot, String> {
    let raw: RawSnapshot = serde_json::from_value(value.clone())
        .map_err(|e| format!("could not parse page snapshot: {e}"))?;
    if let Some(error) = &raw.error {
        return Err(format!("page snapshot script failed: {error}"));
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn raw_value() -> serde_json::Value {
        json!({
            "url": "https://shop.example/search?q=monitor",
            "title": "Search results",
            "viewport": { "width": 1280, "height": 800 },
            "scroll": { "x": 0, "y": 0 },
            "elements": [
                {
                    "ref": "e1", "role": "searchbox", "label": "Search", "text": "",
                    "value": "monitor", "placeholder": "Search products", "tag": "input",
                    "inputType": "search", "bounds": { "x": 300, "y": 20, "width": 400, "height": 40 },
                    "visible": true, "enabled": true
                },
                {
                    "ref": "e2", "role": "button", "label": "Search", "text": "Search", "tag": "button",
                    "bounds": { "x": 710, "y": 20, "width": 90, "height": 40 }, "visible": true, "enabled": true
                },
                {
                    "ref": "e3", "role": "textbox", "label": "Password", "text": "", "tag": "input",
                    "inputType": "password", "bounds": { "x": 300, "y": 100, "width": 300, "height": 36 },
                    "visible": true, "enabled": true, "secret": true
                }
            ],
            "regions": [
                { "name": "header", "role": "header", "bounds": { "x": 0, "y": 0, "width": 1280, "height": 70 } },
                { "name": "main content", "role": "main", "bounds": { "x": 240, "y": 70, "width": 1040, "height": 700 } }
            ],
            "state": { "loading": false, "modal": false, "authChallenge": false, "notifications": [], "errors": [] },
            "textExcerpt": "Search results for monitor",
            "textFull": "Search results for monitor. Monitor A $250. Monitor B $280.",
            "documentTextLength": 54
        })
    }

    #[test]
    fn builds_observation_with_regions_and_hash() {
        let raw = parse_raw_snapshot(&raw_value()).unwrap();
        let obs = build_observation("tab1", &raw, None, None, None);
        assert_eq!(obs.elements.len(), 3);
        assert_eq!(obs.elements[0].region.as_deref(), Some("header"));
        assert_eq!(obs.elements[1].region.as_deref(), Some("header"));
        assert_eq!(obs.elements[2].region.as_deref(), Some("main content"));
        assert_eq!(obs.page_type, InterfaceType::SearchResults);
        assert_eq!(obs.content_hash.len(), 20);
        assert!(obs.elements[2].secret);
        let regions = obs.regions.iter().find(|r| r.name == "header").unwrap();
        assert_eq!(regions.element_ids, vec!["e1".to_string(), "e2".to_string()]);
    }

    #[test]
    fn content_hash_is_stable_and_sensitive_to_changes() {
        let raw = parse_raw_snapshot(&raw_value()).unwrap();
        let a = build_observation("t", &raw, None, None, None);
        let b = build_observation("t", &raw, None, None, None);
        assert_eq!(a.content_hash, b.content_hash);
        let mut changed = raw.clone();
        changed.text_full.push_str(" Monitor C $199.");
        let c = build_observation("t", &changed, None, None, None);
        assert_ne!(a.content_hash, c.content_hash);
    }

    #[test]
    fn classifies_auth_and_product_pages() {
        let mut raw = parse_raw_snapshot(&raw_value()).unwrap();
        raw.state.has_password_field = true;
        let obs = build_observation("t", &raw, None, None, None);
        assert_eq!(obs.page_type, InterfaceType::Authentication);

        let mut product = parse_raw_snapshot(&raw_value()).unwrap();
        product.url = "https://shop.example/product/123".into();
        product.elements[1].label = "Add to cart".into();
        product.elements[1].text = "Add to cart".into();
        let obs = build_observation("t", &product, None, None, None);
        assert_eq!(obs.page_type, InterfaceType::ProductPage);
    }

    #[test]
    fn ax_summary_merges_dialogs_alerts_and_headings() {
        let ax = AxSummary::from_cdp(&json!({
            "nodes": [
                { "role": { "value": "heading" }, "name": { "value": "Filters" } },
                { "role": { "value": "dialog" }, "name": { "value": "Filter products" } },
                { "role": { "value": "alert" }, "name": { "value": "Price updated" } },
                { "role": { "value": "button" }, "name": { "value": "" } },
                { "ignored": true, "role": { "value": "button" }, "name": { "value": "Hidden" } }
            ]
        }));
        assert!(ax.has_dialog);
        assert!(ax.has_alert);
        assert_eq!(ax.headings, vec!["Filters".to_string()]);
        assert_eq!(ax.alerts, vec!["Price updated".to_string()]);
        let raw = parse_raw_snapshot(&raw_value()).unwrap();
        let obs = build_observation("t", &raw, Some(&ax), None, None);
        assert!(obs.state.modal);
        assert!(obs.state.notifications.contains(&"Price updated".to_string()));
        assert!(obs.source_channels.contains(&"ax".to_string()));
        assert!(obs.accessibility_summary.iter().any(|s| s.contains("Filter products")));
    }

    #[test]
    fn challenge_text_marks_auth_challenge() {
        let mut raw = parse_raw_snapshot(&raw_value()).unwrap();
        raw.text_full = "Just a moment... Verify you are human".into();
        let obs = build_observation("t", &raw, None, None, None);
        assert!(obs.state.auth_challenge);
        assert_eq!(obs.page_type, InterfaceType::Authentication);
    }

    #[test]
    fn an_article_about_captchas_is_not_a_challenge() {
        let mut raw = parse_raw_snapshot(&raw_value()).unwrap();
        raw.text_full = format!("How Cloudflare and CAPTCHA work. {}", "Long article text. ".repeat(200));
        raw.document_text_length = raw.text_full.len();
        let obs = build_observation("t", &raw, None, None, None);
        assert!(!obs.state.auth_challenge);
    }

    #[test]
    fn snapshot_script_uses_the_mark_the_policy_looks_for() {
        assert!(SNAPSHOT_JS.contains(&format!("'{}'", teachflow_core::permissions::SUBMITS_FORM_MARK)));
    }

    #[test]
    fn heuristic_regions_apply_without_landmarks() {
        let mut raw = parse_raw_snapshot(&raw_value()).unwrap();
        raw.regions.clear();
        let obs = build_observation("t", &raw, None, None, None);
        assert_eq!(obs.elements[0].region.as_deref(), Some("top-bar"));
        // e3 at y=100, x=300 is not in a sidebar or top bar.
        assert_eq!(obs.elements[2].region.as_deref(), Some("main-content"));
    }
}
