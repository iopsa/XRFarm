<template>
  <main class="main-container main-container--fullheight">
    <div class="container">
      <template v-if="loading">
        <h3 class="subtitle">
          <FontAwesomeIcon icon="spinner" size="lg" spin></FontAwesomeIcon>
        </h3>
      </template>
      <template v-else-if="loadError">
        <p class="subtitle">{{ $t('config-load-error') }}: {{ loadError }}</p>
        <div class="form-item">
          <div class="form-item__buttons form-item__buttons--center">
            <button class="button button--confirm" @click="loadConfig">{{ $t('retry') }}</button>
          </div>
        </div>
      </template>
      <template v-else>
        <ConfigEditor
          ref="editor"
          :fields="fields"
          :model="model"
          :categories="displayCategories ? categories : null"
          :descriptions="descriptions"
          :deleteDefaultValues="false"
          idPrefix="xrf"
          @change="onEditorChange"
        ></ConfigEditor>

        <div class="form-item form-item--download-config">
          <div class="form-item__buttons">
            <button v-if="!embedded" class="button button--confirm" @click="onSave">
              <FontAwesomeIcon v-if="saving" icon="spinner" spin></FontAwesomeIcon>
              <span v-else>{{ $t('save') }}</span>
            </button>

            <button class="button button--link pull-right" :disabled="!isLoaded" @click="onDownload">
              {{ $t('download-raw-config') }}
            </button>
          </div>
        </div>
      </template>
    </div>
  </main>
</template>

