#!/usr/bin/env bash
# ohada — accès déploiements GCP (périmètre : déploiements seulement, 0 facturation)
# À lancer UNE fois par Yawo, connecté avec son compte Google (gcloud auth login).
# Remplir les 3 variables ci-dessous, puis : bash setup-gcp-deploy.sh
set -euo pipefail

PROJECT_ID="crmhotep-482020"
REGION="us-west1"   # Paris
SERVICE="ohada-api"     # nom du service Cloud Run (créé au 1er déploiement s'il n'existe pas)
REPO="yawo/ohada"    # seul repo GitHub autorisé
AR_REPO="ohada"      # dépôt Artifact Registry (créé s'il n'existe pas)
SA="github-deployer"

: "${PROJECT_ID:?PROJECT_ID manquant}" "${REGION:?REGION manquant}" "${SERVICE:?SERVICE manquant}"
SA_EMAIL="${SA}@${PROJECT_ID}.iam.gserviceaccount.com"
PROJECT_NUMBER="$(gcloud projects describe "$PROJECT_ID" --format='value(projectNumber)')"

# 1. APIs nécessaires (aucune API facturation)
gcloud services enable run.googleapis.com artifactregistry.googleapis.com \
  iam.googleapis.com iamcredentials.googleapis.com sts.googleapis.com \
  --project="$PROJECT_ID"

# 2. Compte de service déployeur
gcloud iam service-accounts describe "$SA_EMAIL" --project="$PROJECT_ID" >/dev/null 2>&1 \
  || gcloud iam service-accounts create "$SA" --project="$PROJECT_ID" \
       --display-name="GitHub Actions deployer (ohada)"

# Rôles déploiement uniquement — pas de billing.*
for ROLE in roles/run.admin roles/artifactregistry.writer; do
  gcloud projects add-iam-policy-binding "$PROJECT_ID" \
    --member="serviceAccount:${SA_EMAIL}" --role="$ROLE" --condition=None >/dev/null
done
# iam.serviceAccountUser scopé au seul compte runtime du service (pas le projet
# entier : sinon le déployeur peut agir comme n'importe quel compte du projet).
# Service absent ou SA non précisé -> compte Compute par défaut du 1er déploiement.
RUNTIME_SA="$(gcloud run services describe "$SERVICE" --region="$REGION" \
  --project="$PROJECT_ID" \
  --format='value(spec.template.spec.serviceAccountName)' 2>/dev/null || true)"
RUNTIME_SA="${RUNTIME_SA:-${PROJECT_NUMBER}-compute@developer.gserviceaccount.com}"
gcloud iam service-accounts add-iam-policy-binding "$RUNTIME_SA" \
  --project="$PROJECT_ID" --role="roles/iam.serviceAccountUser" \
  --member="serviceAccount:${SA_EMAIL}" >/dev/null
# Retire un éventuel octroi projet-entier d'une version précédente du script.
gcloud projects remove-iam-policy-binding "$PROJECT_ID" \
  --member="serviceAccount:${SA_EMAIL}" \
  --role="roles/iam.serviceAccountUser" --condition=None >/dev/null 2>&1 || true
echo "Compte runtime visé : ${RUNTIME_SA}"

# Allow /health to pass
gcloud run services add-iam-policy-binding "$SERVICE" --region="$REGION" \
  --project="$PROJECT_ID" --member=allUsers --role=roles/run.invoker


# 3. Workload Identity Federation : GitHub Actions -> ce compte, repo verrouillé
gcloud iam workload-identity-pools describe github --location=global \
  --project="$PROJECT_ID" >/dev/null 2>&1 \
  || gcloud iam workload-identity-pools create github --location=global \
       --project="$PROJECT_ID" --display-name="GitHub Actions"

gcloud iam workload-identity-pools providers describe github --location=global \
  --workload-identity-pool=github --project="$PROJECT_ID" >/dev/null 2>&1 \
  || gcloud iam workload-identity-pools providers create-oidc github \
       --location=global --workload-identity-pool=github --project="$PROJECT_ID" \
       --issuer-uri="https://token.actions.githubusercontent.com" \
       --attribute-mapping="google.subject=assertion.sub,attribute.repository=assertion.repository" \
       --attribute-condition="assertion.repository=='${REPO}' && assertion.ref=='refs/heads/main'"
