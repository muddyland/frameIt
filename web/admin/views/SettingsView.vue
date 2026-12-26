<script setup lang="ts">
import { Clapperboard, Images, KeyRound, LogIn, SlidersHorizontal, Tv } from '@lucide/vue';
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { onBeforeRouteLeave, RouterLink, useRoute, useRouter } from 'vue-router';

import { api } from '../api/client';
import type { ApiToken, CreatedApiToken, Settings } from '../api/types';
import { copyText } from '../clipboard';
import { timeSince } from '../format';
import { changesFrom, formFrom, validateForm, type SettingsErrors, type SettingsForm } from '../settingsForm';
import ChangePasswordDialog from '../components/ChangePasswordDialog.vue';
import SsoSettings from '../components/SsoSettings.vue';
import UiButton from '../components/ui/UiButton.vue';
import UiField from '../components/ui/UiField.vue';
import UiModal from '../components/ui/UiModal.vue';
import UiToggle from '../components/ui/UiToggle.vue';
import { useConfirmStore } from '../stores/confirm';
import { usePostersStore } from '../stores/posters';
import { useSessionStore } from '../stores/session';
import { useToastStore } from '../stores/toasts';
import { useTrailersStore } from '../stores/trailers';

const ROTATIONS = [
  { value: '0', label: '0° — Landscape (normal)' },
  { value: '90', label: '90° — Portrait (rotated right)' },
  { value: '180', label: '180° — Upside down' },
  { value: '270', label: '270° — Portrait (rotated left)' },
];

/**
 * One section at a time, named in the address so it can be linked to. All of them
 * stay in the page: they are one form, and an edit survives a look elsewhere.
 */
const SECTIONS = [
  { id: 'frames', label: 'New frames', icon: Tv, fields: ['interval', 'rotation', 'pinnedType', 'pinnedId'] },
  {
    id: 'content',
    label: 'Content',
    icon: Images,
    fields: ['titleAbove', 'titleBelow', 'titleAboveOptions', 'titleBelowOptions', 'weight'],
  },
  { id: 'now-playing', label: 'Now Playing', icon: Clapperboard, fields: ['stale'] },
  { id: 'api-tokens', label: 'API tokens', icon: KeyRound, fields: [] },
  {
    id: 'sso',
    label: 'Single sign-on',
    icon: LogIn,
    fields: ['publicUrl', 'ssoIssuer', 'ssoClientId', 'ssoSecret', 'ssoName', 'ssoScopes', 'ssoUsers', 'ssoGroups'],
  },
  { id: 'system', label: 'System', icon: SlidersHorizontal, fields: ['refresh', 'retention'] },
] as const satisfies readonly { id: string; label: string; icon: unknown; fields: readonly (keyof SettingsForm)[] }[];

const route = useRoute();
const router = useRouter();
const section = computed(() => SECTIONS.find((s) => `#${s.id}` === route.hash)?.id ?? 'frames');

const confirm = useConfirmStore();
const session = useSessionStore();
const toasts = useToastStore();
const posters = usePostersStore();
const trailers = useTrailersStore();

// The pinned item picker lists the active items of the chosen type, as the
// legacy page did. Both lists load once with the page; they are small, and
// the picker must be ready when the mode is switched.
void posters.load();
void trailers.refresh().catch(() => {});

/** What GET /settings last answered; the PATCH is built against it. */
const loaded = ref(false);
const loadError = ref('');
const baseline = ref<Settings | null>(null);
const form = ref<SettingsForm>({
  interval: '',
  rotation: '0',
  titleAbove: '',
  titleBelow: '',
  titleAboveOptions: '',
  titleBelowOptions: '',
  contentMode: 'pool',
  pinnedType: '',
  pinnedId: '',
  poolOrder: 'random',
  customWeight: false,
  weight: '30',
  refresh: '',
  retention: '',
  stale: '',
  publicUrl: '',
  ssoEnabled: false,
  ssoIssuer: '',
  ssoClientId: '',
  ssoSecret: '',
  ssoSecretRemove: false,
  ssoName: '',
  ssoScopes: '',
  ssoUsers: '',
  ssoGroups: '',
});
const errors = ref<SettingsErrors>({});
const saving = ref(false);

const validate = () => validateForm(form.value, baseline.value ?? undefined);

