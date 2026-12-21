<template>
  <div class="bgr__input">
    <div class="form-item">
      <textarea ref="user-input" v-model="userInput" class="form-item__textarea" cols="70" rows="15" :placeholder="$t('bgr-keys-insert') + '\n\n' + $t('bgr-keys-insert-example')" spellcheck="false"></textarea>
    </div>

    <div class="form-item">
      <div class="form-item__buttons form-item__buttons--center">
        <button class="button button--confirm" @click="$emit('check', keys, userInput)">
          {{ $t('check') }}
        </button>
      </div>
    </div>
  </div>
</template>

<script>
  // Steam keys: 3-5 groups of 4-7 alphanumerics. Case-insensitive
  // (pasted lowercase keys used to be missed entirely) and not
  // matched inside a longer alphanumeric word. Keys are stored
  // uppercased, as Steam prints them.
  const keyRegex = /(^|[^0-9A-Za-z])([0-9A-Za-z]{4,7}(?:-[0-9A-Za-z]{4,7}){2,4})(?![0-9A-Za-z])/;

  export default {
    name: 'BgrInput',
    data() {
      return {
        userInput: '',
        userDelimiter: '',
      };
    },
    computed: {
      keys() {
        const lines = this.userInput
          .trim()
          .split(/\r?\n/)
          .map(line => line.trim())
          .filter(line => !!line);

        return this.parseKeys(lines);
      },
    },
    mounted() {
      this.$refs['user-input'].focus();
    },
    methods: {
      detectKeyNamePair(line) {
        if (!line) return { key: null, name: '' };
        const match = keyRegex.exec(line);
        if (!match) return { key: null, name: line.trim() };

        const key = match[2].toUpperCase();
        const keyIndex = match.index + match[1].length;
        const before = line.slice(0, keyIndex).trim();
        const after = line.slice(keyIndex + match[2].length).trim();
        let name = before || after;

        if (this.userDelimiter && name.includes(this.userDelimiter)) {
          // "Name <delim> KEY" keeps the part before the
          // delimiter, "KEY <delim> Name" the part after it. The
          // old slice used the delimiter length as the end index
          // and truncated every such name to a few characters.
          name = before
            ? before.slice(0, before.lastIndexOf(this.userDelimiter)).trim()
            : after.slice(after.indexOf(this.userDelimiter) + this.userDelimiter.length).trim();
          return { key, name };
        }

        // Strip one separator left next to the key
        // ("Game: KEY", "KEY - Game", "KEY\tGame").
        name = name.replace(/^[\s:;|,\-\t]+/, '').replace(/[\s:;|,\-\t]+$/, '').trim();
        return { key, name };
      },
      parseKeys(lines) {
        const keys = {};
        const pairs = lines.map(line => this.detectKeyNamePair(line));

        for (let i = 0; i < pairs.length; i += 1) {
          const pair = pairs[i];
          const next = pairs[i + 1];

          if (pair.key && pair.name) {
            if (!(pair.key in keys)) keys[pair.key] = pair.name;
          } else if (pair.key && next && !next.key && next.name) {
            // Key on one line, its name on the next: consume
            // both (the old loop re-read the name line and could
            // pair it with the following key as well).
            if (!(pair.key in keys)) keys[pair.key] = next.name;
            i += 1;
          } else if (!pair.key && pair.name && next && next.key && !next.name) {
            // Name first, key on the next line.
            if (!(next.key in keys)) keys[next.key] = pair.name;
            i += 1;
          } else if (pair.key) {
            if (!(pair.key in keys)) keys[pair.key] = pair.key;
          }
          // A name with no key anywhere near it is not a key.
        }

        return keys;
      },
    },
  };
</script>
