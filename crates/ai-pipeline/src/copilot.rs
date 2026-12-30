//! Copilot en lecture (#221) : validation pure, sans réseau.
//!
//! Le modèle ne lit jamais la base. Il rend soit une réponse
//! sourcée, soit une demande de lectures parmi une liste fermée de
//! sept lecteurs exécutés par le serveur. Ce module fixe le schéma
//! JSON envoyé à Gemini et toutes les validations qui ne dépendent
//! pas de la base : citations connues, figures présentes à
//! l'identique dans la charge de leur source, aucun montant libre
//! dans le texte, lecteurs et paramètres bornés, historique et
//! question bornés. Le serveur (`api-server/src/copilot.rs`)
//! exécute les lecteurs, le plafond, l'audit et la relance
//! lecture forcée unique (#224, `needs_forced_reads` +
//! `synthesized_answer`, deux appels au plus).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// Lecteurs fermés (#221) : sept, pas un de plus. Le modèle ne
/// peut demander que ceux-ci ; tout autre nom est refusé sans
/// exécution (`reads_refused`).
pub const READERS: [&str; 7] = [
    "balance",
    "etats",
    "tva",
    "ecritures",
    "hitl",
    "tiers",
    "exercices",
];

/// Bornes de construction du coût (#221) : deux appels au plus,
/// trois lecteurs au plus, contexte sérialisé ≤ 32 Ko, 50 lignes
/// par lecteur, question et tours d'historique ≤ 500 caractères,
/// trois tours d'historique au plus.
pub const MAX_READS: usize = 3;
pub const MAX_HISTORY_TURNS: usize = 3;
pub const MAX_QUESTION_CHARS: usize = 500;
pub const MAX_CONTEXT_BYTES: usize = 32 * 1024;
pub const MAX_ROWS_PER_READER: usize = 50;
pub const MAX_ANSWER_CHARS: usize = 8_000;
pub const MAX_FIGURES: usize = 20;
pub const MAX_CITATIONS: usize = 20;

/// Schéma de la réponse du modèle, en style `responseSchema`
/// Gemini : aucun `$ref`/`$defs` non inliné. Le `$defs` vide est
/// présent parce que le client HTTP existant n'envoie le schéma
/// que s'il peut l'inliner (`clients::inline_refs`) ; sans lui le
/// schéma serait silencieusement omis.
pub const COPILOT_SCHEMA: &str = r#"{
  "$defs": {},
  "type": "object",
  "properties": {
    "answer_markdown": { "type": "string" },
    "figures": {
      "type": "array",
      "items": {
        "type": "object",
        "properties": {
          "label": { "type": "string" },
          "value_xof": { "type": "string" },
          "source_id": { "type": "string" }
        },
        "required": ["label", "value_xof", "source_id"]
      }
    },
    "citations": {
      "type": "array",
      "items": {
        "type": "object",
        "properties": {
          "source_id": { "type": "string" },
          "label": { "type": "string" }
        },
        "required": ["source_id", "label"]
      }
    },
    "next_reads": {
      "type": "array",
      "items": {
        "type": "object",
        "properties": {
          "reader": { "type": "string" },
          "params": { "type": "object" }
        },
        "required": ["reader", "params"]
      }
    },
    "insufficient_data": { "type": "boolean" },
    "action_proposal": {
      "type": "object",
      "properties": {
        "task_id": { "type": "string" },
        "action": { "type": "string" },
        "rationale": { "type": "string" }
      },
      "required": ["task_id", "action", "rationale"]
    }
  },
  "required": ["answer_markdown", "figures", "citations", "next_reads", "insufficient_data"]
}"#;

/// Une figure citée par le modèle : montant XOF en chaîne entière
/// (jamais un flottant), vérifié à l'identique dans sa source.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Figure {
    pub label: String,
    pub value_xof: String,
    pub source_id: String,
}

/// Une citation du modèle : `source_id` fourni par le serveur.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Citation {
    pub source_id: String,
    pub label: String,
}

/// Une lecture demandée par le modèle, avant validation.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReadRequest {
    pub reader: String,
    #[serde(default)]
    pub params: Value,
}

/// Actions HITL proposables par le Copilot (#222) : vocabulaire
/// fermé de trois, sur une tâche ouverte du dossier courant.
/// Rien d'autre n'est proposable ni exécutable depuis une carte.
pub const ACTION_PROPOSALS: [&str; 3] =
    ["approve_hitl_task", "correct_hitl_task", "reject_hitl_task"];

/// Proposition d'action du modèle (#222) : un identifiant de
/// tâche, une action du vocabulaire fermé, une justification en
/// texte. Aucun compte, aucun montant, aucune ligne : tout champ
/// supplémentaire est refusé par `deny_unknown_fields` et par le
/// contrôle explicite de `parse_model_answer` (refus nommé).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ActionProposal {
    pub task_id: String,
    pub action: String,
    pub rationale: String,
}

/// Réponse brute du modèle, telle que le schéma la contraint.
/// Tout champ inconnu ou manquant rend la réponse inexploitable.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ModelAnswer {
    pub answer_markdown: String,
    pub figures: Vec<Figure>,
    pub citations: Vec<Citation>,
    pub next_reads: Vec<ReadRequest>,
    pub insufficient_data: bool,
    /// Proposition d'action optionnelle (#222) : absente = réponse
    /// en lecture pure, comme en #221.
    #[serde(default)]
    pub action_proposal: Option<ActionProposal>,
}

