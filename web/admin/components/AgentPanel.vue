<script setup lang="ts">
/**
 * The agent panel (#11): one frame's agent, from system stats to an apt run
 * with its output as it arrives.
 *
 * The panel owns one session: opening starts it (a load, then the legacy
 * five-second stat poll), closing ends it and aborts whatever is in flight —
 * a stream's fetch going away is what makes the server send `cancel`, so the
 * agent stops the run instead of finishing it unseen.
 */
import {
  Activity,
  Clock,
  Cpu,
  Download,
  HardDrive,
  MemoryStick,
  Package,
  Power,
  Radio,
  RotateCw,
  Thermometer,
  Wifi,
} from '@lucide/vue';
import { computed, onBeforeUnmount, ref, watch } from 'vue';

import { agentCall, agentErrorMessage, agentOffline, agentPath } from '../api/agent';
import { api } from '../api/client';
import type {
  DisplayState,
  Frame,
  KioskReloadResult,
  MessageResult,
  NetworkStatus,
  ReleaseManifest,
  ServicesStatus,
  StepResult,
  SystemInfo,
  WifiNetwork,
  WifiScanResult,
} from '../api/types';
import { frameName } from '../frame';
import { useConfirmStore } from '../stores/confirm';
import { useToastStore } from '../stores/toasts';
import StatusDot from './ui/StatusDot.vue';
import UiButton from './ui/UiButton.vue';
import UiLogViewer from './ui/UiLogViewer.vue';
import UiModal from './ui/UiModal.vue';
import UiToggle from './ui/UiToggle.vue';

const props = defineProps<{ open: boolean; frame: Frame | null }>();
const emit = defineEmits<{ close: []; updated: [] }>();

const confirm = useConfirmStore();
const toasts = useToastStore();

const name = computed(() => (props.frame ? frameName(props.frame) : ''));

// ── Session ─────────────────────────────────────────────────────────────────

const info = ref<SystemInfo | null>(null);
const services = ref<ServicesStatus | null>(null);
const network = ref<NetworkStatus | null>(null);
const displayOn = ref<boolean | null>(null);
/** The server's agent build, for the "x → y" the update button shows. */
const manifestVersion = ref<string | null>(null);
/** The last load or poll failed; the panel shows it and keeps the last good answers. */
const loadError = ref('');
const offline = ref(false);

/** The stats poll, as the legacy page had it: every five seconds while open. */
const POLL_MS = 5_000;
/** After an update, this long for the agent to come back with the new version. */
const UPDATE_WAIT_MS = 60_000;
/** How often the reconnect wait looks at the frame. */
const RECONNECT_CHECK_MS = 3_000;

let controller: AbortController | null = null;
let pollTimer: ReturnType<typeof setInterval> | null = null;

function beginSession() {
  endSession();
  if (!props.frame) return;
  controller = new AbortController();
  void loadAll();
  pollTimer = setInterval(() => void refreshStats(), POLL_MS);
}

function endSession() {
  controller?.abort();
  controller = null;
  if (pollTimer !== null) clearInterval(pollTimer);
  pollTimer = null;
  reset();
}

function reset() {
  info.value = null;
  services.value = null;
  network.value = null;
  displayOn.value = null;
  manifestVersion.value = null;
  loadError.value = '';
  offline.value = false;
  aptRunning.value = null;
  aptLines.value = [];
  aptStatus.value = '';
  aptFailed.value = false;
  scanning.value = false;
  networks.value = null;
  selectedSsid.value = '';
  psk.value = '';
  connecting.value = false;
  updating.value = false;
  updateMessage.value = '';
}

