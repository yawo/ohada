# Dossier de validation fiscale — revue expert-comptable

## Objet

Ce document est le support unique de validation des règles fiscales du projet
**ohada** (application comptable SYSCOHADA, zone UEMOA, Côte d'Ivoire et Togo).
Il liste **toutes** les règles non vérifiées du dépôt, pour qu'un
expert-comptable (ou l'administration compétente) les confirme par écrit, une
par une.

- **Date du dossier :** 2026-12-10
- **Périmètre :** `specs/tax_rules_ci.yaml` (version 1), `specs/tax_rules_tg.yaml`
  (version 1), `CLAUDE.md` (sections 3 à 5) et, depuis #111, les mappings TVA
  des packs v2 `country-packs/ci/ci-2026-v2/` (2.0.0, relecture
  seule), `country-packs/ci/ci-2026-v2-1/` (2.1.0, `reviewed`,
  revue CI partielle du 2026-12-24, **pack CI courant**
  explicitement affecté aux nouveaux dossiers, pilote toujours
  au Togo ; `ci-2026-v1` et `ci-2026-v2` intacts en relecture
  seule par triplet exact) et
  `country-packs/tg/tg-2026-v2-1/` (pack courant TG des nouveaux
  traitements, version 2.1.0, statut `published` : sept mappings
  TVA confirmés le 2026-12-23 et six règles fiscales revues le
  2026-12-24, FEC documentaire seulement — pas une certification
  fiscale complète ; `tg-2026-v2`
  2.0.0 et `tg-2026-v1` 1.0.0 intacts en relecture seule par
  triplet exact).
- **Règle du projet :** **rien n'est codé en dur sans validation écrite.**
  Toute règle marquée `[À VÉRIFIER]` dans `CLAUDE.md` ou `verified: false`
  dans les fichiers YAML ne doit pas être implémentée en dur sans validation
  écrite d'un expert-comptable ou de l'administration (DGI CI, OTR Togo).

## Comptage — exhaustivité

Revue CI partielle pour le pack courant `ci-2026-v2-1`
(2.1.0, `reviewed`, jamais `published`) — réponse signée de
Moussa Diago, expert-comptable, reçue le 2026-12-24, citée par
point sans être reproduite (§ 2 et § 5.1) :

- Quatre règles `verified: true` : `CI_VAT_REDUCED_9` (point 1),
  `CI_FNE_VAT_DEDUCTION` (point 2),
  `CI_AIRSI_SERVICE_WITHHOLDING_2` (point 4),
  `CI_AIRSI_PUBLIC_SERVICE_WITHHOLDING_5` (point 5 confirmé,
  amendement du 2026-12-24) ; sept mappings TVA confirmés
  (point 7) et mapping AIRSI `4478` « Retenues AIRSI » ajouté
  vérifié (point 6 confirmé).
- Point 3 seul ouvert : trois taux réduits AIRSI restent
  `verified: false` uniquement faute de liste officielle des
  produits DGI. Quatrième écrit de Moussa Diago du 2026-12-24
  (cité sans être reproduit) : l'AIRSI ventes/importations à
  2 %, 1,5 % et 0,2 % ne se retient pas côté acheteur au régime
  réel sur ses achats de biens, quel que soit le statut du
  fournisseur ; sur une vente à un acheteur hors régime réel,
  c'est le vendeur au réel qui collecte. L'hypothèse d'écriture
  côté acheteur de #145 (`401` diminué au crédit du `4478`) est
  écartée. Branchement achats : taux imprimé par ligne
  (`airsi_rate_printed_pct` en v1, `airsi_rate_printed_bp` en v2
  normalisé, lu tel quel, jamais déduit d'une catégorie de
  produit) reconnu pour information, borné aux trois couples
  règle/taux et au triplet exact du pack 2.1.0 : proposition
  classique débit `60x`/`445x`, crédit `401` au TTC intégral,
  aucun calcul d'AIRSI, aucune ligne `4478`,
  `total_airsi_xof = "0"` (compatibilité API), note non
  bloquante dans le détail de la tâche HITL « taux réduit AIRSI
  visible : pas de retenue côté acheteur (validation expert
  24/12), la retenue AIRSI ventes est du côté du vendeur
  formel », proposition `PENDING_HITL` même à confiance
  maximale, aucun `POSTED` sans action humaine. Absent = achat
  normal sans note ; présent illisible en v2, taux non pris en
  charge ou pack hors reconnaissance (CI v1/v2 historiques, TG)
  = refus motivé `AIRSI_NOT_VALIDATED`, dossier bloqué, aucune
  écriture, jamais un saut silencieux. Une règle réduite non
  vérifiée réellement référencée sur une ligne comptable reste
  bloquante. Compte `4478` conservé au catalogue commun et au
  mapping vérifié (point 6), sans usage dans le flux achats.
  Futur module ventes, documenté sans implémentation : vendeur
  au réel → acheteur hors réel, assiette HT de la vente, débit
  `411` du montant total, crédit `701` du net et `4478` de
  l'AIRSI, selon le quatrième écrit Diago du 2026-12-24.
- Affectation explicite : CI courant = `ci-2026-v2-1`
  (2.1.0, `reviewed`, jamais `published`) pour les nouveaux
  dossiers et la création de tenant CI ; `ci-2026-v1` et
  `ci-2026-v2` intacts à l'octet, relecture seule par triplet
  exact (reprise/rejeu des dossiers antérieurs, aucun
  réestampillage, aucun backfill tenant/dossier).

Confirmé pour le pack courant TG `tg-2026-v2-1` (2.1.0, `published`) :

- Sept mappings TVA confirmés par écrit le 2026-12-23 (§ 5) et six
  règles fiscales revues le 2026-12-24 (§ 3 et § 5.2) :
  `TG_VAT_TURNOVER_THRESHOLD`, `TG_FEC_REQUIREMENTS` (documentaire
  seulement, calendrier FEC encore en attente — voir § 3.2),
  `TG_WITHHOLDING_ART99_3/5/20`, `TG_WITHHOLDING_ART98_NON_RESIDENT`
  (convention fiscale à vérifier au cas par cas).

Historique ou encore en attente (ne pas confondre avec le pack courant) :

- Règles `verified: false` dans `specs/tax_rules_ci.yaml` : **7**
- Règles `verified: false` dans `specs/tax_rules_tg.yaml` historique : **6**
  (les six règles TG correspondantes sont confirmées dans le pack
  courant ci-dessus ; le fichier historique reste inchangé)
- Total YAML historique : **13 règles**
- Mentions `[À VÉRIFIER]` dans `CLAUDE.md` : **10 occurrences**
  - 2 sont des mentions de principe (définition du statut au § 1 et rappel de
    la règle au § 6) : elles sont reprises dans l'en-tête ci-dessus, pas en
    checklist.
  - 8 sont des mentions de règles : 6 correspondent à des règles YAML déjà
    listées (table de couverture en fin de document) et 2 sont des règles
    propres à `CLAUDE.md`, listées comme items à part entière.
  - 1 mention de règle (`CLAUDE.md` § 4, AIRSI) couvre deux choses : le
    compte comptable de l'AIRSI (item propre, non présent dans les YAML) et
    les cas d'application côté achats (couverts par les règles YAML
    `CI_AIRSI_SERVICE_WITHHOLDING_2` et `CI_AIRSI_PUBLIC_SERVICE_WITHHOLDING_5`).
- **Total de la checklist : 16 items** — 13 règles YAML + 3 items propres à
  `CLAUDE.md` (`SYSCOHADA-COMPTES-PLAN`, `EXTRACTION-NIF-NCC`,
  `CI-AIRSI-COMPTE`).

## Mode d'emploi

Pour chaque item, l'expert indique s'il valide l'énoncé tel quel, le corrige,
ou le rejette. Une règle validée ne change rien dans ce document : après
validation, mettre à jour `verified: true` dans le YAML concerné et retirer
le marqueur `[À VÉRIFIER]` correspondant dans `CLAUDE.md` (dans une PR
séparée, hors du présent dossier).

Légende des champs :

- **Énoncé actuel :** ce que disent aujourd'hui les fichiers du dépôt
  (à confirmer, pas à prendre pour acquis).
- **Manque :** ce qui est précisément incertain ou absent.
- **Source attendue :** l'administration ou le document officiel à citer.

---

## 1. Règles transversales (SYSCOHADA / extraction)

### 1.1 Comptes SYSCOHADA

- [ ] **SYSCOHADA-COMPTES-PLAN** — Énoncé actuel : les numéros de comptes
  viennent du guide d'application SYSCOHADA, pas d'une relecture du texte de
  l'Acte uniforme (`CLAUDE.md` § 3, point 5).
  - Manque : la référence exacte du guide d'application (édition, pages) qui
    fonde chaque numéro de compte ; confirmation que la relecture de l'Acte
    uniforme n'est pas une source valable.
  - Source attendue : guide d'application SYSCOHADA ; expert-comptable.
  - Validé : [ ] — Date : ______ — Validateur : ______

### 1.2 Extraction NIF / NCC

- [ ] **EXTRACTION-NIF-NCC** — Énoncé actuel : l'agent d'extraction doit
  extraire le fournisseur, le NIF/NCC, la date, les lignes HT, la TVA, le
  TTC, la présence du QR Code FNE/FEC et le statut de l'attestation de
  régularité fiscale (`CLAUDE.md` § 5, point 2). Le sigle NCC est marqué
  `[À VÉRIFIER]`.
  - Manque : définition et format du NCC ; distinction NIF / NCC ; dans
    quels cas le NCC doit être extrait et vérifié.
  - Source attendue : DGI CI ; OTR Togo ; expert-comptable.
  - Validé : [ ] — Date : ______ — Validateur : ______

---

## 2. Côte d'Ivoire (CI — DGI)

### 2.1 TVA

- [x] **CI_VAT_REDUCED_9** (confirmé dans `ci-2026-v2-1` courant, point 1) — Énoncé actuel : TVA au taux réduit de 9 %,
  applicable uniquement à une liste de produits (ordonnance 2026-03 du
  7 janvier 2026, effectif le 17 janvier 2026). Exemples cités : lait,
  produits pétroliers, riz et viande de luxe, aliments pour bétail. Le taux
  est une donnée du produit/opération, pas un choix libre de l'IA
  (`specs/tax_rules_ci.yaml`, `verified: false` ; `CLAUDE.md` § 4).
  - Manque : la liste complète des produits éligibles au taux réduit ;
    confirmation de l'ordonnance 2026-03 et de sa date d'effet (17/01/2026) ;
    confirmation des exemples cités.
  - Source attendue : DGI CI (ordonnance 2026-03 et liste des produits).
  - Couvre aussi : mention `[À VÉRIFIER]` de `CLAUDE.md` § 4 (TVA réduite,
    « liste complète à charger depuis la source DGI »).
  - Validé : [ ] — Date : ______ — Validateur : ______

### 2.2 Facture Normalisée Électronique (FNE)

- [x] **CI_FNE_VAT_DEDUCTION** (confirmé dans `ci-2026-v2-1` courant, point 2) — Énoncé actuel : une facture d'achat soumise
  à TVA sans FNE ni RNE, dont le fournisseur n'est pas dans une catégorie
  dispensée, est mise en attente de validation humaine (`PENDING_HITL`) avec
  alerte fiscale ; pour un fournisseur dispensé, ne pas bloquer mais tracer
  la dispense (`specs/tax_rules_ci.yaml`, `verified: false` ;
  `CLAUDE.md` § 4).
  - Manque : la conséquence exacte de l'absence de FNE/RNE sur la déduction
    de TVA (perte totale, partielle, autre) ; confirmation de la liste des
    catégories dispensées.
  - Source attendue : DGI CI ; expert-comptable.
  - Couvre aussi : mention `[À VÉRIFIER]` de `CLAUDE.md` § 4 (FNE,
    « conséquence exacte sur la déduction de TVA »).
  - Validé : [ ] — Date : ______ — Validateur : ______

### 2.3 AIRSI

- [ ] **CI_AIRSI_REDUCED_2_5** — Énoncé actuel : AIRSI au taux réduit de
  2,5 % sur certains produits de grande consommation
  (`specs/tax_rules_ci.yaml`, `verified: false` ; `CLAUDE.md` § 4).
  - Manque : la liste des produits de grande consommation éligibles à ce
    taux réduit ; confirmation du taux.
  - Source attendue : DGI CI.
  - Validé : [ ] — Date : ______ — Validateur : ______

- [ ] **CI_AIRSI_REDUCED_1_5** — Énoncé actuel : AIRSI au taux réduit de
  1,5 % sur certains produits de grande consommation
  (`specs/tax_rules_ci.yaml`, `verified: false` ; `CLAUDE.md` § 4).
  - Manque : la liste des produits de grande consommation éligibles à ce
    taux réduit ; confirmation du taux.
  - Source attendue : DGI CI.
  - Validé : [ ] — Date : ______ — Validateur : ______

- [ ] **CI_AIRSI_REDUCED_0_2** — Énoncé actuel : AIRSI au taux réduit de
  0,2 % sur certains produits de grande consommation
  (`specs/tax_rules_ci.yaml`, `verified: false` ; `CLAUDE.md` § 4).
  - Manque : la liste des produits de grande consommation éligibles à ce
    taux réduit ; confirmation du taux.
  - Source attendue : DGI CI.
  - Validé : [ ] — Date : ______ — Validateur : ______

- [x] **CI_AIRSI_SERVICE_WITHHOLDING_2** (confirmé dans `ci-2026-v2-1` courant, point 4) — Énoncé actuel : retenue de 2 %
  sur les paiements faits par une entreprise au régime réel à un prestataire
  de services relevant de la taxe de l'entreprenant
  (`specs/tax_rules_ci.yaml`, `verified: false` ; `CLAUDE.md` § 4).
  - Manque : les cas d'application de l'AIRSI aux achats/prestations ;
    la base de calcul ; le compte comptable (voir aussi `CI-AIRSI-COMPTE`
    ci-dessous).
  - Source attendue : DGI CI ; expert-comptable.
  - Couvre aussi : partie « cas d'application côté achats » de la mention
    `[À VÉRIFIER]` de `CLAUDE.md` § 4 (AIRSI).
  - Validé : [ ] — Date : ______ — Validateur : ______

- [x] **CI_AIRSI_PUBLIC_SERVICE_WITHHOLDING_5** (confirmé, point 5, amendement du 2026-12-24) — Énoncé actuel : retenue
  de 5 % sur les sommes payées par l'État et les organismes publics à ces
  entreprises (`specs/tax_rules_ci.yaml`, `verified: false` ;
  `CLAUDE.md` § 4).
  - Manque : les cas d'application de l'AIRSI aux achats/prestations ;
    le périmètre exact (« État et organismes publics ») ; la base de calcul ;
    le compte comptable (voir aussi `CI-AIRSI-COMPTE` ci-dessous).
  - Source attendue : DGI CI ; expert-comptable.
  - Couvre aussi : partie « cas d'application côté achats » de la mention
    `[À VÉRIFIER]` de `CLAUDE.md` § 4 (AIRSI).
  - Validé : [ ] — Date : ______ — Validateur : ______

- [ ] **CI-AIRSI-COMPTE** — Énoncé actuel : aucun numéro de compte comptable
  de l'AIRSI n'est défini dans les fichiers YAML ; `CLAUDE.md` § 4 indique
  seulement « compte comptable de l'AIRSI et cas d'application côté achats
  `[À VÉRIFIER]` ».
  - Manque : le numéro de compte comptable de l'AIRSI (compte de retenue /
    impôt) ; confirmation qu'il s'agit bien d'un compte distinct des comptes
    de TVA.
  - Source attendue : guide d'application SYSCOHADA ; expert-comptable.
  - Couvre aussi : partie « compte comptable de l'AIRSI » de la mention
    `[À VÉRIFIER]` de `CLAUDE.md` § 4 (AIRSI).
  - Validé : [ ] — Date : ______ — Validateur : ______

