<script setup lang="ts">
import {
  CircleUser,
  Clapperboard,
  Image,
  LayoutDashboard,
  Lock,
  LogOut,
  SlidersHorizontal,
  Tv,
} from '@lucide/vue';
import { onMounted, ref, useTemplateRef } from 'vue';
import { RouterLink, RouterView, useRouter } from 'vue-router';

import ChangePasswordDialog from '../components/ChangePasswordDialog.vue';
import { useHealthStore } from '../stores/health';
import { useSessionStore } from '../stores/session';
import { useToastStore } from '../stores/toasts';

const NAV = [
  { to: { name: 'dashboard' }, label: 'Dashboard', icon: LayoutDashboard },
  { to: { name: 'posters' }, label: 'Posters', icon: Image },
  { to: { name: 'trailers' }, label: 'Trailers', icon: Clapperboard },
  { to: { name: 'frames' }, label: 'Frames', icon: Tv },
  { to: { name: 'settings' }, label: 'Settings', icon: SlidersHorizontal },
];

const session = useSessionStore();
const health = useHealthStore();
const toasts = useToastStore();
const router = useRouter();
const menu = useTemplateRef('menu');
const passwordOpen = ref(false);

onMounted(() => {
  void health.load();
});

function openPassword() {
  menu.value?.hidePopover?.();
  passwordOpen.value = true;
}

async function signOut() {
  menu.value?.hidePopover?.();
  try {
    await session.logout();
    await router.push({ name: 'login' });
  } catch (e) {
    toasts.failure(e);
  }
}
</script>

<template>
  <header class="top">
    <RouterLink
      :to="{ name: 'dashboard' }"
      class="brand"
    >
      <img
        src="../assets/icon.svg"
        alt=""
        width="30"
        height="24"
      >
      FrameIT
    </RouterLink>
    <nav
      class="nav"
      aria-label="Main"
    >
      <RouterLink
        v-for="item in NAV"
        :key="item.label"
        :to="item.to"
      >
        <component
          :is="item.icon"
          :size="18"
          aria-hidden="true"
        />
        {{ item.label }}
      </RouterLink>
    </nav>
    <button
      type="button"
      class="user"
      popovertarget="user-menu"
    >
      <CircleUser
        :size="20"
        aria-hidden="true"
      />
      <span class="username">{{ session.user?.username }}</span>
      <span class="visually-hidden">account menu</span>
    </button>
    <!-- A popover: Esc and a click elsewhere close it without any code here. -->
    <div
      id="user-menu"
      ref="menu"
      class="menu"
      popover="auto"
    >
      <button
        type="button"
        data-test="change-password"
        @click="openPassword"
      >
        <Lock
          :size="16"
          aria-hidden="true"
        />
        Change password
      </button>
      <button
        type="button"
        data-test="sign-out"
        @click="signOut"
      >
        <LogOut
          :size="16"
          aria-hidden="true"
        />
        Sign out
      </button>
      <p
        class="version muted"
        data-test="version"
      >
        <template v-if="health.version">
          Server {{ health.version }}
        </template>
        <template v-else-if="health.error">
          Server unreachable
        </template>
        <template v-else>
          Checking server…
        </template>
      </p>
    </div>
  </header>
  <main class="main">
    <RouterView />
  </main>
  <ChangePasswordDialog
    :open="passwordOpen"
    @close="passwordOpen = false"
  />
</template>

<style scoped>
.top {
  position: sticky;
  top: 0;
  z-index: 10;
  display: flex;
  align-items: center;
  gap: 1rem;
  height: 3.5rem;
  padding: 0 1rem;
  border-bottom: 1px solid var(--border);
  background: var(--surface);
}

.brand {
  display: flex;
  align-items: center;
  gap: 0.5rem;
  color: var(--text);
  font-weight: 700;
  text-decoration: none;
}

.nav {
  display: flex;
  flex: 1;
  gap: 0.25rem;
}

.nav a {
  display: flex;
  align-items: center;
  gap: 0.4rem;
  padding: 0.4rem 0.7rem;
  border-radius: var(--radius-s);
  color: var(--muted);
  font-size: 0.92rem;
  text-decoration: none;
}

.nav a:hover {
  color: var(--text);
}

.nav a.router-link-exact-active {
  background: var(--surface-3);
  color: var(--text);
}

.user {
  display: flex;
  align-items: center;
  gap: 0.4rem;
  min-width: 0;
  min-height: 2.5rem;
  margin-left: auto;
  padding: 0 0.5rem;
  border: 0;
  border-radius: var(--radius-s);
  background: transparent;
  color: var(--text);
  font: inherit;
  cursor: pointer;
}

.user:hover {
  background: var(--surface-3);
}

.username {
  min-width: 0;
  max-width: 10rem;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.menu {
  position: fixed;
  inset: 3.5rem 0.75rem auto auto;
  min-width: 13rem;
  margin: 0;
  padding: 0.35rem;
  border: 1px solid var(--border);
  border-radius: var(--radius-s);
  background: var(--surface-2);
  color: var(--text);
  box-shadow: 0 6px 24px rgb(0 0 0 / 45%);
}

.menu button {
  display: flex;
  align-items: center;
  gap: 0.6rem;
  width: 100%;
  min-height: 2.75rem;
  padding: 0 0.75rem;
  border: 0;
  border-radius: var(--radius-s);
  background: transparent;
  color: inherit;
  font: inherit;
  text-align: left;
  cursor: pointer;
}

.menu button:hover {
  background: var(--surface-3);
}

.version {
  margin: 0.35rem 0 0;
  padding: 0.5rem 0.75rem;
  border-top: 1px solid var(--border);
  font-size: 0.78rem;
}

.main {
  max-width: 80rem;
  margin: 0 auto;
  padding: 1.5rem 1rem calc(1.5rem + var(--tabbar-height));
}

/* Phone: the same nav becomes a tab bar, in reach of a thumb. */
@media (max-width: 52rem) {
  .nav {
    position: fixed;
    inset: auto 0 0;
    gap: 0;
    height: var(--tabbar-height);
    padding-bottom: env(safe-area-inset-bottom);
    border-top: 1px solid var(--border);
    background: var(--surface);
  }

  .nav a {
    flex: 1 1 0;
    flex-direction: column;
    justify-content: center;
    gap: 0.15rem;
    min-width: 0;
    padding: 0;
    border-radius: 0;
    font-size: 0.72rem;
  }
}
</style>
