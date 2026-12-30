# Connecteur WhatsApp Meta Cloud API (#179, routage #234)

État : connecteur livré derrière un flag fermé, **aucun numéro
réel, aucun secret réel, aucun appel à Meta, aucune activation**.
Un client envoie une facture ou un relevé au numéro WhatsApp du
cabinet ; Meta appelle notre webhook, le connecteur vérifie que
l'appel vient de Meta, télécharge la pièce et la remet à la route
d'intake normalisée de #176. Ensuite rien de nouveau : même canal
`WHATSAPP`, même pipeline, même écran « Pièces reçues ».

C'est un adaptateur d'entrée, pas une messagerie : aucun message
sortant, aucune réponse au client, aucun modèle WhatsApp, aucune
fenêtre de service, aucune tarification. Le moteur est
`api_server::whatsapp_meta` ; le téléchargement passe par le trait
étroit `WhatsAppMediaSource` (adaptateur Graph API v27.0 en
production, source factice en tests, aucun réseau en CI), modèle
`wave_sync`.

## Configuration

Toutes les variables sont lues au démarrage, avant toute opération
DB, comme `OHADA_SN_ENABLED`. Aucune valeur en base, dans le
dépôt, dans un journal, une réponse ou un audit. **Aucun
identifiant réel dans le dépôt** : les tests utilisent des valeurs
factices, les secrets réels vivent dans l'environnement (Secret
Manager / Cloud Run), jamais dans Git.

| Variable | Règle |
| --- | --- |
| `OHADA_WHATSAPP_META_ENABLED` | Fermé par défaut (`false`/`0`/absent). Valeur invalide = démarrage bloqué. Flag fermé : le reste est ignoré (rollback par flag). |
| `OHADA_WHATSAPP_META_APP_SECRET` | Obligatoire flag ouvert. Signature HMAC des webhooks. |
| `OHADA_WHATSAPP_META_VERIFY_TOKEN` | Obligatoire flag ouvert, 32 caractères minimum. Choisi par nous, recopié dans le panneau Meta. |
| `OHADA_WHATSAPP_META_ACCESS_TOKEN` | Obligatoire flag ouvert. System User token (longue durée, permission `whatsapp_business_messaging`), sert à lire le média. |
| `OHADA_WHATSAPP_META_TENANT_ID` | Obligatoire flag ouvert. Dossier par défaut (#234) : reçoit les pièces des sources connues (numéros enregistrés sans dossier). Il n'accepte plus personne à lui seul. Au démarrage, le tenant doit exister, sinon démarrage refusé : un identifiant faux perdrait les pièces en silence. |
| `OHADA_WHATSAPP_META_PHONE_NUMBER_ID` | Facultatif, recommandé. Si renseigné, tout payload dont `metadata.phone_number_id` diffère est acquitté `200` et journalisé, sans ingestion. |
| `OHADA_WHATSAPP_META_ALLOWED_SENDERS` | Obsolète depuis #234 : encore parsée et validée, ne décide plus rien. La table `whatsapp_senders` est la seule porte d'entrée. |
| `OHADA_WHATSAPP_INTAKE_SECRET` | Réutilisé de #176 (≥ 32 octets) : flag Meta ouvert sans secret d'intake = démarrage refusé. |
| `OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR` | Réutilisé de #176 (défaut 60) : quota horaire partagé avec l'intake HTTP. |

## Routes (publiques, sans session)

Les deux routes restent montées en permanence, même flag fermé :
elles répondent `503`. Meta réessaie jusqu'à 7 jours, donc rien
n'est perdu si on ouvre après coup. Ni `csrf_guard`, ni CORS, ni
`authenticate` : le webhook est authentifié par la signature
Meta. `/webhooks` est réservé dans `API_PREFIXES` : le fallback
SPA ne répond jamais sous ce préfixe.

### `GET /webhooks/whatsapp` — vérification d'URL

- `hub.mode` doit valoir `subscribe` ; `hub.verify_token` est
  comparé au token configuré à temps constant.
- Succès : `200`, `Content-Type: text/plain`, corps =
  `hub.challenge` exactement, sans guillemets ni JSON.
- Token faux : `403`. Paramètre manquant ou mode autre : `400`.
  Flag fermé : `503`.

### `POST /webhooks/whatsapp` — événements

- Corps lu en octets bruts **avant** tout parsing JSON : la
  signature porte sur ces octets, pas sur une re-sérialisation.
- `X-Hub-Signature-256: sha256=<hex minuscule>` obligatoire :
  HMAC-SHA256 recalculé avec l'App Secret, comparaison à temps
  constant. Absent, mal formé ou différent : `401`, rien d'autre,
  rien en base, rien de téléchargé. `X-Hub-Signature` (SHA-1) est
  ignoré.
- Corps limité à 4 Mio sur cette route (`413` au-delà) : le défaut
  axum de 2 Mio est sous le plafond Meta de 3 Mio.
- `Content-Type: application/json` attendu (`400` sinon, après
  vérification de la signature).

## Lecture du payload

- Structure : `object = "whatsapp_business_account"`,
  `entry[].changes[]` avec `field = "messages"`. Tout le reste
  (`statuses`, `errors`, `account_update`, payload d'essai du
  panneau Meta) est ignoré et compté.
- `messages[]` : seuls `type = "document"` et `type = "image"`
  sont traités. `text`, `audio`, `video`, `sticker`, `location`,
  `reaction`, etc. sont ignorés et comptés, jamais refusés à Meta.
- Champs retenus : `id` (wamid), `from`, `from_user_id` (BSUID),
  `timestamp`, `document{id, mime_type, sha256, filename}` ou
  `image{id, mime_type, sha256}`. Nom de fichier et légende ne
  sont pas utilisés.
- Le champ `url` du payload n'est **pas** utilisé (déploiement
  progressif depuis le 12/11/2025, expiration 5 minutes). Chemin
  unique : `GET /{media_id}`.
