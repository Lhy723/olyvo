#!/usr/bin/env python3
"""Offline structural checks, not a substitute for cargo compile/tests."""
from pathlib import Path
import json, re, sys, tomllib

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


_DEPENDENCY_KEYS = ('dependencies', 'dev-dependencies', 'build-dependencies')


def dependency_names(cargo):
    """Top-level and target-specific dependency tables, as direct names."""
    names = set()
    for key in _DEPENDENCY_KEYS:
        table = cargo.get(key, {})
        if isinstance(table, dict):
            names.update(table)
    targets = cargo.get('target', {})
    if isinstance(targets, dict):
        for target in targets.values():
            if not isinstance(target, dict):
                continue
            for key in _DEPENDENCY_KEYS:
                table = target.get(key, {})
                if isinstance(table, dict):
                    names.update(table)
    return names


def cargo_dependencies(member):
    return dependency_names(tomllib.loads((ROOT / member / 'Cargo.toml').read_text()))


_TEST_MODULE_RE = re.compile(
    r'(?m)^[ \t]*#\[cfg\(test\)\][ \t]*\r?\n'
    r'[ \t]*(?:#\[[^\n]*\][ \t]*\r?\n[ \t]*)*'
    r'(?:pub\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*\s*\{'
)


def strip_trailing_test_module(text):
    """Drop a trailing `#[cfg(test)] mod tests {…}` block only.

    Inline `#[cfg(test)] fn` helpers and production code after them must stay
    visible to the import checks. A test module that is not at EOF is kept.
    """
    for match in reversed(list(_TEST_MODULE_RE.finditer(text))):
        brace = text.find('{', match.start())
        depth = 0
        end = None
        for index in range(brace, len(text)):
            character = text[index]
            if character == '{':
                depth += 1
            elif character == '}':
                depth -= 1
                if depth == 0:
                    end = index + 1
                    break
        if end is None or text[end:].strip():
            continue
        return text[:match.start()].rstrip() + '\n'
    return text


def source_text(member):
    """Production source only; trailing test modules may use files/processes."""
    source = ROOT / member / 'src'
    chunks = []
    for path in sorted(source.rglob('*.rs')):
        text = path.read_text(errors='replace')
        chunks.append(strip_trailing_test_module(text))
    return '\n'.join(chunks)


_INNER_ATTRIBUTE_RE = re.compile(r'(?m)^[ \t]*#!\[')
_DEAD_CODE_RE = re.compile(r'\bdead_code\b')


def file_level_dead_code_allows(text):
    """Line numbers of every whole-file `#![… dead_code …]` inner attribute.

    An inner attribute applies to the entire file/module it sits in, so such an
    allow silences dead code for every item below it — exactly how 15 of them
    accumulated before V9-1A. Item-level `#[allow(dead_code)]` is not matched
    here; it stays legal when it is scoped to one item and explains itself.
    """
    offenders = []
    for match in _INNER_ATTRIBUTE_RE.finditer(text):
        close = text.find(']', match.end())
        if close == -1:
            continue
        if _DEAD_CODE_RE.search(text, match.start(), close):
            offenders.append(text.count('\n', 0, match.start()) + 1)
    return offenders


def scaffold_self_check():
    """Regression for the blind spots the docs reviews found."""
    dead_code_samples = {
        '#![allow(dead_code)]\n': [1],
        '#![allow(unused_imports)]\n': [],
        '#[allow(dead_code)]\n': [],
        '#![allow(\n    dead_code,\n    unused_imports,\n)]\n': [1],
        '#![cfg_attr(all(), allow(dead_code))]\n': [1],
        '//! Mentioning `#![allow(dead_code)]` in a doc line is not an attribute.\n': [],
        '/// #![allow(dead_code)]\n': [],
        '#![allow(dead_code)]\nfn a() {}\n#![allow(dead_code)]\n': [1, 3],
    }
    for sample, expected in dead_code_samples.items():
        if file_level_dead_code_allows(sample) != expected:
            errors.append(
                'scaffold self-check: whole-file dead_code detection is wrong for '
                + repr(sample)
            )
    sample_cargo = {
        'dependencies': {'serde': '1'},
        'target': {
            'cfg(unix)': {'dependencies': {'rusqlite': '0.41'}},
            'cfg(target_os = "macos")': {
                'build-dependencies': {'dirs': '6'},
            },
        },
    }
    if dependency_names(sample_cargo) != {'serde', 'rusqlite', 'dirs'}:
        errors.append('scaffold self-check: target-specific dependencies are not merged')
    sample_source = (
        'fn before() {}\n'
        '#[cfg(test)]\nfn inline_helper() {}\n'
        'fn after() {}\n'
        '#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {}\n}\n'
    )
    stripped = strip_trailing_test_module(sample_source)
    if (
        'fn after()' not in stripped
        or 'fn inline_helper()' not in stripped
        or 'mod tests' in stripped
    ):
        errors.append('scaffold self-check: trailing test module stripping is wrong')