/** The sections with a field that can't be saved as it is. */
const invalid = computed(() => SECTIONS.filter((s) => s.fields.some((f) => errors.value[f])).map((s) => s.id));

/** The list behind the chosen type; null while it isn't loaded. */
const pinnedLibrary = computed(() => {
  if (form.value.pinnedType === 'trailer') {
    return (
      trailers.trailers?.map((t) => ({ id: String(t.id), label: t.title, active: t.active })) ?? null
    );
  }
  if (form.value.pinnedType === 'poster') {
    return (
      posters.posters?.map((p) => ({
        id: String(p.id),
        label: p.title_above || p.filename,
        active: p.active,
      })) ?? null
    );
  }
  return null;
});

const pinnedChoices = computed(() => {
  const all = pinnedLibrary.value;
  if (!all) return [];
  const choices = all.filter((c) => c.active);
  // The saved item may have been deactivated or deleted since. Name that
  // rather than showing an empty select over a value that is still set.
  const chosen = String(form.value.pinnedId);
  if (chosen !== '' && !choices.some((c) => c.id === chosen)) {
    const item = all.find((c) => c.id === chosen);
    choices.push({
      id: chosen,
      label: item ? `${item.label} (inactive)` : `#${chosen} (removed)`,
      active: false,
    });
  }
  return choices;
});

const pinnedHint = computed(() => {
  const error = form.value.pinnedType === 'trailer' ? trailers.error : posters.error;
  return error ? `Couldn't load the list: ${error}` : 'Only active items are listed.';
});

/** Items are numbered per type, so a type change resets the chosen item. */
function onPinnedTypeChange() {
  form.value.pinnedId = '';
}

// Once a field has failed, keep revalidating as the user types so the error
// goes away when it is fixed, instead of waiting for the next save.
watch(
  form,
  () => {
    if (Object.keys(errors.value).length) errors.value = validate();
  },
  { deep: true },
);

async function load() {
  loadError.value = '';
  try {
    const s = await api.get<Settings>('/settings');
    baseline.value = s;
    form.value = formFrom(s);
    errors.value = {};
    loaded.value = true;
  } catch (e) {
    loaded.value = false;
    loadError.value = e instanceof Error ? e.message : String(e);
  }
}

async function save() {
  if (!baseline.value) return;
  errors.value = validate();
  if (Object.keys(errors.value).length) {
    // The message is next to its field, which may be in another section.
    const [first] = invalid.value;
    if (first && !invalid.value.includes(section.value)) void router.replace({ hash: `#${first}` });
    return;
  }
  const changes = changesFrom(form.value, baseline.value);
  if (Object.keys(changes).length === 0) {
    toasts.show('info', 'Nothing to save.');
    return;
  }
  saving.value = true;
  try {
    const updated = await api.patch<Settings>('/settings', changes);
    baseline.value = updated;
    form.value = formFrom(updated);
    errors.value = {};
    toasts.show('success', 'Settings saved.');
    if (Object.keys(changes).some((key) => key === 'public_url' || key.startsWith('oidc_'))) {
      // The sign-in page's button. And whoever signed in through the provider may
      // just have ended their own session.
      await session.load();
      if (!session.user) api.onUnauthorized();
    }
  } catch (e) {
    toasts.failure(e);
  } finally {
    saving.value = false;
  }
}

void load();

/** True when the form differs from the last loaded settings. */
function hasUnsavedChanges(): boolean {
  // Signed out, the edits can't be saved any more; holding the page would only
  // keep the user from the sign-in form.
  if (!session.user || baseline.value === null) return false;
  // `changesFrom` leaves out a value it can't parse (a cleared number field),
  // so an invalid form counts as edited too: the server's row is always valid.
  return (
    Object.keys(changesFrom(form.value, baseline.value)).length > 0
    || Object.keys(validate()).length > 0
  );
}

const dirty = computed(hasUnsavedChanges);

// The legacy page warned before leaving with unsaved edits; the port had
// dropped that. Both warnings are back: the router guard for in-app
// navigation, and the browser's own prompt for a reload or a closed tab.
onBeforeRouteLeave(() => {
  if (!hasUnsavedChanges()) return true;
  return window.confirm('You have unsaved settings changes. Leave without saving?');
});

function warnBeforeUnload(event: BeforeUnloadEvent) {
  if (hasUnsavedChanges()) {
    event.preventDefault();
    // Browsers only show their prompt when returnValue is set.
    event.returnValue = '';
  }
}

