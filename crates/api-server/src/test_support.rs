//! Support de test du scénario pilote Togo fictif (#114).
//!
//! Compilé uniquement sous `cfg(test)` ou la feature `test-support`
//! (activée par la dev-dependency du crate sur lui-même, donc par
//! les tests d'intégration `tests/pg_smoke.rs`) : le binaire de
//! production ne contient ni ces mocks ni cette feature.
//!
//! Seuls l'OCR et l'IA sont simulés, aux frontières providers
//! (Jev/Gemini/imputation) ; l'API OHADA, le routeur et les
//! migrations restent réels. Les réponses mockées sont les
//! fixtures fictives de `fixtures/pilot-togo/`.
//!
//! Note : les tests unitaires de `lib.rs` gardent leurs propres
//! copies historiques de ces mocks (scénario SQLite #124 et
//! harnais navigateur #128, inchangés) ; ce module sert au rejeu
//! PostgreSQL 17 (`pg_smoke_pilot_togo_postgres_end_to_end`), qui
//! ne peut pas atteindre les helpers privés de `lib.rs`.

use crate::ingestion::Ingestion;
use crate::suggestions::SuggestionStage;
use std::path::PathBuf;
use std::sync::Arc;

const PILOT_TOGO_INVOICE_EXTRACTION: &str =
    include_str!("../../../fixtures/pilot-togo/invoice-extraction.json");
const PILOT_TOGO_STATEMENT_EXTRACTION: &str =
    include_str!("../../../fixtures/pilot-togo/statement-extraction.json");

fn pilot_pages_contain(pages: &[Vec<u8>], marker: &str) -> bool {
    pages
        .iter()
        .any(|page| String::from_utf8_lossy(page).contains(marker))
}

struct PilotTogoJev;

impl ai_pipeline::JevClient for PilotTogoJev {
    fn triage(
        &self,
        document: &ai_pipeline::DocumentInput,
    ) -> Result<ai_pipeline::JevTriage, ai_pipeline::PipelineError> {
        let document_type = if pilot_pages_contain(&document.pages, "114 STATEMENT") {
            ai_pipeline::DocumentType::BankStatement
        } else {
            ai_pipeline::DocumentType::PurchaseInvoice
        };
        Ok(ai_pipeline::JevTriage {
            is_accounting_document: true,
            document_type: Some(document_type),
            complexity: Some(ai_pipeline::DocumentComplexity::Simple),
            document_subtype: None,
        })
    }
}

struct PilotTogoGemini;

impl ai_pipeline::GeminiClient for PilotTogoGemini {
    fn extract(
        &self,
        request: ai_pipeline::GeminiRequest<'_>,
    ) -> Result<String, ai_pipeline::PipelineError> {
        if pilot_pages_contain(request.pages, "114 STATEMENT") {
            Ok(PILOT_TOGO_STATEMENT_EXTRACTION.to_owned())
        } else {
            Ok(PILOT_TOGO_INVOICE_EXTRACTION.to_owned())
        }
    }
}

