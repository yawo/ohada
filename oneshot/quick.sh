#!/usr/bin/env bash
# ohada — ressources GCP runtime : Cloud SQL PG17 + pgvector, Secret Manager,
# Vertex AI, compte runtime. Complète setup-gcp-deploy.sh (déploiement).
# À lancer UNE fois par Yawo (gcloud auth login). Idempotent.
# ATTENTION COÛT : Cloud SQL est facturé dès la création, même à vide.
set -euo pipefail

PROJECT_ID="crmhotep-482020"
REGION="us-west1"   # Paris
SERVICE="ohada-api"
SQL_INSTANCE="ohada-pg"
SQL_TIER="db-f1-micro"         # plus petit palier ; monter en gamme plus tard si besoin
DB_NAME="ohada"
DB_USER="ohada"
RUNTIME_SA="ohada-runtime"
RUNTIME_EMAIL="${RUNTIME_SA}@${PROJECT_ID}.iam.gserviceaccount.com"
CONNECTION_NAME="${PROJECT_ID}:${REGION}:${SQL_INSTANCE}"

# 0. Index présent ?
gcloud storage ls gs://crmhotep-482020-ohada-config/
# absent -> gh workflow run build-catalog-index -R yawo/ohada, puis redéployer

# 1. Bootstrap
export BOOT_TOKEN=$(openssl rand -hex 32)
gcloud run services update ohada-api --region=us-west1 --project=crmhotep-482020 \
  --update-env-vars "API_TENANT_TOKENS=bootstrap:yawo:admin:$BOOT_TOKEN"
curl https://ohada-api-hsultfyvsq-uw.a.run.app/health

# 2. Tenant Togo
curl -s -X POST https://ohada-api-hsultfyvsq-uw.a.run.app/tenants \
  -H "Authorization: Bearer $BOOT_TOKEN" -H "Content-Type: application/json" \
  -d '{"id":"togo-test","name":"Tenant Togo (test)","country_code":"TG"}'
# -> stocker le "token": "ohada_..." retourné (une seule fois)
export TOKEN="<token retourné>"

# 3. Retrait bootstrap
gcloud run services update ohada-api --region=us-west1 --project=crmhotep-482020 \
  --remove-env-vars API_TENANT_TOKENS
#unset BOOT_TOKEN

# 4-5. Contrôle + upload fictif
curl -s https://ohada-api-hsultfyvsq-uw.a.run.app/me -H "Authorization: Bearer $TOKEN"
curl -s -X POST https://ohada-api-hsultfyvsq-uw.a.run.app/documents \
  -H "Authorization: Bearer $TOKEN" \
  -F "file=@facture-fictive-test.pdf;type=application/pdf"




