//! Accessibility-style page snapshot with `eN` element references.
//!
//! Playwright's `ariaSnapshot` is not available in the native Juggler client,
//! so we compute a compact role/name tree in the browser's isolated world
//! (Juggler `Runtime.evaluate`). Refs are stored as `role + name + nth` and
//! resolved again at action time without touching the page DOM.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RefInfo {
    pub id: String,
    pub role: String,
    pub name: String,
    pub nth: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotResult {
    pub url: String,
    pub title: String,
    pub snapshot: String,
    pub refs_count: usize,
    pub truncated: bool,
    pub total_chars: usize,
}

#[derive(Debug, Clone, Deserialize)]
struct RawSnapshot {
    url: String,
    title: String,
    lines: Vec<String>,
    refs: Vec<RefInfo>,
}

/// Shared JS helpers (no DOM mutation, no globals): role + accessible-name
/// approximation and unique CSS path builder.
const HELPERS: &str = r#"
const norm = (s) => (s || '').replace(/\s+/g, ' ').trim();
const ACTIONABLE = new Set(['button','link','textbox','searchbox','checkbox','radio','combobox','listbox','option','slider','spinbutton','switch','tab','menuitem','menuitemcheckbox','menuitemradio']);
const LISTED = new Set([...ACTIONABLE, 'heading','img','list','listitem','table','row','cell','navigation','main','banner','contentinfo','complementary','form','dialog','iframe','group']);
function textOf(el) { return norm(el.innerText || el.textContent || ''); }
function visible(el) {
  if (!el || el.nodeType !== 1) return false;
  const cs = getComputedStyle(el);
  if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return false;
  if (el.hidden) return false;
  const r = el.getBoundingClientRect();
  return r.width > 0 && r.height > 0;
}
function roleOf(el) {
  const explicit = (el.getAttribute('role') || '').trim().split(/\s+/)[0].toLowerCase();
  if (explicit) return explicit;
  const tag = el.tagName.toLowerCase();
  if (tag === 'a') return el.hasAttribute('href') ? 'link' : null;
  if (tag === 'button') return 'button';
  if (tag === 'input') {
    const type = (el.getAttribute('type') || 'text').toLowerCase();
    if (type === 'hidden') return null;
    if (['button','submit','reset','image'].includes(type)) return 'button';
    if (type === 'checkbox') return 'checkbox';
    if (type === 'radio') return 'radio';
    if (type === 'range') return 'slider';
    if (type === 'number') return 'spinbutton';
    if (type === 'search') return 'searchbox';
    return 'textbox';
  }
  if (tag === 'select') return el.multiple ? 'listbox' : 'combobox';
  if (tag === 'textarea') return 'textbox';
  if (/^h[1-6]$/.test(tag)) return 'heading';
  if (tag === 'img') return el.getAttribute('alt') !== null ? 'img' : null;
  if (tag === 'ul' || tag === 'ol') return 'list';
  if (tag === 'li') return 'listitem';
  if (tag === 'table') return 'table';
  if (tag === 'tr') return 'row';
  if (tag === 'td' || tag === 'th') return 'cell';
  if (tag === 'nav') return 'navigation';
  if (tag === 'main') return 'main';
  if (tag === 'header') return 'banner';
  if (tag === 'footer') return 'contentinfo';
  if (tag === 'aside') return 'complementary';
  if (tag === 'form') return 'form';
  if (tag === 'dialog') return 'dialog';
  if (tag === 'iframe') return 'iframe';
  if (tag === 'option') return 'option';
  if (tag === 'fieldset') return 'group';
  if (el.isContentEditable) return 'textbox';
  return null;
}
function nameOf(el, role) {
  const labelledby = el.getAttribute('aria-labelledby');
  if (labelledby) {
    const parts = labelledby.split(/\s+/).map((id) => {
      const ref = document.getElementById(id);
      return ref ? textOf(ref) : '';
    }).filter(Boolean);
    if (parts.length) return norm(parts.join(' '));
  }
  const aria = norm(el.getAttribute('aria-label'));
  if (aria) return aria;
  const tag = el.tagName.toLowerCase();
  if (tag === 'input' || tag === 'select' || tag === 'textarea') {
    if (el.labels && el.labels.length) {
      const label = norm(Array.from(el.labels).map(textOf).join(' '));
      if (label) return label;
    }
    const placeholder = norm(el.getAttribute('placeholder'));
    if (placeholder) return placeholder;
    const title = norm(el.getAttribute('title'));
    if (title) return title;
    if (tag === 'input') {
      const type = (el.getAttribute('type') || '').toLowerCase();
      if (['button','submit','reset'].includes(type)) return norm(el.value);
      return '';
    }
    return '';
  }
  if (tag === 'img') return norm(el.getAttribute('alt'));
  const text = textOf(el);
  if (text) return text.length > 200 ? text.slice(0, 200) : text;
  const title = norm(el.getAttribute('title'));
  if (title) return title;
  return '';
}
function stateFlags(el, role) {
  const flags = [];
  if (el.getAttribute('aria-checked') === 'true' || el.checked === true) flags.push('checked');
  if (el.getAttribute('aria-disabled') === 'true' || el.disabled === true) flags.push('disabled');
  if (el.getAttribute('aria-expanded')) flags.push(el.getAttribute('aria-expanded') === 'true' ? 'expanded' : 'collapsed');
  if (el.getAttribute('aria-selected') === 'true' || el.selected === true) flags.push('selected');
  if (el.getAttribute('aria-pressed') === 'true') flags.push('pressed');
  if (el.getAttribute('aria-required') === 'true' || el.required === true) flags.push('required');
  if (role === 'heading' && /^h[1-6]$/.test(el.tagName.toLowerCase())) flags.push('level=' + el.tagName[1]);
  return flags;
}
function elementsInOrder() {
  if (!document.body) return [];
  const out = [];
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_ELEMENT);
  let node = walker.currentNode;
  while (node) {
    const role = roleOf(node);
    if (role) {
      const name = nameOf(node, role);
      const listed = LISTED.has(role) || (role === 'link' || role === 'button');
      if (listed && (ACTIONABLE.has(role) || name)) {
        out.push({ el: node, role, name, depth: depthOf(node) });
      }
    }
    node = walker.nextNode();
  }
  return out;
}
function depthOf(el) {
  let depth = 0;
  let p = el.parentElement;
  while (p && p !== document.documentElement) { depth += 1; p = p.parentElement; }
  return depth;
}
function cssPath(el) {
  if (!el || el.nodeType !== 1) return '';
  if (el.id) {
    const byId = '#' + (window.CSS && CSS.escape ? CSS.escape(el.id) : el.id);
    try { if (document.querySelectorAll(byId).length === 1) return byId; } catch (e) {}
  }
  const parts = [];
  let cur = el;
  while (cur && cur.nodeType === 1 && cur !== document.documentElement) {
    let part = cur.tagName.toLowerCase();
    const parent = cur.parentElement;
    if (parent) {
      const same = Array.from(parent.children).filter((c) => c.tagName === cur.tagName);
      if (same.length > 1) part += ':nth-of-type(' + (same.indexOf(cur) + 1) + ')';
    }
    parts.unshift(part);
    if (cur === document.body) break;
    cur = parent;
  }
  return parts.join(' > ');
}
"#;

