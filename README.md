# SOFTWARE VALA / AYRA AI

Fresh Rust workspace for the AYRA AI control plane.

## Components

- `backend`: Axum + Tokio, SQLite, Argon2, secure sessions, CSRF, rate limiting, RBAC, audit logs, Boss approvals, CEO runtime registry, tenants, and users.
- `frontend`: Leptos + WASM Super Admin, Boss Approval, CEO Control, tenant workspaces, task Factory, and read-only Browser AI/Git/Deploy status pages.
- `shared`: API contracts shared by backend and frontend.

## Secure bootstrap

The first Super Admin is created once through `POST /api/auth/setup`. The server requires `AYRAAI_BOOTSTRAP_TOKEN` to be set to a high-entropy one-time token. The endpoint is disabled after the first account exists.

## Runtime checks

CEO status is determined from real probes. Its Ollama probe uses `AYRA_OLLAMA_URL` (the legacy `AYRAAI_OLLAMA_URL` name is also accepted); Ayra chat uses `AYRA_OLLAMA_URL` and `AYRA_OLLAMA_MODEL`. `AYRAAI_OPENHANDS_URL`, `AYRAAI_AGENT_ZERO_URL`, and `AYRAAI_BROWSER_URL` configure optional endpoints. Missing configuration is reported as `not_configured`; failed probes are `unavailable`.

AYRA chat uses the configured local Ollama model by default. The authenticated `/api/development/projects/{project_id}/ayra/messages/stream` endpoint returns the completed reply as an SSE delta followed by the final response, then persists the conversation using the existing session and CSRF checks. Queued tasks are not executed by chat.

## Ayra Avatar Agent

The authenticated `/ayra-agent` page provides the light-blazer/bun look presets, impression and accent controls, provider selection, Talk Clip polling, and a live WebRTC stream client. Its API uses the existing Super Admin session cookie and requires the CSRF token for every state-changing request:

- `GET /api/agent/status`
- `GET /api/development/ayra/status` reports the active provider and configured/unavailable LLM and avatar services.
- `POST /api/development/ayra/provider` saves a configured provider choice for the authenticated admin.
- `POST /api/development/ayra/avatar/talk` and `GET /api/development/ayra/avatar/talk/{talk_id}` create and poll real D-ID videos.
- `POST /api/chat`
- `GET /api/talk-status/{talk_id}`
- `POST /api/stream/session`, `/api/stream/sdp`, `/api/stream/ice`, `/api/stream/speak`
- `DELETE /api/stream/session/{stream_id}` to release a live stream

Ollama (`qwen2.5:14b-instruct-q4_K_M`) is the default when reachable; if it is unavailable, AYRA selects the first configured provider. Supported providers are Ollama, Gemini, OpenAI, DeepSeek, Groq, Hugging Face, OpenRouter, NVIDIA, and custom OpenAI-compatible endpoints. `FALLBACK_LLM_PROVIDER` is optional. A request may choose a provider/model but cannot supply an arbitrary provider URL. Provider selections made in the UI are saved server-side and in browser storage. Ollama supports the current `AYRA_OLLAMA_URL` / `AYRA_OLLAMA_MODEL` names as compatibility fallbacks.

Task queueing occurs only for explicit requests such as `Please add a task: verify the project`; the task is attached to the authenticated owner's selected (or first available) project. The backend starts a Rust worker that checks eligible tasks every five seconds and uses the configured Ollama model for language-only execution. The worker has no browser, file-edit, deployment, or other external-action tools; it reports such requests as failed instead of claiming they were performed. Failed attempts are retried once after a short delay, then marked permanently failed. Tasks scheduled through the Day Tasks panel use `Asia/Kolkata` and are stored as UTC timestamps. Results, notes, retry counts, and lifecycle timestamps are persisted, with terminal results added to AYRA conversation history. SIGTERM stops new claims and lets an active task finish.