<script>
  import { mapGetters } from 'vuex';
  import ConfigEditor from '../components/Config/Editor.vue';
  import loadParameterDescriptions from '../utils/loadParameterDescriptions';
  import fetchConfigSchema from '../utils/fetchConfigSchema';
  import { downloadConfig } from '../utils/download';
  import { asfCategories } from '../utils/configCategories';
  import isSameConfig from '../utils/isSameConfig';
  import * as configDraft from '../utils/configDraft';
  import stripNumericUint64Twins from '../utils/uint64';

  export default {
    name: 'XRFConfig',
    metaInfo() {
      if (this.embedded) return {};
      return {
        title: this.$t('xrf-config'),
      };
    },
    components: { ConfigEditor },
    beforeRouteLeave(to, from, next) {
      // The hash helper (and an auth detour through Setup)
      // replaces this page; keep unsaved edits for the return.
      if (to.name === 'password-hash' || to.name === 'setup') {
        this.stashUnsavedDraft();
        next();
        return;
      }
      if (!this._leaveConfirmed && this.hasUnsavedChanges()) {
        // eslint-disable-next-line no-alert
        if (!window.confirm(this.$t('config-unsaved-leave'))) {
          next(false);
          return;
        }
      }
      this._leaveConfirmed = false;
      configDraft.clearDraft('global');
      next();
    },
    props: {
      embedded: {
        type: Boolean,
        default: false,
      },
    },
    data() {
      return {
        loading: false,
        saving: false,
        loadError: '',
        isLoaded: false,
        loadedSnapshot: null,
        dirty: false,
        loadSequence: 0,
        fields: [],
        model: {},
        descriptions: {},
        categories: asfCategories,
      };
    },
    computed: {
      ...mapGetters({
        version: 'xrf/version',
        displayCategories: 'settings/displayCategories',
      }),
    },
    watch: {
      $route: {
        immediate: true,
        async handler() {
          if (!['xrf-config', 'config'].includes(this.$route.name)) return;
          await this.loadConfig();
        },
      },
    },
    methods: {
      onEditorChange() {
        if (this.isLoaded) this.dirty = true;
      },
      hasUnsavedChanges() {
        if (!this.isLoaded) return false;
        // Non-mutating pending check; edited-back-to-loaded is clean.
        if (this.$refs.editor && this.$refs.editor.hasPendingChanges()) return true;
        if (!this.dirty) return false;
        if (this.loadedSnapshot
          && isSameConfig(this.model, JSON.parse(this.loadedSnapshot), { exact: true })) return false;
        return true;
      },
      stashUnsavedDraft() {
        if (this.loading || !this.isLoaded) return;
        if (this.hasUnsavedChanges()) configDraft.stashDraft('global', this.model, this.loadedSnapshot);
        else configDraft.clearDraft('global');
      },
      async loadConfig() {
        this.loadSequence += 1;
        const sequence = this.loadSequence;
        this.loading = true;
        this.loadError = '';
        this.isLoaded = false;
        this.loadedSnapshot = null;
        this.dirty = false;
        this.model = {};
        this.fields = [];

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

          Object.keys(model).forEach(key => {
            if (key.startsWith('s_')) delete model[key.substr(2)];
          });

          if (sequence !== this.loadSequence) return;
          this.model = model;
          this.loadedSnapshot = JSON.stringify(model);

          const draft = configDraft.takeDraft('global');
          if (draft) {
            this.model = configDraft.mergeDraftModel(this.model, draft);
            // Conflict base stays the snapshot the edits were
            // made against (see BotConfig): a server change made
            // during the detour must not be silently overwritten.
            if (draft.base) this.loadedSnapshot = JSON.stringify(draft.base);
          }

          // if we got routed to xrf-config with params, we propably
          // came from PasswordHash.vue and want to set ipc data from params
          if (Object.keys(this.$route.params).length !== 0) {
            // only set the values if they exist in the params
            if (typeof this.$route.params.ipcPassword !== 'undefined') {
              this.model.IPCPassword = this.$route.params.ipcPassword;
            }
            if (typeof this.$route.params.ipcPasswordFormat !== 'undefined') {
              this.model.IPCPasswordFormat = this.$route.params.ipcPasswordFormat;
            }
          }

          this.dirty = !isSameConfig(this.model, JSON.parse(this.loadedSnapshot), { exact: true });

          const extendedFields = {
            IPCPassword: { placeholder: this.$t('keep-unchanged') },
            LicenseID: { placeholder: this.$t('keep-unchanged') },
          };

          this.fields = Object.keys(fields).map(key => {
            const description = (!descriptions[key])
              ? this.$t('description-not-found')
              : descriptions[key].replace(/<a href="/g, '<a target="_blank" rel="noreferrer noopener" href="');

            return { description, ...fields[key], ...(extendedFields[key] || []) };
          });

          // Sort the config properties alphabetically to make them easier to find when not using config categories
          if (!this.displayCategories) this.fields = this.fields.sort((a, b) => a.paramName.localeCompare(b.paramName));
          this.isLoaded = true;
        } catch (err) {
          if (sequence === this.loadSequence) {
            this.model = {};
            this.fields = [];
            this.isLoaded = false;
            this.loadedSnapshot = null;
            this.loadError = err.message;
            this.$error(err.message);
          }
        } finally {
          if (sequence === this.loadSequence) this.loading = false;
        }
      },
      // Returns 'saved', 'unchanged' or 'failed'. Callers (the merged
      // Config page) must not treat a failure as "unchanged": that
      // used to save the UI settings, reload, and silently discard
      // the XRF edits that had just failed.
      async onSave() {
        if (this.saving || this.loading || !this.isLoaded) return 'failed';

        if (this.$refs.editor && !this.$refs.editor.flushPending()) {
          this.$error(this.$t('config-invalid-values'));
          this.$info(this.$t('config-not-saved'));
          return 'failed';
        }

        if (this.$refs.editor && !this.$refs.editor.isValid) {
          this.$error(this.$t('config-invalid-values'));
          this.$info(this.$t('config-not-saved'));
          return 'failed';
        }

        this.saving = true;

        try {
          // Deep snapshot BEFORE any await: edits made while the
          // save is in flight must not leak into this post, and
          // its completion must not mark those later edits clean
          // (the old code stringified the live model after the
          // post and cleared dirty, silently losing them).
          let snapshot = JSON.parse(JSON.stringify(this.model));
          let model = stripNumericUint64Twins(snapshot);
          let snapshotText = JSON.stringify(snapshot);

          // fetch current XRF config
          const { GlobalConfig: oldConfig } = await this.$http.get('xrf');

          // we do not want to save identical config (exact: a
          // removed key is a change that must be posted)
          if (isSameConfig(model, oldConfig, { exact: true })) {
            configDraft.clearDraft('global');
            this.loadedSnapshot = snapshotText;
            this.dirty = !isSameConfig(this.model, snapshot, { exact: true });
            this.$info(this.$t('config-no-changes'));
            this.$info(this.$t('config-not-saved'));
            return 'unchanged';
          }

          // Whole-config conflict: the server copy moved since
          // this page loaded it (another tab/session saved).
          // Merge three-way (see BotConfig): non-overlapping
          // edits combine; conflicting keys offer a reload
          // instead of failing every retry against a stale base.
          if (this.loadedSnapshot
            && !isSameConfig(JSON.parse(this.loadedSnapshot), oldConfig, { exact: true })) {
            const { merged, conflicts } = configDraft.mergeConfigChanges(JSON.parse(this.loadedSnapshot), snapshot, oldConfig);
            if (conflicts.length) {
              this.$error(this.$t('config-conflict'));
              this.$info(this.$t('config-not-saved'));
              // eslint-disable-next-line no-alert
              if (window.confirm(this.$t('config-conflict-reload'))) await this.loadConfig();
              return 'failed';
            }
            snapshot = JSON.parse(JSON.stringify(merged));
            model = stripNumericUint64Twins(JSON.parse(JSON.stringify(merged)));
            snapshotText = JSON.stringify(snapshot);
            this.model = JSON.parse(JSON.stringify(merged));
            this.loadedSnapshot = JSON.stringify(oldConfig);
            this.$info(this.$t('config-conflict-merged'));
          }

          // LicenseID is a hidden field (never rendered), so an
          // invalid value already in the config file cannot be
          // corrected from this page and must not block every save
          // invisibly: drop the invalid hidden value from the post
          // (the server regenerates/ignores it) instead of failing.
          // A changed-but-invalid value is still reported.
          if (model.LicenseID) {
            const pattern = /^[0-9a-fA-F]{8}-?[0-9a-fA-F]{4}-?[0-9a-fA-F]{4}-?[0-9a-fA-F]{4}-?[0-9a-fA-F]{12}$/;
            if (!pattern.test(model.LicenseID)) {
              if (model.LicenseID === oldConfig.LicenseID) {
                delete model.LicenseID;
              } else {
                this.$error(this.$t('config-invalid-license'));
                this.$info(this.$t('config-not-saved'));
                return 'failed';
              }
            }
          }

          await this.$http.post('xrf', { globalConfig: model });
          configDraft.clearDraft('global');
          this.loadedSnapshot = snapshotText;
          // Edited again while saving: still unsaved work. The
          // restart below replaces the page, so stash those edits
          // as a draft instead of dropping them with the reload.
          this.dirty = !isSameConfig(this.model, snapshot, { exact: true });
          if (this.dirty) configDraft.stashDraft('global', this.model, snapshotText);
          this.$info(this.$t('restart-initiated'));
          this.$router.push({ name: 'setup', params: { restart: true } });
          return 'saved';
        } catch (err) {
          this.$error(err.message);
          this.$info(this.$t('config-not-saved'));
          return 'failed';
        } finally {
          this.saving = false;
        }
      },
      onDownload() {
        if (!this.isLoaded) return;
        downloadConfig(this.model, 'XRF');
      },
    },
  };
</script>