onMounted(() => window.addEventListener('beforeunload', warnBeforeUnload));
onBeforeUnmount(() => window.removeEventListener('beforeunload', warnBeforeUnload));

// ── Now Playing token ──────────────────────────────────────────────────────
// The server returns a generated token exactly once; it lives in this
// component's state only and is dropped when the dialog closes. Reloading the
// page shows the "a token is set" status again, never the value.

const tokenSet = ref(false);
watch(baseline, (s) => {
  if (s) tokenSet.value = s.now_playing_token_set;
});

const secret = ref<{ title: string; value: string; hint: string } | null>(null);
const secretBody = ref<HTMLElement | null>(null);

function closeSecret() {
  secret.value = null;
}

async function copySecret() {
  if (!secret.value || !secretBody.value) return;
  const ok = await copyText(secret.value.value, secretBody.value);
  toasts.show(ok ? 'success' : 'error', ok ? 'Token copied to clipboard.' : 'Could not copy — select the field and copy manually.');
}

const webhookUrl = `${window.location.origin}/api/now-playing`;

async function regenerateToken() {
  // The old token stops working the moment the server answers, so ask first.
  const ok = await confirm.ask({
    title: 'Regenerate the Now Playing token?',
    message: 'Home Assistant will stop working until you paste the new token into it. The old token stops working at once.',
    action: 'Regenerate',
    danger: true,
  });
  if (!ok) return;
  try {
    const { token } = await api.post<{ token: string }>('/settings/now-playing-token');
    tokenSet.value = true;
    secret.value = {
      title: 'New Now Playing token',
      value: token,
      hint: 'Shown once, at the moment it was generated, and never again — copy it into Home Assistant now. The integration sends it as the webhook bearer token, “Authorization: Bearer <your-token>”, to the URL above.',
    };
  } catch (e) {
    toasts.failure(e);
  }
}

// ── API tokens ─────────────────────────────────────────────────────────────

const tokens = ref<ApiToken[] | null>(null);
const tokensError = ref('');
const tokenName = ref('');
const tokenNameError = ref('');
const creating = ref(false);

async function loadTokens() {
  tokensError.value = '';
  try {
    tokens.value = await api.get<ApiToken[]>('/api-tokens');
  } catch (e) {
    tokens.value = null;
    tokensError.value = e instanceof Error ? e.message : String(e);
  }
}

void loadTokens();

async function createToken() {
  // Enter in the name field and a click can overlap; never mint two tokens.
  if (creating.value) return;
  const name = tokenName.value.trim();
  tokenNameError.value = '';
  if (name === '') {
    tokenNameError.value = 'Give the token a name.';
    return;
  }
  if (name.length > 64) {
    tokenNameError.value = 'The name must be at most 64 characters.';
    return;
  }
  creating.value = true;
  try {
    const created = await api.post<CreatedApiToken>('/api-tokens', { name });
    const { token, ...row } = created;
    tokens.value = [row, ...(tokens.value ?? [])];
    tokenName.value = '';
    secret.value = {
      title: `API token “${row.name}”`,
      value: token,
      hint: `Shown once, and never again — only its first characters (${row.prefix}…) are kept. Copy it into your script or the Home Assistant integration now.`,
    };
  } catch (e) {
    toasts.failure(e);
  } finally {
    creating.value = false;
  }
}

async function revokeToken(t: ApiToken) {
  const ok = await confirm.ask({
    title: `Revoke “${t.name}”?`,
    message: 'Anything using this token stops working at once. This cannot be undone.',
    action: 'Revoke',
    danger: true,
  });
  if (!ok) return;
  try {
    await api.delete(`/api-tokens/${t.id}`);
    tokens.value = (tokens.value ?? []).filter((x) => x.id !== t.id);
    toasts.show('success', 'Token revoked.');
  } catch (e) {
    toasts.failure(e);
  }
}

// ── Account ────────────────────────────────────────────────────────────────

const passwordOpen = ref(false);
</script>

