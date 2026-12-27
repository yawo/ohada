# Synchronisation Wave en lecture seule (#169)

État : implémentation interne testable, **aucun accès marchand réel**.
Pas de compte Wave, pas de secret, pas de transport live câblé dans le
binaire, pas d'interface, pas de planification, pas d'autres
opérateurs, pas de TG, pas de modification des packs pays. L'entrée
est `api_server::wave_sync::sync_wave` (un jour ou une plage bornée de
7 jours maximum, à la demande) ; la source est l'interface étroite
`StatementSource` (jour, curseur, mouvements normalisés), dont
`WaveHttpSource` reproduit le contrat documenté
`GET /v1/transactions?date=YYYY-MM-DD&after=cursor`
(docs.wave.com/balance-api, vérifié le 2026-12-27) :
`page_info{has_next_page,end_cursor}` et
`items[{timestamp,transaction_id,amount,fee,currency,balance?,
is_reversal?,counterparty_name/mobile,transaction_type?}]`, montants
en chaînes.

## Connexion et périmètre

- Connexion identifiée par tenant + compte financier ; le serveur
  vérifie propriété, type `MOBILE_MONEY`/`WAVE` et activité du compte.
- Pays lu depuis le tenant, jamais un défaut CI/SN : seuls CI et SN
  sont acceptés, TG est refusé. Pas de sous-comptes.
- Réutilisation du journal du compte et du rapprochement existant :
  aucun second moteur. La sync ne crée aucune écriture, ne rapproche
  rien (`MATCHED`/`POSTED` jamais automatiques), ne change aucun droit
  de validation. Au plus, les suggestions 1:1 existantes sont
  générées en fin de jour si le lot ne porte aucun candidat.

## Équation des montants

XOF en `i64` vérifié, aucun flottant ; un montant JSON numérique ou
décimal est rejeté.

- Le montant Wave est l'**effet portefeuille**, importé inchangé comme
  `statement_lines.amount_xof` (avec `balance_after_xof` si fourni).
- Composante frais signée : `-|fee|` hors extourne, `+|fee|` en
  extourne (frais rendus conservés).
- Principal : `montant - composante frais`, donc
  `principal + frais = effet portefeuille` — les frais ne sont jamais
  soustraits deux fois.
- Exemples documentés : crédit `99` frais `1` → principal `100`,
  frais `-1` ; son extourne `-99` frais `-1` → principal `-100`,
  frais `+1` ; débit `-101` frais `1` → principal `-100`, frais `-1` ;
  son extourne `121` frais `1` → principal `120`, frais `+1`.
- Les frais sont séparés une seule fois en ligne `is_fee = 1` liée par
  `fee_source_line_id`, si bien que la cible existante
  `montant - frais séparés` (suggestion 1:1, confirmation, allocations)
  égale le principal brut.
- Irréconciliable = page entière rejetée, rien importé, checkpoint
  inchangé : montant nul, principal nul ou de signe opposé, frais
  négatif hors extourne, devise ≠ XOF, identifiant/horodatage absent,
  chaîne de soldes rompue quand les soldes sont présents
  (`solde attendu + montant = solde rapporté`, y compris entre pages
  et à la reprise via `last_balance_xof`). Aucune correction silencieuse.

## Clé d'événement et limites

Clé d'événement : `transaction_id|MOVEMENT|REVERSAL|PRINCIPAL|FEE`,
unique par tenant+compte (provenance, migration 0029). Un paiement et
son extourne partagent le même `transaction_id` sans collision ;
l'extourne est un mouvement distinct, le mouvement importé n'est
jamais modifié. Références lignes : `WAVE:<id>:MOVEMENT|REVERSAL`
(+ `:FEE`), unicité `bank_ref` par compte préservée.

Limites assumées :

- **Deux extournes indiscernables** (même identifiant, donc même clé)
  ne peuvent pas être distinguées : si la seconde diffère (horodatage
  ou montant), elle devient candidat `INDISTINGUISHABLE_REVERSAL` et
  n'est pas importée ; identique, c'est un rejeu déjà présent.
- `value_date` = date opérateur demandée ; l'horodatage opérateur est
  conservé en provenance. Le fuseau de la date Wave reste à confirmer
  avant tout accès réel (voir ci-dessous).
- L'ordre des mouvements est supposé chronologique pour la chaîne de
  soldes ; à confirmer sur le contrat réel.
- Un candidat à vérifier n'a pas de mécanisme de résolution dans ce
  périmètre : le lot reste `TO_VERIFY` et hors lignes proposées
  jusqu'à arbitrage humain hors sync.

## Lots, reprise, concurrence

- Un lot par tenant+compte+jour (`statement_sync_batches`), document
  source interne déterministe (aucun PDF inventé), identifiants
  déterministes lignes/provenance/candidats.
