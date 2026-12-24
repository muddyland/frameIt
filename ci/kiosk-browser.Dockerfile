# Chromium and Playwright for ci/kiosk_smoke.mjs. Debian's Chromium, because
# Playwright's own download has no mirror and plays no H.264, which trailers are.
FROM node:24-trixie-slim
ARG NPM_CONFIG_REGISTRY
RUN apt-get update \
 && apt-get install -y --no-install-recommends chromium fonts-dejavu-core \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /smoke
RUN if [ -z "${NPM_CONFIG_REGISTRY:-}" ]; then unset NPM_CONFIG_REGISTRY; fi; \
    npm install --no-audit --no-fund playwright-core@1.66.1
COPY kiosk_smoke.mjs ./
USER node
CMD ["node", "kiosk_smoke.mjs"]
