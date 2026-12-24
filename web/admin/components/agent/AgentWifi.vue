<script setup lang="ts">
import { Wifi } from '@lucide/vue';
import { ref, watch } from 'vue';

import type { AgentSession } from '../../agentSession';
import { agentOffline, agentTimedOut } from '../../api/agent';
import type { NetworkStatus, StepResult, WifiScanResult } from '../../api/types';
import UiButton from '../ui/UiButton.vue';
import UiField from '../ui/UiField.vue';

/** The Pi's addresses, and putting it on another WiFi network. */
const { session } = defineProps<{ session: AgentSession }>();

const network = session.reading<NetworkStatus>('network.status');
const scan = session.reading<WifiScanResult>('wifi.scan');
const scanning = ref(false);
const ssid = ref('');
const password = ref('');
const connecting = ref(false);

// Not polled like the rest: on a Pi without iwgetid it makes the radio scan.
void network.load();
watch(session.offline, (offline) => {
  if (!offline) void network.load();
});

async function rescan() {
  scanning.value = true;
  await scan.load();
  scanning.value = false;
}

async function connect() {
  if (connecting.value || ssid.value === '') return;
  const target = ssid.value;
  const params = { ssid: target, psk: password.value };
  // Gone from the page before it is sent, whatever the answer will be.
  password.value = '';
  const wasOffline = session.offline.value;
  connecting.value = true;
  try {
    const res = await session.act<StepResult>('wifi.connect', params);
    if (!res.ok) throw new Error(res.output.trim() || `couldn't connect to ${target}`);
    session.succeeded(`connected to ${target}`);
    ssid.value = '';
    void network.load();
  } catch (e) {
    // Changing networks can cut the very connection the answer comes over.
    const cut = agentTimedOut(e) || (agentOffline(e) && !wasOffline);
    if (cut) session.failed(e, `no answer while switching to ${target}. If it worked, the agent reconnects by itself.`);
    else session.failed(e);
  } finally {
    connecting.value = false;
  }
}
</script>

<template>
  <section data-test="wifi">
    <h3>Network</h3>
    <p
      v-if="network.error.value"
      class="alert"
    >
      {{ network.error.value }}
    </p>
    <dl
      v-if="network.value.value"
      data-test="network"
    >
      <div>
        <dt class="muted">
          WiFi
        </dt>
        <dd>{{ network.value.value.ssid ?? 'Not connected' }}</dd>
      </div>
      <div
        v-for="i in network.value.value.interfaces"
        :key="`${i.name} ${i.ip}`"
      >
        <dt class="muted">
          {{ i.name }}
        </dt>
        <dd>{{ i.ip }}</dd>
      </div>
    </dl>

    <details>
      <summary>Change WiFi</summary>
      <UiButton
        :busy="scanning"
        data-test="wifi-scan"
        @click="rescan"
      >
        <Wifi
          v-if="!scanning"
          :size="16"
          aria-hidden="true"
        />
        Scan for networks
      </UiButton>
      <p
        v-if="scan.error.value"
        class="alert"
        data-test="scan-error"
      >
        {{ scan.error.value }}
      </p>
      <p
        v-else-if="scan.value.value?.networks.length === 0"
        class="muted"
      >
        No networks found.
      </p>
      <ul v-if="scan.value.value?.networks.length">
        <li
          v-for="n in scan.value.value.networks"
          :key="n.ssid"
        >
          <button
            type="button"
            class="found"
            :aria-pressed="ssid === n.ssid"
            data-test="found"
            @click="ssid = n.ssid"
          >
            <span class="ssid">{{ n.ssid }}</span>
            <span class="muted">{{ n.signal }}%</span>
          </button>
        </li>
      </ul>
      <form
        autocomplete="off"
        @submit.prevent="connect"
      >
        <UiField
          v-model="ssid"
          label="Network name"
          maxlength="32"
          required
          autocomplete="off"
          autocapitalize="none"
          spellcheck="false"
          data-test="ssid"
        />
        <!-- "new-password", or the browser would fill in the admin's own. -->
        <UiField
          v-model="password"
          label="Password"
          type="password"
          maxlength="63"
          autocomplete="new-password"
          hint="Empty for an open network. It goes to the Pi and isn't kept here."
          data-test="psk"
        />
        <UiButton
          type="submit"
          :busy="connecting"
          data-test="wifi-connect"
        >
          Connect
        </UiButton>
      </form>
    </details>
  </section>
</template>

<style scoped>
dl {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(8.5rem, 1fr));
  gap: 0.75rem 1rem;
  margin: 0 0 0.75rem;
}

dt {
  font-size: 0.8rem;
}

dd {
  margin: 0;
  overflow-wrap: anywhere;
}

summary {
  cursor: pointer;
}

details[open] summary {
  margin-bottom: 0.75rem;
}

ul {
  max-height: 14rem;
  margin: 0.75rem 0 0;
  padding: 0;
  overflow: auto;
  list-style: none;
}

.found {
  display: flex;
  justify-content: space-between;
  gap: 1rem;
  width: 100%;
  min-height: 2.5rem;
  padding: 0.4rem 0.7rem;
  align-items: center;
  border: 1px solid transparent;
  border-bottom-color: var(--border);
  background: transparent;
  color: inherit;
  font: inherit;
  text-align: left;
  cursor: pointer;
}

.found:hover {
  background: var(--surface-2);
}

.found[aria-pressed='true'] {
  border-color: var(--accent);
  border-radius: var(--radius-s);
}

.ssid {
  overflow-wrap: anywhere;
}

.alert,
form {
  margin: 0.75rem 0 0;
}
</style>
