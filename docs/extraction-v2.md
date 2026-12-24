# Extraction v2 — activation (#113)

## Sélecteur

- `OHADA_EXTRACTION_VERSION=v1|v2` : sélecteur explicite et validé,
  indépendant de `OHADA_AI_PROVIDER`. Toute autre valeur refuse le
  démarrage.
- Sans sélecteur : v2 est le défaut des nouvelles extractions
  pour tout profil valide (absent, `production`,
  `fictitious-test`), indépendamment du provider. v1 ne
  s'obtient qu'avec `OHADA_EXTRACTION_VERSION=v1`.
  `OHADA_PROFILE` inconnu refuse aussi le démarrage.
- Pas de shadow mode, pas de double appel OCR : une extraction =
  un appel, dans la version sélectionnée. Si v2 échoue (schéma,
  sous-type incohérent, transport), l'erreur est persistée sur le
  document, sans repli silencieux vers v1.

## Parcours v2

1. Triage : 4 types larges + sous-type v2 explicite quand il est
   lisible (`document_subtype`, persisté pour la reprise). À défaut,
   défaut documenté par type large : `invoice`, `bank_statement`,
   `mobile_money_proof`. Sous-type inconnu ou incohérent = refus.
2. OCR : `specs/schemas/extraction.schema.v2.json`, prompt cœur
   `prompts/extraction_v2_core.md` + fragment pays/sous-type
   `prompts/extraction-v2/`. La réponse doit porter exactement le
   sous-type sélectionné.
3. Validation locale + `NormalizedExtractionV2` : `null` et flags
   pour les champs absents/illisibles, confiances par champ et
   `confidence_bp` conservés, aucune valeur fabriquée. Les 5 XOF
   servent au contrôle d'extraction, jamais à corriger un montant.
4. Persistance : brut v2 immuable dans `extractions`
   (`schema_version='2'`, triplet Country Pack lu) et normalisé
   versionné séparément dans `extraction_normalized_v2` (triplet
   distinct du pack de fragments), même transaction. Migration
   0019 additive, aucun retraitement du stock.
5. Consommateurs : proposition, suggestion et lignes de relevé
   lisent le normalisé comme v2 (enveloppe étiquetée), jamais
   déguisé en v1. Relecture déterminée par la version persistée,
   refus de datation/provenance #136 préservés.
6. Achat IA = validation humaine (ADR #105 inchangé) : proposition
   `PENDING_HITL`, zéro `POSTED` avant approbation. Le moteur reste
   seul à calculer. Pack courant TG : `tg-2026-v2-1` published (sept
   mappings TVA, six règles revues le 2026-12-24), `tg-2026-v2`
   et `tg-2026-v1` en relecture par triplet exact.

## Retour à v1 (rollback)

- Poser `OHADA_EXTRACTION_VERSION=v1` puis redémarrer : les
  nouvelles extractions repartent en v1. Retirer le profil test
  ne suffit plus, le défaut sans sélecteur étant v2.
- Les données déjà persistées ne sont ni réécrites ni retraitées :
  les extractions v2 restent relues comme v2, avec leurs deux
  triplets de provenance, après le retour à v1.
- Aucune migration inverse : 0019 est additive et inerte en v1.

## Revue #138

- Écran HITL : chemin v2 explicite (enveloppe normalisée), valeurs,
  confiances et flags lisibles ; extraction réellement invalide =
  approbation et correction bloquées côté écran et API, rejet libre.
- Relevés v2 : solde de clôture ou intermédiaire incohérent =
  échec métier avant lignes et suggestions, comme en v1, montants
  inchangés.
- Config invalide (profil, sélecteur ou provider) : démarrage
  bloqué, indépendamment des clés provider ; clés absentes seules
  laissent le serveur démarrer avec ingestion 503.
