// Flag arithmetic that understands composite values (All = 15)
// and flags at or above 2^31. JS bitwise ops are signed 32-bit,
// so membership is tested bit by bit with division instead: a
// composite is "present" only when every constituent bit is set,
// adding it sets the missing bits (never value + composite,
// which double-counted bits already present and corrupted the
// total), and removing it clears exactly its bits. Bits outside
// the schema are preserved untouched.

function constituentBits(flag) {
  const bits = [];
  let bit = 1;
  while (bit <= flag) {
    if (Math.floor(flag / bit) % 2 === 1) bits.push(bit);
    bit *= 2;
  }
  return bits;
}

export function hasFlagValue(value, flag) {
  if (!flag || flag < 0) return false;
  const current = value || 0;
  return constituentBits(flag).every(bit => Math.floor(current / bit) % 2 === 1);
}

export function addFlagValue(value, flag) {
  if (!flag || flag < 0) return value || 0;
  const current = value || 0;
  const missing = constituentBits(flag)
    .filter(bit => Math.floor(current / bit) % 2 === 0)
    .reduce((sum, bit) => sum + bit, 0);
  return current + missing;
}

export function removeFlagValue(value, flag) {
  if (!flag || flag < 0) return value || 0;
  const current = value || 0;
  const present = constituentBits(flag)
    .filter(bit => Math.floor(current / bit) % 2 === 1)
    .reduce((sum, bit) => sum + bit, 0);
  return current - present;
}

// Selected entries for display: largest first, and a constituent
// already covered by a selected composite (All) is not listed
// again next to it.
export function selectedFlagEntries(values, value) {
  const covered = new Set();
  return Object.entries(values || {})
    .map(([name, flag]) => ({ name, value: flag }))
    .filter(entry => entry.value > 0 && hasFlagValue(value, entry.value))
    .sort((a, b) => b.value - a.value)
    .filter(entry => {
      const bits = constituentBits(entry.value);
      if (bits.every(bit => covered.has(bit))) return false;
      bits.forEach(bit => covered.add(bit));
      return true;
    });
}
