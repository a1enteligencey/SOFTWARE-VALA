# SOFTWARE VALA / AYRA AI

Fresh Rust workspace for the AYRA AI control plane.

## Components

- `backend`: Axum + Tokio API, SQLite persistence, Argon2 password hashing, secure sessions, CSRF, rate limiting, RBAC, and audit logs.
- `frontend`: Leptos + WASM Super Admin setup/login/dashboard.
- `shared`: API contracts shared by backend and frontend.

## Secure bootstrap

The first Super Admin is created once through `POST /api/auth/setup`. The server requires `AYRAAI_BOOTSTRAP_TOKEN` to be set to a high-entropy one-time token. The endpoint is disabled after the first account exists. The token and generated credentials are stored only in root-readable files on the VPS and are never exposed in the UI or logs.

## Build

```sh
cargo test --workspace
cargo build --release -p ayraai-backend
cd frontend && trunk build --release
```

## Runtime

The backend reads `AYRAAI_DATABASE_PATH`, `AYRAAI_BIND_ADDR`, and `AYRAAI_BOOTSTRAP_TOKEN`. Production runs on `127.0.0.1:8080` behind Nginx with `/api` proxying and SPA fallback.