<script>
  import InputDescription from './InputDescription.vue';
  import InputLabel from './InputLabel.vue';
  import { validateFieldValue } from '../../../utils/validator';

  function cloneValue(value) {
    return (value !== null && typeof value === 'object')
      ? JSON.parse(JSON.stringify(value))
      : value;
  }

  // A collection field whose stored value is null/missing (older
  // config, partial payload) must still render and accept entries
  // instead of throwing on value.length / value.includes.
  function normalizeValue(value, schema) {
    if (['hashSet', 'list'].includes(schema.type)) return Array.isArray(value) ? value : [];
    if (schema.type === 'dictionary') return (value && typeof value === 'object' && !Array.isArray(value)) ? value : {};
    return value;
  }

  function valuesEqual(a, b) {
    if (a === b) return true;
    if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') return false;
    if (Array.isArray(a) !== Array.isArray(b)) return false;
    const aKeys = Object.keys(a);
    const bKeys = Object.keys(b);
    if (aKeys.length !== bKeys.length) return false;
    return aKeys.every(key => Object.prototype.hasOwnProperty.call(b, key) && valuesEqual(a[key], b[key]));
  }

  export default {
    name: 'InputField',
    components: { InputLabel, InputDescription },
    props: {
      schema: {
        type: Object,
        required: true,
      },
      currentValue: {
        defaultValue: true,
      },
    },
    data() {
      const initialValue = (typeof this.currentValue !== 'undefined') ? this.currentValue : this.schema.defaultValue;

      return {
        value: cloneValue(normalizeValue(initialValue, this.schema)),
        showDescription: false,
      };
    },
    computed: {
      defaultValue() {
        return this.schema.defaultValue;
      },
      label() {
        return this.schema.label || this.schema.param || this.schema.paramName;
      },
      field() {
        return this.schema.paramName;
      },
      placeholder() {
        // 0 / false / '' are real defaults, not "no placeholder".
        return (typeof this.schema.placeholder !== 'undefined')
          ? this.schema.placeholder
          : this.schema.defaultValue;
      },
      // Unique per mounted field: the same paramName can appear in
      // two editors on one page (merged Config, Mass Editor), and
      // a label pointing at a duplicate id focuses the wrong field.
      controlId() {
        return `${this.field}-${this._uid}`;
      },
      description() {
        return this.schema.description;
      },
      hasDescription() {
        return !!this.description;
      },
      isValid() {
        return !this.hasErrors;
      },
      hasErrors() {
        return this.errors.length;
      },
      errors() {
        return validateFieldValue(this.value, this.schema);
      },
      errorText() {
        return this.errors.map(error => `Value is ${error}!`).join(' ');
      },
    },
    watch: {
      value: {
        handler: 'update',
        deep: true,
      },
      // The parent can replace the whole model under a mounted
      // editor (BotCopy source switch, draft restore, encrypt
      // result): field components are keyed by param and reused,
      // so without resync they kept showing - and on save,
      // posting - the previous bot's values. Our own edits echo
      // back through the model as an equal clone and are ignored.
      currentValue(newValue) {
        const effective = normalizeValue(
          (typeof newValue !== 'undefined') ? newValue : this.schema.defaultValue,
          this.schema,
        );
        if (valuesEqual(effective, this.value)) return;
        this._suppressUpdate = true;
        this.value = cloneValue(effective);
        if (typeof this.onResync === 'function') this.onResync();
      },
    },
    methods: {
      // Default: the value watcher is async, so emit synchronously
      // to make sure the model holds the latest keystrokes at save
      // time. Fields with a pending entry override this.
      commitPending() {
        this._suppressUpdate = false;
        this.update();
        return true;
      },
      // What commitPending() WOULD write, computed without
      // mutating anything. Unsaved-changes checks use this: the
      // old check called flushPending(), so merely asking "are
      // there unsaved changes?" committed a half-typed tag,
      // dictionary entry or SteamUserPermissions grant into the
      // model (and a cancelled bot switch kept the mutation).
      pendingValue() {
        return this.value;
      },
      hasPendingChange(modelValue) {
        const effective = normalizeValue(
          (typeof modelValue !== 'undefined') ? modelValue : this.schema.defaultValue,
          this.schema,
        );
        return !valuesEqual(normalizeValue(this.pendingValue(), this.schema), effective);
      },
      onResync() {},
      update() {
        if (this._suppressUpdate) {
          this._suppressUpdate = false;
          return;
        }
        this.$emit('update', cloneValue(this.value), this.field);
      },
      toggleDescription() {
        this.showDescription = !this.showDescription;
      },
    },
  };
</script>
