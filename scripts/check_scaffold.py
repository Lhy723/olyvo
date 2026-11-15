#!/usr/bin/env python3
"""Offline structural checks, not a substitute for cargo compile/tests."""
from pathlib import Path
import json, sys, tomllib

ROOT = Path(__file__).resolve().parents[1]
errors = []

required = [
    'Cargo.toml', 'rust-toolchain.toml', 'AGENTS.md', 'docs/PRODUCT.md',
    'docs/SECURITY.md', 'docs/ARCHITECTURE.md', 'docs/TASKS.md',
    'apps/desktop/src/main.rs', 'apps/cli/src/main.rs',
    'apps/oauth-spike/src/main.rs',
    'crates/domain/src/lib.rs', 'crates/journal/src/lib.rs',
    'crates/rclone-adapter/src/lib.rs', 'crates/transfer/src/lib.rs',
    'crates/catalog/src/lib.rs', 'crates/catalog-rclone/src/lib.rs',
    'crates/credentials/src/lib.rs', 'crates/oauth/src/lib.rs',
]
for f in required:
    if not (ROOT / f).exists():
        errors.append('missing: ' + f)

workspace = tomllib.loads((ROOT / 'Cargo.toml').read_text())
members = workspace['workspace']['members']
for member in members:
    if not (ROOT / member / 'Cargo.toml').exists():
        errors.append('missing cargo member ' + member)
for member in members:
    cargo = tomllib.loads((ROOT / member / 'Cargo.toml').read_text())
    if 'name' not in cargo.get('package', {}):
        errors.append('missing name in ' + member)

# Every crate directory on disk must be a workspace member; a new crate may not
# exist outside the workspace build.
for crate_dir in sorted((ROOT / 'crates').iterdir()):
    if crate_dir.is_dir() and (crate_dir / 'Cargo.toml').exists():
        relative = 'crates/' + crate_dir.name
        if relative not in members:
            errors.append('crate not declared in workspace members: ' + relative)


def cargo_dependencies(member):
    cargo = tomllib.loads((ROOT / member / 'Cargo.toml').read_text())
    names = set()
    for key in ('dependencies', 'dev-dependencies', 'build-dependencies'):
        names.update(cargo.get(key, {}))
    return names


def source_text(member):
    """Production source only: a `#[cfg(test)]` block may use files/processes."""
    source = ROOT / member / 'src'
    chunks = []
    for path in sorted(source.rglob('*.rs')):
        text = path.read_text(errors='replace')
        chunks.append(text.split('#[cfg(test)]', 1)[0])
    return '\n'.join(chunks)


def check_crate(member, forbidden_deps, forbidden_patterns, required=False):
    """Check a crate; required crates fail the script when their manifest is gone."""
    if not (ROOT / member / 'Cargo.toml').exists():
        if required:
            errors.append(f'missing required crate: {member}')
        return
    for dependency in sorted(cargo_dependencies(member) & forbidden_deps):
        errors.append(f'{member} must not depend on {dependency}')
    text = source_text(member)
    for pattern in forbidden_patterns:
        if pattern in text:
            errors.append(f'{member} source contains forbidden pattern: {pattern}')


UI_DEPS = {'gpui-kit', 'gpui', 'gpui-component', 'gpui-base'}
NETWORK_DEPS = {
    'ureq', 'reqwest', 'hyper', 'rustls', 'native-tls', 'openssl', 'curl',
    'isahc', 'surf', 'tungstenite',
}
FILE_STORAGE_DEPS = {'rusqlite', 'toml', 'sled', 'redb', 'rocksdb', 'sqlx',
                     'dirs', 'directories'}

# Catalog: local SQLite only. No network, no rclone client, no UI toolkit.
check_crate(
    'crates/catalog',
    UI_DEPS | NETWORK_DEPS | {'olyvo-rclone'},
    ['use gpui', 'use olyvo_rclone', 'use std::net', 'use std::process',
     'Command::new(', 'TcpStream', 'UdpSocket'],
    required=True,
)

# Transfer: remote work must go through the RemoteBackend trait. No UI toolkit,
# no concrete rclone client and no process spawning in the engine.
check_crate(
    'crates/transfer',
    UI_DEPS | NETWORK_DEPS | {'olyvo-rclone', 'rusqlite'},
    ['use gpui', 'use olyvo_rclone', 'std::process::Command', 'Command::new('],
    required=True,
)

# Credentials: no plaintext fallback. It may not depend on a file or database
# store and may not write files directly. Keychain APIs only.
check_crate(
    'crates/credentials',
    UI_DEPS | NETWORK_DEPS | FILE_STORAGE_DEPS | {'olyvo-rclone'},
    ['use gpui', 'use olyvo_rclone', 'use rusqlite', 'use std::fs',
     'fs::write', 'File::create', 'OpenOptions'],
    required=True,
)

# OAuth: a protocol crate. No UI toolkit, rclone client, SQLite or
# credential-store dependency; its approved HTTP client is explicitly allowed.
check_crate(
    'crates/oauth',
    UI_DEPS | {'olyvo-rclone', 'rusqlite', 'olyvo-credentials'},
    ['use gpui', 'use olyvo_rclone', 'use olyvo_credentials'],
    required=True,
)

# Catalog adapter bridge: the composition crate is the only place that may know
# both catalog and rclone, but it is not a network/UI/SQLite layer.
check_crate(
    'crates/catalog-rclone',
    UI_DEPS | NETWORK_DEPS | {'rusqlite'},
    ['use gpui', 'use rusqlite', 'use std::net', 'std::process::Command',
     'Command::new(', 'TcpStream', 'UdpSocket'],
    required=True,
)

desktop = (ROOT / 'apps/desktop/src/main.rs').read_text()
if 'gpui_kit::*' not in desktop or 'open_window(' not in desktop:
    errors.append('GPUI Kit window bootstrap missing')

# Domain docs may mention rclone; imports are the forbidden coupling.
domain = (ROOT / 'crates/domain/src/lib.rs').read_text()
for forbidden in ('use rclone', 'use gpui', 'use olyvo_journal',
                  'use olyvo_rclone', 'use rusqlite'):
    if forbidden in domain:
        errors.append('domain crate imports ' + forbidden)

# The journal crate is local, durable storage: no UI toolkit, no rclone coupling.
journal_cargo = tomllib.loads((ROOT / 'crates/journal/Cargo.toml').read_text())
for dep in journal_cargo.get('dependencies', {}):
    if dep in ('gpui-kit', 'gpui', 'olyvo-rclone'):
        errors.append('journal crate must not depend on ' + dep)
journal = (ROOT / 'crates/journal/src/lib.rs').read_text()
for forbidden in ('use gpui', 'use olyvo_rclone'):
    if forbidden in journal:
        errors.append('journal crate imports ' + forbidden)

adapter = (ROOT / 'crates/rclone-adapter/src/lib.rs').read_text()
for unsafe_cmd in ('["sync"', '["delete"', '["purge"', 'sh -c', 'cmd /c'):
    if unsafe_cmd in adapter:
        errors.append('unsafe command in adapter: ' + unsafe_cmd)

json.loads((ROOT / 'fixtures/rclone-lsjson.sample.json').read_text())
version = tomllib.loads(
    (ROOT / 'apps/desktop/Cargo.toml').read_text()
)['dependencies']['gpui-kit']
if version != '=0.9.0':
    errors.append('GPUI Kit expected =0.9.0')

print('Scaffold checks:', 'FAILED' if errors else 'PASS')
for err in errors:
    print(' -', err)
print('Note: no rustc/cargo compilation performed by this script.')
sys.exit(1 if errors else 0)