# Provider déjà existant : force la condition repo + branche main (idempotent).
gcloud iam workload-identity-pools providers update-oidc github \
  --location=global --workload-identity-pool=github --project="$PROJECT_ID" \
  --attribute-condition="assertion.repository=='${REPO}' && assertion.ref=='refs/heads/main'" \
  >/dev/null

gcloud iam service-accounts add-iam-policy-binding "$SA_EMAIL" \
  --project="$PROJECT_ID" --role="roles/iam.workloadIdentityUser" \
  --member="principalSet://iam.googleapis.com/projects/${PROJECT_NUMBER}/locations/global/workloadIdentityPools/github/attribute.repository/${REPO}" >/dev/null

# 4. Dépôt d'images Artifact Registry
gcloud artifacts repositories describe "$AR_REPO" --location="$REGION" \
  --project="$PROJECT_ID" >/dev/null 2>&1 \
  || gcloud artifacts repositories create "$AR_REPO" --repository-format=docker \
       --location="$REGION" --project="$PROJECT_ID"

# 5. Variables du repo GitHub via gh (Settings > Secrets and variables > Actions > Variables)
# Variables, pas secrets : rien de sensible, aucune clé stockée.
if command -v gh >/dev/null 2>&1; then
  gh variable set GCP_PROJECT_ID -R "$REPO" --body "$PROJECT_ID"
  gh variable set GCP_REGION -R "$REPO" --body "$REGION"
  gh variable set CLOUD_RUN_SERVICE -R "$REPO" --body "$SERVICE"
  gh variable set GCP_SERVICE_ACCOUNT -R "$REPO" --body "$SA_EMAIL"
  gh variable set GCP_WORKLOAD_IDENTITY_PROVIDER -R "$REPO" \
    --body "projects/${PROJECT_NUMBER}/locations/global/workloadIdentityPools/github/providers/github"
  gh variable set ARTIFACT_REGISTRY_REPO -R "$REPO" --body "$AR_REPO"
  echo
  echo "Variables GitHub créées sur ${REPO} :"
  gh variable list -R "$REPO"
else
  cat <<EOF

gh introuvable. Variables GitHub à créer sur ${REPO} :
  GCP_PROJECT_ID=${PROJECT_ID}
  GCP_REGION=${REGION}
  CLOUD_RUN_SERVICE=${SERVICE}
  GCP_SERVICE_ACCOUNT=${SA_EMAIL}
  GCP_WORKLOAD_IDENTITY_PROVIDER=projects/${PROJECT_NUMBER}/locations/global/workloadIdentityPools/github/providers/github
  ARTIFACT_REGISTRY_REPO=${AR_REPO}
EOF
fi

cat <<EOF

Notes :
  - Déploiement autorisé depuis main uniquement (condition WIF).
  - Si le service ${SERVICE} n'existe pas encore, le 1er déploiement le crée
    sans env/secrets : poser DATABASE_URL + API_TOKEN_HASH_KEY (Secret Manager,
    cf. README) avant de le déclarer sain.
EOF

#--------------------------------------------------------------------------------------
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

# 1. APIs runtime (aucune API facturation)
gcloud services enable \
  sqladmin.googleapis.com \
  secretmanager.googleapis.com \
  aiplatform.googleapis.com \
  --project="$PROJECT_ID"

# 2. Compte runtime du service Cloud Run (distinct du déployeur)
gcloud iam service-accounts describe "$RUNTIME_EMAIL" --project="$PROJECT_ID" >/dev/null 2>&1 \
  || gcloud iam service-accounts create "$RUNTIME_SA" --project="$PROJECT_ID" \
       --display-name="ohada Cloud Run runtime"

# Vertex AI (Gemini Decisions backend=vertex + embeddings) : usage seulement
gcloud projects add-iam-policy-binding "$PROJECT_ID" \
  --member="serviceAccount:${RUNTIME_EMAIL}" \
  --role="roles/aiplatform.user" --condition=None >/dev/null
