# Vérifications Cloud Run et GCS avant le pilote (#108)

La répétition PostgreSQL 17 est distincte : voir [ses preuves](backup-restore.md).
Les tests locaux ci-dessous ne valident ni IAM, ni les montages Cloud Run/GCS.
Ne pas cibler le service, la base, le bucket ou les pièces d'un cabinet.

## 1. Smoke `/health` avec identité Cloud Run

Le workflow `deploy` reste manuel et ne change pas la politique d'accès au
service dans ce patch. Il associe le run à une révision nommée, vérifie qu'elle
est prête et reçoit 100 % du trafic avant et après le GET, utilise le jeton
OIDC émis pour l'URL par défaut du service (`aud` sans `/health`) et exige
HTTP 200 avec `status: ok`. Il n'accepte pas 401, 403 ni redirection. Une route
publique peut répondre 200 même à une requête portant un jeton : pour prouver
le contrôle IAM, faire aussi le test **sans** jeton sur la cible privée isolée
et constater 401 ou 403. `/health` vérifie que l'API répond, pas que GCS ni la
base sont accessibles lors de la requête.

Avant un run réel, identifier le projet, la région, le service, la révision et
l'identité d'appel sur la cible isolée. Vérifier que l'identité a
`roles/run.invoker` sur ce service et que la fédération GitHub peut émettre
son ID token. Vérifier la configuration IAM existante avant toute demande de
changement. Si le jeton ne peut pas être émis, le smoke doit rester en échec ;
ne pas rendre le service public pour le faire passer. Les variables actuelles
de `deploy.yml` pilotent le service habituel : **ne pas dispatcher ce workflow
pour un essai isolé** tant que la cible n'a pas été explicitement vérifiée.

Sur un service isolé déjà prêt, un opérateur autorisé peut tester sans
redéployer, avec une identité existante qui a déjà l'accès et peut émettre un
jeton pour cette audience. Dans une session shell sans trace `set -x`, après
avoir fixé `PROJECT`, `REGION`, `SERVICE`, `REVISION` et `INVOKER` à des valeurs
vérifiées :

```bash
set -euo pipefail
URL=$(gcloud run services describe "$SERVICE" --project "$PROJECT" --region "$REGION" \
  --format=json | bash scripts/cloud_run_smoke.sh target "$REVISION")
ANON=$(curl --disable --proto '=https' --silent --show-error --max-time 10 \
  --output /dev/null --write-out '%{http_code}' "$URL/health")
case "$ANON" in 401|403) ;; *) echo "Cible privée non vérifiée : HTTP $ANON"; exit 1 ;; esac
HEALTH_ID_TOKEN=$(gcloud auth print-identity-token \
  --impersonate-service-account="$INVOKER" --audiences="$URL" --include-email)
HEALTH_ID_TOKEN="$HEALTH_ID_TOKEN" bash scripts/cloud_run_smoke.sh probe "$URL"
unset HEALTH_ID_TOKEN
AFTER=$(gcloud run services describe "$SERVICE" --project "$PROJECT" --region "$REGION" \
  --format=json | bash scripts/cloud_run_smoke.sh target "$REVISION")
[[ "$AFTER" == "$URL" ]]
printf 'Révision : %s ; anonyme : %s ; authentifié : 200\n' "$REVISION" "$ANON"
```

Archiver projet/région de test, nom de la révision, codes, date et URL du run.
Ne pas archiver le jeton. Le contrôle local via jeton n'est pas une preuve
que l'émission via GitHub Actions fonctionne ; vérifier aussi la chaîne GitHub
sur un déploiement isolé approuvé avant de valider ce workflow de bout en bout.

## 2. Essai GCS entre deux instances de calcul

Utiliser un job Cloud Run temporaire à deux tâches parallèles sans relance
(`#0`, `#1`), chacune avec son montage FUSE du même **bucket jetable**. Choisir
un bucket et une identité dédiés, en région cohérente avec l'environnement de
test, sans donnée réelle, et confirmer le type de namespace et les options de
cache par rapport à la cible du pilote. `roles/storage.objectUser` se limite à
ce bucket pour le job. Garder l'image du test sans application, sans accès SQL
ni Gemini, et sans point d'entrée HTTP. Aucun changement au service existant.

