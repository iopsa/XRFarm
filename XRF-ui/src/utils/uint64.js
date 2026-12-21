// 64-bit config IDs (SteamOwnerID, SteamMasterClanID) travel as the
// exact string twin s_<field>; the numeric twin in a fetched config
// is already JS-rounded and must never be posted back. Strip it
// whenever the exact twin is present, on every save path (bot,
// global and mass editor alike).
const UINT64_FIELDS = ['SteamOwnerID', 'SteamMasterClanID'];

export default function stripNumericUint64Twins(config) {
  const out = { ...config };
  UINT64_FIELDS.forEach(field => {
    if (typeof out[`s_${field}`] !== 'undefined') delete out[field];
  });
  return out;
}

// --- String-aware twin extraction ----------------------------------
// The twin used to be injected/restored with a regex over the raw
// JSON text. A regex cannot tell a real key from the same text
// inside a string value: a nickname containing
//   "SteamOwnerID": 123
// matched, the injected twin landed inside the string, and the
// response either failed to parse or silently corrupted the value.
// Instead, walk the JSON with a tiny recursive-descent scanner that
// knows where strings start and end (escapes included) and only
// records real object keys. Anything unparseable is returned
// untouched, so callers keep their existing fallback behaviour.

function scanObjectEntries(text) {
  const entries = [];
  const objectKeys = new Map();
  let index = 0;
  let nextObjectId = 0;

  function fail() {
    throw new Error('invalid JSON');
  }

  function skipWhitespace() {
    while (index < text.length && ' \t\n\r'.includes(text[index])) index += 1;
  }

  function parseString() {
    // text[index] is the opening quote; find the closing one,
    // honouring backslash escapes, then decode via JSON.parse.
    const start = index;
    index += 1;
    let escaped = false;
    while (index < text.length) {
      const char = text[index];
      if (char === '\\') {
        escaped = true;
        index += 2;
      } else if (char === '"') {
        index += 1;
        // Fast path: most strings have no escapes, so the value
        // is the raw slice - JSON.parse per string was the bulk
        // of the scanner's cost on large responses.
        const value = escaped
          ? JSON.parse(text.slice(start, index))
          : text.slice(start + 1, index - 1);
        return { value, start, end: index };
      } else {
        index += 1;
      }
    }
    return fail();
  }

  function parseValue() {
    skipWhitespace();
    const start = index;
    const char = text[index];
    if (char === '{') {
      parseObject();
      return { type: 'object', start, end: index };
    }
    if (char === '[') {
      parseArray();
      return { type: 'array', start, end: index };
    }
    if (char === '"') {
      const parsed = parseString();
      return {
        type: 'string', value: parsed.value, start, end: index,
      };
    }
    // Number or literal (true/false/null): runs to the next
    // structural delimiter or whitespace.
    while (index < text.length && !',}] \t\n\r'.includes(text[index])) index += 1;
    if (index === start) fail();
    const raw = text.slice(start, index);
    return {
      type: (/^-?\d/.test(raw)) ? 'number' : 'literal', raw, start, end: index,
    };
  }

  function parseObject() {
    const objectId = nextObjectId;
    nextObjectId += 1;
    const keys = new Set();
    objectKeys.set(objectId, keys);
    index += 1; // {
    skipWhitespace();
    if (text[index] === '}') {
      index += 1;
      return;
    }
    for (;;) {
      skipWhitespace();
      if (text[index] !== '"') fail();
      const key = parseString();
      // Only twin presence matters for de-duplication.
      if (key.value.startsWith('s_')) keys.add(key.value);
      skipWhitespace();
      if (text[index] !== ':') fail();
      index += 1;
      const value = parseValue();
      // Record only keys a twin edit can touch (the 64-bit fields
      // and their s_ twins); recording every key of a large bot
      // list allocated an entry object per field for nothing.
      if (UINT64_FIELDS.includes(key.value) || /^s_\w+$/.test(key.value)) {
        entries.push({
          objectId,
          key: key.value,
          keyStart: key.start,
          keyEnd: key.end,
          valueType: value.type,
          value: value.value,
          rawValue: value.raw,
          valueStart: value.start,
          valueEnd: value.end,
        });
      }
      skipWhitespace();
      if (text[index] === ',') {
        index += 1;
      } else if (text[index] === '}') {
        index += 1;
        return;
      } else {
        fail();
      }
    }
  }

  function parseArray() {
    index += 1; // [
    skipWhitespace();
    if (text[index] === ']') {
      index += 1;
      return;
    }
    for (;;) {
      parseValue();
      skipWhitespace();
      if (text[index] === ',') {
        index += 1;
      } else if (text[index] === ']') {
        index += 1;
        return;
      } else {
        fail();
      }
    }
  }

  parseValue();
  skipWhitespace();
  if (index !== text.length) fail();
  return { entries, objectKeys };
}

function applyEdits(text, edits) {
  // edits: { start, end, replacement } in original offsets.
  // Build the result in one forward pass; the old back-to-front
  // slicing copied the whole response once per edit (quadratic
  // on responses with many bots/configs).
  if (!edits.length) return text;
  const sorted = edits.sort((a, b) => a.start - b.start);
  const parts = [];
  let cursor = 0;
  sorted.forEach(edit => {
    parts.push(text.slice(cursor, edit.start), edit.replacement);
    cursor = edit.end;
  });
  parts.push(text.slice(cursor));
  return parts.join('');
}

// Derive the exact s_<field> string twin from the raw response text
// (digits there are still exact, before JSON.parse rounds them).
// Only real numeric object values count; identical text inside a
// string value is left alone, and an object that already carries
// the twin (before or after the numeric field) is not duplicated.
export function injectUint64Twins(text) {
  let scanned;
  try {
    scanned = scanObjectEntries(text);
  } catch (err) {
    return text;
  }

  const edits = [];
  scanned.entries.forEach(entry => {
    if (!UINT64_FIELDS.includes(entry.key)) return;
    if (entry.valueType !== 'number' || !/^\d+$/.test(entry.rawValue)) return;
    if (scanned.objectKeys.get(entry.objectId).has(`s_${entry.key}`)) return;
    edits.push({
      start: entry.valueEnd,
      end: entry.valueEnd,
      replacement: `, "s_${entry.key}": "${entry.rawValue}"`,
    });
  });

  return applyEdits(text, edits);
}

// Inverse for config downloads: "s_<field>": "123" becomes
// "<field>": 123 with the exact digits, again only for real keys -
// the same text inside a nickname or other string stays untouched.
export function restoreUint64Twins(text) {
  let scanned;
  try {
    scanned = scanObjectEntries(text);
  } catch (err) {
    return text;
  }

  const edits = [];
  scanned.entries.forEach(entry => {
    const match = /^s_(\w+)$/.exec(entry.key);
    if (!match) return;
    if (entry.valueType !== 'string' || !/^\d+$/.test(entry.value)) return;
    edits.push({ start: entry.keyStart, end: entry.keyEnd, replacement: `"${match[1]}"` });
    edits.push({ start: entry.valueStart, end: entry.valueEnd, replacement: entry.value });
  });

  return applyEdits(text, edits);
}