# Le déployeur GitHub peut déployer sous l'identité runtime (scopé à ce compte)
gcloud iam service-accounts add-iam-policy-binding "$RUNTIME_EMAIL" \
  --project="$PROJECT_ID" --role="roles/iam.serviceAccountUser" \
  --member="serviceAccount:github-deployer@${PROJECT_ID}.iam.gserviceaccount.com" >/dev/null
# Cloud SQL : connexion via socket (pas d'IP publique exposée au service)
gcloud projects add-iam-policy-binding "$PROJECT_ID" \
  --member="serviceAccount:${RUNTIME_EMAIL}" \
  --role="roles/cloudsql.client" --condition=None >/dev/null

# 3. Cloud SQL PostgreSQL 17
gcloud sql instances describe "$SQL_INSTANCE" --project="$PROJECT_ID" >/dev/null 2>&1 \
  || gcloud sql instances create "$SQL_INSTANCE" \
       --project="$PROJECT_ID" \
       --database-version=POSTGRES_17 \
       --edition=ENTERPRISE \
       --tier="$SQL_TIER" \
       --region="$REGION" \
       --storage-auto-increase

gcloud sql databases describe "$DB_NAME" --instance="$SQL_INSTANCE" \
  --project="$PROJECT_ID" >/dev/null 2>&1 \
  || gcloud sql databases create "$DB_NAME" --instance="$SQL_INSTANCE" \
       --project="$PROJECT_ID"

# 4. Secrets (valeurs générées/posées en local, jamais affichées ni commitées)
ensure_secret() { # $1 = nom ; valeur lue sur stdin
  local name="$1"
  gcloud secrets describe "$name" --project="$PROJECT_ID" >/dev/null 2>&1 \
    || gcloud secrets create "$name" --project="$PROJECT_ID" \
         --replication-policy=automatic >/dev/null
  gcloud secrets versions add "$name" --project="$PROJECT_ID" --data-file=- >/dev/null
  # Lecture par le seul compte runtime
  gcloud secrets add-iam-policy-binding "$name" --project="$PROJECT_ID" \
    --member="serviceAccount:${RUNTIME_EMAIL}" \
    --role="roles/secretmanager.secretAccessor" >/dev/null
}

# Mot de passe DB : généré une fois, stocké uniquement dans DATABASE_URL.
# Si le secret existe déjà, on ne régénère pas (sinon désync avec l'utilisateur SQL).
if gcloud secrets describe DATABASE_URL --project="$PROJECT_ID" >/dev/null 2>&1; then
  echo "DATABASE_URL existe déjà : mot de passe DB inchangé."
else
  DB_PASSWORD="$(openssl rand -hex 24)"
  if gcloud sql users list --instance="$SQL_INSTANCE" --project="$PROJECT_ID" \
       --format='value(name)' | grep -qx "$DB_USER"; then
    gcloud sql users set-password "$DB_USER" --instance="$SQL_INSTANCE" \
      --project="$PROJECT_ID" --password="$DB_PASSWORD" >/dev/null
  else
    gcloud sql users create "$DB_USER" --instance="$SQL_INSTANCE" \
      --project="$PROJECT_ID" --password="$DB_PASSWORD" >/dev/null
  fi
  # Socket Cloud SQL : host=/cloudsql/<connexion> (monté par --add-cloudsql-instances)
  printf 'postgres://%s:%s@localhost/%s?host=/cloudsql/%s' \
    "$DB_USER" "$DB_PASSWORD" "$DB_NAME" "$CONNECTION_NAME" | ensure_secret DATABASE_URL
  unset DB_PASSWORD
  echo "DATABASE_URL créé."
fi

if gcloud secrets describe API_TOKEN_HASH_KEY --project="$PROJECT_ID" >/dev/null 2>&1; then
  echo "API_TOKEN_HASH_KEY existe déjà : inchangé."
else
  openssl rand -hex 32 | tr -d '\n' | ensure_secret API_TOKEN_HASH_KEY
  echo "API_TOKEN_HASH_KEY créé."
fi