The Key Vault is disabled unless `AYRA_VAULT_SECRET` is set in `/etc/ayraai/backend.env`; no development fallback key is used. Without it, create/reveal/delete requests return HTTP 503. Conversation memory is limited to the authenticated owner and an owner-verified selected project.

## Tenant portals and operations modules

Reseller and franchise users have tenant-scoped dashboards and may create client tenants with an initial client login. Super Admins can provision an existing tenant owner by creating a user with the matching owner email and role; ambiguous matches require an explicit tenant ID, which is shown in the tenant list. A tenant login must use an email not already assigned to a Super Admin. Client users can create projects and queue AYRA tasks. A reseller/franchise can view its direct client tenants and their projects/tasks; client users cannot access sibling or parent tenant data. Tenant/project relationships are stored with additive migrations, and tenant writes are audited.

Factory reads the real task queue and lets Super Admins queue tasks or launch the safe `hello_pipeline`, `translate_demo`, and `summarize_text` templates. A pipeline can target an active project or create a new Factory project; its tasks share a batch ID and run through the Ollama-only task runner, with project/run/tasks/audit written transactionally. Browser AI reports Chromium availability, an optional `AYRAAI_BROWSER_URL`, and a validated exact-domain `AYRAAI_BROWSER_ALLOWLIST`; it performs no network browsing or browser control. Git displays read-only branch/status/history from `AYRAAI_REPOSITORY_DIR` (default `/opt/softwarevala/repository`) and bounded diffs for tracked, non-secret files. Deploy displays read-only `systemd` state, uptime, optional marker time (`AYRAAI_DEPLOY_MARKER`, default `/var/lib/ayraai/deploy.marker`), journal output, and discovered phase backups. Its development APIs are under `/api/development/{factory,browser,git,deploy}`. Git writes, browser automation, and deployment/rollback actions are intentionally disabled; missing integrations or permissions are reported explicitly.

Talking video and WebRTC require `DID_API_KEY` and a publicly accessible HTTPS image URL. `AVATAR_API_KEY` is accepted only as a legacy compatibility alias. When the D-ID key is missing, the D-ID endpoints return HTTP 503 with the exact required environment variable and runtime file path. `LOOK_{BLAZER}_{BUN}_URL` has priority over `LOOK_{BLAZER}_URL`, which has priority over `AVATAR_IMAGE_URL`; these URLs are image mappings, not generated wardrobe assets. Accent-specific `VOICE_*_ID` values override `AVATAR_VOICE_ID`. Missing configuration is reported as unavailable; secrets and fake image URLs are never returned as ready.

The backend optionally loads `.env` at startup. Use `.env.example` for variable names only; never commit real credentials. Production should keep secrets in the protected systemd environment file (`/etc/ayraai/backend.env`) and bind the backend to loopback behind Nginx. `AYRA_CORS_ALLOWED_ORIGINS` is an exact comma-separated origin allowlist; it is empty by default for same-origin deployment.

## Build

```sh
cargo test --workspace
cargo check --workspace
cargo check -p ayraai-frontend --target wasm32-unknown-unknown
cargo build --release -p ayraai-backend
cd frontend && trunk build --release --no-sri
```

## Kaggle GPU experiments

`kaggle/ayra_gpu_benchmark.ipynb` evaluates 4-bit Qwen2.5 3B/7B latency and
synthetic Hindi/Hinglish response quality on an available Kaggle GPU. It exports
metrics only and does not send production conversations or switch AYRA's live
provider. See [`kaggle/README.md`](./kaggle/README.md) for the workflow and
Kaggle's GPU/session limitations.

## Runtime

The backend reads `AYRAAI_DATABASE_PATH`, `AYRAAI_BIND_ADDR`, and `AYRAAI_BOOTSTRAP_TOKEN`. Production runs on `127.0.0.1:8080` behind Nginx with `/api` proxying and SPA fallback.