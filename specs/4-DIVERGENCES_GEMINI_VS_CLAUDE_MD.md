# Écarts entre le texte Gemini collé et les décisions du projet (CLAUDE.md et specs)

| Sujet | Texte Gemini | Décision retenue |
|---|---|---|
| Montants | `rust_decimal` | `i64` / `BIGINT`, unité exacte FCFA. Pas de décimal ni de flottant |
| Équilibre débit/crédit | "garanti au niveau du système de types" | Garanti par `BalancedEntry` (constructeur validant), plus trigger en base. Le type seul ne suffit pas |
| Base | PostgreSQL, JSONB | SQL standard compatible SQLite (dev) et PostgreSQL 17. JSON stocké en TEXT. SQLite + sqlite-vec en local, PostgreSQL + pgvector en production |
| Code taxe renvoyé par le LLM | le modèle renvoie le "code taxe national" | Le LLM ne choisit ni compte libre ni taux. Taux et codes viennent de `specs/tax_rules_*.yaml` |
| Comptes TVA | "443 / 445" | `4431` TVA facturée, `4452` TVA récupérable sur achats (guide d'application) |
| TVA réduite CI 9 % | "produits de première nécessité" | Liste précise de produits (ordonnance 2026-03 du 7 janvier 2026), liste complète à charger depuis la DGI [À VÉRIFIER] |
| Retenue TG | 3 % (NIF + quitus), 5 % (sans quitus), 20 % (non-résident) | 3 % attestation valide, 5 % NIF sans attestation valide, 20 % ni attestation ni NIF (art. 99). Non-résidents: 20 % (art. 98), cas distinct. Base de calcul [À VÉRIFIER] |
| Mobile Money | "Moov Money" en CI | Opérateurs pris en charge dans `specs/runtime.yaml` : Wave, Orange Money, MTN MoMo, Mixx by Yas, Flooz et Moov Money. Cette prise en charge technique ne valide pas leur applicabilité fiscale par pays. |
| Mobile Money, comptes | non précisés | Frais en 631* (6317), principal en compte 55 (pas 54) |
| File d'attente | Redis/RabbitMQ | `JobQueue` abstrait le transport : Tokio/mpsc en mémoire en local, Redis en production (`specs/runtime.yaml`). |
| Embeddings | dimension non précisée | BAAI/bge-m3, dimension 1024 en local et en production (`specs/runtime.yaml`). Changer de modèle implique de recalculer les embeddings et d'adapter les migrations. |
| Journaux | non précisés | Les journaux par défaut HA, VE, BQ, CA, OD, AN et MM sont seedés depuis `specs/journal_codes.yaml`; ils restent modifiables par le cabinet. |
| Appel API FNE à la vente | "appeler l'API FNE de la DGI" | Non couvert par CLAUDE.md, non vérifié. Non codé |
| Coordonnées OCR (bbox) | surlignage des zones OCR dans le viewer | Reporté : schéma d'extraction v1 sans coordonnées, viewer frontend valeurs-seules ; schéma v2 ultérieur si besoin (issue #42) |

## Points ouverts (décision ou validation nécessaire)
- `specs/syscohada_accounts.json` existe avec des exemples minimaux explicitement marqués `verified: false`; ils restent à valider par un expert-comptable avant la production. Les références `52x` restent exclues car elles ne désignent pas un compte précis.
- Les règles fiscales CI/TG ne sont pas encore présentes dans ce dépôt (`specs/tax_rules_ci.yaml`, `specs/tax_rules_tg.yaml`); ne pas inventer de données fiscales.
- Seuil de montant pour le HITL : réglage par tenant, défaut provisoire de 1 000 000 XOF (0 désactive), à valider avec un cabinet pilote.
- Liste des codes journaux : source secondaire, à valider; les valeurs configurées sont seedées depuis `specs/journal_codes.yaml`.
