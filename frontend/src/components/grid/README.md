# src/components/grid (issue #64)

Wrappers TanStack Table + Virtual réutilisables pour les grilles
comptables.

- `LedgerGrid.tsx` — grille des écritures : virtualisation
  (`@tanstack/react-virtual`, 50 000+ lignes), tri, sélection
  multi-lignes, navigation clavier (Entrée pour ouvrir le détail).
  Lecture seule : aucune écriture n'est éditable ici (immutabilité
  POSTED, FRONTEND.md §6.5).
- `EditableCell.tsx` — cellule éditable à double valeur
  (`rawInput` / `computedValue`, FRONTEND.md §4) : affiche le montant
  formaté, édite la saisie brute, signale les formules (`fx`) et les
  résultats fractionnaires (invalides pour la comptabilisation).
- `formulas.ts` — adaptateur formules : littéraux, `A1`, plages `A1:A3`,
  `SUM`, `ROUND`, `MIN`, `MAX`, `ABS`, `IF`, résultats `Decimal`
  échelle 0. Écart documenté : `@sheetxl/formulas` 1.0.7 ne publie que
  le registre de fonctions, sans point d'entrée public pour évaluer une
  formule — le moteur de classeur est dans `@sheetxl/sdk`
  (commercial, interdit par FRONTEND.md §4). Le sous-ensemble est donc
  implémenté avec `decimal.js` derrière la même interface.
- `useGridKeyboard.ts` — navigation clavier type Excel : flèches,
  Entrée (valider et descendre), Échap (annuler), Tab (valider et
  aller à droite).
