#!/usr/bin/env bash
# Validate the service status (stdin) or probe its default Cloud Run URL.
set -euo pipefail

fail() { printf '%s\n' "$*" >&2; exit 1; }
is_run_url() { [[ $1 =~ ^https://[a-z0-9][a-z0-9-]*(\.[a-z0-9][a-z0-9-]*)?\.run\.app$ ]]; }

[[ $# == 2 ]] || fail 'Usage: cloud_run_smoke.sh target <revision> | anon <service-url> | probe <service-url>'
case "$1" in
  target)
    [[ -n $2 ]] || fail 'Révision attendue manquante.'
    url=$(jq -er --arg revision "$2" '
      .status
      | select(.latestCreatedRevisionName == $revision and .latestReadyRevisionName == $revision)
      | select(any(.conditions[]?; .type == "Ready" and .status == "True"))
      | select([.traffic[]? | select((.percent // 0) > 0) | {revisionName, percent}]
               == [{revisionName: $revision, percent: 100}])
      | .url | select(type == "string")
    ') || fail 'La révision attendue doit être prête et recevoir 100 % du trafic.'
    is_run_url "$url" || fail 'URL Cloud Run par défaut invalide.'
    printf '%s\n' "$url"
    ;;
  anon)
    is_run_url "$2" || fail 'URL Cloud Run par défaut invalide.'
    unset HEALTH_ID_TOKEN
    # Use only for a dedicated private target. Do not send credentials or follow redirects.
    code=$(curl --disable --proto '=https' --silent --show-error \
      --output /dev/null --write-out '%{http_code}' --connect-timeout 5 --max-time 10 \
      "$2/health") || fail 'Échec réseau sur /health (sans jeton).'
    [[ "$code" == 401 || "$code" == 403 ]] || fail "GET /health sans jeton -> HTTP $code (401 ou 403 attendu)."
    printf 'GET /health sans jeton -> HTTP %s.\n' "$code"
    ;;
  probe)
    is_run_url "$2" || fail 'URL Cloud Run par défaut invalide.'
    token=${HEALTH_ID_TOKEN:-}
    unset HEALTH_ID_TOKEN
    [[ $token =~ ^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$ ]] \
      || fail 'Jeton OIDC du smoke manquant ou mal formé.'
    body=$(mktemp)
    trap 'rm -f -- "$body"' EXIT
    # From stdin rather than command arguments; do not print the token or response body.
    code=$(printf 'Authorization: Bearer %s\n' "$token" | curl --disable \
      --proto '=https' --silent --show-error --header @- --output "$body" \
      --write-out '%{http_code}' --connect-timeout 5 --max-time 10 \
      --retry 3 --retry-max-time 35 "$2/health") || fail 'Échec réseau sur /health.'
    unset token
    [[ "$code" == 200 ]] || fail "GET /health -> HTTP $code (200 attendu)."
    jq -es 'length == 1 and (.[0] | type == "object" and .status == "ok")' "$body" \
      > /dev/null 2>&1 || fail 'Réponse /health inattendue (status ok attendu).'
    echo 'GET /health -> HTTP 200, status ok (avec jeton OIDC).'
    ;;
  *) fail 'Commande inconnue.' ;;
esac