### 2.4 Revue CI partielle du 2026-12-24 — pack `ci-2026-v2-1` courant

Réponse signée de Moussa Diago, expert-comptable, reçue le
2026-12-24, citée par point sans être reproduite. Le pack
`ci-2026-v2-1` (2.1.0) est `reviewed` pour cette revue partielle,
jamais `published` ; **affecté explicitement aux nouveaux
dossiers CI** (pilote toujours au Togo), `ci-2026-v1` et
`ci-2026-v2` intacts à l'octet en relecture seule, YAML
historiques inchangés.

- Point 1 — `CI_VAT_REDUCED_9` `verified: true` : 9 % depuis le
  17/01/2026, ordonnance n° 2026-03 du 07/01 et communiqué DGI du
  16/01/2026 ; périmètre restreint aux fibres de jute et de sisal,
  aliments du bétail et de basse-cour et leurs intrants de
  fabrication et emballages, intrants de fabrication des engrais
  et leurs conditionnements. Aucun seuil propre à l'ordonnance ;
  assujettissement CGI. Aucun sélecteur produits encodé.
- Point 2 — `CI_FNE_VAT_DEDUCTION` `verified: true` : hors
  dispenses de l'art. 145 LPF, absence de FNE/RNE = perte du droit
  à déduction ; la procédure d'exception ne le rétablit pas
  automatiquement pour la période. Fin du papier : 01/12/2025
  RNI/RSI, 11/12/2025 RME, 13/02/2026 TEE en B2B/B2G. Arrêté
  n° 0337 du 09/05/2025 et communiqués DGI des 18/12/2025 et
  27/01/2026. Aucun nouveau blocage FNE ni calendrier encodés :
  ces détails restent documentaires, le schéma ne sait pas les
  appliquer.
