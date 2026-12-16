# Règles fiscales historiques figées (avant la #120)

Copies octet pour octet de `specs/tax_rules_ci.yaml` et
`specs/tax_rules_tg.yaml` tels qu'ils étaient chargés par
`TaxRuleBook::for_country` avant l'adaptateur Country Pack (#110,
PR #120).

Elles servent uniquement à recalculer l'affichage des anciennes
lignes sans provenance de pack (`pack_id` NULL) : vue document et
détail HITL. Un changement ultérieur des règles d'un pack courant
— ou des YAML de `specs/` — ne doit jamais réinterpréter ces
propositions historiques.

**Ne pas modifier ces fichiers.** Leur SHA-256 est épinglé par le
test `historical_tax_books_are_frozen_pre_120_rules`
(`crates/core-accounting/src/tax.rs`) :

- `tax_rules_ci.yaml` :
  `1c38ba5c3af58a8746917a0cd1d7bceeaa7ede510389729da033230055d8e7c2`
- `tax_rules_tg.yaml` :
  `0e608503bf60f81a23c43f17514ab0182df413a44842f9284703a07c47def4f0`

Les nouveaux traitements et les lignes avec provenance utilisent
le résolveur Country Pack daté, jamais ces fichiers.
