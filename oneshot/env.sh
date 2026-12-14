export PROJECT_ID="crmhotep-482020"
export REGION="us-west1"          # Paris
export SERVICE="ohada-api"
export SQL_INSTANCE="ohada-pg"
export SQL_TIER="db-f1-micro"         # plus petit palier ; monter en gamme plus tard si besoin
export DB_NAME="ohada"
export DB_USER="ohada"
export RUNTIME_SA="ohada-runtime"
export RUNTIME_EMAIL="${RUNTIME_SA}@${PROJECT_ID}.iam.gserviceaccount.com"
export CONNECTION_NAME="${PROJECT_ID}:${REGION}:${SQL_INSTANCE}"
export PGPASSWORD="$(gcloud secrets versions access latest --secret=DATABASE_URL \
    --project="$PROJECT_ID" | sed -E 's#postgres://[^:]+:([^@]+)@.*#\1#')"
alias ccc="gcloud sql connect ${SQL_INSTANCE} --user=${DB_USER} --database=${DB_NAME} --project=${PROJECT_ID}"

export GOOGLE_CLOUD_PROJECT=$PROJECT_ID
export GOOGLE_CLOUD_LOCATION="global"
export API_ENDPOINT="https://aiplatform.googleapis.com"
export MODEL_ID="gemini-4-hydrogen"
