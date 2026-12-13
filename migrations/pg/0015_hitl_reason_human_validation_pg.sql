-- #92 : raison HUMAN_VALIDATION_REQUIRED (validation systematique des
-- propositions IA, meme a confiance elevee). PostgreSQL : remplacement
-- du CHECK sur reason_code (nom auto-genere retrouve dynamiquement).
DO $$
DECLARE constraint_name TEXT;
BEGIN
  SELECT conname INTO constraint_name
  FROM pg_constraint
  WHERE conrelid = 'hitl_reasons'::regclass
    AND contype = 'c'
    AND pg_get_constraintdef(oid) LIKE '%reason_code%';
  IF constraint_name IS NOT NULL THEN
    EXECUTE format('ALTER TABLE hitl_reasons DROP CONSTRAINT %I', constraint_name);
  END IF;
END $$;
ALTER TABLE hitl_reasons ADD CONSTRAINT hitl_reasons_reason_code_check
  CHECK (reason_code IN (
    'LOW_CONFIDENCE',
    'MISSING_E_INVOICE',
    'SUPPLIER_UNKNOWN_NO_TAX_ID',
    'TAX_ATTESTATION_EXPIRED',
    'AMOUNT_OVER_THRESHOLD',
    'UNVERIFIED_TAX_RULE',
    'ACCOUNT_NOT_IN_CANDIDATES',
    'PROPOSAL_UNBALANCED',
    'MOBILE_MONEY_SPLIT_UNCERTAIN',
    'EXTRACTION_INCONSISTENT',
    'HUMAN_VALIDATION_REQUIRED'
  ));
