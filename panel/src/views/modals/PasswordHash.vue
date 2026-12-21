<template>
  <main v-if="label" class="main-container main-container--bot-profile">
    <h2 class="title">{{ $t('hash') }}</h2>

    <template v-if="loading">
      <h3 class="subtitle">
        <FontAwesomeIcon icon="spinner" size="lg" spin></FontAwesomeIcon>
      </h3>
    </template>
    <template v-else-if="loadError">
      <p class="subtitle">{{ $t('config-load-error') }}: {{ loadError }}</p>
      <div class="form-item">
        <div class="form-item__buttons form-item__buttons--center">
          <button class="button button--confirm" @click="load">{{ $t('retry') }}</button>
          <button class="button" @click="goBack">{{ $t('cancel') }}</button>
        </div>
      </div>
    </template>
    <template v-else>
      <div class="form-item">
        <ConfigEditor
          :fields="fields"
          :model="config"
          :deleteDefaultValues="false"
          bare
        ></ConfigEditor>

        <div class="form-item__code">
          <div>
            <label for="hash" class="form-item__label">{{ label }}</label>
            <input id="hash" v-model="hash" class="form-item__input" type="password" autocomplete="new-password" @keydown.enter="savePassword">
          </div>
          <div class="form-item__buttons form-item__buttons--column">
            <button v-tooltip="tooltip" type="button" class="button button--helper" :aria-label="tooltip" @click="switchInputType">
              <FontAwesomeIcon v-if="inputHidden" icon="eye" size="lg"></FontAwesomeIcon>
              <FontAwesomeIcon v-else icon="eye-slash" size="lg"></FontAwesomeIcon>
            </button>
          </div>
        </div>

        <div class="form-item__buttons form-item__buttons--center">
          <button class="button" :disabled="!hash" @click="savePassword">
            <FontAwesomeIcon v-if="saving" icon="spinner" spin></FontAwesomeIcon>
            <span v-else>{{ $t('hash') }}</span>
          </button>

          <button class="button" @click="goBack">
            {{ $t('cancel') }}
          </button>
        </div>
      </div>
    </template>
  </main>
</template>

<script>
  import { mapGetters } from 'vuex';
  import ConfigEditor from '../../components/Config/Editor.vue';
  import fetchConfigSchema from '../../utils/fetchConfigSchema';
  import loadParameterDescriptions from '../../utils/loadParameterDescriptions';
  import { clearAllDrafts } from '../../utils/configDraft';

  export default {
    name: 'PasswordHash',
    components: {
      ConfigEditor,
    },
    beforeRouteLeave(to, from, next) {
      // Returning to the editor (Cancel / X / Escape / a
      // successful hash-encrypt) or an auth detour keeps the
      // stashed config draft for restoration. Any other exit
      // abandons it - and a typed secret / changed format -
      // so guard it like every other unsaved edit instead of
      // leaving the draft to resurrect on a later open.
      if (['config', 'xrf-config', 'setup'].includes(to.name)) {
        next();
        return;
      }
      if (this.hasUnsavedChanges()) {
        // eslint-disable-next-line no-alert
        if (!window.confirm(this.$t('config-unsaved-leave'))) {
          next(false);
          return;
        }
      }
      clearAllDrafts();
      next();
    },
    data() {
      return {
        hash: '',
        inputHidden: true,
        config: {},
        loading: true,
        loadError: '',
        fields: [],
        saving: false,
        loadedFormat: undefined,
      };
    },
    computed: {
      ...mapGetters({
        version: 'xrf/version',
      }),
      label() {
        return this.$route.params.label;
      },
      key() {
        return `${this.$route.params.label}Format`;
      },
      tooltip() {
        return this.inputHidden ? this.$t('input-switch-show') : this.$t('input-switch-hide');
      },
    },
    async created() {
      if (!this.label) {
        this.$router.replace({ name: 'config' });
        return;
      }
      await this.load();
    },
    methods: {
      hasUnsavedChanges() {
        return !!this.hash
          || (typeof this.loadedFormat !== 'undefined'
            && this.config[this.key] !== this.loadedFormat);
      },
      // Modal X/background/Escape = Cancel (see AppModal).
      cancelModal() {
        this.goBack();
      },
      goBack() {
        // Explicit target, not router.back(): on a deep link
        // there is no in-panel history, and back() left the
        // panel (or did nothing). The stashed global draft is
        // restored by the config page on load.
        this.$router.push({ name: 'config' });
      },
      async load() {
        this.loading = true;
        this.loadError = '';
        try {
          const [
            { GlobalConfig: model },
            { body: fields },
            descriptions,
          ] = await Promise.all([
            this.$http.get('xrf'),
            fetchConfigSchema('XRF.Storage.GlobalConfig'),
            loadParameterDescriptions(this.version, this.$i18n.locale),
          ]);

          this.config = { [this.key]: model[this.key] };
          this.loadedFormat = model[this.key];

          const description = (!descriptions[this.key])
            ? this.$t('description-not-found')
            : descriptions[this.key].replace(/<a href="/g, '<a target="_blank" rel="noreferrer noopener" href="');
          this.fields = [{ description, ...fields[this.key] }];
        } catch (err) {
          // A failed load used to spin forever with no way out.
          this.loadError = err.message;
        } finally {
          this.loading = false;
        }
      },
      switchInputType() {
        this.inputHidden = !this.inputHidden;
        const field = document.getElementById('hash');

        if (field.getAttribute('type') === 'password') field.setAttribute('type', 'text');
        else field.setAttribute('type', 'password');
      },
      async savePassword() {
        if (this.saving) return;
        this.saving = true;

        try {
          const ipcPassword = await this.$http.post('xrf/hash', {
            HashingMethod: this.config[this.key],
            StringToHash: this.hash,
          });

          const params = { ipcPassword, ipcPasswordFormat: this.config[this.key] };

          this.$info(this.$t('hash-success'));
          this.$router.push({ name: 'config', params });
        } catch (err) {
          this.$error(err.message);
        } finally {
          this.saving = false;
        }
      },
    },
  };
</script>

<style lang="scss" scoped>
.form-item__code {
  padding: 0 1em 1em;
}
</style>