- Plusieurs `entry`, `changes` et `messages` : chaque message est
  traité indépendamment, l'échec de l'un ne bloque pas les autres.
- Payload illisible ou inconnu : `200` et journal. On n'obtiendra
  jamais un payload valide d'une forme qu'on ne sait pas lire,
  inutile de faire réessayer Meta 7 jours.

## Téléchargement du média

- `GET https://graph.facebook.com/v27.0/{media_id}` avec
  `Authorization: Bearer <access token>` : renvoie
  `{url, mime_type, sha256, file_size, id}` (le `media id` est
  valable 7 jours, l'URL 5 minutes).
- `404` (média ou URL expirée) : une seule nouvelle tentative,
  puis abandon journalisé, acquitté `200`.
- `GET <url>` avec le même Bearer, client sans redirection
  (`redirect::Policy::none()`) pour ne jamais envoyer le token à
  un autre hôte, URL HTTPS exigée. Timeout 30 s par requête,
  taille lue en flux avec plafond, jamais un `bytes()` sans borne.
- Refus définitifs journalisés, acquittés `200` (Meta n'y peut
  rien, réessayer ne changerait rien) :
  - `mime_type` hors liste de #176 (`application/pdf`,
    `image/png`, `image/jpeg`, `image/webp`) : docx, xlsx,
    text/plain, vidéo, audio ;
  - type annoncé par le webhook, `mime_type` Graph et
    `Content-Type` de la réponse qui divergent ;
  - `file_size` annoncé ou taille réelle supérieure à 20 Mio
    (`MAX_FILE_BYTES`), alors que Meta autorise jusqu'à 100 Mio ;
  - sha256 recalculé différent du `sha256` base64 annoncé
    (webhook ou Graph).

## Remise à l'intake de #176

Le connecteur ne réimplémente rien : la fonction partagée
`whatsapp_intake::receive(...)` (quota, liste MIME, borne de
taille, sha256, `ingest_bytes`, audit `DOCUMENT_RECEIVED`,
lancement du pipeline) est appelée depuis les deux entrées.
Aucune duplication du quota, de l'idempotence ou de l'audit. La
vérification du secret d'intake reste dans le wrapper HTTP de
#176 : le webhook est authentifié par la signature Meta, pas par
ce secret (le secret reste exigé au démarrage, voir
Configuration).

Correspondance avec le contrat #176 :

- `X-Intake-Sender` : `from` normalisé (chiffres gardés, 8 à 15
  exigés, préfixe `+`). `from` absent (BSUID seul) : refus
  journalisé `SENDER_UNKNOWN`, `200`. Le contrat #176 exige un
  E.164 ; accepter un BSUID comme expéditeur serait un autre lot.