/// Provider d'imputation fixture : confiance 9999, compte 604
/// choisi parmi les candidats. Même comportement que le mock des
/// tests unitaires : la proposition doit quand même partir en
/// revue humaine (100 % HITL), jamais être comptabilisée seule.
struct FixtureSuggestionProvider(core_accounting::EmbeddingModel, &'static str);

impl core_accounting::EmbeddingProvider for FixtureSuggestionProvider {
    fn model(&self) -> &core_accounting::EmbeddingModel {
        &self.0
    }
    fn embed(&self, _: &str) -> Result<Vec<f32>, core_accounting::EmbeddingError> {
        Ok(vec![0.125; core_accounting::ACCOUNT_EMBEDDING_DIMENSION])
    }
}

impl ai_pipeline::imputation::JevImputationClient for FixtureSuggestionProvider {
    fn model_name(&self) -> &str {
        "mock-gemini"
    }
    fn choice(
        &self,
        _: &'static str,
        _: &str,
        _: &str,
        candidates: &[core_accounting::Candidate],
    ) -> Result<ai_pipeline::imputation::JevChoice, ai_pipeline::imputation::ImputationError> {
        assert_eq!(
            candidates
                .iter()
                .map(|c| c.code.as_str())
                .collect::<Vec<_>>(),
            ["604"]
        );
        Ok(ai_pipeline::imputation::JevChoice {
            selected_account: Some("604".into()),
            rationale: "Choix de test".into(),
            product_category_hint: None,
        })
    }
    fn score(
        &self,
        _: &'static str,
        extraction: &serde_json::Value,
        choices: &[ai_pipeline::imputation::ImputationChoice],
    ) -> Result<ai_pipeline::imputation::JevScore, ai_pipeline::imputation::ImputationError> {
        assert!(extraction["supplier"].get("name").is_none());
        assert_eq!(extraction["tenant_country"], self.1);
        Ok(ai_pipeline::imputation::JevScore {
            line_confidence_bp: choices
                .iter()
                .map(|c| ai_pipeline::imputation::LineConfidence {
                    line_ref: c.line_ref.clone(),
                    confidence_bp: 9999,
                })
                .collect(),
            overall_confidence_bp: 9999,
            tax_risk_flags: Vec::new(),
            needs_human_review: false,
            review_reason: None,
        })
    }
}

fn suggestion_stage(
    country: &'static str,
) -> anyhow::Result<Arc<SuggestionStage<FixtureSuggestionProvider, FixtureSuggestionProvider>>> {
    let provider = FixtureSuggestionProvider(
        core_accounting::EmbeddingModel {
            name: core_accounting::GEMINI_EMBEDDING_MODEL.into(),
            version: "test".into(),
        },
        country,
    );
    let catalog = core_accounting::JsonAccountCatalog::from_json(
        r#"{
        "schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
        {"code":"604","label":"Achats fictifs","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}},
        {"code":"631","label":"Non postable","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":false,"source":{"page":"1"}},
        {"code":"701","label":"Ventes fictives","class":7,"normal_balance":"CREDIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
        ]}"#,
    )?;
    let index = catalog
        .accounts()
        .iter()
        .map(|account| ai_pipeline::imputation::AccountEmbeddingRecord {
            account_code: account.code.as_str().into(),
            embedding: vec![0.125; 1024],
            model: provider.0.clone(),
        })
        .collect();
    let provider = Arc::new(provider);
    Ok(Arc::new(SuggestionStage::new(
        provider.clone(),
        provider,
        catalog,
        index,
    )))
}

/// Ingestion pilote Togo : providers OCR/IA mockés sur les
/// fixtures fictives, entry stage réel de suggestion (proposition
/// -> PENDING_HITL + tâche HITL, #91/#92).
pub fn pilot_togo_ingestion(storage_dir: PathBuf) -> anyhow::Result<Ingestion> {
    Ok(Ingestion {
        storage_dir,
        jev: Arc::new(PilotTogoJev),
        gemini: Arc::new(PilotTogoGemini),
        entry_stage: suggestion_stage("TG")?,
        pack_resolver: None,
        extraction_version: crate::ingestion::ExtractionVersion::V1,
    })
}

/// Fournisseur OIDC fictif (#163) pour le rejeu PostgreSQL : même
/// frontière que Google, identité fictive, PKCE vérifié. Le binaire
/// de production ne contient pas ce module.
struct FakeOidcProvider {
    issuer: String,
    subject: String,
    email: String,
    challenge: std::sync::Mutex<Option<String>>,
}

impl crate::auth::OidcProvider for FakeOidcProvider {
    fn authorization_url<'a>(
        &'a self,
        state: &'a str,
        nonce: &'a str,
        pkce_verifier: &'a str,
    ) -> crate::auth::BoxFuture<'a, Result<String, crate::auth::OidcError>> {
        Box::pin(async move {
            let challenge = openidconnect::PkceCodeChallenge::from_code_verifier_sha256(
                &openidconnect::PkceCodeVerifier::new(pkce_verifier.to_owned()),
            );
            *self.challenge.lock().expect("lock") = Some(challenge.as_str().to_owned());
            Ok(format!(
                "{}/authorize?response_type=code&scope=openid%20email\
                 &response_mode=form_post&state={state}&nonce={nonce}\
                 &code_challenge={}&code_challenge_method=S256",
                self.issuer,
                challenge.as_str()
            ))
        })
    }

    fn exchange_code<'a>(
        &'a self,
        code: &'a str,
        pkce_verifier: &'a str,
        _nonce: &'a str,
    ) -> crate::auth::BoxFuture<'a, Result<crate::auth::VerifiedIdentity, crate::auth::OidcError>>
    {
        Box::pin(async move {
            let challenge = openidconnect::PkceCodeChallenge::from_code_verifier_sha256(
                &openidconnect::PkceCodeVerifier::new(pkce_verifier.to_owned()),
            );
            if code != "good"
                || self.challenge.lock().expect("lock").as_deref() != Some(challenge.as_str())
            {
                return Err(crate::auth::OidcError);
            }
            Ok(crate::auth::VerifiedIdentity {
                issuer: self.issuer.clone(),
                subject: self.subject.clone(),
                email: self.email.clone(),
            })
        })
    }
}

/// État avec connexion Google simulée (#163, tests uniquement).
pub fn with_fake_google_auth(
    state: crate::AppState,
    issuer: &str,
    subject: &str,
    email: &str,
    public_origin: &str,
) -> crate::AppState {
    let config = crate::auth::GoogleAuthConfig {
        issuer: issuer.to_owned(),
        client_id: "client-test".to_owned(),
        client_secret: "secret-test".to_owned(),
        public_origin: public_origin.to_owned(),
        session_ttl_seconds: 14_400,
    };
    state.with_browser_auth(crate::auth::BrowserAuth::with_provider(
        config,
        Arc::new(FakeOidcProvider {
            issuer: issuer.to_owned(),
            subject: subject.to_owned(),
            email: email.to_owned(),
            challenge: std::sync::Mutex::new(None),
        }),
    ))
}
