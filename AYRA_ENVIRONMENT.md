# AYRA Environment Notes

Last live verification: 2026-12-16.

> This repository is public. Do not add passwords, tokens, private keys, session cookies, or credential contents to this file.

## Hostinger

- VPS account is managed in the Hostinger hPanel.
- VPS hostname: `srv2278156`; public IPv4: `191.215.52.99`.
- The Hostinger panel is signed in in the shared VS Code browser. The Web console launcher is visible; the launcher did not open a terminal during this verification.
- The agent workspace itself is on this live VPS. `ayraai-backend` is active and `/api/health` returned healthy during the current verification.
- The Rust task runner is deployed with Ollama-only execution. Its systemd drop-in `/etc/systemd/system/ayraai-backend.service.d/phase24-timeout.conf` sets `TimeoutStopSec=150s` so an active task can finish within the worker's 120-second request timeout.

## GitHub

- Repository: `a1enteligencey/SOFTWARE-VALA`.
- The VPS write deploy key is at `/root/.ssh/github_write_deploy` (private key; mode `0600`). Never print or copy its contents.
- The repository's `core.sshCommand` uses this key with `IdentitiesOnly=yes`.
- The GitHub repository settings page was open in the signed-in shared browser; the deploy key has read/write access.

## Cloudflare

- `ayraai.tech` is proxied through Cloudflare; live responses include Cloudflare headers.
- Nameservers: `johnny.ns.cloudflare.com` and `wanda.ns.cloudflare.com`.
- The Cloudflare dashboard was open in the signed-in shared browser.

## Super Admin

- Credentials file: `/root/ayraai-super-admin.credentials.json` (mode `0600`; existence and permissions verified).
- Never print, copy, or commit its contents.
- The authenticated Super Admin page was open in the shared browser.

## Tenant portals and operations modules

- Reseller/franchise/client dashboards and tenant-scoped project/task APIs are deployed. `tenants.parent_id` and `projects.tenant_id` are additive migrations; the live SQLite database integrity check returned `ok`.
- Super Admin user provisioning now rejects an email already assigned to a Super Admin. Tenant IDs are visible in the tenant list for explicit account assignment.
- Live identity check: one reseller tenant and one client-role user are present, with the client user attached directly to that reseller tenant. The portal correctly denies that role/type mismatch. The reseller tenant owner email is already a Super Admin identity, so a separate tenant-login email and explicit tenant ID are required. No account password or membership was changed during this deployment.
- Factory uses the real task queue. Browser AI remains status-only because no browser runtime is configured. Git is read-only. Deploy reports systemd state; the backend service account cannot read journal logs, and the UI surfaces that permission error.
- Latest phase-25 rollback set: `/var/www/ayraai.phase25.20261216T233500Z.bak.tar.gz`, `/opt/ayraai/bin/ayraai-backend.phase25.20261216T233500Z.bak`, and `/var/lib/ayraai/ayraai.db.phase25.20261216T233500Z.bak`; the database backup passed `PRAGMA integrity_check`.

## Kaggle

- Kaggle was signed in in the shared browser at verification time.
- Server API credentials are not configured; the live integration status is `configured=false`, `connectivity=not_checked`. Boss decision is pending.

## Ollama

- The Ollama service is active; `/api/tags` contains `qwen2.5:14b-instruct-q4_K_M`.
- Configuration names are `AYRA_OLLAMA_URL` and `AYRA_OLLAMA_MODEL`.
- These names are aligned in backend code, `/etc/ayraai/backend.env`, and `README.md`.

## Ayra Avatar Agent

- Provider and avatar credentials belong only in the protected runtime environment file (`/etc/ayraai/backend.env`); do not store them in the repository or this note.
- The live service reports Ollama connected with `qwen2.5:14b-instruct-q4_K_M` as the active provider; its `AYRA_OLLAMA_URL` and `AYRA_OLLAMA_MODEL` variables are supported. Gemini, OpenAI, DeepSeek, Groq, Hugging Face, OpenRouter, NVIDIA, and custom-compatible provider credentials are currently unavailable.
- The live static portrait is configured at `https://ayraai.tech/ayra-portrait.png`. D-ID, ElevenLabs, Murf, and Ideogram are unavailable. Talking video/WebRTC and generated wardrobe looks therefore remain unavailable; D-ID endpoints return an honest HTTP 503 until `DID_API_KEY` is configured in the protected runtime file. `AVATAR_API_KEY` remains a legacy alias.
- `/development` keeps the existing portrait and uses local Kokoro playback for audio-amplitude-driven mouth/head motion with a reduced-motion-aware blink. This is responsive to the live audio waveform, not phoneme/viseme-accurate neural lip-sync.
- Safe variable names and empty examples are documented in `.env.example`; never add real values here.

## Browser session and maintenance

- At last verification, the shared browser showed authenticated Hostinger, GitHub, Cloudflare, Kaggle, and Super Admin pages. Browser sessions can expire; verify their current state before relying on them.
- Keep this file updated whenever any account, integration, credential path, host, or related configuration changes.
