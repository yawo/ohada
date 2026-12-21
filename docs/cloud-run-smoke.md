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
avoir fixé `PROJECT`, `REGION`, `SERVICE` et `REVISION` à des valeurs vérifiées :

```bash
set -euo pipefail
URL=$(gcloud run services describe "$SERVICE" --project "$PROJECT" --region "$REGION" \
  --format=json | bash scripts/cloud_run_smoke.sh target "$REVISION")
bash scripts/cloud_run_smoke.sh anon "$URL"
# Obtenir HEALTH_ID_TOKEN pour aud="$URL" par l'identité approuvée, sans le journaliser.
: "${HEALTH_ID_TOKEN:?Jeton OIDC pour URL requis}"
HEALTH_ID_TOKEN="$HEALTH_ID_TOKEN" bash scripts/cloud_run_smoke.sh probe "$URL"
unset HEALTH_ID_TOKEN
AFTER=$(gcloud run services describe "$SERVICE" --project "$PROJECT" --region "$REGION" \
  --format=json | bash scripts/cloud_run_smoke.sh target "$REVISION")
[[ "$AFTER" == "$URL" ]]
printf 'Révision : %s\n' "$REVISION"
```

Si l'opérateur n'a que `iam.serviceAccounts.getOpenIdToken` sur le compte
invocateur dédié, utiliser directement `generateIdToken` avec l'identité
source approuvée, l'audience exacte et `includeEmail: true`. Le chemin CLI
`--impersonate-service-account` a déjà demandé `getAccessToken` dans ce
contexte. Ne pas élargir l'IAM pour contourner ce refus.

Archiver projet/région de test, révision, codes, date et URL du run. Corréler
le GET 200 au run et à la révision dans les logs Cloud Run, sans archiver le
jeton. Le 21 décembre 2026, le workflow d'un dépôt d'essai distinct a
observé 403 sans jeton, puis 200 / `status: ok` avec un jeton issu de GitHub
OIDC, confirmé dans les logs de la révision privée. Cela ne valide ni la
fédération de `yawo/ohada`, ni la version de l'action et les étapes de
`deploy.yml`. Un workflow dédié, sans build, déploiement ni accès au service
habituel, peut vérifier séparément la fédération du dépôt réel et le même
contrôle sur une cible privée. Cela ne validerait toujours pas le chemin de
déploiement complet.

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
Après la fin des deux tâches, lire la liste complète des objets actifs sous
le préfixe `<execution>/` via l'API Storage (pas par le montage ni par une
liste de pseudo-dossiers). En CLI, avec `EXECUTION` issu du nom d'exécution
vérifié, sur le seul bucket de test :

```bash
set -euo pipefail
[[ ${EXECUTION:-} =~ ^[a-z0-9][a-z0-9-]{0,127}$ ]]
: "${TEST_PROJECT:?}" "${TEST_BUCKET:?}"
gcloud storage objects list "gs://$TEST_BUCKET/$EXECUTION/**" \
  --project "$TEST_PROJECT" --raw --format=json |
  python3 scripts/gcs_mount_smoke.py --check-inventory "$EXECUTION"
```

Exiger les trois noms SHA-256 **exacts** et tailles attendues, sans `.tmp-*`
ni autre objet. Seuls les marqueurs de taille zéro nommés `<execution>/` et
`<execution>/tenant-fictif/` sont admis, s'ils sont présents. Le 19 décembre
2026, les tâches Cloud Run ont vérifié les lectures croisées et les SHA ; la
liste GCS montrait trois objets et ces deux marqueurs. Le comptage brut du
wrapper n'a pas validé le résultat final. La liste vérifie noms et tailles,
pas le contenu en dehors du montage : les SHA des octets sont contrôlés par
les tâches. Nettoyer uniquement les ressources dédiées approuvées, après
collecte des preuves. Si un renommage échoue ou produit un fichier illisible,
conserver les preuves et arrêter : ne pas retrouver le vert par des relances
silencieuses.

**Portée de cette preuve :** deux instances Cloud Run Jobs sur FUSE, pas les
points d'entrée HTTP de l'application. C'est une observation sur ce type de
bucket et cette configuration, pas une promesse d'atomicité. Le [test #129](https://github.com/yawo/ohada/pull/129)
a déjà prouvé une lecture croisée et un réimport séquentiel en local (SQLite,
disque). Il ne valide ni les deux instances Cloud ni le doublon concurrent.
Le test applicatif complémentaire sur une cible privée et jetable utilise deux
instances API identifiées dans les logs. Deux services privés distincts, une
révision et une instance max par service, permettent de choisir A et B sans
compter sur la répartition du trafic. Utiliser le même digest de l'image et
le même montage d'un bucket de test, avec les droits en écriture pour l'UID
de l'application, une base de test partagée (pas deux SQLite locaux), un
tenant fictif et des fournisseurs OCR/IA simulés. Réserver le jeton Cloud Run
à `X-Serverless-Authorization` et le jeton du tenant fictif à `Authorization`.

Vérifier d'abord l'upload par A puis le téléchargement par B, octets et SHA-256
identiques. Pour un autre fichier fictif, lancer simultanément le même upload
vers A et B : exiger un 201, un 409 qui référence le document créé, jamais un
5xx, puis la lecture croisée et une seule ligne de base pour ce SHA et ce
tenant. Conserver les deux révisions et les logs associés, sans jeton ni
pièce réelle. Une répétition où les deux requêtes arrivent au même conteneur
ne compte pas. Pas d'appel Gemini réel pour cet exercice.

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