/// Builds the snapshot expression evaluated in the page's isolated world.
pub fn snapshot_expression() -> String {
    format!(
        r#"(() => {{
{HELPERS}
  const all = elementsInOrder();
  const counts = new Map();
  const lines = [];
  const refs = [];
  let nextRef = 1;
  for (const item of all) {{
    const key = item.role + '\u0000' + item.name;
    const nth = counts.get(key) || 0;
    counts.set(key, nth + 1);
    if (!visible(item.el)) continue;
    let line = '- ' + item.role + ' "' + item.name.replace(/\\/g, '\\\\').replace(/"/g, '\\"') + '"';
    if (ACTIONABLE.has(item.role)) {{
      const id = 'e' + (nextRef++);
      line += ' [ref=' + id + ']';
      refs.push({{ id, role: item.role, name: item.name, nth }});
    }}
    for (const flag of stateFlags(item.el, item.role)) line += ' [' + flag + ']';
    lines.push('  '.repeat(Math.min(item.depth, 12)) + line);
  }}
  return {{ url: location.href, title: document.title, lines, refs }};
}})()"#
    )
}

/// Builds an expression resolving a stored ref to a unique CSS selector.
pub fn resolve_ref_expression(reference: &RefInfo) -> Result<String> {
    let role = serde_json::to_string(&reference.role)?;
    let name = serde_json::to_string(&reference.name)?;
    Ok(format!(
        r#"(() => {{
{HELPERS}
  const wantedRole = {role};
  const wantedName = {name};
  const wantedNth = {nth};
  const all = elementsInOrder();
  let seen = 0;
  for (const item of all) {{
    if (item.role !== wantedRole || item.name !== wantedName) continue;
    if (seen === wantedNth) {{
      const el = item.el;
      const vis = visible(el);
      if (vis) {{
        try {{ el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }}); }} catch (e) {{}}
      }}
      const rect = el.getBoundingClientRect();
      return {{ found: true, visible: vis, selector: cssPath(el), x: rect.left + rect.width / 2, y: rect.top + rect.height / 2, width: rect.width, height: rect.height, text: (el.innerText || '').slice(0, 200) }};
    }}
    seen += 1;
  }}
  return {{ found: false, visible: false, selector: '', x: 0, y: 0, width: 0, height: 0, text: '' }};
}})()"#,
        nth = reference.nth,
    ))
}

