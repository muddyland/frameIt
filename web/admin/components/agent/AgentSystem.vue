<script setup lang="ts">
import { Power, RotateCw } from '@lucide/vue';
import { computed, ref, watch } from 'vue';

import type { AgentSession } from '../../agentSession';
import type {
  DisplayState,
  KioskReloadResult,
  MessageResult,
  ServicesStatus,
  StepResult,
  SystemInfo,
} from '../../api/types';
import { uptime } from '../../format';
import { sleep } from '../../sleep';
import { useConfirmStore } from '../../stores/confirm';
import StatusDot from '../ui/StatusDot.vue';
import UiButton from '../ui/UiButton.vue';
import UiToggle from '../ui/UiToggle.vue';

/** The Pi itself: its load, the two services, the display, and the reboot. */
const { session } = defineProps<{ session: AgentSession }>();

/** As often as the legacy page. */
const POLL_MS = 5_000;
const SERVICES = ['frameit-agent', 'frameit-ui'] as const;
type Service = (typeof SERVICES)[number];

const confirm = useConfirmStore();
const info = session.reading<SystemInfo>('system.info');
const services = session.reading<ServicesStatus>('system.services');
const display = session.reading<DisplayState>('display.status');

const switching = ref(false);
const restarting = ref<Service | null>(null);
const reloading = ref(false);
const rebooting = ref(false);

/** One round at a time: a slow agent must not collect a queue of them. */
async function poll() {
  while (!session.signal.aborted) {
    const round = [info.load(), services.load()];
    // While it is being switched, the answer could be from before.
    if (!switching.value) round.push(display.load());
    await Promise.all(round);
    await sleep(POLL_MS, session.signal);
  }
}
void poll();
watch(session.returns, () => {
  void info.load();
  void services.load();
});

const percent = (v: number) => `${v.toFixed(1)}%`;

const stats = computed(() => {
  const i = info.value.value;
  if (!i) return null;
  return [
    ['CPU', percent(i.cpu_percent)],
    ['RAM', percent(i.ram_percent)],
    ['Disk', percent(i.disk_percent)],
    ['Temperature', i.cpu_temp === null ? '—' : `${i.cpu_temp.toFixed(1)} °C`],
    ['Uptime', uptime(i.uptime_seconds)],
    ['Hostname', i.hostname],
    ['Agent', i.version],
    ['Architecture', i.arch],
    ['OS', i.os],
  ];
});

async function setDisplay(on: boolean) {
  const before = display.value.value;
  switching.value = true;
  // Shown at once and put back if it fails: the checkbox has already moved.
  display.set({ on });
  try {
    display.set(await session.act<DisplayState>('display.set', { on }));
  } catch (e) {
    display.set(before);
    session.failed(e);
  } finally {
    switching.value = false;
  }
}

async function restart(service: Service) {
  restarting.value = service;
  try {
    const res = await session.act<StepResult>('system.service_restart', { name: service });
    if (!res.ok) throw new Error(res.output.trim() || `${service} didn't restart`);
    // The agent answers before it restarts itself, so this is all it can say.
    session.succeeded(
      service === 'frameit-agent' ? 'the agent is restarting' : `${service} restarted`,
    );
    void services.load();
  } catch (e) {
    session.failed(e);
  } finally {
    restarting.value = null;
  }
}

async function reloadKiosk() {
  reloading.value = true;
  try {
    const res = await session.act<KioskReloadResult>('kiosk.reload');
    if (!res.ok) throw new Error("the kiosk didn't restart; the agent's log on the Pi says why");
    session.succeeded('kiosk reloaded');
    void services.load();
  } catch (e) {
    session.failed(e);
  } finally {
    reloading.value = false;
  }
}

async function reboot() {
  const ok = await confirm.ask({
    title: 'Reboot this Pi?',
    message: 'The frame goes dark for a minute or so and comes back by itself.',
    action: 'Reboot',
    danger: true,
  });
  // The frame may have been deleted while the question was open.
  if (!ok || session.signal.aborted) return;
  rebooting.value = true;
  try {
    await session.act<MessageResult>('system.reboot');
    session.succeeded('rebooting');
  } catch (e) {
    session.failed(e);
  } finally {
    rebooting.value = false;
  }
}
</script>

<template>
  <section data-test="system">
    <h3>System</h3>
    <p
      v-if="info.error.value"
      class="alert"
      data-test="info-error"
    >
      {{ info.error.value }}
    </p>
    <dl v-if="stats">
      <div
        v-for="[label, value] in stats"
        :key="label"
      >
        <dt class="muted">
          {{ label }}
        </dt>
        <dd>{{ value }}</dd>
      </div>
    </dl>
    <p
      v-else-if="!info.error.value"
      class="muted"
    >
      {{ session.offline.value ? 'Nothing received yet.' : 'Loading…' }}
    </p>
  </section>

  <section data-test="services">
    <h3>Services</h3>
    <p
      v-if="services.error.value"
      class="alert"
    >
      {{ services.error.value }}
    </p>
    <ul>
      <li
        v-for="s in SERVICES"
        :key="s"
        :data-test="s"
      >
        <StatusDot
          :status="services.value.value ? (services.value.value[s] ? 'ok' : 'danger') : 'idle'"
        >
          {{ s }}
          <span class="muted">{{
            services.value.value ? (services.value.value[s] ? 'running' : 'stopped') : 'unknown'
          }}</span>
        </StatusDot>
        <UiButton
          :busy="restarting === s"
          :disabled="restarting !== null"
          :aria-label="`Restart ${s}`"
          @click="restart(s)"
        >
          Restart
        </UiButton>
      </li>
    </ul>
  </section>

  <section data-test="display">
    <h3>Display</h3>
    <p
      v-if="display.error.value"
      class="alert"
    >
      {{ display.error.value }}
    </p>
    <div class="row">
      <UiToggle
        class="grow"
        label="Display on"
        :model-value="display.value.value?.on ?? false"
        :disabled="display.value.value === null || switching"
        @update:model-value="setDisplay"
      />
      <UiButton
        :busy="reloading"
        data-test="kiosk-reload"
        @click="reloadKiosk"
      >
        <RotateCw
          v-if="!reloading"
          :size="16"
          aria-hidden="true"
        />
        Reload kiosk
      </UiButton>
      <UiButton
        variant="danger"
        :busy="rebooting"
        data-test="reboot"
        @click="reboot"
      >
        <Power
          v-if="!rebooting"
          :size="16"
          aria-hidden="true"
        />
        Reboot
      </UiButton>
    </div>
  </section>
</template>

<style scoped>
dl {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(8.5rem, 1fr));
  gap: 0.75rem 1rem;
  margin: 0;
}

dt {
  font-size: 0.8rem;
}

dd {
  margin: 0;
  overflow-wrap: anywhere;
}

ul {
  margin: 0;
  padding: 0;
  list-style: none;
}

li {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.75rem;
  padding: 0.25rem 0;
}

/* The dot and its text may wrap, or the button leaves a narrow dialog. */
li > .status {
  flex-wrap: wrap;
  white-space: normal;
}

.row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.6rem;
}

.grow {
  margin-right: auto;
}
</style>
