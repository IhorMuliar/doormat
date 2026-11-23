#!/usr/bin/env bash
# Brings up the local Stalwart for Doormat unattended: provisions the test
# domain, account, alias, catch-all and allowed networks on first run, then
# seeds the fixture mailbox once. Safe to run again at any time.
#
#   ./up.sh            start (provision and seed if needed)
#   ./up.sh --reset    delete all server data first
#   ./up.sh --restart  restart a running server, keeping its data (to test
#                      how clients reconnect), and wait until it answers
set -euo pipefail
cd "$(dirname "$0")"

URL=http://127.0.0.1:18080

wait_http() {
  for _ in $(seq 1 60); do
    if curl -fsS -o /dev/null "$URL/healthz/live" 2>/dev/null; then return 0; fi
    sleep 1
  done
  echo "Stalwart did not come up on $URL" >&2
  docker logs --tail 30 doormat-stalwart >&2
  exit 1
}

if [[ "${1:-}" == "--reset" ]]; then
  docker compose down -v
fi

if [[ "${1:-}" == "--restart" ]]; then
  docker compose restart
  wait_http
  echo "Stalwart restarted at $(python3 -I -c 'import time; print(f"{time.time():.3f}")')."
  exit 0
fi

docker compose up -d
wait_http
if ! python3 -I provision.py check; then
  # Stalwart 0.16 keeps its configuration in the data store and loads it
  # through the management API; recovery mode serves that API with no mail
  # services running, and a restart afterwards applies the settings.
  echo "Provisioning in recovery mode..."
  DOORMAT_STALWART_RECOVERY=1 docker compose up -d --force-recreate
  wait_http
  python3 -I provision.py plan
  docker compose up -d --force-recreate
  wait_http
  python3 -I provision.py check
fi
python3 -I provision.py seed

cat <<EOF
Stalwart is up.
  JMAP base URL  $URL   (session at $URL/.well-known/jmap)
  account        alice@doormat.test / doormat-dev-password
  alias          shop@doormat.test; catch-all *@doormat.test -> alice
  SMTP inbound   127.0.0.1:10025
  admin          admin / doormat-dev-admin   (WebUI $URL/admin)
EOF