async function loadAll() {
  const id = props.frame?.id;
  if (id === undefined) return;
  const signal = controller?.signal;
  const [i, s, n, d, m] = await Promise.allSettled([
    agentCall<SystemInfo>(id, 'system.info'),
    agentCall<ServicesStatus>(id, 'system.services'),
    agentCall<NetworkStatus>(id, 'network.status'),
    agentCall<DisplayState>(id, 'display.status'),
    api.get<ReleaseManifest>('/agents/releases/manifest'),
  ]);
  if (signal?.aborted) return;
  if (i.status === 'fulfilled') info.value = i.value;
  if (s.status === 'fulfilled') services.value = s.value;
  if (n.status === 'fulfilled') network.value = n.value;
  if (d.status === 'fulfilled') displayOn.value = d.value.on;
  if (m.status === 'fulfilled') manifestVersion.value = m.value.version;
  noteErrors([i, s, n, d]);
}

async function refreshStats() {
  const id = props.frame?.id;
  if (id === undefined) return;
  const signal = controller?.signal;
  const [i, s] = await Promise.allSettled([
    agentCall<SystemInfo>(id, 'system.info'),
    agentCall<ServicesStatus>(id, 'system.services'),
  ]);
  if (signal?.aborted) return;
  if (i.status === 'fulfilled') info.value = i.value;
  if (s.status === 'fulfilled') services.value = s.value;
  noteErrors([i, s]);
}

function noteErrors(results: PromiseSettledResult<unknown>[]) {
  const failed = results.find((r) => r.status === 'rejected');
  offline.value = results.some((r) => r.status === 'rejected' && agentOffline(r.reason));
  loadError.value = offline.value
    ? 'agent offline'
    : failed
      ? agentErrorMessage(failed.reason)
      : '';
}

function fail(e: unknown) {
  if (agentOffline(e)) offline.value = true;
  toasts.show('error', agentErrorMessage(e));
}

// ── Services, display, kiosk, reboot ────────────────────────────────────────

const restarting = ref('');

async function loadServices() {
  const id = props.frame?.id;
  if (id === undefined) return;
  try {
    services.value = await agentCall<ServicesStatus>(id, 'system.services');
    offline.value = false;
  } catch (e) {
    fail(e);
  }
}

async function restartService(unit: 'frameit-agent' | 'frameit-ui') {
  const id = props.frame?.id;
  if (id === undefined || restarting.value !== '') return;
  restarting.value = unit;
  try {
    const res = await agentCall<StepResult>(id, 'system.service_restart', { name: unit });
    offline.value = false;
    toasts.show(
      res.ok ? 'success' : 'error',
      res.ok ? `${unit} restarted` : `Restarting ${unit} failed: ${res.output}`,
    );
    await loadServices();
  } catch (e) {
    fail(e);
  } finally {
    restarting.value = '';
  }
}

async function setDisplay(on: boolean) {
  const id = props.frame?.id;
  if (id === undefined) return;
  try {
    const res = await agentCall<DisplayState>(id, 'display.set', { on });
    displayOn.value = res.on;
    offline.value = false;
  } catch (e) {
    fail(e);
  }
}

const reloadingKiosk = ref(false);

async function reloadKiosk() {
  const id = props.frame?.id;
  if (id === undefined || reloadingKiosk.value) return;
  reloadingKiosk.value = true;
  try {
    await agentCall<KioskReloadResult>(id, 'kiosk.reload');
    offline.value = false;
    toasts.show('success', `${name.value}: kiosk reloaded`);
  } catch (e) {
    fail(e);
  } finally {
    reloadingKiosk.value = false;
  }
}

async function reboot() {
  const id = props.frame?.id;
  if (id === undefined) return;
  const ok = await confirm.ask({
    title: `Reboot ${name.value}`,
    message: 'The frame will restart and the kiosk will come back on its own. This takes a minute.',
    action: 'Reboot',
    danger: true,
  });
  if (!ok) return;
  try {
    await agentCall<MessageResult>(id, 'system.reboot');
    toasts.show('success', `${name.value}: rebooting`);
  } catch (e) {
    fail(e);
  }
}

// ── apt, with the output as it arrives ──────────────────────────────────────

/** The relay ends a stream with one of these two lines; they are also in the log. */
const EXIT_LINE = /^\[frameit\] exit code (\d+)$/;
const ERROR_LINE = /^\[frameit\] error: (.*)$/;

