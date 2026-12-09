"""Test golden des fixtures synthétiques d'extraction (issue #29).

- Chaque fixture JSON de ``fixtures/extraction/`` est validée contre le
  schéma routé : factures -> ``specs/schemas/extraction.schema.json``,
  relevés -> ``specs/schemas/statement_extraction.schema.json``
  (routage par ``document_type``, cf. ``prompts/extraction_system.md``).
- Chaque fixture porte la mention « FIXTURE FICTIVE - AUCUNE DONNEE REELLE ».
- Cohérence des soldes : solde d'ouverture + somme des lignes
  = solde de clôture (même règle que
  ``crates/core-accounting/src/model.rs::validate_statement_balance``).
  Le cas incohérent (``statement-bank-incoherent.json``) doit ÉCHOUER
  ce contrôle : le test prouve que l'incohérence est détectée.

Style ``unittest`` (comme ``tests/test_statement_lines_sqlite.py``) :
le fichier passe aussi bien sous ``python3 -m pytest`` que sous
``python3 -m unittest``. Validation par ``jsonschema`` quand la librairie
est disponible, sinon validateur minimal en stdlib (mêmes règles
requises : champs obligatoires, types, enums, ``additionalProperties``).

Note CI : les workflows existants n'installent ni pytest ni jsonschema
et ne lancent que ``cargo test`` et deux fichiers unittest de gardes ;
ce test n'est donc pas encore branché en CI (ajout de workflow hors
périmètre de l'issue #29, qui ne touche que ``fixtures/`` et ce fichier).
"""
import json
import re
import unittest
from pathlib import Path

try:  # jsonschema si disponible, sinon repli stdlib (voir _FallbackValidator).
    from jsonschema import Draft202012Validator
except ImportError:  # pragma: no cover - repli sans dépendance
    Draft202012Validator = None

REPO_ROOT = Path(__file__).resolve().parents[1]
FIXTURES_DIR = REPO_ROOT / "fixtures" / "extraction"
INVOICE_SCHEMA = REPO_ROOT / "specs" / "schemas" / "extraction.schema.json"
STATEMENT_SCHEMA = REPO_ROOT / "specs" / "schemas" / "statement_extraction.schema.json"

MARK = "FIXTURE FICTIVE - AUCUNE DONNEE REELLE"
INCONSISTENT_FIXTURE = "statement-bank-incoherent.json"
EXPECTED_FIXTURES = {
    # Factures CI
    "ci-01-fne-tva18.json", "ci-02-sans-fne-exonere.json",
    "ci-03-sans-fne-non-exonere.json", "ci-04-tva-reduite-9.json",
    "ci-05-montant-illisible.json",
    # Factures TG
    "tg-01-nominale.json", "tg-02-attestation-valide.json",
    "tg-03-attestation-expiree.json", "tg-04-fournisseur-sans-nif.json",
    # Relevés
    "statement-bank-ci.json", "statement-bank-tg.json",
    "statement-mobile-wave.json", "statement-mobile-orange.json",
    "statement-mobile-moov.json", INCONSISTENT_FIXTURE,
}
STATEMENT_TYPES = {"BANK_STATEMENT", "MOBILE_MONEY_STATEMENT"}


def _load_json(path):
    with open(path, encoding="utf-8") as fh:
        return json.load(fh)


def _resolve(schema, root):
    """Résout une référence locale ``$ref`` (#/...)."""
    ref = schema.get("$ref")
    if not ref:
        return schema
    node = root
    for part in ref.lstrip("#/").split("/"):
        node = node[part]
    return node


def _check_type(instance, expected):
    if isinstance(expected, str):
        expected = [expected]
    for kind in expected:
        if kind == "integer" and isinstance(instance, int) and not isinstance(instance, bool):
            return True
        if kind == "number" and isinstance(instance, (int, float)) and not isinstance(instance, bool):
            return True
        if kind == "string" and isinstance(instance, str):
            return True
        if kind == "boolean" and isinstance(instance, bool):
            return True
        if kind == "null" and instance is None:
            return True
        if kind == "array" and isinstance(instance, list):
            return True
        if kind == "object" and isinstance(instance, dict):
            return True
    return False


