// In-memory drafts for the hash/encrypt detour: clicking the key
// icon routes away from the config editor, which used to discard
// every unsaved edit on the page. The editor stashes its model here
// (memory only, never storage - it can hold secrets) and restores it
// when it loads again.
//
// A draft is only meant to survive that one detour. It expires
// after a short TTL (the timer deletes it even if nothing ever
// comes back for it, so a secret is not held for the whole
// session), a successful save clears it, and closing the modal
// clears all drafts instead of resurrecting stale edits - secrets
// included - the next time the editor happens to open.
const DRAFT_TTL_MS = 5 * 60 * 1000;
const drafts = new Map();

function deleteDraft(key) {
  const entry = drafts.get(key);
  if (entry && entry.timer) clearTimeout(entry.timer);
  drafts.delete(key);
}

export function stashDraft(key, model, baseSnapshot) {
  deleteDraft(key);
  const timer = setTimeout(() => drafts.delete(key), DRAFT_TTL_MS);
  if (timer && typeof timer.unref === 'function') timer.unref();
  // The base snapshot (the server config the edits were made
  // against) travels with the draft. Restoring only the model
  // and re-basing it on whatever the server holds on return
  // made the save-time conflict check compare the server with
  // itself, so a change saved elsewhere during the detour was
  // silently overwritten by the restored draft.
  let base;
  if (typeof baseSnapshot === 'string' && baseSnapshot) {
    try { base = JSON.parse(baseSnapshot); } catch (err) { base = undefined; }
  } else if (baseSnapshot && typeof baseSnapshot === 'object') {
    base = JSON.parse(JSON.stringify(baseSnapshot));
  }
  drafts.set(key, {
    model: JSON.parse(JSON.stringify(model)),
    base,
    expiresAt: Date.now() + DRAFT_TTL_MS,
    timer,
  });
}

export function takeDraft(key) {
  const entry = drafts.get(key);
  deleteDraft(key);
  if (!entry || entry.expiresAt <= Date.now()) return undefined;
  return { model: entry.model, base: entry.base };
}

export function clearDraft(key) {
  deleteDraft(key);
}

export function clearAllDrafts() {
  [...drafts.keys()].forEach(deleteDraft);
}

// Restore a stashed draft over the freshly fetched server
// model. A plain spread merge resurrects keys the draft had
// DELETED (present on the server, absent from the draft):
// clearing a field, detouring to hash/encrypt, and returning
// brought the cleared value back. Keys the server gained
// since the draft's base (not in base, not in draft) are
// kept; everything else follows the draft exactly.
export function mergeDraftModel(serverModel, draft) {
  if (!draft || !draft.model) return serverModel;
  const merged = { ...(serverModel || {}) };
  const base = draft.base || {};
  Object.keys(base).forEach(key => {
    if (!(key in draft.model)) delete merged[key];
  });
  Object.keys(draft.model).forEach(key => {
    merged[key] = draft.model[key];
  });
  return merged;
}

function configValuesEqual(a, b) {
  if (a === b) return true;
  if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') return false;
  return JSON.stringify(a) === JSON.stringify(b);
}

// Three-way merge for a save-time conflict: keys only the
// local model changed (against the loaded base) apply onto
// the current server copy, keys only the server changed are
// kept, and keys both sides changed differently are reported
// as conflicts. Deletions count as changes on either side.
// Without this, one conflicting save locked the editor: every
// retry hit the same stale base and failed forever, and the
// only escape was discarding all edits.
export function mergeConfigChanges(base, local, server) {
  const merged = { ...(server || {}) };
  const conflicts = [];
  const keys = new Set([
    ...Object.keys(base || {}),
    ...Object.keys(local || {}),
    ...Object.keys(server || {}),
  ]);
  keys.forEach(key => {
    const inBase = base && key in base;
    const inLocal = local && key in local;
    const inServer = server && key in server;
    const localChanged = inLocal !== inBase
      || (inLocal && !configValuesEqual(local[key], base[key]));
    const serverChanged = inServer !== inBase
      || (inServer && !configValuesEqual(server[key], base[key]));
    if (!localChanged) return;
    if (!serverChanged) {
      if (inLocal) merged[key] = local[key];
      else delete merged[key];
      return;
    }
    const sameOutcome = inLocal === inServer
      && (!inLocal || configValuesEqual(local[key], server[key]));
    if (!sameOutcome) conflicts.push(key);
  });
  return { merged, conflicts };
}