const aptRunning = ref<'apt.update' | 'apt.upgrade' | null>(null);
const aptLines = ref<string[]>([]);
const aptStatus = ref('');
const aptFailed = ref(false);

async function runApt(method: 'apt.update' | 'apt.upgrade') {
  const id = props.frame?.id;
  if (id === undefined || aptRunning.value !== null) return;
  const signal = controller?.signal;
  aptRunning.value = method;
  aptLines.value = [];
  aptStatus.value = 'Running…';
  aptFailed.value = false;
  try {
    for await (const line of api.streamLines('POST', agentPath(id, method), { signal })) {
      aptLines.value.push(line);
      const exit = EXIT_LINE.exec(line);
      if (exit) {
        const code = Number(exit[1]);
        aptFailed.value = code !== 0;
        aptStatus.value = `Finished with exit code ${code}`;
      }
      const err = ERROR_LINE.exec(line);
      if (err) {
        aptFailed.value = true;
        aptStatus.value = err[1];
      }
    }
    if (aptStatus.value === 'Running…') aptStatus.value = 'Finished';
  } catch (e) {
    aptFailed.value = true;
    // Closing the panel aborts the fetch; the server then sends `cancel` and
    // the agent stops the run. Anything else is the relay's answer.
    aptStatus.value = signal?.aborted ? 'Cancelled' : agentErrorMessage(e);
    if (!signal?.aborted) offline.value = agentOffline(e) || offline.value;
  } finally {
    aptRunning.value = null;
  }
}

// ── WiFi ────────────────────────────────────────────────────────────────────

const scanning = ref(false);
const networks = ref<WifiNetwork[] | null>(null);
const selectedSsid = ref('');
/** The password for the chosen network. Used once, never kept or echoed. */
const psk = ref('');
const connecting = ref(false);

async function scanWifi() {
  const id = props.frame?.id;
  if (id === undefined || scanning.value) return;
  scanning.value = true;
  try {
    const res = await agentCall<WifiScanResult>(id, 'wifi.scan');
    networks.value = res.networks;
    offline.value = false;
  } catch (e) {
    fail(e);
  } finally {
    scanning.value = false;
  }
}

function chooseNetwork(ssid: string) {
  selectedSsid.value = selectedSsid.value === ssid ? '' : ssid;
  psk.value = '';
}

async function connectWifi() {
  const id = props.frame?.id;
  if (id === undefined || connecting.value || selectedSsid.value === '') return;
  // Taken out of the field before the request leaves: nothing stores it, and
  // the field is empty again whatever the answer is.
  const secret = psk.value;
  const ssid = selectedSsid.value;
  psk.value = '';
  connecting.value = true;
  try {
    const res = await agentCall<StepResult>(id, 'wifi.connect', { ssid, psk: secret });
    offline.value = false;
    if (res.ok) {
      toasts.show('success', `Connected to ${ssid}`);
      selectedSsid.value = '';
      await loadNetwork();
    } else {
      toasts.show('error', `Connecting to ${ssid} failed: ${res.output}`);
    }
  } catch (e) {
    fail(e);
  } finally {
    connecting.value = false;
  }
}

async function loadNetwork() {
  const id = props.frame?.id;
  if (id === undefined) return;
  try {
    network.value = await agentCall<NetworkStatus>(id, 'network.status');
    offline.value = false;
  } catch (e) {
    fail(e);
  }
}

// ── Agent update ────────────────────────────────────────────────────────────

const updating = ref(false);
const updateMessage = ref('');

/** The version the update button would install; null when there is none to offer. */
const targetVersion = computed(() => {
  const v = manifestVersion.value;
  return v !== null && v !== 'unknown' ? v : null;
});

const updateOffered = computed(
  () =>
    props.frame?.agent?.update_available === true &&
    targetVersion.value !== null &&
    props.frame.agent.version !== targetVersion.value,
);

