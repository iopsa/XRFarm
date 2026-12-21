/* global BigInt */
const steamidRegex = /^[1-9][0-9]{16,17}$/;

function isInteger(value) {
  if (typeof value === 'number') return Number.isInteger(value);
  return typeof value === 'string' && /^-?\d+$/.test(value.trim());
}

export function steamid() {
  return function validate(value, schema) {
    const errors = [];

    // Empty pending tag element (no schema): not an error yet.
    if ((value === '' || value === null || typeof value === 'undefined') && !schema) return errors;

    if (!isInteger(value)) errors.push('not a number');
    else if (!steamidRegex.test(`${value}`) && `${value}` !== '0') errors.push('not valid steamid');

    return errors;
  };
}

function limitedNumber(min, max) {
  return function validate(value, schema) {
    const errors = [];

    // An empty pending tag element is not an error yet (InputTag
    // validates the element being typed, without a schema); an
    // empty committed numeric field is.
    if (value === '' || value === null || typeof value === 'undefined') {
      if (schema && !schema.nullable) errors.push('not a number');
      return errors;
    }

    if (!isInteger(value)) {
      errors.push('not a number');
      return errors;
    }

    const numeric = Number(value);
    // Schema minimum/maximum narrow the type range (they used to
    // be carried through the schema and then ignored, so e.g. a
    // 1..10 field happily saved 0 or 99).
    const schemaMin = (schema && typeof schema.minimum === 'number') ? schema.minimum : min;
    const schemaMax = (schema && typeof schema.maximum === 'number') ? schema.maximum : max;
    if (numeric < Math.max(min, schemaMin)) errors.push(`lesser than allowed (${Math.max(min, schemaMin)})`);
    if (numeric > Math.min(max, schemaMax)) errors.push(`greater than allowed (${Math.min(max, schemaMax)})`);

    return errors;
  };
}

// A uint64 field is not necessarily a SteamID (SteamMasterClanID
// is a clan ID, 0 means unset): validate the actual 64-bit range
// exactly with BigInt instead of a SteamID shape. A JS number
// beyond the safe-integer range has already been rounded, so it
// can never be posted back exactly and is rejected; the exact
// value always travels as the s_ string twin.
const UINT64_MAX = (typeof BigInt === 'function') ? BigInt('18446744073709551615') : null;

export function uint64() {
  return function validate(value, schema) {
    const errors = [];
    if (value === '' || value === null || typeof value === 'undefined') {
      if (schema && !schema.nullable) errors.push('not a number');
      return errors;
    }
    if (typeof value === 'number') {
      if (!Number.isSafeInteger(value) || value < 0) errors.push('not a valid uint64');
      else if (schema && typeof schema.minimum === 'number' && value < schema.minimum) errors.push(`lesser than allowed (${schema.minimum})`);
      else if (schema && typeof schema.maximum === 'number' && value > schema.maximum) errors.push(`greater than allowed (${schema.maximum})`);
      return errors;
    }
    const text = `${value}`.trim();
    if (!/^\d+$/.test(text)) {
      errors.push('not a number');
      return errors;
    }
    if (UINT64_MAX !== null && BigInt(text) > UINT64_MAX) errors.push('greater than allowed (18446744073709551615)');
    if (UINT64_MAX !== null && schema && typeof schema.minimum !== 'undefined'
      && BigInt(text) < BigInt(`${schema.minimum}`)) errors.push(`lesser than allowed (${schema.minimum})`);
    if (UINT64_MAX !== null && schema && typeof schema.maximum !== 'undefined'
      && BigInt(text) > BigInt(`${schema.maximum}`)) errors.push(`greater than allowed (${schema.maximum})`);
    return errors;
  };
}

const typeValidators = {
  byte: limitedNumber(0, 255),
  uint16: limitedNumber(0, 65535),
  uint32: limitedNumber(0, 4294967295),
  uint64: uint64(),
};

function sameValidValue(value, allowed) {
  if (value === allowed) return true;
  // 64-bit values travel as strings while validValues may list
  // numbers (and vice versa); compare those by exact text.
  if ((typeof value === 'string' || typeof value === 'number')
    && (typeof allowed === 'string' || typeof allowed === 'number')) {
    return `${value}` === `${allowed}`;
  }
  return false;
}

// Full field validation: the type range plus every constraint
// the schema actually declares - minimum/maximum (in the type
// validators above), x-valid-values, maxItems, and the element
// constraints of collections/dictionaries. Save handlers block
// on this; previously validValues/maxItems were parsed from the
// OpenAPI schema and then never enforced anywhere.
export function validateFieldValue(value, field) {
  if (!field) return [];
  const errors = [];

  if (value === '' || value === null || typeof value === 'undefined') {
    if (Object.prototype.hasOwnProperty.call(typeValidators, field.type)) {
      errors.push(...typeValidators[field.type](value, field));
    }
    return errors;
  }

  if (Object.prototype.hasOwnProperty.call(typeValidators, field.type)) {
    errors.push(...typeValidators[field.type](value, field));
  } else if ((field.type === 'string' || field.type === 'enum' || field.type === 'flag')
    && typeof field.minimum === 'number' && typeof value === 'number' && value < field.minimum) {
    errors.push(`lesser than allowed (${field.minimum})`);
  } else if ((field.type === 'string' || field.type === 'enum' || field.type === 'flag')
    && typeof field.maximum === 'number' && typeof value === 'number' && value > field.maximum) {
    errors.push(`greater than allowed (${field.maximum})`);
  }

  if (Array.isArray(field.validValues) && field.validValues.length
    && !Array.isArray(value)
    && !field.validValues.some(allowed => sameValidValue(value, allowed))) {
    errors.push(`not one of the allowed values (${field.validValues.join(', ')})`);
  }

  if (Array.isArray(value)) {
    if (typeof field.maxItems === 'number' && value.length > field.maxItems) {
      errors.push(`more than ${field.maxItems} items`);
    }
    if (field.values) {
      value.forEach(item => {
        validateFieldValue(item, field.values).forEach(error => {
          if (!errors.includes(error)) errors.push(error);
        });
      });
    }
  }

  if (field.type === 'dictionary' && value && typeof value === 'object') {
    Object.entries(value).forEach(([key, entryValue]) => {
      if (field.key) {
        validateFieldValue(key, field.key).forEach(error => {
          if (!errors.includes(error)) errors.push(error);
        });
      }
      if (field.value) {
        validateFieldValue(entryValue, field.value).forEach(error => {
          if (!errors.includes(error)) errors.push(error);
        });
      }
    });
  }

  return errors;
}

export default typeValidators;
