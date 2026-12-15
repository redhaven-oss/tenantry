#!/usr/bin/env bash
# Sets up the showcase from a clean clone: `.env`, the frontend, the central database, and the
# demo tenants. It starts a database server or Redis only when `.env` names one.
set -euo pipefail
cd "$(dirname "$0")/.."

[ -f .env ] || cp .env.example .env
grep -q '^APP_KEY=.' .env || cargo run -q -- key:generate

setting() {
    local name=$1
    local value
    value="${!name:-$(sed -n "s/^$name=//p" .env)}"
    echo "$value"
}

case "$(setting DATABASE_URL)" in
    postgres://*) docker compose --profile postgres up -d --wait postgres ;;
    mysql://*) docker compose --profile mysql up -d --wait mysql ;;
    mariadb://*) docker compose --profile mariadb up -d --wait mariadb ;;
    sqlite:*) ;;
    *)
        echo "DATABASE_URL must start with sqlite:, postgres://, mysql://, or mariadb://" >&2
        exit 1
        ;;
esac
if [ "$(setting CACHE_STORE)" = redis ]; then
    docker compose --profile redis up -d --wait redis
fi

npm install
npm run build

# `migrate` creates the central database when the server doesn't have it.
cargo run -q -- migrate --force
cargo run -q -- demo:install

echo
echo "Ready. Start the server, the queue worker, and Vite with: npm run dev"