class _FallbackValidator:
    """Validateur JSON Schema minimal (stdlib) : $ref, type, enum, const,
    required, properties, additionalProperties, items, oneOf, minimum,
    maximum, pattern, uniqueItems, not. Suffisant pour les deux schémas
    d'extraction ; ``jsonschema`` reste la référence quand il est installé."""

    def __init__(self, schema):
        self.schema = schema

    def iter_errors(self, instance):
        errors = []
        self._validate(instance, self.schema, self.schema, "$", errors)
        return [type("E", (), {"message": m})() for m in errors]

    def _validate(self, instance, schema, root, path, errors):
        schema = _resolve(schema, root)
        if "oneOf" in schema:
            if not any(not self._collect(instance, sub, root) for sub in schema["oneOf"]):
                errors.append(f"{path}: ne satisfait aucun schéma de oneOf")
            return
        if "not" in schema and not self._collect(instance, schema["not"], root):
            errors.append(f"{path}: satisfait le schéma interdit par 'not'")
        if "enum" in schema and instance not in schema["enum"]:
            errors.append(f"{path}: {instance!r} hors enum {schema['enum']}")
        if "const" in schema and instance != schema["const"]:
            errors.append(f"{path}: {instance!r} != const {schema['const']!r}")
        if "type" in schema and not _check_type(instance, schema["type"]):
            errors.append(f"{path}: type {schema['type']} attendu")
            return
        if isinstance(instance, dict):
            for key in schema.get("required", []):
                if key not in instance:
                    errors.append(f"{path}: champ requis manquant '{key}'")
            props = schema.get("properties", {})
            for key, value in instance.items():
                if key in props:
                    self._validate(value, props[key], root, f"{path}.{key}", errors)
                elif schema.get("additionalProperties") is False:
                    errors.append(f"{path}: propriété supplémentaire '{key}'")
            if isinstance(instance, dict) and schema.get("uniqueItems"):
                pass
        if isinstance(instance, list):
            if schema.get("uniqueItems") and len(instance) != len({json.dumps(v, sort_keys=True) for v in instance}):
                errors.append(f"{path}: éléments non uniques")
            item_schema = schema.get("items")
            if item_schema:
                for i, item in enumerate(instance):
                    self._validate(item, item_schema, root, f"{path}[{i}]", errors)
        if isinstance(instance, (int, float)) and not isinstance(instance, bool):
            if "minimum" in schema and instance < schema["minimum"]:
                errors.append(f"{path}: {instance} < minimum {schema['minimum']}")
            if "maximum" in schema and instance > schema["maximum"]:
                errors.append(f"{path}: {instance} > maximum {schema['maximum']}")
        if isinstance(instance, str) and "pattern" in schema:
            if not re.search(schema["pattern"], instance):
                errors.append(f"{path}: {instance!r} ne respecte pas le motif")

    def _collect(self, instance, schema, root):
        errors = []
        self._validate(instance, schema, root, "$", errors)
        return errors


def _validator(schema):
    if Draft202012Validator is not None:
        return Draft202012Validator(schema)
    return _FallbackValidator(schema)


def _route_schema(data):
    """Schéma routé par document_type (routage explicite et déterministe)."""
    doc_type = data.get("document_type")
    if doc_type in STATEMENT_TYPES:
        return _load_json(STATEMENT_SCHEMA)
    if doc_type in {"PURCHASE_INVOICE", "SALES_INVOICE", "OTHER"}:
        return _load_json(INVOICE_SCHEMA)
    raise AssertionError(f"document_type non routable : {doc_type!r}")


def _contains_mark(node):
    if isinstance(node, str):
        return MARK in node
    if isinstance(node, dict):
        return any(_contains_mark(v) for v in node.values())
    if isinstance(node, list):
        return any(_contains_mark(v) for v in node)
    return False


def _balance_ok(data):
    """Solde d'ouverture + somme des lignes == solde de clôture.
    Retourne None si un solde est illisible (null)."""
    opening = data.get("opening_balance_xof")
    closing = data.get("closing_balance_xof")
    if opening is None or closing is None:
        return None
    return opening + sum(line["amount_xof"] for line in data["lines"]) == closing


def _running_balances_ok(data):
    """Chaque balance_after_xof suit ouverture + cumul des lignes."""
    running = data["opening_balance_xof"]
    for line in data["lines"]:
        running += line["amount_xof"]
        if line["balance_after_xof"] != running:
            return False
    return True


def _fixture_files():
    return sorted(FIXTURES_DIR.glob("*.json"))