- Checkpoint `cursor` avancé uniquement dans la transaction qui
  persiste la page dépassée, jamais avant. Reprise seulement si le lot
  est `IN_PROGRESS`/`ERROR`/`TO_VERIFY` avec curseur ; un jour terminé
  relu repart du début et la déduplication tranche. Curseur figé
  (vide, répété, déjà vu) : arrêt `FROZEN_CURSOR`, checkpoint sur la
  page fautive (relecture dédupliquée à la reprise). Borne de
  100 pages/jour/exécution, reprise au-delà.
- Rejeu même jour/page après interruption : aucun doublon. Deux
  lancements concurrents même compte : les gardes d'unicité
  (provenance, références, identifiants déterministes) tranchent, la
  page perdante est rejouée sur l'état persisté ; chaque événement est
  importé exactement une fois. Les compteurs du lot décrivent la
  dernière exécution (en concurrence, dernier écrivain) ; les lignes
  et la provenance, elles, sont exactes.
- Résumé par jour et totaux : `imported`, `already_present`,
  `to_verify` (comptés en événements, pas en lignes : un événement
  importé peut créer ligne principale + ligne de frais, ou les seuls
  frais), `error` (code seul), `resume_cursor`. En erreur, la plage
  s'arrête : pas de trou silencieux entre jours.
- Une page répétée par l'opérateur avec soldes rompt la chaîne de
  soldes et est signalée (`BALANCE_MISMATCH`) plutôt que dédupliquée
  en silence ; sans soldes, la déduplication par provenance tranche.

## Déduplication fichier/API

- Référence prouvée (même compte, `bank_ref` = identifiant brut ou
  `WAVE:<id>:<type>`, type principal/frais concordant) :
  - fichier en principal brut + frais séparés concordants → déjà
    présent, historique inchangé ;
  - fichier en effet portefeuille sans frais → seuls les frais sont
    importés et liés (si la ligne n'est ni proposée, ni rapprochée, ni
    ventilée ; sinon candidat) ;
  - fichier en effet portefeuille + frais fichier non liés → liaison
    seule des frais à la ligne source, aucun montant/statut modifié ;
  - montant discordant, références ambiguës, frais absents ou
    discordants → candidat à vérifier, rien importé, ligne déjà
    rapprochée jamais réécrite.
- Aucune référence fiable : une ligne fichier même compte, même date,
  montant compatible (portefeuille ou principal), sans provenance API,
  devient candidat `UNPROVEN_FILE_CANDIDATE` et l'événement n'est pas
  importé. Faux positifs possibles (autre opération même montant/date) :
  assumé, on ne fusionne jamais sur montant/date et le lot suspect
  reste hors des lignes proposées.
- Les relevés fichier historiques ne sont ni réécrits ni dotés d'une
  provenance inventée (aucun backfill en 0029).
- Après import des seuls frais liés à une ligne fichier, aucune
  suggestion n'est régénérée pour le document fichier : la ligne
  principale, dont la cible devient le principal brut, reste à
  rapprocher par les chemins existants (allocations, confirmation).
  Une suggestion fichier préexistante visant l'ancien montant bloque
  la séparation (candidat), elle n'est jamais remplacée en silence.

## Données personnelles

Nom et mobile de contrepartie sont abandonnés à l'analyse :
`counterparty` reste `NULL`, libellés génériques (« Wave mouvement »,
« Wave extourne », « Wave frais », type d'opération assaini si présent).
Aucune clé, aucun nom, aucun numéro dans les fixtures, les journaux,
les erreurs ou le résumé (codes seuls, jamais de corps de réponse).
Seuls les champs nécessaires sont conservés (provenance : compte,
source API, date et horodatage opérateur, identifiant d'opération,
mouvement/extourne, composante, montants portefeuille/frais/principal).

## Avant tout accès marchand réel (go/no-go)

À vérifier avec Wave et sur un compte de test, avant tout câblage :

1. Portée de la clé API : lecture seule réellement garantie ?
   Signature des requêtes ? Liste blanche d'IP ? Rotation/révocation ?
2. Sémantique exacte de `amount`/`fee`/`balance` sur crédit, débit,
   extourne de crédit et de débit (signes des frais, frais rendus
   partiels ou non), et ordre chronologique des `items`.
3. Fuseau horaire de `date` et de `timestamp` par pays (CI/SN), et
   comportement aux changements de jour.
4. Pagination réelle : stabilité du curseur, taille de page, rejeu
   d'une page, mouvements ajoutés en cours de lecture.
5. Sous-comptes Wave : hors périmètre actuel, à traiter explicitement
   si le compte marchand en utilise.
6. Rétention et minimisation : durée de conservation de la provenance,
   accès aux identifiants d'opération, politique de journaux.
7. Procédure d'arbitrage des candidats `TO_VERIFY` (qui, quel écran,
   quelle trace) avant d'en produire en production.
