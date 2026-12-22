import { createRouter, createWebHistory, type RouterHistory } from 'vue-router';

import HomeView from './views/HomeView.vue';
import NotFoundView from './views/NotFoundView.vue';

/**
 * History mode under /admin/: the server answers every extension-less path
 * there with index.html, so deep links survive a reload. Tests pass a memory
 * history instead.
 */
export function createAdminRouter(history: RouterHistory = createWebHistory('/admin/')) {
  return createRouter({
    history,
    routes: [
      { path: '/', name: 'home', component: HomeView },
      { path: '/:pathMatch(.*)*', name: 'not-found', component: NotFoundView },
    ],
  });
}
