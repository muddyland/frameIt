<script setup lang="ts">
import { Clapperboard } from '@lucide/vue';
import { computed, onUnmounted, ref } from 'vue';

import { startKiosk } from './kiosk';
import KioskMessage from './KioskMessage.vue';
import { takeKioskLocation } from './location';
import { rotationStyle } from './rotation';
import StillImage from './StillImage.vue';
import TrailerStill from './TrailerStill.vue';
import TrailerVideo from './TrailerVideo.vue';
import TrailerYouTube from './TrailerYouTube.vue';

const { frameId, token } = takeKioskLocation();
/** Without a token the page can only be an administrator's preview. */
const preview = token === null;
const kiosk = frameId === null ? null : startKiosk(frameId, token);
onUnmounted(() => kiosk?.stop());

const shown = computed(() => kiosk?.player.shown.value ?? null);
const item = computed(() => shown.value?.item ?? null);
const turn = computed(() => shown.value?.key ?? 0);
const paused = computed(() => kiosk?.player.paused.value ?? false);
const refused = computed(() => kiosk?.refused.value ?? null);
const trailer = computed(() => (item.value?.type === 'trailer' ? item.value : null));
const nowPlaying = computed(() => (item.value?.type === 'now_playing' ? item.value : null));

const still = computed(() => {
  const i = item.value;
  return i?.type === 'poster' || i?.type === 'now_playing' ? i.url : null;
});
/**
 * The cover didn't load. Unlike a poster it isn't skipped: the music plays on, and
 * the next read tries again. Only a picture that is there clears this. Clearing it
 * when the next cover starts to load would uncover the one from before the failure.
 */
const noCover = ref(false);

const banners = computed<[string, string]>(() => {
  const i = item.value;
  switch (i?.type) {
    case 'poster':
      return [i.title_above, i.title_below];
    case 'trailer':
      return [i.title, 'Now playing'];
    case 'now_playing':
      return [i.title, i.artist || 'Now playing'];
    default:
      return ['', ''];
  }
});

function stillShown() {
  noCover.value = false;
  kiosk?.player.started(turn.value);
}

function stillFailed() {
  if (nowPlaying.value) noCover.value = true;
  else kiosk?.player.failed(turn.value);
}
</script>

<template>
  <div
    class="screen"
    data-test="screen"
    :style="rotationStyle(kiosk?.rotation.value ?? 0, preview)"
  >
    <KioskMessage
      v-if="!kiosk"
      title="No frame selected"
    >
      The address of this page has to end in ?frame= and the frame's number. On a Pi, the installer sets
      it.
    </KioskMessage>
    <KioskMessage
      v-else-if="refused === 404"
      title="This frame doesn't exist"
    >
      It may have been deleted. To use this screen again, add a frame in the admin pages and run its
      install command here.
    </KioskMessage>
    <KioskMessage
      v-else-if="refused && preview"
      title="Not signed in"
    >
      <a href="/admin/">Sign in</a>, then load this preview again.
    </KioskMessage>
    <KioskMessage
      v-else-if="refused"
      title="The server doesn't accept this frame"
    >
      Its token isn't valid any more. Choose "Re-enroll this frame" in the admin pages and run the
      install command here.
    </KioskMessage>
    <template v-else>
      <div
        class="banner"
        data-test="above"
      >
        <span>{{ banners[0] }}</span>
      </div>
      <div class="stage">
        <StillImage
          :src="still"
          :turn="turn"
          @shown="stillShown"
          @failed="stillFailed"
        />
        <template v-if="trailer">
          <TrailerVideo
            v-if="trailer.cached_url"
            :key="`file-${turn}`"
            :src="trailer.cached_url"
            :paused="paused"
            @started="kiosk.player.started(turn)"
            @remaining="kiosk.player.remaining(turn, $event)"
            @ended="kiosk.player.ended(turn)"
            @failed="kiosk.player.failed(turn)"
          />
          <TrailerStill
            v-else-if="preview"
            :key="`still-${turn}`"
            :video-id="trailer.youtube_id"
            @started="kiosk.player.started(turn)"
            @ended="kiosk.player.ended(turn)"
          />
          <TrailerYouTube
            v-else
            :key="`youtube-${turn}`"
            :video-id="trailer.youtube_id"
            :paused="paused"
            @started="kiosk.player.started(turn)"
            @remaining="kiosk.player.remaining(turn, $event)"
            @ended="kiosk.player.ended(turn)"
            @failed="kiosk.player.failed(turn)"
          />
        </template>
        <div
          v-if="nowPlaying && (!nowPlaying.url || noCover)"
          class="cover-missing"
          data-test="no-cover"
        >
          <!-- Both want the middle of the screen; the pause sign wins. -->
          <Clapperboard v-if="nowPlaying.state !== 'paused'" />
        </div>
        <div
          class="music-paused"
          :class="{ visible: nowPlaying?.state === 'paused' }"
          :data-test="nowPlaying?.state === 'paused' ? 'music-paused' : undefined"
        >
          <div class="pause-sign">
            <span /><span />
          </div>
          Paused
        </div>
        <KioskMessage
          v-if="item?.type === 'empty'"
          title="Nothing to show yet"
          data-test="empty"
        >
          Add posters or trailers in the admin pages.
        </KioskMessage>
        <div
          v-if="!shown"
          class="spinner"
          data-test="loading"
        />
      </div>
      <div
        class="banner"
        data-test="below"
      >
        <span>{{ banners[1] }}</span>
      </div>
    </template>
    <div
      v-if="preview && kiosk"
      class="preview"
      data-test="preview"
    >
      Preview
    </div>
    <div
      v-if="kiosk"
      class="connection"
      :class="{ online: kiosk.online.value }"
      data-test="connection"
    />
  </div>
</template>