/// Parse strict de la sortie du modèle. Une sortie non conforme
/// au schéma est une erreur du modèle, jamais corrigée en silence.
pub fn parse_model_answer(raw: &str) -> Result<ModelAnswer, &'static str> {
    // Contrôle nommé de la proposition avant le parse strict : un
    // compte, un montant ou une ligne glissés dans la proposition
    // sont un refus `copilot_action_out_of_scope`, jamais un champ
    // filtré à l'affichage.
    if let Ok(value) = serde_json::from_str::<Value>(raw) {
        if let Some(proposal) = value.get("action_proposal") {
            if !proposal.is_null() {
                let Some(object) = proposal.as_object() else {
                    return Err("copilot_action_out_of_scope");
                };
                if object
                    .keys()
                    .any(|key| !matches!(key.as_str(), "task_id" | "action" | "rationale"))
                {
                    return Err("copilot_action_out_of_scope");
                }
            }
        }
    }
    let answer: ModelAnswer =
        serde_json::from_str(raw).map_err(|_| "model output does not match copilot schema")?;
    if let Some(proposal) = &answer.action_proposal {
        if !ACTION_PROPOSALS.contains(&proposal.action.as_str()) {
            return Err("copilot_action_out_of_scope");
        }
        let task_id = proposal.task_id.trim();
        if task_id.is_empty() || task_id.chars().count() > 128 || task_id.contains(char::is_control)
        {
            return Err("copilot_action_unknown_task");
        }
        if proposal.rationale.chars().count() > 500
            || !free_amounts(&proposal.rationale).is_empty()
            || !answer.figures.is_empty()
            || !answer.next_reads.is_empty()
        {
            // Justification avec montant libre, proposition
            // accompagnée d'une figure ou de lectures : hors
            // périmètre, refusée nommée.
            return Err("copilot_action_out_of_scope");
        }
    }
    if answer.answer_markdown.chars().count() > MAX_ANSWER_CHARS {
        return Err("model answer too long");
    }
    if answer.figures.len() > MAX_FIGURES || answer.citations.len() > MAX_CITATIONS {
        return Err("model answer has too many figures or citations");
    }
    Ok(answer)
}

/// Une source fournie au modèle par le serveur : identifiant,
/// lecteur d'origine et charge sérialisée. La charge est la seule
/// origine licite des montants cités.
#[derive(Clone, Debug)]
pub struct SourcePayload {
    pub source_id: String,
    pub reader: String,
    pub payload: Value,
}

/// Montants présents dans une charge : valeurs entières des clés
/// monétaires (`*_xof`, `debit`, `credit`), en chaîne ou en
/// nombre JSON entier. Les compteurs, années et points de base ne
/// sont pas des montants et ne valident aucune figure.
pub fn source_amounts(payload: &Value) -> BTreeSet<i64> {
    fn walk(value: &Value, out: &mut BTreeSet<i64>) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    let monetary = key.ends_with("_xof")
                        || key == "debit"
                        || key == "credit"
                        || key == "amount";
                    if monetary {
                        if let Some(amount) = parse_xof_value(child) {
                            out.insert(amount);
                        }
                    }
                    walk(child, out);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, out);
                }
            }
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(payload, &mut out);
    out
}

/// Chaîne entière signée ou entier JSON → i64. Tout le reste
/// (flottant, chaîne non entière) n'est pas un montant.
pub fn parse_xof_value(value: &Value) -> Option<i64> {
    match value {
        Value::String(text) => parse_xof_str(text),
        Value::Number(number) => number.as_i64(),
        _ => None,
    }
}

/// Chaîne entière signée stricte : `-?` puis chiffres, aucun
/// espace, aucun séparateur.
pub fn parse_xof_str(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<i64>().ok()
}

/// Montants « libres » détectés dans un texte : formes qui
/// désignent un montant plutôt qu'un compte, une date ou un
/// compteur — groupes de milliers (`54 000`, `1.000.000`),
/// décimales (`54000,00`), suffixe/préfixe XOF/FCFA, ou entier
/// d'au moins six chiffres. Un petit entier nu (compte `4451`,
/// année, nombre de tâches) n'est pas un montant.
pub fn free_amounts(text: &str) -> Vec<i64> {
    let chars: Vec<char> = text.chars().collect();
    let mut amounts = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let starts_number = chars[index].is_ascii_digit()
            || (chars[index] == '-'
                && chars.get(index + 1).is_some_and(|c| c.is_ascii_digit())
                && (index == 0 || !chars[index - 1].is_alphanumeric()));
        if !starts_number {
            index += 1;
            continue;
        }
        // Jeton numérique maximal : chiffres et séparateurs internes.
        let start = index;
        if chars[index] == '-' {
            index += 1;
        }
        while index < chars.len()
            && (chars[index].is_ascii_digit()
                || matches!(chars[index], ' ' | '\u{a0}' | '\u{202f}' | '.' | ','))
        {
            index += 1;
        }
        // Le jeton se termine sur un chiffre.
        let mut end = index;
        while end > start && !chars[end - 1].is_ascii_digit() {
            end -= 1;
        }
        let token: String = chars[start..end].iter().collect();
        let after: String = chars[end..].iter().take(8).collect();
        let before: String = chars[..start]
            .iter()
            .rev()
            .take(8)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if let Some(amount) = amount_like(&token, &before, &after) {
            amounts.push(amount);
        }
        index = end.max(start + 1);
    }
    amounts
}

