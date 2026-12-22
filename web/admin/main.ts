import { createPinia } from 'pinia';
import { createApp } from 'vue';

import '@shared/theme.css';
import './admin.css';
import App from './App.vue';
import { createAdminRouter } from './router';

createApp(App).use(createPinia()).use(createAdminRouter()).mount('#app');
