import { isEqual } from 'lodash-es';

function normalizeTwinValue(value) {
  return (value === null || typeof value === 'undefined') ? value : `${value}`;
}

// Compares the keys of newConfig against oldConfig (subset mode,
// used by the Mass Editor where only selected properties are
// written). With { exact: true } a key REMOVED from newConfig is
// also a difference: the subset comparison used to report
// "no changes" when a field had been cleared out of the model,
// so the removal was never saved. The rounded numeric twin of a
// 64-bit field is ignored when its exact s_ string is present on
// either side, so exact mode does not flag it forever.
export default function isSameConfig(newConfig, oldConfig, options = {}) {
  const exact = !!options.exact;
  const keys = new Set(Object.keys(newConfig || {}));
  if (exact) Object.keys(oldConfig || {}).forEach(key => keys.add(key));

  // eslint-disable-next-line no-restricted-syntax
  for (const property of keys) {
    if (!property.startsWith('s_')
      && (typeof (newConfig || {})[`s_${property}`] !== 'undefined'
        || typeof (oldConfig || {})[`s_${property}`] !== 'undefined')) {
      continue;
    }

    const value = (newConfig || {})[property];
    const oldValue = (oldConfig || {})[property];
    let foundDifference = false;

    if (property.startsWith('s_')) {
      // Exact 64-bit twin: compare as strings, null-safely.
      foundDifference = normalizeTwinValue(oldValue) !== normalizeTwinValue(value);
    } else if (typeof oldValue === 'object' || typeof value === 'object') {
      foundDifference = !isEqual(oldValue, value);
    } else {
      foundDifference = oldValue !== value;
    }

    if (foundDifference) return false;
  }

  return true;
}
