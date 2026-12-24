import { createApp } from 'vue';

import '@shared/theme.css';
import './kiosk.css';
import App from './App.vue';

// No router and no Pinia: the kiosk is one page on a Pi 3B+, kept light.
createApp(App).mount('#kiosk');
