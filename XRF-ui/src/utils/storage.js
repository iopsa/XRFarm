function generateKey(key) {
  return `xrf-ui:${key}`;
}

// localStorage can throw on access (private mode, disabled
// storage, quota): a preference read/write must never take the
// whole panel down with it.
export function set(key, value) {
  try {
    localStorage.setItem(generateKey(key), JSON.stringify(value));
    return true;
  } catch (err) {
    return false;
  }
}

export function get(key, defaultValue) {
  let storedValue;
  try {
    storedValue = localStorage.getItem(generateKey(key));
  } catch (err) {
    return defaultValue;
  }
  if (!storedValue) return defaultValue;
  try { return JSON.parse(storedValue); } catch (err) { return storedValue; }
}

export function remove(key) {
  try {
    localStorage.removeItem(generateKey(key));
    return true;
  } catch (err) {
    return false;
  }
}
