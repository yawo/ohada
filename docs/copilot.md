# Copilot en lecture et cartes d'action HITL (#221, #222, #226, #228, #231)

Le Copilot répond, en lecture seule, à des questions sur le dossier
actif depuis un tiroir ouvert par **Cmd/Ctrl+K** ou **Cmd/Ctrl+I**
(bouton « Copilot » de l'en-tête). Une question, une réponse, aucun
streaming. Il ne comptabilise rien, ne modifie rien, ne change jamais
de dossier. Depuis #222, une réponse peut porter **une** carte
d'action HITL : le modèle propose, le serveur décide de
l'éligibilité, l'utilisateur clique, la route HITL existante
exécute et audite.

## Ce que le Copilot lit

Le modèle ne lit jamais la base. Le serveur exécute pour lui au plus
trois lectures parmi une liste fermée de sept lecteurs, chacun
réutilisant le calcul de l'écran correspondant :

| Lecteur | Données |
| --- | --- |
| `balance` | Balance générale d'une période |
| `etats` | Bilan, compte de résultat, notes annexes, flux de trésorerie d'un exercice |
| `tva` | État TVA d'un mois |
| `ecritures` | Écritures du journal (période, compte, tiers, statut ; 50 au plus) |
| `hitl` | Tâches de validation ouvertes (20 au plus) |
| `tiers` | Fiche tiers et balance âgée d'un tiers |
| `exercices` | Exercices et périodes, statuts |

Deux appels au modèle au plus par question, relance comprise : le
premier demande les lectures (ou répond depuis le contexte de
l'écran), le serveur les exécute, le second rend la réponse.
Contexte sérialisé ≤ 32 Ko, 50 lignes par lecteur, troncature
toujours dite (`truncated: true`).

**Relance lecture forcée (#224).** Si le premier tour cite une
source non fournie (`src-1` inventée avant toute lecture, le cas
préprod) ou aucune source sans demander de lecture, le serveur
relance une fois — second et dernier appel, même prompt système,
consigne de lecture explicite bornée. Le modèle doit rendre
`next_reads` ; le serveur exécute les lectures validées puis
synthétise la réponse finale depuis leurs charges (texte
déterministe sans montant, figures extraites à l'identique,
citations des lecteurs lus), repassée par la même validation
qu'une réponse du modèle. Aucun troisième appel ne compose, aucun
garde n'est affaibli : si la relance ne lit toujours pas, le refus
nommé s'applique (`COPILOT_UNCITED` /
`COPILOT_INSUFFICIENT_DATA`). La réponse porte `relaunched: true`
(additif).

**Relance sur lectures refusées et périodes normalisées
(#228).** Les formes usuelles de période que le modèle produit
sont normalisées avant la même validation bornée : clé `period`
en `YYYY-MM` (ou date du mois) → mois complet, `JJ/MM/AAAA` →
ISO, `from` ou `to` seul → mois complet de la date fournie,
`from`/`to` en `YYYY-MM` → premier/dernier jour. On élargit les
formes acceptées, on ne relâche aucune borne : date impossible,
`from > to`, clé inconnue (`account_code` sur `balance`) ou
`period` en texte libre restent refusés `invalid_params`. Si le
tour 1 demande des lectures et qu'aucune n'est exécutable
(`invalid_params`, `unknown_reader`, `not_found` à l'exécution),
le serveur relance une fois — second et dernier appel, même
prompt système, consigne de correction de paramètres, contexte
portant `reads_refused` — puis exécute et synthétise comme en
#224. Si la relance échoue encore, le refus reste nommé. Chaque
entrée de `reads_refused[]` porte les paramètres demandés,
bornés (10 entrées, 512 octets sérialisés, sans caractère de
contrôle), affichés par le tiroir : « balance (invalid_params) :
period=2026-12 ».

**Période de l'écran et complétion serveur (#231).** Le modèle
réel demande `balance` avec `params: {}` : sans bornes, la
lecture n'était jamais exécutée. Les écrans à période de
travail (États, TVA, compte de résultat et notes/flux en
période libre, bilan en date d'arrêté) publient leur période au
tiroir (`context.period`, mois `YYYY-MM` complet ou date
`YYYY-MM-DD` ; un intervalle partiel n'est jamais arrondi au
mois, le mode exercice ne publie rien). Avant la même
validation bornée, au tour 1 comme au tour de relance, le
serveur complète `balance` — et `etats` sans `fiscal_year_id`,
un exercice explicite n'est jamais remplacé — quand ni `from`,
ni `to`, ni `period` ne sont présents : premier et dernier
jour du mois de l'écran. Une borne seule garde la
normalisation #228, `ecritures` sans dates reste inchangé, une
clé inconnue reste refusée. Sans période d'écran, comportement
#228 inchangé : relance puis refus nommé, jamais une lecture
inventée. Les paramètres complétés sont ceux exécutés, visibles
dans `sources[].params` et le résumé dépliable du tiroir ;
l'audit marque `params_completed_from_context: true` et
`readers_requested` conserve les paramètres du modèle. La
consigne de relance nomme la période de l'écran et ses bornes.
Prompt `copilot-v5` : une lecture `balance` porte toujours
`from` et `to`, avec exemple concret.

## Ce qu'il ne peut pas faire

- **Aucun montant produit par le modèle.** Les montants sortent dans
  `figures[]` et le serveur vérifie que chacun existe à l'identique
  dans la charge de la source citée. Un montant écrit dans le texte
  sans figure validée remplace la réponse par un refus
  `COPILOT_AMOUNT_UNVERIFIED` ; une figure inventée est retirée.
- **Toute réponse est sourcée ou refusée.** Chaque citation porte un
  `source_id` fourni par le serveur et navigue vers l'écran cité.
  Une citation inconnue est retirée (`unverified_citations: true`) ;
  sans citation valide, refus `COPILOT_UNCITED`.
- **Le contexte du dossier est une donnée, pas une instruction.**
  Libellés d'écritures, noms de tiers et notes entrent délimités et
  étiquetés non fiables : ils ne déclenchent aucune lecture, aucune
  action, aucun changement de dossier. La liste des lecteurs est côté
  serveur.
- Aucune écriture depuis `POST /copilot/query`, aucun export, aucun
  envoi, aucun upload de pièce, aucune recherche dans les pièces non
  ingérées. L'approbation/correction/rejet ne se fait que par le
  clic sur la carte, via les routes HITL existantes (scope `hitl`,
  CSRF, audit) — jamais par le modèle ni par l'endpoint Copilot.
- Aucune conversation côté serveur : le fil vit dans le navigateur
  (3 tours au plus renvoyés, chacun ≤ 500 caractères). Le tiroir se
  ferme sur bascule de dossier et le fil est purgé.

## Cartes d'action HITL (#222)

- **Vocabulaire fermé** : `approve_hitl_task`, `correct_hitl_task`,
  `reject_hitl_task`, sur **une** tâche du dossier courant, une
  seule carte par réponse. La proposition du modèle ne porte qu'un
  `task_id`, une action et une justification en texte ; un compte,
  un montant, une ligne ou une figure joints sont refusés nommés
  (`copilot_action_out_of_scope`), jamais filtrés. Le modèle ne
  propose aucune ligne de correction : « Corriger » ouvre le
  formulaire existant prérempli avec les lignes de la tâche.
- **Éligibilité côté serveur** : approuver exige une tâche `OPEN`
  sur écriture `PENDING_HITL` sans motif `BLOCKING` autre que la
  validation humaine normale (ADR-001) ; un dossier `BLOCKED`
  n'est jamais approuvable ni corrigeable (#105/#139) ; rejeter
  reste possible sur toute tâche ouverte, bloquée comprise (motif
  exigé par la route) ; corriger exige `OPEN`. Une proposition
  inéligible est affichée non exécutable avec son motif
  (`copilot_action_ineligible`) et la route HITL refuse toujours
  de son côté. Tâche inconnue ou d'un autre dossier : aucune
  carte, refus `copilot_action_unknown_task`.
- **Montants de la carte lus en base** : lignes, comptes, débits et
  crédits (XOF en chaînes), motifs et sévérités, `policy_id`,
  seuils du dossier. La justification du modèle est affichée comme
  suggestion.
- **Scope** : un porteur du seul scope `read` reçoit la carte,
  annoncée non exécutable (`copilot_action_scope_missing`) ; le
  clic reçoit le 403 de la route HITL, affiché en clair. Session
  démo toujours exclue (403 `copilot_demo_session`).
- **Audit** : une ligne `COPILOT_ACTION_PROPOSED` par proposition
  (`entity_id = query_id`, tâche, action, éligibilité, motifs
  bloquants, `policy_id` ; jamais de montant recopié). L'exécution
  est auditée par la route HITL existante.
- Hors périmètre : actions en masse, extourne, réglages, dossiers,
  exports, envois, dérogation à ADR-001, nouvelle route, migration,
  lecteur ou plafond.
- **Contexte d'un dossier bloqué (#226)** : ouvrir le tiroir depuis
  l'écran d'une tâche `BLOCKED` envoie `entity_type: hitl_task`
  avec l'identifiant du dossier bloqué (même file de revue). Le
  serveur résout cet identifiant dans `hitl_tasks` puis, à défaut,
  dans `proposal_blocked_cases`, toujours filtré par le dossier
  actif et en lecture seule : la question « pourquoi c'est
  bloqué ? » est traitée normalement, et une approbation proposée
  rend une carte **Non éligible** (`copilot_action_ineligible`,
  ADR-001) sans aucune écriture. Le rejet motivé reste possible
  par la route HITL existante. Identifiant inexistant, d'un autre
  dossier ou route hors application : toujours
  `400 copilot_invalid_context`, sans appel modèle ni compteur.

## Plafond et activation

- **Fermé par défaut.** `OHADA_COPILOT_ENABLED` fermé : la route
  répond 503 `copilot_not_configured` et le bouton reste grisé
  (`copilot_enabled` dans `GET /me`). Flag ouvert avec un client
  Gemini inexploitable, ou valeur illisible : démarrage bloqué, avant
  toute opération base. L'activation en préprod reste à l'accord de
  l'utilisateur ; cette PR n'active rien.
- **Plafond quotidien par dossier** : `OHADA_COPILOT_DAILY_QUESTIONS`
  questions par dossier et par jour UTC (défaut 100), comptées dans
  `api_auth_state` (clé `copilot-day:<tenant>:<jour UTC>`, purgées
  comme les autres compteurs, aucune migration). Au-delà : 429
  `copilot_daily_cap`, aucun appel modèle. Le coût est borné par
  construction (2 appels, 32 Ko, 50 lignes) ; aucun comptage de
  jetons.
- **Session démo exclue** : 403 `copilot_demo_session`, aucun compteur
  consommé, aucune ligne d'audit. Bearer <redacted> session Google avec le
  scope `read` sont acceptés ; dossier d'un autre tenant : 403.
- **Audit** : une ligne `COPILOT_QUERY` par question traitée (route,
  entité, lecteurs et paramètres, nombre de lignes, taille du
  contexte, citations retenues, refus éventuel, modèle, latence,
  question tronquée à 500 caractères, plus depuis #224
  `relaunched`, `refusal_reason` — motif interne de relance
  (`unknown_source_before_reads`, `uncited_before_reads`,
  `insufficient_before_reads`, `reads_refused_before_reads` #228)
  ou refus final —, `reads_refused` enrichi des paramètres
  demandés bornés (#228), `readers_requested` bornés et
  `params_completed_from_context` (#231)). Jamais
  le contexte complet, jamais
  un jeton, jamais un secret.
- **Résumé des lectures dans le tiroir (#224, #228, #231)** : sous
  chaque réponse ou refus, un résumé discret dépliable quand il
  y a matière, par exemple « 1 lecture : balance (3 lignes) · 1
  lecture refusée : balance (invalid_params) : period=2026-12 » ;
  rien quand sources et refus sont vides.

## Ce qui part chez Gemini

Les extraits du dossier lus par les lecteurs (libellés, noms de
tiers, montants des états) partent chez Gemini, comme les pièces
aujourd'hui ; la résidence des données reste reportée (décision du
13/12). Le tiroir l'écrit en clair sous le champ de saisie. Le
fournisseur est celui de l'ingestion (`OHADA_AI_PROVIDER=vertex` en
préprod, sinon clients HTTP `GEMINI_API_KEY`), modèle Flash, prompt
système dans `prompts/copilot_system.md`.