<template>
  <header class="head">
    <h1>Settings</h1>
  </header>

  <p
    v-if="loadError"
    class="alert"
    role="alert"
    data-test="load-error"
  >
    Couldn't load settings: {{ loadError }}
    <UiButton @click="load">
      Try again
    </UiButton>
  </p>

  <p
    v-else-if="!loaded"
    class="muted"
  >
    Loading…
  </p>

  <div
    v-else
    class="layout"
  >
    <nav
      class="sections"
      aria-label="Settings"
    >
      <RouterLink
        v-for="s in SECTIONS"
        :key="s.id"
        :to="{ hash: `#${s.id}` }"
        :class="{ current: section === s.id }"
        :aria-current="section === s.id ? 'page' : undefined"
        :data-test="`section-${s.id}`"
      >
        <component
          :is="s.icon"
          :size="16"
          aria-hidden="true"
        />
        {{ s.label }}
        <span
          v-if="invalid.includes(s.id)"
          class="invalid"
        ><span class="visually-hidden">has an error</span></span>
      </RouterLink>
    </nav>
    <form @submit.prevent="save">
      <div class="cards">
        <section
          v-show="section === 'frames'"
          class="card"
          aria-labelledby="defaults"
        >
          <h2 id="defaults">
            New frame defaults
          </h2>
          <p class="muted section-note">
            Applied when a frame registers for the first time.
          </p>
          <UiField
            v-model="form.interval"
            label="Default interval"
            type="number"
            hint="Seconds each poster is shown before cycling, 10 to 86400."
            :error="errors.interval"
            data-test="interval"
          />
          <UiField
            label="Default rotation"
            :error="errors.rotation"
          >
            <template #default="{ id, describedby }">
              <select
                :id="id"
                v-model="form.rotation"
                class="input"
                :aria-describedby="describedby"
                data-test="rotation"
              >
                <option
                  v-for="r in ROTATIONS"
                  :key="r.value"
                  :value="r.value"
                >
                  {{ r.label }}
                </option>
              </select>
            </template>
          </UiField>
          <UiField
            label="Default content mode"
            hint="What new frames show when they cycle content."
          >
            <template #default="{ id, describedby }">
              <select
                :id="id"
                v-model="form.contentMode"
                class="input"
                :aria-describedby="describedby"
                data-test="content-mode"
              >
                <option value="pool">
                  Pool — cycle through all active content
                </option>
                <option value="pinned">
                  Pinned — show one specific item
                </option>
              </select>
            </template>
          </UiField>
          <template v-if="form.contentMode === 'pinned'">
            <UiField
              label="Pinned type"
              :error="errors.pinnedType"
            >
              <template #default="{ id, describedby }">
                <select
                  :id="id"
                  v-model="form.pinnedType"
                  class="input"
                  :aria-describedby="describedby"
                  data-test="pinned-type"
                  @change="onPinnedTypeChange"
                >
                  <option value="">
                    — choose —
                  </option>
                  <option value="poster">
                    Poster
                  </option>
                  <option value="trailer">
                    Trailer
                  </option>
                </select>
              </template>
            </UiField>
            <UiField
              label="Pinned item"
              :hint="pinnedHint"
              :error="errors.pinnedId"
            >
              <template #default="{ id, describedby }">
                <select
                  :id="id"
                  v-model="form.pinnedId"
                  class="input"
                  :aria-describedby="describedby"
                  data-test="pinned-id"
                >
                  <option value="">
                    — select —
                  </option>
                  <option
                    v-for="c in pinnedChoices"
                    :key="c.id"
                    :value="c.id"
                  >
                    {{ c.label }}
                  </option>
                </select>
              </template>
            </UiField>
          </template>
        </section>

        <!-- Not new-frame defaults: the server reads these each time it serves a
           poster that has no text of its own, so editing one changes what
           existing frames show on their next cycle. -->
        <section
          v-show="section === 'content'"
          class="card"
          aria-labelledby="poster-text"
        >
          <h2 id="poster-text">
            Default poster text
          </h2>
          <p class="muted section-note">
            Used on every frame when a poster has no text of its own.
          </p>
          <div class="pair">
            <div>
              <UiField
                v-model="form.titleAbove"
                label="Single title above poster"
                hint="Shown above the poster when the cycling list below is blank. Leave both blank to hide the banner."
                maxlength="255"
                :error="errors.titleAbove"
                data-test="title-above-single"
              />
              <UiField
                label="Text above poster"
                hint="One option per line; several lines are cycled randomly. Shown in the banner above the image. When the list is blank, the single title above poster is used instead."
                :error="errors.titleAboveOptions"
              >
                <template #default="{ id, describedby }">
                  <textarea
                    :id="id"
                    v-model="form.titleAboveOptions"
                    class="input"
                    :aria-describedby="describedby"
                    rows="5"
                    placeholder="Now Playing&#10;Coming Soon"
                    data-test="title-above"
                  />
                </template>
              </UiField>
            </div>
            <div>
              <UiField
                v-model="form.titleBelow"
                label="Single title below poster"
                hint="Shown below the poster when the cycling list below is blank. Leave both blank to hide the banner."
                maxlength="255"
                :error="errors.titleBelow"
                data-test="title-below-single"
              />
              <UiField
                label="Text below poster"
                hint="One option per line; several lines are cycled randomly. Shown in the banner below the image. When the list is blank, the single title below poster is used instead."
                :error="errors.titleBelowOptions"
              >
                <template #default="{ id, describedby }">
                  <textarea
                    :id="id"
                    v-model="form.titleBelowOptions"
                    class="input"
                    :aria-describedby="describedby"
                    rows="5"
                    placeholder="e.g. Cinema Classics"
                    data-test="title-below"
                  />
                </template>
              </UiField>
            </div>
          </div>
        </section>

        <section
          v-show="section === 'content'"
          class="card"
          aria-labelledby="pool"
        >
          <h2 id="pool">
            Content pool
          </h2>
          <p class="muted section-note">
            How content is selected in pool mode.
          </p>
          <fieldset class="radios">
            <legend>Pool order</legend>
            <label>
              <input
                v-model="form.poolOrder"
                type="radio"
                value="random"
                data-test="pool-random"
              >
              <span>
                <strong>Random</strong>
                <span class="muted radio-note">Pick a random item each cycle.</span>
              </span>
            </label>
            <label>
              <input
                v-model="form.poolOrder"
                type="radio"
                value="sequential"
                data-test="pool-sequential"
              >
              <span>
                <strong>Sequential</strong>
                <span class="muted radio-note">Cycle through all items in order, then repeat.</span>
              </span>
            </label>
          </fieldset>
          <UiToggle
            v-model="form.customWeight"
            label="Custom trailer frequency"
            data-test="custom-weight"
          />
          <UiField
            v-if="form.customWeight"
            v-model="form.weight"
            label="Trailer mix"
            type="number"
            hint="0 = never show trailers · 100 = only trailers · 30 = about one item in three, whatever the library holds."
            :error="errors.weight"
            data-test="weight"
          />
          <p
            v-else
            class="muted"
          >
            Trailers appear proportionally to their count in the library.
          </p>
        </section>

        <section
          v-show="section === 'system'"
          class="card"
          aria-labelledby="system"
        >
          <h2 id="system">
            System
          </h2>
          <p class="muted section-note">
            Dashboard and maintenance.
          </p>
          <UiField
            v-model="form.refresh"
            label="Dashboard auto-refresh"
            type="number"
            hint="Seconds between dashboard reloads, 5 to 3600."
            :error="errors.refresh"
            data-test="refresh"
          />
          <UiField
            v-model="form.retention"
            label="Activity log retention"
            type="number"
            hint="Days to keep the frame activity log, 1 to 3650. Leave blank to keep forever."
            :error="errors.retention"
            data-test="retention"
          />
        </section>

        <section
          v-show="section === 'now-playing'"
          class="card"
          aria-labelledby="now-playing"
        >
          <h2 id="now-playing">
            Now Playing
          </h2>
          <p class="muted section-note">
            Lets Home Assistant push album art to every frame that has “Show Now Playing album art” switched on, from the Frames page.
          </p>
          <UiField
            label="Webhook URL"
            hint="POST the media player state and album art here."
          >
            <template #default="{ id, describedby }">
              <input
                :id="id"
                class="input mono"
                :value="webhookUrl"
                :aria-describedby="describedby"
                readonly
                data-test="webhook-url"
              >
            </template>
          </UiField>
          <div class="token-row">
            <div>
              <p
                class="token-status"
                data-test="token-status"
              >
                <template v-if="tokenSet">
                  A token is set. Generate a new one if you no longer have it.
                </template>
                <template v-else>
                  No token yet. Generate one to enable the webhook.
                </template>
              </p>
              <p class="muted section-note">
                Shown once, at generation, and never again. Generating a new one immediately stops the old one working.
              </p>
            </div>
            <UiButton
              variant="danger"
              data-test="regenerate-token"
              @click="regenerateToken"
            >
              Regenerate token
            </UiButton>
          </div>
          <UiField
            v-model="form.stale"
            label="Stale playback timeout"
            type="number"
            hint="Seconds of no updates before a frame goes back to its normal rotation, 10 to 3600. The backstop for Home Assistant going away mid-track; a normal stop reverts at once."
            :error="errors.stale"
            data-test="stale"
          />
        </section>

        <section
          v-show="section === 'api-tokens'"
          class="card"
          aria-labelledby="api-tokens"
        >
          <h2 id="api-tokens">
            API tokens
          </h2>
          <p class="muted section-note">
            For scripts and the Home Assistant integration, which uses one: send it as “Authorization: Bearer &lt;your-token&gt;”. Only the hash is stored, and the token is shown once, at creation.
          </p>
          <p
            v-if="tokensError"
            class="alert"
            role="alert"
          >
            Couldn't load tokens: {{ tokensError }}
          </p>
          <ul
            v-else-if="tokens?.length"
            class="token-list"
            data-test="token-list"
          >
            <li
              v-for="t in tokens"
              :key="t.id"
              data-test="token-row"
            >
              <span class="token-name">{{ t.name }}</span>
              <code class="mono">{{ t.prefix }}…</code>
              <span class="muted">created {{ new Date(t.created_at).toLocaleDateString() }}</span>
              <span
                class="muted"
                data-test="token-last-used"
              >{{ t.last_used_at ? `last used ${timeSince(t.last_used_at, Date.now())}` : 'never used' }}</span>
              <UiButton
                variant="danger"
                :aria-label="`Revoke ${t.name}`"
                data-test="revoke-token"
                @click="revokeToken(t)"
              >
                Revoke
              </UiButton>
            </li>
          </ul>
          <p
            v-else-if="tokens"
            class="muted"
          >
            No tokens yet.
          </p>
          <div class="token-create">
            <UiField
              v-model="tokenName"
              label="Name"
              placeholder="e.g. Home Assistant"
              maxlength="64"
              :error="tokenNameError"
              data-test="token-name"
              @keydown.enter.prevent="createToken"
            />
            <UiButton
              variant="primary"
              :busy="creating"
              data-test="create-token"
              @click="createToken"
            >
              Create token
            </UiButton>
          </div>
        </section>

        <section
          v-show="section === 'sso'"
          class="card"
          aria-labelledby="sso"
        >
          <h2 id="sso">
            Single sign-on
          </h2>
          <SsoSettings
            v-model="form"
            :errors="errors"
            :secret-set="baseline?.oidc_client_secret_set ?? false"
          />
        </section>

        <section
          v-show="section === 'system'"
          class="card"
          aria-labelledby="account"
        >
          <h2 id="account">
            Account
          </h2>
          <p class="muted section-note">
            Changing the password ends every other session.
          </p>
          <UiButton
            data-test="open-password"
            @click="passwordOpen = true"
          >
            Change password
          </UiButton>
        </section>
      </div>

      <!-- One form, so one save for all sections. API tokens are saved as they are made. -->
      <div
        v-show="dirty || section !== 'api-tokens'"
        class="actions save-bar"
      >
        <span
          v-if="dirty"
          class="unsaved"
          data-test="unsaved"
        >Unsaved changes</span>
        <UiButton
          variant="secondary"
          data-test="reset"
          @click.prevent="load"
        >
          Reset
        </UiButton>
        <UiButton
          type="submit"
          variant="primary"
          :busy="saving"
          data-test="save"
        >
          Save settings
        </UiButton>
      </div>
    </form>
  </div>

  <ChangePasswordDialog
    :open="passwordOpen"
    @close="passwordOpen = false"
  />

  <!-- A generated token: shown once, from component state, gone when this closes. -->
  <UiModal
    :open="secret !== null"
    :title="secret?.title ?? ''"
    data-test="secret-dialog"
    @close="closeSecret"
  >
    <div
      v-if="secret"
      ref="secretBody"
      class="secret"
    >
      <p class="muted">
        {{ secret.hint }}
      </p>
      <div class="secret-value">
        <input
          class="input mono"
          :value="secret.value"
          readonly
          autofocus
          aria-label="Token"
          data-test="secret-value"
          @focus="($event.target as HTMLInputElement).select()"
        >
        <UiButton
          variant="primary"
          data-test="copy-secret"
          @click="copySecret"
        >
          Copy
        </UiButton>
      </div>
      <div class="actions">
        <UiButton
          variant="primary"
          data-test="secret-done"
          @click="closeSecret"
        >
          Done
        </UiButton>
      </div>
    </div>
  </UiModal>
