# AYRA Environment Notes

Last live verification: 2026-12-16.

> This repository is public. Do not add passwords, tokens, private keys, session cookies, or credential contents to this file.

## Hostinger

- VPS account is managed in the Hostinger hPanel.
- VPS hostname: `srv2278156`; public IPv4: `191.215.52.99`.
- The Hostinger panel is signed in in the shared VS Code browser. The Web console launcher is visible. The VNC terminal itself was not reopened during this verification; direct shell access to the live VPS was confirmed.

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

## Kaggle

- Kaggle was signed in in the shared browser at verification time.
- Server API credentials are not configured; the live integration status is `configured=false`, `connectivity=not_checked`. Boss decision is pending.

## Ollama

- The Ollama service is active; `/api/tags` contains `qwen2.5:14b-instruct-q4_K_M`.
- Configuration names are `AYRA_OLLAMA_URL` and `AYRA_OLLAMA_MODEL`.
- These names are aligned in backend code, `/etc/ayraai/backend.env`, and `README.md`.

## Browser session and maintenance

- At last verification, the shared browser showed authenticated Hostinger, GitHub, Cloudflare, Kaggle, and Super Admin pages. Browser sessions can expire; verify their current state before relying on them.
- Keep this file updated whenever any account, integration, credential path, host, or related configuration changes.