/// Resolved element location.
#[derive(Debug, Clone, Deserialize)]
pub struct ResolvedElement {
    pub found: bool,
    pub visible: bool,
    pub selector: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub text: String,
}

pub fn parse_resolved(value: Value) -> Result<ResolvedElement> {
    serde_json::from_value(value).map_err(|e| Error::Internal(format!("resolve ref: {e}")))
}

/// Fallback CSS resolution for a raw selector (no ref).
pub fn selector_resolve_expression(selector: &str) -> String {
    let selector_json = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"(() => {{
{HELPERS}
  const sel = {selector_json};
  let el = null;
  try {{ el = document.querySelector(sel); }} catch (e) {{ return {{ found: false, visible: false, selector: sel, x: 0, y: 0, width: 0, height: 0, text: '' }}; }}
  if (!el) return {{ found: false, visible: false, selector: sel, x: 0, y: 0, width: 0, height: 0, text: '' }};
  const vis = visible(el);
  if (vis) {{ try {{ el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }}); }} catch (e) {{}} }}
  const rect = el.getBoundingClientRect();
  return {{ found: true, visible: vis, selector: sel, x: rect.left + rect.width / 2, y: rect.top + rect.height / 2, width: rect.width, height: rect.height, text: (el.innerText || '').slice(0, 200) }};
}})()"#
    )
}

/// Turns the raw JS result into a [`SnapshotResult`], applying truncation.
pub fn finalize_snapshot(value: Value, max_chars: usize) -> Result<SnapshotResult> {
    let raw: RawSnapshot =
        serde_json::from_value(value).map_err(|e| Error::Internal(format!("snapshot: {e}")))?;
    let text = raw.lines.join("\n");
    let total_chars = text.chars().count();
    let (snapshot, truncated) = if total_chars > max_chars {
        let cut: String = text.chars().take(max_chars).collect();
        (cut, true)
    } else {
        (text, false)
    };
    Ok(SnapshotResult {
        url: raw.url,
        title: raw.title,
        snapshot,
        refs_count: raw.refs.len(),
        truncated,
        total_chars,
    })
}

/// Raw refs extracted from the same snapshot payload.
pub fn extract_refs(value: &Value) -> Vec<RefInfo> {
    value
        .get("refs")
        .cloned()
        .and_then(|v| serde_json::from_value::<Vec<RefInfo>>(v).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_expression_contains_helpers() {
        let js = snapshot_expression();
        assert!(js.contains("ACTIONABLE"));
        assert!(js.contains("return { url: location.href"));
    }

    #[test]
    fn resolve_expression_embeds_ref() {
        let reference = RefInfo {
            id: "e2".into(),
            role: "button".into(),
            name: "Sign in".into(),
            nth: 1,
        };
        let js = resolve_ref_expression(&reference).unwrap();
        assert!(js.contains("\"button\""));
        assert!(js.contains("\"Sign in\""));
        assert!(js.contains("const wantedNth = 1"));
    }

    #[test]
    fn finalize_truncates_by_char() {
        let value = serde_json::json!({
            "url": "https://example.com",
            "title": "Example",
            "lines": ["- button \"go\" [ref=e1]", "- link \"next\" [ref=e2]"],
            "refs": [{"id": "e1", "role": "button", "name": "go", "nth": 0}],
        });
        let result = finalize_snapshot(value.clone(), 10).unwrap();
        assert!(result.truncated);
        assert_eq!(result.snapshot.chars().count(), 10);
        assert_eq!(result.refs_count, 1);
        assert_eq!(extract_refs(&value).len(), 1);
    }
}
