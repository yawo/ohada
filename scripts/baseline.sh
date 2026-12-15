#!/usr/bin/env bash
# Baseline de régression CI/TG (#106) : rejoue les suites existantes
# et la baseline fixtures/snapshots, archive le résultat.
#
# Usage : scripts/baseline.sh [répertoire d'archive]
#   défaut : baseline-results/<horodatage UTC>/
# PostgreSQL : si TEST_DATABASE_URL est défini, la baseline PG est
# rejouée aussi (base dédiée/éphémère, comme le job rust-postgres).
# Le branchement en CI se fait en appelant ce script depuis un job ;
# il ne modifie aucun workflow.
set -u
cd "$(dirname "$0")/.." || exit 1

archive="${1:-baseline-results/$(date -u +%Y%m%dT%H%M%SZ)}"
mkdir -p "$archive"
summary="$archive/summary.txt"
: > "$summary"
failures=0

run() {
  name="$1"; shift
  echo "== $name : $*" | tee -a "$summary"
  if "$@" > "$archive/$name.log" 2>&1; then
    echo "OK   $name" | tee -a "$summary"
  else
    echo "FAIL $name (voir $archive/$name.log)" | tee -a "$summary"
    failures=$((failures + 1))
  fi
}

run cargo-fmt cargo fmt --all -- --check
run cargo-clippy cargo clippy --workspace --all-targets -- -D warnings
run cargo-test cargo test --workspace
if [ -n "${TEST_DATABASE_URL:-}" ]; then
  run baseline-postgres cargo test -p api-server --test baseline_regression \
    -- --ignored baseline_postgres --test-threads=1
else
  echo "SKIP baseline-postgres (TEST_DATABASE_URL absent)" | tee -a "$summary"
fi
if [ -n "${DATABASE_URL:-}" ]; then
  run check-migrations make check-migrations
else
  echo "SKIP check-migrations (DATABASE_URL absent : exige un schéma PostgreSQL vide, cf. workflow migrations)" | tee -a "$summary"
fi
# Frontend : mêmes commandes que l'issue #106. npm ci exige le réseau
# ou un cache ; en CI il est déjà l'étape d'installation du job.
run frontend-npm-ci npm --prefix frontend ci
run frontend-test npm --prefix frontend test
run frontend-typecheck npm --prefix frontend run typecheck
run frontend-build npm --prefix frontend run build

echo "Archive : $archive" | tee -a "$summary"
if [ "$failures" -ne 0 ]; then
  echo "Baseline ROUGE : $failures étape(s) en échec" | tee -a "$summary"
  exit 1
fi
echo "Baseline verte" | tee -a "$summary"