fn amount_like(token: &str, before: &str, after: &str) -> Option<i64> {
    let negative = token.starts_with('-');
    let body = token.strip_prefix('-').unwrap_or(token);
    let currency_near = {
        let after = after.trim_start().to_uppercase();
        let before = before.trim_end().to_uppercase();
        after.starts_with("XOF")
            || after.starts_with("FCFA")
            || after.starts_with("F CFA")
            || before.ends_with("XOF")
            || before.ends_with("FCFA")
    };
    // Groupes de milliers : séparateur suivi d'exactement 3 chiffres.
    let grouped = {
        let parts: Vec<&str> = body.split([' ', '\u{a0}', '\u{202f}', '.', ',']).collect();
        parts.len() > 1
            && parts[0].len() <= 3
            && !parts[0].is_empty()
            && parts[1..].iter().all(|part| part.len() == 3)
            && parts
                .iter()
                .all(|part| part.bytes().all(|b| b.is_ascii_digit()))
    };
    // Décimale : séparateur suivi d'exactement 2 chiffres en fin.
    let decimal = {
        let compact: String = body
            .chars()
            .filter(|c| !matches!(c, ' ' | '\u{a0}' | '\u{202f}'))
            .collect();
        let bytes = compact.as_bytes();
        bytes.len() >= 4
            && matches!(bytes[bytes.len() - 3], b'.' | b',')
            && bytes[..bytes.len() - 3]
                .iter()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b','))
    };
    let digits: String = body.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let plain_long = !body.contains([' ', '\u{a0}', '\u{202f}', '.', ',']) && digits.len() >= 6;
    if !grouped && !decimal && !plain_long && !currency_near {
        return None;
    }
    // Décimale non nulle : ce n'est pas un montant XOF entier, mais
    // c'est bien un montant libre — le signaler avec sa partie
    // entière suffit à le refuser s'il n'est pas une figure.
    let value: i64 = digits.parse().ok()?;
    let value = if decimal { value / 100 } else { value };
    Some(if negative { -value } else { value })
}

/// Résultat de la validation d'une réponse finale.
#[derive(Clone, Debug, PartialEq)]
pub enum ValidatedAnswer {
    /// Réponse sourcée : citations et figures retenues.
    Answer {
        answer_markdown: String,
        figures: Vec<Figure>,
        citations: Vec<Citation>,
        /// Vrai si au moins une citation inconnue a été retirée.
        unverified_citations: bool,
        /// Vrai si au moins une figure inventée a été retirée.
        unverified_figures: bool,
        /// Proposition d'action validée au schéma (#222), ou
        /// absente. L'éligibilité est calculée par le serveur.
        action_proposal: Option<ActionProposal>,
    },
    /// Refus nommé qui remplace la réponse.
    Refusal { reason: &'static str },
}

/// Valide une réponse finale contre les sources fournies :
/// citations inconnues retirées, figures absentes de leur source
/// retirées, montant libre non validé → `COPILOT_AMOUNT_UNVERIFIED`,
/// aucune citation valide → `COPILOT_UNCITED`, données
/// insuffisantes déclarées → `COPILOT_INSUFFICIENT_DATA`.
pub fn validate_final_answer(answer: &ModelAnswer, sources: &[SourcePayload]) -> ValidatedAnswer {
    let known: BTreeSet<&str> = sources.iter().map(|s| s.source_id.as_str()).collect();
    let mut unverified_citations = false;
    let mut citations: Vec<Citation> = Vec::new();
    for citation in &answer.citations {
        if known.contains(citation.source_id.as_str()) {
            if !citations
                .iter()
                .any(|kept: &Citation| kept.source_id == citation.source_id)
            {
                citations.push(citation.clone());
            }
        } else {
            unverified_citations = true;
        }
    }
    let mut unverified_figures = false;
    let mut figures: Vec<Figure> = Vec::new();
    for figure in &answer.figures {
        let valid = parse_xof_str(&figure.value_xof).is_some_and(|amount| {
            sources
                .iter()
                .find(|source| source.source_id == figure.source_id)
                .is_some_and(|source| source_amounts(&source.payload).contains(&amount))
        }) && free_amounts(&figure.label)
            .iter()
            .all(|amount| parse_xof_str(&figure.value_xof) == Some(*amount));
        if valid {
            figures.push(figure.clone());
        } else {
            unverified_figures = true;
        }
    }
    let validated: BTreeSet<i64> = figures
        .iter()
        .filter_map(|figure| parse_xof_str(&figure.value_xof))
        .collect();
    if free_amounts(&answer.answer_markdown)
        .iter()
        .any(|amount| !validated.contains(amount))
    {
        return ValidatedAnswer::Refusal {
            reason: "COPILOT_AMOUNT_UNVERIFIED",
        };
    }
    if answer.insufficient_data {
        return ValidatedAnswer::Refusal {
            reason: "COPILOT_INSUFFICIENT_DATA",
        };
    }
    if citations.is_empty() {
        return ValidatedAnswer::Refusal {
            reason: "COPILOT_UNCITED",
        };
    }
    ValidatedAnswer::Answer {
        answer_markdown: answer.answer_markdown.clone(),
        figures,
        citations,
        unverified_citations,
        unverified_figures,
        action_proposal: answer.action_proposal.clone(),
    }
}

/// Motif interne d'une relance forcée (#224) : au tour 1, le
/// modèle répond sans demander de lecture alors qu'il ne cite
/// aucune source fournie — citation `src-N` inventée avant toute
/// lecture (`unknown_source_before_reads`, le cas préprod), aucune
/// citation (`uncited_before_reads`), ou données insuffisantes
/// déclarées sans avoir lu (`insufficient_before_reads`). Une
/// réponse directe citant `screen` sans source inconnue n'est
/// jamais relancée ; dès que `next_reads` est non vide, la
/// validation des lectures (et leurs refus nommés) décide, sans
/// relance. Au-delà du tour 1, jamais de relance : deux appels au
/// plus par question, relance comprise.
pub fn forced_reads_reason(answer: &ModelAnswer, turn: u8) -> Option<&'static str> {
    if turn != 1 || !answer.next_reads.is_empty() || answer.action_proposal.is_some() {
        // Une proposition d'action (#222) n'est jamais relancée :
        // la validation finale et l'éligibilité serveur décident.
        return None;
    }
    let unknown_source = answer
        .citations
        .iter()
        .any(|citation| citation.source_id != "screen")
        || answer
            .figures
            .iter()
            .any(|figure| figure.source_id != "screen");
    if unknown_source {
        return Some("unknown_source_before_reads");
    }
    if answer.insufficient_data {
        return Some("insufficient_before_reads");
    }
    if answer.citations.is_empty() {
        return Some("uncited_before_reads");
    }
    None
}