async function updateAgent() {
  const id = props.frame?.id;
  const target = targetVersion.value;
  if (id === undefined || target === null || updating.value) return;
  updating.value = true;
  updateMessage.value = '';
  try {
    // No params: the server fills in the build it carries for this arch.
    await agentCall<MessageResult>(id, 'agent.update');
    offline.value = false;
    await waitReconnect(id, target);
  } catch (e) {
    updateMessage.value = agentErrorMessage(e);
  } finally {
    updating.value = false;
  }
}

/**
 * Waits for the agent to come back with the new version: it downloads,
 * restarts and reconnects on its own, which takes a while and says nothing
 * while it does. After a minute, says so instead of waiting forever.
 */
async function waitReconnect(id: number, target: string) {
  const signal = controller?.signal;
  const deadline = Date.now() + UPDATE_WAIT_MS;
  for (;;) {
    if (!(await nap(RECONNECT_CHECK_MS, signal))) return;
    if (signal?.aborted) return;
    if (Date.now() >= deadline) {
      updateMessage.value =
        'The agent has not come back with the new version yet. It may still be updating — check the frame in a minute.';
      return;
    }
    let frame: Frame;
    try {
      frame = await api.get<Frame>(`/frames/${id}`);
    } catch (e) {
      if (signal?.aborted) return;
      updateMessage.value = agentErrorMessage(e);
      return;
    }
    if (signal?.aborted) return;
    if (frame.agent?.connected && frame.agent.version === target) {
      updateMessage.value = `Updated to ${target}.`;
      info.value = info.value === null ? info.value : { ...info.value, version: target };
      emit('updated');
      return;
    }
  }
}

/** Sleeps that an abort ends early; false when it was aborted, true when it slept. */
function nap(ms: number, signal?: AbortSignal): Promise<boolean> {
  return new Promise((resolve) => {
    const done = () => {
      clearTimeout(timer);
      signal?.removeEventListener('abort', onAbort);
      resolve(!signal?.aborted);
    };
    const onAbort = () => {
      clearTimeout(timer);
      resolve(false);
    };
    const timer = setTimeout(done, ms);
    signal?.addEventListener('abort', onAbort);
  });
}

// ── Shaping ─────────────────────────────────────────────────────────────────

const UNITS = ['frameit-agent', 'frameit-ui'] as const;

