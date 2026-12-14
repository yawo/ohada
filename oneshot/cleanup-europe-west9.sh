#!/usr/bin/env bash
# ohada — suppression one-shot des ressources europe-west9
# (déménagement vers us-west1 : quota régions Cloud Run)
# Liste d'abord, demande confirmation, supprime seulement ce qui est
# effectivement en europe-west9. Aucune donnée prod à ce stade.
set -euo pipefail

PROJECT_ID="crmhotep-482020"
OLD_REGION="europe-west9"
SQL_INSTANCE="ohada-pg"
AR_REPO="ohada"

echo "=== Ressources europe-west9 détectées ==="

SQL_REGION="$(gcloud sql instances describe "$SQL_INSTANCE" \
  --project="$PROJECT_ID" --format='value(region)' 2>/dev/null || true)"
[ "$SQL_REGION" = "$OLD_REGION" ] \
  && echo "- Cloud SQL ${SQL_INSTANCE} (${OLD_REGION})" \
  || echo "- Cloud SQL ${SQL_INSTANCE} : absent ou autre région (${SQL_REGION:-aucune}), conservé"

for BUCKET in "${PROJECT_ID}-ohada-config" "${PROJECT_ID}-ohada-storage"; do
  LOC="$(gcloud storage buckets describe "gs://${BUCKET}" \
    --project="$PROJECT_ID" --format='value(location)' 2>/dev/null || true)"
  LOC_LC="$(echo "$LOC" | tr '[:upper:]' '[:lower:]')"
  if [ "$LOC_LC" = "$OLD_REGION" ]; then
    echo "- Bucket gs://${BUCKET} (${OLD_REGION})"
  else
    echo "- Bucket gs://${BUCKET} : absent ou autre région (${LOC:-aucune}), conservé"
  fi
done

if gcloud artifacts repositories describe "$AR_REPO" --location="$OLD_REGION" \
     --project="$PROJECT_ID" >/dev/null 2>&1; then
  echo "- Artifact Registry ${AR_REPO} (${OLD_REGION})"
else
  echo "- Artifact Registry ${AR_REPO} (${OLD_REGION}) : absent"
fi

echo
read -r -p "Supprimer ces ressources europe-west9 ? [oui/non] " ANSWER
[ "$ANSWER" = "oui" ] || { echo "Abandon, rien supprimé."; exit 0; }

# Cloud SQL (facturé tant qu'il existe)
if [ "$SQL_REGION" = "$OLD_REGION" ]; then
  gcloud sql instances delete "$SQL_INSTANCE" --project="$PROJECT_ID" --quiet
  echo "Cloud SQL ${SQL_INSTANCE} (${OLD_REGION}) supprimé."
fi

# Buckets (noms globaux : libère les noms pour recréation en us-west1)
for BUCKET in "${PROJECT_ID}-ohada-config" "${PROJECT_ID}-ohada-storage"; do
  LOC="$(gcloud storage buckets describe "gs://${BUCKET}" \
    --project="$PROJECT_ID" --format='value(location)' 2>/dev/null || true)"
  if [ "$(echo "$LOC" | tr '[:upper:]' '[:lower:]')" = "$OLD_REGION" ]; then
    gcloud storage rm -r "gs://${BUCKET}" --quiet
    echo "Bucket gs://${BUCKET} supprimé."
  fi
done

# Artifact Registry europe-west9 (images reconstructibles)
if gcloud artifacts repositories describe "$AR_REPO" --location="$OLD_REGION" \
     --project="$PROJECT_ID" >/dev/null 2>&1; then
  gcloud artifacts repositories delete "$AR_REPO" --location="$OLD_REGION" \
    --project="$PROJECT_ID" --quiet
  echo "Artifact Registry ${AR_REPO} (${OLD_REGION}) supprimé."
fi

echo
echo "OK. Ensuite : bash setup-gcp-region-move.sh"
