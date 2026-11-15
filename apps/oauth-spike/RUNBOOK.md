# OAuth signing + Keychain spike — runbook

Mission: W6 / O1 slice (M13). This directory is a proof-of-concept only: no
production client IDs, no real accounts, no provider network traffic.

## Result on 2026-11-15 (this Mac)

| Step | Result | Observed evidence |
| --- | --- | --- |
| signing | BLOCKED | `Apple Development: 8613017586987 (XPS7GGX7N3)`, team `FJ7T78T44N`, valid signature; **no provisioning profile** on the machine, so the bundle has no `com.apple.application-identifier` / `keychain-access-groups` entitlement. |
| Keychain | BLOCKED | Real `SecItemAdd` with `kSecUseDataProtectionKeychain=true` returns `errSecMissingEntitlement (-34018)`. The error is shown with the actionable “provisioning profile” message; nothing is written anywhere. |
| rclone env | PASS | rclone v1.76.0; disposable `alias` remote defined only by environment variables; `--config=`; 2 files listed; token is only in its dedicated env var; argv, stdout/stderr and every file are token-free; no config file written. |

The three steps are independent. Do not read the Keychain result as PASS until
a signed bundle with a matching provisioning profile actually round-trips.

## Build and run

```bash
# from the repository root
./apps/oauth-spike/scripts/build-app.sh
./target/oauth-spike/OlyvoOAuthSpike.app/Contents/MacOS/olyvo-oauth-spike all
```

The build script:

1. builds `olyvo-oauth-spike`;
2. creates `target/oauth-spike/OlyvoOAuthSpike.app` with `Info.plist`;
3. selects `OLYVO_SIGN_IDENTITY`, else the first valid `codesign` identity;
4. with `OLYVO_PROVISIONING_PROFILE` set, substitutes the certificate's team ID
   into `oauth-spike.entitlements`, embeds the profile and signs with the
   data-protection Keychain entitlements;
5. without a profile, signs with the identity but no restricted entitlement and
   prints `signing: BLOCKED`. This is deliberate: hand-written
   `keychain-access-groups` without a profile makes macOS kill the process.

Run one step with `signing`, `keychain`, or `rclone` instead of `all`.
Exit codes: `0` pass, `1` failure, `2` blocked.

## Unblocking the Keychain step

The data-protection Keychain on macOS requires a signed app with a
provisioning profile that authorizes the account identifier and access group.
This machine has an Apple Development identity but no such profile.

1. Obtain a Development provisioning profile for the team that owns the signing
   identity, whose App ID / keychain access group covers
   `<TEAM_ID>.com.olyvo.oauthspike`. The App ID in the profile must match
   `com.olyvo.oauthspike` in `Info.plist`.
2. Rebuild with both values:

   ```bash
   OLYVO_PROVISIONING_PROFILE=/path/to/profile \
   OLYVO_SIGN_IDENTITY="Apple Development: ..." \
   ./apps/oauth-spike/scripts/build-app.sh
   ```

3. Run `all` again. Expected: `signing PASS`, `keychain PASS` (the spike saves,
   updates, lists, reads, deletes twice, and removes its own test account), and
   `rclone PASS`.

The full entitlement path has **not** been executed yet. Never commit
provisioning profiles, certificates or private keys. A Developer ID +
notarization vs Mac App Store decision is still a human approval item
(`docs/SECURITY.md`, approval 3), and notarization would additionally need the
hardened runtime and a timestamp.

## What the Keychain probe checks

`crates/credentials` is the POC Store:

- service `com.olyvo.credentials`, account `<provider>:<account_id>`;
- every query sets `kSecUseDataProtectionKeychain=true`;
- add/update set `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, never set
  `kSecAttrAccessGroup` (default group), `kSecAttrSynchronizable=false`;
- value is versioned JSON (`schema:1`) with the refresh token and metadata;
  access tokens are never persisted;
- write path is `SecItemUpdate`, then `SecItemAdd` on `errSecItemNotFound`;
  update changes only the secret value, and the spike re-inspects accessibility
  and non-synchronizability after a duplicate save;
- `delete` treats `errSecItemNotFound` as success;
- `list` requests attributes only; `load` rejects a record bound to another
  account and rejects unknown schema versions;
- there is **no plaintext fallback**: no file, environment-file or settings
  path exists.

The app uses service `com.olyvo.credentials.spike.<random>` for its roundtrip,
so it never touches production items; the production default is
`com.olyvo.credentials`.

The in-memory `MemoryStore` is for tests/UI only and its test asserts that it
creates no files. `Debug`/`Display` of `SecretString`, `CredentialRecord` and
`CredentialKey` are redacted; sentinel tests assert the secret does not appear.

Observed nuance: with no entitlement, `SecItemAdd` fails with `-34018` while a
read for a non-existent item can return `errSecItemNotFound` (our `load` maps
that to `Ok(None)`). Onboarding must gate on a successful write/entitlement
probe, not on an empty read. O3 should make this explicit.

## What the rclone probe checks

`src/rclone_probe.rs` creates a random temp root and an alias remote
`olyvo_spike_<12 hex>` pointing at a local fixture. It runs:

```text
rclone lsf --config= olyvo_spike_<id>:
```

with `env_clear()` and exactly six variables: `PATH=/usr/bin:/bin`, `HOME`,
`TMPDIR`, `RCLONE_CONFIG_<ID>_TYPE=alias`, `..._REMOTE=<fixture>`, and
`..._TOKEN={"access_token":"…","token_type":"Bearer","expiry":"<now+1h>"}`.
It asserts:

- `--config=` is present and the token is not in argv;
- the child env is exactly the allowlist, with no `RCLONE_CONFIG`,
  `RCLONE_CONFIG_PASS` or refresh-token variable;
- the token JSON has only `access_token`, `token_type`, `expiry`; no refresh
  token or client secret;
- stdout/stderr contain no token and list the two fixture files;
- no config file or other unexpected file is written, and no file contains the
  token;
- the rclone executable is resolved to a path before the child environment is
  cleared (the managed PATH does not include Homebrew).

The access token remains visible to same-user processes via `ps -E` while the
child runs. That is the documented residual risk in `docs/SECURITY.md`, not
something this spike can remove. Use only disposable data and no real account.

## Verification commands

```bash
cargo fmt --all -- --check
cargo test -p olyvo-credentials -p olyvo-oauth-spike
cargo clippy -p olyvo-credentials -p olyvo-oauth-spike --all-targets -- -D warnings
python3 scripts/check_scaffold.py
```

CI in this repository currently does not run these tests on macOS; a real
signed Keychain run is local/manual until CI has a profile.

## Interfaces for O2 / O3 / O4 and remaining approvals

- **O2 (`olyvo-oauth`)**: persist a rotated refresh token with
  `CredentialStore::save` *before* using the new access token. Reuse
  `SecretString`; do not add `Debug`/`Serialize`. PKCE needs `sha2`, `base64`,
  `url`, `rand`; an HTTP/TLS client and provider client IDs/scopes still need
  human approval.
- **O3 (`olyvo-credentials`)**: this crate is the POC. Before production:
  validate the entitlement on a real signed build; decide where account display
  metadata lives so `list` stays attributes-only; add a schema-migration
  policy; keep biometrics off; no non-macOS store (DPAPI/libsecret) until
  approved. `SecretString` currently lives in this crate because M13 scope
  forbids touching `olyvo-domain`; O3’s wording expects it in the domain later.
- **O4 (managed env builder)**: extract the env/argv construction from
  `src/rclone_probe.rs` into `rclone-adapter`; use an absolute bundled rclone
  path and a `>=1.76.0` check, a real expiry, the cleared-env allowlist,
  `--config=`, no refresh token, and the Google public desktop client-secret
  exception only. Add the shell-shim argv/env assertions and keep existing
  copy/list behavior unchanged.
- **Human approvals still open**: signing/distribution and provisioning
  profile; provider scopes/client IDs and the consent screen; HTTP/TLS and
  other O2 dependencies; biometrics and cross-platform credential stores
  (defaults remain off/disabled).
- `docs/TASKS.md`, `docs/SECURITY.md` and `CHANGELOG.md` were outside this
  mission’s file scope and still describe O1 as not implemented; update them
  after merge.