function uptimeText(seconds: number): string {
  const d = Math.floor(seconds / 86_400);
  const h = Math.floor((seconds % 86_400) / 3_600);
  const m = Math.floor((seconds % 3_600) / 60);
  if (d > 0) return `${d}d ${h}h`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m`;
}

function percentText(v: number): string {
  return `${v.toFixed(1)}%`;
}

function close() {
  emit('close');
}

// Registered last, so the immediate run below finds every ref initialised:
// closing a panel that never opened still resets cleanly.
watch(
  () => props.open,
  (open) => {
    if (open) beginSession();
    else endSession();
  },
  { immediate: true },
);

onBeforeUnmount(endSession);
</script>

<template>
  <UiModal
    :open="open"
    :title="`Agent — ${name}`"
    data-test="agent-panel"
    @close="close"
  >
    <p
      v-if="offline"
      class="alert"
      role="status"
      data-test="offline"
    >
      Agent offline. The commands below will fail until it reconnects.
    </p>
    <p
      v-else-if="loadError"
      class="alert"
      role="status"
      data-test="load-error"
    >
      {{ loadError }}
    </p>

    <section
      class="block"
      data-test="system"
    >
      <h3>System</h3>
      <dl
        v-if="info"
        class="stats"
      >
        <div>
          <dt>Hostname</dt>
          <dd data-test="hostname">
            {{ info.hostname }}
          </dd>
        </div>
        <div>
          <dt>Version</dt>
          <dd data-test="version">
            {{ info.version }}
          </dd>
        </div>
        <div>
          <dt>Arch</dt>
          <dd>{{ info.arch }}</dd>
        </div>
        <div>
          <dt>OS</dt>
          <dd>{{ info.os }}</dd>
        </div>
        <div>
          <dt>
            <Clock
              :size="14"
              aria-hidden="true"
            />
            Uptime
          </dt>
          <dd data-test="uptime">
            {{ uptimeText(info.uptime_seconds) }}
          </dd>
        </div>
        <div>
          <dt>
            <Cpu
              :size="14"
              aria-hidden="true"
            />
            CPU
          </dt>
          <dd data-test="cpu">
            {{ percentText(info.cpu_percent) }}
          </dd>
        </div>
        <div>
          <dt>
            <MemoryStick
              :size="14"
              aria-hidden="true"
            />
            RAM
          </dt>
          <dd data-test="ram">
            {{ percentText(info.ram_percent) }}
          </dd>
        </div>
        <div>
          <dt>
            <HardDrive
              :size="14"
              aria-hidden="true"
            />
            Disk
          </dt>
          <dd data-test="disk">
            {{ percentText(info.disk_percent) }}
          </dd>
        </div>
        <div>
          <dt>
            <Thermometer
              :size="14"
              aria-hidden="true"
            />
            Temp
          </dt>
          <dd data-test="temp">
            {{ info.cpu_temp === null ? '—' : `${info.cpu_temp.toFixed(1)} °C` }}
          </dd>
        </div>
      </dl>
      <p
        v-else
        class="muted"
      >
        No system info yet.
      </p>
    </section>

    <section
      class="block"
      data-test="services"
    >
      <h3>Services</h3>
      <ul
        v-if="services"
        class="service-list"
      >
        <li
          v-for="unit in UNITS"
          :key="unit"
        >
          <StatusDot :status="services[unit] ? 'ok' : 'danger'">
            {{ unit }}
          </StatusDot>
          <UiButton
            variant="ghost"
            :busy="restarting === unit"
            :disabled="restarting !== ''"
            :aria-label="`Restart ${unit}`"
            @click="restartService(unit)"
          >
            Restart
          </UiButton>
        </li>
      </ul>
      <p
        v-else
        class="muted"
      >
        No service status yet.
      </p>
    </section>

    <section
      class="block"
      data-test="display"
    >
      <h3>Display &amp; kiosk</h3>
      <div class="row">
        <UiToggle
          label="Display on"
          data-test="display-toggle"
          :model-value="displayOn === true"
          :disabled="displayOn === null"
          @update:model-value="setDisplay"
        />
        <UiButton
          :busy="reloadingKiosk"
          data-test="kiosk-reload"
          @click="reloadKiosk"
        >
          <RotateCw
            :size="16"
            aria-hidden="true"
          />
          Reload kiosk
        </UiButton>
        <UiButton
          variant="danger"
          data-test="reboot"
          @click="reboot"
        >
          <Power
            :size="16"
            aria-hidden="true"
          />
          Reboot
        </UiButton>
      </div>
    </section>

    <section
      class="block"
      data-test="apt"
    >
      <h3>
        <Package
          :size="16"
          aria-hidden="true"
        />
        Packages
      </h3>
      <div class="row">
        <UiButton
          :busy="aptRunning === 'apt.update'"
          :disabled="aptRunning !== null"
          data-test="apt-update"
          @click="runApt('apt.update')"
        >
          apt update
        </UiButton>
        <UiButton
          :busy="aptRunning === 'apt.upgrade'"
          :disabled="aptRunning !== null"
          data-test="apt-upgrade"
          @click="runApt('apt.upgrade')"
        >
          apt upgrade
        </UiButton>
      </div>
      <UiLogViewer
        v-if="aptLines.length > 0 || aptRunning !== null"
        class="gap"
        label="apt output"
        :lines="aptLines"
      />
      <p
        v-if="aptStatus"
        class="status-line"
        :class="{ failed: aptFailed }"
        role="status"
        data-test="apt-status"
      >
        {{ aptStatus }}
      </p>
    </section>

    <section
      class="block"
      data-test="wifi"
    >
      <h3>
        <Wifi
          :size="16"
          aria-hidden="true"
        />
        WiFi
      </h3>
      <p
        v-if="network"
        class="muted"
        data-test="network"
      >
        {{ network.ssid ? `Connected to ${network.ssid}` : 'Not on WiFi' }}
        <template v-if="network.interfaces.length">
          ·
          <span
            v-for="iface in network.interfaces"
            :key="iface.name"
          >{{ iface.name }}: {{ iface.ip }} </span>
        </template>
      </p>
      <div class="row">
        <UiButton
          :busy="scanning"
          data-test="wifi-scan"
          @click="scanWifi"
        >
          <Radio
            :size="16"
            aria-hidden="true"
          />
          Scan
        </UiButton>
      </div>
      <ul
        v-if="networks"
        class="networks"
        data-test="networks"
      >
        <li
          v-for="net in networks"
          :key="net.ssid"
        >
          <UiButton
            variant="ghost"
            class="network"
            :class="{ chosen: selectedSsid === net.ssid }"
            :aria-pressed="selectedSsid === net.ssid"
            data-test="network"
            @click="chooseNetwork(net.ssid)"
          >
            <Activity
              :size="14"
              aria-hidden="true"
            />
            {{ net.ssid }}
            <span class="muted">{{ net.signal }}%</span>
          </UiButton>
        </li>
      </ul>
      <div
        v-if="selectedSsid !== ''"
        class="connect"
      >
        <label for="psk">Password for {{ selectedSsid }}</label>
        <input
          id="psk"
          v-model="psk"
          class="input"
          type="password"
          autocomplete="off"
          data-test="psk"
        >
        <p class="muted hint">
          Leave empty for an open network. The password is sent once and never stored or shown again.
        </p>
        <UiButton
          :busy="connecting"
          data-test="wifi-connect"
          @click="connectWifi"
        >
          Connect
        </UiButton>
      </div>
    </section>

    <section
      v-if="updateOffered"
      class="block"
      data-test="update"
    >
      <h3>
        <Download
          :size="16"
          aria-hidden="true"
        />
        Agent update
      </h3>
      <p data-test="update-line">
        Update available: {{ frame?.agent?.version }} → {{ targetVersion }}
      </p>
      <UiButton
        :busy="updating"
        data-test="agent-update"
        @click="updateAgent"
      >
        Update agent
      </UiButton>
      <p
        v-if="updateMessage"
        role="status"
        data-test="update-message"
      >
        {{ updateMessage }}
      </p>
    </section>
  </UiModal>
</template>

<style scoped>
.block {
  margin-bottom: 1.25rem;
}

.block:last-child {
  margin-bottom: 0;
}

h3 {
  display: flex;
  align-items: center;
  gap: 0.4rem;
  margin: 0 0 0.6rem;
  font-size: 0.95rem;
}

.stats {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(8rem, 1fr));
  gap: 0.5rem 1rem;
  margin: 0;
}

.stats dt {
  display: flex;
  align-items: center;
  gap: 0.3rem;
  color: var(--muted);
  font-size: 0.8rem;
}

.stats dd {
  margin: 0;
  font-size: 0.95rem;
}

.service-list {
  margin: 0;
  padding: 0;
  list-style: none;
}

.service-list li {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.75rem;
  padding: 0.25rem 0;
}

.row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.6rem;
}

.gap {
  margin-top: 0.75rem;
}

.status-line {
  margin: 0.6rem 0 0;
  font-size: 0.9rem;
}

.status-line.failed {
  color: var(--danger);
}

.networks {
  display: flex;
  flex-wrap: wrap;
  gap: 0.4rem;
  margin: 0.6rem 0 0;
  padding: 0;
  list-style: none;
}

.network.chosen {
  border-color: var(--accent-strong);
  color: var(--accent-strong);
}

.connect {
  margin-top: 0.75rem;
}

.connect label {
  display: block;
  margin-bottom: 0.35rem;
  font-size: 0.9rem;
}

.hint {
  margin: 0.35rem 0 0.6rem;
  font-size: 0.8rem;
}
</style>