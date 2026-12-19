#!/usr/bin/env sh
# One step: build the page if needed, start kubeUI, open the browser.
set -eu
cd "$(dirname "$0")"

port="${KUBEUI_PORT:-7788}"
url="http://127.0.0.1:${port}/"

health_ok() {
  if command -v curl >/dev/null 2>&1; then
    curl -fsS --max-time 1 "http://127.0.0.1:${port}/api/health" >/dev/null 2>&1
  else
    return 1
  fi
}

if [ ! -f ui/dist/index.html ]; then
  echo "Building the UI..."
  if [ ! -d ui/node_modules ]; then
    (cd ui && npm install)
  fi
  (cd ui && npm run build)
fi

if health_ok; then
  echo "kubeUI is already running at ${url}"
  if [ -z "${KUBEUI_NO_OPEN:-}" ]; then
    if command -v open >/dev/null 2>&1; then
      open "$url"
    elif command -v xdg-open >/dev/null 2>&1; then
      xdg-open "$url" >/dev/null 2>&1 || true
    fi
  fi
  exit 0
fi

if [ -x "$HOME/.cargo/bin/cargo" ]; then
  PATH="$HOME/.cargo/bin:$PATH"
  export PATH
fi
if ! command -v cargo >/dev/null 2>&1; then
  echo "Rust is not installed, or cargo is not on PATH." >&2
  exit 1
fi

echo "Starting kubeUI..."
exec cargo run -p kubeui-server
