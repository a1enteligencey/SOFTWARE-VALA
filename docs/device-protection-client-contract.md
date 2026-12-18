# AYRA device-protection client contract

This repository contains the Rust backend and web control panel, but no native
Windows, Android, or iOS client. The following contract is the integration
boundary for those clients; it is not evidence that native enforcement exists.

## Pairing

1. `POST /api/devices/pairing-codes` with `{}` returns a one-time `device_code`,
   an eight-character `user_code`, `expires_at`, and `qr_payload`. The user code
   expires after ten minutes. The server stores hashes, not the raw codes.
2. Display the code and encode `qr_payload` as a QR code. The app must create its
   Ed25519 key pair locally and retain the private key in the platform key store
   (TPM/DPAPI or Windows Credential Manager, Android Keystore, or iOS
   Secure Enclave/Keychain). Never send the private key.
3. A Super Admin approves the code at
   `POST /api/super-admin/device-pairings/approve` with `user_code`, `tenant_id`,
   `user_id`, and `entitlement` (`trial` by default, or `paid` only after
   administrator verification). Cookie-authenticated writes require the matching
   `ayra_csrf` cookie and `x-csrf-token` header.
4. Bind once at `POST /api/devices/pairing-codes/bind` with the `device_code`,
   URL-safe-base64 Ed25519 public key, and a 64-character hexadecimal
   `hardware_hash`. The response contains the device ID, signed lease, lease
   ID, expiry, pairing-code hash, and offline grace. Poll
   `/api/devices/pairing-codes/status` with the secret `device_code` while
   waiting for approval.

## Lease, heartbeat, and revocation

- `GET /api/devices/lease-key` publishes the Ed25519 verification key. The
  server signing seed is read from `AYRA_LEASE_SIGNING_KEY` as standard
  base64-encoded 32-byte seed material; it is server-only and must never be
  included in a client build, response, log, or support bundle.
- The lease is a compact JWT using `alg=EdDSA`; claims include device, tenant,
  user, lease ID, pairing-code hash, issue/expiry times, trial flag, and offline
  grace. `AYRA_DEVICE_LEASE_SECONDS` defaults to 86400 and is clamped to
  3600–604800 seconds. Trial offline grace is 24 hours; paid-device grace is
  seven days.
- Heartbeat every 24 hours or sooner at `POST /api/devices/heartbeat`. Sign the
  exact UTF-8 message
  `heartbeat\n{device_id}\n{lease}\n{code_hash}\n{timestamp}\n{nonce}` with the
  device private key and send the signature as URL-safe base64 without padding.
  Timestamps must be within five minutes of server time and nonces are
  single-use. A successful heartbeat returns a renewed signed lease. The
  backend revokes devices with no heartbeat for three days.
- `GET /api/devices/revocations` returns a CRL payload and Ed25519 signature.
  Clients must verify the signature before enforcing revocations.
- For a detected local violation, report to `POST /api/devices/tamper-report`
  and sign
  `tamper\n{device_id}\n{lease}\n{reason}\n{timestamp}\n{nonce}`. Supported
  reasons are `binary_hash_mismatch`, `lease_invalid`, `debugger_detected`,
  `clock_rollback`, `duplicate_device`, and `unauthorized_file_change`.

## Trial

The server starts a single 24-hour trial when an administrator approves pairing
with the `trial` entitlement. `POST /api/devices/trial/start` renews the lease
within that existing trial; it cannot start another trial. Check in at
`POST /api/devices/trial/check-in`; a client clock rollback beyond five minutes
revokes the device. Entitlement/payment verification and phone/card verification
are not implemented here, so trial abuse resistance is not equivalent to a
verified billing identity. Sign the respective UTF-8 message
`trial-start\n{device_id}\n{lease}\n{timestamp}\n{client_time}\n{nonce}` or
`trial-checkin\n{device_id}\n{lease}\n{timestamp}\n{client_time}\n{nonce}`.

## Liveness and watchdog

- Obtain explicit, revocable privacy consent before
  `POST /api/devices/liveness/challenge`. The server records consent, creates a
  randomized action/nonce challenge, and expires it after two minutes.
- Sign consent as
  `liveness-consent\n{device_id}\n{lease}\n{timestamp}\n{nonce}`. Send
  `consent: false` to the same endpoint to revoke consent and cancel pending
  challenges. Sign a verification submission as
  `liveness-verify\n{device_id}\n{challenge_id}\n{timestamp}\n{nonce}`.
- Submit a proof to `/api/devices/liveness/verify`. The endpoint currently
  returns HTTP 503 because no trusted provider or local model is configured. It
  must not be interpreted as a successful verification. Captured biometric
  media must not be stored by the client beyond the user-authorized operation.
- A future watchdog must be a visible, signed OS service (not stealth software).
  It should verify the lease and signed CRL, compare a locally verified
  signed-manifest digest, detect clock rollback, and send signed tamper reports.
  App lock is the response; do not wipe user data.

## Hardware fingerprint privacy constraint

The backend accepts only a 64-character hexadecimal opaque fingerprint and
uses it for duplicate detection; it never accepts raw serial numbers, MAC
addresses, IMEI, or Android IDs. The server cannot compute
`HMAC-SHA256(server_secret, hardware_parameters)` without receiving those raw
parameters, which would violate the no-raw-identifiers rule. Therefore this API
does not claim to verify a server-secret HMAC. Native clients must use a
platform-backed, non-exportable device key or attestation and send only a
locally derived opaque digest; the backend currently cannot prove that a
client-supplied digest corresponds to physical hardware.

## Not implemented in this repository

Native key generation/storage, TPM/Play Integrity/App Attest integration,
hardware attestation, a signed binary manifest verifier, local watchdog service,
trial payment/phone verification, QR rendering in the native client, and a
trusted liveness provider/model remain client or provider work. The web
dashboard only manages backend pairing and device states.