Le script publie un objet fictif différent par tâche sous
`<execution>/tenant-fictif/<sha256>`. Chaque tâche lit et contrôle le SHA-256
de l'objet publié par l'autre, puis publie un objet commun, avec les mêmes
bytes et avec un temporaire propre à la tâche. Le chemin suit le modèle du
code d'ingestion : écriture temporaire puis renommage, sans verrou POSIX.
L'essai tient compte de la visibilité différée du cache. Un échec de
renommage ou une différence de SHA échoue au lieu d'être masqué.

**Après approbation seulement**, préparer une image jetable contenant
`scripts/gcs_mount_smoke.py` depuis une base Python 3.12 slim de confiance,
figée par digest, avec ce script en point d'entrée. Fixer `TEST_PROJECT`,
`TEST_REGION`, `TEST_BUCKET`, `TEST_SA` et `TEST_IMAGE` à des ressources de
test contrôlées (`TEST_IMAGE` par digest). Le service actif n'est pas une
cible acceptable. Commandes pour une répétition, à contrôler avant usage :

```bash
set -euo pipefail
: "${TEST_PROJECT:?}" "${TEST_REGION:?}" "${TEST_BUCKET:?}" "${TEST_SA:?}" "${TEST_IMAGE:?}"
JOB="ohada-gcs-smoke-$(date -u +%Y%m%d-%H%M%S)"
gcloud run jobs create "$JOB" --project "$TEST_PROJECT" --region "$TEST_REGION" \
  --image "$TEST_IMAGE" --service-account "$TEST_SA" \
  --tasks=2 --parallelism=2 --max-retries=0 --task-timeout=210s \
  --cpu=1 --memory=512Mi \
  --add-volume="name=test-storage,type=cloud-storage,bucket=$TEST_BUCKET" \
  --add-volume-mount="volume=test-storage,mount-path=/mnt/ohada-gcs-smoke"
gcloud run jobs execute "$JOB" --project "$TEST_PROJECT" --region "$TEST_REGION" --wait
```

Collecter le nom et le lien de l'exécution, le succès des deux index à la
première tentative, `peer_read` des deux côtés et un même SHA-256 final.
Après la fin des deux tâches, vérifier via l'API Storage (pas via un cache
FUSE) qu'il reste exactement trois objets au préfixe de cette exécution et
aucun `.tmp-*`. Nettoyer uniquement les ressources dédiées approuvées, après
collecte des preuves. Si un renommage échoue ou produit un fichier illisible,
conserver les preuves et arrêter : ne pas retrouver le vert par des relances
silencieuses.

**Portée de cette preuve :** deux instances Cloud Run Jobs sur FUSE, pas les
points d'entrée HTTP de l'application. C'est une observation sur ce type de
bucket et cette configuration, pas une promesse d'atomicité. Le test
applicatif complémentaire sur préprod privée et jetable utilise deux
instances API identifiées dans les logs : lancer le même upload fictif en
parallèle, obtenir une création et un doublon explicite (jamais un 5xx), lire
le fichier via l'autre instance et contrôler SHA-256 et une seule ligne en
base. Une répétition où les deux requêtes arrivent au même conteneur ne compte
pas. Pas d'appel Gemini réel pour cet exercice.

## Contrôles locaux (sans accès cloud)

```bash
bash -n scripts/cloud_run_smoke.sh
python3 scripts/test_cloud_smoke.py -v
actionlint .github/workflows/deploy.yml
```

Références : [authentification Cloud Run](https://docs.cloud.google.com/run/docs/authenticating/service-to-service),
[action GitHub d'authentification](https://github.com/google-github-actions/auth),
[volumes GCS des jobs](https://docs.cloud.google.com/run/docs/configuring/jobs/cloud-storage-volume-mounts),
[contrat d'exécution des conteneurs Cloud Run](https://docs.cloud.google.com/run/docs/container-contract),
[volumes GCS et caches des services](https://docs.cloud.google.com/run/docs/configuring/services/cloud-storage-volume-mounts).