- Point 3 — **ouvert** : AIRSI ventes/importations, l'expert
  distingue 2 %, 1,5 % et 0,2 % (note DGI n° 042 et CGI) ; le
  pack historique dit 2,5 %, 1,5 % et 0,2 %. Écart corrigé dans
  le pack 2.1.0 : `CI_AIRSI_REDUCED_2` à 200
  points de base, distinct de la retenue de services de 2 %.
  Les trois taux réduits restent `verified: false` uniquement
  faute de liste officielle des produits DGI ; aucun changement
  historique. Quatrième écrit de Moussa Diago du 2026-12-24 :
  pas de retenue côté acheteur au régime réel sur ses achats de
  biens, quel que soit le statut du fournisseur ; vendeur au
  réel collecteur sur une vente à un acheteur hors régime réel.
  Hypothèse d'écriture côté acheteur écartée ; taux imprimé
  reconnu pour information dans le flux achats (note HITL non
  bloquante, aucun calcul, `401` au TTC intégral), borné au
  triplet exact 2.1.0. Futur module ventes documenté sans
  implémentation : vendeur au réel → acheteur hors réel,
  assiette HT de la vente, débit `411` du montant total, crédit
  `701` du net et `4478` de l'AIRSI.
- Point 4 — `CI_AIRSI_SERVICE_WITHHOLDING_2` `verified: true` :
  entreprise RNI/RSI qui paie un prestataire TEE, TCE ou
  microentreprise ; 2 % du montant brut mis en paiement,
  libératoire. Attestation individuelle, état annuel avant le
  30/04 ; reversement en général le 15 du mois suivant, avec
  variantes 10/15/20 selon le service. CGI art. 84 bis et 99 bis.
  Ni HT/TTC ni échéance universelle déduits de la lettre ; aucun
  calcul ni calendrier encodés.
- Point 5 — **confirmé** (second écrit de Moussa Diago du
  2026-12-24) : `CI_AIRSI_PUBLIC_SERVICE_WITHHOLDING_5`
  `verified: true` au 2026-12-24. Payeurs État/collectivités/
  établissements publics/personnes morales de droit public ;
  bénéficiaires hors régime réel TEE/TCE/RME/informel, exonération
  attestation régime DGI ; assiette brut mis en paiement hors
  taxes si TVA facturée ; pas de seuil ; exonérations AIRSI
  classiques coopératives agricoles/planteurs individuels/
  certaines eau/électricité/gaz/produits pétroliers hors
  huiles/graisses ; références loi 90-434 du 29/05/1990, CGI
  AIRSI, note DGI n° 042 ; reversement général le 15 du mois
  suivant, 10/15/20 selon le service.
- Point 6 — **confirmé** (troisième écrit de Moussa Diago du
  2026-12-24) : mapping `4478` « Retenues AIRSI » ajouté,
  `verified: true` au 2026-12-24 ; 4471-4474 affectés, 4478
  autres impôts/contributions retenus à la source, sous-compte
  fin futur rattaché.
