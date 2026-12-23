import { createRouter, createWebHistory, type Router, type RouterHistory } from 'vue-router';

import { afterLogin } from './afterLogin';
import { api } from './api/client';
import AppLayout from './layouts/AppLayout.vue';
import { useSessionStore } from './stores/session';
import { useToastStore } from './stores/toasts';
import DashboardView from './views/DashboardView.vue';
import LoginView from './views/LoginView.vue';
import NotFoundView from './views/NotFoundView.vue';
import PlaceholderView from './views/PlaceholderView.vue';
import PostersView from './views/PostersView.vue';
import SettingsView from './views/SettingsView.vue';
import SetupView from './views/SetupView.vue';
import TrailersView from './views/TrailersView.vue';

declare module 'vue-router' {
  interface RouteMeta {
    title?: string;
    /** Reachable without a session. Everything else needs one. */
    public?: boolean;
  }
}

/**
 * History mode under /admin/: the server answers every extension-less path
 * there with index.html, so deep links survive a reload. Tests pass a memory
 * history instead.
 *
 * Views are imported eagerly. Lazy chunks have hashed names, so a tab left
 * open across a deploy would 404 on the next page it opens.
 */
export function createAdminRouter(history: RouterHistory = createWebHistory('/admin/')) {
  const router = createRouter({
    history,
    routes: [
      { path: '/setup', name: 'setup', component: SetupView, meta: { title: 'Setup', public: true } },
      { path: '/login', name: 'login', component: LoginView, meta: { title: 'Sign in', public: true } },
      {
        path: '/',
        component: AppLayout,
        children: [
          { path: '', name: 'dashboard', component: DashboardView, meta: { title: 'Dashboard' } },
          { path: 'posters', name: 'posters', component: PostersView, meta: { title: 'Posters' } },
          { path: 'trailers', name: 'trailers', component: TrailersView, meta: { title: 'Trailers' } },
          { path: 'frames', name: 'frames', component: PlaceholderView, meta: { title: 'Frames' } },
          { path: 'settings', name: 'settings', component: SettingsView, meta: { title: 'Settings' } },
          {
            path: ':pathMatch(.*)*',
            name: 'not-found',
            component: NotFoundView,
            meta: { title: 'Not found' },
          },
        ],
      },
    ],
  });
  installGuards(router);
  router.afterEach((to) => {
    document.title = to.meta.title ? `${to.meta.title} · FrameIT` : 'FrameIT';
  });
  return router;
}

/**
 * Sends people to setup or login when that's what the session calls for.
 *
 * This is navigation, not protection: anyone can run this page with the
 * guards removed. What protects the data is the server refusing every admin
 * route without a session (`tests/route_coverage.rs`).
 */
function installGuards(router: Router) {
  router.beforeEach(async (to) => {
    const session = useSessionStore();
    if (!session.loaded) await session.load();
    // Still unknown: App.vue shows "can't reach the server" in place of any
    // view, and keeps the URL for the retry.
    if (!session.loaded) return true;

    if (session.setupRequired) return to.name === 'setup' ? true : { name: 'setup' };
    if (to.name === 'setup') return { name: session.user ? 'dashboard' : 'login' };
    if (to.name === 'login') return session.user ? afterLogin(to.query.redirect) : true;
    if (!session.user && !to.meta.public) return loginLocation(to.fullPath);
    return true;
  });

  api.onUnauthorized = () => {
    const session = useSessionStore();
    // Several requests can fail together; one notice is enough.
    if (session.user) {
      useToastStore().show('info', 'You were signed out. Sign in to continue.');
    }
    session.expire();
    const here = router.currentRoute.value;
    if (!here.meta.public) void router.push(loginLocation(here.fullPath));
  };
}

function loginLocation(from: string) {
  return { name: 'login', query: from === '/' ? {} : { redirect: from } };
}