# GEMINI_API_KEY : seulement pour le backend developer ; Entrée vide = ignoré
# (backend vertex = identité du compte runtime, pas de clé).
if gcloud secrets describe GEMINI_API_KEY --project="$PROJECT_ID" >/dev/null 2>&1; then
  echo "GEMINI_API_KEY existe déjà : inchangé."
else
  read -r -s -p "GEMINI_API_KEY (Entrée pour ignorer, backend vertex) : " GEMINI_KEY
  echo
  if [ -n "$GEMINI_KEY" ]; then
    printf '%s' "$GEMINI_KEY" | ensure_secret GEMINI_API_KEY
    echo "GEMINI_API_KEY créé."
  fi
  unset GEMINI_KEY
fi

# 5. Extension pgvector (CREATE EXTENSION vector)
# Via cloud-sql-proxy si présent ; sinon instruction manuelle.
gcloud components install cloud-sql-proxy
gcloud auth application-default login

if command -v cloud-sql-proxy >/dev/null 2>&1 && command -v psql >/dev/null 2>&1; then
  cloud-sql-proxy --port 15432 "$CONNECTION_NAME" >/tmp/ohada-proxy.log 2>&1 &
  PROXY_PID=$!
  sleep 3
  PGPASSWORD="$(gcloud secrets versions access latest --secret=DATABASE_URL \
    --project="$PROJECT_ID" | sed -E 's#postgres://[^:]+:([^@]+)@.*#\1#')" \
    psql "host=127.0.0.1 port=15432 dbname=${DB_NAME} user=${DB_USER}" \
    -c "CREATE EXTENSION IF NOT EXISTS vector;" || \
    echo "pgvector : échec auto, voir instruction ci-dessous."
  kill "$PROXY_PID" 2>/dev/null || true
else
  cat <<EOF
pgvector : cloud-sql-proxy/psql absents, lancer une fois :
  gcloud sql connect ${SQL_INSTANCE} --user=${DB_USER} --database=${DB_NAME} --project=${PROJECT_ID}
  puis : CREATE EXTENSION IF NOT EXISTS vector;
EOF
fi

# 6. Buckets GCS : config (snapshot embeddings) + storage (pièces uploadées)
# Noms globalement uniques : préfixés par le project id.
CONFIG_BUCKET="${PROJECT_ID}-ohada-config"
STORAGE_BUCKET="${PROJECT_ID}-ohada-storage"
for BUCKET in "$CONFIG_BUCKET" "$STORAGE_BUCKET"; do
  gcloud storage buckets describe "gs://${BUCKET}" --project="$PROJECT_ID" >/dev/null 2>&1 \
    || gcloud storage buckets create "gs://${BUCKET}" \
         --project="$PROJECT_ID" --location="$REGION" \
         --uniform-bucket-level-access
  # Runtime seul : écrit index.json (job), lit (service), pièces RW (storage).
  gcloud storage buckets add-iam-policy-binding "gs://${BUCKET}" \
    --project="$PROJECT_ID" \
    --member="serviceAccount:${RUNTIME_EMAIL}" \
    --role="roles/storage.objectAdmin" >/dev/null
done
echo ""

cat <<EOF

OK. Ressources prêtes :
  Cloud SQL : ${CONNECTION_NAME} (PG17, tier ${SQL_TIER}, base ${DB_NAME})
  Runtime SA : ${RUNTIME_EMAIL} (aiplatform.user, cloudsql.client, secretAccessor)
  Secrets : DATABASE_URL, API_TOKEN_HASH_KEY (+ GEMINI_API_KEY si posé)
  Buckets : gs://${CONFIG_BUCKET} (index.json), gs://${STORAGE_BUCKET} (STORAGE_DIR

Reste : brancher le service au déploiement (deploy.yml) :
  --service-account=${RUNTIME_EMAIL}
  --add-cloudsql-instances=${CONNECTION_NAME}
  --set-secrets=DATABASE_URL=DATABASE_URL:latest,API_TOKEN_HASH_KEY=API_TOKEN_HASH_KEY:latest
  --set-env-vars=OHADA_AI_PROVIDER=vertex,GOOGLE_CLOUD_PROJECT=${PROJECT_ID}
EOF