/// Vrai si le tour 1 doit être relancé une fois avec consigne de
/// lecture explicite (#224). Fonction pure, voir
/// [`forced_reads_reason`] pour les motifs.
pub fn needs_forced_reads(answer: &ModelAnswer, turn: u8) -> bool {
    forced_reads_reason(answer, turn).is_some()
}

/// Libellé français d'un lecteur, pour les citations et le résumé
/// d'une réponse synthétisée par le serveur.
pub fn reader_label(reader: &str) -> &'static str {
    match reader {
        "balance" => "Balance générale",
        "etats" => "États financiers",
        "tva" => "État TVA",
        "ecritures" => "Écritures du journal",
        "hitl" => "File de validation",
        "tiers" => "Fiche tiers",
        "exercices" => "Exercices",
        _ => "Données du dossier",
    }
}

fn humanize_key(key: &str) -> String {
    let stem = key.strip_suffix("_xof").unwrap_or(key);
    let mut label = stem.replace('_', " ");
    if let Some(first) = label.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    label
}

fn push_figure(figures: &mut Vec<Figure>, label: String, value: &Value, source_id: &str) {
    if figures.len() >= MAX_FIGURES {
        return;
    }
    let Some(amount) = parse_xof_value(value) else {
        return;
    };
    let label: String = label
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    // Un libellé portant un montant libre différent serait retiré
    // par la validation finale : repli sur le libellé sans la
    // partie libre n'est pas deviné, la figure est simplement
    // omise ici (la citation reste).
    if free_amounts(&label).iter().any(|free| *free != amount) {
        return;
    }
    let figure = Figure {
        label,
        value_xof: amount.to_string(),
        source_id: source_id.to_owned(),
    };
    if !figures.contains(&figure) {
        figures.push(figure);
    }
}

/// Figures déterministes d'une charge lue (#224) : totaux et
/// soldes présents à l'identique dans la charge, jamais calculés.
/// Pour la balance : totaux de période puis solde par compte
/// (solde final quand un à-nouveau le fournit). Pour les autres
/// lecteurs : montants `*_xof` de premier niveau et totaux
/// imbriqués bornés en profondeur. Plafond `MAX_FIGURES` global
/// appliqué par l'appelant via `figures` partagé.
fn source_figures(source: &SourcePayload, figures: &mut Vec<Figure>) {
    let payload = &source.payload;
    if source.reader == "balance" {
        for (key, label) in [
            ("total_debit_xof", "Total débit de la période"),
            ("total_credit_xof", "Total crédit de la période"),
        ] {
            if let Some(value) = payload.get(key) {
                push_figure(figures, label.to_owned(), value, &source.source_id);
            }
        }
        if let Some(accounts) = payload.get("accounts").and_then(Value::as_array) {
            for account in accounts {
                let code = account
                    .get("account_code")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let name = account.get("label").and_then(Value::as_str).unwrap_or("");
                let (value, suffix) = match account.get("final_balance_xof") {
                    Some(value) if !value.is_null() => (Some(value), "solde final"),
                    _ => (account.get("balance_xof"), "solde de la période"),
                };
                if let Some(value) = value {
                    let label = if name.trim().is_empty() {
                        format!("Compte {code} — {suffix}")
                    } else {
                        format!("Compte {code} {name} — {suffix}")
                    };
                    push_figure(figures, label, value, &source.source_id);
                }
            }
        }
        return;
    }
    fn walk(value: &Value, depth: usize, source_id: &str, figures: &mut Vec<Figure>) {
        if depth > 3 || figures.len() >= MAX_FIGURES {
            return;
        }
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    let monetary = key.ends_with("_xof");
                    let headline = depth == 0
                        || key.contains("total")
                        || key.contains("balance")
                        || key.contains("net");
                    if monetary && headline && !child.is_object() && !child.is_array() {
                        push_figure(figures, humanize_key(key), child, source_id);
                    } else {
                        walk(child, depth + 1, source_id, figures);
                    }
                }
            }
            Value::Array(items) => {
                // Les lignes de détail ne deviennent pas des figures
                // génériques : seuls les objets de tête comptent.
                if depth == 0 {
                    for item in items.iter().take(MAX_ROWS_PER_READER) {
                        walk(item, depth + 1, source_id, figures);
                    }
                }
            }
            _ => {}
        }
    }
    walk(payload, 0, &source.source_id, figures);
}

/// Réponse finale synthétisée par le serveur après une relance
/// forcée (#224) : le second appel a servi à demander les
/// lectures, il ne reste aucun appel pour composer — deux appels
/// au plus, relance comprise. Le texte est donc déterministe et
/// sans montant, les figures sont extraites à l'identique des
/// charges lues, et l'ensemble repasse par
/// [`validate_final_answer`] comme toute réponse du modèle :
/// aucun garde n'est affaibli. Sans source lue, la réponse est
/// `insufficient_data` et le refus nommé s'applique.
pub fn synthesized_answer(sources: &[SourcePayload]) -> ModelAnswer {
    let mut figures: Vec<Figure> = Vec::new();
    for source in sources {
        source_figures(source, &mut figures);
    }
    let citations: Vec<Citation> = sources
        .iter()
        .map(|source| Citation {
            source_id: source.source_id.clone(),
            label: reader_label(&source.reader).to_owned(),
        })
        .collect();
    let readers: Vec<&str> = sources.iter().map(|s| reader_label(&s.reader)).collect();
    let answer_markdown = if sources.is_empty() {
        "Aucune lecture du dossier n'a pu être effectuée pour répondre.".to_owned()
    } else if figures.is_empty() {
        format!(
            "Lectures effectuées dans le dossier : {}. Ouvrez l'écran cité pour le détail.",
            readers.join(", ")
        )
    } else {
        format!(
            "Lectures effectuées dans le dossier : {}. Les montants vérifiés sont dans les figures.",
            readers.join(", ")
        )
    };
    ModelAnswer {
        answer_markdown,
        figures,
        citations,
        next_reads: Vec::new(),
        insufficient_data: sources.is_empty(),
        action_proposal: None,
    }
}