</template>

<style scoped>
.head {
  margin-bottom: 1.25rem;
}

.layout {
  display: grid;
  grid-template-columns: 12rem minmax(0, 46rem);
  gap: 1.5rem;
  align-items: start;
}

.sections {
  position: sticky;
  top: 5rem;
  display: flex;
  flex-direction: column;
  gap: 0.2rem;
}

.sections a {
  display: flex;
  gap: 0.6rem;
  align-items: center;
  min-height: 2.5rem;
  padding: 0 0.75rem;
  border-radius: var(--radius-s);
  color: var(--muted);
  font-size: 0.92rem;
  text-decoration: none;
  white-space: nowrap;
}

.sections a:hover {
  color: var(--text);
}

.sections a.current {
  background: var(--surface-3);
  color: var(--text);
}

.invalid {
  width: 0.5rem;
  height: 0.5rem;
  margin-left: auto;
  border-radius: 50%;
  background: var(--danger);
}

.cards {
  display: flex;
  flex-direction: column;
  gap: 1rem;
}

.pair {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(16rem, 100%), 1fr));
  gap: 0 1.25rem;
}

.card {
  border: 1px solid var(--border);
  border-radius: var(--radius);
  background: var(--surface);
  padding: 1.25rem;
}

.card h2 {
  margin: 0 0 0.25rem;
}

