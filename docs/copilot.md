# Copilot en lecture et cartes d'action HITL (#221, #222)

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

Deux appels au modèle au plus par question : le premier demande les
lectures (ou répond depuis le contexte de l'écran), le serveur les
exécute, le second rend la réponse. Contexte sérialisé ≤ 32 Ko,
50 lignes par lecteur, troncature toujours dite (`truncated: true`).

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
  question tronquée à 500 caractères). Jamais le contexte complet,
  jamais un jeton, jamais un secret.

## Ce qui part chez Gemini

Les extraits du dossier lus par les lecteurs (libellés, noms de
tiers, montants des états) partent chez Gemini, comme les pièces
aujourd'hui ; la résidence des données reste reportée (décision du
13/12). Le tiroir l'écrit en clair sous le champ de saisie. Le
fournisseur est celui de l'ingestion (`OHADA_AI_PROVIDER=vertex` en
préprod, sinon clients HTTP `GEMINI_API_KEY`), modèle Flash, prompt
système dans `prompts/copilot_system.md`.
