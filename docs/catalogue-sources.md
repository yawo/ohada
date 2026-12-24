# Catalogue SYSCOHADA — sources et limites

Construit le 2026-12-12 par recherche web, à la demande de Yawo (« mets un
catalogue solide, ensuite valide, on va avancer comme ça »).

**Caveat explicite** : catalogue validé par recherche croisée pour avancer et
tester la chaîne d'imputation. **Non certifié par un expert-comptable.**
Les règles fiscales (`specs/tax_rules_ci.yaml`, `tax_rules_tg.yaml`) sont
inchangées et restent `verified: false` là où elles l'étaient.

## Fichier

- `syscohada_catalogue.json` — format exact attendu par le code
  (`specs/schemas/accounts.schema.json`, `JsonAccountCatalog::from_json`) :
  `$schema`, `schema_version: 1`, `verified: true`, `verification_note`,
  `accounts[]` avec `code`, `label`, `class`, `normal_balance`
  (DEBIT/CREDIT), `system: NORMAL`, `is_postable`, `source.url` par compte.
- **283 comptes** (195 imputables) : classe 1 = 29, 2 = 33, 3 = 19,
  4 = 43, 5 = 19, 6 = 65, 7 = 34, 8 = 34, 9 = 7.
- Comptes principaux 2-3 chiffres + sous-comptes 4 chiffres bien établis
  (401, 411, 421, 431, 4431, 4441/4449, 4451/4452/4453/4454, 521, 552, 571, 6019,
  6051/6052, 6317/6318, 6324, 7019…).
- Prêt pour `api-server --build-vertex-catalog syscohada_catalogue.json`
  (génération du snapshot embeddings = étape suivante, appels Vertex facturés).

## Méthode

- Deux passes de recherche indépendantes (classes 1-5, classes 6-9),
  chacune croisant au moins deux transcriptions publiées du plan
  SYSCOHADA révisé / AUDCIF 2017 ; entrée écartée si non vérifiable.
- `is_postable: false` = comptes de regroupement ayant des enfants
  imputables dans la liste (ou regroupements purs classe 9).
- `normal_balance` = sens usuel ; comptes mixtes tranchés par nature
  dominante (voir limites).

## Sources

- https://www.pfaccameroun.com/plan-comptable-ohada — liste complète
  SYSCOHADA révisé/AUDCIF (1 323 comptes, applicable 01/01/2018).
- https://plan-comptable-ohada.com/nouvelle-norme-2016/plan-comptable-syscohada-revise.pdf
  — liste complète révisée (1 330 comptes), source AUDCIF.
- https://madata.africa/fr/syscohada/plan-comptable — comptes 2 chiffres
  relevés du Journal officiel OHADA du 15/02/2017 (p. 216-269), fiches
  détaillées avec sens du solde (401/411/443/445/521/552/571…).
- https://madata.africa/fr/syscohada/compte-552-mobile-money — 6317.
- https://www.synkriaops.com/plan-comptable-ohada/ — liste révisée
  2/3 chiffres ; https://www.synkriaops.com/plan-comptable-ohada/classe-4-comptes-de-tiers/
  — classe 4 et TVA détaillées.
- https://bibliomamenafi.com/compta/generale/plan — plan révisé,
  313 comptes principaux, imputabilité.
- https://www.ohada.com/actualite/3626/formation-intensive-syscohada-douala-2017.html
  — suppression des charges immobilisées (20x) au 01/01/2018.
- https://fr.scribd.com/document/788659857/PLAN-DE-COMPTES-SYSCOHADA-REVISE
  — transcription AUDCIF (7019).

Aucune source officielle OHADA en texte intégral n'était accessible
directement ; appui sur des transcriptions citant le JO du 15/02/2017,
croisées entre elles.

## Validation exécutée

- JSON Schema du repo (`accounts.schema.json`) : OK (python jsonschema).
- Règles du parser Rust rejouées : codes uniques, pattern
  `^[1-9][0-9]{0,7}$`, `class` = premier chiffre, source présente : OK.
- **Vrai code** : test Rust temporaire contre `JsonAccountCatalog::from_json`
  du snapshot (fichier de test supprimé après) : parse OK,
  `is_verified() == true`, 280 comptes à la construction ;
  282 depuis l'ajout de 4453/4454 (voir ci-dessous). 1 passed.

## Ajout 4453/4454 (2026-12-23, #111)

- **4453** « TVA récupérable sur transport » et **4454** « TVA
  récupérable sur services extérieurs et autres charges » ajoutés
  comme comptes imputables (DEBIT), absents du catalogue initial.
- Source : confirmation écrite de l'expert-comptable togolais
  reçue le 2026-12-23, suite à l'échange du 2026-12-22, qui les
  déclare applicables SYSCOHADA (transport facturé séparément,
  charge 61 ; services extérieurs 62/63) et à créer au catalogue
  si absents. Source tracée par compte (`source.page`).
- Le reste du catalogue garde son caveat : recherche croisée,
  non certifié expert-comptable.

## Ajout 4478 (2026-12-24, #111)

- **4478** « Retenues AIRSI » ajouté comme compte imputable
  (CREDIT), absent du catalogue initial : le mapping AIRSI du
  pack `ci-2026-v2-1` le référence, et une ligne persistée doit
  exister au catalogue seedé (FK `journal_lines.account_code`).
- Source : confirmation écrite de Moussa Diago,
  expert-comptable, du 2026-12-24 (point 6) : 4471 à 4474 déjà
  affectés, 4478 autres impôts et contributions retenus à la
  source. Ajout explicite et tracé par compte (`source.page`),
  pas une modification silencieuse du plan commun ; aucun autre
  compte touché. Le pack CI 2.1.0 est le pack CI courant
  affecté aux nouveaux dossiers (reviewed, pas published).

## Limites et incertitudes connues

- **607/609/708/709 n'existent pas en SYSCOHADA** (plan français) :
  RRR = 6019 (crédit) / 7019 (débit). Ne pas créer ces codes.
- **20x charges immobilisées** : supprimé du révisé au 01/01/2018,
  volontairement absent.
- Désaccords sources tranchés à la majorité : 33 « Autres
  approvisionnements », 2441 « Matériel de bureau » (une fiche disait
  fournitures immobilisées), 6317 « monnaie électronique » vs
  « instruments monétaires électroniques », 86 libellé court Madata.
- Soldes mixtes, convention choisie : 104 DEBIT, 42/44/46/48 CREDIT,
  47/471/449 DEBIT, 444 CREDIT (4449 DEBIT séparé), 585 DEBIT (transit),
  603 DEBIT / 734-736 CREDIT (s'inversent selon variation — ne pas
  bloquer le sens en validation), classe 9 sans solde normal unique
  (convention de regroupement, tous non imputables).
- Couverture PME CI/TG, pas exhaustive : ~1 050 comptes du plan complet
  écartés (détail 4-5 chiffres sectoriel). Extension possible depuis les
  mêmes sources.
- Libellés normalisés en casse titre ; l'officiel est en majuscules
  pour les comptes à 3 chiffres.