scaffold_self_check()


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

# ADR-0015: ADR-0013 is the only v1 desktop OAuth path. The blocked
# Keychain/`olyvo-oauth` implementation may only be compiled behind the opt-in
# `keychain-oauth` feature, so the default build must not link either crate.
desktop_cargo = tomllib.loads((ROOT / 'apps/desktop/Cargo.toml').read_text())
desktop_features = desktop_cargo.get('features', {})
if desktop_features.get('default') not in (None, []):
    errors.append('apps/desktop default features must stay empty (ADR-0015)')
expected_feature_deps = {'dep:olyvo-credentials', 'dep:olyvo-oauth'}
if set(desktop_features.get('keychain-oauth', [])) != expected_feature_deps:
    errors.append(
        'apps/desktop keychain-oauth must gate exactly '
        + ', '.join(sorted(expected_feature_deps))
        + ' (ADR-0015)'
    )
desktop_dependencies = desktop_cargo.get('dependencies', {})
for optional_crate in ('olyvo-credentials', 'olyvo-oauth'):
    entry = desktop_dependencies.get(optional_crate)
    if not (isinstance(entry, dict) and entry.get('optional') is True):
        errors.append(
            f'apps/desktop must depend on {optional_crate} only as an optional '
            'feature dependency (ADR-0015)'
        )

json.loads((ROOT / 'fixtures/rclone-lsjson.sample.json').read_text())
version = tomllib.loads(
    (ROOT / 'apps/desktop/Cargo.toml').read_text()
)['dependencies']['gpui-kit']
if version != '=0.10.0':
    errors.append('GPUI Kit expected =0.10.0')

# Dead code: no whole-file `#![allow(dead_code)]` may return to the desktop app.
# V9-1A cleared the 15 historical ones and this guard keeps them from creeping
# back; scope a leftover allow to the single item that needs it and say why.
for path in sorted((ROOT / 'apps' / 'desktop' / 'src').rglob('*.rs')):
    for line in file_level_dead_code_allows(path.read_text(errors='replace')):
        errors.append(
            'whole-file #![allow(dead_code)] is forbidden at '
            f'{path.relative_to(ROOT)}:{line}; delete the dead code or scope the '
            'allow to the one item with a reason comment'
        )

# Accessibility: an icon-only Button must carry an accessible name, otherwise
# VoiceOver announces an unnamed "button". Text buttons are fine as-is; the
# window is generous (16 lines) so a builder chain split across lines is read
# as one element.
def icon_button_label_offenders():
    offenders = []
    for path in sorted((ROOT / 'apps' / 'desktop' / 'src').rglob('*.rs')):
        text = path.read_text()
        if 'Button::new(' not in text:
            continue
        lines = text.splitlines()
        for index, line in enumerate(lines):
            if 'Button::new(' not in line:
                continue
            window = '\n'.join(lines[index:index + 16])
            if 'accessibility_label' in window:
                continue
            # `Button::label(...)` always renders text, whatever the expression
            # shape; `.child(...)` only counts when it is a literal string, since
            # an icon child would still leave the button unnamed.
            has_visible_text = (
                '.label(' in window or re.search(r'\.child\(\s*"', window) is not None
            )
            if has_visible_text or '.icon(' not in window:
                continue
            offenders.append(f'{path.relative_to(ROOT)}:{index + 1}')
    return offenders


for offender in icon_button_label_offenders():
    errors.append('icon-only button without accessibility_label: ' + offender)

print('Scaffold checks:', 'FAILED' if errors else 'PASS')
for err in errors:
    print(' -', err)
print('Note: no rustc/cargo compilation performed by this script.')
sys.exit(1 if errors else 0)
