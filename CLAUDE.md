# CLAUDE.md — Architecture & Règles du Projet SYSCOHADA AI

## 1. Vision & Contexte Métier
Application comptable automatisée conforme au **SYSCOHADA révisé (AUDCIF 2017)**, déployée en multi-pays en zone UEMOA (devise : **Franc CFA / XOF**), ciblant prioritairement la **Côte d'Ivoire (`CI`)** et le **Togo (`TG`)**.
Le système ingère des pièces justificatives (WhatsApp, Email, Upload, relevés bancaires et Mobile Money), les analyse via un pipeline IA hybride (**Jev + Gemini**), et génère des écritures comptables en partie double avec validation humaine (**HITL**) lorsque la confiance est basse ou qu'une règle fiscale l'exige.

> Statut des règles : tout ce qui est marqué `[À VÉRIFIER]` n'a pas été confirmé sur une source officielle. Ne pas le coder en dur sans validation (DGI CI, OTR Togo, expert-comptable).

---

## 2. Stack Technique & Contraintes Rust
- **Langage :** Rust (Edition 2021/2024). Aucun `unwrap()` ou `expect()` dans le code de production ; utiliser `thiserror` pour les erreurs métier et `anyhow` dans `api-server`.
- **Base de données :** `SQLx` avec requêtes vérifiées.
  - *Dev local :* SQLite (`sqlite:dev.db`) + `sqlite-vec`.
  - *Prod / Cloud Run :* PostgreSQL 17 + `pgvector`.
  - *Embeddings :* BAAI/bge-m3, dimension 1024 (`specs/runtime.yaml`); changer de modèle impose de recalculer les embeddings et d'adapter les migrations.
  - **Règle SQL critique :** Écrire du SQL standard compatible SQLite et Postgres. Stocker tous les montants financiers en entiers signés **`BIGINT` / `i64`** représentant l'unité exacte en FCFA (XOF, sans décimales). Ne **jamais** utiliser `f32` ou `f64` pour des montants financiers.
- **Web & Async :** `axum`, `tokio`, `serde` / `serde_json`.

---

## 3. Invariants Comptables SYSCOHADA (`crates/core-accounting`)
Toute écriture comptable (`JournalEntry`) doit respecter ces règles absolues avant insertion en base :
1. **Équilibre strict :** somme des débits == somme des crédits, et au moins 2 lignes (`JournalLine`).
2. **Validité des comptes :** tout `AccountCode` doit exister dans `specs/syscohada_accounts.json` et respecter les classes OHADA (1 à 9).
3. **Immutabilité (Intangibilité) :** une écriture validée (`status = POSTED`) ne peut jamais être modifiée ou supprimée (`UPDATE`/`DELETE` interdits). Toute correction passe par une écriture de contre-passation (extourne).
4. **Mobile Money :** les frais d'opérateurs (Wave, Orange Money, MTN MoMo, Mixx by Yas, Flooz, Moov Money pris en charge par le runtime; applicabilité par pays à vérifier) sont isolés en charges de services bancaires et assimilés (`631*`, le guide d'application indique 6317 pour les frais d'instruments de monnaie électronique) et non mélangés au principal. Le principal passe par le compte **55** (Instruments de monnaie électronique), pas 54. À rapprocher du solde de l'émetteur en fin de période. Voir la synthèse : https://files.instinct.com/vyhr24jyclgk-syscohada-plan-comptable-et-regles-decriture
5. Les numéros de comptes viennent du guide d'application SYSCOHADA, pas d'une relecture du texte de l'Acte uniforme `[À VÉRIFIER]`.

---

## 4. Spécificités Fiscales par Pays (`tax_engine`)
Le noyau comptable OHADA est commun, mais les règles fiscales dépendent strictement du champ `country_code` (`CI` ou `TG`) du tenant. Les taux et seuils vivent dans `specs/tax_rules_ci.yaml` et `specs/tax_rules_tg.yaml` avec date d'entrée en vigueur et source, jamais en dur dans le code.

