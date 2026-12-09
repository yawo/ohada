CREATE VIRTUAL TABLE account_embeddings USING vec0(
  account_code TEXT PRIMARY KEY REFERENCES accounts(code),
  embedding float[1024],
  +model TEXT NOT NULL,
  +model_version TEXT NOT NULL
);
