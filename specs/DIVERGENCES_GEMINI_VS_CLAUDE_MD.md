# Écarts entre le texte Gemini collé et CLAUDE.md (CLAUDE.md fait foi)

| Sujet | Texte Gemini | Retenu (CLAUDE.md) |
|---|---|---|
| Montants | `rust_decimal` | `i64` / `BIGINT`, unité exacte FCFA. Pas de décimal ni de flottant |
| Équilibre débit/crédit | "garanti au niveau du système de types" | Garanti par `BalancedEntry` (constructeur validant), plus trigger en base. Le type seul ne suffit pas |
| Base | PostgreSQL, JSONB | SQL standard compatible SQLite (dev) et PostgreSQL 17. JSON stocké en TEXT. pgvector seulement en prod |
| Code taxe renvoyé par le LLM | le modèle renvoie le "code taxe national" | Le LLM ne choisit ni compte libre ni taux. Taux et codes viennent de `specs/tax_rules_*.yaml` |
| Comptes TVA | "443 / 445" | `4431` TVA facturée, `4452` TVA récupérable sur achats (guide d'application) |
| TVA réduite CI 9 % | "produits de première nécessité" | Liste précise de produits (ordonnance 2026-03 du 7 janvier 2026), liste complète à charger depuis la DGI [À VÉRIFIER] |
| Retenue TG | 3 % (NIF + quitus), 5 % (sans quitus), 20 % (non-résident) | 3 % attestation valide, 5 % NIF sans attestation valide, 20 % ni attestation ni NIF (art. 99). Non-résidents: 20 % (art. 98), cas distinct. Base de calcul [À VÉRIFIER] |
| Mobile Money | "Moov Money" en CI | CLAUDE.md liste Wave, Orange Money, MTN MoMo, Mixx by Yas, Flooz. `MOOV_MONEY` est dans l'enum d'extraction par prudence, mais à confirmer [À VÉRIFIER] |
| Mobile Money, comptes | non précisés | Frais en 631* (6317), principal en compte 55 (pas 54) |
| File d'attente | Redis/RabbitMQ | Non décidé dans CLAUDE.md. Tokio seul suffit au départ. À décider |
| Appel API FNE à la vente | "appeler l'API FNE de la DGI" | Non couvert par CLAUDE.md, non vérifié. Non codé |

## Points ouverts (décision ou validation nécessaire)
- `specs/syscohada_accounts.json` : exemples minimaux explicitement non vérifiés ; à valider par un expert-comptable avant production. Les références `52x` restent exclues car elles ne désignent pas un compte précis. `specs/tax_rules_ci.yaml` et `specs/tax_rules_tg.yaml` ne sont pas créés ici (ne pas inventer de données fiscales).
- Seuil de montant pour le HITL : à définir avec le client (`AMOUNT_OVER_THRESHOLD`, `threshold_xof: null`).
- Liste des codes journaux : à valider.
- Dimension des embeddings pgvector : dépend du modèle choisi.