.section-note {
  margin: 0 0 1rem;
  font-size: 0.85rem;
}

.radios {
  margin: 0 0 1rem;
  padding: 0;
  border: 0;
}

.radios legend {
  margin-bottom: 0.35rem;
  font-size: 0.9rem;
}

.radios label {
  display: flex;
  gap: 0.6rem;
  align-items: baseline;
  min-height: 2rem;
  cursor: pointer;
}

.radio-note {
  display: block;
  font-size: 0.82rem;
}

.token-row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.75rem;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 1rem;
  padding: 0.75rem;
  border: 1px solid var(--border);
  border-radius: var(--radius-s);
  background: var(--surface-2);
}

.token-row .section-note {
  margin: 0.25rem 0 0;
}

.token-status {
  margin: 0;
  font-size: 0.9rem;
}

.token-list {
  margin: 0 0 1rem;
  padding: 0;
  border: 1px solid var(--border);
  border-radius: var(--radius-s);
  list-style: none;
}

.token-list li {
  display: flex;
  flex-wrap: wrap;
  gap: 0.4rem 0.9rem;
  align-items: center;
  padding: 0.55rem 0.75rem;
  font-size: 0.88rem;
}

.token-list li + li {
  border-top: 1px solid var(--border);
}

.token-name {
  font-weight: 600;
}

.token-list li > :last-child {
  margin-left: auto;
}

.token-create {
  display: flex;
  flex-wrap: wrap;
  gap: 0.75rem;
  align-items: flex-end;
}

.token-create > :first-child {
  flex: 1 1 12rem;
  margin-bottom: 0;
}

.save-bar {
  position: sticky;
  bottom: var(--tabbar-height);
  align-items: center;
  margin-top: 0.5rem;
  padding: 0.75rem 0;
  background: var(--bg);
}

.unsaved {
  margin-right: auto;
  color: var(--warn);
  font-size: 0.88rem;
}

/* Phone: the sections in a row above the form, which scrolls sideways. */
@media (max-width: 52rem) {
  .layout {
    grid-template-columns: minmax(0, 1fr);
    gap: 1rem;
  }

  .sections {
    position: static;
    flex-direction: row;
    overflow-x: auto;
  }
}

.secret p {
  margin-top: 0;
}

.secret-value {
  display: flex;
  gap: 0.6rem;
  margin-bottom: 1.25rem;
}

.mono {
  font-family: ui-monospace, 'Cascadia Mono', 'Segoe UI Mono', Menlo, Consolas, monospace;
  font-size: 0.85rem;
}
</style>