class TestFixturesGolden(unittest.TestCase):
    def test_schemas_load(self):
        for path in (INVOICE_SCHEMA, STATEMENT_SCHEMA):
            schema = _load_json(path)
            self.assertIsInstance(schema, dict)
            self.assertIn("title", schema)
            self.assertFalse(schema["additionalProperties"])

    def test_expected_fixtures_present_and_count(self):
        found = {path.name for path in _fixture_files()}
        self.assertGreaterEqual(len(found), 10, f"au moins 10 fixtures attendues, trouvées : {sorted(found)}")
        self.assertEqual(EXPECTED_FIXTURES, found, "fixtures attendues manquantes ou inattendues")

    def test_each_fixture_validates_against_routed_schema(self):
        for path in _fixture_files():
            with self.subTest(fixture=path.name):
                data = _load_json(path)
                errors = list(_validator(_route_schema(data)).iter_errors(data))
                self.assertEqual(errors, [], f"{path.name} invalide : {[e.message for e in errors]}")

    def test_each_fixture_carries_fictitious_mention(self):
        for path in _fixture_files():
            with self.subTest(fixture=path.name):
                self.assertTrue(_contains_mark(_load_json(path)),
                                f"{path.name} ne porte pas la mention {MARK!r}")

    def test_fictitious_identifiers(self):
        for path in _fixture_files():
            data = _load_json(path)
            with self.subTest(fixture=path.name):
                if "supplier" in data:
                    tax_id = data["supplier"]["tax_id"]
                    self.assertTrue(tax_id is None or tax_id.startswith("FC000000"),
                                    f"NIF non fictif : {tax_id!r}")
                if "financial_account" in data:
                    self.assertIn("FICTIF", data["financial_account"]["account_ref"])

    def test_invoice_arithmetic_where_readable(self):
        for path in _fixture_files():
            data = _load_json(path)
            if "totals" not in data:
                continue
            with self.subTest(fixture=path.name):
                totals = data["totals"]
                if totals["total_ht"] is None:
                    # Cas montant illisible : rien à vérifier, cohérence inconnue.
                    self.assertIsNone(totals["total_ttc"])
                    self.assertIsNone(totals["arithmetic_consistent"])
                    continue
                self.assertEqual(totals["total_ht"] + totals["total_vat"], totals["total_ttc"])
                self.assertEqual(sum(line["amount_ht"] for line in data["lines"]), totals["total_ht"])
                self.assertEqual(sum(line["vat_amount"] for line in data["lines"]), totals["total_vat"])
                self.assertTrue(totals["arithmetic_consistent"])

    def test_balanced_statements_cohere(self):
        for path in _fixture_files():
            data = _load_json(path)
            if "opening_balance_xof" not in data or path.name == INCONSISTENT_FIXTURE:
                continue
            with self.subTest(fixture=path.name):
                self.assertTrue(_balance_ok(data), f"{path.name} : soldes incohérents")
                self.assertTrue(_running_balances_ok(data), f"{path.name} : balance_after incohérent")

    def test_inconsistent_statement_is_detected(self):
        """Le cas incohérent doit ÉCHOUER le contrôle de cohérence :
        c'est le test négatif, il prouve que l'incohérence est détectée."""
        data = _load_json(FIXTURES_DIR / INCONSISTENT_FIXTURE)
        self.assertFalse(_balance_ok(data), "le cas incohérent passe le contrôle de solde : test négatif inefficace")
        expected = data["opening_balance_xof"] + sum(line["amount_xof"] for line in data["lines"])
        self.assertEqual(data["closing_balance_xof"] - expected, 5000,
                         "écart attendu de 5000 XOF entre clôture affichée et clôture calculée")
        # Les soldes intermédiaires restent cohérents : seule la clôture est fausse.
        self.assertTrue(_running_balances_ok(data))

    def test_mobile_money_fees_are_separate_lines(self):
        for path in _fixture_files():
            data = _load_json(path)
            if data.get("document_type") != "MOBILE_MONEY_STATEMENT":
                continue
            with self.subTest(fixture=path.name):
                fees = [line for line in data["lines"] if line["is_fee"]]
                self.assertGreaterEqual(len(fees), 1, "aucune ligne de frais séparée")
                self.assertTrue(all(line["bank_ref"].endswith("-FEE") for line in fees))
                self.assertTrue(all(line["amount_xof"] < 0 for line in fees))


if __name__ == "__main__":
    unittest.main()
