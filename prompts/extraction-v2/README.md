# Pack d'extraction v2

Fragments de prompt d'extraction v2 (#113), versionnés comme un pack
v2 autonome, à part des Country Packs Côte d'Ivoire et Togo du flux v1
(version et `content_hash` v1 inchangés, aucun fragment référencé par
leurs manifestes).

- `ci_prompt_rules.yaml` : pack `extraction-v2-ci`, version `1.0.0`.
- `tg_prompt_rules.yaml` : pack `extraction-v2-tg`, version `1.0.0`.
- `content_hash` : SHA-256 canonique de `pack_id`, `pack_version`,
  pays et fragments triés par sous-type, vérifié au chargement
  (`crates/core-accounting/src/extraction_v2_prompts.rs`). Toute
  modification d'un fragment exige une nouvelle `pack_version` et un
  nouveau hash.
- La sortie normalisée v2 enregistre cette provenance
  (`extraction_v2_pack_provenance`) à côté de la provenance du Country
  Pack v1 lu.
