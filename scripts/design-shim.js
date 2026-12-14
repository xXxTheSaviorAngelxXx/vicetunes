// Stand-in for the design canvas runtime (design/support.js is not in the repo): expands the
// <sc-for> / <sc-if> / {{expr}} templates of design/*.dc.html so headless Edge can screenshot them.
// Used only by scripts/ui-compare.ps1.
class DCLogic { constructor(props) { this.props = props || {}; } }
window.DCLogic = DCLogic;

function evalExpr(expr, scope) {
  return new Function('scope', 'with (scope) { return (' + expr + '); }')(scope);
}
function interpolate(str, scope) {
  const pure = str.match(/^\s*\{\{([\s\S]*)\}\}\s*$/);
  if (pure) return evalExpr(pure[1], scope);
  return str.replace(/\{\{([\s\S]*?)\}\}/g, (_, e) => { const v = evalExpr(e, scope); return v === undefined || v === null ? '' : v; });
}
function expand(node, scope) {
  for (const child of Array.from(node.childNodes)) {
    if (child.nodeType === 3) {
      if (child.textContent.includes('{{')) child.textContent = interpolate(child.textContent, scope);
    } else if (child.nodeType === 1) {
      const tag = child.tagName.toLowerCase();
      if (tag === 'sc-for') {
        const list = interpolate(child.getAttribute('list'), scope);
        const as = child.getAttribute('as');
        const frag = document.createDocumentFragment();
        list.forEach((item, index) => {
          const inner = Object.assign({}, scope, { [as]: item, index });
          const holder = document.createElement('div');
          for (const c of Array.from(child.childNodes)) holder.appendChild(c.cloneNode(true));
          expand(holder, inner);
          while (holder.firstChild) frag.appendChild(holder.firstChild);
        });
        child.replaceWith(frag);
      } else if (tag === 'sc-if') {
        const ok = interpolate(child.getAttribute('value'), scope);
        const holder = document.createElement('div');
        if (ok) { while (child.firstChild) holder.appendChild(child.firstChild); expand(holder, scope); }
        const frag = document.createDocumentFragment();
        while (holder.firstChild) frag.appendChild(holder.firstChild);
        child.replaceWith(frag);
      } else {
        for (const a of Array.from(child.attributes)) {
          if (a.value.includes('{{')) child.setAttribute(a.name, interpolate(a.value, scope));
        }
        expand(child, scope);
      }
    }
  }
}
document.addEventListener('DOMContentLoaded', () => {
  const s = document.querySelector('script[data-dc-script]');
  const decl = JSON.parse(s.getAttribute('data-props') || '{}');
  const props = {};
  for (const k of Object.keys(decl)) if (decl[k] && 'default' in decl[k]) props[k] = decl[k].default;
  const C = new Function(s.textContent + '; return Component;')();
  const vals = new C(props).renderVals();
  const root = document.querySelector('x-dc');
  expand(root, vals);
  document.documentElement.setAttribute('data-ready', '1');
});
