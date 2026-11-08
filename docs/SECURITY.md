# Security / privacy / data loss contract

This is a file-management product. The biggest failure is not a crash: it is silently corrupting or deleting user data.

## Current state

No write commands are wired. The CLI's `plan-copy` only prints an immutable preview. The UI is read-only; no OAuth tokens are stored in Olyvo.

## Mandatory before any write support

1. Human approval for exact source, destination, operation, overwrite policy.
2. Explicit conflict resolution: skip / rename / overwrite with versioned backup where possible. Default skip.
3. Copy-first, verify size/hash where backend supports it, report unverifiable cases; never promise bit-perfect integrity if hashes unavailable.
4. Persist transfer job before execution. Expose retry and cancellation with partial-file reporting.
5. Do not hide quota, bandwidth, API limits, or egress costs.
6. Reject absolute/traversal paths and prevent destructive sync root mistakes.
7. End-to-end tests with fake provider and fault injection: network drop, interrupted upload, same names, truncated output, quota exceeded, revoked access.

## Credentials

- rclone owns configuration. Existing plain-text rclone config may contain credentials; we do not copy or log it.
- Prefer `rclone config encryption` or platform-specific protected credential storage in a future guided onboarding; evaluate usability/security tradeoffs.
- Do not log args containing tokens. Do not surface full subprocess stderr by default.
- Never bind rclone RC to 0.0.0.0 or publish its port. The RC API can perform host-file operations and invoke commands as the rclone user. If needed, use strong auth, loopback-only, short lifetime, and review.

## Index and privacy

Metadata such as filenames can be sensitive. SQLite local encrypted database and metadata-only opt-in indexing must be designed before implementation; regular SQLite is **not encrypted by default**.

## Permissions

Keep cloud OAuth scopes minimal and provider-specific. Google Drive verification may be required for sensitive/restricted scopes; do not ship production OAuth without reviewing the provider policy.

## Dependency and reporting

Pin GPUI Kit to `=0.8.1` initially and audit native dependencies. Do not send remote names, paths, auth tokens or telemetry to any service without opt-in. Provide a responsible vulnerability reporting route before public launch.
