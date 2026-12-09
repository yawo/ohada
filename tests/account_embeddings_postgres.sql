BEGIN;

INSERT INTO accounts (code, label, class, normal_balance)
VALUES
  ('99901', 'FAKE fixture account 1', 9, 'DEBIT'),
  ('99902', 'FAKE fixture account 2', 9, 'DEBIT'),
  ('99903', 'FAKE fixture account 3', 9, 'DEBIT');

WITH codes(code) AS (
  VALUES ('99901'), ('99902'), ('99903')
),
dimensions AS (
  SELECT code, dimension,
         CASE
           WHEN code = '99901' AND dimension = 1 THEN '1'
           WHEN code = '99902' AND dimension = 1 THEN '0.8'
           WHEN code = '99902' AND dimension = 2 THEN '0.6'
           WHEN code = '99903' AND dimension = 2 THEN '1'
           ELSE '0'
         END AS value
  FROM codes CROSS JOIN generate_series(1, 1024) AS dims(dimension)
),
vectors AS (
  SELECT code, ('[' || string_agg(value, ',' ORDER BY dimension) || ']')::vector AS embedding
  FROM dimensions
  GROUP BY code
)
INSERT INTO account_embeddings (account_code, embedding, model, model_version)
SELECT code, embedding, 'fake-test-model', 'fake-test-version'
FROM vectors;

DO $$
DECLARE
  top_codes TEXT[];
BEGIN
  SELECT array_agg(code ORDER BY distance)
  INTO top_codes
  FROM (
    SELECT account_code AS code, embedding <=> (
      SELECT embedding FROM account_embeddings WHERE account_code = '99901'
    ) AS distance
    FROM account_embeddings
    ORDER BY distance
    LIMIT 2
  ) AS ranked;

  IF top_codes <> ARRAY['99901', '99902'] THEN
    RAISE EXCEPTION 'unexpected fake Top-2 account codes: %', top_codes;
  END IF;

  BEGIN
    INSERT INTO account_embeddings (account_code, embedding, model, model_version)
    VALUES ('99901', '[1, 0, 0]'::vector, 'fake-test-model', 'fake-test-version');
    RAISE EXCEPTION 'pgvector accepted an embedding with the wrong dimension';
  EXCEPTION
    WHEN SQLSTATE '22000' THEN NULL;
  END;
END $$;

ROLLBACK;