### Côte d'Ivoire (`CI` — DGI)
- **TVA :** taux normal `18 %` (comptes `4431` TVA facturée / `4452` TVA récupérable sur achats, confirmés dans le guide d'application). Taux réduit `9 %` uniquement sur une liste de produits (ordonnance 2026-03 du 7 janvier 2026, effectif le 17 janvier 2026, ex. lait, produits pétroliers, riz et viande de luxe, aliments pour bétail). Le taux est une donnée du produit/opération, pas un choix libre de l'IA. Liste complète à charger depuis la source DGI `[À VÉRIFIER]`.
- **Facture Normalisée Électronique (FNE) :** obligatoire pour presque tous les fournisseurs ; la facture normalisée physique n'est plus admise depuis décembre 2025. Une FNE se reconnaît à trois éléments : QR code de certification, visuel FNE, numéro de facture en série annuelle. Un reçu normalisé électronique (RNE) est possible via un terminal (TERNE). La FNE est admise pour justifier les charges et déduire la TVA.
  - Dispensés : banques, assurances, services publics (eau, électricité, téléphone), pharmacies, stations-service (carburant), compagnies aériennes (et agences de voyage pour les billets d'avion), La Poste, entreprises sans installation en CI, entre autres. Loyer d'immeuble nu : quittance, pas de FNE.
  - Règle de l'application : si une facture d'achat soumise à TVA n'a ni FNE ni RNE et que le fournisseur n'est pas dans une catégorie dispensée -> `PENDING_HITL` avec alerte fiscale. Pour un fournisseur dispensé, ne pas bloquer, mais tracer la dispense. Conséquence exacte sur la déduction de TVA `[À VÉRIFIER]`.
- **AIRSI :** acompte d'impôt sur le revenu du secteur informel. Source DGI : prélèvement de `5 %` du prix de vente ou de la valeur CAF (taux réduits `2,5 %`, `1,5 %`, `0,2 %` sur certains produits de grande consommation), dont sont exonérées les entreprises au régime réel. Retenue de `2 %` sur les paiements faits par une entreprise au régime réel à un prestataire de services relevant de la taxe de l'entreprenant ; `5 %` sur les sommes payées par l'État et organismes publics à ces entreprises. Compte comptable de l'AIRSI et cas d'application côté achats `[À VÉRIFIER]`.

### Togo (`TG` — OTR)
- **TVA :** taux unique `18 %`. Assujettissement par seuil de chiffre d'affaires (source secondaire : 100 000 000 FCFA, sans seuil pour les professions libérales) `[À VÉRIFIER]`.
- **Facture normalisée / Facture Électronique Certifiée (FEC) :** la FEC est introduite par la loi de finances 2026, mise en oeuvre progressive. Elle doit porter un QR code, un numéro unique et une empreinte. Mentions obligatoires et calendrier par catégorie `[À VÉRIFIER]`. En attendant, vérifier la présence d'une facture normalisée (art. 64 LPF).
- **Retenues à la source sur prestataires résidents (art. 99 LPF)** : s'appliquent aux prestations des professions non commerciales et à certains intermédiaires (agents d'assurance, courtiers, commissionnaires, agents d'affaires, mandataires), payées par un débiteur établi au Togo. Crédit du compte `447` (État, impôts retenus à la source ; subdivision selon le plan de comptes). Versement au plus tard le 15 du mois suivant, avec attestation de retenue remise au prestataire :
  - `3 %` : attestation de régularité fiscale en cours de validité.
  - `5 %` : NIF seulement, sans attestation valable.
  - `20 %` : ni attestation ni NIF (annexe nominative obligatoire au versement).
  - Dispense pour certaines entreprises individuelles relevant de la Direction des grandes entreprises (attestation de dispense).
  - Base de calcul : honoraires hors taxe (exemple d'une source secondaire) `[À VÉRIFIER]`.
- **Prestataires non résidents (art. 98 LPF)** : retenue de `20 %`, sous réserve des conventions fiscales, versée dans le mois qui suit le paiement. Cas distinct des retenues ci-dessus.
- Toute attestation périmée -> ne pas appliquer 3 % : `PENDING_HITL`.

---

## 5. Architecture IA & Workflow HITL (`crates/ai-pipeline`)
Ne jamais laisser un LLM générative choisir librement un numéro de compte sans contrainte. Le flux est séquentiel :

1. **Triage (Jev — `Choice` & `Noul`) :**
   - Vérifier si le document est une pièce comptable valide (`Noul`). Sinon rejeter (`IGNORED`).
   - Classifier le type (`PurchaseInvoice`, `SalesInvoice`, `BankStatement`, `MobileMoneyStatement`) et la complexité.
2. **Extraction OCR (Gemini Multimodal) :**
   - Router vers **Gemini Flash** (documents simples/reçus Mobile Money) ou **Gemini Pro** (factures complexes/multi-pages).
   - Utiliser **Structured Outputs** (JSON Schema strict) pour extraire : fournisseur, NIF/NCC `[À VÉRIFIER]`, date, lignes HT, TVA, TTC, présence QR Code FNE/FEC, statut de l'attestation de régularité fiscale (TG).
3. **Imputation & Décision HITL (Vector Store + Jev) :**
   - Récupérer les Top-5 comptes candidats via recherche vectorielle sur `specs/syscohada_accounts.json` et l'historique fournisseur (BAAI/bge-m3, dimension 1024, défini dans `specs/runtime.yaml`).
   - **Jev (`Choice`)** sélectionne le compte exact parmi les 5 candidats.
   - **Jev (`Score`)** évalue la confiance globale et le risque fiscal.
4. **Règle de bascule HITL (Human-in-the-Loop) — pilote 100 % HITL (ADR 001, `docs/adr/ADR-001-politique-comptabilisation-pilote-100-hitl.md`) :**
   - **Proposition d'achat IA : jamais d'auto-post pendant le premier pilote**, quelle que soit la confiance. Toute proposition valide part en validation humaine (`status = PENDING_HITL` + tâche HITL) ; seule une approbation ou correction humaine comptabilise (`POSTED`), un rejet clôt sans comptabilisation (`REJECTED`). L'auto-post est une capacité post-pilote opt-in, gated par shadow mode, accord explicite du responsable produit, du cabinet et de l'expert-comptable local, allowlist par tenant/type de document, métrique publiée et kill switch (ADR 001 §2).
   - **Soumission directe via l'API** (`POST /tenants/:tenant_id/journal-entries`, saisie humaine outillée) : si `confidence_score` est sous le seuil du tenant (0,85 par défaut, réglable par tenant) OU si une règle bloquante de `specs/hitl_policies.yaml` est déclenchée (ex : absence FNE hors dispense en CI, fournisseur inconnu sans NIF au TG, montant TTC supérieur au seuil réglable par tenant, défaut provisoire de 1 000 000 XOF et `0` pour désactiver), enregistrer l'écriture en brouillon (`status = PENDING_HITL`) et notifier l'interface humaine. Sinon, valider automatiquement (`status = POSTED`). Cette voie ne doit pas servir à comptabiliser une proposition d'achat IA pendant le pilote (ADR 001, inventaire voie 3).
   - **`BLOCKED`** : visible en file de revue pour tri, jamais approuvable tant que le blocage dur n'est pas corrigé à la source et l'évaluation rejouée (ADR 001 §3 ; implémenté en #105 phase 4 : dossier `proposal_blocked_cases` sans écriture fictive, rejet motivé obligatoire et audité, correction du compte à la source auditée (`POST /hitl/{id}/correct-source`, brut OCR intact), rejeu explicite atomique et idempotent vers une seule proposition liée `PENDING_HITL` ; l'abstention du modèle — compte non sélectionné/suggestion absente — n'est pas un blocage dur : aucun dossier, motif visible sur le document).
5. **Routage des journaux :** `seed_default_journals(tenant)` lit `specs/journal_codes.yaml` et fournit les lignes tenant-scoped HA, VE, BQ, CA, OD, AN et MM, modifiables par le cabinet, à insérer lors de la création d'un tenant. Ce dépôt fournit le seed domaine; l'insertion en base doit être intégrée au flux de création du tenant. Les relevés bancaires sont routés vers BQ. Le journal des comptes Mobile Money est choisi par compte financier : MM, un journal dédié par opérateur, ou BQ. Les comptes de trésorerie restent 52x pour la banque et 55x pour Mobile Money, quel que soit le journal.

---

## 6. Conventions de Développement pour Claude Code
- Toujours implémenter les tests unitaires dans `core-accounting` pour chaque nouvelle règle fiscale (cas nominaux + cas limites d'arrondi FCFA).
- Toujours créer un mock des clients `Jev` et `Gemini` pour exécuter les tests d'intégration du pipeline sans consommer de crédits API.
- Avant d'ajouter une dépendance dans `Cargo.toml`, vérifier sa compatibilité avec une compilation Linux musl/Debian slim pour le déploiement Cloud Run.
- Ne coder aucune règle fiscale marquée `[À VÉRIFIER]` sans validation écrite d'un expert ou de l'administration.
