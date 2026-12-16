# SOFTWARE VALA / AYRA AI

Fresh Rust workspace for the AYRA AI control plane.

## Components

- `backend`: Axum + Tokio, SQLite, Argon2, secure sessions, CSRF, rate limiting, RBAC, audit logs, Boss approvals, CEO runtime registry, tenants, and users.
- `frontend`: Leptos + WASM Super Admin, Boss Approval, CEO Control, Tenants & Roles, and honest placeholders for later modules.
- `shared`: API contracts shared by backend and frontend.

## Secure bootstrap

The first Super Admin is created once through `POST /api/auth/setup`. The server requires `AYRAAI_BOOTSTRAP_TOKEN` to be set to a high-entropy one-time token. The endpoint is disabled after the first account exists.

## Runtime checks

CEO status is determined from real probes. Ollama uses `AYRA_OLLAMA_URL` and `AYRA_OLLAMA_MODEL`; `AYRAAI_OPENHANDS_URL`, `AYRAAI_AGENT_ZERO_URL`, and `AYRAAI_BROWSER_URL` configure optional endpoints. Missing configuration is reported as `not_configured`; failed probes are `unavailable`.

## Build

```sh
cargo test --workspace
cargo build --release -p ayraai-backend
cd frontend && trunk build --release --no-sri
```

## Runtime

The backend reads `AYRAAI_DATABASE_PATH`, `AYRAAI_BIND_ADDR`, and `AYRAAI_BOOTSTRAP_TOKEN`. Production runs on `127.0.0.1:8080` behind Nginx with `/api` proxying and SPA fallback.