- Point 7 — sept mappings TVA CI `verified: true`, chacun sourcé
  (§ 5.1) ; codes et rôles inchangés, libellés et périmètres du
  nouveau pack mis à jour, aucun changement du catalogue commun.

Toute règle non vérifiée référencée sur une ligne comptable
reste bloquante, taux réduits AIRSI compris ; aucun POSTED
avant décision humaine.

---

## 3. Togo (TG — OTR)

### 3.1 TVA

- [x] **TG_VAT_TURNOVER_THRESHOLD** — Énoncé actuel : assujettissement à
  la TVA par seuil de chiffre d'affaires — source secondaire : 100 000 000
  FCFA, sans seuil pour les professions libérales
  (`specs/tax_rules_tg.yaml` historique inchangé ; règle `verified: true` dans le pack courant `tg-2026-v2-1`, revue du 2026-12-24, voir § 5.2).
  - Confirmé (pack courant, § 5.2) : CA annuel strictement supérieur à
    100 000 000 FCFA depuis le 2025-01-01, professions libérales de
    plein droit, transition 2025-2027 pour les entreprises déjà
    assujetties au 2024-12-31 selon l'ancien régime (ancien seuil
    60 M FCFA), maintenues même si leur CA est désormais sous le
    nouveau seuil de 100 M FCFA ; sortie anticipée distincte de
    l'option volontaire de 5 ans (art. 176).
  - Reste en attente : rien sur le seuil ; transition, sortie
    anticipée et option sont documentées sans être modélisées par
    le schéma, aucun nouveau comparateur dans le moteur.
  - Sources : lettre du 2026-12-23, circulaire OTR n°001 du 14/01/2025.
  - Couvre aussi : mention `[À VÉRIFIER]` de `CLAUDE.md` § 4 (TVA TG,
    seuil de chiffre d'affaires).
  - Validé : [x] — Date : 2026-12-24 — Validateur : expert-comptable togolais (lettres citées § 5.2, non reproduites)

### 3.2 Facture Électronique Certifiée (FEC)

- [x] **TG_FEC_REQUIREMENTS** — Énoncé actuel : la FEC est introduite par
  la loi de finances 2026, mise en œuvre progressive. Elle doit porter un
  QR code, un numéro unique et une empreinte. En attendant, vérifier la
  présence d'une facture normalisée (art. 64 LPF)
  (`specs/tax_rules_tg.yaml` historique inchangé ; règle `verified: true` dans le pack courant `tg-2026-v2-1`, revue du 2026-12-24, voir § 5.2).
  - Confirmé documentairement (pack courant, § 5.2) : numéro unique,
    QR et empreinte quand le dispositif sera opérationnel ; aucun
    blocage pour absence de FEC, facture papier valide pendant la
    transition (LPF art. 64).
  - Reste en attente : calendrier officiel de mise en œuvre (aucun au
    2026-12-24, dispositif non opérationnel) et mentions exactes par
    catégorie.
  - Sources : lettre du 2026-12-24, LPF art. 62 (LF 2026
    n°2025-002), arrêté n°029/MFB/CAB/UPF du 19/02/2026.
  - Couvre aussi : mention `[À VÉRIFIER]` de `CLAUDE.md` § 4 (FEC,
    « mentions obligatoires et calendrier par catégorie »).
  - Validé : [x] — Date : 2026-12-24 — Validateur : expert-comptable togolais (lettres citées § 5.2, non reproduites)

### 3.3 Retenues à la source — prestataires résidents (art. 99 LPF)

- [x] **TG-WITHHOLDING-COMPTE-447** — Décision produit (#192), source :
  confirmation écrite de l'expert-comptable togolais : les retenues
  art. 99 (résidents) et art. 98 (non-résidents) sont comptabilisées
  au **crédit du compte collectif `447`** « État, impôts retenus à la
  source » (imputable, CREDIT au catalogue), subdivision selon le plan
  de comptes du cabinet. Ni `4478` (réservé aux retenues AIRSI CI,
  § 2.3) ni nouveau sous-compte `447x` créé par le produit ; la nature
  (art. 98/99) est distinguée par le rôle et la règle, pas par le
  compte. Mappings `TG_WITHHOLDING_ART99_RESIDENT` (« Retenues art. 99
  LPF, prestataires résidents ») et `TG_WITHHOLDING_ART98_NON_RESIDENT`
  (« Retenues art. 98 LPF, non-résidents »), `verified: true`, portés
  par le pack `tg-2026-v2-2` (2.2.0, publié, affecté aux nouveaux
  traitements TG) : copie de `tg-2026-v2-1` (2.1.0) augmentée de ces
  deux mappings, `tg-2026-v2-1` intact et résoluble par triplet exact
  en relecture seule — aucun dossier existant n'est réinterprété et
  l'ancien triplet ne résout jamais vers le pack muté. Le moteur ne
  code jamais `447` en dur : il résout le rôle dans les données du
  pack. Assiette : brut HT des lignes de prestations ; contrepartie
  fournisseur `401` au net (TTC − retenue), équilibre exact ;
  proposition toujours `PENDING_HITL` (ADR-001), marquage
  « assujetti » et résidence saisis par le cabinet sur le tiers,
  jamais déduits par l'IA ; inconnu = aucune retenue, motif explicite.
  - Validé : [x] — Validateur : expert-comptable togolais
    (confirmation écrite citée, non reproduite)

- [x] **TG_WITHHOLDING_ART99_3** — Énoncé actuel : retenue de 3 % pour un
  prestataire résident avec attestation de régularité fiscale en cours de
  validité (art. 99 LPF). Versement au plus tard le 15 du mois suivant,
  avec attestation de retenue remise au prestataire
  (`specs/tax_rules_tg.yaml` historique inchangé ; règle `verified: true` dans le pack courant `tg-2026-v2-1`, revue du 2026-12-24, voir § 5.2).
  - Confirmé (pack courant, § 5.2) : taux et condition, assiette brute
    HT, attestation valable 3 mois calendaires (LPF art. 10),
    reversement au plus tard le 15 du mois suivant, attestation
    individuelle de retenue.
  - Reste en attente : rien sur la règle ; échéance et validité
    d'attestation documentées sans être modélisées par le schéma.
  - Couvre aussi : mention `[À VÉRIFIER]` de `CLAUDE.md` § 4 (art. 99,
    « base de calcul : honoraires hors taxe ») — partagée avec les deux
    règles art. 99 suivantes.
  - Validé : [x] — Date : 2026-12-24 — Validateur : expert-comptable togolais (lettres citées § 5.2, non reproduites)

- [x] **TG_WITHHOLDING_ART99_5** — Énoncé actuel : retenue de 5 % pour un
  prestataire résident avec NIF seulement, sans attestation valable
  (art. 99 LPF) (`specs/tax_rules_tg.yaml` historique inchangé ;
  règle `verified: true` dans le pack courant `tg-2026-v2-1`,
  revue du 2026-12-24, voir § 5.2).
  - Confirmé (pack courant, § 5.2) : taux et condition, assiette brute
    HT, reversement au plus tard le 15 du mois suivant, attestation
    individuelle de retenue.
  - Reste en attente : rien sur la règle ; échéance documentée sans
    être modélisée par le schéma.
  - Couvre aussi : mention `[À VÉRIFIER]` de `CLAUDE.md` § 4 (art. 99,
    base de calcul) — partagée avec les deux autres règles art. 99.
  - Validé : [x] — Date : 2026-12-24 — Validateur : expert-comptable togolais (lettres citées § 5.2, non reproduites)

- [x] **TG_WITHHOLDING_ART99_20** — Énoncé actuel : retenue de 20 % pour un
  prestataire résident sans attestation valable ni NIF (art. 99 LPF),
  avec annexe nominative obligatoire au versement
  (`specs/tax_rules_tg.yaml` historique inchangé ; règle `verified: true` dans le pack courant `tg-2026-v2-1`, revue du 2026-12-24, voir § 5.2).
  - Confirmé (pack courant, § 5.2) : taux et condition, assiette brute
    HT, annexe nominative Dimana, reversement au plus tard le 15 du
    mois suivant, attestation individuelle de retenue.
  - Reste en attente : rien sur la règle ; annexe et échéance
    documentées sans être modélisées par le schéma.
  - Couvre aussi : mention `[À VÉRIFIER]` de `CLAUDE.md` § 4 (art. 99,
    base de calcul) — partagée avec les deux autres règles art. 99.
  - Validé : [x] — Date : 2026-12-24 — Validateur : expert-comptable togolais (lettres citées § 5.2, non reproduites)

### 3.4 Retenues à la source — prestataires non résidents (art. 98 LPF)

- [x] **TG_WITHHOLDING_ART98_NON_RESIDENT** — Énoncé actuel : retenue de
  20 % pour un prestataire non résident, sous réserve des conventions
  fiscales, versée dans le mois qui suit le paiement (art. 98 LPF)
  (`specs/tax_rules_tg.yaml` historique inchangé ; règle `verified: true` dans le pack courant `tg-2026-v2-1`, revue du 2026-12-24, voir § 5.2).
  - Confirmé (pack courant, § 5.2) : 20 % brut HT, champ de l'art. 98
    LPF, versement dans le mois suivant.
  - Reste en attente : convention fiscale applicable à vérifier au
    cas par cas, jamais présumée.
  - Validé : [x] — Date : 2026-12-24 — Validateur : expert-comptable togolais (lettres citées § 5.2, non reproduites)

---

## 4. Table de couverture des mentions `[À VÉRIFIER]` de `CLAUDE.md`

| Mention (`CLAUDE.md`) | Couverte par |
|---|---|
| § 1 — définition du statut des règles | En-tête du présent document (règle du projet) |
| § 3, point 5 — provenance des numéros de comptes | `SYSCOHADA-COMPTES-PLAN` (§ 1.1) |
| § 4 CI — liste complète TVA réduite 9 % (DGI) | `CI_VAT_REDUCED_9` (§ 2.1) |
| § 4 CI — conséquence exacte absence FNE/RNE sur déduction TVA | `CI_FNE_VAT_DEDUCTION` (§ 2.2) |
| § 4 CI — compte comptable de l'AIRSI et cas d'application côté achats | `CI-AIRSI-COMPTE` (§ 2.3) et `CI_AIRSI_SERVICE_WITHHOLDING_2` / `CI_AIRSI_PUBLIC_SERVICE_WITHHOLDING_5` (§ 2.3) |
| § 4 TG — seuil TVA 100 000 000 FCFA, professions libérales | `TG_VAT_TURNOVER_THRESHOLD` (§ 3.1) |
| § 4 TG — mentions obligatoires et calendrier FEC | `TG_FEC_REQUIREMENTS` (§ 3.2) |
| § 4 TG — base de calcul art. 99 (honoraires HT) | `TG_WITHHOLDING_ART99_3`, `TG_WITHHOLDING_ART99_5`, `TG_WITHHOLDING_ART99_20` (§ 3.3) |
| § 5, point 2 — NIF/NCC à extraire | `EXTRACTION-NIF-NCC` (§ 1.2) |
| § 6 — ne coder aucune règle `[À VÉRIFIER]` sans validation écrite | En-tête du présent document (règle du projet) |

Soit 10 occurrences couvertes : 8 mentions de règles (dont 6 rattachées à des
règles YAML) et 2 mentions de principe reprises dans l'en-tête.

---

## 5. Mappings TVA SYSCOHADA (#111) — TG confirmé par écrit, pack courant published

Mappings en **données de pack** (`vat_account_mappings.yaml` des packs
v2 CI/TG), jamais en dur dans le code, aucun taux supposé.
**Togo :** confirmation écrite de l'expert-comptable togolais reçue
le **2026-12-23**, suite à l'échange du 2026-12-22 ; les **7
mappings TG** (4431/4441/4449/4451/4452/4453/4454) sont
`verified: true` avec cette référence, `expert_validation` tracée
au manifeste du pack. Le pack `tg-2026-v2` (2.0.0) est passé
**reviewed** pour ces sept mappings, puis `tg-2026-v2-1` (2.1.0,
revue du **2026-12-24**, § 5.2) marque aussi les six règles
fiscales restantes `verified: true` ; le résolveur affecte
explicitement `tg-2026-v2-1` aux **nouveaux traitements TG**,
sans tri « latest » ni repli silencieux. Ce n'est **pas** une
certification fiscale complète : `published` décrit le statut
du pack (sept mappings validés le 2026-12-23 et six règles
revues le 2026-12-24, validations citées sans reproduire les
lettres), la FEC n'est validée que sur le plan documentaire,
sans calendrier officiel ni blocage en son absence, et rien de
nouveau n'est encodé (détails non modélisés § 5.2).
`tg-2026-v2` et `tg-2026-v1` restent intacts à l'octet et
résolubles par triplet exact pour la relecture, la reprise et le
rejeu des dossiers existants, hors des affectations courantes ;
sans triplet, règles historiques figées ; triplet partiel ou
divergent jamais complété ni reporté sur le pack courant. Validation humaine inchangée :
aucun POSTED avant décision humaine.
**Côte d'Ivoire :** les sept mappings sont `verified: true` dans
le pack courant `ci-2026-v2-1` (2.1.0, `reviewed`, point 7
de la revue partielle du 2026-12-24, § 2.4/§ 5.1), toujours
`verified: false` dans `ci-2026-v2` en relecture seule ; au niveau du livre de mappings, un mapping non vérifié
refuse l'usage automatique (`VatAccountMappingBook::automatic_use`)
et le routage part en revue humaine avec son motif bloquant
(`route_automatic`) ; **aucune déclaration, même brouillon, ne
s'appuie sur un mapping non validé**. Le pack brouillon CI v2
n'est **pas branché sur le flux courant** ; le binaire de
production charge les packs embarqués (courants
ci-2026-v2-1 / tg-2026-v2-1 / sn-2026-v1-2, relecture
ci-2026-v1, ci-2026-v2, tg-2026-v2, tg-2026-v1, sn-2026-v1 et
sn-2026-v1-1) sans injection.
Preuves, et seulement ce qui suit. Le test d'intégration
`crates/core-accounting/tests/draft_pack_unverified_vat_mapping.rs`
injecte un pack brouillon construit dans le test et démontre le
blocage des mappings non vérifiés (cas CI) jusqu'au détail réel de
la tâche de revue. Le test
`tg_v2_supplier_invoice_full_path_zero_posting_before_human_approval`
(`crates/api-server/src/lib.rs`) fait passer des factures
**fournisseur** fictives (transport 611 -> 4453, services 622 ->
4454) par le parcours normal complet **sans injection** — pack
courant réel chargé par le résolveur embarqué : upload,
triage/extraction par providers factices locaux (aucun appel
externe), suggestion du compte, proposition, `PENDING_HITL` avec
compteurs POSTED et totaux inchangés avant décision humaine
(zéro comptabilisation), au-dessous (TTC 118 000) comme
au-dessus (TTC 1 180 000) du seuil montant du tenant
(1 000 000), puis `POSTED` équilibré exactement après
approbation humaine. Le test
`tg_v1_inflight_resume_and_blocked_replay_keep_origin_pack`
prouve reprise et rejeu BLOCKED d'un dossier tamponné
tg-2026-v1 en ventilation/provenance v1 (4452), jamais recalculés
par le pack courant. La provenance réelle du pack
(`pack_id`/`pack_version`/`content_hash` du manifeste courant) est
vérifiée sur l'extraction, la proposition HITL et le contexte
fiscal de l'écriture. Aucun écran HITL n'est démontré.
**Ventilation par nature (#111) : le routeur d'ingestion résout
le compte de TVA récupérable via les rôles du pack résolu** —
immobilisations (classe 2), transport facturé séparément
(charges 61), services extérieurs et autres charges (62/63),
autres achats sinon ; compte et libellé viennent des données du
pack, aucun taux ni montant en dur. La facture transport du test
produit donc 4453. Sans livre de mappings (ci-2026-v1 et
tg-2026-v1 en relecture, affichage historique figé), le
comportement antérieur est inchangé (4451 classe 2, 4452 sinon) ;
la validation humaine comme les blocages existants sont
conservés.
Le contrôle de date du pack ne s'applique qu'aux écritures qui
s'appuient sur lui (référence fiscale explicite, ou ligne TVA avec
mapping applicable à la date d'écriture) : le test sans injection
`manual_vat_entry_before_pack_period_without_tax_reference_posts`
démontre qu'une écriture manuelle TVA valide sans référence fiscale
ni mapping applicable, datée du 31/12/2025 — avant la période
d'effet du pack courant 2026 — passe `POSTED` au lieu d'être rejetée
pour la seule date du pack.

Recoupement catalogue (`specs/syscohada_accounts.json`, construit par
recherche croisée, **non certifié expert-comptable** — voir
`docs/catalogue-sources.md` ; 4453/4454 ajoutés sur confirmation
écrite de l'expert, source tracée par compte) :

| Rôle | Compte | Libellé catalogue | Au catalogue |
|---|---|---|---|
| TVA due (régularisation) | 4441 | État, TVA due (imputable, CREDIT) | oui |
| Crédit de TVA à reporter | 4449 | État, crédit de TVA à reporter (imputable, DEBIT) | oui |
| TVA récupérable sur immobilisations | 4451 | TVA récupérable sur immobilisations (imputable, DEBIT) | oui |
| TVA récupérable sur achats | 4452 | TVA récupérable sur achats (imputable, DEBIT) | oui |
| TVA récupérable sur transport | 4453 | TVA récupérable sur transport (imputable, DEBIT) | oui, ajouté 2026-12-23 |
| TVA récupérable sur services extérieurs | 4454 | TVA récupérable sur services extérieurs et autres charges (imputable, DEBIT) | oui, ajouté 2026-12-23 |
| TVA collectée/facturée | 4431 | TVA facturée sur ventes (imputable, CREDIT) | oui |

4455/4456 ne sont pas les comptes de régularisation : ne pas les
utiliser pour la TVA due ou le crédit à reporter. Distinction
stricte 4451/4452/4453/4454 selon la nature de la dépense
(immobilisations / achats classe 60 / transport charge 61 /
services extérieurs 62-63).

### 5.1 Côte d'Ivoire — revue partielle du 2026-12-24, pack courant

- [x] **Mappings TVA CI** (point 7) — confirmés par la réponse
  signée de Moussa Diago, expert-comptable, reçue le 2026-12-24
  (citée sans être reproduite) ; `verified: true` dans
  `country-packs/ci/ci-2026-v2-1/vat_account_mappings.yaml`,
  chacun sourcé, codes et rôles inchangés, aucun changement du
  catalogue commun : `4431` ventes de biens, `4441` solde TVA à
  payer, `4449` crédit à imputer en priorité sur les déclarations
  suivantes (remboursement au cas par cas selon la DGI), `4451`
  immobilisations, `4452` marchandises/matières/fournitures,
  `4453` transport facturé séparément, `4454` services extérieurs
  et autres charges.
- Version **courante affectée** : `ci-2026-v2-1` (2.1.0) est
  `reviewed`, jamais `published` (trois taux réduits AIRSI encore
  `verified: false`) ; affectation explicite aux nouveaux
  dossiers CI, pilote toujours au Togo, `ci-2026-v1` et
  `ci-2026-v2` en relecture seule.
- Point 3 seul ouvert (§ 2.4) : liste officielle DGI des
  produits aux taux réduits AIRSI ventes/importations (taux
  confirmés, liste produits non publiée) ; quatrième écrit du
  2026-12-24 : pas de retenue côté acheteur, reconnaissance du
  taux imprimé pour information dans le flux achats avec note
  HITL non bloquante, futur module ventes documenté sans
  implémentation. Points 5
  et 6 confirmés le 2026-12-24 : retenue
  publique 5 % `verified: true` (second écrit du 2026-12-24,
  § 2.4), mapping `4478` « Retenues AIRSI » ajouté vérifié
  (troisième écrit du 2026-12-24). Récapitulatif : 4 règles et
  8 mappings vérifiés, seul ouvert la liste officielle DGI des
  produits aux taux réduits AIRSI (champ catégorie produit plus
  tard, pas dans cette PR).
- Détails documentaires que le schéma ne sait pas appliquer,
  documentés sans encodage : aucun nouveau blocage FNE, aucun
  sélecteur produits pour le taux réduit de 9 %, aucun calendrier
  (fin du papier FNE, état annuel AIRSI, reversements 10/15/20)
  ni calcul nouveau.
  - Validé partiellement : [x] — Date : 2026-12-24 — Validateur :
    Moussa Diago, expert-comptable (réponse signée citée par point)

### 5.2 Togo (OTR, expert local TG) — confirmation écrite reçue

- [x] **Mappings TVA TG** (4431/4441/4449/4451/4452/4453/4454) —
  confirmés par écrit le **2026-12-23** par l'expert-comptable
  togolais, suite à l'échange du 2026-12-22 ; `verified: true`
  dans `vat_account_mappings.yaml` des packs `tg-2026-v2` puis
  `tg-2026-v2-1` (inchangé à l'octet),
  `expert_validation` tracée au manifeste. 4453 (transport,
  charge 61) et 4454 (services extérieurs et autres charges,
  62/63) explicitement applicables SYSCOHADA, ajoutés au
  catalogue.
- Réserves et conditions rappelées par l'expert dans la
  confirmation écrite, tracées ici sans marquer les règles
  correspondantes `verified` au-delà de ce que la confirmation
  couvre :
  - **Taux** unique 18 % (CGI art. 195), pas de taux réduit
    standard — déjà la règle vérifiée `TG_VAT_STANDARD` du pack.
  - **Seuil d'assujettissement** depuis le 2025-01-01 : obligatoire
    pour un CA annuel **strictement supérieur** à 100 000 000 FCFA
    (lettre du 2026-12-23 + circulaire OTR n°001 du 14/01/2025) ;
    professions libérales assujetties de plein droit ; entreprises
    déjà assujetties au 2024-12-31 sur l'ancien seuil de 60 M FCFA
    maintenues pendant la transition 2025-2027 même sous 100 M ;
    sortie anticipée distincte de l'option volontaire de 5 ans
    (art. 176). `TG_VAT_TURNOVER_THRESHOLD` est `verified: true`
    dans `tg-2026-v2-1` (revue du 2026-12-24) ; aucun nouveau
    comparateur n'est encodé dans le moteur, transition, sortie
    anticipée et option restent documentées sans être modélisées
    par le schéma.
  - **Liquidation** à chaque échéance : solde 443 (collectée)
    contre 445 (déductible) ; positif → crédit 4441 (TVA due),
    négatif → débit 4449 (crédit à reporter).
  - **Vigilance** : distinction stricte 4451/4452/4453/4454 ;
    factures normalisées obligatoires même sous le seuil ;
    certaines professions (libérales, commissionnaires de
    transport aérien/maritime…) assujetties de plein droit quel
    que soit le CA.
- [x] **Six règles TG revues le 2026-12-24** — `verified: true`
  dans `country-packs/tg/tg-2026-v2-1/tax_rules.yaml`, source et
  périmètre précis par règle dans `verification_note`/`scope`,
  lettres citées sans être reproduites. Aucun taux, montant,
  logique de calcul ni règle HITL ne change ; aucun nouveau champ
  YAML. Détails que le schéma ne modélise pas, documentés ici :
  - `TG_FEC_REQUIREMENTS` : numéro unique, QR et empreinte quand
    le dispositif sera opérationnel ; **validation documentaire
    seulement** — non opérationnel au 2026-12-24, pas de
    calendrier officiel, facture papier valide pendant la
    transition (LPF art. 64) ; **aucun blocage ni motif HITL pour
    absence de FEC**. Sources : lettre du 2026-12-24, LPF art. 62
    (LF 2026 n°2025-002), arrêté n°029/MFB/CAB/UPF du 19/02/2026.
  - Retenues art. 99 : 3 % résident avec attestation valable
    (3 mois calendaires, LPF art. 10), 5 % résident avec NIF sans
    attestation valable, 20 % résident sans NIF ni attestation
    avec annexe nominative Dimana ; assiette brute HT,
    reversement au plus tard le 15 du mois suivant, attestation
    individuelle de retenue. Échéances, annexe et validité
    d'attestation ne sont pas modélisées par le schéma.
  - `TG_WITHHOLDING_ART98_NON_RESIDENT` : 20 % brut HT, champ de
    l'art. 98 LPF, versement dans le mois suivant ; convention
    fiscale applicable à vérifier au cas par cas, jamais présumée.
  - Confirmé par écrit : [x] — Date : 2026-12-24 — Validateur :
    expert-comptable togolais

### 5.3 Arrondis et équilibre

- Montants en **entiers XOF** (arithmétique vérifiée, pas de flottant) ;
  TVA calculée par ligne depuis les règles versionnées du pack.
- La **tolérance de 5 XOF** est uniquement un contrôle d'extraction
  OCR sur les totaux imprimés (`HT + TVA = TTC`) : elle ne tolère
  jamais un déséquilibre d'écriture ni une dérive de déclaration.
- Toute écriture est **exactement équilibrée** (débit = crédit) :
  un écart de **1 XOF** bloque l'écriture.

---

## 6. Après validation

1. Pour chaque item validé : mettre `verified: true` dans le fichier YAML
   concerné, avec la source officielle citée, et retirer le marqueur
   `[À VÉRIFIER]` correspondant dans `CLAUDE.md`.
2. Pour chaque item corrigé ou rejeté : corriger l'énoncé dans le YAML /
   `CLAUDE.md` avant de le marquer vérifié.
3. Aucune règle de ce dossier n'est à coder en dur tant qu'elle n'a pas été
   validée par écrit.

## 7. Sénégal (#112) — brouillon hors production

Pack `country-packs/sn/sn-2026-v1/` en `draft`, `expert_validation`
vide, toutes règles/mappings `verified: false`. Pilote = Togo,
aucune valeur togolaise transposée. Hypothèses sourcées CGI SN
(loi n°2012-31, édition DGID 2025, LF 2025 n°2025-02 ;
https://www.dgid.sn/ressources, https://www.dgid.sn/loi-reglement),
à confirmer par écrit par un expert-comptable sénégalais, même
processus qu'au Togo :

- TVA 18 % normal, 10 % hébergement touristique agréé (art. 369).
- Pas de seuil TVA général (art. 354) ; CGU personnes physiques
  CA TTC ≤ 50M FCFA remplaçant la TVA (art. 134-135), réel
  simplifié/normal au-delà (art. 126/130), libérales au réel
  (art. 136). Aucun comparateur encodé.
- Échéance TVA hypothèse 15 du mois suivant (art. 363), SENTAX
  selon centre — calendrier exact à confirmer.
- Retenues hypothèses : 5 % prestations tiers ≥ 25 000 FCFA
  (art. 200), 5 % loyers sauf < 150 000 FCFA/mois/local (art. 201),
  reversement 15 du mois suivant.
- Facturation électronique art. 447 (LF 2025) : principe posé,
  modalités/calendrier par arrêté non publié au 2026-12-24 selon
  sources consultées ; aucun blocage encodé pour absence.
- Comptes TVA SYSCOHADA 4431/4441/4449/4451-4454 en hypothèse de
  structure seulement, ventilation/déduction SN à confirmer.

Gate : flag `OHADA_SN_ENABLED` fermé par défaut ; même ouvert, le
pack draft non publié refuse la création de tenant SN par le vrai
parcours, sans repli CI/TG. Tenant SN de test uniquement via
fixture/résolveur isolé. Activation seulement après revue écrite
experte, pack publié et affectation explicite.

### 7.1 Revue 1.1.0 — `sn-2026-v1-1` reviewed, non activé

Le draft historique ci-dessus (`sn-2026-v1`, 1.0.0) reste intact
à l'octet et sert de base de non-régression (#144). Nouveau pack
`country-packs/sn/sn-2026-v1-1/` (`pack_version: 1.1.0`,
`status: reviewed`), non affecté et non embarqué, jamais
`published` : le point 7 reste ouvert. Source : réponse écrite
de Moussa Diago, expert-comptable, reçue le 2026-12-24, citée
par point sans être reproduite ; date de revue, pas date
d'effet. Pilote = Togo, pack CI courant = `ci-2026-v2-1`,
`OHADA_SN_ENABLED` fermé, aucun tenant SN réel même flag ouvert,
aucun repli CI/TG.

Vérifiés (`verified: true`, aucun nouveau calcul) :

- 5 règles : TVA 18 % réel simplifié/normal (point 1, CGI
  art. 369 ; déclaration/paiement en principe le 15 du mois
  suivant art. 363, mensuel en général, trimestriel possible
  selon le centre ; SENTAX obligatoire DGE depuis le
  01/09/2026, extension progressive CME/CPR sans même date, fin
  du papier pour les centres concernés) ; 10 % hébergement
  touristique agréé seulement (point 2, art. 369 al. 2) ;
  plafond CGU 50 M FCFA TTC inclus personnes physiques
  éligibles, pas de franchise générale personnes morales,
  réel simplifié > 50 M à 100 M inclus, réel normal > 100 M,
  libérales BNC au réel tout CA, exception réel normal sans
  seuil marchands de biens/lotisseurs/gestion d'immeubles
  (point 3, art. 354, 134-135, 130, 126, 136 et 156 et s. ;
  plafond 50 M conservé, aucun comparateur) ; retenue tiers
  5 % brut HT dès 25 000 FCFA/facture inclus, physiques
  résidentes hors réel dont CGU, débiteur au Sénégal,
  reversement en principe le 15 du mois suivant, mensuel si
  retenues ≥ 20 000 FCFA, trimestriel sinon sans échéance
  précise inventée (point 5, art. 200) ; retenue loyers 5 %
  brut HT bailleur personne physique, dispense strictement
  sous 150 000 FCFA mensuels par local, retiennent entreprises,
  professions, État, collectivités, agences, gérants de biens
  et SCI pour bailleurs physiques, particulier payant une
  agence : l'agence retient, reversement même principe
  (point 6, art. 201).
- 7 mappings TVA, rôles et codes inchangés : 4431/4441/4449
  (point 8 ; 4449 imputation prioritaire, remboursement selon
  procédure DGID), 4451 classe 2, 4452 classe 60, 4453
  transport facturé séparément, 4454 loyers/honoraires/
  entretien classes 61-63 (point 9 ; déduction : facture
  conforme avec NINEA fournisseur, opération ouvrant droit).
- 1 mapping retenues optionnel vérifié : 4478 « Retenues
  art. 200/201 » sous le 447 (points 5/6), alternative de
  subdivision `447x` en note, aucun `x` en code de compte,
  rôle optionnel hors des 7 requis, aucun branchement moteur
  ni changement du catalogue commun ; mention côté
  bénéficiaire = avis documenté, sans générer d'écriture.

Point 4, notes seulement : distinguer régime fiscal et système
comptable. Grille indicative de l'expert : CGU habituellement
SMT, réel simplifié « allégé ou normal » selon l'organisation,
réel normal système normal. « Allégé » est le terme de l'avis,
pas un troisième régime supporté ; `SMT`/`NORMAL` conservés,
sans affectation automatique ni seuil comptable déduit des
seuils fiscaux.

Point 7 ouvert : `SN_E_INVOICE_ART447` reste `verified: false`.
L'art. 447-II (LF 2025 n° 2025-02) pose l'obligation pour les
assujettis TVA, mais sans arrêté d'application publié au
24/12/2026, pas de dispositif opérationnel ; portail,
calendrier, dispenses et transition ouverts. Mentions de
l'art. 447-I toujours valables. Amende de 25 % de la TVA
plafonnée à 5 M FCFA par facture (art. 667-IV), en note
uniquement. Aucun contrôle, blocage, calendrier ni sanction
ajouté au moteur.

### 7.2 Publication 1.2.0 — `sn-2026-v1-2` published, e-facture hors périmètre

Nouveau pack `country-packs/sn/sn-2026-v1-2/`
(`pack_version: 1.2.0`, `status: published`), affectation
explicite SN embarquée dans le résolveur. Triplet exact :
`sn-2026-v1-2` / `1.2.0` /
`sha256:a695b62bcb765647f836f1b1120238b25435ad42cc4c7cfcfeb55cf836a35f07`
(`status` hors hash, mécanisme d'empreinte inchangé).
`sn-2026-v1` (1.0.0 draft) et `sn-2026-v1-1` (1.1.0 reviewed)
restent intacts à l'octet, résolubles par triplet exact en
relecture seule, jamais affectables à de nouveaux traitements.
Aucun dossier existant réécrit : reprise/relecture par triplet
d'origine, triplets croisés/incomplets ou du mauvais pays
refusés. CI/TG et leurs affectations inchangés, pilote = Togo.

Contenu : les cinq règles vérifiées du 1.1.0 (points 1/2/3/5/6
de la réponse écrite de Moussa Diago reçue le 2026-12-24,
citée sans être reproduite), les sept mappings TVA et le
mapping optionnel 4478 vérifiés, politiques HITL et codes
journaux inchangés. Aucun nouveau calcul, seuil, contrôle ou
calendrier.

Retrait e-facture : décision produit du 24/12/2026, appuyée
sur le point 7 de l'avis écrit de Moussa Diago du 24/12 (cité
sans reproduire la lettre). `SN_E_INVOICE_ART447` est retirée
du livre fiscal 1.2.0 : ni passée à `verified: true`, ni
remplacée, rien branché dans le moteur. L'obligation de
l'art. 447-II (LF 2025 n° 2025-02) existe dans le CGI, mais
aucun arrêté d'application n'était publié à cette date et le
dispositif n'était pas opérationnel. Mentions de
l'art. 447-I toujours valables. Amende art. 667-IV (25 % de
la TVA, plafonnée à 5 M FCFA par facture) en note uniquement.
Réintégrer la règle dans une nouvelle version après
publication et revue de l'arrêté. `published` porte sur le
périmètre retenu, pas une certification fiscale générale.

Gate inchangé : `OHADA_SN_ENABLED` fermé par défaut (absent =
`false`, valeur invalide = démarrage refusé). SN accepté
seulement flag ouvert ET pack affecté effectivement
`published` ; flag fermé, pack absent, draft ou reviewed
refusent sans repli CI/TG, bootstrap compris. L'état de
confirmation expert du tenant ne change pas au seul motif de
la publication. Aucun déploiement ni tenant réel par cette
PR : l'ouverture du flag en préprod/prod sera décidée
séparément au déploiement.
