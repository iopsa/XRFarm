// Bot names become a panel route segment (/bot/:bot), a comma-joined
// API path segment, a command target and a config file name
// (<name>.json). Reserve anything that breaks one of those: "new"
// is the create route (a bot named new could never be opened), XRF
// is the all-bots target, @… are command groups, and path or
// separator characters would escape the config folder or split the
// target list; # starts a URL fragment, % an escape and ; a
// path parameter, so those break the route/API segment too.
// The server enforces the same rules on create/rename.
export default function botNameError(name) {
  if (!name || typeof name !== 'string' || !name.trim()) return 'empty';
  if (name !== name.trim()) return 'invalid';
  if (name.length > 64) return 'invalid';
  if (['xrf', 'new'].includes(name.toLowerCase())) return 'reserved';
  if (name === '.' || name === '..') return 'invalid';
  if (/[/\\,:*?"<>|#%;]/.test(name)) return 'invalid';
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(name)) return 'invalid';
  if (name.startsWith('@') || name.startsWith('!')) return 'invalid';
  if (name.endsWith('.')) return 'invalid';
  return null;
}
