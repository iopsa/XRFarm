// A preserved deep link (Setup/Welcome detour) is only honoured
// when it is a plain in-panel path: no scheme, no protocol-relative
// //host, and never back into Setup/Welcome themselves.
export default function redirectTarget(route) {
  const target = route && route.query && route.query.redirect;
  if (typeof target !== 'string') return null;
  if (!target.startsWith('/') || target.startsWith('//') || target.includes('\\')) return null;
  if (/^\/(setup|welcome)([/?#]|$)/.test(target)) return null;
  return target;
}
