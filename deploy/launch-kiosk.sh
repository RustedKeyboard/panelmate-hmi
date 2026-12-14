#!/usr/bin/env bash
set -euo pipefail

HMI_URL="${HMI_URL:-http://localhost:8000}"
HEALTH_URL="${HMI_URL%/}/api/health"
CHROMIUM_BIN="${CHROMIUM_BIN:-$(command -v chromium || command -v chromium-browser || echo /usr/bin/chromium)}"

# Wait up to 15 seconds for the local FastAPI HMI server to finish startup
for _ in $(seq 1 30); do
  if curl -fsS "$HEALTH_URL" >/dev/null 2>&1; then
    break
  fi
  sleep 0.5
done

# Launch single-app Wayland compositor (Cage) running Chromium in hardened kiosk mode
exec /usr/bin/cage -s -- "$CHROMIUM_BIN" \
  --kiosk \
  --ozone-platform=wayland \
  --noerrdialogs \
  --disable-infobars \
  --disable-session-crashed-bubble \
  --disable-features=TranslateUI \
  --disable-pinch \
  --overscroll-history-navigation=0 \
  --check-for-update-interval=31536000 \
  --touch-events=enabled \
  --autoplay-policy=no-user-gesture-required \
  "$HMI_URL"
