# syntax=docker/dockerfile:1
# ohada api-server — image de production (Cloud Run).
#
# Choix de l'image finale : Debian slim (bookworm, glibc).
# Un binaire statique musl a ete ecarte : les dependances Rust compilent
# pour x86_64-unknown-linux-musl, mais un binaire statique musl ne peut pas
# charger l'extension sqlite-vec (vec0.so, liee a glibc), necessaire a la
# migration 0006 sur SQLite. L'image slim charge cette extension et applique
# donc l'integralite des migrations au demarrage, y compris 0006.
# En production (Cloud Run, PostgreSQL 17 + pgvector), la migration 0006
# n'utilise pas sqlite-vec : `CREATE EXTENSION vector` cote PostgreSQL.
#
# L'image ne contient aucun secret : DATABASE_URL, API_TOKEN_HASH_KEY,
# JEV_API_KEY et GEMINI_API_KEY arrivent par l'environnement (Secret
# Manager en production, voir README).

# ---- frontend ------------------------------------------------------------
# Build Vite (Node 22, version CI) : dist/ est servi par le service API
# lui-meme (meme origine, zero CORS). Aucune URL d'API figee au build :
# le client appelle la meme origine en production.
FROM node:22-bookworm-slim AS frontend

WORKDIR /frontend

COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci --no-audit --no-fund

COPY frontend ./
RUN npm run build

# ---- build ---------------------------------------------------------------
FROM rust:1.100-bookworm AS build

WORKDIR /app

# sqlite-vec (extension vec0, migration 0006 sur SQLite) : le paquet pip
# fournit vec0.so, copie dans l'image finale a un chemin fixe.
RUN apt-get update \
    && apt-get install -y --no-install-recommends python3 python3-pip \
    && rm -rf /var/lib/apt/lists/* \
    && pip install --break-system-packages sqlite-vec==0.1.9 \
    && python3 -c "import pathlib, shutil, sqlite_vec; shutil.copy(pathlib.Path(sqlite_vec.__file__).parent / 'vec0.so', '/usr/local/lib/vec0.so')"

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
COPY migrations ./migrations
COPY specs ./specs
COPY prompts ./prompts
# Country Packs CI/TG embarques dans le binaire (include_str!/include_bytes!
# dans core-accounting::country_pack::resolver) : requis a la compilation.
COPY country-packs ./country-packs

RUN cargo build --release --locked -p api-server

# ---- runtime -------------------------------------------------------------
FROM debian:bookworm-slim

# Certificats racine : reqwest (rustls) les lit dans le magasin systeme
# pour Jev et Gemini.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

RUN groupadd -r ohada && useradd -r -g ohada -u 10001 ohada \
    && mkdir -p /var/lib/ohada/storage \
    && chown -R ohada:ohada /var/lib/ohada

COPY --from=build /app/target/release/api-server /usr/local/bin/api-server
COPY --from=build /usr/local/lib/vec0.so /usr/local/lib/vec0.so
# Catalogue SYSCOHADA embarque (research-validated, voir docs/catalogue-sources.md).
# Le snapshot embeddings (index.json) est genere par le job Cloud Run
# ohada-build-index et monte depuis GCS ; son hash doit correspondre a ce fichier.
COPY specs/syscohada_accounts.json /app/specs/syscohada_accounts.json
# Frontend statique servi par l'API (fallback SPA, voir router).
COPY --from=frontend /frontend/dist /app/frontend/dist

USER ohada

# Cloud Run injecte PORT (8080 par defaut) ; le serveur ecoute alors sur
# 0.0.0.0:PORT. API_BIND_ADDR reste prioritaire si definie.
ENV PORT=8080 \
    SQLITE_VEC_PATH=/usr/local/lib/vec0.so \
    STORAGE_DIR=/var/lib/ohada/storage \
    OHADA_VERTEX_CATALOG_PATH=/app/specs/syscohada_accounts.json \
    FRONTEND_DIST_DIR=/app/frontend/dist

EXPOSE 8080

ENTRYPOINT ["/usr/local/bin/api-server"]