- `X-Intake-Message-Id` : le wamid. S'il dépasse 128 caractères
  (limite #176), refus journalisé, jamais tronqué : le wamid est
  la clé de déduplication.
- `X-Intake-Received-At` : `timestamp` Unix converti en RFC 3339
  UTC.
- Corps : les octets téléchargés, `Content-Type` = le MIME
  validé. Aucun `financial_account_id`, comme dans #176 : un
  relevé sans compte reste à rattacher.
- Routage par expéditeur (#234, section ci-dessous) : le dossier
  remis à l'intake est celui résolu dans `whatsapp_senders`,
  pas forcément le dossier par défaut.

## Routage par expéditeur (#234)

La table `whatsapp_senders` (migration 0043) est la seule porte
d'entrée. Chaque numéro actif est soit une **source connue**
(`tenant_id` NULL : pièces acceptées dans le dossier par
défaut), soit **appairé à un dossier** (pièces routées dans ce
dossier). Un dossier peut porter N numéros ; un numéro ne peut
être actif qu'une fois (index unique partiel sur `phone_e164`).
Numéro absent ou révoqué, **table vide comprise** : refus
journalisé `refused:SENDER_NOT_PAIRED`, réponse `200` à Meta,
aucun téléchargement de média, aucun document. BSUID seul :
toujours `SENDER_UNKNOWN`. Un `phone_number_id` différent du
configuré reste refusé avant tout routage.

Administration dans Réglages, section « WhatsApp » (scope
`settings`) : liste, ajout (numéro + libellé + dossier
facultatif), changement de dossier, retrait. Routes
`GET/POST /settings/whatsapp-senders`,
`PATCH/DELETE /settings/whatsapp-senders/:id` ; dossier visé
existant et accessible à l'appelant, ajouts/changements/retraits
audités numéro masqué. Changer ou retirer un numéro change le
routage des envois suivants sans redéploiement.

**Conséquence de déploiement** : dès #234 en production, plus
aucun numéro n'est accepté tant qu'il n'a pas de ligne en base.
Enregistrer le numéro d'envoi dans Réglages (source connue ou
appairé au dossier de test) immédiatement après le déploiement,
avant le premier envoi réel.

## Réponse à Meta

- `200 {"status":"ok"}` quand chaque message a été ingéré,
  dédupliqué, ignoré ou refusé définitivement (type, MIME, taille,
  hash, expéditeur, wamid trop long, payload inconnu). Le corps
  ne dit rien de plus.
- `500` quand au moins un message a échoué de façon transitoire :
  réseau, timeout, `5xx`/`401`/`403`/`429` Graph, quota d'intake
  dépassé, tenant ou ingestion indisponibles. Meta réessaie, de
  moins en moins souvent, jusqu'à 7 jours ; l'idempotence par
  sha256 fait retomber un renvoi déjà ingéré sur un doublon
  acquitté, sans second document ni second audit.
- Jamais de détail d'erreur, de token ni de numéro dans la
  réponse.
- Traitement synchrone et borné (téléchargement puis intake), pas
  de file d'attente : choix assumé, un `500` explicite vaut mieux
  qu'un `200` qui perd une pièce. Une file durable serait un autre
  lot.

## Journalisation

- Une ligne par message : wamid, `phone_number_id`, type,
  résultat (`ingested`, `duplicate`, `refused:<raison>`, `retry`),
  `document_id` si connu ; une ligne `ignored=<n>` pour les
  événements/types ignorés.
- Numéro d'expéditeur masqué (4 derniers chiffres) : les journaux
  ne portent pas de données personnelles. Le numéro complet reste
  dans l'audit de #176.
- Aucun corps de payload, aucun en-tête de signature, aucun
  secret, aucun token, jamais.
- Temporaire (#233) : sur un refus `SHA256_MISMATCH`, une ligne
  `whatsapp_meta sha256_diag webhook=<forme> graph=<forme>
  computed_len=32` précède la ligne du message. La forme porte
  seulement longueur, alphabet (`base64-standard`,
  `base64-url-safe`, `hex`, `mixte`, `inconnu`), présence de
  blancs, padding final et résultat du décodage — jamais
  l'empreinte. Raison : le premier envoi réel (30/12/2026) a été
  refusé sur l'empreinte sans qu'on puisse distinguer une forme
  URL-safe/hexadécimale d'un fichier réellement différent.
  Retrait prévu dès le diagnostic du prochain envoi réel, dans
  l'issue de correction qui suivra ; le refus et la réponse
  `200` à Meta sont inchangés d'ici là.

## Hors périmètre

Messages sortants, réponses ou accusés au client, modèles
WhatsApp, fenêtre de service, tarification, inscription Embedded
Signup, coexistence avec l'application WhatsApp Business, mTLS,
liste d'IP Meta, plusieurs numéros WhatsApp côté cabinet, pièces autres que pdf/png/jpeg/webp,
docx/xlsx, messages multi-pièces, nom de fichier et légende, file
d'attente durable, rotation automatique des secrets, création de l'app Meta ou du compte WhatsApp Business,
déploiement, activation, numéro réel, secret réel : feu vert
explicite requis pour chacun.

## Procédure d'activation (hors code, feu vert séparé)

1. **Numéro** : un numéro dédié au cabinet, capable de recevoir un
   SMS ou un appel pour le code de vérification. Un numéro déjà
   utilisé sur WhatsApp ne peut pas être enregistré sans être
   supprimé de l'application, et un numéro enregistré sur Cloud
   API ne peut plus servir dans WhatsApp. Pays du numéro à choisir
   (TG, CI, FR).
2. **Compte Meta** : app Meta avec le cas d'usage WhatsApp,
   portefeuille business, compte WhatsApp Business, nom affiché
   (soumis à vérification), app en mode Live. La vérification
   d'entreprise conditionne les limites d'envoi et le statut
   vérifié, pas la réception.
3. **Webhook** : URL `https://<domaine>/webhooks/whatsapp`,
   verify token = `OHADA_WHATSAPP_META_VERIFY_TOKEN`, champ
   `messages` abonné.
4. **System User token** : permission
   `whatsapp_business_messaging`, longue durée.
5. **Secrets dans Cloud Run** (Secret Manager, jamais le dépôt) :
   App Secret, verify token, access token, tenant destinataire,
   `phone_number_id` recommandé, secret d'intake #176, puis
   `OHADA_WHATSAPP_META_ENABLED=true` et redéploiement sur go
   explicite. Dimensionner le quota d'intake (60/h par défaut)
   avant activation : un cabinet peut recevoir davantage.
6. **Expéditeurs** : tous acceptés (recommandé, les clients ne
   sont pas connus d'avance) ou liste blanche. Expéditeur sans
   numéro (BSUID seul) refusé en v1, à rouvrir plus tard si des
   clients passent en nom d'utilisateur.
7. **Retour au client** : aucun. Un accusé automatique coûterait
   de l'argent (messages de service facturés au-delà de 1 000 par
   mois et par numéro depuis le 1/10/2026) et relève d'un autre
   lot.

## Sources (lues le 27/12/2026)

- Vérification GET, signature HMAC-SHA256, réponse `200`, renvois
  jusqu'à 7 jours :
  https://developers.facebook.com/documentation/business-messaging/whatsapp/webhooks/create-webhook-endpoint.md
- Payload jusqu'à 3 Mio, lots de 1000, renvois 7 jours, permission
  `whatsapp_business_messaging` :
  https://developers.facebook.com/documentation/business-messaging/whatsapp/webhooks/overview.md
- Structure des messages, `from`/`wa_id` absents si nom
  d'utilisateur, BSUID :
  https://developers.facebook.com/docs/whatsapp/cloud-api/webhooks/components
- Payload document, champ `url` progressif depuis le 12/11/2025 :
  https://developers.facebook.com/documentation/business-messaging/whatsapp/webhooks/reference/messages/document.md
- Payload image :
  https://developers.facebook.com/documentation/business-messaging/whatsapp/webhooks/reference/messages/image.md
- `GET /{media_id}`, URL valable 5 minutes, `media id` 7 jours,
  téléchargement avec token, 100 Mio :
  https://developers.facebook.com/docs/whatsapp/cloud-api/reference/media
- System User token et permissions :
  https://developers.facebook.com/documentation/business-messaging/whatsapp/access-tokens.md
- Version Graph API courante v27.0 (4/11/2026) :
  https://developers.facebook.com/docs/graph-api/changelog