/// Une lecture refusée, nommée, jamais exécutée.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RefusedRead {
    pub reader: String,
    pub reason: &'static str,
}

/// Date `YYYY-MM-DD` réelle.
pub fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let part =
        |range: std::ops::Range<usize>| value.get(range).and_then(|text| text.parse::<i64>().ok());
    let (Some(year), Some(month), Some(day)) = (part(0..4), part(5..7), part(8..10)) else {
        return false;
    };
    if !(1..=12).contains(&month) || day < 1 {
        return false;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    day <= days
}

/// Mois `YYYY-MM` réel.
pub fn valid_month(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 7
        && bytes[4] == b'-'
        && value[..4].bytes().all(|byte| byte.is_ascii_digit())
        && value[5..]
            .parse::<i64>()
            .is_ok_and(|month| (1..=12).contains(&month))
}

fn param_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

fn params_object(params: &Value) -> Option<&serde_json::Map<String, Value>> {
    match params {
        Value::Object(map) => Some(map),
        Value::Null => None,
        _ => None,
    }
}

/// Paramètres bornés par lecteur. Toute clé inconnue, tout type
/// inattendu et toute valeur hors bornes refusent la lecture :
/// rien n'est ignoré en silence, aucun paramètre ne vient du
/// texte du dossier.
fn valid_params(reader: &str, params: &Value) -> bool {
    let Some(map) = params_object(params) else {
        return params.is_null() && reader == "exercices";
    };
    let keys: BTreeSet<&str> = map.keys().map(String::as_str).collect();
    let only = |allowed: &[&str]| keys.iter().all(|key| allowed.contains(key));
    let date_range = |from: Option<&str>, to: Option<&str>| match (from, to) {
        (Some(from), Some(to)) => valid_date(from) && valid_date(to) && from <= to,
        _ => false,
    };
    let short_id = |value: Option<&str>| {
        value.is_some_and(|text| {
            !text.trim().is_empty()
                && text.chars().count() <= 128
                && !text.contains(char::is_control)
        })
    };
    match reader {
        "balance" => {
            only(&["from", "to"]) && date_range(param_str(params, "from"), param_str(params, "to"))
        }
        "etats" => {
            only(&["fiscal_year_id", "from", "to"])
                && match (
                    param_str(params, "fiscal_year_id"),
                    param_str(params, "from"),
                    param_str(params, "to"),
                ) {
                    (Some(id), None, None) => short_id(Some(id)),
                    (None, from, to) => date_range(from, to),
                    _ => false,
                }
        }
        "tva" => only(&["month"]) && param_str(params, "month").is_some_and(valid_month),
        "ecritures" => {
            only(&["from", "to", "account_code", "third_party_id", "status"])
                && match (param_str(params, "from"), param_str(params, "to")) {
                    (None, None) => true,
                    (from, to) => date_range(from, to),
                }
                && param_str(params, "account_code").map_or(true, |code| {
                    (1..=10).contains(&code.len()) && code.bytes().all(|byte| byte.is_ascii_digit())
                })
                && param_str(params, "third_party_id").map_or(true, |id| short_id(Some(id)))
                && param_str(params, "status").map_or(true, |status| {
                    matches!(status, "DRAFT" | "PENDING_HITL" | "POSTED" | "REJECTED")
                })
        }
        "hitl" => {
            only(&["status"])
                && param_str(params, "status")
                    .map_or(true, |status| matches!(status, "OPEN" | "BLOCKED"))
        }
        "tiers" => {
            only(&["third_party_id", "as_of"])
                && short_id(param_str(params, "third_party_id"))
                && param_str(params, "as_of").map_or(true, valid_date)
        }
        "exercices" => keys.is_empty(),
        _ => false,
    }
}

/// Valide les lectures demandées : liste fermée, paramètres
/// bornés, trois au plus, doublons exacts refusés. L'ordre du
/// modèle est conservé pour les lectures retenues ; les refus
/// sont nommés et listés, jamais exécutés.
pub fn validate_reads(requests: &[ReadRequest]) -> (Vec<ReadRequest>, Vec<RefusedRead>) {
    let mut accepted: Vec<ReadRequest> = Vec::new();
    let mut refused: Vec<RefusedRead> = Vec::new();
    for request in requests {
        let reader_label: String = request
            .reader
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        let reason = if !READERS.contains(&request.reader.as_str()) {
            Some("unknown_reader")
        } else if !valid_params(&request.reader, &request.params) {
            Some("invalid_params")
        } else if accepted.len() >= MAX_READS {
            Some("too_many_reads")
        } else if accepted
            .iter()
            .any(|kept| kept.reader == request.reader && kept.params == request.params)
        {
            Some("duplicate_read")
        } else {
            None
        };
        match reason {
            Some(reason) => refused.push(RefusedRead {
                reader: reader_label,
                reason,
            }),
            None => accepted.push(request.clone()),
        }
    }
    (accepted, refused)
}

/// Question et historique bornés (#221) : question non vide de
/// 500 caractères au plus, trois tours au plus, chacun de 500
/// caractères au plus, rôles fermés.
pub fn valid_question(question: &str) -> bool {
    let trimmed = question.trim();
    !trimmed.is_empty() && trimmed.chars().count() <= MAX_QUESTION_CHARS
}

pub fn valid_history(turns: &[(String, String)]) -> bool {
    turns.len() <= MAX_HISTORY_TURNS
        && turns.iter().all(|(role, content)| {
            matches!(role.as_str(), "user" | "assistant")
                && content.chars().count() <= MAX_QUESTION_CHARS
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn source() -> SourcePayload {
        SourcePayload {
            source_id: "src-1".to_owned(),
            reader: "balance".to_owned(),
            payload: json!({
                "accounts": [
                    {"account_code": "4451", "balance_xof": "54000"},
                    {"account_code": "701", "balance_xof": "-120000"}
                ],
                "total_debit_xof": "174000",
                "open_count": 3
            }),
        }
    }

    fn answer(markdown: &str) -> ModelAnswer {
        ModelAnswer {
            answer_markdown: markdown.to_owned(),
            figures: vec![],
            citations: vec![Citation {
                source_id: "src-1".to_owned(),
                label: "Balance".to_owned(),
            }],
            next_reads: vec![],
            insufficient_data: false,
            action_proposal: None,
        }
    }

    #[test]
    fn schema_is_gemini_style_without_uninlined_refs() {
        let schema: Value = serde_json::from_str(COPILOT_SCHEMA).expect("schema json");
        assert!(schema.get("$defs").is_some(), "inline_refs exige $defs");
        let text = COPILOT_SCHEMA;
        assert!(!text.contains("$ref"), "aucun $ref non inliné");
        for field in [
            "answer_markdown",
            "figures",
            "citations",
            "next_reads",
            "insufficient_data",
            "action_proposal",
        ] {
            assert!(schema["properties"].get(field).is_some(), "{field}");
        }
    }

    #[test]
    fn schema_accepted_and_refused() {
        let ok = parse_model_answer(
            r#"{"answer_markdown":"x","figures":[],"citations":[],"next_reads":[],"insufficient_data":false}"#,
        );
        assert!(ok.is_ok());
        // Champ manquant, champ inconnu, JSON invalide : refusés.
        assert!(parse_model_answer(r#"{"answer_markdown":"x"}"#).is_err());
        assert!(parse_model_answer(
            r#"{"answer_markdown":"x","figures":[],"citations":[],"next_reads":[],"insufficient_data":false,"action_proposal":{}}"#
        )
        .is_err());
        assert!(parse_model_answer(
            r#"{"answer_markdown":"x","figures":[],"citations":[],"next_reads":[],"insufficient_data":false,"inconnu":1}"#
        )
        .is_err());
        assert!(parse_model_answer("pas du json").is_err());
    }

    #[test]
    fn unknown_citation_removed_and_marked() {
        let mut model = answer("Réponse sourcée.");
        model.citations.push(Citation {
            source_id: "src-99".to_owned(),
            label: "Inventée".to_owned(),
        });
        match validate_final_answer(&model, &[source()]) {
            ValidatedAnswer::Answer {
                citations,
                unverified_citations,
                ..
            } => {
                assert_eq!(citations.len(), 1);
                assert!(unverified_citations);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn no_valid_citation_is_uncited_refusal() {
        let mut model = answer("Réponse sans source.");
        model.citations = vec![Citation {
            source_id: "src-99".to_owned(),
            label: "Inventée".to_owned(),
        }];
        assert_eq!(
            validate_final_answer(&model, &[source()]),
            ValidatedAnswer::Refusal {
                reason: "COPILOT_UNCITED"
            }
        );
        model.citations.clear();
        assert_eq!(
            validate_final_answer(&model, &[source()]),
            ValidatedAnswer::Refusal {
                reason: "COPILOT_UNCITED"
            }
        );
    }

    #[test]
    fn invented_figure_removed_real_figure_kept() {
        let mut model = answer("Voir le tableau des figures.");
        model.figures = vec![
            Figure {
                label: "TVA récupérable".to_owned(),
                value_xof: "54000".to_owned(),
                source_id: "src-1".to_owned(),
            },
            Figure {
                label: "Inventé".to_owned(),
                value_xof: "99999".to_owned(),
                source_id: "src-1".to_owned(),
            },
            // Un compteur de la charge n'est pas un montant.
            Figure {
                label: "Compteur déguisé".to_owned(),
                value_xof: "3".to_owned(),
                source_id: "src-1".to_owned(),
            },
        ];
        match validate_final_answer(&model, &[source()]) {
            ValidatedAnswer::Answer {
                figures,
                unverified_figures,
                ..
            } => {
                assert_eq!(figures.len(), 1);
                assert_eq!(figures[0].value_xof, "54000");
                assert!(unverified_figures);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn free_amount_in_markdown_is_named_refusal() {
        for markdown in [
            "Le solde est de 54 000 XOF.",
            "Le solde est de 54000 XOF.",
            "Total : 174000.",
            "Total : 1.000.000",
            "Montant 99 999,00",
        ] {
            let model = answer(markdown);
            assert_eq!(
                validate_final_answer(&model, &[source()]),
                ValidatedAnswer::Refusal {
                    reason: "COPILOT_AMOUNT_UNVERIFIED"
                },
                "{markdown}"
            );
        }
        // Le même montant, validé comme figure, peut être repris.
        let mut model = answer("Le solde est de 54 000 XOF, voir figure.");
        model.figures = vec![Figure {
            label: "Solde".to_owned(),
            value_xof: "54000".to_owned(),
            source_id: "src-1".to_owned(),
        }];
        assert!(matches!(
            validate_final_answer(&model, &[source()]),
            ValidatedAnswer::Answer { .. }
        ));
        // Comptes, dates et compteurs ne sont pas des montants.
        let model = answer("Compte 4451 au 2026-12-31 : 3 tâches ouvertes, TVA 18 %.");
        assert!(matches!(
            validate_final_answer(&model, &[source()]),
            ValidatedAnswer::Answer { .. }
        ));
    }

    #[test]
    fn insufficient_data_is_named_refusal() {
        let mut model = answer("Données insuffisantes.");
        model.insufficient_data = true;
        assert_eq!(
            validate_final_answer(&model, &[source()]),
            ValidatedAnswer::Refusal {
                reason: "COPILOT_INSUFFICIENT_DATA"
            }
        );
    }

    #[test]
    fn unknown_reader_and_bad_params_refused_without_execution() {
        let requests = vec![
            ReadRequest {
                reader: "sql".to_owned(),
                params: json!({"query": "SELECT * FROM journal_entries"}),
            },
            ReadRequest {
                reader: "balance".to_owned(),
                params: json!({"from": "2026-13-01", "to": "2026-12-31"}),
            },
            ReadRequest {
                reader: "balance".to_owned(),
                params: json!({"from": "2026-01-01", "to": "2026-12-31", "tenant_id": "autre"}),
            },
            ReadRequest {
                reader: "tva".to_owned(),
                params: json!({"month": "2026-12"}),
            },
        ];
        let (accepted, refused) = validate_reads(&requests);
        assert_eq!(accepted.len(), 1);
        assert_eq!(accepted[0].reader, "tva");
        assert_eq!(
            refused
                .iter()
                .map(|r| (r.reader.as_str(), r.reason))
                .collect::<Vec<_>>(),
            vec![
                ("sql", "unknown_reader"),
                ("balance", "invalid_params"),
                ("balance", "invalid_params"),
            ]
        );
    }

    #[test]
    fn reads_capped_at_three_and_duplicates_refused() {
        let read = |month: &str| ReadRequest {
            reader: "tva".to_owned(),
            params: json!({"month": month}),
        };
        let (accepted, refused) = validate_reads(&[
            read("2026-10"),
            read("2026-11"),
            read("2026-12"),
            read("2026-09"),
            read("2026-10"),
        ]);
        assert_eq!(accepted.len(), 3);
        assert_eq!(refused.len(), 2);
        assert_eq!(refused[0].reason, "too_many_reads");
        assert_eq!(refused[1].reason, "too_many_reads");
        let (accepted, refused) = validate_reads(&[read("2026-10"), read("2026-10")]);
        assert_eq!(accepted.len(), 1);
        assert_eq!(refused[0].reason, "duplicate_read");
    }

    #[test]
    fn each_reader_params_bounded() {
        let ok = |reader: &str, params: Value| {
            validate_reads(&[ReadRequest {
                reader: reader.to_owned(),
                params,
            }])
            .0
            .len()
                == 1
        };
        assert!(ok(
            "balance",
            json!({"from": "2026-01-01", "to": "2026-12-31"})
        ));
        assert!(!ok(
            "balance",
            json!({"from": "2026-12-31", "to": "2026-01-01"})
        ));
        assert!(ok("etats", json!({"fiscal_year_id": "fy-1"})));
        assert!(ok(
            "etats",
            json!({"from": "2026-01-01", "to": "2026-12-31"})
        ));
        assert!(!ok(
            "etats",
            json!({"fiscal_year_id": "fy-1", "from": "2026-01-01", "to": "2026-12-31"})
        ));
        assert!(ok(
            "ecritures",
            json!({"account_code": "4451", "status": "POSTED"})
        ));
        assert!(!ok("ecritures", json!({"account_code": "4451; DROP"})));
        assert!(!ok("ecritures", json!({"status": "TOUT"})));
        assert!(ok("hitl", json!({"status": "OPEN"})));
        assert!(!ok("hitl", json!({"status": "APPROVED"})));
        assert!(ok("tiers", json!({"third_party_id": "tp-1"})));
        assert!(!ok("tiers", json!({})));
        assert!(ok("exercices", json!({})));
        assert!(!ok("exercices", json!({"tenant_id": "autre"})));
    }

    #[test]
    fn action_proposal_schema_accepted_and_refused_named() {
        let base = |proposal: &str| {
            format!(
                r#"{{"answer_markdown":"x","figures":[],"citations":[],"next_reads":[],"insufficient_data":false,"action_proposal":{proposal}}}"#
            )
        };
        for action in ACTION_PROPOSALS {
            let parsed = parse_model_answer(&base(&format!(
                r#"{{"task_id":"task-1","action":"{action}","rationale":"En attente de validation."}}"#
            )))
            .expect("proposition valide");
            assert_eq!(parsed.action_proposal.expect("proposition").action, action);
        }
        // Absente ou nulle : réponse en lecture pure (#221).
        assert!(parse_model_answer(
            r#"{"answer_markdown":"x","figures":[],"citations":[],"next_reads":[],"insufficient_data":false}"#
        )
        .expect("sans proposition")
        .action_proposal
        .is_none());
        assert!(parse_model_answer(&base("null"))
            .expect("proposition nulle")
            .action_proposal
            .is_none());
        // Action hors vocabulaire, compte, montant, ligne :
        // refus nommé hors périmètre, jamais filtré.
        for proposal in [
            r#"{"task_id":"task-1","action":"post_entry","rationale":"x"}"#,
            r#"{"task_id":"task-1","action":"approve_hitl_task","rationale":"x","account_code":"602"}"#,
            r#"{"task_id":"task-1","action":"approve_hitl_task","rationale":"x","amount_xof":"10000"}"#,
            r#"{"task_id":"task-1","action":"correct_hitl_task","rationale":"x","lines":[]}"#,
            r#"{"task_id":"task-1","action":"approve_hitl_task","rationale":"Approuver 10 000 XOF."}"#,
        ] {
            assert_eq!(
                parse_model_answer(&base(proposal)),
                Err("copilot_action_out_of_scope"),
                "{proposal}"
            );
        }
        // task_id vide : refus nommé tâche inconnue.
        assert_eq!(
            parse_model_answer(&base(
                r#"{"task_id":"  ","action":"approve_hitl_task","rationale":"x"}"#
            )),
            Err("copilot_action_unknown_task")
        );
        // Proposition accompagnée d'une figure ou de lectures.
        assert_eq!(
            parse_model_answer(
                r#"{"answer_markdown":"x","figures":[{"label":"T","value_xof":"10000","source_id":"src-1"}],"citations":[],"next_reads":[],"insufficient_data":false,"action_proposal":{"task_id":"task-1","action":"approve_hitl_task","rationale":"x"}}"#
            ),
            Err("copilot_action_out_of_scope")
        );
        assert_eq!(
            parse_model_answer(
                r#"{"answer_markdown":"x","figures":[],"citations":[],"next_reads":[{"reader":"hitl","params":{}}],"insufficient_data":false,"action_proposal":{"task_id":"task-1","action":"approve_hitl_task","rationale":"x"}}"#
            ),
            Err("copilot_action_out_of_scope")
        );
    }

    #[test]
    fn question_and_history_bounds() {
        assert!(valid_question("Quel est le solde TVA ?"));
        assert!(!valid_question("   "));
        assert!(!valid_question(&"x".repeat(501)));
        assert!(valid_question(&"x".repeat(500)));
        let turn = |role: &str, len: usize| (role.to_owned(), "x".repeat(len));
        assert!(valid_history(&[turn("user", 10), turn("assistant", 500)]));
        assert!(!valid_history(&[
            turn("user", 1),
            turn("assistant", 1),
            turn("user", 1),
            turn("assistant", 1),
        ]));
        assert!(!valid_history(&[turn("system", 1)]));
        assert!(!valid_history(&[turn("user", 501)]));
    }

    #[test]
    fn forced_reads_only_turn_one_without_valid_source() {
        // Cas préprod : citation src-1 inventée avant toute lecture.
        let mut model = answer("Le solde est dans les figures.");
        assert_eq!(
            forced_reads_reason(&model, 1),
            Some("unknown_source_before_reads")
        );
        assert!(needs_forced_reads(&model, 1));
        // Aucune citation, ou insuffisant sans avoir lu.
        model.citations.clear();
        assert_eq!(forced_reads_reason(&model, 1), Some("uncited_before_reads"));
        model.insufficient_data = true;
        assert_eq!(
            forced_reads_reason(&model, 1),
            Some("insufficient_before_reads")
        );
        // Figure citant une source inconnue, même avec l'écran.
        model.insufficient_data = false;
        model.citations = vec![Citation {
            source_id: "screen".to_owned(),
            label: "Écran".to_owned(),
        }];
        model.figures = vec![Figure {
            label: "Solde".to_owned(),
            value_xof: "54000".to_owned(),
            source_id: "src-1".to_owned(),
        }];
        assert_eq!(
            forced_reads_reason(&model, 1),
            Some("unknown_source_before_reads")
        );
        // Réponse directe sourcée par l'écran : pas de relance.
        model.figures.clear();
        assert_eq!(forced_reads_reason(&model, 1), None);
        // Lectures demandées (même invalides) : pas de relance, les
        // refus de validation sont nommés et affichés.
        model.citations.clear();
        model.next_reads = vec![ReadRequest {
            reader: "balance".to_owned(),
            params: json!({"from": "2026-12-31", "to": "2026-01-01"}),
        }];
        assert_eq!(forced_reads_reason(&model, 1), None);
        // Proposition d'action (#222) : pas de relance, même sans
        // citation — validation et éligibilité décident.
        model.next_reads.clear();
        model.citations.clear();
        model.action_proposal = Some(ActionProposal {
            task_id: "task-1".to_owned(),
            action: "approve_hitl_task".to_owned(),
            rationale: "En attente.".to_owned(),
        });
        assert_eq!(forced_reads_reason(&model, 1), None);
        model.action_proposal = None;
        // Tour 2 : jamais de relance, deux appels au plus.
        model.next_reads.clear();
        model.citations = vec![Citation {
            source_id: "src-1".to_owned(),
            label: "Balance".to_owned(),
        }];
        assert_eq!(forced_reads_reason(&model, 2), None);
        assert!(!needs_forced_reads(&model, 2));
    }

    #[test]
    fn synthesized_answer_figures_from_payload_and_validated() {
        let balance = SourcePayload {
            source_id: "src-1".to_owned(),
            reader: "balance".to_owned(),
            payload: json!({
                "accounts": [
                    {"account_code": "411", "label": "Clients", "total_debit_xof": "59000",
                     "total_credit_xof": "0", "balance_xof": "59000",
                     "final_balance_xof": null},
                    {"account_code": "4431", "label": "TVA facturée", "total_debit_xof": "0",
                     "total_credit_xof": "9000", "balance_xof": "-9000",
                     "final_balance_xof": "-9000"}
                ],
                "total_debit_xof": "59000",
                "total_credit_xof": "59000"
            }),
        };
        let synthesized = synthesized_answer(std::slice::from_ref(&balance));
        assert!(free_amounts(&synthesized.answer_markdown).is_empty());
        let values: Vec<(&str, &str)> = synthesized
            .figures
            .iter()
            .map(|f| (f.label.as_str(), f.value_xof.as_str()))
            .collect();
        assert_eq!(
            values,
            vec![
                ("Total débit de la période", "59000"),
                ("Total crédit de la période", "59000"),
                ("Compte 411 Clients — solde de la période", "59000"),
                ("Compte 4431 TVA facturée — solde final", "-9000"),
            ]
        );
        // Même garde que le modèle : réponse sourcée, rien retiré.
        match validate_final_answer(&synthesized, std::slice::from_ref(&balance)) {
            ValidatedAnswer::Answer {
                figures,
                citations,
                unverified_citations,
                unverified_figures,
                ..
            } => {
                assert_eq!(figures.len(), 4);
                assert_eq!(citations[0].label, "Balance générale");
                assert!(!unverified_citations && !unverified_figures);
            }
            other => panic!("{other:?}"),
        }
        // Sans source lue : refus nommé, pas de réponse inventée.
        let empty = synthesized_answer(&[]);
        assert_eq!(
            validate_final_answer(&empty, &[]),
            ValidatedAnswer::Refusal {
                reason: "COPILOT_INSUFFICIENT_DATA"
            }
        );
    }
}
